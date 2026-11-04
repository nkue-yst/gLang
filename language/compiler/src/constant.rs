//! 定数の前方参照・短絡評価と、期待型に基づく数値リテラルの解決。

use crate::{CompileError, error, syntax::*};
use gvm_bytecode::{Op, Position, Type, Value, arithmetic};
use std::collections::HashMap;

pub fn operator(name: &str) -> Op {
    match name {
        "+" => Op::Add,
        "-" => Op::Sub,
        "*" => Op::Mul,
        "/" => Op::Div,
        "%" => Op::Rem,
        "==" => Op::Eq,
        "!=" => Op::Ne,
        "<" => Op::Lt,
        "<=" => Op::Le,
        ">" => Op::Gt,
        ">=" => Op::Ge,
        _ => unreachable!(),
    }
}

pub fn builtin(name: &str) -> Option<(Op, usize)> {
    Some(match name {
        "i32" => (Op::ToI32, 1),
        "u32" => (Op::ToU32, 1),
        "f32" => (Op::ToF32, 1),
        "abs" => (Op::Abs, 1),
        "min" => (Op::Min, 2),
        "max" => (Op::Max, 2),
        "sqrt" => (Op::Sqrt, 1),
        "sin" => (Op::Sin, 1),
        "cos" => (Op::Cos, 1),
        "dot" => (Op::Dot, 2),
        _ => return None,
    })
}

pub fn check(actual: Type, expected: Option<Type>, position: Position) -> Result<(), CompileError> {
    if expected.is_some_and(|ty| ty != actual) {
        Err(error(
            "TypeMismatch",
            position,
            "implicit numeric conversions are not allowed",
        ))
    } else {
        Ok(())
    }
}

pub fn number(
    text: &str,
    expected: Option<Type>,
    negative: bool,
    position: Position,
) -> Result<Value, CompileError> {
    let result = if text.contains(['.', 'e', 'E']) {
        let n = text
            .parse::<f32>()
            .map_err(|_| error("InvalidLiteral", position, "invalid f32 literal"))?;
        let n = if negative { -n } else { n };
        if n.is_finite() == false {
            return Err(error(
                "InvalidLiteral",
                position,
                "f32 literal is not finite",
            ));
        }
        Value::f32(n)
    } else if expected == Some(Type::U32) {
        if negative {
            return Err(error("TypeMismatch", position, "u32 cannot be negated"));
        }
        Value::u32(
            text.parse()
                .map_err(|_| error("InvalidLiteral", position, "integer literal exceeds u32"))?,
        )
    } else {
        // 負号の適用前にi32へ狭めると、最小値のリテラルを受け取れない。
        let n = text
            .parse::<i64>()
            .map_err(|_| error("InvalidLiteral", position, "invalid integer literal"))?;
        let n = if negative { -n } else { n };
        Value::i32(
            i32::try_from(n)
                .map_err(|_| error("InvalidLiteral", position, "integer literal exceeds i32"))?,
        )
    };
    check(result.ty, expected, position)?;
    Ok(result)
}

