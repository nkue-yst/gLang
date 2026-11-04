//! 固定容量のSoA列。boolは1 byte、数値とベクトル成分は4 bytesで保持する。

use gvm_bytecode::{Budget, Error, Structure, Type};

pub(crate) enum Column {
    Bool(Vec<u8>),
    Word(Vec<u32>),
}

impl Column {
    fn read(&self, index: usize) -> u32 {
        match self {
            Self::Bool(values) => u32::from(values[index]),
            Self::Word(values) => values[index],
        }
    }

    fn write(&mut self, index: usize, value: u32) {
        match self {
            Self::Bool(values) => values[index] = value as u8,
            Self::Word(values) => values[index] = value,
        }
    }
}

pub(crate) struct Pool {
    columns: Vec<Column>,
    removed: Vec<u64>,
    has_removed: bool,
    pub len: usize,
    pub capacity: usize,
}

impl Pool {
    pub fn memory(&self) -> (usize, usize) {
        let data = self
            .columns
            .iter()
            .map(|column| match column {
                Column::Bool(v) => v.capacity(),
                Column::Word(v) => v.capacity() * size_of::<u32>(),
            })
            .sum();
        (data, self.removed.capacity() * size_of::<u64>())
    }

    pub fn column(&self, index: usize, ty: Type) -> super::Column<'_> {
        match &self.columns[index] {
            Column::Bool(values) => super::Column::Bool(&values[..self.len]),
            Column::Word(values) => {
                let values = &values[..self.len];
                // i32/f32はu32と同じ幅・アラインメントで、読み取り専用の再解釈だけを行う。
                match ty {
                    Type::I32 => super::Column::I32(unsafe {
                        std::slice::from_raw_parts(values.as_ptr().cast(), values.len())
                    }),
                    Type::U32 => super::Column::U32(values),
                    Type::F32 => super::Column::F32(unsafe {
                        std::slice::from_raw_parts(values.as_ptr().cast(), values.len())
                    }),
                    _ => unreachable!("verified column type"),
                }
            }
        }
    }

    pub fn new(structure: &Structure, capacity: u32, budget: &mut Budget) -> Result<Self, Error> {
        let capacity = capacity as usize;
        let words = structure.fields.iter().map(|f| f.ty.words()).sum();
        let mut columns = budget.vector(words)?;
        for field in &structure.fields {
            for _ in 0..field.ty.words() {
                if field.ty == Type::Bool {
                    let mut values = budget.vector(capacity)?;
                    values.resize(capacity, 0u8);
                    columns.push(Column::Bool(values));
                } else {
                    let mut values = budget.vector(capacity)?;
                    values.resize(capacity, 0u32);
                    columns.push(Column::Word(values));
                }
            }
        }
        let mut removed = budget.vector(capacity.div_ceil(64))?;
        removed.resize(capacity.div_ceil(64), 0);
        Ok(Self {
            columns,
            removed,
            has_removed: false,
            len: 0,
            capacity,
        })
    }

    pub fn begin_iteration(&mut self) {
        self.removed[..self.len.div_ceil(64)].fill(0);
        self.has_removed = false;
    }

    pub fn remove(&mut self, index: usize) {
        self.removed[index / 64] |= 1u64 << (index % 64);
        self.has_removed = true;
    }

    pub fn compact(&mut self, fuel: &mut u64) -> Result<(), Error> {
        if self.has_removed == false {
            return Ok(());
        }
        let mut destination = 0;
        for source in 0..self.len {
            super::kernel::charge(fuel, 1)?;
            if self.removed[source / 64] & (1u64 << (source % 64)) != 0 {
                continue;
            }
            if source != destination {
                super::kernel::charge(fuel, self.columns.len() as u64)?;
                for column in &mut self.columns {
                    let value = column.read(source);
                    column.write(destination, value);
                }
            }
            destination += 1;
        }
        self.len = destination;
        Ok(())
    }

    pub fn read_word(&self, word: usize, index: usize) -> u32 {
        self.columns[word].read(index)
    }
    pub fn write_word(&mut self, word: usize, index: usize, value: u32) {
        self.columns[word].write(index, value);
    }

    pub fn check(&self, index: usize) -> Result<(), Error> {
        if index >= self.len {
            let mut error = Error::new("PoolOutOfBounds", "pool index is outside the live range");
            error.detail = index as u32;
            return Err(error);
        }
        Ok(())
    }

    pub fn read(&self, index: usize, destination: &mut [u32]) {
        for (column, word) in self.columns.iter().zip(destination) {
            *word = column.read(index);
        }
    }

    pub fn write(&mut self, index: usize, source: &[u32]) {
        for (column, word) in self.columns.iter_mut().zip(source) {
            column.write(index, *word);
        }
    }

    pub fn push(&mut self, source: &[u32]) -> bool {
        if self.len == self.capacity {
            return false;
        }
        // 全フィールドの書込みが済むまで、有効な個体数を増やさない。
        self.write(self.len, source);
        self.len += 1;
        true
    }
}
