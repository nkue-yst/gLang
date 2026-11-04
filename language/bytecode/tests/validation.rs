use gvm_bytecode::*;

fn function(
    name: &str,
    registers: Vec<Type>,
    code: Vec<Instruction>,
    result: Option<Type>,
) -> Function {
    let positions = vec![Position { line: 1, column: 1 }; code.len()];
    Function {
        name: name.into(),
        exported: true,
        kernel: None,
        parameters: 0,
        result,
        registers,
        code,
        positions,
    }
}

fn module() -> Module {
    Module {
        structures: vec![],
        pools: vec![],
        source: "test.glang".into(),
        states: vec![],
        imports: vec![],
        constants: vec![Value::i32(0)],
        functions: vec![function(
            "main",
            vec![Type::I32],
            vec![
                Instruction::new(Op::Const, 0, 0, 0),
                Instruction::new(Op::Return, 0, 0, 0),
            ],
            Some(Type::I32),
        )],
    }
}

fn rejected(module: &Module, expected: &str) {
    let bytes = encode(module).unwrap();
    let error = load(&bytes, Limits::default()).err().unwrap();
    assert_eq!(error.code, expected, "{error}");
}

#[test]
fn header_sections_padding_and_opcodes_are_checked() {
    let bytes = encode(&module()).unwrap();
    let code_offset = u32::from_le_bytes(bytes[76..80].try_into().unwrap()) as usize;

    // magic・版・長さ・予約値・節種別・範囲・命令を個別に壊す。
    for (offset, data) in [
        (0, vec![b'X']),
        (6, vec![1, 0]),
        (8, vec![0, 0, 0, 0]),
        (20, vec![1, 0, 0, 0]),
        (24, vec![99, 0, 0, 0]),
        (28, vec![0, 0, 0, 0]),
        (44, vec![u8::MAX; 4]),
        (code_offset, vec![255, 255]),
    ] {
        let mut altered = bytes.clone();
        altered[offset..offset + data.len()].copy_from_slice(&data);
        assert!(
            load(&altered, Limits::default()).is_err(),
            "offset {offset}"
        );
    }

    // 全ての切詰め位置を拒否する。デコード中の境界外参照がないことも確認する。
    for length in 0..bytes.len() {
        assert!(load(&bytes[..length], Limits::default()).is_err());
    }
}

#[test]
fn invalid_types_operands_exports_and_control_flow_are_rejected() {
    let mut m = module();
    m.constants[0] = Value {
        ty: Type::Bool,
        bits: 2,
        extra: [0; 2],
    };
    rejected(&m, "InvalidModule");

    let mut m = module();
    m.constants[0] = Value::f32(f32::INFINITY);
    rejected(&m, "InvalidModule");

    let mut m = module();
    m.functions[0].code[0].a = 5;
    rejected(&m, "InvalidRegister");

    let mut m = module();
    m.functions[0].code[0].c = 1;
    rejected(&m, "InvalidOperand");

    let mut m = module();
    m.functions[0].registers[0] = Type::U32;
    rejected(&m, "InvalidOperand");

    let mut m = module();
    m.functions[0].code[0] = Instruction::new(Op::Jump, 0, 65535, 65535);
    rejected(&m, "InvalidOperand");

    let mut m = module();
    m.functions[0].code[1] = Instruction::new(Op::Copy, 0, 0, 0);
    rejected(&m, "MissingReturn");

    let mut m = module();
    m.functions.push(function(
        "main",
        vec![],
        vec![Instruction::new(Op::Return, NONE, 0, 0)],
        None,
    ));
    rejected(&m, "DuplicateFunction");
}

#[test]
fn definite_assignment_intersects_all_predecessors() {
    // 片側の枝だけでレジスター1を書き込んでも、合流後の読取りは許可しない。
    let m = Module {
        structures: vec![],
        pools: vec![],
        source: "branch.glang".into(),
        states: vec![],
        imports: vec![],
        constants: vec![Value::bool(false), Value::i32(1)],
        functions: vec![function(
            "main",
            vec![Type::Bool, Type::I32],
            vec![
                Instruction::new(Op::Const, 0, 0, 0),
                Instruction::new(Op::Branch, 0, 4, 0),
                Instruction::new(Op::Const, 1, 1, 0),
                Instruction::new(Op::Jump, 0, 5, 0),
                Instruction::new(Op::Jump, 0, 5, 0),
                Instruction::new(Op::Return, 1, 0, 0),
            ],
            Some(Type::I32),
        )],
    };
    rejected(&m, "UninitializedRegister");

    let mut m = module();
    m.functions[0].code[0] = Instruction::new(Op::Copy, 0, 0, 0);
    rejected(&m, "UninitializedRegister");
}

