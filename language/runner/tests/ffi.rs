use gvm_runtime::ffi::*;
use std::ptr;

fn diagnostic() -> GvmDiagnostic {
    GvmDiagnostic::from_error(None)
}

#[test]
fn c_views_block_mutation_and_reject_stale_foreign_or_invalid_access() {
    let bytes = glang_compiler::compile(
        include_str!("../../../samples/language/values.glang"),
        "values.glang",
    )
    .unwrap();
    unsafe {
        let vm = create(&bytes, &[]);
        let other = create(&bytes, &[]);
        let seed = resolve(vm, "seed_view", &[], 4);
        let mut result = value(4, 0);
        let mut error = diagnostic();
        assert_eq!(
            gvm_call(vm, seed, ptr::null(), 0, 1000, &mut result, &mut error),
            OK
        );
        let mut view = GvmPoolView::default();
        let mut info = GvmPoolInfo::default();
        assert_eq!(
            gvm_inspect_pool(
                vm,
                b"particles".as_ptr(),
                9,
                &mut view,
                &mut info,
                &mut error
            ),
            OK
        );
        assert_eq!((info.length, info.capacity), (1, 2));
        let mut state = 0;
        assert_eq!(gvm_get_state(vm, &mut state), OK);
        assert_eq!(state, 3);
        let mut column = GvmColumn {
            ty: 99,
            stride: 99,
            data: ptr::null(),
            length: 99,
        };
        assert_eq!(
            gvm_get_pool_column(
                vm,
                view,
                b"position".as_ptr(),
                8,
                2,
                &mut column,
                &mut error
            ),
            OK
        );
        assert_eq!((column.ty, column.stride, column.length), (3, 4, 1));
        assert_eq!(*(column.data as *const f32), 3.0);
        let pointer = column.data;
        assert_eq!(
            gvm_get_pool_column(
                vm,
                view,
                b"position".as_ptr(),
                8,
                3,
                &mut column,
                &mut error
            ),
            ERROR
        );
        assert_eq!(column.data, pointer);
        assert_eq!(
            gvm_get_pool_column(vm, view, b"active".as_ptr(), 6, 0, &mut column, &mut error),
            OK
        );
        assert_eq!((column.ty, column.stride), (0, 1));
        assert_eq!(*(column.data as *const u8), 1);
        assert_eq!(
            gvm_call(vm, seed, ptr::null(), 0, 1000, &mut result, &mut error),
            BUSY
        );
        assert_eq!(gvm_reset(vm, &mut error), BUSY);
        assert_eq!(gvm_destroy(vm), BUSY);
        let mut duplicate = GvmPoolView::default();
        assert_eq!(
            gvm_inspect_pool(
                vm,
                b"particles".as_ptr(),
                9,
                &mut duplicate,
                &mut info,
                &mut error
            ),
            BUSY
        );
        assert_eq!(gvm_release_view(other, view, &mut error), ERROR);
        let raw = vm as usize;
        assert_eq!(
            std::thread::spawn(move || gvm_release_view(raw as *mut Gvm, view, ptr::null_mut()))
                .join()
                .unwrap(),
            WRONG_THREAD
        );
        assert_eq!(gvm_release_view(vm, view, &mut error), OK);
        assert_eq!(gvm_release_view(vm, view, &mut error), ERROR);
        assert_eq!(
            gvm_get_pool_column(
                vm,
                view,
                b"position".as_ptr(),
                8,
                0,
                &mut column,
                &mut error
            ),
            ERROR
        );
        assert_eq!(
            gvm_inspect_pool(
                vm,
                b"particles".as_ptr(),
                9,
                &mut duplicate,
                &mut info,
                &mut error
            ),
            OK
        );
        assert_ne!(view.generation, duplicate.generation);
        assert_eq!(gvm_release_view(vm, view, &mut error), ERROR);
        assert_eq!(gvm_release_view(vm, duplicate, &mut error), OK);
        assert_eq!(gvm_reset(vm, &mut error), OK);
        assert_eq!(
            gvm_inspect_pool(
                vm,
                b"particles".as_ptr(),
                9,
                &mut view,
                &mut info,
                &mut error
            ),
            OK
        );
        assert_eq!(info.length, 0);
        assert_eq!(gvm_release_view(vm, view, &mut error), OK);
        assert_eq!(gvm_destroy(vm), OK);
        assert_eq!(gvm_destroy(other), OK);
    }
}

