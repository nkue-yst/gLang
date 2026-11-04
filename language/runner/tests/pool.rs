use gvm_bytecode::{Limits, Type, Value};
use gvm_runtime::{State, Vm};

#[test]
fn rust_column_view_exposes_live_scalar_components_only() {
    use gvm_runtime::Column;
    let bytes = glang_compiler::compile(SOURCE, "view.glang").unwrap();
    let mut vm = Vm::new(&bytes, Limits::default()).unwrap();
    let add = vm
        .resolve_export("add", &[Type::U32], Some(Type::Bool))
        .unwrap();
    vm.call(add, &[Value::u32(42)], 1000).unwrap();
    {
        let view = vm.inspect_pool("items").unwrap();
        assert_eq!((view.len(), view.capacity()), (1, 2));
        assert!(matches!(view.column("p", 2).unwrap(), Column::F32(v) if v == [3.0]));
        assert!(matches!(view.column("id", 0).unwrap(), Column::U32(v) if v == [42]));
        assert!(matches!(view.column("life", 0).unwrap(), Column::I32(v) if v == [-1]));
        assert!(matches!(view.column("enabled", 0).unwrap(), Column::Bool(v) if v == [1]));
        assert_eq!(view.column("p", 3).err().unwrap().code, "InvalidComponent");
        assert_eq!(
            view.column("missing", 0).err().unwrap().code,
            "UnknownField"
        );
    }
    assert_eq!(vm.state(), State::Ready);
    vm.reset().unwrap();
    let view = vm.inspect_pool("items").unwrap();
    assert!(view.is_empty());
    assert!(matches!(view.column("p", 0).unwrap(), Column::F32(v) if v.is_empty()));
}

const SOURCE: &str = r#"
    struct Item { p: vec3; velocity: vec2; id: u32; enabled: bool; life: i32; }
    const capacity: u32 = 2;
    state items: pool<Item> = pool(capacity);
    export fn add(id: u32) -> bool {
        return items.push(Item { id: id, p: vec3(1.0, 2.0, 3.0), velocity: vec2(4.0, 5.0), enabled: true, life: -1 });
    }
    export fn get(index: u32) -> u32 { return items.get(index).id; }
    export fn position(index: u32) -> vec3 { return items.get(index).p; }
    export fn replace(index: u32) {
        let mut value = items.get(index);
        value.p.z = 7.0;
        value.enabled = false;
        value.life = -20;
        value.id = 99;
        items.set(index, value);
    }
    export fn check() -> bool {
        let value = items.get(0);
        return value.enabled == false && value.life == -20 && value.velocity.y == 5.0;
    }
    export fn count() -> u32 { return items.len(); }
    export fn capacity_value() -> u32 { return items.capacity(); }
    export fn clear() { items.clear(); }
    export fn bad_set(index: u32) { items.set(index, items.get(0)); }
"#;

#[test]
fn pool_starts_empty_full_push_is_unchanged_and_clear_reset_keep_capacity() {
    let bytes = glang_compiler::compile(SOURCE, "pool.glang").unwrap();
    let mut vm = Vm::new(&bytes, Limits::default()).unwrap();
    let add = vm
        .resolve_export("add", &[Type::U32], Some(Type::Bool))
        .unwrap();
    let get = vm
        .resolve_export("get", &[Type::U32], Some(Type::U32))
        .unwrap();
    let count = vm.resolve_export("count", &[], Some(Type::U32)).unwrap();
    let capacity = vm
        .resolve_export("capacity_value", &[], Some(Type::U32))
        .unwrap();
    let clear = vm.resolve_export("clear", &[], None).unwrap();
    assert_eq!(vm.call(count, &[], 100).unwrap(), Some(Value::u32(0)));
    assert_eq!(vm.call(capacity, &[], 100).unwrap(), Some(Value::u32(2)));
    assert_eq!(
        vm.call(add, &[Value::u32(11)], 1000).unwrap(),
        Some(Value::bool(true))
    );
    assert_eq!(
        vm.call(add, &[Value::u32(22)], 1000).unwrap(),
        Some(Value::bool(true))
    );
    assert_eq!(
        vm.call(add, &[Value::u32(33)], 1000).unwrap(),
        Some(Value::bool(false))
    );
    assert_eq!(vm.call(count, &[], 100).unwrap(), Some(Value::u32(2)));
    assert_eq!(
        vm.call(get, &[Value::u32(0)], 100).unwrap(),
        Some(Value::u32(11))
    );
    assert_eq!(
        vm.call(get, &[Value::u32(1)], 100).unwrap(),
        Some(Value::u32(22))
    );
    let owned = vm.stats().owned_bytes;
    vm.call(clear, &[], 100).unwrap();
    assert_eq!(vm.call(count, &[], 100).unwrap(), Some(Value::u32(0)));
    assert_eq!(
        vm.call(add, &[Value::u32(44)], 1000).unwrap(),
        Some(Value::bool(true))
    );
    vm.reset().unwrap();
    assert_eq!(vm.call(count, &[], 100).unwrap(), Some(Value::u32(0)));
    assert_eq!(vm.call(capacity, &[], 100).unwrap(), Some(Value::u32(2)));
    assert_eq!(vm.stats().owned_bytes, owned);
}

