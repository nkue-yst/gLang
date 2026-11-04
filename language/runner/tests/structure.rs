use gvm_bytecode::{Budget, Limits, Type, Value, decode, encode, load};
use gvm_runtime::Vm;

const SOURCE: &str = r#"
    const initial: Particle = Particle { life: 8, active: true, p: vec3(1.0, 2.0, 3.0), speed: 4.0 };
    const projected: vec3 = initial.p;
    state current: Particle = initial;
    state total: i32 = 10;
    fn moved(p: Particle, dt: f32) -> Particle {
        let mut value = p;
        value.p = value.p + vec3(value.speed, 0.0, 0.0) * dt;
        value.life = value.life - 1;
        return value;
    }
    fn change() -> f32 { current.p.y = 99.0; return 7.0; }
    export fn step(dt: f32) -> vec3 {
        current = moved(current, dt);
        return current.p;
    }
    export fn nested_assignment() -> vec3 {
        current.p.x = change();
        return current.p;
    }
    export fn check() -> i32 {
        let mut copy = current;
        copy.life = 100;
        copy.active = false;
        if copy.life != 100 || copy.active || current.active == false { return -1; }
        return current.life + total;
    }
    struct Particle { p: vec3; speed: f32; active: bool; life: i32; }
    struct Empty {}
    state empty: Empty = Empty {};
    fn identity(v: Empty) -> Empty { return v; }
    export fn zero_size() { empty = identity(empty); }
"#;

#[test]
fn structure_values_state_and_internal_returns_copy_all_fields() {
    let bytes = glang_compiler::compile(SOURCE, "structure.glang").unwrap();
    let mut vm = Vm::new(&bytes, Limits::default()).unwrap();
    let step = vm
        .resolve_export("step", &[Type::F32], Some(Type::Vec3))
        .unwrap();
    let check = vm.resolve_export("check", &[], Some(Type::I32)).unwrap();
    let assign = vm
        .resolve_export("nested_assignment", &[], Some(Type::Vec3))
        .unwrap();
    let empty = vm.resolve_export("zero_size", &[], None).unwrap();
    assert_eq!(vm.call(check, &[], 1000).unwrap(), Some(Value::i32(18)));
    assert_eq!(
        vm.call(step, &[Value::f32(0.5)], 1000).unwrap(),
        Some(Value::vec3(3.0, 2.0, 3.0))
    );
    assert_eq!(vm.call(check, &[], 1000).unwrap(), Some(Value::i32(17)));
    assert_eq!(
        vm.call(assign, &[], 1000).unwrap(),
        Some(Value::vec3(7.0, 99.0, 3.0))
    );
    assert_eq!(vm.call(empty, &[], 1000).unwrap(), None);
    vm.reset().unwrap();
    assert_eq!(vm.call(check, &[], 1000).unwrap(), Some(Value::i32(18)));
}

#[test]
fn structure_constructor_evaluates_in_source_order() {
    let bytes = glang_compiler::compile(
        r#"
        struct Pair { first: i32; second: i32; }
        state n: i32 = 0;
        fn next() -> i32 { n = n + 1; return n; }
        export fn run() -> i32 {
            let pair = Pair { second: next(), first: next() };
            return pair.first * 10 + pair.second;
        }
    "#,
        "order.glang",
    )
    .unwrap();
    let mut vm = Vm::new(&bytes, Limits::default()).unwrap();
    let run = vm.resolve_export("run", &[], Some(Type::I32)).unwrap();
    assert_eq!(vm.call(run, &[], 1000).unwrap(), Some(Value::i32(21)));
}

#[test]
fn structure_rules_reject_invalid_layouts_values_and_public_types() {
    for (source, code) in [
        (
            "struct S { x: i32; x: i32; } export fn run() {}",
            "DuplicateField",
        ),
        ("struct S { x: S; } export fn run() {}", "NestedStructure"),
        ("struct S {} export fn run(v: S) {}", "InvalidHostType"),
        (
            "struct S {} import fn host() -> S; export fn run() {}",
            "InvalidHostType",
        ),
        (
            "struct S {} struct T {} export fn run() { let v: S = T {}; }",
            "TypeMismatch",
        ),
        (
            "struct S { x: i32; } export fn run() { let v = S {}; }",
            "MissingField",
        ),
        (
            "struct S { x: i32; } export fn run() { let v = S { x: 1, x: 2 }; }",
            "DuplicateField",
        ),
        (
            "struct S { x: i32; } export fn run() { let v = S { y: 1 }; }",
            "UnknownField",
        ),
        (
            "struct S { x: i32; } export fn run() { let v = S { x: 1 }; v.x = 2; }",
            "ImmutableAssignment",
        ),
        (
            "struct S {} export fn run() { let v = S {} == S {}; }",
            "TypeMismatch",
        ),
        (
            "struct S { x: i32; } const a: S = b; const b: S = a; export fn run() {}",
            "ConstantCycle",
        ),
    ] {
        let error = glang_compiler::compile(source, "invalid.glang").unwrap_err();
        assert_eq!(error.code, code, "{source}");
        assert!(error.position.line > 0 && error.position.column > 0);
    }
}

#[test]
fn verifier_rejects_unknown_records_nested_fields_and_corrupted_access() {
    let bytes = glang_compiler::compile(SOURCE, "structure.glang").unwrap();
    let module = || decode(&bytes, &mut Budget::new(1_000_000)).unwrap();
    let mut m = module();
    m.structures[0].fields[0].ty = Type::Record(0);
    assert_eq!(
        load(&encode(&m).unwrap(), Limits::default())
            .err()
            .unwrap()
            .code,
        "InvalidModule"
    );
    let mut m = module();
    m.functions[0].registers[0] = Type::Record(99);
    assert_eq!(
        load(&encode(&m).unwrap(), Limits::default())
            .err()
            .unwrap()
            .code,
        "InvalidModule"
    );
    let mut m = module();
    let field = m
        .functions
        .iter_mut()
        .flat_map(|f| &mut f.code)
        .find(|i| i.op == gvm_bytecode::Op::FieldLoad)
        .unwrap();
    field.c = u16::MAX;
    assert_eq!(
        load(&encode(&m).unwrap(), Limits::default())
            .err()
            .unwrap()
            .code,
        "InvalidOperand"
    );
    let mut m = module();
    m.functions[0].exported = true;
    assert_eq!(
        load(&encode(&m).unwrap(), Limits::default())
            .err()
            .unwrap()
            .code,
        "InvalidModule"
    );
}
