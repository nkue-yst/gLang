glang_add_vm_fixtures()
set(fixtures "${GLANG_BINARY_DIRECTORY}/fixtures/$<CONFIG>")

add_executable(glang_gvm_header_test gvm_header_test.c)
set_target_properties(glang_gvm_header_test PROPERTIES C_STANDARD 11 LINKER_LANGUAGE CXX)
target_compile_options(glang_gvm_header_test PRIVATE /W4 /utf-8)
target_link_libraries(glang_gvm_header_test PRIVATE gVM::Runtime)
add_test(NAME glang_gvm_header_test COMMAND glang_gvm_header_test)

add_executable(glang_gvm_integration_test gvm_integration_test.cpp)
add_executable(glang_gvm_cpp_test gvm_cpp_test.cpp)
add_executable(glang_measure_host EXCLUDE_FROM_ALL measure_host.cpp)
add_executable(glang_vm_cpp_example ../samples/cpp/embedding.cpp)
foreach(target IN ITEMS glang_measure_host glang_gvm_integration_test glang_gvm_cpp_test glang_vm_cpp_example)
    target_compile_features(${target} PRIVATE cxx_std_23)
    target_compile_options(${target} PRIVATE /W4 /permissive- /utf-8 /Zc:__cplusplus)
    target_link_libraries(${target} PRIVATE gVM::Runtime)
    add_dependencies(${target} glang_vm_fixtures)
endforeach()
add_test(NAME glang_gvm_integration_test COMMAND glang_gvm_integration_test --test
    "${fixtures}/embedding.glbc" "${fixtures}/control.glbc" "${fixtures}/minimal.glbc")
add_test(NAME glang_gvm_parity_test COMMAND ${CMAKE_COMMAND}
    "-DRUST_HOST=${GLANG_RUST_OUTPUT}/examples/embedding_host.exe"
    "-DCPP_HOST=$<TARGET_FILE:glang_gvm_integration_test>"
    "-DRUNNER=${GLANG_RUST_OUTPUT}/gvm.exe"
    "-DMODULE=${fixtures}/embedding.glbc" "-DSCALAR_MODULE=${fixtures}/control.glbc"
    "-DVALUE_MODULE=${fixtures}/values.glbc"
    "-DBULLETS2D_MODULE=${fixtures}/bullets2d.glbc" "-DBULLETS3D_MODULE=${fixtures}/bullets3d.glbc"
    -P "${CMAKE_CURRENT_SOURCE_DIR}/compare_vm.cmake")
add_test(NAME glang_gvm_cpp_test COMMAND glang_gvm_cpp_test "${fixtures}/bindings.glbc" "${fixtures}/embedding.glbc" "${fixtures}/values.glbc")
add_test(NAME glang_vm_cpp_example COMMAND glang_vm_cpp_example "${fixtures}/embedding.glbc")
add_test(NAME glang_gvm_isolated_cli_test COMMAND ${CMAKE_COMMAND}
    "-DRUNNER=${GLANG_RUST_OUTPUT}/gvm.exe" "-DFIXTURES=${fixtures}"
    "-DDEPLOYMENT=${GLANG_BINARY_DIRECTORY}/isolated/$<CONFIG>"
    -P "${CMAKE_CURRENT_SOURCE_DIR}/isolated_cli.cmake")
set_tests_properties(glang_gvm_header_test glang_gvm_integration_test glang_gvm_parity_test
    glang_gvm_cpp_test glang_vm_cpp_example glang_gvm_isolated_cli_test PROPERTIES TIMEOUT 30 LABELS "vm;headless")