#[test]
fn c_abi_vectors_preserve_components_and_reject_bad_host_values() {
    unsafe extern "C" fn echo(
        data: *mut std::ffi::c_void,
        input: *const GvmValue,
        _: usize,
        output: *mut GvmValue,
    ) -> u32 {
        unsafe {
            output.write(*input);
            if *(data as *const bool) {
                (*output).words[2] = f32::INFINITY.to_bits();
            }
        }
        0
    }
    let bytes = glang_compiler::compile(
        "import fn echo(v: vec3) -> vec3; export fn run(v: vec3) -> vec3 { return echo(v); }
         export fn two(v: vec2) -> vec2 { return v; }",
        "vector-ffi.glang",
    )
    .unwrap();
    let mut fail = false;
    let import = GvmImport {
        name: b"echo".as_ptr(),
        name_length: 4,
        version: 1,
        parameters: [6].as_ptr(),
        parameter_count: 1,
        result_type: 6,
        callback: Some(echo),
        user_data: ptr::from_mut(&mut fail).cast(),
    };
    unsafe {
        let vm = create(&bytes, &[import]);
        let run = resolve(vm, "run", &[6], 6);
        let two = resolve(vm, "two", &[5], 5);
        let input = GvmValue {
            ty: 6,
            words: [1.0f32.to_bits(), 2.0f32.to_bits(), 3.0f32.to_bits()],
        };
        let mut output = value(4, 0);
        let mut error = diagnostic();
        assert_eq!(
            gvm_call(vm, run, &input, 1, 100, &mut output, &mut error),
            OK
        );
        assert_eq!(output, input);
        let bad = GvmValue {
            ty: 5,
            words: input.words,
        };
        assert_eq!(
            gvm_call(vm, two, &bad, 1, 100, &mut output, &mut error),
            INVALID_ARGUMENT
        );
        assert_eq!(output, input);
        // callbackの返値も全成分を検査し、公開出力は失敗前の値を保つ。
        fail = true;
        assert_eq!(
            gvm_call(vm, run, &input, 1, 100, &mut output, &mut error),
            ERROR
        );
        assert_eq!(&error.code[..17], b"InvalidHostResult");
        assert_eq!(output, input);
        assert!(fail);
        assert_eq!(gvm_reset(vm, &mut error), OK);
        assert_eq!(gvm_destroy(vm), OK);
    }
}
fn value(ty: u32, bits: u32) -> GvmValue {
    GvmValue {
        ty,
        words: [bits, 0, 0],
    }
}

unsafe fn create(bytes: &[u8], imports: &[GvmImport]) -> *mut Gvm {
    let mut pointer = ptr::null_mut();
    assert_eq!(
        unsafe {
            gvm_create(
                1,
                bytes.as_ptr(),
                bytes.len(),
                gvm_default_limits(),
                imports.as_ptr(),
                imports.len(),
                &mut pointer,
                ptr::null_mut(),
            )
        },
        OK
    );
    pointer
}

unsafe fn resolve(pointer: *mut Gvm, name: &str, parameters: &[u32], result: u32) -> GvmExport {
    let mut function = GvmExport {
        instance: 0,
        function: 0,
        reserved: 0,
    };
    assert_eq!(
        unsafe {
            gvm_resolve_export(
                pointer,
                name.as_ptr(),
                name.len(),
                parameters.as_ptr(),
                parameters.len(),
                result,
                &mut function,
                ptr::null_mut(),
            )
        },
        OK
    );
    function
}

#[test]
fn c_abi_validates_values_handles_threads_and_name_buffers() {
    let bytes = glang_compiler::compile(
        "state n: i32 = 1; export fn step(x: i32) -> i32 { n = n + x; return n; }",
        "ffi.glang",
    )
    .unwrap();
    unsafe {
        let vm = create(&bytes, &[]);
        let other = create(&bytes, &[]);
        let export = resolve(vm, "step", &[1], 1);
        let mut output = value(4, 0);
        let mut error = diagnostic();
        assert_eq!(
            gvm_call(vm, export, &value(1, 2), 1, 100, &mut output, &mut error),
            OK
        );
        assert_eq!(output, value(1, 3));
        assert_eq!(
            gvm_call(other, export, &value(1, 2), 1, 100, &mut output, &mut error),
            ERROR
        );
        assert_eq!(
            gvm_call(vm, export, ptr::null(), 1, 100, &mut output, &mut error),
            INVALID_ARGUMENT
        );
        let bad = GvmValue {
            ty: 1,
            words: [2, 1, 0],
        };
        assert_eq!(
            gvm_call(vm, export, &bad, 1, 100, &mut output, &mut error),
            INVALID_ARGUMENT
        );
        assert_eq!(
            gvm_call(vm, export, &value(1, 2), 1, 0, &mut output, &mut error),
            ERROR
        );
        let raw = vm as usize;
        assert_eq!(
            std::thread::spawn(move || {
                let mut state = 0;
                gvm_get_state(raw as *mut Gvm, &mut state)
            })
            .join()
            .unwrap(),
            WRONG_THREAD
        );

        let mut required = 0;
        assert_eq!(
            gvm_copy_source_name(vm, ptr::null_mut(), 0, &mut required),
            BUFFER_TOO_SMALL
        );
        assert_eq!(required, 10);
        let mut buffer = [0xaau8; 12];
        assert_eq!(
            gvm_copy_source_name(vm, buffer.as_mut_ptr(), 3, &mut required),
            BUFFER_TOO_SMALL
        );
        assert_eq!(buffer, [0xaa; 12]);
        assert_eq!(
            gvm_copy_source_name(vm, buffer.as_mut_ptr(), buffer.len(), &mut required),
            OK
        );
        assert_eq!(&buffer[..10], b"ffi.glang\0");
        assert_eq!(gvm_reset(vm, &mut error), OK);
        assert_eq!(
            gvm_call(vm, export, &value(1, 2), 1, 100, &mut output, &mut error),
            OK
        );
        assert_eq!(output, value(1, 3));
        assert_eq!(gvm_destroy(vm), OK);
        assert_eq!(gvm_destroy(other), OK);
    }
}

