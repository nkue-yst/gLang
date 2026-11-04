use gvm_bytecode::{Limits, Type};
use gvm_runtime::{DEFAULT_FUEL, Vm};
use std::{fs::File, io::Read, path::PathBuf};

fn run() -> Result<i32, (i32, String)> {
    // 読込みを始める前に、入力パスと各実行制限を確定する。
    let mut args = std::env::args_os().skip(1);
    let mut path = None;
    let mut limits = Limits::default();
    let mut fuel = DEFAULT_FUEL;
    let mut reference = false;
    let mut report = false;

    while let Some(arg) = args.next() {
        if arg == "--help" {
            println!(
                "gvm MODULE [--fuel N] [--max-module-bytes N] [--max-owned-bytes N] [--max-call-depth N] [--reference] [--report]"
            );
            return Ok(0);
        }

        if arg == "--version" {
            println!("gvm {}", env!("CARGO_PKG_VERSION"));
            return Ok(0);
        }

        if arg == "--reference" {
            reference = true;
            continue;
        }
        if arg == "--report" {
            report = true;
            continue;
        }

        if arg.to_string_lossy().starts_with('-') {
            let value = args
                .next()
                .and_then(|v| v.to_str().and_then(|s| s.parse::<u64>().ok()))
                .filter(|n| *n != 0)
                .ok_or((2, "option requires a positive integer".into()))?;
            match arg.to_str() {
                Some("--fuel") => fuel = value,
                Some("--max-module-bytes") => {
                    limits.max_module_bytes =
                        usize::try_from(value).map_err(|_| (2, "limit is too large".into()))?
                }
                Some("--max-owned-bytes") => {
                    limits.max_owned_bytes =
                        usize::try_from(value).map_err(|_| (2, "limit is too large".into()))?
                }
                Some("--max-call-depth") => {
                    limits.max_call_depth =
                        usize::try_from(value).map_err(|_| (2, "limit is too large".into()))?
                }
                _ => return Err((2, "unknown option".into())),
            }
        } else if path.replace(PathBuf::from(arg)).is_some() {
            return Err((2, "expected one module path".into()));
        }
    }

    // 上限超過を検出するための1 byteだけを余分に読み、検証はVM側へ任せる。
    let path = path.ok_or((2, "usage: gvm MODULE [limits]".into()))?;
    let maximum = limits
        .max_module_bytes
        .checked_add(1)
        .ok_or((2, "module limit is too large".into()))?;
    let mut bytes = Vec::new();
    File::open(&path)
        .and_then(|f| f.take(maximum as u64).read_to_end(&mut bytes))
        .map_err(|e| (5, format!("{}: {e}", path.display())))?;

    // 単独実行の入口は、引数なしでi32を返す公開関数mainに限定する。
    let create = if reference {
        Vm::new_reference
    } else {
        Vm::new
    };
    let mut vm = create(&bytes, limits).map_err(|e| (3, format!("{}: {e}", path.display())))?;
    let main = vm
        .resolve_export("main", &[], Some(Type::I32))
        .map_err(|e| (3, e.to_string()))?;

    // VMの固定サイズ診断にソース名と関数名を付け、表示用の文字列へ変換する。
    let execution = vm.call(main, &[], fuel);
    if report {
        let stats = vm.stats();
        eprintln!(
            "owned={} peak={} fuel_remaining={} memory={:?}",
            stats.owned_bytes, stats.peak_owned_bytes, stats.fuel_remaining, stats.memory
        );
    }
    let result = execution
        .map_err(|e| {
            let position = e.position.unwrap_or_default();
            (
                4,
                format!(
                    "{}:{}:{}: {} (function={}, instruction={}, detail={})",
                    vm.source(),
                    position.line,
                    position.column,
                    e,
                    e.function.and_then(|f| vm.function_name(f)).unwrap_or("?"),
                    e.instruction.unwrap_or(0),
                    e.detail
                ),
            )
        })?
        .expect("main signature verified");

    // mainの返り値は標準出力へ、成功・失敗の区分だけをOSへ返す。
    let result = result.bits as i32;
    println!("main returned {result}");
    Ok(if result == 0 { 0 } else { 1 })
}

fn main() {
    std::process::exit(match run() {
        Ok(code) => code,
        Err((code, message)) => {
            eprintln!("{message}");
            code
        }
    });
}
