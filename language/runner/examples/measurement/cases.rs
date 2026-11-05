//! VM入力と照合用の列を同じseedで用意する。ネイティブ側にも各演算の検査を残す。
use gvm_bytecode::{Type, Value};
use gvm_runtime::{Column, Vm};

const SAMPLES: [&str; 2] = [
    include_str!("../../../../samples/language/bullets2d.glang"),
    include_str!("../../../../samples/language/bullets3d.glang"),
];
pub const FUEL: u64 = 100_000_000;

pub struct Bullets {
    position: Vec<Vec<f32>>,
    velocity: Vec<Vec<f32>>,
    radius: Vec<f32>,
    life: Vec<f32>,
}

fn checked(value: f32) -> f32 {
    assert!(value.is_finite());
    value
}

impl Bullets {
    pub fn source(dim: usize) -> &'static str {
        SAMPLES[dim - 2]
    }
    pub fn new(dim: usize, n: usize) -> Self {
        let mut result = Self {
            position: vec![vec![0.; n]; dim],
            velocity: vec![vec![0.; n]; dim],
            radius: vec![0.; n],
            life: vec![0.; n],
        };
        result.fill();
        result
    }
    pub fn fill(&mut self) {
        for i in 0..self.radius.len() {
            for d in 0..self.position.len() {
                self.position[d][i] = [i as f32, 0., 1.][d];
                self.velocity[d][i] = [2., 1., -1.][d];
            }
            self.radius[i] = 0.5;
            self.life[i] = (i % 4) as f32 + 1.;
        }
    }
    pub fn update(&mut self) {
        let dt = std::hint::black_box(0.001);
        for i in 0..self.life.len() {
            for (p, v) in self.position.iter_mut().zip(&self.velocity) {
                p[i] = checked(p[i] + checked(v[i] * dt));
            }
            self.life[i] = checked(self.life[i] - dt);
            assert!(self.life[i] > 0.);
            let y = self.position[1][i];
            if y != 0. && checked(self.radius[i] / y) > 1. {
                self.radius[i] = 0.25;
            }
        }
    }
    pub fn compare(&self, vm: &mut Vm<'_>) {
        let view = vm.inspect_pool("bullets").unwrap();
        assert_eq!(view.len(), self.life.len());
        for (name, columns) in [
            ("position", self.position.as_slice()),
            ("velocity", &self.velocity),
            ("radius", std::slice::from_ref(&self.radius)),
            ("life", std::slice::from_ref(&self.life)),
        ] {
            for (d, expected) in columns.iter().enumerate() {
                let Column::F32(actual) = view.column(name, d as u32).unwrap() else {
                    panic!("column type")
                };
                assert!(
                    actual
                        .iter()
                        .zip(expected)
                        .all(|(a, b)| a.to_bits() == b.to_bits())
                );
            }
        }
    }
}

pub struct Items {
    pub n: usize,
    pub pattern: &'static str,
    pub rate: usize,
    pub cycle: bool,
}

