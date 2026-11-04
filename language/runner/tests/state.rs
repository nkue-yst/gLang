use gvm_bytecode::{Limits, Type, Value};
use gvm_runtime::{State, Vm};

#[test]
fn states_persist_reset_and_remain_instance_local() {
    let bytes = glang_compiler::compile(
        "const INITIAL: i32 = 7;
         state count: i32 = INITIAL;
         state enabled: bool = true;
         state ticks: u32 = 0;
         state elapsed: f32 = 0.0;
         export fn step() -> i32 {
             count = count + 1;
             ticks = ticks + 1;
             elapsed = elapsed + 0.5;
             enabled = false;
             return count;
         }
         export fn check() -> bool {
             return enabled && ticks == 0 && elapsed == 0.0 && count == 7;
         }
         export fn fail() { count = 99; trap(5); }",
        "state.glang",
    )
    .unwrap();
    let mut first = Vm::new(&bytes, Limits::default()).unwrap();
    let mut second = Vm::new(&bytes, Limits::default()).unwrap();
    let step = first.resolve_export("step", &[], Some(Type::I32)).unwrap();
    let check = first
        .resolve_export("check", &[], Some(Type::Bool))
        .unwrap();
    let other = second
        .resolve_export("check", &[], Some(Type::Bool))
        .unwrap();
    assert_eq!(first.call(step, &[], 100).unwrap(), Some(Value::i32(8)));
    assert_eq!(first.call(step, &[], 100).unwrap(), Some(Value::i32(9)));
    assert_eq!(
        first.call(check, &[], 100).unwrap(),
        Some(Value::bool(false))
    );
    assert_eq!(
        second.call(other, &[], 100).unwrap(),
        Some(Value::bool(true))
    );

    // Faultedでも保持領域を再利用し、全型の宣言時の値へ戻せる。
    let fail = first.resolve_export("fail", &[], None).unwrap();
    assert_eq!(first.call(fail, &[], 100).unwrap_err().code, "Trap");
    assert_eq!(first.state(), State::Faulted);
    assert!(first.call(check, &[], 100).is_err());
    first.reset().unwrap();
    assert_eq!(
        first.call(check, &[], 100).unwrap(),
        Some(Value::bool(true))
    );
}

#[test]
fn state_initializers_and_assignment_follow_scalar_rules() {
    for source in [
        "state a: i32 = b; state b: i32 = 1; export fn main() {}",
        "state a: i32 = f(); fn f() -> i32 { return 1; }",
        "state a: i32 = 1.0; export fn main() {}",
        "state a: i32 = 1; const a: i32 = 2; export fn main() {}",
        "state a: i32 = 1; export fn main() { a = true; }",
    ] {
        assert!(
            glang_compiler::compile(source, "bad.glang").is_err(),
            "{source}"
        );
    }

    // 引数の最初のstate読取りを、後続の関数呼出しで上書きしない。
    let bytes = glang_compiler::compile(
        "state n: i32 = 4;
         fn change() -> i32 { n = 9; return n; }
         fn pair(a: i32, b: i32) -> i32 { return a * 10 + b; }
         export fn main() -> i32 { return pair(n, change()); }",
        "order.glang",
    )
    .unwrap();
    let mut vm = Vm::new(&bytes, Limits::default()).unwrap();
    let main = vm.resolve_export("main", &[], Some(Type::I32)).unwrap();
    assert_eq!(vm.call(main, &[], 100).unwrap(), Some(Value::i32(49)));
}
