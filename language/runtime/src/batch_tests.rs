//! 同じ幅・バイトコード・予算で旧実行器と比較する。Faulted中の部分更新も内部から照合する。
use super::*;

#[test]
fn every_fuel_boundary_and_fault_matches_the_original_width64_kernel() {
    let source = r#"
        struct Item { id: i32; mark: bool; x: f32; }
        state items: pool<Item> = pool(67);
        export fn fill(seed: u32) {
            let mut i: u32 = 0;
            while i < 67 {
                let mark = (i * 7919 + seed) % 997 < 499;
                if items.push(Item { id: i32(i), mark: mark, x: f32(i) }) == false { trap(1); }
                i = i + 1;
            }
        }
        export fn step(bad: i32) {
            foreach b in items {
                if b.mark { b.x = b.x + 0.5; }
                if b.id % 5 == 0 { remove b; }
                if b.id == bad { b.x = b.x / f32(b.id - bad); }
                if b.id == bad + 1 { trap(17); }
            }
        }
        export fn main() -> i32 { return 0; }
    "#;
    let bytes = glang_compiler::compile(source, "boundary.glang").unwrap();
    let mut old = Vm::new(&bytes, Limits::default()).unwrap();
    old.plans.clear();
    let mut fast = Vm::new(&bytes, Limits::default()).unwrap();
    let resolve = |vm: &Vm<'_>| {
        (
            vm.resolve_export("fill", &[Type::U32], None).unwrap(),
            vm.resolve_export("step", &[Type::I32], None).unwrap(),
        )
    };
    let old_fn = resolve(&old);
    let fast_fn = resolve(&fast);
    for (seed, bad) in [(173, -3), (513, 1), (97, 64), (11, 66)] {
        let mut reached_end = false;
        for fuel in 1..5000 {
            for (vm, functions) in [(&mut old, old_fn), (&mut fast, fast_fn)] {
                vm.reset().unwrap();
                vm.call(functions.0, &[Value::u32(seed)], 100_000).unwrap();
            }
            let a = old.call(old_fn.1, &[Value::i32(bad)], fuel);
            let b = fast.call(fast_fn.1, &[Value::i32(bad)], fuel);
            let diagnostic = |e: &Error| (e.code, e.detail, e.position, e.function, e.instruction);
            assert_eq!(
                a.as_ref().map_err(diagnostic),
                b.as_ref().map_err(diagnostic)
            );
            assert_eq!(old.state, fast.state);
            assert_eq!(old.stats.fuel_remaining, fast.stats.fuel_remaining);
            assert_eq!(old.pools[0].len, fast.pools[0].len);
            for row in 0..old.pools[0].len {
                for word in 0..3 {
                    assert_eq!(
                        old.pools[0].read_word(word, row),
                        fast.pools[0].read_word(word, row),
                        "seed={seed} bad={bad} fuel={fuel} row={row} word={word}"
                    );
                }
            }
            if a.is_ok() || a.as_ref().is_err_and(|e| e.code != "FuelExhausted") {
                assert_eq!(
                    a.as_ref().err().map(|e| e.code),
                    if bad < 0 {
                        None
                    } else {
                        Some("DivisionByZero")
                    }
                );
                reached_end = true;
                break;
            }
        }
        assert!(reached_end);
    }
}
