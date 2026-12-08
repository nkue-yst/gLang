use gvm_bytecode::{Limits, Type, Value};
use gvm_runtime::{Column, State, Vm};

#[test]
fn documented_collection_program_runs_without_an_engine() {
    let document = include_str!("../../../docs/user/language-and-vm.md");
    let example = document
        .split("## 7. ")
        .nth(1)
        .unwrap()
        .split("```text")
        .nth(1)
        .unwrap()
        .split("```")
        .next()
        .unwrap();
    let bytes = glang_compiler::compile(example, "documented.glang").unwrap();
    let mut vm = Vm::new(&bytes, Limits::default()).unwrap();
    let main = vm.resolve_export("main", &[], Some(Type::I32)).unwrap();
    assert_eq!(vm.call(main, &[], 1_000_000).unwrap(), Some(Value::i32(0)));
}

const SOURCE: &str = r#"
    struct Item { p: vec3; velocity: vec3; id: u32; life: i32; }
    state items: pool<Item> = pool(65);
    state multiplier: f32 = 2.0;
    fn scaled(v: vec3, dt: f32) -> vec3 {
        if dt == 0.0 { return v; }
        return v * dt;
    }
    fn moved(v: vec3, velocity: vec3, dt: f32) -> vec3 {
        return v + scaled(velocity, dt);
    }
    export fn fill(count: u32) {
        let mut i: u32 = 0;
        while i < count {
            let added = items.push(Item { p: vec3(0.0, 1.0, 2.0), velocity: vec3(1.0, 2.0, 3.0), id: i, life: i32(i % 3) });
            if added == false { trap(99); }
            i = i + 1;
        }
    }
    export fn step(dt: f32) {
        let scale = dt * multiplier;
        foreach b in items {
            b.p = moved(b.p, b.velocity, scale);
            b.life = b.life - 1;
            if b.life < 0 { remove b; }
            // remove後は同じ個体を更新しない。
            b.p.x = b.p.x + 10.0;
        }
    }
    export fn count() -> u32 { return items.len(); }
    export fn remove_all() { foreach b in items { remove b; } }
    export fn safe(divisor: f32) {
        foreach b in items {
            if divisor != 0.0 && b.p.x / divisor > 0.0 { b.p.y = 9.0; }
        }
    }
    export fn fail(divisor: f32) { foreach b in items { b.p.x = 1.0 / divisor; } }
"#;

#[test]
fn kernel_metadata_effects_captures_and_back_edges_are_verified() {
    use gvm_bytecode::{Budget, Instruction, Op, decode, encode, load};
    let bytes = glang_compiler::compile(SOURCE, "foreach.glang").unwrap();
    let module = || decode(&bytes, &mut Budget::new(10_000_000)).unwrap();
    for op in [
        Op::StateLoad,
        Op::StateStore,
        Op::Call,
        Op::CallImport,
        Op::PoolLen,
        Op::PoolClear,
        Op::ForEach,
        Op::ParallelFor,
        Op::Jump,
    ] {
        let mut m = module();
        let kernel = m.functions.iter_mut().find(|f| f.kernel.is_some()).unwrap();
        kernel.code[0] = Instruction {
            op,
            a: 0,
            b: 0,
            c: 0,
        };
        assert_eq!(
            load(&encode(&m).unwrap(), Limits::default())
                .err()
                .unwrap()
                .code,
            "InvalidKernel",
            "{op:?}"
        );
    }
    let mut m = module();
    let kernel = m
        .functions
        .iter_mut()
        .find(|f| f.kernel.is_some() && f.parameters > 1)
        .unwrap();
    kernel.code[0] = Instruction {
        op: Op::Copy,
        a: 1,
        b: 1,
        c: 0,
    };
    assert_eq!(
        load(&encode(&m).unwrap(), Limits::default())
            .err()
            .unwrap()
            .code,
        "InvalidKernel"
    );
    for parameters in [0, u16::MAX] {
        let mut m = module();
        m.functions
            .iter_mut()
            .find(|f| f.kernel.is_some())
            .unwrap()
            .parameters = parameters;
        assert!(load(&encode(&m).unwrap(), Limits::default()).is_err());
    }
    let mut m = module();
    m.functions
        .iter_mut()
        .flat_map(|f| &mut f.code)
        .find(|i| i.op == Op::ForEach)
        .unwrap()
        .b = 0;
    assert_eq!(
        load(&encode(&m).unwrap(), Limits::default())
            .err()
            .unwrap()
            .code,
        "InvalidOperand"
    );
}

