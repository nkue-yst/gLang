//! 命令の型・初期化・呼出し関係を検証し、実行に必要な最大領域を求める。

use crate::*;

fn reg(function: &Function, index: u16) -> Result<Type, Error> {
    function
        .registers
        .get(usize::from(index))
        .copied()
        .ok_or(Error::new(
            "InvalidRegister",
            "register index is out of range",
        ))
}

// 制御フローの到達可否にかかわらず、不正なoperandと予約値を拒否する。
fn signature(module: &Module, f: &Function, i: Instruction) -> Result<(), Error> {
    let bad = || {
        Error::new(
            "InvalidOperand",
            "invalid operand, reserved value or signature",
        )
    };
    match i.op {
        Op::Const => {
            if i.c != 0
                || module.constants.get(usize::from(i.b)).map(|v| v.ty) != Some(reg(f, i.a)?)
            {
                return Err(bad());
            }
        }
        Op::StateLoad | Op::StateStore => {
            let (register, start) = if i.op == Op::StateLoad {
                (i.a, usize::from(i.b))
            } else {
                (i.b, usize::from(i.a))
            };
            let ty = reg(f, register)?;
            if i.c != 0 {
                return Err(bad());
            }
            match ty {
                Type::Record(index) => {
                    let fields = &module.structures[usize::from(index)].fields;
                    let values = module
                        .states
                        .get(start..start + fields.len())
                        .ok_or_else(bad)?;
                    if values.iter().zip(fields).any(|(v, f)| v.ty != f.ty) {
                        return Err(bad());
                    }
                }
                _ if module.states.get(start).map(|v| v.ty) != Some(ty) => return Err(bad()),
                _ => {}
            }
        }
        Op::PoolLen
        | Op::PoolCapacity
        | Op::PoolClear
        | Op::PoolPush
        | Op::PoolGet
        | Op::PoolSet => {
            let index = if i.op == Op::PoolClear { i.a } else { i.b };
            let pool = module.pools.get(usize::from(index)).ok_or_else(bad)?;
            let ty = Type::Record(pool.record);
            match i.op {
                Op::PoolLen | Op::PoolCapacity if i.c == 0 && reg(f, i.a)? == Type::U32 => {}
                Op::PoolClear if i.b == 0 && i.c == 0 => {}
                Op::PoolPush if reg(f, i.a)? == Type::Bool && reg(f, i.c)? == ty => {}
                Op::PoolGet | Op::PoolSet if reg(f, i.a)? == ty && reg(f, i.c)? == Type::U32 => {}
                _ => return Err(bad()),
            }
        }
        Op::ForEach | Op::ParallelFor => {
            let pool = module.pools.get(usize::from(i.a)).ok_or_else(bad)?;
            let kernel = module.functions.get(usize::from(i.b)).ok_or_else(bad)?;
            if f.kernel.is_some()
                || kernel.kernel != Some(i.a)
                || kernel.parameters == 0
                || kernel.registers[0] != Type::Record(pool.record)
            {
                return Err(bad());
            }
            let parameters = &kernel.registers[1..usize::from(kernel.parameters)];
            let start = usize::from(i.c);
            if f.registers.get(start..start + parameters.len()) != Some(parameters)
                || (parameters.is_empty() && i.c != 0)
            {
                return Err(bad());
            }
        }
        Op::Remove => {
            if f.kernel.is_none() || i.a != 0 || i.b != 0 || i.c != 0 {
                return Err(bad());
            }
        }
        Op::Construct => {
            let Type::Record(index) = reg(f, i.a)? else {
                return Err(bad());
            };
            let fields = &module.structures[usize::from(index)].fields;
            let start = usize::from(i.b);
            let values = f
                .registers
                .get(start..start + fields.len())
                .ok_or_else(bad)?;
            if i.c != 0
                || (fields.is_empty() && i.b != 0)
                || values.iter().zip(fields).any(|(ty, f)| *ty != f.ty)
            {
                return Err(bad());
            }
        }
        Op::FieldLoad | Op::FieldStore => {
            let (record, value) = if i.op == Op::FieldLoad {
                (i.b, i.a)
            } else {
                (i.a, i.b)
            };
            let Type::Record(index) = reg(f, record)? else {
                return Err(bad());
            };
            if module.structures[usize::from(index)]
                .fields
                .get(usize::from(i.c))
                .map(|f| f.ty)
                != Some(reg(f, value)?)
            {
                return Err(bad());
            }
        }
        Op::ComponentLoad | Op::ComponentStore => {
            let (vector, scalar) = if i.op == Op::ComponentLoad {
                (i.b, i.a)
            } else {
                (i.a, i.b)
            };
            let ty = reg(f, vector)?;
            if ty.vector() == false
                || usize::from(i.c) >= ty.words()
                || reg(f, scalar)? != Type::F32
            {
                return Err(bad());
            }
        }
        Op::Copy => {
            if i.c != 0 || reg(f, i.a)? != reg(f, i.b)? {
                return Err(bad());
            }
        }
        op if op.unary() => {
            if i.c != 0 || reg(f, i.a)? != op.result_type(reg(f, i.b)?, None)? {
                return Err(bad());
            }
        }
        op if op.binary() => {
            if reg(f, i.a)? != op.result_type(reg(f, i.b)?, Some(reg(f, i.c)?))? {
                return Err(bad());
            }
        }
        Op::Jump => {
            if i.a != 0 || i.target() >= f.code.len() {
                return Err(bad());
            }
        }
        Op::Branch => {
            if reg(f, i.a)? != Type::Bool || i.target() >= f.code.len() {
                return Err(bad());
            }
        }
        Op::Call | Op::CallImport => {
            let (parameters, result) = if i.op == Op::Call {
                let target = module.functions.get(usize::from(i.b)).ok_or_else(bad)?;
                if target.kernel.is_some() {
                    return Err(bad());
                }
                (
                    &target.registers[..usize::from(target.parameters)],
                    target.result,
                )
            } else {
                let target = module.imports.get(usize::from(i.b)).ok_or_else(bad)?;
                (target.parameters.as_slice(), target.result)
            };
            if result
                != (if i.a == NONE {
                    None
                } else {
                    Some(reg(f, i.a)?)
                })
            {
                return Err(bad());
            }

            let start = usize::from(i.c);
            let count = parameters.len();
            if start
                .checked_add(count)
                .is_none_or(|end| end > f.registers.len())
            {
                return Err(bad());
            }

            if &f.registers[start..start + count] != parameters {
                return Err(bad());
            }

            if count == 0 && i.c != 0 {
                return Err(bad());
            }
        }
        Op::Return => {
            if i.b != 0
                || i.c != 0
                || f.result
                    != (if i.a == NONE {
                        None
                    } else {
                        Some(reg(f, i.a)?)
                    })
            {
                return Err(bad());
            }
        }
        Op::Trap => {
            if i.b != 0 || i.c != 0 || reg(f, i.a)? != Type::U32 {
                return Err(bad());
            }
        }
        _ => return Err(bad()),
    }
    Ok(())
}