#[test]
fn call_cycles_depth_and_malformed_forward_metadata() {
    let mut m = Module {
        structures: vec![],
        pools: vec![],
        source: "calls.glang".into(),
        states: vec![],
        imports: vec![],
        constants: vec![],
        functions: vec![function(
            "main",
            vec![],
            vec![
                Instruction::new(Op::Call, NONE, 0, 0),
                Instruction::new(Op::Return, NONE, 0, 0),
            ],
            None,
        )],
    };
    rejected(&m, "Recursion");

    // 前方の呼出し先に壊れた署名があっても、範囲外参照より先に拒否する。
    m.functions[0].code[0].b = 1;
    let mut bad = function(
        "bad",
        vec![],
        vec![Instruction::new(Op::Return, NONE, 0, 0)],
        None,
    );
    bad.parameters = 1;
    m.functions.push(bad);
    assert!(verify(&m, &mut Budget::new(1_000_000), 64).is_err());

    // 検証器自身が再帰せず、深い鎖を深さ制限のエラーとして扱えることを確認する。
    let count = 2000;
    let functions = (0..count)
        .map(|i| {
            let code = if i + 1 == count {
                vec![Instruction::new(Op::Return, NONE, 0, 0)]
            } else {
                vec![
                    Instruction::new(Op::Call, NONE, (i + 1) as u16, 0),
                    Instruction::new(Op::Return, NONE, 0, 0),
                ]
            };
            function(&format!("f{i}"), vec![], code, None)
        })
        .collect();
    let m = Module {
        structures: vec![],
        pools: vec![],
        source: "deep.glang".into(),
        states: vec![],
        imports: vec![],
        constants: vec![],
        functions,
    };
    rejected(&m, "DepthLimit");
}

#[test]
fn accounting_rejects_small_budgets_before_execution() {
    let bytes = encode(&module()).unwrap();
    for limits in [
        Limits {
            max_module_bytes: bytes.len() - 1,
            ..Limits::default()
        },
        Limits {
            max_owned_bytes: 1,
            ..Limits::default()
        },
        Limits {
            max_call_depth: 0,
            ..Limits::default()
        },
    ] {
        assert!(load(&bytes, limits).is_err());
    }

    // 予算が最大値でも、要素数からbyte数への乗算があふれる要求は拒否する。
    let mut budget = Budget::new(usize::MAX);
    assert!(budget.vector::<u64>(usize::MAX).is_err());
}

#[test]
fn bounded_mutations_never_panic() {
    let bytes = encode(&module()).unwrap();
    for index in 0..bytes.len() {
        for byte in [0, 1, 127, 255] {
            let mut mutated = bytes.clone();
            mutated[index] = byte;
            let result = std::panic::catch_unwind(|| {
                let _ = load(
                    &mutated,
                    Limits {
                        max_owned_bytes: 1024 * 1024,
                        ..Limits::default()
                    },
                );
            });
            assert!(result.is_ok(), "offset {index}, byte {byte}");
        }
    }
}

#[test]
fn state_operands_initial_values_and_definite_assignment_are_checked() {
    let mut m = module();
    m.states.push(Value::i32(7));
    m.functions[0].code[0] = Instruction::new(Op::StateLoad, 0, 0, 0);
    assert!(load(&encode(&m).unwrap(), Limits::default()).is_ok());
    m.functions[0].code[0].b = 1;
    rejected(&m, "InvalidOperand");
    m.functions[0].code[0] = Instruction::new(Op::StateStore, 0, 0, 0);
    rejected(&m, "UninitializedRegister");
    m.states[0] = Value {
        ty: Type::Bool,
        bits: 2,
        extra: [0; 2],
    };
    rejected(&m, "InvalidModule");
}

#[test]
fn import_signatures_and_operands_cannot_bypass_validation() {
    let mut m = module();
    m.imports.push(Import {
        name: "host".into(),
        version: 1,
        parameters: vec![],
        result: Some(Type::I32),
    });
    m.functions[0].code[0] = Instruction::new(Op::CallImport, 0, 0, 0);
    assert!(load(&encode(&m).unwrap(), Limits::default()).is_ok());
    m.imports[0].version = 2;
    rejected(&m, "InvalidImport");
    m.imports[0].version = 1;
    m.imports[0].parameters.push(Type::I32);
    rejected(&m, "UninitializedRegister");
    m.imports[0].parameters.clear();
    m.imports[0].name = "main".into();
    rejected(&m, "DuplicateImport");
    m.imports[0].name = "host".into();
    m.functions[0].code[0].b = 1;
    rejected(&m, "InvalidOperand");
}
