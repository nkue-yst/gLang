//! C++接続ホストと同じモジュールを同じ順序で実行する参照ホスト。
use gvm_bytecode::{Import, Limits, Type, Value};
use gvm_runtime::{Host, Vm};

struct ExampleHost {
    signatures: Vec<Import>,
    calls: u32,
}
impl Host for ExampleHost {
    fn imports(&self) -> &[Import] {
        &self.signatures
    }
    fn call(&mut self, index: u16, arguments: &[Value]) -> Result<Option<Value>, u32> {
        self.calls += 1;
        if index == 1 {
            return Err(arguments[0].bits);
        }
        let value = (arguments[0].bits as i32)
            .checked_add(arguments[1].bits as i32)
            .ok_or(1u32)?;
        Ok(Some(Value::i32(value)))
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let path = args.next().ok_or("expected module path")?;
    if path == "--collections" {
        let path = args.next().ok_or("expected collection module")?;
        let dimensions = args
            .next()
            .ok_or("expected dimensions")?
            .to_str()
            .ok_or("invalid dimensions")?
            .parse()?;
        return collections(&std::fs::read(path)?, dimensions);
    }
    let bytes = std::fs::read(path)?;
    let mut host = ExampleHost {
        signatures: vec![
            Import {
                name: "host_add".into(),
                version: 1,
                parameters: vec![Type::I32, Type::I32],
                result: Some(Type::I32),
            },
            Import {
                name: "host_fail".into(),
                version: 1,
                parameters: vec![Type::U32],
                result: None,
            },
        ],
        calls: 0,
    };
    {
        let mut vm = Vm::new_with_imports(&bytes, Limits::default(), &mut host)?;
        let step = vm.resolve_export("step", &[Type::I32], Some(Type::I32))?;
        let count = vm.resolve_export("count", &[], Some(Type::I32))?;
        let fail = vm.resolve_export("fail", &[], None)?;
        for amount in [5, 2] {
            println!(
                "step={}",
                vm.call(step, &[Value::i32(amount)], 100)?.unwrap().bits
            );
        }
        println!("count={}", vm.call(count, &[], 100)?.unwrap().bits);
        let error = vm.call(fail, &[], 100).unwrap_err();
        let position = error.position.unwrap();
        println!(
            "fault={},{},{},{}",
            error.code, error.detail, position.line, position.column
        );
        vm.reset()?;
        println!("reset={}", vm.call(count, &[], 100)?.unwrap().bits);
    }
    println!("host_calls={}", host.calls);
    Ok(())
}

// C++ホストと同じ順で列全体を照合し、失敗位置とresetの結果も出力する。
fn collections(bytes: &[u8], dimensions: u32) -> Result<(), Box<dyn std::error::Error>> {
    let mut vm = Vm::new(bytes, Limits::default())?;
    let fill = vm.resolve_export("fill", &[Type::U32], Some(Type::Bool))?;
    let step = vm.resolve_export("step", &[Type::F32], None)?;
    let fail = vm.resolve_export("fail", &[Type::F32], None)?;
    let count = vm.resolve_export("count", &[], Some(Type::U32))?;
    assert_eq!(
        vm.call(fill, &[Value::u32(65)], 1_000_000)?,
        Some(Value::bool(true))
    );
    for dt in [0.0, 0.5, 0.5] {
        vm.call(step, &[Value::f32(dt)], 1_000_000)?;
        let view = vm.inspect_pool("bullets")?;
        let mut checksum = 0xcbf29ce484222325u64;
        for field in ["position", "velocity", "radius", "life"] {
            let components = if field == "position" || field == "velocity" {
                dimensions
            } else {
                1
            };
            for component in 0..components {
                let gvm_runtime::Column::F32(values) = view.column(field, component)? else {
                    unreachable!()
                };
                for value in values {
                    checksum = (checksum ^ u64::from(value.to_bits())).wrapping_mul(0x100000001b3);
                }
            }
        }
        println!("pool={},{}", view.len(), checksum);
    }
    let error = vm.call(fail, &[Value::f32(0.0)], 1_000_000).unwrap_err();
    let position = error.position.unwrap();
    println!(
        "fault={},{},{},{},{},{}",
        error.code,
        error.detail,
        position.line,
        position.column,
        error.function.unwrap(),
        error.instruction.unwrap()
    );
    vm.reset()?;
    println!("reset={}", vm.call(count, &[], 100)?.unwrap().bits);
    Ok(())
}
