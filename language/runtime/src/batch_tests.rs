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
    old.plans = batch::Plans::Local(Vec::new());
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

#[test]
fn parallel_for_matches_ordered_blocks_including_faults_and_fuel() {
    let source = r#"
        struct Item { id: i32; mark: bool; p: vec2; }
        state items: pool<Item> = pool(16449);
        state scale: f32 = 2.0;
        fn move_by(p: vec2, dt: f32) -> vec2 { return p + vec2(dt, -dt); }
        export fn fill(n: u32) {
            let mut i: u32 = 0;
            while i < n {
                if items.push(Item { id: i32(i), mark: i % 2 == 0, p: vec2(f32(i), 1.0) }) == false { trap(1); }
                i = i + 1;
            }
        }
        export fn step(bad: i32, dt: f32) -> u32 {
            parallel_for b in items {
                if b.id == bad { trap(17); }
                if b.id == bad + 4096 { b.p.x = 1.0 / f32(b.id - bad - 4096); }
                b.mark = !b.mark;
                if b.mark { b.p = move_by(b.p, scale * dt); }
                if b.id % 7 == 0 { remove b; }
            }
            return items.len();
        }
    "#;
    // 空白で桁位置を合わせ、失敗命令のソース位置も比較する。
    let compile = |s: &str| glang_compiler::compile(s, "parallel.glang").unwrap();
    let serial = compile(&source.replace("parallel_for", "foreach     "));
    let parallel = compile(source);
    let mut baseline = Vm::new(&serial, Limits::default()).unwrap();
    let mut candidate = Vm::new(&parallel, Limits::default()).unwrap();
    assert!(matches!(baseline.plans, batch::Plans::Local(_)));
    let tight = Limits {
        max_owned_bytes: baseline.stats().peak_owned_bytes,
        ..Limits::default()
    };
    let mut limited = Vm::new(&parallel, tight).unwrap();
    assert!(matches!(limited.plans, batch::Plans::Local(_)));

    let run = |vm: &mut Vm<'_>, n, bad, fuel| {
        vm.reset().unwrap();
        let fill = vm.resolve_export("fill", &[Type::U32], None).unwrap();
        let step = vm
            .resolve_export("step", &[Type::I32, Type::F32], Some(Type::U32))
            .unwrap();
        vm.call(fill, &[Value::u32(n)], 10_000_000).unwrap();
        vm.call(step, &[Value::i32(bad), Value::f32(0.25)], fuel)
            .map_err(|e| (e.code, e.detail, e.position, e.function, e.instruction))
    };
    for (n, bad, fuel) in [
        (0, -5000, 1000),
        (8191, -5000, 5_000_000),
        (8192, -5000, 5_000_000),
        (16449, 2, 5_000_000),
        (16449, 4097, 5_000_000),
        (16449, -1, 5_000_000),
        (16449, 13001, 5_000_000),
        (16449, -5000, 150_000),
        (16449, -5000, 600_000),
        (16449, -5000, 5_000_000),
    ] {
        let expected = run(&mut baseline, n, bad, fuel);
        if fuel == 150_000 {
            assert_eq!(expected.unwrap_err().0, "FuelExhausted");
        }
        for vm in [&mut candidate, &mut limited] {
            assert_eq!(run(vm, n, bad, fuel), expected);
            assert_eq!(vm.stats().fuel_remaining, baseline.stats().fuel_remaining);
            assert_eq!(vm.state, baseline.state);
            assert_eq!(vm.pools[0].len, baseline.pools[0].len);
            for row in 0..vm.pools[0].len {
                for word in 0..4 {
                    assert_eq!(
                        vm.pools[0].read_word(word, row),
                        baseline.pools[0].read_word(word, row),
                        "n={n} bad={bad} fuel={fuel} row={row} word={word}"
                    );
                }
            }
        }
        if n == 8192 && std::thread::available_parallelism().is_ok_and(|n| n.get() > 1) {
            assert!(
                matches!(&candidate.plans, batch::Plans::Shared(worker) if worker.completed_job())
            );
        }
    }
}
