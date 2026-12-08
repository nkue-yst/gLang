//! UTF-8ソースの字句・構文解析。未対応構文は区別して診断する。

use crate::{CompileError, error};
use gvm_bytecode::{Position, Type};
use std::collections::HashMap;

pub const MAX_NESTING: usize = 128;

// 式は平坦な配列に置き、子を番号で参照して、深い所有ツリーを作らない。
pub type ExprId = usize;

#[derive(Clone)]
pub enum ExprKind {
    Number(String),
    Bool(bool),
    Name(String),
    Field(ExprId, String),
    Record(String, Vec<(String, ExprId)>),
    Method(ExprId, String, Vec<ExprId>),
    Unary(String, ExprId),
    Binary(String, ExprId, ExprId),
    Call(String, Vec<ExprId>),
}

#[derive(Clone)]
pub struct Expr {
    pub kind: ExprKind,
    pub position: Position,
}

pub struct Constant {
    pub name: String,
    pub ty: Type,
    pub value: ExprId,
    pub position: Position,
}

pub struct FunctionDecl {
    pub name: String,
    pub exported: bool,
    pub imported: bool,
    pub parameters: Vec<(String, Type, Position)>,
    pub result: Option<Type>,
    pub body: Vec<Statement>,
    pub position: Position,
}

pub enum StatementKind {
    Let {
        name: String,
        mutable: bool,
        ty: Option<Type>,
        value: ExprId,
    },
    Assign(ExprId, ExprId),
    Return(Option<ExprId>),
    Expression(ExprId),
    If(ExprId, Vec<Statement>, Vec<Statement>),
    While(ExprId, Vec<Statement>),
    Break,
    Continue,
    ForEach {
        element: String,
        pool: String,
        body: Vec<Statement>,
        parallel: bool,
    },
    Remove(String),
    Block(Vec<Statement>),
}

pub struct Statement {
    pub kind: StatementKind,
    pub position: Position,
}

pub struct StructDecl {
    pub name: String,
    pub fields: Vec<(String, Type, Position)>,
    pub position: Position,
}

pub struct PoolDecl {
    pub name: String,
    pub ty: Type,
    pub capacity: ExprId,
    pub position: Position,
}

pub struct Program {
    pub pools: Vec<PoolDecl>,
    pub structures: Vec<StructDecl>,
    pub expressions: Vec<Expr>,
    pub constants: Vec<Constant>,
    pub states: Vec<Constant>,
    pub functions: Vec<FunctionDecl>,
}

#[derive(Clone, Copy)]
struct Token<'a> {
    text: &'a str,
    position: Position,
}

fn lex(source: &str) -> Result<Vec<Token<'_>>, CompileError> {
    let mut tokens = Vec::new();
    let mut offset = 0usize;
    let mut line = 1u32;
    let mut column = 1u32;

    // 入力の切出しはbyte位置、診断の列はUnicode文字数で管理する。
    while offset < source.len() {
        let rest = &source[offset..];
        let first = rest.chars().next().unwrap();
        if first.is_whitespace() {
            if first == '\n' {
                line += 1;
                column = 1;
            } else {
                column += 1;
            }
            offset += first.len_utf8();
            continue;
        }

        if rest.starts_with("//") {
            let length = rest.find('\n').unwrap_or(rest.len());
            column += rest[..length].chars().count() as u32;
            offset += length;
            continue;
        }

        // 空白・コメント以外はASCIIの字句として切り出す。
        let position = Position { line, column };
        let mut length = 1usize;
        if first.is_ascii_alphabetic() || first == '_' {
            length = rest
                .bytes()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_')
                .count();
        } else if first.is_ascii_digit() {
            let bytes = rest.as_bytes();
            length = bytes.iter().take_while(|c| c.is_ascii_digit()).count();
            if bytes.get(length) == Some(&b'.') {
                length += 1;
                while bytes.get(length).is_some_and(|c| c.is_ascii_digit()) {
                    length += 1;
                }
            }

            if bytes.get(length).is_some_and(|c| matches!(*c, b'e' | b'E')) {
                length += 1;
                if bytes.get(length).is_some_and(|c| matches!(*c, b'+' | b'-')) {
                    length += 1;
                }
                while bytes.get(length).is_some_and(|c| c.is_ascii_digit()) {
                    length += 1;
                }
            }
        } else if ["->", "==", "!=", "<=", ">=", "&&", "||"]
            .iter()
            .any(|s| rest.starts_with(s))
        {
            length = 2;
        } else if "{}();,:=+-*/%!<>.".contains(first) == false {
            return Err(error("InvalidToken", position, "unsupported character"));
        }

        tokens.push(Token {
            text: &rest[..length],
            position,
        });
        offset += length;
        column += length as u32;
    }

    // 終端にも位置付きの字句を置き、入力末尾の構文エラーを同じ経路で扱う。
    tokens.push(Token {
        text: "",
        position: Position { line, column },
    });
    Ok(tokens)
}

