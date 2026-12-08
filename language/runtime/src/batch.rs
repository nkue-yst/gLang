//! 検証済みkernelを列単位で実行する。失敗時は未確定のブロックだけを従来の命令順で再実行する。
#[path = "parallel.rs"]
mod parallel;
use crate::{
    kernel::{self, WIDTH},
    pool::Pool,
};
use gvm_bytecode::{Budget, Error, Function, Module, Op, Type, Value, arithmetic};
pub(super) use parallel::Plans;
use parallel::Worker;
use parallel::{BLOCKS, ROWS};

enum Action {
    Constant {
        dst: usize,
        value: Value,
    },
    Copy {
        src: usize,
        dst: usize,
        words: usize,
    },
    Float {
        op: Op,
        dst: usize,
        lhs: usize,
        rhs: usize,
        words: usize,
        broadcast: bool,
    },
    Arithmetic {
        op: Op,
        dst: usize,
        lhs: usize,
        rhs: usize,
        left: Type,
        right: Option<Type>,
    },
    Jump(usize),
    Branch {
        cond: usize,
        target: usize,
    },
    Remove,
    Return,
    Trap,
}

struct Step {
    action: Action,
    work: usize,
}

#[derive(Clone, Copy, Default)]
struct FieldUse {
    read: bool,
    written: bool,
}

pub(super) struct Plan {
    fields: Vec<FieldUse>,
    steps: Vec<Step>,
}

impl Plan {
    pub fn new(
        module: &Module,
        f: &Function,
        offsets: &[usize],
        fields: &[Vec<usize>],
        budget: &mut Budget,
    ) -> Result<Self, Error> {
        let mut steps = budget.vector(if f.kernel.is_some() { f.code.len() } else { 0 })?;
        let element_words = if f.kernel.is_some() { offsets[1] } else { 0 };
        let mut used = budget.vector(element_words)?;
        used.resize(element_words, FieldUse::default());
        if f.kernel.is_some() {
            let words = |r: u16| offsets[usize::from(r) + 1] - offsets[usize::from(r)];
            for &i in &f.code {
                let offset = |r: u16| offsets.get(usize::from(r)).copied().unwrap_or(0);
                let a = offset(i.a);
                let b = offset(i.b);
                let c = offset(i.c);
                let (work, action) = match i.op {
                    Op::Const => (
                        words(i.a),
                        Action::Constant {
                            dst: a,
                            value: module.constants[usize::from(i.b)],
                        },
                    ),
                    Op::Copy | Op::Construct => (
                        words(i.a),
                        Action::Copy {
                            src: b,
                            dst: a,
                            words: words(i.a),
                        },
                    ),
                    Op::ComponentLoad => (
                        1,
                        Action::Copy {
                            src: b + usize::from(i.c),
                            dst: a,
                            words: 1,
                        },
                    ),
                    Op::ComponentStore => (
                        1,
                        Action::Copy {
                            src: b,
                            dst: a + usize::from(i.c),
                            words: 1,
                        },
                    ),
                    Op::FieldLoad | Op::FieldStore => {
                        let r = if i.op == Op::FieldLoad { i.b } else { i.a };
                        let Type::Record(record) = f.registers[usize::from(r)] else {
                            unreachable!()
                        };
                        let field = fields[usize::from(record)][usize::from(i.c)];
                        let (src, dst, count) = if i.op == Op::FieldLoad {
                            (b + field, a, words(i.a))
                        } else {
                            (b, a + field, words(i.b))
                        };
                        (
                            count,
                            Action::Copy {
                                src,
                                dst,
                                words: count,
                            },
                        )
                    }
                    op if op.unary() || op.binary() => {
                        let left = f.registers[usize::from(i.b)];
                        let right = op.binary().then(|| f.registers[usize::from(i.c)]);
                        let work = if op == Op::Dot {
                            2 * words(i.b) - 1
                        } else {
                            words(i.b)
                        };
                        let action = if (left == Type::F32 || left.vector())
                            && matches!(
                                op,
                                Op::Add
                                    | Op::Sub
                                    | Op::Mul
                                    | Op::Div
                                    | Op::Le
                                    | Op::Lt
                                    | Op::Gt
                                    | Op::Ge
                                    | Op::Eq
                                    | Op::Ne
                            ) {
                            Action::Float {
                                op,
                                dst: a,
                                lhs: b,
                                rhs: c,
                                words: words(i.b),
                                broadcast: right == Some(Type::F32),
                            }
                        } else {
                            Action::Arithmetic {
                                op,
                                dst: a,
                                lhs: b,
                                rhs: c,
                                left,
                                right,
                            }
                        };
                        (work, action)
                    }
                    Op::Jump => (1, Action::Jump(i.target())),
                    Op::Branch => (
                        1,
                        Action::Branch {
                            cond: a,
                            target: i.target(),
                        },
                    ),
                    Op::Remove => (1, Action::Remove),
                    Op::Return => (offsets[1], Action::Return),
                    Op::Trap => (1, Action::Trap),
                    _ => unreachable!("verified kernel instruction"),
                };
                // 要素のワードは構造体のコピー命令からだけ読み書きされる。条件付き代入は旧値も必要。
                if let Action::Copy { src, dst, words } = action {
                    for field in used.iter_mut().skip(src).take(words) {
                        field.read = true;
                    }
                    for field in used.iter_mut().skip(dst).take(words) {
                        field.read = true;
                        field.written = true;
                    }
                }
                steps.push(Step {
                    action,
                    work: work.max(1),
                });
            }
        }
        Ok(Self {
            steps,
            fields: used,
        })
    }

