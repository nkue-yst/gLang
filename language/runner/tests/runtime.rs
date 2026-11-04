use gvm_bytecode::{Limits, Type, Value};
use gvm_runtime::{State, Vm};

fn vm(source: &str) -> Vm<'static> {
    Vm::new(
        &glang_compiler::compile(source, "runtime.glang").unwrap(),
        Limits::default(),
    )
    .unwrap()
}

#[test]
fn fault_diagnostics_reset_and_preflight_rejection() {
    let mut vm = vm("export fn divide(x: i32) -> i32 {\n    return 10 / x;\n}");
    let export = vm
        .resolve_export("divide", &[Type::I32], Some(Type::I32))
        .unwrap();

    // 実行前の拒否ではReadyを保ち、実行時の失敗でだけFaultedへ遷移する。
    assert_eq!(
        vm.call(export, &[Value::u32(0)], 100).unwrap_err().code,
        "InvalidArgument"
    );
    assert_eq!(
        vm.call(export, &[Value::i32(0)], 0).unwrap_err().code,
        "InvalidFuel"
    );
    assert_eq!(vm.state(), State::Ready);

    let fault = vm.call(export, &[Value::i32(0)], 100).unwrap_err();
    assert_eq!(fault.code, "DivisionByZero");
    assert_eq!(fault.position.unwrap().line, 2);
    assert_eq!(vm.function_name(fault.function.unwrap()), Some("divide"));
    assert_eq!(vm.diagnostics(), Some(fault));
    assert_eq!(vm.state(), State::Faulted);
    assert_eq!(
        vm.call(export, &[Value::i32(2)], 100).unwrap_err().code,
        "InvalidState"
    );

    // reset後も同じ公開関数の識別子を再利用できる。
    vm.reset().unwrap();
    assert_eq!(vm.diagnostics(), None);
    assert_eq!(
        vm.call(export, &[Value::i32(2)], 100).unwrap(),
        Some(Value::i32(5))
    );
}

#[test]
fn arithmetic_and_conversion_failures_are_consistent() {
    for (body, ty, value, code) in [
        (
            "x + 1",
            Type::I32,
            Value::i32(i32::MAX),
            "ArithmeticOverflow",
        ),
        ("-x", Type::I32, Value::i32(i32::MIN), "ArithmeticOverflow"),
        (
            "x / -1",
            Type::I32,
            Value::i32(i32::MIN),
            "ArithmeticOverflow",
        ),
        ("x - 1", Type::U32, Value::u32(0), "ArithmeticOverflow"),
        ("x * 2.0", Type::F32, Value::f32(f32::MAX), "NonFinite"),
        ("sqrt(x)", Type::F32, Value::f32(-1.0), "DomainError"),
    ] {
        let name = match ty {
            Type::I32 => "i32",
            Type::U32 => "u32",
            Type::F32 => "f32",
            _ => unreachable!(),
        };
        let mut vm = vm(&format!(
            "export fn test(x: {name}) -> {name} {{ return {body}; }}"
        ));
        let export = vm.resolve_export("test", &[ty], Some(ty)).unwrap();
        assert_eq!(vm.call(export, &[value], 100).unwrap_err().code, code);
    }

    // 非有限の入力値と、有限だが変換先の範囲を超える値を区別する。
    let mut vm = vm("export fn convert(x: f32) -> i32 { return i32(x); }");
    let export = vm
        .resolve_export("convert", &[Type::F32], Some(Type::I32))
        .unwrap();
    assert_eq!(
        vm.call(export, &[Value::f32(f32::INFINITY)], 100)
            .unwrap_err()
            .code,
        "InvalidArgument"
    );
    assert_eq!(
        vm.call(export, &[Value::f32(2147483648.0)], 100)
            .unwrap_err()
            .code,
        "InvalidConversion"
    );
}

#[test]
fn fuel_covers_loops_calls_returns_and_copies() {
    let mut vm = vm("fn add(x: i32) -> i32 { \
             return x + 1; \
         } \
         export fn main() -> i32 { \
             let mut x = 0; \
             while true { \
                 x = add(x); \
             } \
         }");
    let export = vm.resolve_export("main", &[], Some(Type::I32)).unwrap();
    let error = vm.call(export, &[], 100).unwrap_err();
    assert_eq!(error.code, "FuelExhausted");
    assert_eq!(vm.state(), State::Faulted);
    assert!(vm.stats().fuel_remaining < 3);

    vm.reset().unwrap();
    assert_eq!(vm.call(export, &[], 1).unwrap_err().code, "FuelExhausted");
}

#[test]
fn trap_signature_and_foreign_exports() {
    let mut first = vm("export fn main() -> i32 { trap(123); }");
    let export = first.resolve_export("main", &[], Some(Type::I32)).unwrap();
    assert!(first.resolve_export("main", &[], Some(Type::U32)).is_err());

    // 同じ名前・署名でも、別インスタンスで解決した識別子は使えない。
    let mut second = vm("export fn main() -> i32 { return 0; }");
    assert_eq!(
        second.call(export, &[], 100).unwrap_err().code,
        "InvalidExport"
    );

    let error = first.call(export, &[], 100).unwrap_err();
    assert_eq!(error.code, "Trap");
    assert_eq!(error.detail, 123);
}

#[test]
fn memory_peak_includes_preparation_and_limits_are_enforced() {
    let bytes = glang_compiler::compile(
        "fn f() -> i32 { return 1; } export fn main() -> i32 { return f(); }",
        "memory.glang",
    )
    .unwrap();
    let vm = Vm::new(&bytes, Limits::default()).unwrap();
    let stats = vm.stats();
    assert!(stats.peak_owned_bytes >= stats.owned_bytes + bytes.len());
    assert_eq!(stats.call_depth, 2);

    // ロード・準備中のピークと同じ予算なら成功し、1 byte少なければ拒否する。
    assert!(
        Vm::new(
            &bytes,
            Limits {
                max_owned_bytes: stats.peak_owned_bytes,
                ..Limits::default()
            }
        )
        .is_ok()
    );
    assert_eq!(
        Vm::new(
            &bytes,
            Limits {
                max_owned_bytes: stats.peak_owned_bytes - 1,
                ..Limits::default()
            }
        )
        .err()
        .unwrap()
        .code,
        "MemoryLimit"
    );

    assert_eq!(
        Vm::new(
            &bytes,
            Limits {
                max_call_depth: 1,
                ..Limits::default()
            }
        )
        .err()
        .unwrap()
        .code,
        "DepthLimit"
    );
}

#[test]
fn mutated_modules_cannot_bypass_runtime_validation() {
    let bytes =
        glang_compiler::compile("export fn main() -> i32 { return 0; }", "mutate.glang").unwrap();

    // 有効なままの変異は実行まで進めるが、短いfuelで停止できるようにする。
    for offset in 0..bytes.len() {
        let mut corrupted = bytes.clone();
        corrupted[offset] ^= 0xff;
        let result = std::panic::catch_unwind(|| {
            if let Ok(mut vm) = Vm::new(&corrupted, Limits::default()) {
                if let Ok(main) = vm.resolve_export("main", &[], Some(Type::I32)) {
                    let _ = vm.call(main, &[], 100);
                }
            }
        });
        assert!(result.is_ok(), "offset {offset}");
    }
}
