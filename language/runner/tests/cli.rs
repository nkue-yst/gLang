use std::{fs, path::PathBuf, process::Command};

#[test]
fn separate_runner_reports_all_exit_categories_from_another_directory() {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../out/tests/runner-cli");
    fs::create_dir_all(&folder).unwrap();
    let path = folder.join("module.glbc");
    let binary = env!("CARGO_BIN_EXE_gvm");

    // ソースのある場所と異なる作業ディレクトリから、独立したrunnerを起動する。
    for (source, code, text) in [
        (
            "export fn main() -> i32 { return 0; }",
            0,
            "main returned 0",
        ),
        (
            "export fn main() -> i32 { return -42; }",
            1,
            "main returned -42",
        ),
        ("export fn main() -> i32 { trap(12); }", 4, "Trap"),
        (
            "export fn main() -> i32 { while true {} }",
            4,
            "FuelExhausted",
        ),
        ("fn main() -> i32 { return 0; }", 3, "ExportNotFound"),
    ] {
        fs::write(
            &path,
            glang_compiler::compile(source, "入力.glang").unwrap(),
        )
        .unwrap();
        let result = Command::new(binary)
            .current_dir(&folder)
            .arg(&path)
            .args(["--fuel", "100"])
            .output()
            .unwrap();
        assert_eq!(
            result.status.code(),
            Some(code),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let message = if code < 2 {
            &result.stdout
        } else {
            &result.stderr
        };
        assert!(String::from_utf8_lossy(message).contains(text));
    }

    // モジュールの検証失敗、読込み失敗、引数不正は別の終了コードで返す。
    fs::write(&path, b"invalid module").unwrap();
    assert_eq!(
        Command::new(binary)
            .arg(&path)
            .output()
            .unwrap()
            .status
            .code(),
        Some(3)
    );
    assert_eq!(
        Command::new(binary)
            .arg(folder.join("missing.glbc"))
            .output()
            .unwrap()
            .status
            .code(),
        Some(5)
    );

    for args in [
        vec![],
        vec!["--fuel", "0"],
        vec!["--fuel", "-1"],
        vec!["--unknown", "1"],
    ] {
        assert_eq!(
            Command::new(binary)
                .args(args)
                .output()
                .unwrap()
                .status
                .code(),
            Some(2)
        );
    }
}
