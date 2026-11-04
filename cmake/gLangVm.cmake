include_guard(GLOBAL)
set(GLANG_BINARY_DIRECTORY "${CMAKE_CURRENT_BINARY_DIR}")
find_program(GLANG_CARGO cargo HINTS "$ENV{USERPROFILE}/.cargo/bin" REQUIRED)

set(GLANG_RUST_TARGET x86_64-pc-windows-msvc)
set(GLANG_CARGO_DIRECTORY "${GLANG_BINARY_DIRECTORY}/cargo/$<CONFIG>")
set(GLANG_RUST_PROFILE "$<IF:$<CONFIG:Debug>,debug,release>")
set(GLANG_RUST_OUTPUT "${GLANG_CARGO_DIRECTORY}/${GLANG_RUST_TARGET}/${GLANG_RUST_PROFILE}")

# Cargo自身の依存追跡を使い、ソース追加やlockfile更新も取りこぼさない。
add_custom_target(glang_rust_runtime
    COMMAND "${GLANG_CARGO}" build -p gvm-runtime --lib --locked
        --target ${GLANG_RUST_TARGET} --target-dir "${GLANG_CARGO_DIRECTORY}"
        "$<$<NOT:$<CONFIG:Debug>>:--release>"
    BYPRODUCTS "${GLANG_RUST_OUTPUT}/gvm_runtime.lib"
    WORKING_DIRECTORY "${PROJECT_SOURCE_DIR}"
    COMMAND_EXPAND_LISTS VERBATIM
)
add_library(gvm_runtime STATIC IMPORTED GLOBAL)
add_library(gVM::Runtime ALIAS gvm_runtime)
set_target_properties(gvm_runtime PROPERTIES
    INTERFACE_INCLUDE_DIRECTORIES "${PROJECT_SOURCE_DIR}/language/runtime/include"
    INTERFACE_LINK_LIBRARIES "kernel32;ntdll;userenv;ws2_32;dbghelp"
)
foreach(config IN ITEMS Debug Release RelWithDebInfo MinSizeRel)
    string(TOUPPER "${config}" config_upper)
    if(config STREQUAL "Debug")
        set(profile debug)
    else()
        set(profile release)
    endif()
    set_property(TARGET gvm_runtime PROPERTY "IMPORTED_LOCATION_${config_upper}"
        "${GLANG_BINARY_DIRECTORY}/cargo/${config}/${GLANG_RUST_TARGET}/${profile}/gvm_runtime.lib")
endforeach()
add_dependencies(gvm_runtime glang_rust_runtime)

# コンパイラーと参照ホストは接続試験だけが使う。Runtimeのリンク要件に含めない。
function(glang_add_vm_fixtures)
    add_custom_target(glang_rust_tools
        COMMAND "${GLANG_CARGO}" build -p glang-compiler -p gvm-runner --bins --examples --locked
            --target ${GLANG_RUST_TARGET} --target-dir "${GLANG_CARGO_DIRECTORY}"
            "$<$<NOT:$<CONFIG:Debug>>:--release>"
        BYPRODUCTS "${GLANG_RUST_OUTPUT}/glangc.exe" "${GLANG_RUST_OUTPUT}/gvm.exe"
            "${GLANG_RUST_OUTPUT}/examples/embedding_host.exe"
        WORKING_DIRECTORY "${PROJECT_SOURCE_DIR}"
        COMMAND_EXPAND_LISTS VERBATIM
    )
    add_dependencies(glang_rust_tools glang_rust_runtime)
    set(fixtures "${GLANG_BINARY_DIRECTORY}/fixtures/$<CONFIG>")
    foreach(sample IN ITEMS embedding control minimal bindings values bullets2d bullets3d)
        add_custom_command(OUTPUT "${fixtures}/${sample}.glbc"
            COMMAND ${CMAKE_COMMAND} -E make_directory "${fixtures}"
            COMMAND "${GLANG_RUST_OUTPUT}/glangc.exe" "samples/language/${sample}.glang"
                -o "${fixtures}/${sample}.glbc"
            DEPENDS glang_rust_tools "${GLANG_RUST_OUTPUT}/glangc.exe"
                "${PROJECT_SOURCE_DIR}/samples/language/${sample}.glang"
            WORKING_DIRECTORY "${PROJECT_SOURCE_DIR}" VERBATIM
        )
    endforeach()
    add_custom_target(glang_vm_fixtures DEPENDS
        "${fixtures}/embedding.glbc" "${fixtures}/control.glbc" "${fixtures}/minimal.glbc" "${fixtures}/bindings.glbc"
        "${fixtures}/values.glbc" "${fixtures}/bullets2d.glbc" "${fixtures}/bullets3d.glbc")
    set_property(TARGET glang_vm_fixtures PROPERTY GLANG_FIXTURE_DIRECTORY "${fixtures}")
endfunction()
