//! 定数評価とVMで同じ演算規則を使う。

use crate::{Error, Op, Type, Value};

/// 型と値表現を検証して演算する。範囲外の整数と非有限のf32は診断で返す。
pub fn evaluate(op: Op, left: Value, right: Option<Value>) -> Result<Value, Error> {
    let ty = op.result_type(left.ty, right.map(|v| v.ty))?;
    if left.valid() == false || right.is_some_and(|v| v.valid() == false) {
        return Err(Error::new("InvalidValue", "invalid value representation"));
    }

    // 各成分をscalarと同じ経路で丸め・検査し、dotも積和融合せず左から加算する。
    if left.ty.vector() {
        let mut words = [0; 3];
        let mut sum = None;
        for component in 0..left.ty.words() {
            let a = Value::f32(f32::from_bits(left.words()[component]));
            let b = right.map(|v| {
                Value::f32(f32::from_bits(
                    v.words()[if v.ty.vector() { component } else { 0 }],
                ))
            });
            let value = evaluate(if op == Op::Dot { Op::Mul } else { op }, a, b)?;
            if op == Op::Dot {
                sum = Some(match sum {
                    None => value,
                    Some(previous) => evaluate(Op::Add, previous, Some(value))?,
                });
            } else {
                words[component] = value.bits;
            }
        }
        return Ok(sum.unwrap_or_else(|| Value::from_words(ty, &words)));
    }

    let r = right.map_or(0, |v| v.bits);
    let overflow = || Error::new("ArithmeticOverflow", "integer arithmetic overflow");
    let conversion = || Error::new("InvalidConversion", "numeric conversion is out of range");
    let x = left.bits;

    // f32では符号付きゼロもゼロ除算として扱う。
    if matches!(op, Op::Div | Op::Rem)
        && (if left.ty == Type::F32 {
            f32::from_bits(r) == 0.0
        } else {
            r == 0
        })
    {
        return Err(Error::new(
            "DivisionByZero",
            "division or remainder by zero",
        ));
    }

    let bits = match op {
        Op::Eq => u32::from(if left.ty == Type::F32 {
            f32::from_bits(x) == f32::from_bits(r)
        } else {
            x == r
        }),
        Op::Ne => u32::from(if left.ty == Type::F32 {
            f32::from_bits(x) != f32::from_bits(r)
        } else {
            x != r
        }),
        Op::Not => u32::from(x == 0),
        Op::ToI32 => match left.ty {
            Type::I32 => x,
            Type::U32 => i32::try_from(x).map_err(|_| conversion())? as u32,
            Type::F32 => {
                // f32では整数の上端が丸まるため、境界比較はf64で行う。
                let n = f32::from_bits(x).trunc() as f64;
                if n < i32::MIN as f64 || n > i32::MAX as f64 {
                    return Err(conversion());
                }
                (n as i32) as u32
            }
            _ => unreachable!(),
        },
        Op::ToU32 => match left.ty {
            Type::U32 => x,
            Type::I32 => u32::try_from(x as i32).map_err(|_| conversion())?,
            Type::F32 => {
                let n = f32::from_bits(x).trunc() as f64;
                if n < 0.0 || n > u32::MAX as f64 {
                    return Err(conversion());
                }
                n as u32
            }
            _ => unreachable!(),
        },
        Op::ToF32 => match left.ty {
            Type::I32 => (x as i32 as f32).to_bits(),
            Type::U32 => (x as f32).to_bits(),
            Type::F32 => x,
            _ => unreachable!(),
        },
        _ => match left.ty {
            Type::I32 => {
                let a = x as i32;
                let b = r as i32;
                match op {
                    Op::Add => a.checked_add(b).ok_or_else(overflow)? as u32,
                    Op::Sub => a.checked_sub(b).ok_or_else(overflow)? as u32,
                    Op::Mul => a.checked_mul(b).ok_or_else(overflow)? as u32,
                    Op::Div => a.checked_div(b).ok_or_else(overflow)? as u32,
                    // MIN / -1は範囲外だが、同じ組合せの剰余は0と定義する。
                    Op::Rem => (if a == i32::MIN && b == -1 { 0 } else { a % b }) as u32,
                    Op::Neg => a.checked_neg().ok_or_else(overflow)? as u32,
                    Op::Lt => u32::from(a < b),
                    Op::Le => u32::from(a <= b),
                    Op::Gt => u32::from(a > b),
                    Op::Ge => u32::from(a >= b),
                    _ => unreachable!(),
                }
            }
            Type::U32 => match op {
                Op::Add => x.checked_add(r).ok_or_else(overflow)?,
                Op::Sub => x.checked_sub(r).ok_or_else(overflow)?,
                Op::Mul => x.checked_mul(r).ok_or_else(overflow)?,
                Op::Div => x / r,
                Op::Rem => x % r,
                Op::Lt => u32::from(x < r),
                Op::Le => u32::from(x <= r),
                Op::Gt => u32::from(x > r),
                Op::Ge => u32::from(x >= r),
                _ => unreachable!(),
            },
            Type::F32 => {
                let a = f32::from_bits(x);
                let b = f32::from_bits(r);
                match op {
                    Op::Lt => u32::from(a < b),
                    Op::Le => u32::from(a <= b),
                    Op::Gt => u32::from(a > b),
                    Op::Ge => u32::from(a >= b),
                    _ => {
                        let n = match op {
                            Op::Add => a + b,
                            Op::Sub => a - b,
                            Op::Mul => a * b,
                            Op::Div => a / b,
                            Op::Neg => -a,
                            Op::Abs => a.abs(),
                            Op::Min => a.min(b),
                            Op::Max => a.max(b),
                            Op::Sqrt => {
                                if a < 0.0 {
                                    return Err(Error::new("DomainError", "negative square root"));
                                }
                                a.sqrt()
                            }
                            Op::Sin => a.sin(),
                            Op::Cos => a.cos(),
                            _ => unreachable!(),
                        };

                        if n.is_finite() == false {
                            return Err(Error::new(
                                "NonFinite",
                                "floating point result is not finite",
                            ));
                        }
                        n.to_bits()
                    }
                }
            }
            Type::Bool | Type::Vec2 | Type::Vec3 | Type::Record(_) => unreachable!(),
        },
    };
    Ok(Value {
        ty,
        bits,
        extra: [0; 2],
    })
}