fn write_register(i: Instruction) -> Option<u16> {
    if matches!(
        i.op,
        Op::Const
            | Op::Copy
            | Op::StateLoad
            | Op::ComponentLoad
            | Op::FieldLoad
            | Op::Construct
            | Op::PoolLen
            | Op::PoolCapacity
            | Op::PoolPush
            | Op::PoolGet
    ) || i.op.unary()
        || i.op.binary()
        || (matches!(i.op, Op::Call | Op::CallImport) && i.a != NONE)
    {
        Some(i.a)
    } else {
        None
    }
}

fn successors(i: Instruction, pc: usize, length: usize) -> Result<[Option<usize>; 2], Error> {
    match i.op {
        Op::Return | Op::Trap | Op::Remove => Ok([None, None]),
        Op::Jump => Ok([Some(i.target()), None]),
        _ => {
            if pc + 1 >= length {
                return Err(Error::new(
                    "MissingReturn",
                    "control flow falls off the function",
                ));
            }
            Ok([
                Some(pc + 1),
                if i.op == Op::Branch {
                    Some(i.target())
                } else {
                    None
                },
            ])
        }
    }
}

fn assignment(module: &Module, fi: usize, budget: &mut Budget) -> Result<(), Error> {
    let f = &module.functions[fi];
    let words = f.registers.len().div_ceil(64);
    let n = f.code.len();
    let saved = budget.used;
    let size = n
        .checked_mul(words)
        .ok_or(Error::new("MemoryLimit", "verification size overflow"))?;
    let mut input = budget.vector::<u64>(size)?;
    input.resize(size, 0);
    let mut reached = budget.vector::<bool>(n)?;
    reached.resize(n, false);
    let mut queued = budget.vector::<bool>(n)?;
    queued.resize(n, false);
    let mut queue = budget.vector::<usize>(n)?;
    let mut scratch = budget.vector::<u64>(words)?;
    scratch.resize(words, 0);

    // 関数入口では、引数のレジスターだけを初期化済みとする。
    for r in 0..usize::from(f.parameters) {
        input[r / 64] |= 1u64 << (r % 64);
    }
    reached[0] = true;
    queued[0] = true;
    queue.push(0);

    // 合流点は初期化済み集合の積集合。後退辺を含めて固定点まで伝播する。
    while let Some(pc) = queue.pop() {
        queued[pc] = false;
        scratch.copy_from_slice(&input[pc * words..(pc + 1) * words]);
        let i = f.code[pc];
        if let Some(r) = write_register(i) {
            scratch[usize::from(r) / 64] |= 1u64 << (r % 64);
        }

        for next in successors(i, pc, n)
            .map_err(|e| e.at(fi, pc, f.positions[pc]))?
            .into_iter()
            .flatten()
        {
            let mut changed = reached[next] == false;
            for w in 0..words {
                let old = input[next * words + w];
                let value = if reached[next] {
                    old & scratch[w]
                } else {
                    scratch[w]
                };
                changed |= value != old;
                input[next * words + w] = value;
            }
            reached[next] = true;
            if changed && queued[next] == false {
                queue.push(next);
                queued[next] = true;
            }
        }
    }

    // 到達する全経路で初期化済みの値だけを、読取りoperandに認める。
    for (pc, i) in f.code.iter().copied().enumerate() {
        if reached[pc] == false {
            continue;
        }

        let read = |r: u16| -> Result<(), Error> {
            if input[pc * words + usize::from(r) / 64] & (1u64 << (r % 64)) == 0 {
                return Err(Error::new(
                    "UninitializedRegister",
                    "register read before initialization",
                )
                .at(fi, pc, f.positions[pc]));
            }
            Ok(())
        };
        if matches!(
            i.op,
            Op::Copy
                | Op::StateStore
                | Op::ComponentLoad
                | Op::ComponentStore
                | Op::FieldLoad
                | Op::FieldStore
        ) || i.op.unary()
            || i.op.binary()
        {
            read(i.b)?;
        }
        if i.op.binary() {
            read(i.c)?;
        }
        if matches!(
            i.op,
            Op::Branch | Op::Trap | Op::ComponentStore | Op::FieldStore
        ) || (i.op == Op::Return && i.a != NONE)
        {
            read(i.a)?;
        }
        if matches!(i.op, Op::PoolGet | Op::PoolSet | Op::PoolPush) {
            read(i.c)?;
        }
        if i.op == Op::PoolSet {
            read(i.a)?;
        }
        if matches!(i.op, Op::ForEach | Op::ParallelFor) {
            for offset in 0..module.functions[usize::from(i.b)].parameters - 1 {
                read(i.c + offset)?;
            }
        }
        if i.op == Op::Construct {
            let Type::Record(index) = reg(f, i.a)? else {
                unreachable!()
            };
            for offset in 0..module.structures[usize::from(index)].fields.len() {
                read(i.b + offset as u16)?;
            }
        }
        if matches!(i.op, Op::Call | Op::CallImport) {
            let count = if i.op == Op::Call {
                module.functions[usize::from(i.b)].parameters
            } else {
                module.imports[usize::from(i.b)].parameters.len() as u16
            };
            for r in 0..count {
                read(i.c + r)?;
            }
        }
    }

    // 作業領域の解放後も、検証中のピーク使用量はBudgetに残す。
    drop((input, reached, queued, queue, scratch));
    budget.release(budget.used - saved);
    Ok(())
}

