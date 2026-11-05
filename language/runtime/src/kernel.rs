//! 前方分岐だけを持つkernelを、到達マスクで実行する。領域はVM準備時に確保する。

use crate::pool::Pool;
use gvm_bytecode::{Error, Module, Op, Type, Value, arithmetic};

pub(crate) const WIDTH: usize = 64;

pub(crate) fn charge(fuel: &mut u64, cost: u64) -> Result<(), Error> {
    if *fuel < cost {
        return Err(Error::new("FuelExhausted", "execution budget exhausted"));
    }
    *fuel -= cost;
    Ok(())
}

pub(super) fn value<const WIDTH: usize>(
    registers: &[u32],
    offset: usize,
    lane: usize,
    ty: Type,
) -> Value {
    let mut words = [0; 3];
    for (index, word) in words.iter_mut().enumerate().take(ty.words()) {
        *word = registers[(offset + index) * WIDTH + lane];
    }
    Value::from_words(ty, &words)
}

pub(super) fn store<const WIDTH: usize>(
    registers: &mut [u32],
    offset: usize,
    lane: usize,
    value: Value,
) {
    for (index, word) in value.words().into_iter().enumerate().take(value.ty.words()) {
        registers[(offset + index) * WIDTH + lane] = word;
    }
}

// 論理レジスターは互いに独立した連続領域で、部分的な別名参照を持たない。
fn copy<const WIDTH: usize>(
    registers: &mut [u32],
    source: usize,
    destination: usize,
    words: usize,
    lane: usize,
) {
    for word in 0..words {
        registers[(destination + word) * WIDTH + lane] = registers[(source + word) * WIDTH + lane];
    }
}

pub(crate) fn execute<const WIDTH: usize>(
    module: &Module,
    index: usize,
    offsets: &[usize],
    record_offsets: &[Vec<usize>],
    pool: &mut Pool,
    captures: &[u32],
    registers: &mut [u32],
    masks: &mut [u64],
    fuel: &mut u64,
    mut start: usize,
) -> Result<(), Error> {
    let function = &module.functions[index];
    let element_words = offsets[1];
    let words = |r: u16| offsets[usize::from(r) + 1] - offsets[usize::from(r)];
    if start == 0 {
        pool.begin_iteration();
    }
    while start < pool.len {
        let lanes = WIDTH.min(pool.len - start);
        // 捕捉・要素の展開とマスク初期化も、仕事を始める前に予算へ計上する。
        charge(
            fuel,
            function.code.len() as u64 + (lanes * (element_words + captures.len())) as u64,
        )?;
        masks[..function.code.len()].fill(0);
        masks[0] = u64::MAX >> (64 - lanes);
        let mut unfinished = masks[0];
        let mut failure = None;
        for lane in 0..lanes {
            for word in 0..element_words {
                registers[word * WIDTH + lane] = pool.read_word(word, start + lane);
            }
            for (word, value) in captures.iter().enumerate() {
                registers[(element_words + word) * WIDTH + lane] = *value;
            }
        }

        for (pc, instruction) in function.code.iter().copied().enumerate() {
            let mask = masks[pc] & unfinished;
            let i = instruction;
            let locate = |e: Error| e.at(index, pc, function.positions[pc]);
            let work = match i.op {
                Op::Const | Op::Copy | Op::Construct | Op::FieldLoad => words(i.a),
                Op::FieldStore => words(i.b),
                Op::Return => element_words,
                Op::Dot => 2 * words(i.b) - 1,
                op if op.unary() || op.binary() => words(i.b),
                _ => 1,
            };
            charge(fuel, 1 + u64::from(mask.count_ones()) * work.max(1) as u64).map_err(locate)?;
            let a = offsets.get(usize::from(i.a)).copied().unwrap_or(0);
            let b = offsets.get(usize::from(i.b)).copied().unwrap_or(0);
            let c = offsets.get(usize::from(i.c)).copied().unwrap_or(0);
            let mut active = mask;
            while active != 0 {
                let lane = active.trailing_zeros() as usize;
                let bit = 1u64 << lane;
                active &= active - 1;
                let mut next = Some(pc + 1);
                match i.op {
                    Op::Const => {
                        store::<WIDTH>(registers, a, lane, module.constants[usize::from(i.b)])
                    }
                    Op::Copy | Op::Construct => copy::<WIDTH>(registers, b, a, words(i.a), lane),
                    Op::ComponentLoad => {
                        registers[a * WIDTH + lane] =
                            registers[(b + usize::from(i.c)) * WIDTH + lane]
                    }
                    Op::ComponentStore => {
                        registers[(a + usize::from(i.c)) * WIDTH + lane] =
                            registers[b * WIDTH + lane]
                    }
                    Op::FieldLoad | Op::FieldStore => {
                        let r = if i.op == Op::FieldLoad { i.b } else { i.a };
                        let Type::Record(record) = function.registers[usize::from(r)] else {
                            unreachable!()
                        };
                        let field = record_offsets[usize::from(record)][usize::from(i.c)];
                        if i.op == Op::FieldLoad {
                            copy::<WIDTH>(registers, b + field, a, words(i.a), lane);
                        } else {
                            copy::<WIDTH>(registers, b, a + field, words(i.b), lane);
                        }
                    }
                    op if op.unary() || op.binary() => {
                        let left = value::<WIDTH>(
                            registers,
                            b,
                            lane,
                            function.registers[usize::from(i.b)],
                        );
                        let right = op.binary().then(|| {
                            value::<WIDTH>(registers, c, lane, function.registers[usize::from(i.c)])
                        });
                        match arithmetic::evaluate(op, left, right) {
                            Ok(result) => store::<WIDTH>(registers, a, lane, result),
                            Err(error) => {
                                // 幅1と同じ最初の個体を選ぶため、前の個体だけを最後まで確認する。
                                failure = Some(locate(error));
                                unfinished &= bit - 1;
                                active = 0;
                                next = None;
                            }
                        }
                    }
                    Op::Jump => next = Some(i.target()),
                    Op::Branch => {
                        if registers[a * WIDTH + lane] == 0 {
                            next = Some(i.target());
                        }
                    }
                    Op::Remove => {
                        pool.remove(start + lane);
                        unfinished &= !bit;
                        next = None;
                    }
                    Op::Return => {
                        for word in 0..element_words {
                            pool.write_word(word, start + lane, registers[word * WIDTH + lane]);
                        }
                        unfinished &= !bit;
                        next = None;
                    }
                    Op::Trap => {
                        let mut error = Error::new("Trap", "program requested a trap");
                        error.detail = registers[a * WIDTH + lane];
                        failure = Some(locate(error));
                        unfinished &= bit - 1;
                        active = 0;
                        next = None;
                    }
                    _ => unreachable!("verified kernel instruction"),
                }
                if let Some(next) = next {
                    masks[next] |= bit;
                }
            }
            if unfinished == 0 {
                if let Some(error) = failure {
                    return Err(error);
                }
            }
        }
        start += lanes;
    }
    pool.compact(fuel)
}
