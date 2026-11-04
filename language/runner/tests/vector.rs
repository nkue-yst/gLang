use gvm_bytecode::{Limits, Type, Value};
use gvm_runtime::{State, Vm};

#[test]
fn vectors_copy_components_state_and_call_frames() {
    let source = r#"
        const axis: vec3 = vec3(1.0, 2.0, 3.0);
        const length2: f32 = dot(axis, axis);
        state position: vec3 = -axis / 2.0;
        fn move_by(p: vec3, dt: f32, velocity: vec3) -> vec3 {
            return p + velocity * dt;
        }
        fn change() -> f32 { position.y = 99.0; return 4.0; }
        export fn step(dt: f32) -> vec3 {
            let mut copy = position;
            copy.x = length2;
            position = move_by(position, dt, copy);
            return position;
        }
        export fn snapshot() -> vec3 {
            let old = position;
            position.x = change();
            return old + position;
        }
        export fn read() -> vec3 { return position; }
        export fn two(p: vec2) -> vec2 { return -p / 2.0; }
    "#;
    let bytes = glang_compiler::compile(source, "vectors.glang").unwrap();
    let mut vm = Vm::new(&bytes, Limits::default()).unwrap();
    let step = vm
        .resolve_export("step", &[Type::F32], Some(Type::Vec3))
        .unwrap();
    let read = vm.resolve_export("read", &[], Some(Type::Vec3)).unwrap();
    let snapshot = vm
        .resolve_export("snapshot", &[], Some(Type::Vec3))
        .unwrap();
    let two = vm
        .resolve_export("two", &[Type::Vec2], Some(Type::Vec2))
        .unwrap();
    assert_eq!(
        vm.call(read, &[], 100).unwrap(),
        Some(Value::vec3(-0.5, -1.0, -1.5))
    );
    assert_eq!(
        vm.call(step, &[Value::f32(2.0)], 1000).unwrap(),
        Some(Value::vec3(27.5, -3.0, -4.5))
    );
    vm.reset().unwrap();
    assert_eq!(
        vm.call(snapshot, &[], 1000).unwrap(),
        Some(Value::vec3(3.5, 98.0, -3.0))
    );
    assert_eq!(
        vm.call(two, &[Value::vec2(2.0, 4.0)], 100).unwrap(),
        Some(Value::vec2(-1.0, -2.0))
    );
}

#[test]
fn vectors_reject_type_component_and_numeric_errors() {
    for expression in [
        "vec2(1.0, 2.0) == vec2(1.0, 2.0)",
        "vec2(1.0, 2.0) * vec2(1.0, 2.0)",
        "2.0 * vec2(1.0, 2.0)",
        "vec2(1.0, 2.0) + vec3(1.0, 2.0, 3.0)",
        "vec2(1.0, 2.0).z",
        "vec3(1.0, 2.0, 3.0).w",
        "vec2(1, 2)",
        "dot(1.0, 2.0)",
        "f32(vec2(1.0, 2.0))",
    ] {
        let source = format!("export fn run() {{ let value = {expression}; }}");
        assert!(
            glang_compiler::compile(&source, "invalid.glang").is_err(),
            "{expression}"
        );
    }
    assert!(
        glang_compiler::compile("export fn run(v: vec2) { v.x = 1.0; }", "immutable.glang")
            .is_err()
    );
    for (expression, code) in [
        ("vec3(1.0, 2.0, 3.0) / 0.0", "DivisionByZero"),
        ("dot(vec2(3.0e38, 1.0), vec2(2.0, 1.0))", "NonFinite"),
    ] {
        let source = format!("const bad: f32 = ({expression}).x; export fn run() {{}}");
        assert_eq!(
            glang_compiler::compile(&source, "constant.glang")
                .unwrap_err()
                .code,
            code
        );
    }

    let bytes = glang_compiler::compile(
        "export fn run(v: vec3) -> vec3 { return v * 2.0; }",
        "fault.glang",
    )
    .unwrap();
    let mut vm = Vm::new(&bytes, Limits::default()).unwrap();
    let run = vm
        .resolve_export("run", &[Type::Vec3], Some(Type::Vec3))
        .unwrap();
    assert_eq!(
        vm.call(run, &[Value::vec3(0.0, 1.0, f32::NAN)], 100)
            .unwrap_err()
            .code,
        "InvalidArgument"
    );
    assert_eq!(vm.state(), State::Ready);
    let error = vm
        .call(run, &[Value::vec3(0.0, 1.0, 3.0e38)], 100)
        .unwrap_err();
    assert_eq!(error.code, "NonFinite");
    assert!(error.position.is_some());
    assert_eq!(vm.state(), State::Faulted);
    vm.reset().unwrap();
    assert_eq!(
        vm.call(run, &[Value::vec3(1.0, 2.0, 3.0)], 100).unwrap(),
        Some(Value::vec3(2.0, 4.0, 6.0))
    );
}

#[test]
fn vector_short_circuit_keeps_inactive_arithmetic_inactive() {
    let source = r#"
        const ok: bool = true || dot(vec2(1.0, 2.0) / 0.0, vec2(1.0, 2.0)) > 0.0;
        export fn run(enabled: bool, divisor: f32) -> bool {
            return ok && (enabled && (vec3(1.0, 2.0, 3.0) / divisor).z > 0.0);
        }
    "#;
    let bytes = glang_compiler::compile(source, "mask.glang").unwrap();
    let mut vm = Vm::new(&bytes, Limits::default()).unwrap();
    let run = vm
        .resolve_export("run", &[Type::Bool, Type::F32], Some(Type::Bool))
        .unwrap();
    assert_eq!(
        vm.call(run, &[Value::bool(false), Value::f32(0.0)], 100)
            .unwrap(),
        Some(Value::bool(false))
    );
    assert_eq!(
        vm.call(run, &[Value::bool(true), Value::f32(0.0)], 100)
            .unwrap_err()
            .code,
        "DivisionByZero"
    );
}

#[test]
fn vector_verifier_checks_component_bounds_initialization_and_payloads() {
    use gvm_bytecode::{Budget, Instruction, Op, decode, encode, load};
    let bytes = glang_compiler::compile(
        "export fn run(v: vec2) -> f32 { return v.x; }",
        "verify.glang",
    )
    .unwrap();
    let module = || decode(&bytes, &mut Budget::new(1_000_000)).unwrap();
    let reject = |m: &gvm_bytecode::Module, code| {
        assert_eq!(
            load(&encode(m).unwrap(), Limits::default())
                .err()
                .unwrap()
                .code,
            code
        );
    };
    let mut m = module();
    m.functions[0].code[0].c = 2;
    reject(&m, "InvalidOperand");
    let mut m = module();
    m.functions[0].code[0] = Instruction::new(Op::ComponentStore, 0, 1, 0);
    reject(&m, "UninitializedRegister");
    let mut m = module();
    let mut bad = Value::vec2(1.0, 2.0);
    bad.extra[1] = 1;
    m.constants.push(bad);
    reject(&m, "InvalidModule");
    let mut m = module();
    m.constants.push(Value::vec3(1.0, 2.0, f32::INFINITY));
    reject(&m, "InvalidModule");
}
