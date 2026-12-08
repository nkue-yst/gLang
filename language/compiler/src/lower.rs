//! 型検査しながら式と制御フローを命令へ変換し、レジスターと分岐先を割り当てる。

use crate::{CompileError, constant, error, syntax::*};
use gvm_bytecode::*;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Copy)]
struct Local {
    register: u16,
    ty: Type,
    mutable: bool,
    constant: Option<Value>,
}

// 式の値、一時レジスターの寿命、処理を終了するかどうかを分けて扱う。
#[derive(Clone, Copy)]
struct Generated {
    register: Option<u16>,
    ty: Option<Type>,
    constant: Option<Value>,
    temporary: bool,
    terminates: bool,
}

impl Generated {
    fn value(self, pos: Position) -> Result<(u16, Type), CompileError> {
        self.register
            .zip(self.ty)
            .ok_or_else(|| error("TypeMismatch", pos, "expression does not produce a value"))
    }
}

struct Loop {
    start: usize,
    breaks: Vec<usize>,
}

#[derive(Clone, Copy)]
struct Signature {
    declaration: usize,
    index: u16,
    imported: bool,
}

struct InlineReturn {
    result: Option<Type>,
    destination: Option<u16>,
    jumps: Vec<usize>,
}

struct Builder<'a> {
    kernels: &'a mut Vec<Function>,
    normal_count: usize,
    inline_stack: Vec<usize>,
    inline_returns: Vec<InlineReturn>,
    program: &'a Program,
    constants: &'a HashMap<String, constant::ConstantValue>,
    signatures: &'a HashMap<&'a str, Signature>,
    values: &'a mut Vec<Value>,
    function: Function,
    scopes: Vec<HashMap<String, Local>>,
    free: Vec<u16>,
    loops: Vec<Loop>,
}

fn reserved(name: &str) -> bool {
    constant::builtin(name).is_some() || name == "trap"
}

