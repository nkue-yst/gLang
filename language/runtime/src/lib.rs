//! 検証済みの型付きレジスターコードを実行する、エンジン非依存のgVM。

mod batch;
#[cfg(test)]
mod batch_tests;
pub mod ffi;
mod kernel;
mod pool;

use gvm_bytecode::{Error, Limits, Module, NONE, Op, Type, Value, arithmetic};
use std::sync::atomic::{AtomicU64, Ordering};
use std::{marker::PhantomData, rc::Rc};

pub use gvm_bytecode::{Error as Diagnostic, Limits as VmLimits, Value as VmValue};

/// 登録表はVMの生存中に変更しない。ホスト資源と外部作用の所有者は呼出し側。
/// callbackの引数は呼出し中だけ有効で、VMへ再入してはいけない。
pub trait Host {
    fn imports(&self) -> &[gvm_bytecode::Import];
    fn call(&mut self, index: u16, arguments: &[Value]) -> Result<Option<Value>, u32>;
}

pub const DEFAULT_FUEL: u64 = 1_000_000;

/// 実行時エラーの後はFaultedとなり、resetするまで次の呼出しを受け付けない。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Ready,
    Running,
    Faulted,
    Borrowed,
}

/// 有効範囲だけを参照する読み取り専用列。boolの表現は0/1。
pub enum Column<'view> {
    Bool(&'view [u8]),
    I32(&'view [i32]),
    U32(&'view [u32]),
    F32(&'view [f32]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ViewId {
    instance: u64,
    generation: u64,
    pool: u32,
}

/// 破棄時に借用を解放する。列の参照はこのビューより長く保持できない。
pub struct PoolView<'vm, 'host> {
    vm: &'vm mut Vm<'host>,
    id: ViewId,
}

impl PoolView<'_, '_> {
    pub fn len(&self) -> usize {
        self.vm.pools[self.id.pool as usize].len
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn capacity(&self) -> usize {
        self.vm.pools[self.id.pool as usize].capacity
    }
    pub fn column(&self, field: &str, component: u32) -> Result<Column<'_>, Error> {
        self.vm.view_column(self.id, field, component)
    }
}

impl Drop for PoolView<'_, '_> {
    fn drop(&mut self) {
        self.vm.release_view(self.id).expect("active Rust view");
    }
}

/// 解決元のVMでだけ使える公開関数の識別子。reset後も有効。
#[derive(Clone, Copy, Debug)]
pub struct Export {
    instance: u64,
    index: u16,
}

/// 確保済み領域と、検証で求めた最大スタック・深さ、直近の残り予算。
#[derive(Clone, Copy, Debug)]
pub struct Stats {
    pub owned_bytes: usize,
    pub peak_owned_bytes: usize,
    pub stack_words: usize,
    pub call_depth: usize,
    pub fuel_remaining: u64,
    pub memory: MemoryUsage,
}

/// 所有領域の重複しない内訳。ホストとアロケーターの管理領域は含めない。
#[derive(Clone, Copy, Debug, Default)]
pub struct MemoryUsage {
    pub module_bytes: usize,
    pub state_bytes: usize,
    pub pool_data_bytes: usize,
    pub pool_removal_bytes: usize,
    pub stack_bytes: usize,
    pub kernel_bytes: usize,
    pub management_bytes: usize,
}

#[derive(Clone, Copy, Default)]
struct Frame {
    function: usize,
    pc: usize,
    base: usize,
    destination: u16,
}

/// 生成したスレッドで操作する。実行中の値領域は外部へ貸し出さない。
///
/// ```compile_fail
/// fn require_send<T: Send>() {}
/// require_send::<gvm_runtime::Vm>();
/// ```
pub struct Vm<'host> {
    module: Module,
    host: Option<&'host mut dyn Host>,
    import_indices: Vec<u16>,
    import_arguments: Vec<Value>,
    registers: Vec<u32>,
    register_offsets: Vec<Vec<usize>>,
    kernel_registers: Vec<u32>,
    kernel_masks: Vec<u64>,
    kernel_width: usize,
    plans: batch::Plans,
    state_offsets: Vec<usize>,
    record_offsets: Vec<Vec<usize>>,
    states: Vec<u32>,
    pools: Vec<pool::Pool>,
    frames: Vec<Frame>,
    instance: u64,
    state: State,
    diagnostic: Option<Error>,
    view: Option<ViewId>,
    view_generation: u64,
    stats: Stats,
    owner_thread: PhantomData<Rc<()>>,
}

impl<'host> Vm<'host> {
    /// バイトコードを検証し、呼出し中に必要な値領域とフレームを先に確保する。
    pub fn new(bytes: &[u8], limits: Limits) -> Result<Self, Error> {
        Self::prepare(bytes, limits, None, kernel::WIDTH)
    }

    /// 検証・比較用に同じkernelを幅1で実行する。通常はnewを使う。
    pub fn new_reference(bytes: &[u8], limits: Limits) -> Result<Self, Error> {
        Self::prepare(bytes, limits, None, 1)
    }

    /// ホストを排他的に借用し、全importの接続条件を実行前に固定する。
    pub fn new_with_imports(
        bytes: &[u8],
        limits: Limits,
        host: &'host mut dyn Host,
    ) -> Result<Self, Error> {
        Self::prepare(bytes, limits, Some(host), kernel::WIDTH)
    }

    fn prepare(
        bytes: &[u8],
        limits: Limits,
        host: Option<&'host mut dyn Host>,
        kernel_width: usize,
    ) -> Result<Self, Error> {
        let verified = gvm_bytecode::load(bytes, limits)?;
        let (module, requirements, mut budget) = verified.into_parts();
        let module_bytes = budget.used;

        // 実行領域の準備中も、ロード元入力との共存をピークに含める。
        budget.charge(bytes.len())?;
        budget.charge(size_of::<Self>() - size_of::<Module>())?;
        let mut registers = budget.vector(requirements.stack_words)?;
        registers.resize(requirements.stack_words, 0);
        let kernel_words = requirements
            .kernel_words
            .checked_mul(kernel_width)
            .ok_or(Error::new("MemoryLimit", "kernel workspace size overflow"))?;
        let mut kernel_registers = budget.vector(kernel_words)?;
        kernel_registers.resize(kernel_words, 0);
        let mut kernel_masks = budget.vector(requirements.kernel_instructions)?;
        kernel_masks.resize(requirements.kernel_instructions, 0);
        let mut frames = budget.vector(requirements.call_depth)?;
        frames.resize(requirements.call_depth, Frame::default());
        // 型付きレジスター番号を密なワード領域へ変換する表は準備時だけ作る。
        let mut register_offsets = budget.vector(module.functions.len())?;
        for function in &module.functions {
            register_offsets.push(layout(
                function.registers.iter().copied(),
                &module,
                &mut budget,
            )?);
        }
        let mut record_offsets = budget.vector(module.structures.len())?;
        for record in &module.structures {
            record_offsets.push(layout(
                record.fields.iter().map(|f| f.ty),
                &module,
                &mut budget,
            )?);
        }
        // 幅1は元の命令を直接実行する。幅64の派生表も同じ所有メモリ上限で確保する。
        let mut plans = budget.vector(
            if kernel_width != 1 && requirements.kernel_instructions != 0 {
                module.functions.len()
            } else {
                0
            },
        )?;
        if plans.capacity() != 0 {
            for (function, offsets) in module.functions.iter().zip(&register_offsets) {
                plans.push(batch::Plan::new(
                    &module,
                    function,
                    offsets,
                    &record_offsets,
                    &mut budget,
                )?);
            }
        }
        let mut state_offsets = budget.vector(module.states.len() + 1)?;
        state_offsets.push(0);
        for value in &module.states {
            state_offsets.push(state_offsets.last().unwrap() + value.ty.words());
        }
        let mut states = budget.vector(*state_offsets.last().unwrap())?;
        for value in &module.states {
            states.extend_from_slice(&value.words()[..value.ty.words()]);
        }
        let mut pools = budget.vector(module.pools.len())?;
        for definition in &module.pools {
            pools.push(pool::Pool::new(
                &module.structures[usize::from(definition.record)],
                definition.capacity,
                &mut budget,
            )?);
        }
        // ホストの登録順に依存せず照合し、実行時には解決済み番号だけを使う。
        let bindings = host.as_ref().map_or(&[][..], |h| h.imports());
        if bindings.len() > usize::from(NONE) {
            return Err(Error::new("InvalidImport", "too many host bindings"));
        }
        let saved = budget.used;
        let mut names = budget.vector::<usize>(bindings.len())?;
        names.extend(0..bindings.len());
        names.sort_unstable_by_key(|i| bindings[*i].name.as_str());
        if names
            .windows(2)
            .any(|p| bindings[p[0]].name == bindings[p[1]].name)
        {
            return Err(Error::new("DuplicateImport", "duplicate host binding"));
        }
        let mut import_indices = budget.vector(module.imports.len())?;
        for import in &module.imports {
            let entry = names
                .binary_search_by_key(&import.name.as_str(), |i| bindings[*i].name.as_str())
                .map_err(|_| {
                    Error::new("ImportNotFound", "required host function is not registered")
                })?;
            let index = names[entry];
            let binding = &bindings[index];
            if binding.version != import.version
                || binding.parameters != import.parameters
                || binding.result != import.result
            {
                return Err(Error::new(
                    "ImportSignatureMismatch",
                    "host signature or connection version differs",
                ));
            }
            import_indices.push(index as u16);
        }
        let names_bytes = names.capacity() * size_of::<usize>();
        drop(names);
        budget.release(names_bytes);
        debug_assert!(budget.used >= saved);
        let maximum = module
            .imports
            .iter()
            .map(|i| i.parameters.len())
            .max()
            .unwrap_or(0);
        let mut import_arguments = budget.vector(maximum)?;
        import_arguments.resize(maximum, Value::u32(0));
        let plan_bytes = plans.capacity() * size_of::<batch::Plan>()
            + plans.iter().map(batch::Plan::bytes).sum::<usize>();
        let before_worker = budget.used;
        let plans = batch::Plans::prepare(&module, &register_offsets, plans, &mut budget);
        let worker_bytes = budget.used - before_worker;
        budget.release(bytes.len());

        let mut memory = MemoryUsage {
            module_bytes,
            state_bytes: states.capacity() * size_of::<u32>(),
            pool_data_bytes: pools.iter().map(|p| p.memory().0).sum(),
            pool_removal_bytes: pools.iter().map(|p| p.memory().1).sum(),
            stack_bytes: registers.capacity() * size_of::<u32>()
                + frames.capacity() * size_of::<Frame>(),
            kernel_bytes: kernel_registers.capacity() * size_of::<u32>()
                + kernel_masks.capacity() * size_of::<u64>()
                + plan_bytes
                + worker_bytes,
            management_bytes: 0,
        };
        memory.management_bytes = budget.used
            - memory.module_bytes
            - memory.state_bytes
            - memory.pool_data_bytes
            - memory.pool_removal_bytes
            - memory.stack_bytes
            - memory.kernel_bytes;

        // 関数番号が同じでも、別のVMが発行した識別子は受け付けない。
        static NEXT_INSTANCE: AtomicU64 = AtomicU64::new(1);
        Ok(Self {
            module,
            host,
            import_indices,
            import_arguments,
            registers,
            register_offsets,
            kernel_registers,
            kernel_masks,
            kernel_width,
            plans,
            state_offsets,
            record_offsets,
            states,
            pools,
            frames,
            instance: NEXT_INSTANCE.fetch_add(1, Ordering::Relaxed),
            state: State::Ready,
            diagnostic: None,
            view: None,
            view_generation: 0,
            owner_thread: PhantomData,
            stats: Stats {
                owned_bytes: budget.used,
                peak_owned_bytes: budget.peak,
                stack_words: requirements.stack_words,
                call_depth: requirements.call_depth,
                fuel_remaining: 0,
                memory,
            },
        })
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// 同時に一つの集合だけを借用する。ビューの生存中はVMを変更できない。
    ///
    /// ```compile_fail
    /// fn borrowed(vm: &mut gvm_runtime::Vm<'_>) {
    ///     let view = vm.inspect_pool("items").unwrap();
    ///     vm.reset().unwrap();
    ///     let _ = view.len();
    /// }
    /// ```
    pub fn inspect_pool(&mut self, name: &str) -> Result<PoolView<'_, 'host>, Error> {
        let id = self.begin_view(name)?;
        Ok(PoolView { vm: self, id })
    }

    fn begin_view(&mut self, name: &str) -> Result<ViewId, Error> {
        self.require_ready()?;
        let pool = self
            .module
            .pools
            .iter()
            .position(|p| p.name == name)
            .ok_or(Error::new("PoolNotFound", "pool name was not found"))?;
        let generation = self
            .view_generation
            .checked_add(1)
            .ok_or(Error::new("ViewLimit", "view generation exhausted"))?;
        let id = ViewId {
            instance: self.instance,
            generation,
            pool: pool as u32,
        };
        self.view_generation = generation;
        self.view = Some(id);
        self.state = State::Borrowed;
        Ok(id)
    }

    fn check_view(&self, id: ViewId) -> Result<(), Error> {
        if self.state != State::Borrowed || self.view != Some(id) {
            return Err(Error::new(
                "InvalidView",
                "view is stale or belongs to another VM",
            ));
        }
        Ok(())
    }

    fn release_view(&mut self, id: ViewId) -> Result<(), Error> {
        self.check_view(id)?;
        self.view = None;
        self.state = State::Ready;
        Ok(())
    }

    fn view_column(&self, id: ViewId, name: &str, component: u32) -> Result<Column<'_>, Error> {
        self.check_view(id)?;
        let pool = id.pool as usize;
        let record = usize::from(self.module.pools[pool].record);
        let (index, field) = self.module.structures[record]
            .fields
            .iter()
            .enumerate()
            .find(|(_, f)| f.name == name)
            .ok_or(Error::new("UnknownField", "pool field was not found"))?;
        if component as usize >= field.ty.words() {
            return Err(Error::new(
                "InvalidComponent",
                "component is outside field dimensions",
            ));
        }
        let column = self.record_offsets[record][index] + component as usize;
        Ok(self.pools[pool].column(
            column,
            if field.ty.vector() {
                Type::F32
            } else {
                field.ty
            },
        ))
    }

    fn require_ready(&self) -> Result<(), Error> {
        match self.state {
            State::Ready => Ok(()),
            State::Running | State::Borrowed => {
                Err(Error::new("Busy", "VM is running or has a borrowed view"))
            }
            State::Faulted => Err(Error::new("InvalidState", "VM is faulted")),
        }
    }

    pub fn diagnostics(&self) -> Option<Error> {
        self.diagnostic
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    pub fn source(&self) -> &str {
        &self.module.source
    }

    pub fn function_name(&self, index: u16) -> Option<&str> {
        self.module
            .functions
            .get(usize::from(index))
            .map(|f| f.name.as_str())
    }

    /// ReadyのVMから、名前と引数・返り値の型が一致する公開関数を解決する。
    pub fn resolve_export(
        &self,
        name: &str,
        parameters: &[Type],
        result: Option<Type>,
    ) -> Result<Export, Error> {
        self.require_ready()?;

        let (index, f) = self
            .module
            .functions
            .iter()
            .enumerate()
            .find(|(_, f)| f.exported && f.name == name)
            .ok_or(Error::new("ExportNotFound", "exported function not found"))?;
        if parameters != &f.registers[..usize::from(f.parameters)] || result != f.result {
            return Err(Error::new(
                "SignatureMismatch",
                "export signature does not match",
            ));
        }
        Ok(Export {
            instance: self.instance,
            index: index as u16,
        })
    }

    /// 実行領域と診断を初期化する。検証済みモジュールと確保済み領域は再利用する。
    pub fn reset(&mut self) -> Result<(), Error> {
        if matches!(self.state, State::Running | State::Borrowed) {
            return Err(Error::new("Busy", "cannot reset a running or borrowed VM"));
        }

        for (index, initial) in self.module.states.iter().enumerate() {
            write_value(&mut self.states, self.state_offsets[index], *initial);
        }
        for pool in &mut self.pools {
            pool.len = 0;
        }
        self.registers.fill(0);
        self.kernel_registers.fill(0);
        self.kernel_masks.fill(0);
        self.frames.fill(Frame::default());
        self.diagnostic = None;
        self.stats.fuel_remaining = 0;
        self.state = State::Ready;
        Ok(())
    }

    /// 指定したfuel内で公開関数を実行する。事前検証での拒否は状態を変更しない。
    pub fn call(
        &mut self,
        export: Export,
        arguments: &[Value],
        fuel: u64,
    ) -> Result<Option<Value>, Error> {
        // 呼出し前の拒否では、前回の診断や実行状態を変更しない。
        self.require_ready()?;

        if export.instance != self.instance {
            return Err(Error::new("InvalidExport", "export belongs to another VM"));
        }

        if fuel == 0 {
            return Err(Error::new("InvalidFuel", "fuel must be positive"));
        }

        let f = &self.module.functions[usize::from(export.index)];
        if arguments.len() != usize::from(f.parameters)
            || arguments
                .iter()
                .zip(&f.registers)
                .any(|(v, ty)| v.ty != *ty || v.valid() == false)
        {
            return Err(Error::new(
                "InvalidArgument",
                "call arguments do not match export",
            ));
        }

        // 検証が完了してから引数をコピーし、実行中の状態へ切り替える。
        for (index, value) in arguments.iter().enumerate() {
            write_value(
                &mut self.registers,
                self.register_offsets[usize::from(export.index)][index],
                *value,
            );
        }
        self.frames[0] = Frame {
            function: usize::from(export.index),
            pc: 0,
            base: 0,
            destination: NONE,
        };
        self.stats.fuel_remaining = fuel;
        self.state = State::Running;

        let result = self.execute();
        match result {
            Ok(value) => {
                self.state = State::Ready;
                self.diagnostic = None;
                Ok(value)
            }
            Err(error) => {
                self.state = State::Faulted;
                self.diagnostic = Some(error);
                Err(error)
            }
        }
    }

    fn execute(&mut self) -> Result<Option<Value>, Error> {
        let mut depth = 0usize;

        // VMの呼出しは確保済みフレームで管理し、ホスト側では再帰しない。
        loop {
            let frame = self.frames[depth];
            let f = &self.module.functions[frame.function];
            let i = f.code[frame.pc];
            let offsets = &self.register_offsets[frame.function];
            let frame_words = *offsets.last().unwrap();
            let word_count =
                |register: u16| offsets[usize::from(register) + 1] - offsets[usize::from(register)];
            let locate = |e: Error| e.at(frame.function, frame.pc, f.positions[frame.pc]);

            // 値コピーを含む費用を、レジスターや命令位置を更新する前に差し引く。
            let cost = match i.op {
                Op::Copy => 1 + word_count(i.a) as u64,
                Op::StateLoad => state_cost(word_count(i.a)),
                Op::StateStore => state_cost(word_count(i.b)),
                Op::Call => {
                    1 + self.register_offsets[usize::from(i.b)]
                        [usize::from(self.module.functions[usize::from(i.b)].parameters)]
                        as u64
                }
                Op::Return => {
                    1 + if i.a == NONE {
                        0
                    } else {
                        word_count(i.a) as u64
                    }
                }
                Op::ForEach | Op::ParallelFor => 1 + self.pools[usize::from(i.a)].len as u64,
                Op::PoolPush => {
                    let pool = &self.pools[usize::from(i.b)];
                    1 + if pool.len == pool.capacity {
                        0
                    } else {
                        word_count(i.c) as u64
                    }
                }
                Op::PoolGet | Op::PoolSet => 1 + word_count(i.a) as u64,
                Op::Construct | Op::FieldLoad => 1 + word_count(i.a) as u64,
                Op::FieldStore => 1 + word_count(i.b) as u64,
                Op::CallImport => {
                    let import = &self.module.imports[usize::from(i.b)];
                    1 + import
                        .parameters
                        .iter()
                        .map(|ty| ty.words() as u64)
                        .sum::<u64>()
                        + import.result.map_or(0, |ty| ty.words() as u64)
                }
                Op::Const => word_count(i.a) as u64,
                op if op.unary() || op.binary() => {
                    let words = word_count(i.b) as u64;
                    if op == Op::Dot { 2 * words - 1 } else { words }
                }
                _ => 1,
            };
            if self.stats.fuel_remaining < cost {
                return Err(locate(Error::new(
                    "FuelExhausted",
                    "execution budget exhausted",
                )));
            }
            self.stats.fuel_remaining -= cost;
            self.frames[depth].pc += 1;

            let a = frame.base + offsets.get(usize::from(i.a)).copied().unwrap_or(0);
            let b = frame.base + offsets.get(usize::from(i.b)).copied().unwrap_or(0);
            let c = frame.base + offsets.get(usize::from(i.c)).copied().unwrap_or(0);
            match i.op {
                Op::Const => write_value(
                    &mut self.registers,
                    a,
                    self.module.constants[usize::from(i.b)],
                ),
                Op::Copy => {
                    let words = word_count(i.a);
                    self.registers.copy_within(b..b + words, a);
                }
                Op::StateLoad => {
                    let start = self.state_offsets[usize::from(i.b)];
                    let words = word_count(i.a);
                    self.registers[a..a + words]
                        .copy_from_slice(&self.states[start..start + words]);
                }
                Op::StateStore => {
                    let start = self.state_offsets[usize::from(i.a)];
                    let words = word_count(i.b);
                    self.states[start..start + words]
                        .copy_from_slice(&self.registers[b..b + words]);
                }
                Op::ForEach | Op::ParallelFor => {
                    let index = usize::from(i.b);
                    let kernel_function = &self.module.functions[index];
                    let kernel_offsets = &self.register_offsets[index];
                    let captures =
                        kernel_offsets[usize::from(kernel_function.parameters)] - kernel_offsets[1];
                    let pool = &mut self.pools[usize::from(i.a)];
                    let captures = &self.registers[c..c + captures];
                    if let Some((plan, worker)) = self.plans.get(index, i.op) {
                        batch::execute(
                            &self.module,
                            index,
                            kernel_offsets,
                            &self.record_offsets,
                            plan,
                            worker,
                            pool,
                            captures,
                            &mut self.kernel_registers,
                            &mut self.kernel_masks,
                            &mut self.stats.fuel_remaining,
                        )
                    } else {
                        let execute = if self.kernel_width == 1 {
                            kernel::execute::<1>
                        } else {
                            kernel::execute::<{ kernel::WIDTH }>
                        };
                        execute(
                            &self.module,
                            index,
                            kernel_offsets,
                            &self.record_offsets,
                            pool,
                            captures,
                            &mut self.kernel_registers,
                            &mut self.kernel_masks,
                            &mut self.stats.fuel_remaining,
                            0,
                        )
                    }
                    .map_err(|e| if e.position.is_some() { e } else { locate(e) })?;
                }
                Op::PoolLen => self.registers[a] = self.pools[usize::from(i.b)].len as u32,
                Op::PoolCapacity => {
                    self.registers[a] = self.pools[usize::from(i.b)].capacity as u32
                }
                Op::PoolClear => self.pools[usize::from(i.a)].len = 0,
                Op::PoolPush => {
                    let result =
                        self.pools[usize::from(i.b)].push(&self.registers[c..c + word_count(i.c)]);
                    self.registers[a] = u32::from(result);
                }
                Op::PoolGet | Op::PoolSet => {
                    let pool = &mut self.pools[usize::from(i.b)];
                    let index = self.registers[c] as usize;
                    pool.check(index).map_err(locate)?;
                    if i.op == Op::PoolGet {
                        pool.read(index, &mut self.registers[a..a + word_count(i.a)]);
                    } else {
                        pool.write(index, &self.registers[a..a + word_count(i.a)]);
                    }
                }
                Op::Construct => {
                    self.registers.copy_within(b..b + word_count(i.a), a);
                }
                Op::FieldLoad | Op::FieldStore => {
                    let record = if i.op == Op::FieldLoad { i.b } else { i.a };
                    let Type::Record(index) = f.registers[usize::from(record)] else {
                        unreachable!()
                    };
                    let offset = self.record_offsets[usize::from(index)][usize::from(i.c)];
                    let (source, destination, words) = if i.op == Op::FieldLoad {
                        (b + offset, a, word_count(i.a))
                    } else {
                        (b, a + offset, word_count(i.b))
                    };
                    self.registers
                        .copy_within(source..source + words, destination);
                }
                Op::ComponentLoad => self.registers[a] = self.registers[b + usize::from(i.c)],
                Op::ComponentStore => self.registers[a + usize::from(i.c)] = self.registers[b],
                op if op.unary() || op.binary() => {
                    let left =
                        Value::from_words(f.registers[usize::from(i.b)], &self.registers[b..]);
                    let right = if op.binary() {
                        Some(Value::from_words(
                            f.registers[usize::from(i.c)],
                            &self.registers[c..],
                        ))
                    } else {
                        None
                    };
                    let value = arithmetic::evaluate(op, left, right).map_err(locate)?;
                    write_value(&mut self.registers, a, value);
                }
                Op::Jump => self.frames[depth].pc = i.target(),
                Op::Branch => {
                    if self.registers[a] == 0 {
                        self.frames[depth].pc = i.target();
                    }
                }
                Op::Call => {
                    // 呼出し元の直後に子の領域を置く。必要な最大容量は検証済み。
                    let base = frame.base + frame_words;
                    let target = &self.module.functions[usize::from(i.b)];
                    self.registers.copy_within(
                        c..c + self.register_offsets[usize::from(i.b)]
                            [usize::from(target.parameters)],
                        base,
                    );
                    depth += 1;
                    self.frames[depth] = Frame {
                        function: usize::from(i.b),
                        pc: 0,
                        base,
                        destination: i.a,
                    };
                }
                Op::CallImport => {
                    // 作成時に確保した型付き引数領域を共用する。再入は禁止なので一つで足りる。
                    let index = usize::from(i.b);
                    let import = &self.module.imports[index];
                    for (offset, ty) in import.parameters.iter().enumerate() {
                        let start = frame.base + offsets[usize::from(i.c) + offset];
                        self.import_arguments[offset] =
                            Value::from_words(*ty, &self.registers[start..]);
                    }
                    let result = self
                        .host
                        .as_deref_mut()
                        .expect("imports were bound")
                        .call(
                            self.import_indices[index],
                            &self.import_arguments[..import.parameters.len()],
                        )
                        .map_err(|code| {
                            let mut error = Error::new("HostFailure", "host function failed");
                            error.detail = code;
                            locate(error)
                        })?;
                    if result.map(|v| v.ty) != import.result
                        || result.is_some_and(|v| v.valid() == false)
                    {
                        return Err(locate(Error::new(
                            "InvalidHostResult",
                            "host result differs from declared type or value range",
                        )));
                    }
                    if let Some(value) = result {
                        write_value(&mut self.registers, a, value);
                    }
                }
                Op::Return => {
                    // 内部の構造体返却はワードを直接コピーし、API用の3成分値へ狭めない。
                    if depth == 0 {
                        return Ok(f
                            .result
                            .map(|ty| Value::from_words(ty, &self.registers[a..])));
                    }
                    depth -= 1;
                    if f.result.is_some() {
                        let parent = self.frames[depth];
                        let destination = parent.base
                            + self.register_offsets[parent.function]
                                [usize::from(frame.destination)];
                        self.registers
                            .copy_within(a..a + word_count(i.a), destination);
                    }
                }
                Op::Trap => {
                    let mut error = Error::new("Trap", "program requested a trap");
                    error.detail = self.registers[a];
                    return Err(locate(error));
                }
                _ => unreachable!("verified opcode"),
            }
        }
    }
}

fn write_value(words: &mut [u32], offset: usize, value: Value) {
    // scalarの頻出経路では可変長コピーを挟まず、1ワードだけを格納する。
    if value.ty.vector() {
        words[offset..offset + value.ty.words()]
            .copy_from_slice(&value.words()[..value.ty.words()]);
    } else {
        words[offset] = value.bits;
    }
}

fn layout(
    types: impl ExactSizeIterator<Item = Type>,
    module: &Module,
    budget: &mut gvm_bytecode::Budget,
) -> Result<Vec<usize>, Error> {
    let mut offsets = budget.vector(types.len() + 1)?;
    offsets.push(0usize);
    for ty in types {
        let next = offsets
            .last()
            .unwrap()
            .checked_add(module.words(ty))
            .ok_or(Error::new("MemoryLimit", "register layout overflow"))?;
        offsets.push(next);
    }
    Ok(offsets)
}

fn state_cost(words: usize) -> u64 {
    if words == 1 { 1 } else { 1 + words as u64 }
}
