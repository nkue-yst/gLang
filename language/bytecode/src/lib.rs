//! GVM 0.3の共通形式と、実行前に必要な検証。

pub mod arithmetic;
mod format;
mod verify;

pub use format::{decode, encode};
pub use verify::verify;

/// 値を返さないCALL / RETURNで使う、レジスター番号の予約値。
pub const NONE: u16 = u16::MAX;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Type {
    Bool,
    I32,
    U32,
    F32,
    Vec2 = 5,
    Vec3 = 6,
    Record(u16) = 7,
}

impl Type {
    pub fn from_word(word: u32) -> Result<Self, Error> {
        match word {
            0 => Ok(Self::Bool),
            1 => Ok(Self::I32),
            2 => Ok(Self::U32),
            3 => Ok(Self::F32),
            5 => Ok(Self::Vec2),
            6 => Ok(Self::Vec3),
            0x10000..=0x1fffe => Ok(Self::Record((word - 0x10000) as u16)),
            _ => Err(Error::new("InvalidType", "unknown value type")),
        }
    }

    pub fn word(self) -> u32 {
        match self {
            Self::Bool => 0,
            Self::I32 => 1,
            Self::U32 => 2,
            Self::F32 => 3,
            Self::Vec2 => 5,
            Self::Vec3 => 6,
            Self::Record(index) => 0x10000 + u32::from(index),
        }
    }

    pub fn host_value(self) -> bool {
        matches!(self, Self::Record(_)) == false
    }

    pub fn numeric(self) -> bool {
        matches!(self, Self::I32 | Self::U32 | Self::F32)
    }

    pub fn vector(self) -> bool {
        matches!(self, Self::Vec2 | Self::Vec3)
    }

    /// 基本型・ベクトルの成分数。構造体はModule::wordsで型定義から求める。
    pub fn words(self) -> usize {
        match self {
            Self::Vec2 => 2,
            Self::Vec3 => 3,
            Self::Record(_) => 0,
            _ => 1,
        }
    }
}

/// APIと定数表で使う型付きの値。実行中の値レジスターはbitsだけを保持する。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Value {
    pub ty: Type,
    pub bits: u32,
    pub extra: [u32; 2],
}

impl Value {
    pub fn i32(value: i32) -> Self {
        Self {
            ty: Type::I32,
            bits: value as u32,
            extra: [0; 2],
        }
    }

    pub fn u32(value: u32) -> Self {
        Self {
            ty: Type::U32,
            bits: value,
            extra: [0; 2],
        }
    }

    pub fn bool(value: bool) -> Self {
        Self {
            ty: Type::Bool,
            bits: u32::from(value),
            extra: [0; 2],
        }
    }

    pub fn f32(value: f32) -> Self {
        Self {
            ty: Type::F32,
            bits: value.to_bits(),
            extra: [0; 2],
        }
    }

    pub fn valid(self) -> bool {
        if self.ty.host_value() == false {
            return false;
        }
        if self.words()[self.ty.words()..].iter().any(|v| *v != 0) {
            return false;
        }
        match self.ty {
            Type::Bool => self.bits <= 1,
            Type::F32 => f32::from_bits(self.bits).is_finite(),
            Type::Vec2 | Type::Vec3 => self.words()[..self.ty.words()]
                .iter()
                .all(|v| f32::from_bits(*v).is_finite()),
            _ => true,
        }
    }

    pub fn vec2(x: f32, y: f32) -> Self {
        Self {
            ty: Type::Vec2,
            bits: x.to_bits(),
            extra: [y.to_bits(), 0],
        }
    }

    pub fn vec3(x: f32, y: f32, z: f32) -> Self {
        Self {
            ty: Type::Vec3,
            bits: x.to_bits(),
            extra: [y.to_bits(), z.to_bits()],
        }
    }

    pub fn words(self) -> [u32; 3] {
        [self.bits, self.extra[0], self.extra[1]]
    }

    /// 先頭のty.words()成分をコピーする。入力にはその長さ以上が必要。
    #[inline]
    pub fn from_words(ty: Type, words: &[u32]) -> Self {
        let extra = match ty {
            Type::Vec2 => [words[1], 0],
            Type::Vec3 => [words[1], words[2]],
            Type::Record(_) => panic!("records are not host values"),
            _ => [0; 2],
        };
        Self {
            ty,
            bits: words[0],
            extra,
        }
    }
}

/// ソース上の位置。行・列は1始まりで、列はUnicodeの文字単位。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Position {
    pub line: u32,
    pub column: u32,
}

/// 実行時にも追加確保せず保持する診断。表示用の文字列化は呼出し側で行う。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Error {
    pub code: &'static str,
    pub message: &'static str,
    pub function: Option<u16>,
    pub instruction: Option<u32>,
    pub position: Option<Position>,
    pub detail: u32,
}

impl Error {
    pub const fn new(code: &'static str, message: &'static str) -> Self {
        Self {
            code,
            message,
            function: None,
            instruction: None,
            position: None,
            detail: 0,
        }
    }

