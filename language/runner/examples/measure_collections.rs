//! Releaseで実行する描画なし計測。時間は性能保証ではなく、比較条件とともに記録する。
use gvm_bytecode::{Limits, Type, Value};
use gvm_runtime::{Column, Vm};
use std::time::Instant;

fn main() {
    for (dimensions, source) in [
        (2, include_str!("../../../samples/language/bullets2d.glang")),
        (3, include_str!("../../../samples/language/bullets3d.glang")),
    ] {
        let bytes = glang_compiler::compile(source, "measurement.glang").unwrap();
        let mut reference = None;
        for width in [1, 64] {
            let create = if width == 1 {
                Vm::new_reference
            } else {
                Vm::new
            };
            let prepared = Instant::now();
            let mut vm = create(&bytes, Limits::default()).unwrap();
            let prepare_us = prepared.elapsed().as_micros();
            let fill = vm
                .resolve_export("fill", &[Type::U32], Some(Type::Bool))
                .unwrap();
            let step = vm.resolve_export("step", &[Type::F32], None).unwrap();
            vm.call(fill, &[Value::u32(100_000)], 100_000_000).unwrap();
            let updated = Instant::now();
            for _ in 0..30 {
                vm.call(step, &[Value::f32(0.001)], 100_000_000).unwrap();
            }
            let update_us = updated.elapsed().as_micros();
            let stats = vm.stats();
            let view = vm.inspect_pool("bullets").unwrap();
            assert_eq!(view.len(), 100_000);
            let mut checksum = 0xcbf29ce484222325u64;
            for field in ["position", "velocity", "radius", "life"] {
                let components = if field == "position" || field == "velocity" {
                    dimensions
                } else {
                    1
                };
                for component in 0..components {
                    let Column::F32(values) = view.column(field, component).unwrap() else {
                        unreachable!()
                    };
                    for value in values {
                        checksum =
                            (checksum ^ u64::from(value.to_bits())).wrapping_mul(0x100000001b3);
                    }
                }
            }
            if let Some(expected) = reference {
                assert_eq!(checksum, expected);
            }
            reference = Some(checksum);
            println!(
                "dimensions={dimensions} width={width} count=100000 updates=30 prepare_us={prepare_us} update_us={update_us} checksum={checksum:016x} owned={} peak={} memory={:?}",
                stats.owned_bytes, stats.peak_owned_bytes, stats.memory
            );
        }
    }
}
