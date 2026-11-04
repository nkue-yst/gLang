use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::PathBuf,
};

fn run() -> Result<i32, (i32, String)> {
    // パスはOsStringで受け取り、引数が揃うまでファイルを開かない。
    let mut args = std::env::args_os().skip(1);
    let first = args
        .next()
        .ok_or((2, "usage: glangc INPUT -o OUTPUT".into()))?;

    if first == "--version" {
        println!("glangc {}", env!("CARGO_PKG_VERSION"));
        return Ok(0);
    }

    if first == "--help" {
        println!("glangc INPUT -o OUTPUT [--report]");
        return Ok(0);
    }

    if args.next().is_none_or(|a| a != "-o") {
        return Err((2, "usage: glangc INPUT -o OUTPUT".into()));
    }
    let input = PathBuf::from(first);
    let output = PathBuf::from(args.next().ok_or((2, "missing output path".into()))?);
    let report = match args.next() {
        None => false,
        Some(arg) if arg == "--report" => true,
        _ => return Err((2, "unexpected argument".into())),
    };
    if args.next().is_some() {
        return Err((2, "unexpected argument".into()));
    }

    // 別表記のパスでも、入力ファイル自身への出力は拒否する。
    let io = |e: std::io::Error| (5, e.to_string());
    let input_path = fs::canonicalize(&input).map_err(io)?;
    if fs::canonicalize(&output).is_ok_and(|p| p == input_path) {
        return Err((2, "output must not overwrite input".into()));
    }

    // 上限超過が分かる1 byteまで読み、ソース全体の無制限な読込みを避ける。
    let mut source = String::new();
    fs::File::open(&input)
        .and_then(|f| f.take(1024 * 1024 + 1).read_to_string(&mut source))
        .map_err(io)?;
    let bytes = glang_compiler::compile(&source, &input.to_string_lossy())
        .map_err(|e| (3, format!("{}:{e}", input.display())))?;

    if report {
        let module = gvm_bytecode::load(&bytes, gvm_bytecode::Limits::default())
            .map_err(|e| (3, e.to_string()))?;
        let r = module.requirements();
        eprintln!(
            "estimated pool_data={} pool_removal={} state={} stack_values={} kernel_width1={} kernel_width64={} (bytes; metadata and allocator overhead excluded)",
            r.pool_data_bytes,
            r.pool_removal_bytes,
            r.state_words * 4,
            r.stack_words * 4,
            r.kernel_words * 4 + r.kernel_instructions * 8,
            r.kernel_words * 256 + r.kernel_instructions * 8
        );
    }

    // 同じディレクトリで確定する。失敗時に既存の成果物を削除しない。
    let mut temporary = output.as_os_str().to_os_string();
    temporary.push(format!(".{}.tmp", std::process::id()));
    let temporary = PathBuf::from(temporary);
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temporary)
        .map_err(io)?;

    // 書込みと同期を終え、ハンドルを閉じてから出力先へ置き換える。
    let written = file.write_all(&bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| fs::rename(&temporary, &output));
    if let Err(error) = result {
        // この呼出しでcreate_newした未確定ファイルだけを片付ける。
        if let Err(cleanup) = fs::remove_file(&temporary) {
            return Err((
                5,
                format!(
                    "{error}; temporary file remains at {}: {cleanup}",
                    temporary.display()
                ),
            ));
        }
        return Err(io(error));
    }

    println!("compiled {} bytes", bytes.len());
    Ok(0)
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
