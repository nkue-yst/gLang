cmake_minimum_required(VERSION 3.22)
project(gLang VERSION 0.2.0 LANGUAGES C CXX)

if(NOT WIN32 OR NOT MSVC OR NOT CMAKE_SIZEOF_VOID_P EQUAL 8)
    message(FATAL_ERROR "gLang C ABI integration requires Windows x64 and MSVC")
endif()

# 単独利用とadd_subdirectoryで同じRuntimeを提供する。
set(CMAKE_MSVC_RUNTIME_LIBRARY MultiThreadedDLL)
if(CMAKE_SOURCE_DIR STREQUAL PROJECT_SOURCE_DIR)
    set(GLANG_STANDALONE ON)
else()
    set(GLANG_STANDALONE OFF)
endif()
option(GLANG_BUILD_TESTS "Build standalone VM tests and C++ example" ${GLANG_STANDALONE})
include(cmake/gLangVm.cmake)

if(GLANG_BUILD_TESTS)
    enable_testing()
    add_subdirectory(tests)
endif()