// 期待型を伝えるための情報だけを調べる。評価や副作用は発生させない。
pub fn hint(
    program: &Program,
    id: ExprId,
    names: &impl Fn(&str) -> Option<Type>,
    calls: &impl Fn(&str) -> Option<Type>,
    depth: usize,
) -> Option<Type> {
    if depth > MAX_NESTING {
        return None;
    }
    match &program.expressions[id].kind {
        ExprKind::Number(n) => {
            if n.contains(['.', 'e', 'E']) {
                Some(Type::F32)
            } else {
                None
            }
        }
        ExprKind::Bool(_) => Some(Type::Bool),
        ExprKind::Name(name) => names(name),
        ExprKind::Field(base, name) => {
            let ty = hint(program, *base, names, calls, depth + 1)?;
            field(program, ty, name, program.expressions[id].position)
                .ok()
                .map(|v| v.1)
        }
        ExprKind::Method(base, method, _) => {
            let ExprKind::Name(name) = &program.expressions[*base].kind else {
                return None;
            };
            let pool = program.pools.iter().find(|p| &p.name == name)?;
            match method.as_str() {
                "len" | "capacity" => Some(Type::U32),
                "push" => Some(Type::Bool),
                "get" => Some(pool.ty),
                _ => None,
            }
        }
        ExprKind::Record(name, _) => program
            .structures
            .iter()
            .position(|s| &s.name == name)
            .map(|i| Type::Record(i as u16)),
        ExprKind::Unary(op, child) => {
            if op == "!" {
                Some(Type::Bool)
            } else {
                hint(program, *child, names, calls, depth + 1)
            }
        }
        ExprKind::Binary(op, left, right) => {
            if ["==", "!=", "<", "<=", ">", ">=", "&&", "||"].contains(&op.as_str()) {
                Some(Type::Bool)
            } else {
                hint(program, *left, names, calls, depth + 1)
                    .or_else(|| hint(program, *right, names, calls, depth + 1))
            }
        }
        ExprKind::Call(name, _) => match name.as_str() {
            "vec2" => Some(Type::Vec2),
            "vec3" => Some(Type::Vec3),
            "i32" => Some(Type::I32),
            "u32" => Some(Type::U32),
            "f32" | "abs" | "min" | "max" | "sqrt" | "sin" | "cos" | "dot" => Some(Type::F32),
            _ => calls(name),
        },
    }
}

/// 構造体定数はフィールド単位の値を持つ。実行時レジスターにはこの所有物を持ち込まない。
#[derive(Clone)]
pub struct ConstantValue {
    pub ty: Type,
    pub fields: Vec<Value>,
}

impl From<Value> for ConstantValue {
    fn from(value: Value) -> Self {
        Self {
            ty: value.ty,
            fields: vec![value],
        }
    }
}

struct Evaluator<'a> {
    program: &'a Program,
    indices: HashMap<&'a str, usize>,
    values: Vec<Option<ConstantValue>>,
    visiting: Vec<bool>,
}