    pub fn bytes(&self) -> usize {
        self.steps.capacity() * size_of::<Step>() + self.fields.capacity() * size_of::<FieldUse>()
    }
}

#[inline]
fn lanes(mut mask: u64, mut run: impl FnMut(usize)) {
    if mask == u64::MAX {
        for lane in 0..WIDTH {
            run(lane);
        }
        return;
    }
    while mask != 0 {
        let lane = mask.trailing_zeros() as usize;
        mask &= mask - 1;
        run(lane);
    }
}

// 入力は検証・演算済みの有限値。除算の符号付きゼロや非有限結果は参照経路で診断する。
fn float_op(regs: &mut [u32], mask: u64, dst: usize, lhs: usize, rhs: usize, op: Op) -> bool {
    #[inline]
    fn apply(
        regs: &mut [u32],
        mask: u64,
        dst: usize,
        lhs: usize,
        rhs: usize,
        calc: impl Fn(f32, f32) -> u32,
    ) -> bool {
        let mut valid = true;
        lanes(mask, |lane| {
            let x = f32::from_bits(regs[lhs * WIDTH + lane]);
            let y = f32::from_bits(regs[rhs * WIDTH + lane]);
            let result = calc(x, y);
            valid &= (result & 0x7f800000) != 0x7f800000;
            regs[dst * WIDTH + lane] = result;
        });
        valid
    }
    match op {
        Op::Add => apply(regs, mask, dst, lhs, rhs, |x, y| (x + y).to_bits()),
        Op::Sub => apply(regs, mask, dst, lhs, rhs, |x, y| (x - y).to_bits()),
        Op::Mul => apply(regs, mask, dst, lhs, rhs, |x, y| (x * y).to_bits()),
        Op::Div => apply(regs, mask, dst, lhs, rhs, |x, y| (x / y).to_bits()),
        Op::Le => apply(regs, mask, dst, lhs, rhs, |x, y| u32::from(x <= y)),
        Op::Lt => apply(regs, mask, dst, lhs, rhs, |x, y| u32::from(x < y)),
        Op::Gt => apply(regs, mask, dst, lhs, rhs, |x, y| u32::from(x > y)),
        Op::Ge => apply(regs, mask, dst, lhs, rhs, |x, y| u32::from(x >= y)),
        Op::Eq => apply(regs, mask, dst, lhs, rhs, |x, y| u32::from(x == y)),
        Op::Ne => apply(regs, mask, dst, lhs, rhs, |x, y| u32::from(x != y)),
        _ => unreachable!(),
    }
}

fn run_block(
    plan: &Plan,
    regs: &mut [u32],
    masks: &mut [u64],
    live: u64,
    fuel: &mut u64,
) -> Option<u64> {
    let mut fallthrough = live;
    let mut removed = 0;
    for (pc, step) in plan.steps.iter().enumerate() {
        // 順次実行はレジスター上のマスクを引き継ぎ、分岐先にだけ到達ビットを貯める。
        let mask = std::mem::take(&mut masks[pc]) | std::mem::take(&mut fallthrough);
        let cost = 1 + u64::from(mask.count_ones()) * step.work as u64;
        *fuel = fuel.checked_sub(cost)?;
        if mask == 0 {
            continue;
        }
        match step.action {
            Action::Constant { dst, value } => {
                for (word, bits) in value.words().into_iter().take(value.ty.words()).enumerate() {
                    lanes(mask, |lane| regs[(dst + word) * WIDTH + lane] = bits);
                }
            }
            Action::Copy { src, dst, words } => {
                for word in 0..words {
                    let from = (src + word) * WIDTH;
                    let to = (dst + word) * WIDTH;
                    if mask == u64::MAX {
                        regs.copy_within(from..from + WIDTH, to);
                    } else {
                        lanes(mask, |lane| regs[to + lane] = regs[from + lane]);
                    }
                }
            }
            Action::Float {
                op,
                dst,
                lhs,
                rhs,
                words,
                broadcast,
            } => {
                for w in 0..words {
                    if float_op(
                        regs,
                        mask,
                        dst + w,
                        lhs + w,
                        rhs + if broadcast { 0 } else { w },
                        op,
                    ) == false
                    {
                        return None;
                    }
                }
            }
            Action::Arithmetic {
                op,
                dst,
                lhs,
                rhs,
                left,
                right,
            } => {
                let mut valid = true;
                lanes(mask, |lane| {
                    let a = kernel::value::<WIDTH>(regs, lhs, lane, left);
                    let b = right.map(|ty| kernel::value::<WIDTH>(regs, rhs, lane, ty));
                    match arithmetic::evaluate(op, a, b) {
                        Ok(v) => kernel::store::<WIDTH>(regs, dst, lane, v),
                        Err(_) => valid = false,
                    }
                });
                if valid == false {
                    return None;
                }
            }
            Action::Branch { cond, target } => {
                let mut jump = 0;
                lanes(mask, |lane| {
                    if regs[cond * WIDTH + lane] == 0 {
                        jump |= 1 << lane;
                    }
                });
                masks[target] |= jump;
                fallthrough = mask ^ jump;
                continue;
            }
            Action::Jump(target) => {
                masks[target] |= mask;
                continue;
            }
            Action::Return => continue,
            Action::Remove => {
                removed |= mask;
                continue;
            }
            Action::Trap => return None,
        }
        fallthrough = mask;
    }
    Some(removed)
}