impl Builder<'_> {
    fn emit(
        &mut self,
        op: Op,
        a: u16,
        b: u16,
        c: u16,
        pos: Position,
    ) -> Result<usize, CompileError> {
        if self.function.code.len() >= 1_000_000 {
            return Err(error(
                "FormatLimit",
                pos,
                "function exceeds instruction limit",
            ));
        }

        let pc = self.function.code.len();
        self.function.code.push(Instruction::new(op, a, b, c));
        self.function.positions.push(pos);
        Ok(pc)
    }

    fn patch(&mut self, pc: usize, target: usize) {
        self.function.code[pc].set_target(target as u32);
    }

    // レジスターの型は固定なので、解放済みでも同じ型の領域だけを再利用する。
    fn alloc(&mut self, ty: Type, pos: Position) -> Result<u16, CompileError> {
        if let Some(index) = self
            .free
            .iter()
            .position(|r| self.function.registers[usize::from(*r)] == ty)
        {
            return Ok(self.free.swap_remove(index));
        }
        self.append(ty, pos)
    }

    fn append(&mut self, ty: Type, pos: Position) -> Result<u16, CompileError> {
        if self.function.registers.len() >= usize::from(NONE) {
            return Err(error(
                "FormatLimit",
                pos,
                "function exceeds register capacity",
            ));
        }

        let id = self.function.registers.len() as u16;
        self.function.registers.push(ty);
        Ok(id)
    }

    fn release(&mut self, value: Generated) {
        if value.temporary {
            self.free.push(value.register.unwrap());
        }
    }

    fn literal(&mut self, value: Value, pos: Position) -> Result<Generated, CompileError> {
        let index = if let Some(index) = self.values.iter().position(|v| *v == value) {
            index
        } else {
            if self.values.len() >= usize::from(NONE) {
                return Err(error("FormatLimit", pos, "constant table exceeds capacity"));
            }
            self.values.push(value);
            self.values.len() - 1
        };

        let register = self.alloc(value.ty, pos)?;
        self.emit(Op::Const, register, index as u16, 0, pos)?;
        Ok(Generated {
            register: Some(register),
            ty: Some(value.ty),
            constant: Some(value),
            temporary: true,
            terminates: false,
        })
    }

    fn local(&self, name: &str) -> Option<Local> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).copied())
    }

    fn state(&self, name: &str) -> Option<(u16, Type)> {
        let mut index = 0usize;
        for state in &self.program.states {
            if state.name == name {
                return Some((index as u16, state.ty));
            }
            index += match state.ty {
                Type::Record(record) => self.program.structures[usize::from(record)].fields.len(),
                _ => 1,
            };
        }
        None
    }

    fn literal_constant(
        &mut self,
        value: &constant::ConstantValue,
        pos: Position,
    ) -> Result<Generated, CompileError> {
        if value.ty.host_value() {
            return self.literal(value.fields[0], pos);
        }
        let mut fields = Vec::new();
        for value in &value.fields {
            fields.push(self.literal(*value, pos)?);
        }
        self.construct(value.ty, fields, pos)
    }

    fn construct(
        &mut self,
        ty: Type,
        fields: Vec<Generated>,
        pos: Position,
    ) -> Result<Generated, CompileError> {
        let start = if fields.is_empty() {
            0
        } else {
            self.function.registers.len() as u16
        };
        let mut arguments = Vec::new();
        for value in &fields {
            let (source, ty) = value.value(pos)?;
            let register = self.append(ty, pos)?;
            self.emit(Op::Copy, register, source, 0, pos)?;
            arguments.push(register);
        }
        for value in fields {
            self.release(value);
        }
        let register = self.alloc(ty, pos)?;
        self.emit(Op::Construct, register, start, 0, pos)?;
        self.free.extend(arguments);
        Ok(Generated {
            register: Some(register),
            ty: Some(ty),
            constant: None,
            temporary: true,
            terminates: false,
        })
    }

    fn hint(&self, id: ExprId) -> Option<Type> {
        constant::hint(
            self.program,
            id,
            &|name| {
                self.local(name)
                    .map(|l| l.ty)
                    .or_else(|| self.constants.get(name).map(|v| v.ty))
                    .or_else(|| self.state(name).map(|(_, ty)| ty))
            },
            &|name| {
                self.signatures
                    .get(name)
                    .and_then(|i| self.program.functions[i.declaration].result)
            },
            0,
        )
    }

    fn operation(
        &mut self,
        op: Op,
        left: Generated,
        right: Option<Generated>,
        active: bool,
        pos: Position,
    ) -> Result<Generated, CompileError> {
        let (a, ty) = left.value(pos)?;
        let b = right.map(|v| v.value(pos)).transpose()?;
        let result = op
            .result_type(ty, b.map(|v| v.1))
            .map_err(|e| error(e.code, pos, e.message))?;

        // 値が確定し、実行対象でもある演算だけを共通の演算規則で畳み込む。
        let value = if active
            && left.constant.is_some()
            && (right.is_none() || right.is_some_and(|v| v.constant.is_some()))
        {
            Some(
                arithmetic::evaluate(op, left.constant.unwrap(), right.and_then(|v| v.constant))
                    .map_err(|e| error(e.code, pos, e.message))?,
            )
        } else {
            None
        };

        if let Some(value) = value {
            self.release(left);
            if let Some(right) = right {
                self.release(right);
            }
            return self.literal(value, pos);
        }

        let register = self.alloc(result, pos)?;
        self.emit(op, register, a, b.map_or(0, |v| v.0), pos)?;
        self.release(left);
        if let Some(right) = right {
            self.release(right);
        }
        Ok(Generated {
            register: Some(register),
            ty: Some(result),
            constant: None,
            temporary: true,
            terminates: false,
        })
    }

    fn expression(
        &mut self,
        id: ExprId,
        expected: Option<Type>,
        active: bool,
        depth: usize,
    ) -> Result<Generated, CompileError> {
        let expr = self.program.expressions[id].clone();
        let pos = expr.position;
        if depth > MAX_NESTING {
            return Err(error(
                "ComplexityLimit",
                pos,
                "expression nesting exceeds 128",
            ));
        }

        let generated = match expr.kind {
            ExprKind::Number(n) => {
                self.literal(constant::number(&n, expected, false, pos)?, pos)?
            }
            ExprKind::Bool(value) => self.literal(Value::bool(value), pos)?,
            ExprKind::Name(name) => {
                if let Some(local) = self.local(&name) {
                    Generated {
                        register: Some(local.register),
                        ty: Some(local.ty),
                        constant: local.constant,
                        temporary: false,
                        terminates: false,
                    }
                } else if let Some((index, ty)) = self.state(&name) {
                    if self.function.kernel.is_some() {
                        return Err(error(
                            "ImpureKernelCall",
                            pos,
                            "kernel calls cannot read state",
                        ));
                    }
                    // 読取り時点の値を独立した一時領域へ取り、後の呼出しによる変更から分離する。
                    let register = self.alloc(ty, pos)?;
                    self.emit(Op::StateLoad, register, index, 0, pos)?;
                    Generated {
                        register: Some(register),
                        ty: Some(ty),
                        constant: None,
                        temporary: true,
                        terminates: false,
                    }
                } else if let Some(value) = self.constants.get(&name) {
                    self.literal_constant(&value.clone(), pos)?
                } else {
                    return Err(error(
                        "UndefinedName",
                        pos,
                        format!("undefined name '{name}'"),
                    ));
                }
            }
            ExprKind::Unary(op, child) => {
                if op == "-" {
                    if let ExprKind::Number(n) = &self.program.expressions[child].kind {
                        return self.literal(constant::number(n, expected, true, pos)?, pos);
                    }
                }
                let value = self.expression(
                    child,
                    if op == "!" {
                        Some(Type::Bool)
                    } else {
                        expected
                    },
                    active,
                    depth + 1,
                )?;
                self.operation(
                    if op == "!" { Op::Not } else { Op::Neg },
                    value,
                    None,
                    active,
                    pos,
                )?
            }
            ExprKind::Binary(op, left, right) => {
                if op == "&&" || op == "||" {
                    self.logical(&op, left, right, active, depth, pos)?
                } else {
                    let operation = constant::operator(&op);
                    let comparison = matches!(
                        operation,
                        Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge
                    );
                    let ty = self
                        .hint(left)
                        .or_else(|| self.hint(right))
                        .or(if comparison { None } else { expected })
                        .unwrap_or(Type::I32);
                    let a = self.expression(left, Some(ty), active, depth + 1)?;
                    let right_ty = if ty.vector() && matches!(operation, Op::Mul | Op::Div) {
                        Type::F32
                    } else {
                        ty
                    };
                    let b = self.expression(right, Some(right_ty), active, depth + 1)?;
                    self.operation(operation, a, Some(b), active, pos)?
                }
            }
            ExprKind::Method(base, method, args) => {
                self.pool_call(base, &method, &args, active, depth, pos)?
            }
            ExprKind::Record(name, fields) => {
                let index = self
                    .program
                    .structures
                    .iter()
                    .position(|s| s.name == name)
                    .unwrap();
                let structure = &self.program.structures[index];
                let order = constant::record_fields(structure, &fields, pos)?;
                let mut values = vec![None; structure.fields.len()];
                for ((_, expr), index) in fields.iter().zip(order) {
                    values[index] = Some(self.expression(
                        *expr,
                        Some(structure.fields[index].1),
                        active,
                        depth + 1,
                    )?);
                }
                self.construct(
                    Type::Record(index as u16),
                    values.into_iter().map(Option::unwrap).collect(),
                    pos,
                )?
            }
            ExprKind::Field(base, name) => {
                let value = self.expression(base, None, active, depth + 1)?;
                let (source, ty) = value.value(pos)?;
                let (field, result) = constant::field(self.program, ty, &name, pos)?;
                let register = self.alloc(result, pos)?;
                self.emit(
                    if ty.vector() {
                        Op::ComponentLoad
                    } else {
                        Op::FieldLoad
                    },
                    register,
                    source,
                    field as u16,
                    pos,
                )?;
                self.release(value);
                Generated {
                    register: Some(register),
                    ty: Some(result),
                    constant: value
                        .constant
                        .map(|v| Value::f32(f32::from_bits(v.words()[field]))),
                    temporary: true,
                    terminates: false,
                }
            }
            ExprKind::Call(name, args) => self.call(&name, &args, active, depth, pos)?,
        };

        if let Some(ty) = generated.ty {
            constant::check(ty, expected, pos)?;
        } else if expected.is_some() {
            return Err(error("TypeMismatch", pos, "expected a value, found void"));
        }
        Ok(generated)
    }

    fn pool_call(
        &mut self,
        base: ExprId,
        method: &str,
        args: &[ExprId],
        active: bool,
        depth: usize,
        pos: Position,
    ) -> Result<Generated, CompileError> {
        if self.function.kernel.is_some() {
            return Err(error(
                "InvalidKernelEffect",
                pos,
                "pool operations are forbidden inside foreach or parallel_for",
            ));
        }
        let ExprKind::Name(name) = &self.program.expressions[base].kind else {
            return Err(error(
                "InvalidPool",
                pos,
                "pool operation requires a state pool name",
            ));
        };
        let (index, pool) = self
            .program
            .pools
            .iter()
            .enumerate()
            .find(|(_, p)| &p.name == name)
            .filter(|_| self.local(name).is_none())
            .ok_or_else(|| error("InvalidPool", pos, "name is not a state pool"))?;
        let (op, count, result) = match method {
            "len" => (Op::PoolLen, 0, Some(Type::U32)),
            "capacity" => (Op::PoolCapacity, 0, Some(Type::U32)),
            "clear" => (Op::PoolClear, 0, None),
            "push" => (Op::PoolPush, 1, Some(Type::Bool)),
            "get" => (Op::PoolGet, 1, Some(pool.ty)),
            "set" => (Op::PoolSet, 2, None),
            _ => return Err(error("UnknownMethod", pos, "unknown pool operation")),
        };
        if args.len() != count {
            return Err(error("ArgumentCount", pos, "incorrect pool argument count"));
        }
        let mut values = Vec::new();
        for (offset, arg) in args.iter().enumerate() {
            let ty = if op == Op::PoolPush || offset == 1 {
                pool.ty
            } else {
                Type::U32
            };
            values.push(self.expression(*arg, Some(ty), active, depth + 1)?);
        }
        let destination = result.map(|ty| self.alloc(ty, pos)).transpose()?;
        match op {
            Op::PoolClear => {
                self.emit(op, index as u16, 0, 0, pos)?;
            }
            Op::PoolSet => {
                self.emit(
                    op,
                    values[1].register.unwrap(),
                    index as u16,
                    values[0].register.unwrap(),
                    pos,
                )?;
            }
            _ => {
                self.emit(
                    op,
                    destination.unwrap(),
                    index as u16,
                    values.first().map_or(0, |v| v.register.unwrap()),
                    pos,
                )?;
            }
        }
        for value in values {
            self.release(value);
        }
        Ok(Generated {
            register: destination,
            ty: result,
            constant: None,
            temporary: destination.is_some(),
            terminates: false,
        })
    }

    fn logical(
        &mut self,
        op: &str,
        left: ExprId,
        right: ExprId,
        active: bool,
        depth: usize,
        pos: Position,
    ) -> Result<Generated, CompileError> {
        // 短絡した経路でも結果が残るよう、左辺を共通の出力先へコピーする。
        let a = self.expression(left, Some(Type::Bool), active, depth + 1)?;
        let destination = self.alloc(Type::Bool, pos)?;
        self.emit(Op::Copy, destination, a.register.unwrap(), 0, pos)?;
        let branch = if op == "&&" {
            self.emit(Op::Branch, a.register.unwrap(), 0, 0, pos)?
        } else {
            let inverted = self.operation(Op::Not, a, None, active, pos)?;
            let pc = self.emit(Op::Branch, inverted.register.unwrap(), 0, 0, pos)?;
            self.release(inverted);
            pc
        };

        // 短絡で実行しない右辺も型検査するが、定数演算の失敗は報告しない。
        let skip = a
            .constant
            .is_some_and(|v| (op == "&&" && v.bits == 0) || (op == "||" && v.bits != 0));
        if op == "&&" {
            self.release(a);
        }
        let b = self.expression(right, Some(Type::Bool), active && skip == false, depth + 1)?;
        self.emit(Op::Copy, destination, b.register.unwrap(), 0, pos)?;
        self.release(b);
        self.patch(branch, self.function.code.len());

        let value = if skip {
            a.constant
        } else if a.constant.is_some() {
            b.constant
        } else {
            None
        };
        Ok(Generated {
            register: Some(destination),
            ty: Some(Type::Bool),
            constant: value,
            temporary: true,
            terminates: false,
        })
    }

    fn call(
        &mut self,
        name: &str,
        args: &[ExprId],
        active: bool,
        depth: usize,
        pos: Position,
    ) -> Result<Generated, CompileError> {
        if self.local(name).is_some()
            || self.constants.contains_key(name)
            || self.state(name).is_some()
        {
            return Err(error("NotCallable", pos, "name is bound to a value"));
        }

        if name == "vec2" || name == "vec3" {
            let ty = if name == "vec2" {
                Type::Vec2
            } else {
                Type::Vec3
            };
            if args.len() != ty.words() {
                return Err(error(
                    "ArgumentCount",
                    pos,
                    "incorrect vector component count",
                ));
            }
            // 先に全成分を評価し、構築中の値を式の副作用から分離する。
            let mut parts = Vec::new();
            for argument in args {
                parts.push(self.expression(*argument, Some(Type::F32), active, depth + 1)?);
            }
            let mut result = self.literal(Value::from_words(ty, &[0; 3]), pos)?;
            let mut words = [0; 3];
            for (i, part) in parts.iter().enumerate() {
                self.emit(
                    Op::ComponentStore,
                    result.register.unwrap(),
                    part.register.unwrap(),
                    i as u16,
                    pos,
                )?;
                words[i] = part.constant.map_or(0, |v| v.bits);
                self.release(*part);
            }
            result.constant = parts
                .iter()
                .all(|v| v.constant.is_some())
                .then(|| Value::from_words(ty, &words));
            return Ok(result);
        }

        if name == "trap" {
            if args.len() != 1 {
                return Err(error("ArgumentCount", pos, "trap expects one u32 argument"));
            }
            let code = self.expression(args[0], Some(Type::U32), active, depth + 1)?;
            self.emit(Op::Trap, code.register.unwrap(), 0, 0, pos)?;
            self.release(code);
            return Ok(Generated {
                register: None,
                ty: None,
                constant: None,
                temporary: false,
                terminates: true,
            });
        }

        if let Some((op, count)) = constant::builtin(name) {
            if args.len() != count {
                return Err(error(
                    "ArgumentCount",
                    pos,
                    "incorrect builtin argument count",
                ));
            }
            let ty = if matches!(op, Op::ToI32 | Op::ToU32 | Op::ToF32 | Op::Dot) {
                None
            } else {
                Some(Type::F32)
            };
            let left = self.expression(args[0], ty, active, depth + 1)?;
            let right = if count == 2 {
                Some(self.expression(args[1], left.ty, active, depth + 1)?)
            } else {
                None
            };
            return self.operation(op, left, right, active, pos);
        }

        let index = *self.signatures.get(name).ok_or_else(|| {
            error(
                "UndefinedFunction",
                pos,
                format!("undefined function '{name}'"),
            )
        })?;
        let target = &self.program.functions[index.declaration];
        if args.len() != target.parameters.len() {
            return Err(error(
                "ArgumentCount",
                pos,
                "incorrect function argument count",
            ));
        }

        // 引数式は左から評価する。領域の詰め直しは全ての評価が済んでから行う。
        let mut values = Vec::new();
        for (argument, (_, ty, _)) in args.iter().zip(&target.parameters) {
            values.push(self.expression(*argument, Some(*ty), active, depth + 1)?);
        }

        if self.function.kernel.is_some() {
            if index.imported {
                return Err(error(
                    "InvalidKernelEffect",
                    pos,
                    "host calls are forbidden inside foreach or parallel_for",
                ));
            }
            return self.inline_call(index.declaration, values, pos);
        }

        // CALLの引数領域だけ連続配置する。評価順と呼出し時のスナップショットを保つ。
        let start = if values.is_empty() {
            0
        } else {
            self.function.registers.len() as u16
        };
        let mut argument_registers = Vec::new();
        for value in &values {
            let (source, ty) = value.value(pos)?;
            let register = self.append(ty, pos)?;
            self.emit(Op::Copy, register, source, 0, pos)?;
            argument_registers.push(register);
        }
        for value in values {
            self.release(value);
        }

        let result = target.result;
        let destination = result.map(|ty| self.alloc(ty, pos)).transpose()?;
        self.emit(
            if index.imported {
                Op::CallImport
            } else {
                Op::Call
            },
            destination.unwrap_or(NONE),
            index.index,
            start,
            pos,
        )?;
        self.free.extend(argument_registers);
        Ok(Generated {
            register: destination,
            ty: result,
            constant: None,
            temporary: destination.is_some(),
            terminates: false,
        })
    }

    fn inline_call(
        &mut self,
        index: usize,
        values: Vec<Generated>,
        pos: Position,
    ) -> Result<Generated, CompileError> {
        if self.inline_stack.contains(&index) {
            return Err(error("Recursion", pos, "recursive call graph is forbidden"));
        }
        if self.inline_stack.len() >= MAX_NESTING {
            return Err(error(
                "ComplexityLimit",
                pos,
                "kernel call expansion exceeds limit",
            ));
        }
        let declaration = &self.program.functions[index];
        let result = declaration.result;
        let destination = result.map(|ty| self.alloc(ty, pos)).transpose()?;
        // 呼出し先から呼出し元のローカルや捕捉値は見せず、通常関数と同じ名前解決にする。
        let outer_scopes = std::mem::replace(&mut self.scopes, vec![HashMap::new()]);
        for ((name, ty, at), value) in declaration.parameters.iter().zip(values) {
            let register = self.alloc(*ty, pos)?;
            self.emit(Op::Copy, register, value.register.unwrap(), 0, pos)?;
            self.bind(
                name,
                Local {
                    register,
                    ty: *ty,
                    mutable: false,
                    constant: value.constant,
                },
                *at,
            )?;
            self.release(value);
        }
        self.inline_stack.push(index);
        self.inline_returns.push(InlineReturn {
            result,
            destination,
            jumps: Vec::new(),
        });
        let falls = self.block(&declaration.body, false)?;
        if falls && result.is_some() {
            return Err(error(
                "MissingReturn",
                declaration.position,
                "not every function exit returns a value",
            ));
        }
        let returns = self.inline_returns.pop().unwrap();
        for jump in returns.jumps {
            self.patch(jump, self.function.code.len());
        }
        self.inline_stack.pop();
        for local in self.scopes.pop().unwrap().into_values() {
            self.free.push(local.register);
        }
        self.scopes = outer_scopes;
        Ok(Generated {
            register: destination,
            ty: result,
            constant: None,
            temporary: destination.is_some(),
            terminates: false,
        })
    }

    fn foreach(
        &mut self,
        element: &str,
        pool_name: &str,
        body: &[Statement],
        parallel: bool,
        pos: Position,
    ) -> Result<(), CompileError> {
        let (pool_index, pool) = self
            .program
            .pools
            .iter()
            .enumerate()
            .find(|(_, p)| p.name == pool_name)
            .filter(|_| self.local(pool_name).is_none())
            .ok_or_else(|| {
                error(
                    "InvalidPool",
                    pos,
                    "foreach or parallel_for requires a state pool",
                )
            })?;
        let names = referenced_names(self.program, body);
        let mut locals = BTreeMap::new();
        for scope in &self.scopes {
            for (name, local) in scope {
                if names.contains(name) && name != element {
                    locals.insert(name.clone(), *local);
                }
            }
        }
        let mut snapshots = Vec::new();
        for state in &self.program.states {
            if names.contains(&state.name)
                && state.name != element
                && locals.contains_key(&state.name) == false
            {
                let (index, ty) = self.state(&state.name).unwrap();
                let register = self.alloc(ty, pos)?;
                self.emit(Op::StateLoad, register, index, 0, pos)?;
                locals.insert(
                    state.name.clone(),
                    Local {
                        register,
                        ty,
                        mutable: false,
                        constant: None,
                    },
                );
                snapshots.push(register);
            }
        }
        if locals.len() + 1 > usize::from(NONE)
            || self.normal_count + self.kernels.len() >= usize::from(NONE)
        {
            return Err(error(
                "FormatLimit",
                pos,
                "kernel capture or function capacity exceeded",
            ));
        }
        let kernel_index = (self.normal_count + self.kernels.len()) as u16;
        let mut kernel = Builder {
            program: self.program,
            constants: self.constants,
            signatures: self.signatures,
            values: self.values,
            kernels: self.kernels,
            normal_count: self.normal_count,
            inline_stack: Vec::new(),
            inline_returns: Vec::new(),
            function: Function {
                name: format!("$kernel{kernel_index}"),
                exported: false,
                kernel: Some(pool_index as u16),
                parameters: (locals.len() + 1) as u16,
                result: None,
                registers: Vec::new(),
                code: Vec::new(),
                positions: Vec::new(),
            },
            scopes: vec![HashMap::new()],
            free: Vec::new(),
            loops: Vec::new(),
        };
        let register = kernel.append(pool.ty, pos)?;
        kernel.bind(
            element,
            Local {
                register,
                ty: pool.ty,
                mutable: true,
                constant: None,
            },
            pos,
        )?;
        for (name, local) in &locals {
            let register = kernel.append(local.ty, pos)?;
            kernel.bind(
                name,
                Local {
                    register,
                    mutable: false,
                    ..*local
                },
                pos,
            )?;
        }
        // 本体のローカルは捕捉値を隠せるが、捕捉値自体は変更不可。
        kernel.block(body, true)?;
        kernel.emit(Op::Return, NONE, 0, 0, pos)?;
        let function = kernel.function;
        self.kernels.push(function);

        let start = if locals.is_empty() {
            0
        } else {
            self.function.registers.len() as u16
        };
        let mut arguments = Vec::new();
        for local in locals.values() {
            let register = self.append(local.ty, pos)?;
            self.emit(Op::Copy, register, local.register, 0, pos)?;
            arguments.push(register);
        }
        let op = if parallel {
            Op::ParallelFor
        } else {
            Op::ForEach
        };
        self.emit(op, pool_index as u16, kernel_index, start, pos)?;
        self.free.extend(arguments);
        self.free.extend(snapshots);
        Ok(())
    }

    fn bind(&mut self, name: &str, local: Local, pos: Position) -> Result<(), CompileError> {
        let scope = self.scopes.last_mut().unwrap();
        if scope.contains_key(name) || reserved(name) {
            return Err(error(
                "DuplicateName",
                pos,
                format!("duplicate or reserved name '{name}'"),
            ));
        }
        scope.insert(name.into(), local);
        Ok(())
    }

    fn block(&mut self, statements: &[Statement], nested: bool) -> Result<bool, CompileError> {
        if nested {
            self.scopes.push(HashMap::new());
        }

        // returnなどの後も文を検査し、到達不能な部分の型エラーを見逃さない。
        let mut falls_through = true;
        for statement in statements {
            let falls = self.statement(statement)?;
            falls_through &= falls;
        }

        // ブロックの終了時だけ、ローカル変数のレジスターを返却する。
        if nested {
            for local in self.scopes.pop().unwrap().into_values() {
                self.free.push(local.register);
            }
        }
        Ok(falls_through)
    }

    fn statement(&mut self, statement: &Statement) -> Result<bool, CompileError> {
        let pos = statement.position;
        if self.function.kernel.is_some()
            && (matches!(
                statement.kind,
                StatementKind::While(..)
                    | StatementKind::Break
                    | StatementKind::Continue
                    | StatementKind::ForEach { .. }
            ) || (matches!(statement.kind, StatementKind::Return(_))
                && self.inline_returns.is_empty()))
        {
            return Err(error(
                "InvalidKernelControl",
                pos,
                "control flow is forbidden inside foreach or parallel_for",
            ));
        }
        match &statement.kind {
            StatementKind::ForEach {
                element,
                pool,
                body,
                parallel,
            } => {
                self.foreach(element, pool, body, *parallel, pos)?;
            }
            StatementKind::Remove(name) => {
                if self.function.kernel.is_none()
                    || self.inline_stack.is_empty() == false
                    || self.local(name).is_none_or(|local| local.register != 0)
                {
                    return Err(error(
                        "InvalidRemove",
                        pos,
                        "remove requires the current loop element",
                    ));
                }
                self.emit(Op::Remove, 0, 0, 0, pos)?;
                return Ok(false);
            }
            StatementKind::Let {
                name,
                mutable,
                ty,
                value,
            } => {
                let value = self.expression(*value, *ty, true, 0)?;
                let (source, ty) = value.value(pos)?;
                let register = self.alloc(ty, pos)?;
                self.emit(Op::Copy, register, source, 0, pos)?;
                self.bind(
                    name,
                    Local {
                        register,
                        ty,
                        mutable: *mutable,
                        constant: if *mutable { None } else { value.constant },
                    },
                    pos,
                )?;
                self.release(value);
            }
            StatementKind::Assign(target, value) => {
                let mut path = Vec::new();
                let mut target = *target;
                let name = loop {
                    match &self.program.expressions[target].kind {
                        ExprKind::Name(name) => break name.clone(),
                        ExprKind::Field(base, field) => {
                            path.push(field.clone());
                            target = *base;
                        }
                        _ => {
                            return Err(error(
                                "InvalidAssignment",
                                pos,
                                "assignment requires a variable",
                            ));
                        }
                    }
                    if path.len() > MAX_NESTING {
                        return Err(error("ComplexityLimit", pos, "assignment path exceeds 128"));
                    }
                };
                path.reverse();
                let local = self.local(&name);
                let state = if local.is_none() {
                    self.state(&name)
                } else {
                    None
                };
                if state.is_some() && self.function.kernel.is_some() {
                    return Err(error(
                        "InvalidKernelEffect",
                        pos,
                        "foreach and parallel_for cannot write state",
                    ));
                }
                if self.function.kernel.is_some()
                    && self.inline_stack.is_empty()
                    && path.is_empty()
                    && local.is_some_and(|l| l.register == 0)
                {
                    return Err(error(
                        "InvalidAssignment",
                        pos,
                        "assign fields of the current loop element",
                    ));
                }
                let root_ty = local.map(|v| v.ty).or(state.map(|v| v.1)).ok_or_else(|| {
                    error("UndefinedName", pos, format!("undefined local '{name}'"))
                })?;
                if local.is_some_and(|v| v.mutable == false) {
                    return Err(error(
                        "ImmutableAssignment",
                        pos,
                        "cannot assign an immutable local or parameter",
                    ));
                }
                let mut ty = root_ty;
                let mut fields = Vec::new();
                for name in path {
                    let (field, child) = constant::field(self.program, ty, &name, pos)?;
                    fields.push((ty, field, child));
                    ty = child;
                }
                let value = self.expression(*value, Some(ty), true, 0)?;
                if fields.is_empty() {
                    self.emit(
                        if state.is_some() {
                            Op::StateStore
                        } else {
                            Op::Copy
                        },
                        state.map_or_else(|| local.unwrap().register, |v| v.0),
                        value.register.unwrap(),
                        0,
                        pos,
                    )?;
                } else {
                    // RHSの副作用後の値から必要な経路だけを書き換え、他のフィールドを保つ。
                    let root = if let Some(local) = local {
                        local.register
                    } else {
                        let register = self.alloc(root_ty, pos)?;
                        self.emit(Op::StateLoad, register, state.unwrap().0, 0, pos)?;
                        register
                    };
                    let mut parents = Vec::new();
                    let mut register = root;
                    for (ty, field, child) in fields.iter().take(fields.len() - 1) {
                        let next = self.alloc(*child, pos)?;
                        self.emit(
                            if ty.vector() {
                                Op::ComponentLoad
                            } else {
                                Op::FieldLoad
                            },
                            next,
                            register,
                            *field as u16,
                            pos,
                        )?;
                        parents.push((register, *ty, *field));
                        register = next;
                    }
                    let (ty, field, _) = fields.last().unwrap();
                    self.emit(
                        if ty.vector() {
                            Op::ComponentStore
                        } else {
                            Op::FieldStore
                        },
                        register,
                        value.register.unwrap(),
                        *field as u16,
                        pos,
                    )?;
                    for (parent, ty, field) in parents.into_iter().rev() {
                        self.emit(
                            if ty.vector() {
                                Op::ComponentStore
                            } else {
                                Op::FieldStore
                            },
                            parent,
                            register,
                            field as u16,
                            pos,
                        )?;
                        self.free.push(register);
                        register = parent;
                    }
                    if let Some((index, _)) = state {
                        self.emit(Op::StateStore, index, root, 0, pos)?;
                        self.free.push(root);
                    }
                }
                self.release(value);
            }
            StatementKind::Expression(value) => {
                if matches!(&self.program.expressions[*value].kind, ExprKind::Method(_, name, _) if name == "push")
                {
                    return Err(error(
                        "UnusedPushResult",
                        pos,
                        "pool.push result must be used",
                    ));
                }
                let value = self.expression(*value, None, true, 0)?;
                self.release(value);
                return Ok(value.terminates == false);
            }
            StatementKind::Return(value) => {
                if let Some(context) = self.inline_returns.last() {
                    let result = context.result;
                    let destination = context.destination;
                    match (*value, result) {
                        (Some(value), Some(ty)) => {
                            let value = self.expression(value, Some(ty), true, 0)?;
                            self.emit(
                                Op::Copy,
                                destination.unwrap(),
                                value.register.unwrap(),
                                0,
                                pos,
                            )?;
                            self.release(value);
                        }
                        (None, None) => {}
                        _ => {
                            return Err(error(
                                "ReturnType",
                                pos,
                                "return value does not match function result",
                            ));
                        }
                    }
                    let jump = self.emit(Op::Jump, 0, 0, 0, pos)?;
                    self.inline_returns.last_mut().unwrap().jumps.push(jump);
                    return Ok(false);
                }

                match (*value, self.function.result) {
                    (None, None) => {
                        self.emit(Op::Return, NONE, 0, 0, pos)?;
                    }
                    (Some(value), Some(ty)) => {
                        let value = self.expression(value, Some(ty), true, 0)?;
                        self.emit(Op::Return, value.register.unwrap(), 0, 0, pos)?;
                        self.release(value);
                    }
                    _ => {
                        return Err(error(
                            "ReturnType",
                            pos,
                            "return value does not match function result",
                        ));
                    }
                }
                return Ok(false);
            }
            StatementKind::If(condition, yes, no) => {
                let condition = self.expression(*condition, Some(Type::Bool), true, 0)?;
                let branch = self.emit(Op::Branch, condition.register.unwrap(), 0, 0, pos)?;
                self.release(condition);

                // 各枝の出口が分かってから、elseと合流先の位置を埋める。
                let yes_falls = self.block(yes, true)?;
                let jump = if yes_falls {
                    Some(self.emit(Op::Jump, 0, 0, 0, pos)?)
                } else {
                    None
                };
                self.patch(branch, self.function.code.len());
                let no_falls = self.block(no, true)?;
                if let Some(jump) = jump {
                    self.patch(jump, self.function.code.len());
                }
                return Ok(yes_falls || no_falls);
            }
            StatementKind::While(condition, body) => {
                let start = self.function.code.len();
                let condition = self.expression(*condition, Some(Type::Bool), true, 0)?;
                let always = condition.constant == Some(Value::bool(true));
                let branch = if always {
                    None
                } else {
                    Some(self.emit(Op::Branch, condition.register.unwrap(), 0, 0, pos)?)
                };
                self.release(condition);

                // continueは条件式の先頭へ戻し、breakの行先は本体の生成後に埋める。
                self.loops.push(Loop {
                    start,
                    breaks: Vec::new(),
                });
                self.block(body, true)?;
                let back = self.emit(Op::Jump, 0, 0, 0, pos)?;
                self.patch(back, start);

                let loop_state = self.loops.pop().unwrap();
                let end = self.function.code.len();
                if let Some(branch) = branch {
                    self.patch(branch, end);
                }
                let falls = always == false || loop_state.breaks.is_empty() == false;
                for jump in loop_state.breaks {
                    self.patch(jump, end);
                }
                return Ok(falls);
            }
            StatementKind::Break => {
                if self.loops.is_empty() {
                    return Err(error(
                        "InvalidBreak",
                        pos,
                        "break is only valid inside while",
                    ));
                }
                let jump = self.emit(Op::Jump, 0, 0, 0, pos)?;
                self.loops.last_mut().unwrap().breaks.push(jump);
                return Ok(false);
            }
            StatementKind::Continue => {
                let start = self
                    .loops
                    .last()
                    .ok_or_else(|| {
                        error(
                            "InvalidContinue",
                            pos,
                            "continue is only valid inside while",
                        )
                    })?
                    .start;
                let jump = self.emit(Op::Jump, 0, 0, 0, pos)?;
                self.patch(jump, start);
                return Ok(false);
            }
            StatementKind::Block(statements) => return self.block(statements, true),
        }
        Ok(true)
    }
}