impl Evaluator<'_> {
    fn constant(&mut self, index: usize, depth: usize) -> Result<ConstantValue, CompileError> {
        if let Some(value) = &self.values[index] {
            return Ok(value.clone());
        }
        let declaration = &self.program.constants[index];
        if self.visiting[index] {
            return Err(error(
                "ConstantCycle",
                declaration.position,
                "cyclic constant definition",
            ));
        }
        self.visiting[index] = true;
        let value = self
            .expression(declaration.value, Some(declaration.ty), true, depth + 1)?
            .1
            .unwrap();
        self.values[index] = Some(value.clone());
        self.visiting[index] = false;
        Ok(value)
    }

    fn hint(&self, id: ExprId) -> Option<Type> {
        hint(
            self.program,
            id,
            &|name| {
                self.indices
                    .get(name)
                    .map(|i| self.program.constants[*i].ty)
            },
            &|_| None,
            0,
        )
    }

    // 短絡した右辺も型検査するが、値の評価と不正演算の報告だけを省略する。
    fn expression(
        &mut self,
        id: ExprId,
        expected: Option<Type>,
        active: bool,
        depth: usize,
    ) -> Result<(Type, Option<ConstantValue>), CompileError> {
        let expr = self.program.expressions[id].clone();
        let pos = expr.position;
        if depth > MAX_NESTING {
            return Err(error(
                "ComplexityLimit",
                pos,
                "constant expression nesting exceeds 128",
            ));
        }
        let result = match &expr.kind {
            ExprKind::Number(n) => {
                let value = number(n, expected, false, pos)?;
                (value.ty, Some(value.into()))
            }
            ExprKind::Bool(value) => (Type::Bool, Some(Value::bool(*value).into())),
            ExprKind::Name(name) => {
                let index = *self.indices.get(name.as_str()).ok_or_else(|| {
                    error("UndefinedName", pos, format!("undefined constant '{name}'"))
                })?;
                (
                    self.program.constants[index].ty,
                    if active {
                        Some(self.constant(index, depth + 1)?)
                    } else {
                        None
                    },
                )
            }
            ExprKind::Method(_, _, _) => {
                return Err(error(
                    "NotConstant",
                    pos,
                    "pool operations are not constant expressions",
                ));
            }
            ExprKind::Field(base, name) => {
                let (ty, value) = self.expression(*base, None, active, depth + 1)?;
                let (index, result) = field(self.program, ty, name, pos)?;
                let value = value.map(|v| {
                    if ty.vector() {
                        Value::f32(f32::from_bits(v.fields[0].words()[index])).into()
                    } else {
                        v.fields[index].into()
                    }
                });
                (result, value)
            }
            ExprKind::Record(name, fields) => {
                let index = self
                    .program
                    .structures
                    .iter()
                    .position(|s| &s.name == name)
                    .unwrap();
                let structure = &self.program.structures[index];
                let order = record_fields(structure, fields, pos)?;
                let mut values = vec![Value::u32(0); structure.fields.len()];
                for ((_, expr), index) in fields.iter().zip(order) {
                    let value =
                        self.expression(*expr, Some(structure.fields[index].1), active, depth + 1)?;
                    if let Some(value) = value.1 {
                        values[index] = value.fields[0];
                    }
                }
                let ty = Type::Record(index as u16);
                (ty, active.then_some(ConstantValue { ty, fields: values }))
            }
            ExprKind::Unary(op, child) => {
                if op == "-" {
                    if let ExprKind::Number(n) = &self.program.expressions[*child].kind {
                        let value = number(n, expected, true, pos)?;
                        return Ok((value.ty, Some(value.into())));
                    }
                }
                let value = self.expression(*child, expected, active, depth + 1)?;
                self.operation(
                    if op == "!" { Op::Not } else { Op::Neg },
                    value,
                    None,
                    active,
                    pos,
                )?
            }
            ExprKind::Binary(op, left, right) if op == "&&" || op == "||" => {
                let a = self.expression(*left, Some(Type::Bool), active, depth + 1)?;
                let skip = a.1.as_ref().is_some_and(|v| {
                    (op == "&&" && v.fields[0].bits == 0) || (op == "||" && v.fields[0].bits != 0)
                });
                let b =
                    self.expression(*right, Some(Type::Bool), active && skip == false, depth + 1)?;
                (Type::Bool, if skip { a.1 } else { b.1 })
            }
            ExprKind::Binary(op, left, right) => {
                let operation = operator(op);
                let comparison = matches!(
                    operation,
                    Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge
                );
                let ty = self
                    .hint(*left)
                    .or_else(|| self.hint(*right))
                    .or(if comparison { None } else { expected })
                    .unwrap_or(Type::I32);
                let a = self.expression(*left, Some(ty), active, depth + 1)?;
                let right_ty = if ty.vector() && matches!(operation, Op::Mul | Op::Div) {
                    Type::F32
                } else {
                    ty
                };
                let b = self.expression(*right, Some(right_ty), active, depth + 1)?;
                self.operation(operation, a, Some(b), active, pos)?
            }
            ExprKind::Call(name, args) if name == "vec2" || name == "vec3" => {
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
                let mut words = [0; 3];
                for (i, argument) in args.iter().enumerate() {
                    let value = self.expression(*argument, Some(Type::F32), active, depth + 1)?;
                    words[i] = value.1.map_or(0, |v| v.fields[0].bits);
                }
                (ty, active.then(|| Value::from_words(ty, &words).into()))
            }
            ExprKind::Call(name, args) => {
                let (op, count) = builtin(name).ok_or_else(|| {
                    error(
                        "NotConstant",
                        pos,
                        "constant expressions cannot call user or host functions",
                    )
                })?;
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
                let a = self.expression(args[0], ty, active, depth + 1)?;
                let b = if count == 2 {
                    Some(self.expression(args[1], Some(a.0), active, depth + 1)?)
                } else {
                    None
                };
                self.operation(op, a, b, active, pos)?
            }
        };
        check(result.0, expected, pos)?;
        Ok(result)
    }

    fn operation(
        &self,
        op: Op,
        a: (Type, Option<ConstantValue>),
        b: Option<(Type, Option<ConstantValue>)>,
        active: bool,
        pos: Position,
    ) -> Result<(Type, Option<ConstantValue>), CompileError> {
        let convert = |e: gvm_bytecode::Error| error(e.code, pos, e.message);
        let ty = op
            .result_type(a.0, b.as_ref().map(|b| b.0))
            .map_err(convert)?;
        let value = if active {
            Some(
                arithmetic::evaluate(
                    op,
                    a.1.unwrap().fields[0],
                    b.map(|v| v.1.unwrap().fields[0]),
                )
                .map_err(convert)?
                .into(),
            )
        } else {
            None
        };
        Ok((ty, value))
    }
}