#[test]
fn pool_columns_preserve_types_and_out_of_bounds_faults_reset() {
    let bytes = glang_compiler::compile(SOURCE, "pool.glang").unwrap();
    let mut vm = Vm::new(&bytes, Limits::default()).unwrap();
    let add = vm
        .resolve_export("add", &[Type::U32], Some(Type::Bool))
        .unwrap();
    let replace = vm.resolve_export("replace", &[Type::U32], None).unwrap();
    let position = vm
        .resolve_export("position", &[Type::U32], Some(Type::Vec3))
        .unwrap();
    let check = vm.resolve_export("check", &[], Some(Type::Bool)).unwrap();
    let bad_set = vm.resolve_export("bad_set", &[Type::U32], None).unwrap();
    vm.call(add, &[Value::u32(u32::MAX)], 1000).unwrap();
    vm.call(replace, &[Value::u32(0)], 1000).unwrap();
    assert_eq!(
        vm.call(position, &[Value::u32(0)], 1000).unwrap(),
        Some(Value::vec3(1.0, 2.0, 7.0))
    );
    assert_eq!(vm.call(check, &[], 1000).unwrap(), Some(Value::bool(true)));
    let error = vm.call(bad_set, &[Value::u32(u32::MAX)], 1000).unwrap_err();
    assert_eq!(error.code, "PoolOutOfBounds");
    assert_eq!(error.detail, u32::MAX);
    assert!(error.position.is_some());
    assert_eq!(vm.state(), State::Faulted);
    vm.reset().unwrap();
    assert_eq!(
        vm.call(position, &[Value::u32(0)], 1000).unwrap_err().code,
        "PoolOutOfBounds"
    );
}

#[test]
fn pool_rules_and_memory_limits_are_enforced_before_execution() {
    for (source, code) in [
        (
            "state items: pool<i32> = pool(2); export fn run() {}",
            "InvalidPool",
        ),
        (
            "struct S {} state items: pool<S> = pool(0); export fn run() {}",
            "InvalidCapacity",
        ),
        (
            "struct S {} state items: pool<S> = pool(2); export fn run() { items.push(S {}); }",
            "UnusedPushResult",
        ),
        (
            "struct S {} state items: pool<S> = pool(2); export fn run() { let i: i32 = 0; items.get(i); }",
            "TypeMismatch",
        ),
        (
            "struct S {} struct T {} state items: pool<S> = pool(2); export fn run() { let added = items.push(T {}); }",
            "TypeMismatch",
        ),
        (
            "struct S {} state items: pool<S> = pool(2); const count: u32 = items.len(); export fn run() {}",
            "NotConstant",
        ),
    ] {
        assert_eq!(
            glang_compiler::compile(source, "invalid.glang")
                .unwrap_err()
                .code,
            code,
            "{source}"
        );
    }
    let bytes = glang_compiler::compile(SOURCE, "pool.glang").unwrap();
    let mut module =
        gvm_bytecode::decode(&bytes, &mut gvm_bytecode::Budget::new(1_000_000)).unwrap();
    module.pools[0].capacity = u32::MAX;
    let bytes = gvm_bytecode::encode(&module).unwrap();
    assert_eq!(
        Vm::new(&bytes, Limits::default()).err().unwrap().code,
        "MemoryLimit"
    );
    module.pools[0].capacity = 0;
    assert_eq!(
        Vm::new(&gvm_bytecode::encode(&module).unwrap(), Limits::default())
            .err()
            .unwrap()
            .code,
        "InvalidModule"
    );
    module.pools[0].capacity = 2;
    module.pools[0].record = 99;
    assert_eq!(
        Vm::new(&gvm_bytecode::encode(&module).unwrap(), Limits::default())
            .err()
            .unwrap()
            .code,
        "InvalidModule"
    );
}