    pub fn at(mut self, function: usize, instruction: usize, position: Position) -> Self {
        self.function = Some(function as u16);
        self.instruction = Some(instruction as u32);
        self.position = Some(position);
        self
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)
    }
}

impl std::error::Error for Error {}

// 番号・operandの分類を共用し、compilerとruntimeの定義ずれを防ぐ。
macro_rules! operations {
    ($($name:ident = $value:literal),* $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        #[repr(u16)]
        pub enum Op {
            $($name = $value),*
        }

        impl Op {
            pub fn from_word(word: u16) -> Result<Self, Error> {
                match word {
                    $($value => Ok(Self::$name),)*
                    _ => Err(Error::new("InvalidOpcode", "unknown opcode"))
                }
            }
        }
    }
}

operations! {
    Const = 0,
    Copy = 1,

    Add = 2,
    Sub = 3,
    Mul = 4,
    Div = 5,
    Rem = 6,
    Neg = 7,
    Not = 8,
    Eq = 9,
    Ne = 10,
    Lt = 11,
    Le = 12,
    Gt = 13,
    Ge = 14,

    ToI32 = 15,
    ToU32 = 16,
    ToF32 = 17,
    Abs = 18,
    Min = 19,
    Max = 20,
    Sqrt = 21,
    Sin = 22,
    Cos = 23,

    Jump = 24,
    Branch = 25,
    Call = 26,
    Return = 27,
    Trap = 28,
    StateLoad = 29,
    StateStore = 30,
    CallImport = 31,
    ComponentLoad = 32,
    ComponentStore = 33,
    Dot = 34,
    Construct = 35,
    FieldLoad = 36,
    FieldStore = 37,
    PoolLen = 38,
    PoolCapacity = 39,
    PoolClear = 40,
    PoolPush = 41,
    PoolGet = 42,
    PoolSet = 43,
    ForEach = 44,
    Remove = 45,
    ParallelFor = 47,
}

impl Op {
    pub fn unary(self) -> bool {
        matches!(
            self,
            Self::Neg
                | Self::Not
                | Self::ToI32
                | Self::ToU32
                | Self::ToF32
                | Self::Abs
                | Self::Sqrt
                | Self::Sin
                | Self::Cos
        )
    }

    pub fn binary(self) -> bool {
        matches!(
            self,
            Self::Add
                | Self::Sub
                | Self::Mul
                | Self::Div
                | Self::Rem
                | Self::Eq
                | Self::Ne
                | Self::Lt
                | Self::Le
                | Self::Gt
                | Self::Ge
                | Self::Min
                | Self::Max
                | Self::Dot
        )
    }

    pub fn result_type(self, left: Type, right: Option<Type>) -> Result<Type, Error> {
        let bad = || Error::new("TypeMismatch", "operator operand types do not match");
        if left.host_value() == false || right.is_some_and(|ty| ty.host_value() == false) {
            return Err(bad());
        }
        if left.vector() {
            return match self {
                Self::Add | Self::Sub if right == Some(left) => Ok(left),
                Self::Mul | Self::Div if right == Some(Type::F32) => Ok(left),
                Self::Neg if right.is_none() => Ok(left),
                Self::Dot if right == Some(left) => Ok(Type::F32),
                _ => Err(bad()),
            };
        }
        if self.binary() && right != Some(left) {
            return Err(bad());
        }

        match self {
            Self::Eq | Self::Ne => Ok(Type::Bool),
            Self::Lt | Self::Le | Self::Gt | Self::Ge if left.numeric() => Ok(Type::Bool),
            Self::Add | Self::Sub | Self::Mul | Self::Div if left.numeric() => Ok(left),
            Self::Rem if matches!(left, Type::I32 | Type::U32) => Ok(left),
            Self::Neg if matches!(left, Type::I32 | Type::F32) => Ok(left),
            Self::Not if left == Type::Bool => Ok(left),
            Self::ToI32 if left.numeric() => Ok(Type::I32),
            Self::ToU32 if left.numeric() => Ok(Type::U32),
            Self::ToF32 if left.numeric() => Ok(Type::F32),
            Self::Abs | Self::Min | Self::Max | Self::Sqrt | Self::Sin | Self::Cos
                if left == Type::F32 =>
            {
                Ok(left)
            }
            _ => Err(bad()),
        }
    }
}

/// バイトコード上の命令は8 bytes。分岐命令ではb・cを結合して32 bitの命令位置を表す。
#[derive(Clone, Copy, Debug)]
pub struct Instruction {
    pub op: Op,
    pub a: u16,
    pub b: u16,
    pub c: u16,
}

impl Instruction {
    pub fn new(op: Op, a: u16, b: u16, c: u16) -> Self {
        Self { op, a, b, c }
    }

    pub fn target(self) -> usize {
        usize::from(self.b) | (usize::from(self.c) << 16)
    }

    pub fn set_target(&mut self, target: u32) {
        self.b = target as u16;
        self.c = (target >> 16) as u16;
    }
}

/// 引数はregistersの先頭に配置し、positionsは各命令のソース位置と対応させる。
#[derive(Debug)]
pub struct Function {
    pub name: String,
    pub exported: bool,
    pub kernel: Option<u16>,
    pub parameters: u16,
    pub result: Option<Type>,
    pub registers: Vec<Type>,
    pub code: Vec<Instruction>,
    pub positions: Vec<Position>,
}