#[test]
fn c_callback_reentry_is_rejected_and_fault_can_be_reset() {
    struct Context {
        vm: *mut Gvm,
        calls: u32,
        fail: bool,
    }
    unsafe extern "C" fn callback(
        data: *mut std::ffi::c_void,
        _: *const GvmValue,
        _: usize,
        output: *mut GvmValue,
    ) -> u32 {
        let context = unsafe { &mut *(data as *mut Context) };
        context.calls += 1;
        assert_eq!(unsafe { gvm_reset(context.vm, ptr::null_mut()) }, BUSY);
        assert_eq!(unsafe { gvm_destroy(context.vm) }, BUSY);
        unsafe {
            output.write(value(4, 0));
        }
        if context.fail { 42 } else { 0 }
    }
    let bytes = glang_compiler::compile(
        "import fn notify(); export fn run() { notify(); }",
        "callback.glang",
    )
    .unwrap();
    let mut context = Context {
        vm: ptr::null_mut(),
        calls: 0,
        fail: true,
    };
    let binding = GvmImport {
        name: b"notify".as_ptr(),
        name_length: 6,
        version: 1,
        parameters: ptr::null(),
        parameter_count: 0,
        result_type: 4,
        callback: Some(callback),
        user_data: (&mut context as *mut Context).cast(),
    };
    unsafe {
        context.vm = create(&bytes, &[binding]);
        let run = resolve(context.vm, "run", &[], 4);
        let mut output = value(4, 0);
        let mut error = diagnostic();
        assert_eq!(
            gvm_call(
                context.vm,
                run,
                ptr::null(),
                0,
                100,
                &mut output,
                &mut error
            ),
            ERROR
        );
        assert_eq!(&error.code[..12], b"HostFailure\0");
        assert_eq!(error.detail, 42);
        let mut state = 0;
        assert_eq!(gvm_get_state(context.vm, &mut state), OK);
        assert_eq!(state, 2);
        assert_eq!(gvm_get_diagnostic(context.vm, &mut error), OK);
        assert_eq!(error.present, 1);
        assert_eq!(gvm_reset(context.vm, &mut error), OK);
        context.fail = false;
        assert_eq!(
            gvm_call(
                context.vm,
                run,
                ptr::null(),
                0,
                100,
                &mut output,
                &mut error
            ),
            OK
        );
        assert_eq!(context.calls, 2);
        assert_eq!(gvm_destroy(context.vm), OK);
    }
}

#[test]
fn c_abi_accounting_and_version_rejection_happen_before_execution() {
    let bytes =
        glang_compiler::compile("export fn run(x: i32) -> i32 { return x; }", "limits.glang")
            .unwrap();
    unsafe {
        let vm = create(&bytes, &[]);
        let mut stats = GvmStats::default();
        assert_eq!(gvm_get_stats(vm, &mut stats), OK);
        assert!(stats.peak_owned_bytes >= stats.owned_bytes);
        assert_eq!(gvm_destroy(vm), OK);
        let mut output = ptr::null_mut();
        let mut limits = gvm_default_limits();
        limits.max_owned_bytes = stats.peak_owned_bytes;
        assert_eq!(
            gvm_create(
                1,
                bytes.as_ptr(),
                bytes.len(),
                limits,
                ptr::null(),
                0,
                &mut output,
                ptr::null_mut()
            ),
            OK
        );
        assert_eq!(gvm_destroy(output), OK);
        limits.max_owned_bytes = stats.owned_bytes - 1;
        assert_ne!(
            gvm_create(
                1,
                bytes.as_ptr(),
                bytes.len(),
                limits,
                ptr::null(),
                0,
                &mut output,
                ptr::null_mut()
            ),
            OK
        );
        assert!(output.is_null());
        assert_eq!(
            gvm_create(
                2,
                bytes.as_ptr(),
                bytes.len(),
                gvm_default_limits(),
                ptr::null(),
                0,
                &mut output,
                ptr::null_mut()
            ),
            INVALID_ARGUMENT
        );
        let mut old = bytes.clone();
        old[6] = 1;
        let mut error = diagnostic();
        assert_eq!(
            gvm_create(
                1,
                old.as_ptr(),
                old.len(),
                gvm_default_limits(),
                ptr::null(),
                0,
                &mut output,
                &mut error
            ),
            ERROR
        );
        assert_eq!(&error.code[..18], b"UnsupportedVersion");
    }
}
