//! Releaseの単一プロセスで1系列を測る。標本ごとに状態を復元し、更新だけを計時する。
#[path = "measurement/cases.rs"]
mod cases;
use cases::{Bullets, FUEL, Items, NativeItems};
use gvm_bytecode::{Import, Limits, Type, Value};
use gvm_runtime::{Column, Host, Vm};
use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

struct Counting;
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

struct Run {
    path: String,
    filter: String,
    warm: usize,
    samples: usize,
}

#[derive(Default)]
struct Info {
    compile_ns: u128,
    prepare_ns: u128,
    bytes: usize,
    hash: u64,
    owned: usize,
    peak: usize,
    live: usize,
}

impl Run {
    fn enabled(&self, case: &str) -> bool {
        case.contains(&self.filter)
    }
    fn measure(
        &self,
        case: &str,
        n: usize,
        info: &Info,
        batch: usize,
        mut sample: impl FnMut() -> u128,
    ) {
        let mut times = Vec::with_capacity(self.samples);
        for index in 0..self.warm + self.samples {
            let allocations = ALLOCATIONS.load(Ordering::Relaxed);
            let ns = sample();
            assert_eq!(
                ALLOCATIONS.load(Ordering::Relaxed),
                allocations,
                "{case}: timed harness allocated"
            );
            if index >= self.warm {
                times.push(ns / batch as u128);
            }
        }
        times.sort_unstable();
        println!(
            "{{\"case\":\"{case}\",\"path\":\"{}\",\"count\":{n},\"live\":{},\"median_ns\":{},\"p95_ns\":{},\"p99_ns\":{},\"mean_ns\":{},\"warm\":{},\"samples\":{},\"calls_per_sample\":{batch},\"compile_ns\":{},\"prepare_ns\":{},\"bytecode_bytes\":{},\"bytecode_hash\":\"{:016x}\",\"owned\":{},\"peak\":{},\"allocations\":0}}",
            self.path,
            info.live,
            times[(times.len() - 1) / 2],
            times[(95 * times.len()).div_ceil(100) - 1],
            times[(99 * times.len()).div_ceil(100) - 1],
            times.iter().sum::<u128>() as f64 / times.len() as f64,
            self.warm,
            self.samples,
            info.compile_ns,
            info.prepare_ns,
            info.bytes,
            info.hash,
            info.owned,
            info.peak
        );
    }
    fn vm(&self, bytes: &[u8], info: &mut Info) -> Vm<'static> {
        let t = Instant::now();
        let vm = if self.path == "reference" {
            Vm::new_reference
        } else {
            Vm::new
        };
        let vm = vm(bytes, Limits::default()).unwrap();
        info.prepare_ns = t.elapsed().as_nanos();
        info.owned = vm.stats().owned_bytes;
        info.peak = vm.stats().peak_owned_bytes;
        vm
    }
    // 同じサンプルのループ指定だけを変え、計時区間と検算を共用する。
    fn compile_collection(&self, source: &str, live: usize) -> (Vec<u8>, Info) {
        if self.path == "parallel" {
            compile(&source.replace("foreach ", "parallel_for "), live)
        } else {
            compile(source, live)
        }
    }
    fn bullets(&self, dim: usize, n: usize) {
        let name = format!("{}-{}d", if n < 100 { "C3" } else { "C0" }, dim);
        if self.enabled(&name) == false {
            return;
        }
        let (bytes, mut info) = self.compile_collection(Bullets::source(dim), n);
        let mut native = Bullets::new(dim, n);
        if self.path == "native" {
            self.measure(&name, n, &info, 1, || {
                native.fill();
                let t = Instant::now();
                native.update();
                black_box(&native);
                t.elapsed().as_nanos()
            });
            return;
        }
        let mut vm = self.vm(&bytes, &mut info);
        let fill = vm
            .resolve_export("fill", &[Type::U32], Some(Type::Bool))
            .unwrap();
        let step = vm.resolve_export("step", &[Type::F32], None).unwrap();
        self.measure(&name, n, &info, 1, || {
            cases::fill(&mut vm, fill, n, Some(Type::Bool));
            let t = Instant::now();
            vm.call(step, &[Value::f32(0.001)], FUEL).unwrap();
            t.elapsed().as_nanos()
        });
        native.update();
        native.compare(&mut vm);
    }
    fn items(&self, case: Items) {
        let name = if case.removes() {
            format!(
                "C2-{}-{}-{}",
                case.pattern,
                case.rate,
                if case.cycle { "cycle" } else { "update" }
            )
        } else {
            format!("C1-{}", case.pattern)
        };
        if self.enabled(&name) == false {
            return;
        }
        let n = case.n;
        let mut native = NativeItems::new(n);
        native.fill(n);
        native.step(&case);
        let (bytes, mut info) = self.compile_collection(&case.source(), native.live());
        if self.path == "native" {
            self.measure(&name, n, &info, 1, || {
                native.fill(n);
                let t = Instant::now();
                native.step(&case);
                black_box(&native);
                t.elapsed().as_nanos()
            });
            return;
        }
        let mut vm = self.vm(&bytes, &mut info);
        let fill = vm.resolve_export("fill", &[Type::U32], None).unwrap();
        let step = vm.resolve_export("step", &[], None).unwrap();
        let refill = vm.resolve_export("refill", &[], None).unwrap();
        self.measure(&name, n, &info, 1, || {
            cases::fill(&mut vm, fill, n, None);
            let t = Instant::now();
            vm.call(step, &[], FUEL).unwrap();
            if case.cycle {
                vm.call(refill, &[], FUEL).unwrap();
            }
            t.elapsed().as_nanos()
        });
        native.compare(&mut vm);
    }
}