pub fn lower(program: &Program, source: &str) -> Result<Module, CompileError> {
    // 関数と定数は同じトップレベルの名前空間で重複を検査する。
    let mut names = HashSet::new();
    for (name, pos) in program
        .constants
        .iter()
        .map(|c| (&c.name, c.position))
        .chain(program.states.iter().map(|s| (&s.name, s.position)))
        .chain(program.functions.iter().map(|f| (&f.name, f.position)))
        .chain(program.structures.iter().map(|s| (&s.name, s.position)))
        .chain(program.pools.iter().map(|p| (&p.name, p.position)))
    {
        if names.insert(name.as_str()) == false || reserved(name) {
            return Err(error(
                "DuplicateName",
                pos,
                format!("duplicate or reserved declaration '{name}'"),
            ));
        }
    }

    if program.pools.len() > usize::from(NONE) {
        return Err(error(
            "FormatLimit",
            Position { line: 1, column: 1 },
            "too many pools",
        ));
    }
    for pool in &program.pools {
        if matches!(pool.ty, Type::Record(_)) == false {
            return Err(error(
                "InvalidPool",
                pool.position,
                "pool elements must be structures",
            ));
        }
    }
    for structure in &program.structures {
        let mut names = HashSet::new();
        if structure.fields.len() > usize::from(NONE) {
            return Err(error(
                "FormatLimit",
                structure.position,
                "too many structure fields",
            ));
        }
        for (name, ty, pos) in &structure.fields {
            names.insert(name);
            if ty.host_value() == false {
                return Err(error(
                    "NestedStructure",
                    *pos,
                    "structure fields must be basic or vector types",
                ));
            }
        }
        if names.len() != structure.fields.len() {
            return Err(error(
                "DuplicateField",
                structure.position,
                "duplicate field name",
            ));
        }
    }
    for f in &program.functions {
        if (f.exported || f.imported)
            && (f.result.is_some_and(|ty| ty.host_value() == false)
                || f.parameters.iter().any(|p| p.1.host_value() == false))
        {
            return Err(error(
                "InvalidHostType",
                f.position,
                "host signatures require basic or vector values",
            ));
        }
    }

    if program.functions.iter().all(|f| f.imported) || program.functions.len() > usize::from(NONE) {
        return Err(error(
            "FormatLimit",
            Position { line: 1, column: 1 },
            "expected between 1 and 65535 functions",
        ));
    }

    // 本文のないimportも、引数数と名前の規則を通常関数と同じように検査する。
    for declaration in &program.functions {
        let mut parameters = HashSet::new();
        if declaration.parameters.len() > usize::from(NONE) {
            return Err(error(
                "FormatLimit",
                declaration.position,
                "too many function parameters",
            ));
        }
        for (name, _, position) in &declaration.parameters {
            if parameters.insert(name.as_str()) == false || reserved(name) {
                return Err(error(
                    "DuplicateName",
                    *position,
                    "duplicate or reserved parameter",
                ));
            }
        }
    }

    // 全関数の署名を先に集め、本文から宣言順に依存せず呼び出せるようにする。
    if program.states.len() > usize::from(NONE) {
        return Err(error(
            "FormatLimit",
            Position { line: 1, column: 1 },
            "too many states",
        ));
    }
    let (constants, states, capacities) = constant::constants(program)?;
    let mut normal_index = 0u16;
    let mut import_index = 0u16;
    let signatures = program
        .functions
        .iter()
        .enumerate()
        .map(|(declaration, f)| {
            let counter = if f.imported {
                &mut import_index
            } else {
                &mut normal_index
            };
            let index = *counter;
            *counter += 1;
            (
                f.name.as_str(),
                Signature {
                    declaration,
                    index,
                    imported: f.imported,
                },
            )
        })
        .collect();
    let imports = program
        .functions
        .iter()
        .filter(|f| f.imported)
        .map(|f| Import {
            name: f.name.clone(),
            version: 1,
            parameters: f.parameters.iter().map(|(_, ty, _)| *ty).collect(),
            result: f.result,
        })
        .collect();
    let mut values = Vec::new();
    let mut functions = Vec::new();
    let mut kernels = Vec::new();

    for declaration in program.functions.iter().filter(|f| f.imported == false) {
        if declaration.parameters.len() > usize::from(NONE) {
            return Err(error(
                "FormatLimit",
                declaration.position,
                "too many function parameters",
            ));
        }

        let mut builder = Builder {
            kernels: &mut kernels,
            normal_count: normal_index as usize,
            inline_stack: Vec::new(),
            inline_returns: Vec::new(),
            program,
            constants: &constants,
            signatures: &signatures,
            values: &mut values,
            function: Function {
                name: declaration.name.clone(),
                exported: declaration.exported,
                kernel: None,
                parameters: declaration.parameters.len() as u16,
                result: declaration.result,
                registers: Vec::new(),
                code: Vec::new(),
                positions: Vec::new(),
            },
            scopes: vec![HashMap::new()],
            free: Vec::new(),
            loops: Vec::new(),
        };

        // 引数はレジスターの先頭に置き、変更不可のローカルとして登録する。
        for (name, ty, pos) in &declaration.parameters {
            let register = builder.append(*ty, *pos)?;
            builder.bind(
                name,
                Local {
                    register,
                    ty: *ty,
                    mutable: false,
                    constant: None,
                },
                *pos,
            )?;
        }

        // 返り値を持つ関数が末尾まで到達する経路を残していたら拒否する。
        let falls = builder.block(&declaration.body, false)?;
        if falls {
            if declaration.result.is_some() {
                return Err(error(
                    "MissingReturn",
                    declaration.position,
                    "not every function exit returns a value",
                ));
            }
            builder.emit(Op::Return, NONE, 0, 0, declaration.position)?;
        }

        // return後も型検査したコードに終端ラベルがある場合だけ、到達不能な着地点を作る。
        // 正常な終了経路のreturn不足は上で拒否しており、値を補って成功にはしない。
        let end = builder.function.code.len();
        if builder
            .function
            .code
            .iter()
            .any(|i| matches!(i.op, Op::Jump | Op::Branch) && i.target() == end)
        {
            let code = builder.literal(Value::u32(0), declaration.position)?;
            builder.emit(Op::Trap, code.register.unwrap(), 0, 0, declaration.position)?;
        }
        functions.push(builder.function);
    }

    functions.extend(kernels);
    Ok(Module {
        pools: program
            .pools
            .iter()
            .zip(capacities)
            .map(|(p, capacity)| {
                let Type::Record(record) = p.ty else {
                    unreachable!()
                };
                PoolDefinition {
                    name: p.name.clone(),
                    record,
                    capacity,
                }
            })
            .collect(),
        structures: program
            .structures
            .iter()
            .map(|s| Structure {
                name: s.name.clone(),
                fields: s
                    .fields
                    .iter()
                    .map(|(name, ty, _)| Field {
                        name: name.clone(),
                        ty: *ty,
                    })
                    .collect(),
            })
            .collect(),
        source: source.into(),
        constants: values,
        states,
        imports,
        functions,
    })
}

