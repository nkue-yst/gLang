use gvm_bytecode::{Import, Limits, Type, Value};
use gvm_runtime::{Host, State, Vm};

struct TestHost {
    imports: Vec<Import>,
    calls: Vec<i32>,
    result: Result<Option<Value>, u32>,
}

impl Host for TestHost {
    fn imports(&self) -> &[Import] {
        &self.imports
    }
    fn call(&mut self, _: u16, arguments: &[Value]) -> Result<Option<Value>, u32> {
        self.calls.push(arguments[0].bits as i32);
        self.result
    }
}

fn host() -> TestHost {
    TestHost {
        imports: vec![Import {
            name: "record".into(),
            version: 1,
            parameters: vec![Type::I32],
            result: Some(Type::I32),
        }],
        calls: Vec::new(),
        result: Ok(Some(Value::i32(6))),
    }
}

fn module() -> Vec<u8> {
    glang_compiler::compile(
        "state count: i32 = 0;
         import fn record(value: i32) -> i32;
         export fn main() -> i32 { count = count + 1; return record(count); }",
        "import.glang",
    )
    .unwrap()
}

#[test]
fn binding_validates_every_declared_import_before_execution() {
    let bytes = module();
    assert_eq!(
        Vm::new(&bytes, Limits::default()).err().unwrap().code,
        "ImportNotFound"
    );
    for variant in 0..4 {
        let mut host = host();
        match variant {
            0 => host.imports[0].parameters[0] = Type::F32,
            1 => host.imports[0].result = None,
            2 => host.imports[0].version = 2,
            _ => host.imports.push(host.imports[0].clone()),
        }
        let error = Vm::new_with_imports(&bytes, Limits::default(), &mut host)
            .err()
            .unwrap();
        assert_eq!(
            error.code,
            if variant == 3 {
                "DuplicateImport"
            } else {
                "ImportSignatureMismatch"
            }
        );
        assert!(host.calls.is_empty());
    }
}

#[test]
fn calls_faults_and_reset_preserve_host_owned_effects() {
    let bytes = module();
    for result in [
        Ok(Some(Value::i32(6))),
        Err(42),
        Ok(None),
        Ok(Some(Value::f32(f32::NAN))),
    ] {
        let mut host = host();
        host.result = result;
        {
            let mut vm = Vm::new_with_imports(&bytes, Limits::default(), &mut host).unwrap();
            let main = vm.resolve_export("main", &[], Some(Type::I32)).unwrap();
            let first = vm.call(main, &[], 100);
            if result == Ok(Some(Value::i32(6))) {
                assert_eq!(first.unwrap(), Some(Value::i32(6)));
            } else {
                let error = first.unwrap_err();
                assert_eq!(
                    error.code,
                    if result.is_err() {
                        "HostFailure"
                    } else {
                        "InvalidHostResult"
                    }
                );
                assert_eq!(error.position.unwrap().line, 3);
                assert_eq!(vm.state(), State::Faulted);
                if result.is_err() {
                    assert_eq!(error.detail, 42);
                }
            }
            vm.reset().unwrap();
            let _ = vm.call(main, &[], 100);
        }
        assert_eq!(host.calls, vec![1, 1]);
    }
}

#[test]
fn void_import_and_argument_order_are_observable() {
    struct Sink {
        signatures: Vec<Import>,
        seen: Vec<u32>,
    }
    impl Host for Sink {
        fn imports(&self) -> &[Import] {
            &self.signatures
        }
        fn call(&mut self, _: u16, args: &[Value]) -> Result<Option<Value>, u32> {
            self.seen.extend(args.iter().map(|v| v.bits));
            Ok(None)
        }
    }
    let bytes = glang_compiler::compile(
        "state n: u32 = 0;
         fn next() -> u32 { n = n + 1; return n; }
         import fn sink(a: u32, b: u32);
         export fn run() { sink(next(), next()); }",
        "order.glang",
    )
    .unwrap();
    let mut host = Sink {
        signatures: vec![Import {
            name: "sink".into(),
            version: 1,
            parameters: vec![Type::U32, Type::U32],
            result: None,
        }],
        seen: vec![],
    };
    {
        let mut vm = Vm::new_with_imports(&bytes, Limits::default(), &mut host).unwrap();
        let run = vm.resolve_export("run", &[], None).unwrap();
        assert_eq!(vm.call(run, &[], 100).unwrap(), None);
        vm.reset().unwrap();
        assert_eq!(vm.call(run, &[], 1).unwrap_err().code, "FuelExhausted");
    }
    assert_eq!(host.seen, vec![1, 2]);
}