impl Items {
    pub fn source(&self) -> String {
        let predicate = match self.pattern {
            "straight" => "true".into(),
            "uniform" => "b.id < 100000".into(),
            "alternate" => "b.id % 2 == 0".into(),
            "seeded" => "b.mark".into(),
            "short" => "b.id == 0 || 100 / b.id > 0".into(),
            "read" => "b.value < 0.0".into(),
            "cluster" => format!("b.id < {}", self.n * self.rate / 100),
            "spread" => format!("b.id % 100 < {}", self.rate),
            _ => unreachable!(),
        };
        let action = if self.removes() {
            "remove b;"
        } else {
            "b.value = b.value + 0.5;"
        };
        let body = if self.pattern == "straight" {
            action.to_owned()
        } else {
            format!("if {predicate} {{ {action} }}")
        };
        format!("struct Item {{ id: u32; value: f32; mark: bool; }}
state items: pool<Item> = pool({});
fn add(i: u32) {{ if items.push(Item {{ id: i, value: f32(i), mark: (i * 7919 + 173) % 997 < 499 }}) == false {{ trap(1); }} }}
export fn fill(n: u32) {{ items.clear(); let mut i: u32 = 0; while i < n {{ add(i); i = i + 1; }} }}
export fn step() {{ foreach b in items {{ {body} }} }}
export fn refill() {{ let mut i: u32 = {}; while items.len() < {} {{ add(i); i = i + 1; }} }}
export fn main() -> i32 {{ return 0; }}", self.n, self.n, self.n)
    }
    pub fn removes(&self) -> bool {
        matches!(self.pattern, "cluster" | "spread")
    }
    fn selected(&self, id: u32, mark: bool, value: f32) -> bool {
        match self.pattern {
            "straight" => true,
            "uniform" => id < 100000,
            "alternate" => id % 2 == 0,
            "seeded" => mark,
            "short" => id == 0 || 100 / id > 0,
            "read" => value < 0.0,
            "cluster" => (id as usize) < self.n * self.rate / 100,
            "spread" => (id as usize) % 100 < self.rate,
            _ => unreachable!(),
        }
    }
}

// stable compactionを同じ列配置・順序で実行し、補充のIDも全列で照合する。
pub struct NativeItems {
    ids: Vec<u32>,
    values: Vec<f32>,
    marks: Vec<u8>,
}

impl NativeItems {
    pub fn new(n: usize) -> Self {
        Self {
            ids: Vec::with_capacity(n),
            values: Vec::with_capacity(n),
            marks: Vec::with_capacity(n),
        }
    }
    fn add(&mut self, id: u32) {
        self.ids.push(id);
        self.values.push(id as f32);
        let seed = id
            .checked_mul(7919)
            .and_then(|n| n.checked_add(173))
            .unwrap();
        self.marks.push(u8::from(seed % 997 < 499));
    }
    pub fn fill(&mut self, n: usize) {
        self.ids.clear();
        self.values.clear();
        self.marks.clear();
        for i in 0..n {
            self.add(i as u32);
        }
    }
    pub fn step(&mut self, case: &Items) {
        let mut live = 0;
        for i in 0..self.ids.len() {
            let selected = case.selected(self.ids[i], self.marks[i] != 0, self.values[i]);
            if selected && case.removes() {
                continue;
            }
            self.ids[live] = self.ids[i];
            self.values[live] = if selected {
                checked(self.values[i] + 0.5)
            } else {
                self.values[i]
            };
            self.marks[live] = self.marks[i];
            live += 1;
        }
        self.ids.truncate(live);
        self.values.truncate(live);
        self.marks.truncate(live);
        if case.cycle {
            for id in case.n..2 * case.n - live {
                self.add(id as u32);
            }
        }
    }
    pub fn live(&self) -> usize {
        self.ids.len()
    }
    pub fn compare(&self, vm: &mut Vm<'_>) {
        let view = vm.inspect_pool("items").unwrap();
        assert_eq!(view.len(), self.ids.len());
        let Column::U32(ids) = view.column("id", 0).unwrap() else {
            panic!("id")
        };
        let Column::Bool(marks) = view.column("mark", 0).unwrap() else {
            panic!("mark")
        };
        let Column::F32(values) = view.column("value", 0).unwrap() else {
            panic!("value")
        };
        assert_eq!(ids, self.ids);
        assert_eq!(marks, self.marks);
        assert!(
            values
                .iter()
                .zip(&self.values)
                .all(|(a, b)| a.to_bits() == b.to_bits())
        );
    }
}

pub fn fill(vm: &mut Vm<'_>, export: gvm_runtime::Export, n: usize, result: Option<Type>) {
    assert_eq!(
        vm.call(export, &[Value::u32(n as u32)], FUEL).unwrap(),
        result.map(|_| Value::bool(true))
    );
}