// 入力の長い二項式でもホストスタックを消費しないよう、参照名の収集は反復で行う。
fn referenced_names(program: &Program, body: &[Statement]) -> HashSet<String> {
    let mut names = HashSet::new();
    let mut statements: Vec<_> = body.iter().collect();
    let mut expressions = Vec::new();
    while let Some(statement) = statements.pop() {
        match &statement.kind {
            StatementKind::Let { value, .. } | StatementKind::Expression(value) => {
                expressions.push(*value)
            }
            StatementKind::Assign(target, value) => {
                expressions.push(*target);
                expressions.push(*value);
            }
            StatementKind::Return(Some(value)) => expressions.push(*value),
            StatementKind::If(condition, yes, no) => {
                expressions.push(*condition);
                statements.extend(yes);
                statements.extend(no);
            }
            StatementKind::While(condition, body) => {
                expressions.push(*condition);
                statements.extend(body);
            }
            StatementKind::Block(body) | StatementKind::ForEach { body, .. } => {
                statements.extend(body)
            }
            _ => {}
        }
    }
    while let Some(id) = expressions.pop() {
        match &program.expressions[id].kind {
            ExprKind::Name(name) => {
                names.insert(name.clone());
            }
            ExprKind::Unary(_, child) | ExprKind::Field(child, _) => expressions.push(*child),
            ExprKind::Binary(_, a, b) => {
                expressions.push(*a);
                expressions.push(*b);
            }
            ExprKind::Call(_, arguments) => expressions.extend(arguments),
            ExprKind::Method(base, _, arguments) => {
                expressions.push(*base);
                expressions.extend(arguments);
            }
            ExprKind::Record(_, fields) => expressions.extend(fields.iter().map(|f| f.1)),
            _ => {}
        }
    }
    names
}
