//! C ABIの検証・所有権・値変換。実行処理はRust用と同じVmを使う。
//!
//! 有効なアラインメント・領域・寿命と、入出力が重ならないことは呼出し側の責任。
//! 不正アドレスや破棄後ハンドルの救済は行わない。panicはextern Cでプロセスを終了する。

use crate::{Column, Diagnostic, Export, Host, State, ViewId, Vm};
use gvm_bytecode::{Budget, Import, Limits, Type, Value};
use std::{
    alloc::Layout,
    cell::{Cell, UnsafeCell},
    ffi::c_void,
    mem::ManuallyDrop,
    ptr, slice,
    thread::ThreadId,
};

pub const OK: u32 = 0;
pub const INVALID_ARGUMENT: u32 = 1;
pub const INVALID_STATE: u32 = 2;
pub const BUSY: u32 = 3;
pub const WRONG_THREAD: u32 = 4;
pub const ERROR: u32 = 5;
pub const BUFFER_TOO_SMALL: u32 = 6;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GvmValue {
    pub ty: u32,
    pub words: [u32; 3],
}

impl GvmValue {
    fn from_value(value: Option<Value>) -> Self {
        value.map_or(
            Self {
                ty: 4,
                words: [0; 3],
            },
            |v| Self {
                ty: v.ty.word(),
                words: v.words(),
            },
        )
    }