struct Parser<'a> {
    tokens: Vec<Token<'a>>,
    at: usize,
    expressions: Vec<Expr>,
    structures: HashMap<String, u16>,
}

impl<'a> Parser<'a> {
    fn token(&self) -> Token<'a> {
        self.tokens[self.at]
    }

    fn is(&self, text: &str) -> bool {
        self.token().text == text
    }

    fn eat(&mut self, text: &str) -> bool {
        if self.is(text) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, text: &str) -> Result<(), CompileError> {
        if self.eat(text) {
            Ok(())
        } else {
            Err(error(
                "SyntaxError",
                self.token().position,
                format!("expected '{text}'"),
            ))
        }
    }

    fn ident(&mut self) -> Result<String, CompileError> {
        let token = self.token();
        let text = token.text;
        let reserved = [
            "fn", "export", "const", "state", "import", "struct", "pool", "foreach", "remove",
            "in", "let", "mut", "if", "else", "while", "break", "continue", "return", "true",
            "false", "bool", "i32", "u32", "f32", "vec2", "vec3",
        ];
        if text
            .bytes()
            .next()
            .is_none_or(|c| c.is_ascii_alphabetic() == false && c != b'_')
            || reserved.contains(&text)
        {
            return Err(error("SyntaxError", token.position, "expected identifier"));
        }

        let name = text.to_owned();
        self.at += 1;
        Ok(name)
    }

    fn ty(&mut self) -> Result<Type, CompileError> {
        let token = self.token();
        let ty = match token.text {
            "bool" => Type::Bool,
            "i32" => Type::I32,
            "u32" => Type::U32,
            "f32" => Type::F32,
            "vec2" => Type::Vec2,
            "vec3" => Type::Vec3,
            "pool" => {
                return Err(error(
                    "UnsupportedFeature",
                    token.position,
                    "this type is not supported in 0.0.2",
                ));
            }
            name if self.structures.contains_key(name) => Type::Record(self.structures[name]),
            _ => {
                return Err(error(
                    "UnknownType",
                    token.position,
                    "expected bool, i32, u32 or f32",
                ));
            }
        };
        self.at += 1;
        Ok(ty)
    }

    fn nesting(&self, depth: usize) -> Result<(), CompileError> {
        if depth > MAX_NESTING {
            Err(error(
                "ComplexityLimit",
                self.token().position,
                "syntax nesting exceeds 128",
            ))
        } else {
            Ok(())
        }
    }

    fn node(&mut self, kind: ExprKind, position: Position) -> ExprId {
        let id = self.expressions.len();
        self.expressions.push(Expr { kind, position });
        id
    }

    fn expression(&mut self, minimum: u8, depth: usize) -> Result<ExprId, CompileError> {
        self.nesting(depth)?;

        // 単項演算・括弧・リテラル・呼出しから左辺を作る。
        let token = self.token();
        let position = token.position;
        let mut left = if ["-", "!", "+"].contains(&token.text) {
            if token.text == "+" {
                return Err(error(
                    "UnsupportedFeature",
                    position,
                    "unary plus is not supported",
                ));
            }
            let op = token.text.to_owned();
            self.at += 1;
            let value = self.expression(7, depth + 1)?;
            self.node(ExprKind::Unary(op, value), position)
        } else if self.eat("(") {
            let value = self.expression(0, depth + 1)?;
            self.expect(")")?;
            value
        } else if token.text == "true" || token.text == "false" {
            let value = token.text == "true";
            self.at += 1;
            self.node(ExprKind::Bool(value), position)
        } else if token
            .text
            .bytes()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
        {
            let value = token.text.to_owned();
            self.at += 1;
            self.node(ExprKind::Number(value), position)
        } else {
            let name = if ["i32", "u32", "f32", "vec2", "vec3"].contains(&token.text) {
                self.at += 1;
                token.text.to_owned()
            } else {
                self.ident()?
            };
            if self.structures.contains_key(&name) && self.eat("{") {
                let mut fields = Vec::new();
                while self.is("}") == false {
                    let field = self.ident()?;
                    self.expect(":")?;
                    fields.push((field, self.expression(0, depth + 1)?));
                    if self.eat(",") == false {
                        break;
                    }
                }
                self.expect("}")?;
                self.node(ExprKind::Record(name, fields), position)
            } else if self.eat("(") {
                let mut arguments = Vec::new();
                if self.is(")") == false {
                    loop {
                        arguments.push(self.expression(0, depth + 1)?);
                        if self.eat(",") == false {
                            break;
                        }
                    }
                }
                self.expect(")")?;
                self.node(ExprKind::Call(name, arguments), position)
            } else {
                self.node(ExprKind::Name(name), position)
            }
        };

        while self.eat(".") {
            let field = self.ident()?;
            if self.eat("(") {
                let mut arguments = Vec::new();
                if self.is(")") == false {
                    loop {
                        arguments.push(self.expression(0, depth + 1)?);
                        if self.eat(",") == false {
                            break;
                        }
                    }
                }
                self.expect(")")?;
                left = self.node(ExprKind::Method(left, field, arguments), position);
            } else {
                left = self.node(ExprKind::Field(left, field), position);
            }
        }

        // 右辺の最小優先順位を一つ上げ、同順位の二項演算は左結合にする。
        loop {
            let token = self.token();
            let precedence = match token.text {
                "||" => 1,
                "&&" => 2,
                "==" | "!=" => 3,
                "<" | "<=" | ">" | ">=" => 4,
                "+" | "-" => 5,
                "*" | "/" | "%" => 6,
                _ => 0,
            };
            if precedence == 0 || precedence < minimum {
                break;
            }

            let op = token.text.to_owned();
            self.at += 1;
            let right = self.expression(precedence + 1, depth + 1)?;
            left = self.node(ExprKind::Binary(op, left, right), token.position);
        }
        Ok(left)
    }

    fn block(&mut self, depth: usize) -> Result<Vec<Statement>, CompileError> {
        self.nesting(depth)?;
        self.expect("{")?;
        let mut statements = Vec::new();
        while self.is("}") == false {
            if self.is("") {
                return Err(error(
                    "SyntaxError",
                    self.token().position,
                    "unterminated block",
                ));
            }
            statements.push(self.statement(depth + 1)?);
        }
        self.expect("}")?;
        Ok(statements)
    }

    fn statement(&mut self, depth: usize) -> Result<Statement, CompileError> {
        self.nesting(depth)?;
        let position = self.token().position;
        let kind = if self.eat("let") {
            let mutable = self.eat("mut");
            let name = self.ident()?;
            let ty = if self.eat(":") {
                Some(self.ty()?)
            } else {
                None
            };
            self.expect("=")?;
            let value = self.expression(0, 0)?;
            self.expect(";")?;
            StatementKind::Let {
                name,
                mutable,
                ty,
                value,
            }
        } else if self.eat("return") {
            let value = if self.is(";") {
                None
            } else {
                Some(self.expression(0, 0)?)
            };
            self.expect(";")?;
            StatementKind::Return(value)
        } else if self.eat("if") {
            let condition = self.expression(0, 0)?;
            let yes = self.block(depth + 1)?;
            let no = if self.eat("else") {
                if self.is("if") {
                    vec![self.statement(depth + 1)?]
                } else {
                    self.block(depth + 1)?
                }
            } else {
                Vec::new()
            };
            StatementKind::If(condition, yes, no)
        } else if self.is("foreach")
            || (self.is("parallel_for")
                && self.tokens[self.at + 1]
                    .text
                    .as_bytes()
                    .first()
                    .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_'))
        {
            // 文頭で要素名が続く場合だけキーワードとし、既存の同名関数や変数を保つ。
            let parallel = self.is("parallel_for");
            self.at += 1;
            let element = self.ident()?;
            self.expect("in")?;
            let pool = self.ident()?;
            StatementKind::ForEach {
                element,
                pool,
                body: self.block(depth + 1)?,
                parallel,
            }
        } else if self.eat("remove") {
            let element = self.ident()?;
            self.expect(";")?;
            StatementKind::Remove(element)
        } else if self.eat("while") {
            let condition = self.expression(0, 0)?;
            let body = self.block(depth + 1)?;
            StatementKind::While(condition, body)
        } else if self.eat("break") {
            self.expect(";")?;
            StatementKind::Break
        } else if self.eat("continue") {
            self.expect(";")?;
            StatementKind::Continue
        } else if self.is("{") {
            StatementKind::Block(self.block(depth + 1)?)
        } else if ["state", "import", "struct", "foreach", "remove", "pool"]
            .contains(&self.token().text)
        {
            return Err(error(
                "UnsupportedFeature",
                position,
                "this construct is not supported in 0.0.2",
            ));
        } else {
            let target = self.expression(0, 0)?;
            let kind = if self.eat("=") {
                let value = self.expression(0, 0)?;
                StatementKind::Assign(target, value)
            } else {
                StatementKind::Expression(target)
            };
            self.expect(";")?;
            kind
        };
        Ok(Statement { kind, position })
    }
}

