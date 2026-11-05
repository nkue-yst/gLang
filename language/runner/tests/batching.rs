use gvm_bytecode::{Limits, Type, Value};
use gvm_runtime::{Column, Vm};

const SAMPLES: [&str; 2] = [
    include_str!("../../../samples/language/bullets2d.glang"),
    include_str!("../../../samples/language/bullets3d.glang"),
];

#[test]
fn corrupted_collection_modules_never_panic_during_load_or_bounded_execution() {
    let bytes = glang_compiler::compile(
        &SAMPLES[1].replace("pool(100000)", "pool(65)"),
        "mutated.glang",
    )
    .unwrap();
    let mut random = 0x9713ac25u32;
    for _ in 0..512 {
        let mut changed = bytes.clone();
        for _ in 0..3 {
            random = random.wrapping_mul(1664525).wrapping_add(1013904223);
            let index = random as usize % changed.len();
            changed[index] ^= (random >> 24) as u8 | 1;
        }
        let result = std::panic::catch_unwind(|| {
            let limits = Limits {
                max_owned_bytes: 1_000_000,
                ..Limits::default()
            };
            if let Ok(mut vm) = Vm::new(&changed, limits) {
                if let Ok(main) = vm.resolve_export("main", &[], Some(Type::I32)) {
                    let _ = vm.call(main, &[], 1_000);
                }
            }
        });
        assert!(result.is_ok());
    }
}

#[test]
fn different_lane_faults_select_the_same_first_element_and_source_position() {
    let source = r#"
        struct Item { id: i32; value: f32; }
        state items: pool<Item> = pool(65);
        export fn fail() {
            let mut i = 0;
            while i < 65 {
                if items.push(Item { id: i, value: 0.0 }) == false { trap(1); }
                i = i + 1;
            }
            foreach b in items {
                if b.id == 1 { b.value = 1.0 / f32(b.id - 1); }
                if b.id == 0 { trap(17); }
            }
        }
    "#;
    let bytes = glang_compiler::compile(source, "failure-order.glang").unwrap();
    let mut failures = Vec::new();
    for mut vm in [
        Vm::new_reference(&bytes, Limits::default()).unwrap(),
        Vm::new(&bytes, Limits::default()).unwrap(),
    ] {
        let fail = vm.resolve_export("fail", &[], None).unwrap();
        let error = vm.call(fail, &[], 100_000).unwrap_err();
        assert_eq!(error.code, "Trap");
        assert_eq!(error.detail, 17);
        failures.push((
            error.code,
            error.position,
            error.function,
            error.instruction,
        ));
    }
    assert_eq!(failures[0], failures[1]);
}

#[test]
fn mixed_lane_short_circuit_masks_never_execute_inactive_arithmetic() {
    let source = r#"
        struct Item { n: i32; value: f32; }
        state items: pool<Item> = pool(65);
        fn guarded(n: i32) -> f32 {
            if n == 0 { return 0.0; }
            return 1.0 / f32(n);
        }
        export fn main() -> i32 {
            let mut i = 0;
            while i < 65 {
                if items.push(Item { n: i % 2, value: 0.0 }) == false { trap(1); }
                i = i + 1;
            }
            foreach b in items {
                if b.n == 0 || (1 / b.n == 1 && sqrt(f32(b.n)) == 1.0) {
                    b.value = guarded(b.n);
                }
            }
            let mut j: u32 = 0;
            while j < items.len() {
                let b = items.get(j);
                if b.value != f32(b.n) { return 1; }
                j = j + 1;
            }
            return 0;
        }
    "#;
    let bytes = glang_compiler::compile(source, "mask.glang").unwrap();
    for mut vm in [
        Vm::new_reference(&bytes, Limits::default()).unwrap(),
        Vm::new(&bytes, Limits::default()).unwrap(),
    ] {
        let main = vm.resolve_export("main", &[], Some(Type::I32)).unwrap();
        assert_eq!(vm.call(main, &[], 100_000).unwrap(), Some(Value::i32(0)));
    }
}

fn snapshot(vm: &mut Vm<'_>, dimensions: usize) -> Vec<Vec<u32>> {
    let view = vm.inspect_pool("bullets").unwrap();
    let mut columns = Vec::new();
    for (field, components) in [
        ("position", dimensions),
        ("velocity", dimensions),
        ("radius", 1),
        ("life", 1),
    ] {
        for component in 0..components {
            let Column::F32(values) = view.column(field, component as u32).unwrap() else {
                panic!("f32 column")
            };
            columns.push(values.iter().map(|v| v.to_bits()).collect());
        }
    }
    columns
}

