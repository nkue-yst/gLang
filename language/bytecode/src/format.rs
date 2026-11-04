//! GVM形式の入出力。入力由来の件数・範囲は、確保や参照より先に検証する。

use crate::*;

const SECTIONS: usize = 9;
const HEADER: usize = 24;
const DIRECTORY: usize = SECTIONS * 16;

struct Writer {
    bytes: Vec<u8>,
}

impl Writer {
    fn push(&mut self, bytes: &[u8]) -> Result<(), Error> {
        self.bytes
            .try_reserve(bytes.len())
            .map_err(|_| Error::new("AllocationFailed", "cannot allocate encoded module"))?;
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }

    fn word(&mut self, value: u32) -> Result<(), Error> {
        self.push(&value.to_le_bytes())
    }

    fn align(&mut self, alignment: usize) -> Result<(), Error> {
        while self.bytes.len() % alignment != 0 {
            self.push(&[0])?;
        }
        Ok(())
    }
}

fn word(value: usize) -> Result<u32, Error> {
    u32::try_from(value)
        .map_err(|_| Error::new("FormatLimit", "module exceeds u32 format capacity"))
}

/// 形式0.3へ符号化する。命令の意味検証は行わないため、利用前にloadを通す。
pub fn encode(module: &Module) -> Result<Vec<u8>, Error> {
    let mut output = Writer { bytes: Vec::new() };
    output.push(&[0; HEADER + DIRECTORY])?;
    let mut entries = [(0u32, 0u32, 0u32); SECTIONS];

    // ソース名・定数・関数・命令・位置情報の順に書き、各節の位置を記録する。
    for (index, entry) in entries.iter_mut().enumerate() {
        output.align(if index == 3 { 8 } else { 4 })?;
        let offset = output.bytes.len();
        let count = match index {
            0 => {
                output.push(module.source.as_bytes())?;
                module.source.len()
            }
            1 => {
                for value in &module.constants {
                    output.word(value.ty.word())?;
                    for part in value.words() {
                        output.word(part)?;
                    }
                }
                module.constants.len()
            }
            2 => {
                let mut start = 0usize;
                for function in &module.functions {
                    output.word(word(function.name.len())?)?;
                    output.word(u32::from(function.exported))?;
                    output.word(function.result.map_or(4, |ty| ty.word()))?;
                    output.word(u32::from(function.parameters))?;
                    output.word(word(function.registers.len())?)?;
                    output.word(word(start)?)?;
                    output.word(word(function.code.len())?)?;
                    output.word(function.kernel.map_or(u32::MAX, u32::from))?;
                    output.push(function.name.as_bytes())?;
                    output.align(4)?;
                    for ty in &function.registers {
                        output.word(ty.word())?;
                    }
                    start = start
                        .checked_add(function.code.len())
                        .ok_or(Error::new("FormatLimit", "code size overflow"))?;
                }
                module.functions.len()
            }
            3 => {
                for function in &module.functions {
                    for i in &function.code {
                        for operand in [i.op as u16, i.a, i.b, i.c] {
                            output.push(&operand.to_le_bytes())?;
                        }
                    }
                }
                (output.bytes.len() - offset) / 8
            }
            4 => {
                for function in &module.functions {
                    for position in &function.positions {
                        output.word(position.line)?;
                        output.word(position.column)?;
                    }
                }
                (output.bytes.len() - offset) / 8
            }
            5 => {
                for value in &module.states {
                    output.word(value.ty.word())?;
                    for part in value.words() {
                        output.word(part)?;
                    }
                }
                module.states.len()
            }
            6 => {
                for import in &module.imports {
                    output.word(word(import.name.len())?)?;
                    output.word(import.version)?;
                    output.word(import.result.map_or(4, |ty| ty.word()))?;
                    output.word(word(import.parameters.len())?)?;
                    output.push(import.name.as_bytes())?;
                    output.align(4)?;
                    for ty in &import.parameters {
                        output.word(ty.word())?;
                    }
                }
                module.imports.len()
            }
            7 => {
                for structure in &module.structures {
                    output.word(word(structure.name.len())?)?;
                    output.word(word(structure.fields.len())?)?;
                    output.push(structure.name.as_bytes())?;
                    output.align(4)?;
                    for field in &structure.fields {
                        output.word(word(field.name.len())?)?;
                        output.word(field.ty.word())?;
                        output.push(field.name.as_bytes())?;
                        output.align(4)?;
                    }
                }
                module.structures.len()
            }
            _ => {
                for pool in &module.pools {
                    output.word(word(pool.name.len())?)?;
                    output.word(u32::from(pool.record))?;
                    output.word(pool.capacity)?;
                    output.push(pool.name.as_bytes())?;
                    output.align(4)?;
                }
                module.pools.len()
            }
        };
        *entry = (
            word(offset)?,
            word(output.bytes.len() - offset)?,
            word(count)?,
        );
    }

    // 全体の長さと節の位置が確定してから、先頭の予約領域を埋める。
    let length = word(output.bytes.len())?;
    output.bytes[0..4].copy_from_slice(b"GVM\0");
    output.bytes[6..8].copy_from_slice(&3u16.to_le_bytes());
    output.bytes[8..12].copy_from_slice(&length.to_le_bytes());
    output.bytes[12..16].copy_from_slice(&(SECTIONS as u32).to_le_bytes());
    output.bytes[16..20].copy_from_slice(&(HEADER as u32).to_le_bytes());
    for (i, (offset, length, count)) in entries.into_iter().enumerate() {
        for (j, value) in [i as u32 + 1, offset, length, count]
            .into_iter()
            .enumerate()
        {
            let at = HEADER + i * 16 + j * 4;
            output.bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
    Ok(output.bytes)
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], Error> {
        let end = self
            .at
            .checked_add(count)
            .ok_or(Error::new("InvalidFormat", "range overflow"))?;
        let bytes = self
            .bytes
            .get(self.at..end)
            .ok_or(Error::new("InvalidFormat", "truncated module"))?;
        self.at = end;
        Ok(bytes)
    }

    fn word(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn short(&mut self) -> Result<u16, Error> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn string(&mut self, count: usize, budget: &mut Budget) -> Result<String, Error> {
        let bytes = self.take(count)?;
        std::str::from_utf8(bytes).map_err(|_| Error::new("InvalidFormat", "invalid UTF-8"))?;

        let mut owned = budget.vector(count)?;
        owned.extend_from_slice(bytes);
        Ok(String::from_utf8(owned).unwrap())
    }
}

/// 形式と領域を検証して展開する。命令・型・制御フローの検証はverifyが担当する。
pub fn decode(bytes: &[u8], budget: &mut Budget) -> Result<Module, Error> {
    let bad = || {
        Error::new(
            "InvalidFormat",
            "invalid header, section directory or padding",
        )
    };

    // 形式の識別子と固定ヘッダーを確認してから、可変長の節へ進む。
    let mut reader = Reader { bytes, at: 0 };
    if reader.take(4)? != b"GVM\0" {
        return Err(bad());
    }

    if reader.short()? != 0 || reader.short()? != 3 {
        return Err(Error::new(
            "UnsupportedVersion",
            "unsupported bytecode version",
        ));
    }

    if reader.word()? as usize != bytes.len() || reader.word()? as usize != SECTIONS {
        return Err(bad());
    }

    let directory = reader.word()? as usize;
    if reader.word()? != 0 || directory < HEADER || directory % 4 != 0 {
        return Err(bad());
    }

    // 節種別の重複、アラインメント、入力内に収まる範囲を先に確定する。
    reader.at = directory;
    let mut sections = [(0usize, 0usize, 0usize); SECTIONS];
    let mut seen = [false; SECTIONS];
    let mut ranges = [(0usize, HEADER); SECTIONS + 2];
    ranges[1] = (directory, directory.checked_add(DIRECTORY).ok_or_else(bad)?);
    for item in 0..SECTIONS {
        let kind = reader.word()? as usize;
        let offset = reader.word()? as usize;
        let length = reader.word()? as usize;
        let count = reader.word()? as usize;
        if (1..=SECTIONS).contains(&kind) == false || seen[kind - 1] {
            return Err(bad());
        }
        if offset % (if kind == 4 { 8 } else { 4 }) != 0 {
            return Err(bad());
        }
        seen[kind - 1] = true;
        let end = offset.checked_add(length).ok_or_else(bad)?;
        if end > bytes.len() {
            return Err(bad());
        }
        ranges[item + 2] = (offset, end);
        sections[kind - 1] = (offset, length, count);
    }

    // 節の並び順に依存せず、重なりとゼロでない隙間を拒否する。
    ranges.sort_unstable();
    let mut end = 0usize;
    for (start, next) in ranges {
        if start < end || start > bytes.len() || bytes[end..start].iter().any(|b| *b != 0) {
            return Err(bad());
        }
        end = next;
    }
    if end != bytes.len() {
        return Err(bad());
    }

    let section = |i: usize| Reader {
        bytes: &bytes[sections[i].0..sections[i].0 + sections[i].1],
        at: 0,
    };
    if sections[0].1 != sections[0].2
        || sections[1].1 != sections[1].2.checked_mul(16).ok_or_else(bad)?
        || sections[3].1 != sections[3].2.checked_mul(8).ok_or_else(bad)?
        || sections[4].1 != sections[4].2.checked_mul(8).ok_or_else(bad)?
        || sections[5].1 != sections[5].2.checked_mul(16).ok_or_else(bad)?
        || sections[5].2 > usize::from(NONE)
        || sections[3].2 != sections[4].2
    {
        return Err(bad());
    }

    if sections[1].2 > usize::from(NONE)
        || sections[2].2 == 0
        || sections[2].2 > usize::from(NONE)
        || sections[2].2 > sections[2].1 / 32
        || sections[6].2 > usize::from(NONE)
        || sections[6].2 > sections[6].1 / 16
    {
        return Err(bad());
    }

    if sections[7].2 > usize::from(NONE) || sections[7].2 > sections[7].1 / 8 {
        return Err(bad());
    }
    let mut records = section(7);
    let mut structures = budget.vector(sections[7].2)?;
    for _ in 0..sections[7].2 {
        let length = records.word()? as usize;
        let count = records.word()? as usize;
        let name = records.string(length, budget)?;
        let padding = (4 - records.at % 4) % 4;
        if records.take(padding)?.iter().any(|v| *v != 0)
            || count > usize::from(NONE)
            || count > (records.bytes.len() - records.at) / 8
        {
            return Err(bad());
        }
        let mut fields = budget.vector(count)?;
        for _ in 0..count {
            let length = records.word()? as usize;
            let ty = Type::from_word(records.word()?)?;
            let name = records.string(length, budget)?;
            let padding = (4 - records.at % 4) % 4;
            if records.take(padding)?.iter().any(|v| *v != 0) {
                return Err(bad());
            }
            fields.push(Field { name, ty });
        }
        structures.push(Structure { name, fields });
    }
    if records.at != records.bytes.len() {
        return Err(bad());
    }

    if sections[8].2 > usize::from(NONE) || sections[8].2 > sections[8].1 / 12 {
        return Err(bad());
    }
    let mut pool_reader = section(8);
    let mut pools = budget.vector(sections[8].2)?;
    for _ in 0..sections[8].2 {
        let length = pool_reader.word()? as usize;
        let record = pool_reader.word()?;
        let capacity = pool_reader.word()?;
        if record >= u32::from(NONE) {
            return Err(bad());
        }
        let name = pool_reader.string(length, budget)?;
        let padding = (4 - pool_reader.at % 4) % 4;
        if pool_reader.take(padding)?.iter().any(|v| *v != 0) {
            return Err(bad());
        }
        pools.push(PoolDefinition {
            name,
            record: record as u16,
            capacity,
        });
    }
    if pool_reader.at != pool_reader.bytes.len() {
        return Err(bad());
    }

    // 件数と節サイズの整合が取れてから、所有する文字列と定数表を確保する。
    let source = section(0).string(sections[0].1, budget)?;
    let mut constants = budget.vector(sections[1].2)?;
    let mut values = section(1);
    for _ in 0..sections[1].2 {
        constants.push(Value {
            ty: Type::from_word(values.word()?)?,
            bits: values.word()?,
            extra: [values.word()?, values.word()?],
        });
    }

    let mut states = budget.vector(sections[5].2)?;
    let mut initials = section(5);
    for _ in 0..sections[5].2 {
        states.push(Value {
            ty: Type::from_word(initials.word()?)?,
            bits: initials.word()?,
            extra: [initials.word()?, initials.word()?],
        });
    }

    // 可変長の署名も残り入力と照合してから確保する。
    let mut imports = budget.vector(sections[6].2)?;
    let mut bindings = section(6);
    for _ in 0..sections[6].2 {
        let length = bindings.word()? as usize;
        let version = bindings.word()?;
        let result_word = bindings.word()?;
        let count = bindings.word()? as usize;
        let name = bindings.string(length, budget)?;
        let padding = (4 - bindings.at % 4) % 4;
        if bindings.take(padding)?.iter().any(|v| *v != 0)
            || count > usize::from(NONE)
            || count > (bindings.bytes.len() - bindings.at) / 4
        {
            return Err(bad());
        }
        let result = if result_word == 4 {
            None
        } else {
            Some(Type::from_word(result_word)?)
        };
        let mut parameters = budget.vector(count)?;
        for _ in 0..count {
            parameters.push(Type::from_word(bindings.word()?)?);
        }
        imports.push(Import {
            name,
            version,
            result,
            parameters,
        });
    }
    if bindings.at != bindings.bytes.len() {
        return Err(bad());
    }

    // 命令と位置情報は同じ順序で読み、関数ごとの連続した領域へ分ける。
    let mut functions = budget.vector(sections[2].2)?;
    let mut meta = section(2);
    let mut code_reader = section(3);
    let mut locations = section(4);
    let mut next_code = 0usize;
    for _ in 0..sections[2].2 {
        let name_length = meta.word()? as usize;
        let flags = meta.word()?;
        let result_word = meta.word()?;
        let parameters = meta.word()? as usize;
        let registers_count = meta.word()? as usize;
        let code_start = meta.word()? as usize;
        let code_length = meta.word()? as usize;
        let kernel = match meta.word()? {
            u32::MAX => None,
            index if index < u32::from(NONE) => Some(index as u16),
            _ => return Err(bad()),
        };
        next_code = next_code.checked_add(code_length).ok_or_else(bad)?;
        if flags > 1
            || parameters > registers_count
            || registers_count > usize::from(NONE)
            || code_start != next_code - code_length
            || code_length == 0
            || next_code > sections[3].2
        {
            return Err(bad());
        }

        let result = if result_word == 4 {
            None
        } else {
            Some(Type::from_word(result_word)?)
        };
        let name = meta.string(name_length, budget)?;
        let padding = (4 - meta.at % 4) % 4;
        if meta.take(padding)?.iter().any(|v| *v != 0) {
            return Err(bad());
        }

        // 残りの入力長も調べ、偽の件数による不要な大容量確保を防ぐ。
        if registers_count > (meta.bytes.len() - meta.at) / 4 {
            return Err(bad());
        }
        let mut registers = budget.vector(registers_count)?;
        for _ in 0..registers_count {
            registers.push(Type::from_word(meta.word()?)?);
        }

        let mut code = budget.vector(code_length)?;
        let mut positions = budget.vector(code_length)?;
        for _ in 0..code_length {
            code.push(Instruction::new(
                Op::from_word(code_reader.short()?)?,
                code_reader.short()?,
                code_reader.short()?,
                code_reader.short()?,
            ));
            positions.push(Position {
                line: locations.word()?,
                column: locations.word()?,
            });
        }

        functions.push(Function {
            name,
            exported: flags == 1,
            kernel,
            parameters: parameters as u16,
            result,
            registers,
            code,
            positions,
        });
    }

    if meta.at != meta.bytes.len() || next_code != sections[3].2 {
        return Err(bad());
    }
    Ok(Module {
        pools,
        structures,
        source,
        constants,
        states,
        imports,
        functions,
    })
}