pub fn parse(source: &str) -> Result<Program, CompileError> {
    // 字句配列を作る前に、処理対象のソース量を制限する。
    if source.len() > 1024 * 1024 {
        return Err(error(
            "SourceLimit",
            Position { line: 1, column: 1 },
            "source exceeds 1 MiB",
        ));
    }

    // 型名だけを先に集め、関数や構造体の宣言順に依存しない参照を認める。
    let tokens = lex(source)?;
    let mut structures = HashMap::new();
    for pair in tokens.windows(2).filter(|pair| pair[0].text == "struct") {
        if structures.len() >= usize::from(gvm_bytecode::NONE) {
            return Err(error(
                "FormatLimit",
                pair[0].position,
                "too many structures",
            ));
        }
        let index = structures.len() as u16;
        if structures.insert(pair[1].text.to_owned(), index).is_some() {
            return Err(error(
                "DuplicateName",
                pair[1].position,
                "duplicate structure name",
            ));
        }
    }
    let mut parser = Parser {
        tokens,
        structures,
        at: 0,
        expressions: Vec::new(),
    };
    let mut functions = Vec::new();
    let mut constants = Vec::new();
    let mut states = Vec::new();
    let mut structures = Vec::new();
    let mut pools = Vec::new();

    // 宣言を集める段階では名前を解決せず、型検査側で前方参照を扱う。
    while parser.is("") == false {
        let position = parser.token().position;
        if parser.eat("struct") {
            let name = parser.ident()?;
            parser.expect("{")?;
            let mut fields = Vec::new();
            while parser.is("}") == false {
                let position = parser.token().position;
                let name = parser.ident()?;
                parser.expect(":")?;
                fields.push((name, parser.ty()?, position));
                parser.expect(";")?;
            }
            parser.expect("}")?;
            structures.push(StructDecl {
                name,
                fields,
                position,
            });
            continue;
        }
        if ["pool", "foreach"].contains(&parser.token().text) {
            return Err(error(
                "UnsupportedFeature",
                position,
                "this declaration is not supported in 0.0.2",
            ));
        }

        let state = parser.is("state");
        if parser.eat("const") || parser.eat("state") {
            let name = parser.ident()?;
            parser.expect(":")?;
            if state && parser.eat("pool") {
                parser.expect("<")?;
                let ty = parser.ty()?;
                parser.expect(">")?;
                parser.expect("=")?;
                parser.expect("pool")?;
                parser.expect("(")?;
                let capacity = parser.expression(0, 0)?;
                parser.expect(")")?;
                parser.expect(";")?;
                pools.push(PoolDecl {
                    name,
                    ty,
                    capacity,
                    position,
                });
                continue;
            }
            let ty = parser.ty()?;
            parser.expect("=")?;
            let value = parser.expression(0, 0)?;
            parser.expect(";")?;
            let declarations = if state { &mut states } else { &mut constants };
            declarations.push(Constant {
                name,
                ty,
                value,
                position,
            });
        } else {
            let imported = parser.eat("import");
            let exported = if imported {
                false
            } else {
                parser.eat("export")
            };
            parser.expect("fn")?;
            let name = parser.ident()?;
            parser.expect("(")?;
            let mut parameters = Vec::new();
            if parser.is(")") == false {
                loop {
                    let at = parser.token().position;
                    let name = parser.ident()?;
                    parser.expect(":")?;
                    parameters.push((name, parser.ty()?, at));
                    if parser.eat(",") == false {
                        break;
                    }
                }
            }
            parser.expect(")")?;
            let result = if parser.eat("->") {
                Some(parser.ty()?)
            } else {
                None
            };
            let body = if imported {
                parser.expect(";")?;
                Vec::new()
            } else {
                parser.block(0)?
            };
            functions.push(FunctionDecl {
                name,
                exported,
                imported,
                parameters,
                result,
                body,
                position,
            });
        }
    }

    Ok(Program {
        pools,
        structures,
        expressions: parser.expressions,
        constants,
        states,
        functions,
    })
}
