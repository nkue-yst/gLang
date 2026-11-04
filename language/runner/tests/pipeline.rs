use gvm_bytecode::{Limits, Type, Value};
use gvm_runtime::Vm;

#[test]
fn minimal_main_uses_encoded_module() {
    let bytes = glang_compiler::compile(
        include_str!("../../../samples/language/minimal.glang"),
        "minimal.glang",
    );
    assert!(bytes.is_ok());
    let mut vm = Vm::new(&bytes.unwrap(), Limits::default()).unwrap();
    let main = vm.resolve_export("main", &[], Some(Type::I32)).unwrap();
    assert_eq!(vm.call(main, &[], 100).unwrap(), Some(Value::i32(0)));
}

fn run(source: &str) -> Value {
    let bytes = glang_compiler::compile(source, "test.glang").unwrap();
    let mut vm = Vm::new(&bytes, Limits::default()).unwrap();
    let main = vm.resolve_export("main", &[], Some(Type::I32)).unwrap();
    vm.call(main, &[], 100_000).unwrap().unwrap()
}

#[test]
fn scalar_control_sample() {
    assert_eq!(
        run(include_str!("../../../samples/language/control.glang")),
        Value::i32(0)
    );
}

#[test]
fn constant_and_dynamic_short_circuit() {
    // 定数で決まる短絡では、ゼロ除算もtrapも評価されない。
    assert_eq!(
        run("fn fail() -> bool { \
                 trap(7); \
             } \
             export fn main() -> i32 { \
                 let a = false && (1 / 0 == 0); \
                 let b = true || fail(); \
                 if a == false && b { \
                     return 0; \
                 } \
                 return 1; \
             }"),
        Value::i32(0)
    );

    // 実行時の引数で決まる短絡も、右辺の命令を実行しない。
    assert_eq!(
        run("fn test(a: bool, zero: i32) -> bool { \
                 return a || (10 / zero == 1); \
             } \
             export fn main() -> i32 { \
                 if test(true, 0) { \
                     return 0; \
                 } \
                 return 1; \
             }"),
        Value::i32(0)
    );
}

#[test]
fn immutable_parameters_scopes_and_forward_constants() {
    assert_eq!(
        run("const A: i32 = B + 1; \
             const B: i32 = 40; \
             fn add(a: i32, b: i32) -> i32 { \
                 { \
                     let a = 99; \
                 } \
                 return a + b; \
             } \
             export fn main() -> i32 { \
                 let x = add(A, 1); \
                 return x; \
             }"),
        Value::i32(42)
    );
}

#[test]
fn literals_conversions_and_precedence() {
    assert_eq!(
        run("export fn main() -> i32 { \
                 let minimum = -2147483648; \
                 let maximum: u32 = 4294967295; \
                 if minimum < 0 && maximum > 1 && i32(-2.75) == -2 && u32(3.99) == 3 && 2 + 3 * 4 == 14 { \
                     return 0; \
                 } \
                 return 1; \
             }"),
        Value::i32(0)
    );
}

#[test]
fn nested_loops_and_void_functions() {
    assert_eq!(
        run("fn empty() { \
                 return; \
             } \
             export fn main() -> i32 { \
                 empty(); \
                 let mut n = 0; \
                 let mut i = 0; \
                 while i < 3 { \
                     i = i + 1; \
                     let mut j = 0; \
                     while true { \
                         j = j + 1; \
                         if j == 2 { \
                             break; \
                         } \
                         n = n + 1; \
                     } \
                 } \
                 return n; \
             }"),
        Value::i32(3)
    );
}

#[test]
fn unreachable_tail_is_checked_without_invalid_jump_targets() {
    assert_eq!(
        run("export fn main() -> i32 { return 0; if true {} }"),
        Value::i32(0)
    );

    // 到達不能でも、未定義の関数呼出しはコンパイル時に拒否する。
    assert_eq!(
        glang_compiler::compile(
            "export fn main() -> i32 { return 0; missing(); }",
            "unreachable.glang"
        )
        .unwrap_err()
        .code,
        "UndefinedFunction"
    );
}

#[test]
fn nonconstant_operators_and_left_to_right_arguments() {
    assert_eq!(
        run("fn math(x: i32, y: i32) -> i32 { \
                 if x >= y || x == y { \
                     return 9; \
                 } \
                 if x <= y && x != y { \
                     return (x * y + y - x) / y + x % y; \
                 } \
                 return 8; \
             } \
             export fn main() -> i32 { \
                 return math(-5, 2); \
             }"),
        Value::i32(-2)
    );

    // 先に発生するtrapのコードで、引数式が左から評価されたことを確認する。
    let source = "fn first() -> i32 { \
         trap(1); \
     } \
     fn second() -> i32 { \
         trap(2); \
     } \
     fn pair(a: i32, b: i32) -> i32 { \
         return a + b; \
     } \
     export fn main() -> i32 { \
         return pair(first(), second()); \
     }";
    let bytes = glang_compiler::compile(source, "order.glang").unwrap();
    let mut vm = Vm::new(&bytes, Limits::default()).unwrap();
    let main = vm.resolve_export("main", &[], Some(Type::I32)).unwrap();
    assert_eq!(vm.call(main, &[], 100).unwrap_err().detail, 1);
}

#[test]
fn compiler_rejections_have_source_positions() {
    let cases = [
        ("export fn main() -> i32 { return ; }", "ReturnType"),
        (
            "export fn main() -> i32 { let x = 1; x = 2; return x; }",
            "ImmutableAssignment",
        ),
        (
            "export fn main() -> i32 { return unknown; }",
            "UndefinedName",
        ),
        (
            "export fn main() -> i32 { let x: f32 = 1; return 0; }",
            "TypeMismatch",
        ),
        (
            "export fn main() -> i32 { if true { return 1; } }",
            "MissingReturn",
        ),
        (
            "fn a() { b(); } fn b() { a(); } export fn main() -> i32 { return 0; }",
            "Recursion",
        ),
        (
            "export fn main() -> i32 { return 1 / 0; }",
            "DivisionByZero",
        ),
        (
            "export fn main() -> i32 { return 2147483647 + 1; }",
            "ArithmeticOverflow",
        ),
        (
            "export fn main() -> i32 { let x = sqrt(-1.0); return 0; }",
            "DomainError",
        ),
        (
            "struct X { x: X; } export fn main() -> i32 { return 0; }",
            "NestedStructure",
        ),
        (
            "export fn main() -> i32 { let x: vec2 = vec2(1.0, 2.0, 3.0); return 0; }",
            "ArgumentCount",
        ),
        (
            "export fn main() -> i32 { break; return 0; }",
            "InvalidBreak",
        ),
        (
            "const A: i32 = B; const B: i32 = A; export fn main() -> i32 { return 0; }",
            "ConstantCycle",
        ),
        (
            "export fn main() -> i32 { return 0; } fn main() {}",
            "DuplicateName",
        ),
    ];

    for (source, code) in cases {
        let error = glang_compiler::compile(source, "invalid.glang").unwrap_err();
        assert_eq!(error.code, code, "{source}: {error}");
        assert!(error.position.line > 0 && error.position.column > 0);
    }
}