#[derive(Clone, Copy)]
struct Visit {
    function: usize,
    instruction: usize,
}

/// メタデータ、命令、初期化、非再帰の呼出しグラフの順に検証する。
pub fn verify(
    module: &Module,
    budget: &mut Budget,
    max_depth: usize,
) -> Result<Requirements, Error> {
    let bad = || Error::new("InvalidModule", "invalid function metadata or constants");
    let n = module.functions.len();
    if n == 0
        || n > usize::from(NONE)
        || module.constants.len() > usize::from(NONE)
        || module.imports.len() > usize::from(NONE)
        || module.states.len() > usize::from(NONE)
        || module.states.iter().any(|v| v.valid() == false)
        || module.constants.iter().any(|v| v.valid() == false)
    {
        return Err(bad());
    }

    let identifier = |name: &str| {
        let mut letters = name.bytes();
        letters
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
            && letters.all(|c| c.is_ascii_alphanumeric() || c == b'_')
    };
    if module.structures.len() > usize::from(NONE) {
        return Err(bad());
    }
    let saved = budget.used;
    let mut names = budget.vector::<&str>(module.structures.len())?;
    for structure in &module.structures {
        if identifier(&structure.name) == false || structure.fields.len() > usize::from(NONE) {
            return Err(bad());
        }
        names.push(&structure.name);
        let field_bytes = budget.used;
        let mut fields = budget.vector::<&str>(structure.fields.len())?;
        for field in &structure.fields {
            if identifier(&field.name) == false || field.ty.host_value() == false {
                return Err(bad());
            }
            fields.push(&field.name);
        }
        fields.sort_unstable();
        if fields.windows(2).any(|v| v[0] == v[1]) {
            return Err(bad());
        }
        drop(fields);
        budget.release(budget.used - field_bytes);
    }
    names.sort_unstable();
    if names.windows(2).any(|v| v[0] == v[1]) {
        return Err(bad());
    }
    drop(names);
    budget.release(budget.used - saved);
    if module.pools.len() > usize::from(NONE) {
        return Err(bad());
    }
    let saved = budget.used;
    let mut names = budget.vector::<&str>(module.pools.len())?;
    for pool in &module.pools {
        if identifier(&pool.name) == false
            || usize::from(pool.record) >= module.structures.len()
            || pool.capacity == 0
        {
            return Err(bad());
        }
        names.push(&pool.name);
    }
    names.sort_unstable();
    if names.windows(2).any(|v| v[0] == v[1]) {
        return Err(bad());
    }
    drop(names);
    budget.release(budget.used - saved);
    let valid_type = |ty: Type| match ty {
        Type::Record(index) => usize::from(index) < module.structures.len(),
        _ => true,
    };

    // 名前を複製せず、関数番号の並べ替えで重複を調べる。
    let saved = budget.used;
    let mut names = budget.vector::<usize>(n)?;
    names.extend(0..n);
    names.sort_unstable_by_key(|i| &module.functions[*i].name);
    for pair in names.windows(2) {
        if module.functions[pair[0]].name == module.functions[pair[1]].name {
            return Err(Error::new("DuplicateFunction", "duplicate function name"));
        }
    }
    drop(names);
    budget.release(budget.used - saved);

    let saved = budget.used;
    let mut import_names = budget.vector::<&str>(module.imports.len())?;
    for import in &module.imports {
        let mut letters = import.name.bytes();
        if import.parameters.iter().any(|ty| ty.host_value() == false)
            || import.result.is_some_and(|ty| ty.host_value() == false)
            || import.version != 1
            || import.parameters.len() > usize::from(NONE)
            || letters
                .next()
                .is_none_or(|c| c.is_ascii_alphabetic() == false && c != b'_')
            || letters.any(|c| c.is_ascii_alphanumeric() == false && c != b'_')
        {
            return Err(Error::new(
                "InvalidImport",
                "invalid import name, version or signature",
            ));
        }
        import_names.push(import.name.as_str());
    }
    import_names.sort_unstable();
    if import_names.windows(2).any(|pair| pair[0] == pair[1])
        || module
            .functions
            .iter()
            .any(|f| import_names.binary_search(&f.name.as_str()).is_ok())
    {
        return Err(Error::new(
            "DuplicateImport",
            "duplicate import or function name",
        ));
    }
    drop(import_names);
    budget.release(budget.used - saved);

    // 呼出し先を参照する前に、全関数のメタデータを確認する。
    for f in &module.functions {
        let mut letters = f.name.bytes();
        if (f.kernel.is_none()
            && (letters
                .next()
                .is_none_or(|c| c.is_ascii_alphabetic() == false && c != b'_')
                || letters.any(|c| c.is_ascii_alphanumeric() == false && c != b'_')))
            || f.registers.iter().any(|ty| valid_type(*ty) == false)
            || f.result.is_some_and(|ty| valid_type(ty) == false)
            || (f.exported
                && (f.result.is_some_and(|ty| ty.host_value() == false)
                    || f.registers
                        .iter()
                        .take(usize::from(f.parameters))
                        .any(|ty| ty.host_value() == false)))
            || f.registers.len() > usize::from(NONE)
            || usize::from(f.parameters) > f.registers.len()
            || f.code.is_empty()
            || f.code.len() > u32::MAX as usize
            || f.positions.len() != f.code.len()
        {
            return Err(bad());
        }
    }

    for f in &module.functions {
        if let Some(pool) = f.kernel {
            let definition = module.pools.get(usize::from(pool)).ok_or_else(bad)?;
            if f.exported
                || f.result.is_some()
                || f.parameters == 0
                || f.registers.first() != Some(&Type::Record(definition.record))
                || f.name.starts_with("$kernel") == false
            {
                return Err(bad());
            }
        }
    }

    // 型と範囲が正しい命令だけを使って、初期化の伝播を解析する。
    for (fi, f) in module.functions.iter().enumerate() {
        for (pc, i) in f.code.iter().copied().enumerate() {
            if f.positions[pc].line == 0 || f.positions[pc].column == 0 {
                return Err(bad());
            }
            if f.kernel.is_some() {
                if matches!(
                    i.op,
                    Op::StateLoad
                        | Op::StateStore
                        | Op::Call
                        | Op::CallImport
                        | Op::ForEach
                        | Op::ParallelFor
                        | Op::PoolLen
                        | Op::PoolCapacity
                        | Op::PoolPush
                        | Op::PoolGet
                        | Op::PoolSet
                        | Op::PoolClear
                ) || (matches!(i.op, Op::Jump | Op::Branch) && i.target() <= pc)
                {
                    return Err(Error::new(
                        "InvalidKernel",
                        "kernel has forbidden effects or backward control flow",
                    )
                    .at(fi, pc, f.positions[pc]));
                }
                let destination = if matches!(i.op, Op::FieldStore | Op::ComponentStore) {
                    Some(i.a)
                } else {
                    write_register(i)
                };
                if destination.is_some_and(|r| r != 0 && r < f.parameters) {
                    return Err(Error::new(
                        "InvalidKernel",
                        "kernel cannot overwrite captured parameters",
                    )
                    .at(fi, pc, f.positions[pc]));
                }
            }
            signature(module, f, i).map_err(|e| e.at(fi, pc, f.positions[pc]))?;
        }
        assignment(module, fi, budget)?;
    }

    // 再帰的な検証関数を使わず、悪意ある深い呼出し鎖でもホストスタックを消費しない。
    let saved = budget.used;
    // 0は未訪問、1は訪問中、2は子の解析まで完了した関数。
    let mut colors = budget.vector::<u8>(n)?;
    colors.resize(n, 0);
    let mut depths = budget.vector::<usize>(n)?;
    depths.resize(n, 0);
    let mut stacks = budget.vector::<usize>(n)?;
    stacks.resize(n, 0);
    let mut work = budget.vector::<Visit>(n)?;

    for root in 0..n {
        if colors[root] != 0 {
            continue;
        }

        work.push(Visit {
            function: root,
            instruction: 0,
        });
        colors[root] = 1;
        while let Some(frame) = work.last_mut() {
            let fi = frame.function;
            let function = &module.functions[fi];
            if frame.instruction < function.code.len() {
                let pc = frame.instruction;
                let i = function.code[pc];
                frame.instruction += 1;
                if i.op != Op::Call {
                    continue;
                }

                let target = usize::from(i.b);
                if colors[target] == 1 {
                    return Err(
                        Error::new("Recursion", "recursive call graph is forbidden").at(
                            fi,
                            pc,
                            function.positions[pc],
                        ),
                    );
                }

                if colors[target] == 0 {
                    colors[target] = 1;
                    work.push(Visit {
                        function: target,
                        instruction: 0,
                    });
                }
            } else {
                // 子の最大領域に自分の領域を加算する。同時に存在しない兄弟は加算しない。
                let mut depth = 1usize;
                let mut child_words = 0usize;
                for i in &function.code {
                    if i.op == Op::Call {
                        depth = depth.max(depths[usize::from(i.b)].checked_add(1).ok_or_else(bad)?);
                        child_words = child_words.max(stacks[usize::from(i.b)]);
                    }
                }
                if depth > max_depth {
                    return Err(Error::new("DepthLimit", "call depth exceeds limit"));
                }

                depths[fi] = depth;
                stacks[fi] = function
                    .registers
                    .iter()
                    .map(|ty| module.words(*ty))
                    .sum::<usize>()
                    .checked_add(child_words)
                    .ok_or_else(bad)?;
                colors[fi] = 2;
                work.pop();
            }
        }
    }

    // どの公開関数から開始しても足りるよう、全関数の最大値を採用する。
    let mut pool_data_bytes = 0usize;
    let mut pool_removal_bytes = 0usize;
    for pool in &module.pools {
        let row: usize = module.structures[usize::from(pool.record)]
            .fields
            .iter()
            .map(|f| {
                if f.ty == Type::Bool {
                    1
                } else {
                    f.ty.words() * 4
                }
            })
            .sum();
        pool_data_bytes = row
            .checked_mul(pool.capacity as usize)
            .and_then(|v| v.checked_add(pool_data_bytes))
            .ok_or_else(bad)?;
        pool_removal_bytes = (pool.capacity as usize)
            .div_ceil(64)
            .checked_mul(8)
            .and_then(|v| v.checked_add(pool_removal_bytes))
            .ok_or_else(bad)?;
    }
    let result = Requirements {
        pool_data_bytes,
        pool_removal_bytes,
        state_words: module.states.iter().map(|v| v.ty.words()).sum(),
        kernel_words: module
            .functions
            .iter()
            .filter(|f| f.kernel.is_some())
            .map(|f| f.registers.iter().map(|ty| module.words(*ty)).sum())
            .max()
            .unwrap_or(0),
        kernel_instructions: module
            .functions
            .iter()
            .filter(|f| f.kernel.is_some())
            .map(|f| f.code.len())
            .max()
            .unwrap_or(0),
        stack_words: stacks
            .iter()
            .zip(&module.functions)
            .filter(|(_, f)| f.kernel.is_none())
            .map(|(words, _)| *words)
            .max()
            .unwrap_or(0),
        call_depth: *depths.iter().max().unwrap(),
    };
    drop((colors, depths, stacks, work));
    budget.release(budget.used - saved);
    Ok(result)
}