#[test]
fn foreach_captures_inlines_and_removes_stably_at_boundary_counts() {
    let bytes = glang_compiler::compile(SOURCE, "foreach.glang").unwrap();
    let mut vm = Vm::new(&bytes, Limits::default()).unwrap();
    let fill = vm.resolve_export("fill", &[Type::U32], None).unwrap();
    let step = vm.resolve_export("step", &[Type::F32], None).unwrap();
    let remove = vm.resolve_export("remove_all", &[], None).unwrap();
    for count in [0, 1, 63, 64, 65] {
        vm.reset().unwrap();
        vm.call(fill, &[Value::u32(count)], 100_000).unwrap();
        vm.call(step, &[Value::f32(0.5)], 100_000).unwrap();
        let expected: Vec<_> = (0..count).filter(|i| i % 3 != 0).collect();
        {
            let view = vm.inspect_pool("items").unwrap();
            assert_eq!(view.len(), expected.len());
            assert!(matches!(view.column("id", 0).unwrap(), Column::U32(v) if v == expected));
            assert!(
                matches!(view.column("p", 0).unwrap(), Column::F32(v) if v.iter().all(|x| *x == 11.0))
            );
            assert!(
                matches!(view.column("p", 2).unwrap(), Column::F32(v) if v.iter().all(|x| *x == 5.0))
            );
        }
        vm.call(remove, &[], 100_000).unwrap();
        assert!(vm.inspect_pool("items").unwrap().is_empty());
    }
}

#[test]
fn foreach_short_circuit_faults_and_budget_preserve_vm_state_rules() {
    let bytes = glang_compiler::compile(SOURCE, "foreach.glang").unwrap();
    let mut vm = Vm::new(&bytes, Limits::default()).unwrap();
    let fill = vm.resolve_export("fill", &[Type::U32], None).unwrap();
    let safe = vm.resolve_export("safe", &[Type::F32], None).unwrap();
    let fail = vm.resolve_export("fail", &[Type::F32], None).unwrap();
    vm.call(fill, &[Value::u32(65)], 100_000).unwrap();
    vm.call(safe, &[Value::f32(0.0)], 100_000).unwrap();
    let fault = vm.call(fail, &[Value::f32(0.0)], 100_000).unwrap_err();
    assert_eq!(fault.code, "DivisionByZero");
    assert!(fault.position.is_some());
    assert!(
        vm.function_name(fault.function.unwrap())
            .unwrap()
            .starts_with("$kernel")
    );
    assert_eq!(vm.state(), State::Faulted);
    assert_eq!(vm.inspect_pool("items").err().unwrap().code, "InvalidState");
    vm.reset().unwrap();
    vm.call(fill, &[Value::u32(65)], 100_000).unwrap();
    assert_eq!(
        vm.call(safe, &[Value::f32(0.0)], 100).unwrap_err().code,
        "FuelExhausted"
    );
    vm.reset().unwrap();
    assert!(vm.inspect_pool("items").unwrap().is_empty());
}

#[test]
fn foreach_rejects_external_writes_effects_and_unsupported_control() {
    let prefix = "struct Item { x: i32; } state items: pool<Item> = pool(2); state n: i32 = 1; import fn host();";
    for body in [
        "n = 2;",
        "outer = 2;",
        "items.clear();",
        "let value = items.get(0);",
        "host();",
        "while true {}",
        "break;",
        "continue;",
        "return;",
        "foreach other in items {}",
        "parallel_for other in items {}",
        "b = Item { x: 2 };",
    ] {
        let source = format!(
            "{prefix} export fn run() {{ let mut outer = 1; foreach b in items {{ {body} }} }}"
        );
        for keyword in ["foreach", "parallel_for"] {
            let program = source.replacen("foreach", keyword, 1);
            assert!(
                glang_compiler::compile(&program, "invalid.glang").is_err(),
                "{program}"
            );
        }
    }
    for helper in [
        "fn impure() -> i32 { return n; }",
        "fn impure() -> i32 { n = 2; return n; }",
        "fn impure() -> i32 { host(); return 1; }",
        "fn impure() -> i32 { while false {} return 1; }",
        "fn impure() -> i32 { items.clear(); return 1; }",
        "fn impure() -> i32 { return indirect(); } fn indirect() -> i32 { return n; }",
    ] {
        let source = format!(
            "{prefix} {helper} export fn run() {{ foreach b in items {{ b.x = impure(); }} }}"
        );
        for keyword in ["foreach", "parallel_for"] {
            let program = source.replace("foreach", keyword);
            assert!(
                glang_compiler::compile(&program, "impure.glang").is_err(),
                "{program}"
            );
        }
    }
}

#[test]
fn parallel_for_is_contextual_and_updates_fields() {
    let source = r#"
        struct Pair { x: i32; y: i32; }
        state pairs: pool<Pair> = pool(1);
        fn parallel_for() {}
        export fn main() -> i32 {
            parallel_for();
            let mut parallel_for = 1;
            parallel_for = 2;
            if pairs.push(Pair { x: 1, y: 2 }) == false { return 1; }
            parallel_for p in pairs {
                p.x = p.x + parallel_for;
                p.y = p.y + parallel_for;
            }
            return pairs.get(0).x + pairs.get(0).y;
        }
    "#;
    let bytes = glang_compiler::compile(source, "fields.glang").unwrap();
    for mut vm in [
        Vm::new(&bytes, Limits::default()).unwrap(),
        Vm::new_reference(&bytes, Limits::default()).unwrap(),
    ] {
        let main = vm.resolve_export("main", &[], Some(Type::I32)).unwrap();
        assert_eq!(vm.call(main, &[], 10_000).unwrap(), Some(Value::i32(7)));
    }
}
