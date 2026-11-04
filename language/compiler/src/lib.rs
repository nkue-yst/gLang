//! gLangの単一ソースの解析・型検査と、共通verifierで検証したバイトコードの生成。

mod constant;
mod lower;
mod syntax;

use gvm_bytecode::*;

/// ソースの行・列とともに返すコンパイル診断。
#[derive(Debug)]
pub struct CompileError {
    pub code: &'static str,
    pub message: String,
    pub position: Position,
}

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}:{}: [{}] {}",
            self.position.line, self.position.column, self.code, self.message
        )
    }
}

impl std::error::Error for CompileError {}

fn error(code: &'static str, position: Position, message: impl Into<String>) -> CompileError {
    CompileError {
        code,
        position,
        message: message.into(),
    }
}

/// 単一ソースを検証済みバイトコードへ変換する。nameは実行時診断のソース名に使う。
pub fn compile(source: &str, name: &str) -> Result<Vec<u8>, CompileError> {
    let program = syntax::parse(source)?;
    let module = lower::lower(&program, name)?;

    // バイトコード層の診断を、コンパイラーのソース位置付き診断へそろえる。
    let convert = |e: Error| {
        error(
            e.code,
            e.position.unwrap_or(Position { line: 1, column: 1 }),
            e.message,
        )
    };
    let bytes = encode(&module).map_err(convert)?;

    // compilerの出力も外部入力と同じ検証を通す。
    load(&bytes, Limits::default()).map_err(convert)?;
    Ok(bytes)
}