#[test]
fn dimensions_boundaries_full_pool_removal_faults_and_reset_match_reference() {
    for (sample, dimensions) in SAMPLES.into_iter().zip([2, 3]) {
        let bytes = glang_compiler::compile(sample, "bullets.glang").unwrap();
        let mut scalar = Vm::new_reference(&bytes, Limits::default()).unwrap();
        let mut batch = Vm::new(&bytes, Limits::default()).unwrap();
        for count in [0, 1, 63, 64, 65, 100_001] {
            for vm in [&mut scalar, &mut batch] {
                vm.reset().unwrap();
                let fill = vm
                    .resolve_export("fill", &[Type::U32], Some(Type::Bool))
                    .unwrap();
                assert_eq!(
                    vm.call(fill, &[Value::u32(count)], 100_000_000).unwrap(),
                    Some(Value::bool(count <= 100_000))
                );
            }
            assert_eq!(
                snapshot(&mut scalar, dimensions),
                snapshot(&mut batch, dimensions)
            );
            for dt in [0.0, 0.5, 0.5, 4.0] {
                for vm in [&mut scalar, &mut batch] {
                    let step = vm.resolve_export("step", &[Type::F32], None).unwrap();
                    vm.call(step, &[Value::f32(dt)], 100_000_000).unwrap();
                }
                let expected = snapshot(&mut scalar, dimensions);
                assert_eq!(
                    snapshot(&mut batch, dimensions),
                    expected,
                    "dimension={dimensions} count={count} dt={dt}"
                );
                let x: Vec<_> = expected[0].iter().map(|v| f32::from_bits(*v)).collect();
                assert!(x.windows(2).all(|pair| pair[0] < pair[1]));
            }
            assert!(batch.inspect_pool("bullets").unwrap().is_empty());
        }
        let mut failures = Vec::new();
        for vm in [&mut scalar, &mut batch] {
            let fill = vm
                .resolve_export("fill", &[Type::U32], Some(Type::Bool))
                .unwrap();
            vm.call(fill, &[Value::u32(65)], 100_000).unwrap();
            let fail = vm.resolve_export("fail", &[Type::F32], None).unwrap();
            let error = vm.call(fail, &[Value::f32(0.0)], 100_000).unwrap_err();
            failures.push((
                error.code,
                error.position,
                error.function,
                error.instruction,
            ));
            vm.reset().unwrap();
            assert!(vm.inspect_pool("bullets").unwrap().is_empty());
        }
        assert_eq!(failures[0], failures[1]);
    }
}

#[test]
fn memory_breakdown_matches_estimate_and_obeys_peak_budget() {
    for (sample, row_bytes) in SAMPLES.into_iter().zip([24, 32]) {
        let bytes = glang_compiler::compile(sample, "memory.glang").unwrap();
        let loaded = gvm_bytecode::load(&bytes, Limits::default()).unwrap();
        let requirements = loaded.requirements();
        assert_eq!(requirements.pool_data_bytes, 100_000 * row_bytes);
        assert_eq!(requirements.pool_removal_bytes, 12_504);
        for width in [1, 64] {
            let create = if width == 1 {
                Vm::new_reference
            } else {
                Vm::new
            };
            let vm = create(&bytes, Limits::default()).unwrap();
            let stats = vm.stats();
            let m = stats.memory;
            assert_eq!(m.pool_data_bytes, requirements.pool_data_bytes);
            assert_eq!(m.pool_removal_bytes, requirements.pool_removal_bytes);
            let scratch =
                requirements.kernel_words * 4 * width + requirements.kernel_instructions * 8;
            if width == 1 {
                assert_eq!(m.kernel_bytes, scratch);
            } else {
                assert!(
                    m.kernel_bytes > scratch,
                    "prepared instructions are charged"
                );
            }
            assert_eq!(
                stats.owned_bytes,
                m.module_bytes
                    + m.state_bytes
                    + m.pool_data_bytes
                    + m.pool_removal_bytes
                    + m.stack_bytes
                    + m.kernel_bytes
                    + m.management_bytes
            );
            assert!(stats.peak_owned_bytes >= stats.owned_bytes);
            let mut limits = Limits {
                max_owned_bytes: stats.peak_owned_bytes,
                ..Limits::default()
            };
            assert!(create(&bytes, limits).is_ok());
            limits.max_owned_bytes -= 1;
            assert_eq!(create(&bytes, limits).err().unwrap().code, "MemoryLimit");
            println!(
                "row={row_bytes} width={width} owned={} peak={} memory={m:?}",
                stats.owned_bytes, stats.peak_owned_bytes
            );
        }
    }
}