pub fn constants(
    program: &Program,
) -> Result<(HashMap<String, ConstantValue>, Vec<Value>, Vec<u32>), CompileError> {
    let mut evaluator = Evaluator {
        program,
        indices: program
            .constants
            .iter()
            .enumerate()
            .map(|(i, c)| (c.name.as_str(), i))
            .collect(),
        values: vec![None; program.constants.len()],
        visiting: vec![false; program.constants.len()],
    };
    let mut values = HashMap::new();
    for (index, c) in program.constants.iter().enumerate() {
        values.insert(c.name.clone(), evaluator.constant(index, 0)?);
    }
    // stateはフィールド単位の初期値へ展開し、実行時のワード配置と一致させる。
    let mut states = Vec::new();
    for declaration in &program.states {
        let value = evaluator
            .expression(declaration.value, Some(declaration.ty), true, 0)?
            .1
            .unwrap();
        states.extend(value.fields);
        if states.len() > usize::from(gvm_bytecode::NONE) {
            return Err(error(
                "FormatLimit",
                declaration.position,
                "too many state fields",
            ));
        }
    }
    let mut capacities = Vec::new();
    for pool in &program.pools {
        let value = evaluator
            .expression(pool.capacity, Some(Type::U32), true, 0)?
            .1
            .unwrap()
            .fields[0]
            .bits;
        if value == 0 {
            return Err(error(
                "InvalidCapacity",
                pool.position,
                "pool capacity must be positive",
            ));
        }
        capacities.push(value);
    }
    Ok((values, states, capacities))
}

pub fn component(ty: Type, name: &str, pos: Position) -> Result<usize, CompileError> {
    let index = match name {
        "x" => 0,
        "y" => 1,
        "z" => 2,
        _ => 3,
    };
    if ty.vector() == false || index >= ty.words() {
        return Err(error(
            "UnknownField",
            pos,
            "vector component does not exist",
        ));
    }
    Ok(index)
}

pub fn field(
    program: &Program,
    ty: Type,
    name: &str,
    pos: Position,
) -> Result<(usize, Type), CompileError> {
    if let Type::Record(index) = ty {
        return program.structures[usize::from(index)]
            .fields
            .iter()
            .enumerate()
            .find(|(_, f)| f.0 == name)
            .map(|(i, f)| (i, f.1))
            .ok_or_else(|| error("UnknownField", pos, "structure field does not exist"));
    }
    Ok((component(ty, name, pos)?, Type::F32))
}

// 構築式は全フィールドを一度ずつ指定する。評価順は記述順、配置順は宣言順。
pub fn record_fields(
    structure: &StructDecl,
    fields: &[(String, ExprId)],
    pos: Position,
) -> Result<Vec<usize>, CompileError> {
    let mut assigned = vec![false; structure.fields.len()];
    let mut order = Vec::new();
    for (name, _) in fields {
        let index = structure
            .fields
            .iter()
            .position(|f| &f.0 == name)
            .ok_or_else(|| error("UnknownField", pos, format!("unknown field '{name}'")))?;
        if assigned[index] {
            return Err(error(
                "DuplicateField",
                pos,
                "field is initialized more than once",
            ));
        }
        assigned[index] = true;
        order.push(index);
    }
    if assigned.iter().any(|v| *v == false) {
        return Err(error(
            "MissingField",
            pos,
            "all fields require initial values",
        ));
    }
    Ok(order)
}
