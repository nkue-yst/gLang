use std::{fs, path::PathBuf, process::Command};

#[test]
fn cli_preserves_sources_and_previous_output_on_failure() {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../out/tests/compiler-cli");
    fs::create_dir_all(&folder).unwrap();
    let source = folder.join("入力 sample.glang");
    let output = folder.join("sample.glbc");
    let binary = env!("CARGO_BIN_EXE_glangc");
    let good = "export fn main() -> i32 { return 0; }";
    fs::write(&source, good).unwrap();
    fs::write(&output, b"previous output").unwrap();
    let invoke = |output: &std::path::Path| {
        Command::new(binary)
            .current_dir(&folder)
            .arg(&source)
            .arg("-o")
            .arg(output)
            .output()
            .unwrap()
    };

    // 正常出力を作った後のコンパイル失敗でも、直前の成果物を保持する。
    let result = invoke(&output);
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let bytes = fs::read(&output).unwrap();
    gvm_bytecode::load(&bytes, gvm_bytecode::Limits::default()).unwrap();
    fs::write(&source, "export fn main() -> i32 { return missing; }").unwrap();
    assert_eq!(invoke(&output).status.code(), Some(3));
    assert_eq!(fs::read(&output).unwrap(), bytes);

    // ソース自身を出力先に指定しても、入力内容を変更しない。
    fs::write(&source, good).unwrap();
    assert_eq!(invoke(&source).status.code(), Some(2));
    assert_eq!(fs::read_to_string(&source).unwrap(), good);

    // 出力先がディレクトリでも、元の入力と出力先を保持し、未確定ファイルを残さない。
    let blocked = folder.join("directory.glbc");
    fs::create_dir_all(&blocked).unwrap();
    assert_eq!(invoke(&blocked).status.code(), Some(5));
    assert!(blocked.is_dir());
    assert_eq!(fs::read_to_string(&source).unwrap(), good);
    assert!(
        fs::read_dir(&folder).unwrap().all(|entry| entry
            .unwrap()
            .path()
            .extension()
            .is_none_or(|e| e != "tmp"))
    );

    assert_eq!(
        Command::new(binary).output().unwrap().status.code(),
        Some(2)
    );
    assert_eq!(
        Command::new(binary)
            .arg("--version")
            .output()
            .unwrap()
            .status
            .code(),
        Some(0)
    );
}

#[test]
fn compiler_depth_and_invalid_input_fail_without_host_stack_overflow() {
    // 構文の深さと式の長さをそれぞれ制限し、ホスト側のスタック枯渇を防ぐ。
    let nested = format!(
        "export fn main() -> i32 {{ return {}1{}; }}",
        "(".repeat(500),
        ")".repeat(500)
    );
    assert_eq!(
        glang_compiler::compile(&nested, "deep.glang")
            .unwrap_err()
            .code,
        "ComplexityLimit"
    );

    let long = format!(
        "export fn main() -> i32 {{ return 0{}; }}",
        " + 1".repeat(500)
    );
    assert_eq!(
        glang_compiler::compile(&long, "long.glang")
            .unwrap_err()
            .code,
        "ComplexityLimit"
    );

    let source = " ".repeat(1024 * 1024 + 1);
    assert_eq!(
        glang_compiler::compile(&source, "large.glang")
            .unwrap_err()
            .code,
        "SourceLimit"
    );

    for source in [
        "",
        "fn",
        "fn f(",
        "fn f() {",
        "// 日本語\nfn f() { @ }",
        "export fn main() -> i32 { return 1e+; }",
    ] {
        assert!(glang_compiler::compile(source, "invalid.glang").is_err());
    }
}