pub(super) fn execute(
    module: &Module,
    index: usize,
    offsets: &[usize],
    fields: &[Vec<usize>],
    plan: &Plan,
    worker: Option<&Worker>,
    pool: &mut Pool,
    captures: &[u32],
    regs: &mut [u32],
    masks: &mut [u64],
    fuel: &mut u64,
) -> Result<(), Error> {
    pool.begin_blocks();
    masks[..plan.steps.len()].fill(0);
    let mut start = 0;
    let mut failed = false;
    if let Some(worker) = worker.filter(|_| pool.len >= 2 * ROWS) {
        // 両区間の全命令を全要素が通っても予算が足りるときだけ並列に進める。
        let setup =
            (BLOCKS * plan.steps.len() + ROWS * (plan.fields.len() + captures.len())) as u64;
        let maximum = plan.steps.iter().fold(setup, |sum, step| {
            sum.saturating_add(BLOCKS as u64 + ROWS as u64 * step.work as u64)
        });
        while pool.len - start >= 2 * ROWS && *fuel / 2 >= maximum {
            let mid = start + ROWS;
            worker.start(index, pool, mid, captures);
            start = blocks(plan, pool, captures, regs, masks, fuel, start, mid);
            let cost = worker.finish(plan, pool, mid, start == mid);
            // 前半の失敗を優先し、未確定の区間は元の入力から診断を再現する。
            let Some(cost) = cost.filter(|_| start == mid) else {
                failed = true;
                break;
            };
            *fuel -= setup + cost;
            start += ROWS;
        }
    }

    // 端数や予算境界は従来の順序で処理する。
    let end = pool.len;
    if failed == false {
        start = blocks(plan, pool, captures, regs, masks, fuel, start, end);
    }
    if start != end {
        pool.clear_removals_from(start);
        return kernel::execute::<WIDTH>(
            module, index, offsets, fields, pool, captures, regs, masks, fuel, start,
        );
    }
    pool.compact_blocks(fuel)
}

fn blocks(
    plan: &Plan,
    pool: &mut Pool,
    captures: &[u32],
    regs: &mut [u32],
    masks: &mut [u64],
    fuel: &mut u64,
    begin: usize,
    end: usize,
) -> usize {
    let words = plan.fields.len();
    for start in (begin..end).step_by(WIDTH) {
        let count = (pool.len - start).min(WIDTH);
        let live = u64::MAX >> (WIDTH - count);
        let setup = (plan.steps.len() + count * (words + captures.len())) as u64;
        let mut remaining = *fuel;
        let removed = remaining.checked_sub(setup).and_then(|available| {
            remaining = available;
            for (word, usage) in plan.fields.iter().enumerate() {
                if usage.read {
                    pool.read_block(word, start, &mut regs[word * WIDTH..word * WIDTH + count]);
                }
            }
            for (word, value) in captures.iter().enumerate() {
                regs[(words + word) * WIDTH..(words + word) * WIDTH + count].fill(*value);
            }
            run_block(plan, regs, masks, live, &mut remaining)
        });
        let Some(removed) = removed else {
            return start;
        };
        *fuel = remaining;
        pool.set_removals(start, removed);
        for (word, usage) in plan.fields.iter().enumerate() {
            if usage.written {
                if removed == 0 {
                    pool.write_block(word, start, &regs[word * WIDTH..word * WIDTH + count]);
                } else {
                    lanes(live ^ removed, |lane| {
                        pool.write_word(word, start + lane, regs[word * WIDTH + lane])
                    });
                }
            }
        }
    }
    end
}