/// ホスト関数の接続条件。接続版は言語の型やバイトコード形式の版と区別する。
#[derive(Clone, Debug)]
pub struct Import {
    pub name: String,
    pub version: u32,
    pub parameters: Vec<Type>,
    pub result: Option<Type>,
}

#[derive(Debug)]
pub struct Module {
    pub source: String,
    pub constants: Vec<Value>,
    pub states: Vec<Value>,
    pub imports: Vec<Import>,
    pub functions: Vec<Function>,
    pub structures: Vec<Structure>,
    pub pools: Vec<PoolDefinition>,
}

#[derive(Debug)]
pub struct PoolDefinition {
    pub name: String,
    pub record: u16,
    pub capacity: u32,
}

#[derive(Debug)]
pub struct Field {
    pub name: String,
    pub ty: Type,
}

#[derive(Debug)]
pub struct Structure {
    pub name: String,
    pub fields: Vec<Field>,
}

impl Module {
    /// 型の存在はverifierで確定する。フィールドの入れ子は認めない。
    pub fn words(&self, ty: Type) -> usize {
        match ty {
            Type::Record(index) => self.structures[usize::from(index)]
                .fields
                .iter()
                .map(|f| f.ty.words())
                .sum(),
            _ => ty.words(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_module_bytes: usize,
    pub max_owned_bytes: usize,
    pub max_call_depth: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_module_bytes: 16 * 1024 * 1024,
            max_owned_bytes: 64 * 1024 * 1024,
            max_call_depth: 64,
        }
    }
}

/// 要求した容量と実際の予約容量を計上する。アロケーターやOSの管理領域は含まない。
#[derive(Debug)]
pub struct Budget {
    pub limit: usize,
    pub used: usize,
    pub peak: usize,
}

impl Budget {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            used: 0,
            peak: 0,
        }
    }

    pub fn charge(&mut self, bytes: usize) -> Result<(), Error> {
        let next = self
            .used
            .checked_add(bytes)
            .ok_or(Error::new("MemoryLimit", "allocation size overflow"))?;
        if next > self.limit {
            return Err(Error::new("MemoryLimit", "VM owned memory limit exceeded"));
        }

        self.used = next;
        self.peak = self.peak.max(next);
        Ok(())
    }

    pub fn release(&mut self, bytes: usize) {
        self.used -= bytes;
    }

    pub fn vector<T>(&mut self, count: usize) -> Result<Vec<T>, Error> {
        // 確保前に上限を確認し、アロケーターが余分に予約した容量も加算する。
        let bytes = count
            .checked_mul(size_of::<T>())
            .ok_or(Error::new("MemoryLimit", "allocation size overflow"))?;
        self.charge(bytes)?;

        let mut values = Vec::new();
        values
            .try_reserve_exact(count)
            .map_err(|_| Error::new("AllocationFailed", "unable to reserve VM memory"))?;
        self.charge((values.capacity() - count) * size_of::<T>())?;
        Ok(values)
    }
}

/// 呼出しグラフ全体から求めた、実行領域の最大必要量。
#[derive(Clone, Copy, Debug)]
pub struct Requirements {
    pub pool_data_bytes: usize,
    pub pool_removal_bytes: usize,
    pub state_words: usize,
    pub kernel_words: usize,
    pub kernel_instructions: usize,
    pub stack_words: usize,
    pub call_depth: usize,
}

/// loadによる検証を通過したモジュール。内部を変更可能な参照では公開しない。
pub struct VerifiedModule {
    module: Module,
    requirements: Requirements,
    budget: Budget,
}

impl VerifiedModule {
    pub fn module(&self) -> &Module {
        &self.module
    }

    pub fn requirements(&self) -> Requirements {
        self.requirements
    }

    pub fn into_parts(self) -> (Module, Requirements, Budget) {
        (self.module, self.requirements, self.budget)
    }
}

/// 入力長・形式・命令を検証し、所有領域とロード中のピークを予算へ計上する。
pub fn load(bytes: &[u8], limits: Limits) -> Result<VerifiedModule, Error> {
    if limits.max_module_bytes == 0 || limits.max_owned_bytes == 0 || limits.max_call_depth == 0 {
        return Err(Error::new("InvalidLimits", "limits must be positive"));
    }

    if bytes.len() > limits.max_module_bytes {
        return Err(Error::new("ModuleLimit", "module exceeds byte limit"));
    }

    // 借用入力もロード時ピークに保守的に含め、デコード・検証後に差し引く。
    let mut budget = Budget::new(limits.max_owned_bytes);
    budget.charge(
        bytes
            .len()
            .checked_add(size_of::<Module>())
            .ok_or(Error::new("MemoryLimit", "module size overflow"))?,
    )?;

    let module = decode(bytes, &mut budget)?;
    let requirements = verify(&module, &mut budget, limits.max_call_depth)?;
    budget.release(bytes.len());
    Ok(VerifiedModule {
        module,
        requirements,
        budget,
    })
}
