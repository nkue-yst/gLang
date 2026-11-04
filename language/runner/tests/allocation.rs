use gvm_bytecode::{Limits, Type, Value};
use gvm_runtime::Vm;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

struct CountingAllocator;

thread_local! {
    static TRACK: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

fn count() {
    if TRACK.try_with(|v| v.get()).unwrap_or(false) {
        let _ = ALLOCATIONS.try_with(|v| v.set(v.get() + 1));
    }
}

// Systemへの委譲を保ち、試験スレッドの実行区間だけを計測する。
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, p: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count();
        unsafe { System.realloc(p, layout, size) }
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        unsafe { System.dealloc(p, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

#[test]
fn prepared_foreach_compaction_fault_and_reset_do_not_allocate() {
    let bytes = glang_compiler::compile(
        r#"
        struct Item { x: f32; id: u32; }
        state items: pool<Item> = pool(65);
        export fn fill() {
            let mut i: u32 = 0;
            while i < 65 {
                if items.push(Item { x: 1.0, id: i }) == false { trap(1); }
                i = i + 1;
            }
        }
        export fn step(divisor: f32) {
            foreach b in items {
                if b.id % 2 == 0 { remove b; }
                b.x = b.x / divisor;
            }
        }
    "#,
        "foreach-allocation.glang",
    )
    .unwrap();
    let mut vm = Vm::new(&bytes, Limits::default()).unwrap();
    let fill = vm.resolve_export("fill", &[], None).unwrap();
    let step = vm.resolve_export("step", &[Type::F32], None).unwrap();
    ALLOCATIONS.with(|v| v.set(0));
    TRACK.with(|v| v.set(true));
    let filled = vm.call(fill, &[], 100_000);
    let updated = vm.call(step, &[Value::f32(2.0)], 100_000);
    let count = vm.inspect_pool("items").unwrap().len();
    let failed = vm.call(step, &[Value::f32(0.0)], 100_000);
    let reset = vm.reset();
    TRACK.with(|v| v.set(false));
    assert_eq!(ALLOCATIONS.with(|v| v.get()), 0);
    assert!(filled.is_ok() && updated.is_ok() && reset.is_ok());
    assert_eq!(count, 32);
    assert_eq!(failed.unwrap_err().code, "DivisionByZero");
}

#[test]
fn prepared_pool_push_get_set_clear_failure_and_reset_do_not_allocate() {
    let bytes = glang_compiler::compile(r#"
        struct Item { p: vec2; id: u32; active: bool; }
        state items: pool<Item> = pool(1);
        export fn push() -> bool { return items.push(Item { p: vec2(1.0, 2.0), id: 3, active: true }); }
        export fn edit() -> f32 {
            let mut v = items.get(0);
            v.p.y = 4.0;
            items.set(0, v);
            return items.get(0).p.y;
        }
        export fn clear() { items.clear(); }
        export fn fail() -> u32 { return items.get(1).id; }
    "#, "pool-allocation.glang").unwrap();
    let mut vm = Vm::new(&bytes, Limits::default()).unwrap();
    let push = vm.resolve_export("push", &[], Some(Type::Bool)).unwrap();
    let edit = vm.resolve_export("edit", &[], Some(Type::F32)).unwrap();
    let clear = vm.resolve_export("clear", &[], None).unwrap();
    let fail = vm.resolve_export("fail", &[], Some(Type::U32)).unwrap();
    ALLOCATIONS.with(|v| v.set(0));
    TRACK.with(|v| v.set(true));
    let added = vm.call(push, &[], 1000);
    let full = vm.call(push, &[], 1000);
    let result = vm.call(edit, &[], 1000);
    let inspected = {
        let view = vm.inspect_pool("items").unwrap();
        matches!(view.column("p", 1).unwrap(), gvm_runtime::Column::F32(v) if v == [4.0])
    };
    let cleared = vm.call(clear, &[], 100);
    let failure = vm.call(fail, &[], 1000);
    let reset = vm.reset();
    let again = vm.call(push, &[], 1000);
    TRACK.with(|v| v.set(false));
    assert_eq!(ALLOCATIONS.with(|v| v.get()), 0);
    assert_eq!(added.unwrap(), Some(Value::bool(true)));
    assert_eq!(full.unwrap(), Some(Value::bool(false)));
    assert_eq!(result.unwrap(), Some(Value::f32(4.0)));
    assert!(inspected);
    assert!(cleared.is_ok() && reset.is_ok());
    assert_eq!(failure.unwrap_err().code, "PoolOutOfBounds");
    assert_eq!(again.unwrap(), Some(Value::bool(true)));
}

#[test]
fn prepared_structure_copies_returns_and_reset_do_not_allocate() {
    let bytes = glang_compiler::compile(r#"
        struct Item { position: vec3; velocity: vec3; life: i32; alive: bool; }
        state item: Item = Item { position: vec3(1.0, 2.0, 3.0), velocity: vec3(2.0, 0.0, 0.0), life: 10, alive: true };
        fn advance(item: Item, dt: f32) -> Item {
            let mut next = item;
            next.position = item.position + item.velocity * dt;
            return next;
        }
        export fn step(dt: f32) -> vec3 { item = advance(item, dt); return item.position; }
    "#, "structure-allocation.glang").unwrap();
    let mut vm = Vm::new(&bytes, Limits::default()).unwrap();
    let step = vm
        .resolve_export("step", &[Type::F32], Some(Type::Vec3))
        .unwrap();
    ALLOCATIONS.with(|v| v.set(0));
    TRACK.with(|v| v.set(true));
    let result = vm.call(step, &[Value::f32(0.5)], 1000);
    let reset = vm.reset();
    let again = vm.call(step, &[Value::f32(1.0)], 1000);
    TRACK.with(|v| v.set(false));
    assert_eq!(ALLOCATIONS.with(|v| v.get()), 0);
    assert_eq!(result.unwrap(), Some(Value::vec3(2.0, 2.0, 3.0)));
    assert!(reset.is_ok());
    assert_eq!(again.unwrap(), Some(Value::vec3(3.0, 2.0, 3.0)));
}

#[test]
fn prepared_vector_frames_state_and_faults_do_not_allocate() {
    let bytes = glang_compiler::compile(
        r#"
        state position: vec3 = vec3(1.0, 2.0, 3.0);
        fn advance(p: vec3, dt: f32) -> vec3 { return p + p * dt; }
        export fn step(dt: f32) -> vec3 {
            position = advance(position, dt);
            return position;
        }
        export fn fail(divisor: f32) -> vec3 { return position / divisor; }
    "#,
        "vector-allocation.glang",
    )
    .unwrap();
    let mut vm = Vm::new(&bytes, Limits::default()).unwrap();
    let step = vm
        .resolve_export("step", &[Type::F32], Some(Type::Vec3))
        .unwrap();
    let fail = vm
        .resolve_export("fail", &[Type::F32], Some(Type::Vec3))
        .unwrap();

    ALLOCATIONS.with(|v| v.set(0));
    TRACK.with(|v| v.set(true));
    let value = vm.call(step, &[Value::f32(2.0)], 1000);
    let fault = vm.call(fail, &[Value::f32(0.0)], 1000);
    let diagnostic = vm.diagnostics();
    let reset = vm.reset();
    let again = vm.call(step, &[Value::f32(1.0)], 1000);
    TRACK.with(|v| v.set(false));

    assert_eq!(ALLOCATIONS.with(|v| v.get()), 0);
    assert_eq!(value.unwrap(), Some(Value::vec3(3.0, 6.0, 9.0)));
    assert_eq!(fault.unwrap_err().code, "DivisionByZero");
    assert!(diagnostic.is_some() && reset.is_ok());
    assert_eq!(again.unwrap(), Some(Value::vec3(2.0, 4.0, 6.0)));
}

#[test]
fn prepared_success_fault_and_reset_do_not_allocate() {
    let bytes = glang_compiler::compile(
        "fn step(x: i32) -> i32 { \
             return x + 1; \
         } \
         export fn run(limit: i32) -> i32 { \
             let mut n = 0; \
             while n < limit { \
                 n = step(n); \
             } \
             return n; \
         } \
         export fn fail() { \
             trap(9); \
         }",
        "allocation.glang",
    )
    .unwrap();
    let mut vm = Vm::new(&bytes, Limits::default()).unwrap();
    let run = vm
        .resolve_export("run", &[Type::I32], Some(Type::I32))
        .unwrap();
    let fail = vm.resolve_export("fail", &[], None).unwrap();

    // コンパイルとVMの準備は対象外にし、呼出し・診断・resetだけを計測する。
    ALLOCATIONS.with(|v| v.set(0));
    TRACK.with(|v| v.set(true));
    let success = vm.call(run, &[Value::i32(100)], 10_000);
    let fault = vm.call(fail, &[], 100);
    let diagnostic = vm.diagnostics();
    let stats = vm.stats();
    let reset = vm.reset();
    let again = vm.call(run, &[Value::i32(3)], 100);
    TRACK.with(|v| v.set(false));

    // assertや失敗メッセージの表示に伴う確保は、計測終了後に行う。
    assert_eq!(ALLOCATIONS.with(|v| v.get()), 0);
    assert_eq!(success.unwrap(), Some(Value::i32(100)));
    assert_eq!(fault.unwrap_err().code, "Trap");
    assert!(diagnostic.is_some() && stats.owned_bytes > 0 && reset.is_ok());
    assert_eq!(again.unwrap(), Some(Value::i32(3)));
}

#[test]
fn prepared_state_and_host_calls_do_not_allocate() {
    struct Host {
        imports: Vec<gvm_bytecode::Import>,
        calls: u32,
    }
    impl gvm_runtime::Host for Host {
        fn imports(&self) -> &[gvm_bytecode::Import] {
            &self.imports
        }
        fn call(&mut self, _: u16, arguments: &[Value]) -> Result<Option<Value>, u32> {
            self.calls += 1;
            if arguments[0].bits == 9 {
                return Err(42);
            }
            Ok(Some(arguments[0]))
        }
    }
    let bytes = glang_compiler::compile(
        "state n: i32 = 0; import fn host(n: i32) -> i32;
         export fn step(value: i32) -> i32 { n = n + value; return host(n); }",
        "allocation.glang",
    )
    .unwrap();
    let mut host = Host {
        imports: vec![gvm_bytecode::Import {
            name: "host".into(),
            version: 1,
            parameters: vec![Type::I32],
            result: Some(Type::I32),
        }],
        calls: 0,
    };
    let mut vm = Vm::new_with_imports(&bytes, Limits::default(), &mut host).unwrap();
    let step = vm
        .resolve_export("step", &[Type::I32], Some(Type::I32))
        .unwrap();
    ALLOCATIONS.with(|v| v.set(0));
    TRACK.with(|v| v.set(true));
    let first = vm.call(step, &[Value::i32(4)], 100);
    let failed = vm.call(step, &[Value::i32(5)], 100);
    let diagnostic = vm.diagnostics();
    let reset = vm.reset();
    let again = vm.call(step, &[Value::i32(3)], 100);
    TRACK.with(|v| v.set(false));
    assert_eq!(ALLOCATIONS.with(|v| v.get()), 0);
    assert_eq!(first.unwrap(), Some(Value::i32(4)));
    assert_eq!(failed.unwrap_err().code, "HostFailure");
    assert_eq!(diagnostic.unwrap().detail, 42);
    assert!(reset.is_ok());
    assert_eq!(again.unwrap(), Some(Value::i32(3)));
}

#[test]
fn c_abi_execution_and_diagnostics_do_not_allocate() {
    use gvm_runtime::ffi::*;
    use std::ptr;
    let bytes = glang_compiler::compile(
        "state n: i32 = 0; export fn step() -> i32 { n = n + 1; return n; }
         export fn fail() { trap(7); }",
        "ffi-allocation.glang",
    )
    .unwrap();
    unsafe {
        let mut vm = ptr::null_mut();
        assert_eq!(
            gvm_create(
                1,
                bytes.as_ptr(),
                bytes.len(),
                gvm_default_limits(),
                ptr::null(),
                0,
                &mut vm,
                ptr::null_mut()
            ),
            OK
        );
        let mut step = GvmExport {
            instance: 0,
            function: 0,
            reserved: 0,
        };
        let mut fail = step;
        assert_eq!(
            gvm_resolve_export(
                vm,
                b"step".as_ptr(),
                4,
                ptr::null(),
                0,
                1,
                &mut step,
                ptr::null_mut()
            ),
            OK
        );
        assert_eq!(
            gvm_resolve_export(
                vm,
                b"fail".as_ptr(),
                4,
                ptr::null(),
                0,
                4,
                &mut fail,
                ptr::null_mut()
            ),
            OK
        );
        let mut output = GvmValue {
            ty: 4,
            words: [0; 3],
        };
        let mut diagnostic = GvmDiagnostic::from_error(None);
        let mut name = [0u8; 64];
        let mut required = 0;
        let mut stats = GvmStats::default();
        let mut memory = GvmMemoryStats::default();
        ALLOCATIONS.with(|v| v.set(0));
        TRACK.with(|v| v.set(true));
        let success = gvm_call(vm, step, ptr::null(), 0, 100, &mut output, &mut diagnostic);
        let failure = gvm_call(vm, fail, ptr::null(), 0, 100, &mut output, &mut diagnostic);
        let copied = gvm_copy_source_name(vm, name.as_mut_ptr(), name.len(), &mut required);
        let measured = gvm_get_stats(vm, &mut stats);
        let detailed = gvm_get_memory_stats(vm, &mut memory);
        let reset = gvm_reset(vm, ptr::null_mut());
        TRACK.with(|v| v.set(false));
        assert_eq!(ALLOCATIONS.with(|v| v.get()), 0);
        assert_eq!((success, failure, copied, reset), (OK, ERROR, OK, OK));
        assert_eq!((measured, detailed), (OK, OK));
        assert_eq!(
            stats.owned_bytes,
            memory.module_bytes
                + memory.state_bytes
                + memory.pool_data_bytes
                + memory.pool_removal_bytes
                + memory.stack_bytes
                + memory.kernel_bytes
                + memory.management_bytes
        );
        assert_eq!(diagnostic.detail, 7);
        assert_eq!(gvm_destroy(vm), OK);
    }
}