fn compile(source: &str, live: usize) -> (Vec<u8>, Info) {
    let t = Instant::now();
    let bytes = glang_compiler::compile(source, "measurement.glang").unwrap();
    let compile_ns = t.elapsed().as_nanos();
    let info = Info {
        compile_ns,
        live,
        bytes: bytes.len(),
        hash: bytes.iter().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
        }),
        ..Info::default()
    };
    // 旧版で作ったバイト列を候補の再コンパイル結果と照合し、その同じ入力でVMを測る。
    let bytes = if let Some(dir) = std::env::var_os("GLANG_MEASURE_CORPUS") {
        let file = std::path::Path::new(&dir).join(format!("{:016x}.glbc", info.hash));
        if std::env::var_os("GLANG_MEASURE_CREATE_CORPUS").is_some() && file.exists() == false {
            std::fs::write(&file, &bytes).unwrap();
        }
        let original = std::fs::read(file).unwrap();
        assert_eq!(original, bytes);
        original
    } else {
        bytes
    };
    (bytes, info)
}

struct Echo {
    imports: Vec<Import>,
    calls: usize,
}
impl Host for Echo {
    fn imports(&self) -> &[Import] {
        &self.imports
    }
    fn call(&mut self, _: u16, args: &[Value]) -> Result<Option<Value>, u32> {
        self.calls += 1;
        Ok(Some(args[0]))
    }
}

fn host(run: &Run, output: Option<&String>) {
    let (bytes, mut info) = compile(include_str!("measurement/host.glang"), 0);
    if let Some(path) = output {
        std::fs::write(path, &bytes).unwrap();
    }
    if run.path != "batch" {
        return;
    }
    let mut host = Echo {
        imports: vec![Import {
            name: "echo".into(),
            version: 1,
            parameters: vec![Type::I32],
            result: Some(Type::I32),
        }],
        calls: 0,
    };
    let t = Instant::now();
    let mut vm = Vm::new_with_imports(&bytes, Limits::default(), &mut host).unwrap();
    info.prepare_ns = t.elapsed().as_nanos();
    info.owned = vm.stats().owned_bytes;
    info.peak = vm.stats().peak_owned_bytes;
    let mut expected_calls = 0;
    for (name, case, imports) in [
        ("scalar", "C3-scalar", 0),
        ("local", "C4-local", 0),
        ("once", "C4-once", 1),
        ("eight", "C4-eight", 8),
        ("view", "C4-view", 0),
    ] {
        if run.enabled(case) == false {
            continue;
        }
        let batch = 256;
        if name == "view" {
            run.measure(case, 0, &info, batch, || {
                let t = Instant::now();
                for _ in 0..batch {
                    let view = vm.inspect_pool("items").unwrap();
                    let Column::U32(v) = view.column("id", 0).unwrap() else {
                        panic!("column")
                    };
                    assert_eq!(black_box(v).len(), 0);
                }
                t.elapsed().as_nanos()
            });
        } else {
            let function = vm.resolve_export(name, &[], Some(Type::I32)).unwrap();
            let expected = Some(Value::i32(if name == "scalar" { 8 } else { 7 }));
            run.measure(case, 0, &info, batch, || {
                let t = Instant::now();
                for _ in 0..batch {
                    assert_eq!(vm.call(function, &[], FUEL).unwrap(), expected);
                }
                t.elapsed().as_nanos()
            });
            expected_calls += imports * batch * (run.warm + run.samples);
        }
    }
    drop(vm);
    assert_eq!(host.calls, expected_calls);
}

fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let run = Run {
        path: args.first().cloned().unwrap_or_else(|| "batch".into()),
        filter: args.get(1).cloned().unwrap_or_default(),
        warm: args.get(2).map_or(30, |s| s.parse().unwrap()),
        samples: args.get(3).map_or(100, |s| s.parse().unwrap()),
    };
    assert!(
        matches!(
            run.path.as_str(),
            "batch" | "parallel" | "reference" | "native"
        ) && run.samples > 0
    );
    if run.enabled("timer") {
        run.measure("timer", 0, &Info::default(), 1, || {
            Instant::now().elapsed().as_nanos()
        });
    }
    for dim in [2, 3] {
        for n in [0, 1, 63, 64, 65, 1000, 10000, 100000] {
            run.bullets(dim, n);
        }
    }
    for pattern in [
        "straight",
        "uniform",
        "alternate",
        "seeded",
        "short",
        "read",
    ] {
        run.items(Items {
            n: 2048,
            pattern,
            rate: 0,
            cycle: false,
        });
    }
    for pattern in ["cluster", "spread"] {
        for rate in [0, 1, 10, 50, 100] {
            for cycle in [false, true] {
                run.items(Items {
                    n: 2000,
                    pattern,
                    rate,
                    cycle,
                });
            }
        }
    }
    host(&run, args.get(4));
}