    fn value(self) -> Result<Option<Value>, Diagnostic> {
        if self.ty == 4 && self.words != [0; 3] {
            return Err(invalid());
        }
        if self.ty == 4 {
            return Ok(None);
        }
        let value = Value {
            ty: host_type(self.ty).map_err(|_| invalid())?,
            bits: self.words[0],
            extra: [self.words[1], self.words[2]],
        };
        if value.valid() == false {
            return Err(invalid());
        }
        Ok(Some(value))
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GvmLimits {
    pub max_module_bytes: u64,
    pub max_owned_bytes: u64,
    pub max_call_depth: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GvmExport {
    pub instance: u64,
    pub function: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct GvmPoolView {
    pub instance: u64,
    pub generation: u64,
    pub pool: u32,
    pub reserved: u32,
}

impl GvmPoolView {
    fn id(self) -> Result<ViewId, Diagnostic> {
        if self.reserved != 0 {
            return Err(invalid());
        }
        Ok(ViewId {
            instance: self.instance,
            generation: self.generation,
            pool: self.pool,
        })
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct GvmPoolInfo {
    pub length: u32,
    pub capacity: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GvmColumn {
    pub ty: u32,
    pub stride: u32,
    pub data: *const c_void,
    pub length: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct GvmDiagnostic {
    pub code: [u8; 48],
    pub present: u32,
    pub function: u32,
    pub instruction: u32,
    pub line: u32,
    pub column: u32,
    pub detail: u32,
}

impl GvmDiagnostic {
    pub fn from_error(error: Option<Diagnostic>) -> Self {
        let mut result = Self {
            code: [0; 48],
            present: 0,
            function: u32::MAX,
            instruction: u32::MAX,
            line: u32::MAX,
            column: u32::MAX,
            detail: 0,
        };
        if let Some(error) = error {
            result.present = 1;
            let length = error.code.len().min(47);
            result.code[..length].copy_from_slice(&error.code.as_bytes()[..length]);
            result.function = error.function.map_or(u32::MAX, u32::from);
            result.instruction = error.instruction.unwrap_or(u32::MAX);
            if let Some(position) = error.position {
                result.line = position.line;
                result.column = position.column;
            }
            result.detail = error.detail;
        }
        result
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct GvmStats {
    pub owned_bytes: u64,
    pub peak_owned_bytes: u64,
    pub stack_words: u64,
    pub call_depth: u64,
    pub fuel_remaining: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct GvmMemoryStats {
    pub module_bytes: u64,
    pub state_bytes: u64,
    pub pool_data_bytes: u64,
    pub pool_removal_bytes: u64,
    pub stack_bytes: u64,
    pub kernel_bytes: u64,
    pub management_bytes: u64,
}

pub type Callback = unsafe extern "C" fn(*mut c_void, *const GvmValue, usize, *mut GvmValue) -> u32;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GvmImport {
    pub name: *const u8,
    pub name_length: usize,
    pub version: u32,
    pub parameters: *const u32,
    pub parameter_count: usize,
    pub result_type: u32,
    pub callback: Option<Callback>,
    pub user_data: *mut c_void,
}

struct Binding {
    callback: Callback,
    user_data: *mut c_void,
}
struct CxxHost {
    imports: Vec<Import>,
    bindings: Vec<Binding>,
    arguments: Vec<GvmValue>,
}

impl Host for CxxHost {
    fn imports(&self) -> &[Import] {
        &self.imports
    }

    fn call(&mut self, index: u16, arguments: &[Value]) -> Result<Option<Value>, u32> {
        for (output, value) in self.arguments.iter_mut().zip(arguments) {
            *output = GvmValue::from_value(Some(*value));
        }
        // 未設定の返却値を成功扱いしないため、最初は不正なタグを置く。
        let mut result = GvmValue {
            ty: u32::MAX,
            words: [0; 3],
        };
        let binding = &self.bindings[usize::from(index)];
        let code = unsafe {
            (binding.callback)(
                binding.user_data,
                self.arguments.as_ptr(),
                arguments.len(),
                &mut result,
            )
        };
        if code != 0 {
            return Err(code);
        }
        // 型と値の不正は共通RuntimeがInvalidHostResultにする。
        Ok(match result.value() {
            Ok(value) => value,
            Err(_) => Some(Value {
                ty: Type::Bool,
                bits: 2,
                extra: [0; 2],
            }),
        })
    }
}

/// Cからは中身を参照できない。ホストの安定した領域をVmが借用する。
pub struct Gvm {
    owner: ThreadId,
    busy: Cell<bool>,
    vm: UnsafeCell<ManuallyDrop<Vm<'static>>>,
    host: *mut CxxHost,
    arguments: UnsafeCell<Vec<Value>>,
    parameter_types: UnsafeCell<Vec<Type>>,
    ffi_owned: usize,
    peak_owned: usize,
}

impl Drop for Gvm {
    fn drop(&mut self) {
        // 借用する側を必ず先に破棄し、次にC ABIの接続記述を解放する。
        unsafe {
            ManuallyDrop::drop(self.vm.get_mut());
            drop(Box::from_raw(self.host));
        }
    }
}

struct Guard<'a>(&'a Gvm);
impl Drop for Guard<'_> {
    fn drop(&mut self) {
        self.0.busy.set(false);
    }
}

fn invalid() -> Diagnostic {
    Diagnostic::new("InvalidArgument", "invalid C ABI argument")
}

fn status(error: Diagnostic) -> u32 {
    match error.code {
        "InvalidArgument" => INVALID_ARGUMENT,
        "InvalidState" => INVALID_STATE,
        "Busy" => BUSY,
        "WrongThread" => WRONG_THREAD,
        _ => ERROR,
    }
}

fn valid_pointer<T>(pointer: *const T) -> bool {
    pointer.is_null() == false && (pointer as usize) % align_of::<T>() == 0
}

unsafe fn input<'a, T>(pointer: *const T, count: usize) -> Result<&'a [T], Diagnostic> {
    if count == 0 {
        return Ok(&[]);
    }
    if valid_pointer(pointer) == false || count > isize::MAX as usize / size_of::<T>() {
        return Err(invalid());
    }
    Ok(unsafe { slice::from_raw_parts(pointer, count) })
}

unsafe fn enter<'a>(pointer: *mut Gvm) -> Result<Guard<'a>, Diagnostic> {
    if valid_pointer(pointer) == false {
        return Err(invalid());
    }
    let handle = unsafe { &*pointer };
    // 排他的なVm参照を作る前に検査し、callbackからの再入で参照を重ねない。
    if handle.owner != std::thread::current().id() {
        return Err(Diagnostic::new(
            "WrongThread",
            "VM belongs to another thread",
        ));
    }
    if handle.busy.replace(true) {
        return Err(Diagnostic::new("Busy", "VM call is already active"));
    }
    Ok(Guard(handle))
}

unsafe fn report(result: Result<(), Diagnostic>, error: *mut GvmDiagnostic) -> u32 {
    if error.is_null() == false {
        unsafe {
            error.write(GvmDiagnostic::from_error(result.as_ref().err().copied()));
        }
    }
    result.map_or_else(status, |_| OK)
}

// Box::newの確保失敗によるabortを避け、作成時の通常失敗として返す。
fn try_box<T>(value: T) -> Result<Box<T>, Diagnostic> {
    let pointer = unsafe { std::alloc::alloc(Layout::new::<T>()) as *mut T };
    if pointer.is_null() {
        return Err(Diagnostic::new(
            "AllocationFailed",
            "cannot allocate C ABI handle",
        ));
    }
    unsafe {
        pointer.write(value);
        Ok(Box::from_raw(pointer))
    }
}

fn result_type(word: u32) -> Result<Option<Type>, Diagnostic> {
    if word == 4 {
        Ok(None)
    } else {
        host_type(word).map(Some).map_err(|_| invalid())
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn gvm_get_abi_version() -> u32 {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn gvm_default_limits() -> GvmLimits {
    let limits = Limits::default();
    GvmLimits {
        max_module_bytes: limits.max_module_bytes as u64,
        max_owned_bytes: limits.max_owned_bytes as u64,
        max_call_depth: limits.max_call_depth as u64,
    }
}

/// 作成時に入力を検査し、成功するまでハンドルを公開しない。
/// # Safety
/// ヘッダーに記載した領域・寿命・非重複条件を守ること。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gvm_create(
    abi_version: u32,
    bytes: *const u8,
    byte_count: usize,
    limits: GvmLimits,
    imports: *const GvmImport,
    import_count: usize,
    output: *mut *mut Gvm,
    error: *mut GvmDiagnostic,
) -> u32 {
    if valid_pointer(output) == false || (error.is_null() == false && valid_pointer(error) == false)
    {
        return INVALID_ARGUMENT;
    }
    unsafe {
        output.write(ptr::null_mut());
    }
    let result = (|| {
        if abi_version != 1 || import_count > u16::MAX as usize {
            return Err(invalid());
        }
        let mut limits = Limits {
            max_module_bytes: usize::try_from(limits.max_module_bytes).map_err(|_| invalid())?,
            max_owned_bytes: usize::try_from(limits.max_owned_bytes).map_err(|_| invalid())?,
            max_call_depth: usize::try_from(limits.max_call_depth).map_err(|_| invalid())?,
        };
        if byte_count > limits.max_module_bytes {
            return Err(Diagnostic::new("ModuleLimit", "module exceeds byte limit"));
        }
        let bytes = unsafe { input(bytes, byte_count)? };
        let descriptors = unsafe { input(imports, import_count)? };
        let mut budget = Budget::new(limits.max_owned_bytes);
        budget.charge(size_of::<Gvm>() - size_of::<Vm<'static>>() + size_of::<CxxHost>())?;
        let mut host = CxxHost {
            imports: budget.vector(import_count)?,
            bindings: budget.vector(import_count)?,
            arguments: Vec::new(),
        };
        let mut maximum = 0usize;
        for descriptor in descriptors {
            let callback = descriptor.callback.ok_or_else(invalid)?;
            if descriptor.parameter_count > u16::MAX as usize || descriptor.version != 1 {
                return Err(invalid());
            }
            let name = unsafe { input(descriptor.name, descriptor.name_length)? };
            let name_text = std::str::from_utf8(name).map_err(|_| invalid())?;
            if name_text.is_empty()
                || name_text.bytes().enumerate().any(|(i, c)| {
                    c != b'_'
                        && if i == 0 {
                            c.is_ascii_alphabetic() == false
                        } else {
                            c.is_ascii_alphanumeric() == false
                        }
                })
            {
                return Err(invalid());
            }
            let mut owned_name = budget.vector(name.len())?;
            owned_name.extend_from_slice(name);
            let source_types = unsafe { input(descriptor.parameters, descriptor.parameter_count)? };
            let mut parameters = budget.vector(source_types.len())?;
            for word in source_types {
                parameters.push(host_type(*word).map_err(|_| invalid())?);
            }
            maximum = maximum.max(parameters.len());
            host.imports.push(Import {
                name: String::from_utf8(owned_name).map_err(|_| invalid())?,
                version: descriptor.version,
                parameters,
                result: result_type(descriptor.result_type)?,
            });
            host.bindings.push(Binding {
                callback,
                user_data: descriptor.user_data,
            });
        }
        host.arguments = budget.vector(maximum)?;
        host.arguments.resize(maximum, GvmValue::from_value(None));

        // exportの引数数に必要な変換領域も作成時に確保する。
        // 一度だけ共通の検証を行うため、最大値は作成済みVmから取得する。
        let host_pointer = Box::into_raw(try_box(host)?);
        let host_ref = unsafe { &mut *host_pointer };
        let ffi_base = budget.used;
        limits.max_owned_bytes = limits
            .max_owned_bytes
            .checked_sub(ffi_base)
            .ok_or_else(invalid)?;
        let prepared = Vm::new_with_imports(bytes, limits, host_ref);
        let vm = match prepared {
            Ok(vm) => vm,
            Err(error) => {
                unsafe {
                    drop(Box::from_raw(host_pointer));
                }
                return Err(error);
            }
        };
        // ここからは一時所有者が失敗時にもVm→hostの順で片付ける。
        let mut handle = Gvm {
            owner: std::thread::current().id(),
            busy: Cell::new(false),
            vm: UnsafeCell::new(ManuallyDrop::new(vm)),
            host: host_pointer,
            arguments: UnsafeCell::new(Vec::new()),
            parameter_types: UnsafeCell::new(Vec::new()),
            ffi_owned: ffi_base,
            peak_owned: 0,
        };
        let vm = unsafe { &**handle.vm.get() };
        let maximum = vm
            .module
            .functions
            .iter()
            .filter(|f| f.exported)
            .map(|f| usize::from(f.parameters))
            .max()
            .unwrap_or(0);
        budget.charge(vm.stats.owned_bytes)?;
        let mut arguments = budget.vector(maximum)?;
        arguments.resize(maximum, Value::u32(0));
        let mut parameters = budget.vector(maximum)?;
        parameters.resize(maximum, Type::Bool);
        handle.ffi_owned +=
            arguments.capacity() * size_of::<Value>() + parameters.capacity() * size_of::<Type>();
        handle.peak_owned =
            (vm.stats.peak_owned_bytes + ffi_base).max(vm.stats.owned_bytes + handle.ffi_owned);
        *handle.arguments.get_mut() = arguments;
        *handle.parameter_types.get_mut() = parameters;
        unsafe {
            output.write(Box::into_raw(try_box(handle)?));
        }
        Ok(())
    })();
    unsafe { report(result, error) }
}

/// 名前と期待署名からexportを解決する。変換領域は作成時のものを再利用する。
/// # Safety
/// ヘッダーに記載した領域・寿命・非重複条件を守ること。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gvm_resolve_export(
    pointer: *mut Gvm,
    name: *const u8,
    name_length: usize,
    parameters: *const u32,
    parameter_count: usize,
    result: u32,
    output: *mut GvmExport,
    error: *mut GvmDiagnostic,
) -> u32 {
    if valid_pointer(output) == false || (error.is_null() == false && valid_pointer(error) == false)
    {
        return INVALID_ARGUMENT;
    }
    let result = (|| {
        let guard = unsafe { enter(pointer)? };
        let vm = unsafe { &**guard.0.vm.get() };
        let scratch = unsafe { &mut *guard.0.parameter_types.get() };
        if parameter_count > scratch.len() {
            return Err(Diagnostic::new("SignatureMismatch", "too many parameters"));
        }
        let name =
            std::str::from_utf8(unsafe { input(name, name_length)? }).map_err(|_| invalid())?;
        let words = unsafe { input(parameters, parameter_count)? };
        for (target, word) in scratch.iter_mut().zip(words) {
            *target = host_type(*word).map_err(|_| invalid())?;
        }
        let export = vm.resolve_export(name, &scratch[..parameter_count], result_type(result)?)?;
        unsafe {
            output.write(GvmExport {
                instance: export.instance,
                function: u32::from(export.index),
                reserved: 0,
            });
        }
        Ok(())
    })();
    unsafe { report(result, error) }
}

/// 呼出し前の拒否ではVmの状態と前回の実行時診断を変えない。
/// # Safety
/// ヘッダーに記載した領域・寿命・非重複条件を守ること。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gvm_call(
    pointer: *mut Gvm,
    function: GvmExport,
    arguments: *const GvmValue,
    argument_count: usize,
    fuel: u64,
    output: *mut GvmValue,
    error: *mut GvmDiagnostic,
) -> u32 {
    if valid_pointer(output) == false || (error.is_null() == false && valid_pointer(error) == false)
    {
        return INVALID_ARGUMENT;
    }
    let result = (|| {
        let guard = unsafe { enter(pointer)? };
        let vm = unsafe { &mut **guard.0.vm.get() };
        if function.reserved != 0
            || function.function >= u32::from(u16::MAX)
            || vm
                .module
                .functions
                .get(function.function as usize)
                .is_none_or(|f| f.exported == false)
        {
            return Err(Diagnostic::new(
                "InvalidExport",
                "invalid export identifier",
            ));
        }
        let scratch = unsafe { &mut *guard.0.arguments.get() };
        if argument_count > scratch.len() {
            return Err(invalid());
        }
        let arguments = unsafe { input(arguments, argument_count)? };
        for (target, value) in scratch.iter_mut().zip(arguments) {
            *target = value.value()?.ok_or_else(invalid)?;
        }
        let value = vm.call(
            Export {
                instance: function.instance,
                index: function.function as u16,
            },
            &scratch[..argument_count],
            fuel,
        )?;
        unsafe {
            output.write(GvmValue::from_value(value));
        }
        Ok(())
    })();
    unsafe { report(result, error) }
}

/// # Safety
/// ハンドルと出力先は有効で重複せず、生成スレッドから呼ぶこと。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gvm_get_state(pointer: *mut Gvm, output: *mut u32) -> u32 {
    if valid_pointer(output) == false {
        return INVALID_ARGUMENT;
    }
    let guard = match unsafe { enter(pointer) } {
        Ok(v) => v,
        Err(e) => return status(e),
    };
    let vm = unsafe { &**guard.0.vm.get() };
    unsafe {
        output.write(match vm.state() {
            State::Ready => 0,
            State::Running => 1,
            State::Faulted => 2,
            State::Borrowed => 3,
        });
    }
    OK
}

/// # Safety
/// ハンドルと出力先は有効で重複せず、生成スレッドから呼ぶこと。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gvm_get_diagnostic(pointer: *mut Gvm, output: *mut GvmDiagnostic) -> u32 {
    if valid_pointer(output) == false {
        return INVALID_ARGUMENT;
    }
    let guard = match unsafe { enter(pointer) } {
        Ok(v) => v,
        Err(e) => return status(e),
    };
    unsafe {
        output.write(GvmDiagnostic::from_error(
            (&**guard.0.vm.get()).diagnostics(),
        ));
    }
    OK
}

/// # Safety
/// ハンドルと出力先は有効で重複せず、生成スレッドから呼ぶこと。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gvm_get_stats(pointer: *mut Gvm, output: *mut GvmStats) -> u32 {
    if valid_pointer(output) == false {
        return INVALID_ARGUMENT;
    }
    let guard = match unsafe { enter(pointer) } {
        Ok(v) => v,
        Err(e) => return status(e),
    };
    let stats = unsafe { (&**guard.0.vm.get()).stats() };
    unsafe {
        output.write(GvmStats {
            owned_bytes: (stats.owned_bytes + guard.0.ffi_owned) as u64,
            peak_owned_bytes: guard.0.peak_owned as u64,
            stack_words: stats.stack_words as u64,
            call_depth: stats.call_depth as u64,
            fuel_remaining: stats.fuel_remaining,
        });
    }
    OK
}

/// # Safety
/// ハンドルと出力先は有効で重複せず、生成スレッドから呼ぶこと。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gvm_get_memory_stats(
    pointer: *mut Gvm,
    output: *mut GvmMemoryStats,
) -> u32 {
    if valid_pointer(output) == false {
        return INVALID_ARGUMENT;
    }
    let guard = match unsafe { enter(pointer) } {
        Ok(v) => v,
        Err(e) => return status(e),
    };
    let memory = unsafe { (&**guard.0.vm.get()).stats().memory };
    unsafe {
        output.write(GvmMemoryStats {
            module_bytes: memory.module_bytes as u64,
            state_bytes: memory.state_bytes as u64,
            pool_data_bytes: memory.pool_data_bytes as u64,
            pool_removal_bytes: memory.pool_removal_bytes as u64,
            stack_bytes: memory.stack_bytes as u64,
            kernel_bytes: memory.kernel_bytes as u64,
            management_bytes: (memory.management_bytes + guard.0.ffi_owned) as u64,
        });
    }
    OK
}

/// # Safety
/// 有効なハンドルと任意の診断出力先を生成スレッドから渡すこと。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gvm_reset(pointer: *mut Gvm, error: *mut GvmDiagnostic) -> u32 {
    if error.is_null() == false && valid_pointer(error) == false {
        return INVALID_ARGUMENT;
    }
    let result = (|| {
        let guard = unsafe { enter(pointer)? };
        unsafe { (&mut **guard.0.vm.get()).reset() }
    })();
    unsafe { report(result, error) }
}

/// # Safety
/// 有効なハンドルを生成スレッドから一度だけ渡すこと。成功後は再利用しない。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gvm_destroy(pointer: *mut Gvm) -> u32 {
    let guard = match unsafe { enter(pointer) } {
        Ok(v) => v,
        Err(e) => return status(e),
    };
    if unsafe { (&**guard.0.vm.get()).state() } == State::Borrowed {
        return BUSY;
    }
    drop(guard);
    unsafe {
        drop(Box::from_raw(pointer));
    }
    OK
}

/// # Safety
/// 入出力は有効で重複せず、返されたビューを同じスレッドで解放すること。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gvm_inspect_pool(
    pointer: *mut Gvm,
    name: *const u8,
    name_length: usize,
    output: *mut GvmPoolView,
    info: *mut GvmPoolInfo,
    error: *mut GvmDiagnostic,
) -> u32 {
    if valid_pointer(output) == false
        || valid_pointer(info) == false
        || (error.is_null() == false && valid_pointer(error) == false)
    {
        return INVALID_ARGUMENT;
    }
    let result = (|| {
        let guard = unsafe { enter(pointer)? };
        let name =
            std::str::from_utf8(unsafe { input(name, name_length)? }).map_err(|_| invalid())?;
        let vm = unsafe { &mut **guard.0.vm.get() };
        let id = vm.begin_view(name)?;
        let pool = &vm.pools[id.pool as usize];
        unsafe {
            output.write(GvmPoolView {
                instance: id.instance,
                generation: id.generation,
                pool: id.pool,
                reserved: 0,
            });
            info.write(GvmPoolInfo {
                length: pool.len as u32,
                capacity: pool.capacity as u32,
            });
        }
        Ok(())
    })();
    unsafe { report(result, error) }
}

/// # Safety
/// 列ポインターはビューの解放まで読み取り専用。解放後に保持・参照しないこと。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gvm_get_pool_column(
    pointer: *mut Gvm,
    view: GvmPoolView,
    field: *const u8,
    field_length: usize,
    component: u32,
    output: *mut GvmColumn,
    error: *mut GvmDiagnostic,
) -> u32 {
    if valid_pointer(output) == false || (error.is_null() == false && valid_pointer(error) == false)
    {
        return INVALID_ARGUMENT;
    }
    let result = (|| {
        let guard = unsafe { enter(pointer)? };
        let field =
            std::str::from_utf8(unsafe { input(field, field_length)? }).map_err(|_| invalid())?;
        let vm = unsafe { &**guard.0.vm.get() };
        let (ty, stride, data, length) = match vm.view_column(view.id()?, field, component)? {
            Column::Bool(values) => (Type::Bool, 1, values.as_ptr().cast(), values.len()),
            Column::I32(values) => (Type::I32, 4, values.as_ptr().cast(), values.len()),
            Column::U32(values) => (Type::U32, 4, values.as_ptr().cast(), values.len()),
            Column::F32(values) => (Type::F32, 4, values.as_ptr().cast(), values.len()),
        };
        unsafe {
            output.write(GvmColumn {
                ty: ty.word(),
                stride,
                data,
                length: length as u64,
            });
        }
        Ok(())
    })();
    unsafe { report(result, error) }
}

/// # Safety
/// 有効なハンドルと、そのVMが発行した未解放のビューを生成スレッドから渡すこと。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gvm_release_view(
    pointer: *mut Gvm,
    view: GvmPoolView,
    error: *mut GvmDiagnostic,
) -> u32 {
    if error.is_null() == false && valid_pointer(error) == false {
        return INVALID_ARGUMENT;
    }
    let result = (|| {
        let guard = unsafe { enter(pointer)? };
        unsafe { (&mut **guard.0.vm.get()).release_view(view.id()?) }
    })();
    unsafe { report(result, error) }
}

unsafe fn copy_name(
    pointer: *mut Gvm,
    function: Option<u32>,
    buffer: *mut u8,
    capacity: usize,
    required: *mut usize,
) -> u32 {
    if valid_pointer(required) == false
        || (capacity != 0 && valid_pointer(buffer) == false)
        || capacity > isize::MAX as usize
    {
        return INVALID_ARGUMENT;
    }
    let guard = match unsafe { enter(pointer) } {
        Ok(v) => v,
        Err(e) => return status(e),
    };
    let vm = unsafe { &**guard.0.vm.get() };
    let name = match function {
        None => vm.source(),
        Some(index) => {
            let Some(name) = u16::try_from(index).ok().and_then(|i| vm.function_name(i)) else {
                return INVALID_ARGUMENT;
            };
            name
        }
    };
    unsafe {
        required.write(name.len() + 1);
    }
    if capacity < name.len() + 1 {
        return BUFFER_TOO_SMALL;
    }
    unsafe {
        ptr::copy_nonoverlapping(name.as_ptr(), buffer, name.len());
        buffer.add(name.len()).write(0);
    }
    OK
}

/// # Safety
/// ヘッダーに記載した領域・寿命・非重複条件を守ること。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gvm_copy_source_name(
    pointer: *mut Gvm,
    buffer: *mut u8,
    capacity: usize,
    required: *mut usize,
) -> u32 {
    unsafe { copy_name(pointer, None, buffer, capacity, required) }
}

/// # Safety
/// ヘッダーに記載した領域・寿命・非重複条件を守ること。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gvm_copy_function_name(
    pointer: *mut Gvm,
    function: u32,
    buffer: *mut u8,
    capacity: usize,
    required: *mut usize,
) -> u32 {
    unsafe { copy_name(pointer, Some(function), buffer, capacity, required) }
}

fn host_type(word: u32) -> Result<Type, Diagnostic> {
    let ty = Type::from_word(word)?;
    if ty.host_value() == false {
        return Err(invalid());
    }
    Ok(ty)
}
