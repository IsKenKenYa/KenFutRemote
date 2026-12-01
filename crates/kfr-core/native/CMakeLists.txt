# SPDX-License-Identifier: AGPL-3.0-only
cmake_minimum_required(VERSION 3.18)
project(kfr_stream LANGUAGES C CXX)

if(APPLE)
    enable_language(OBJCXX)
endif()

set(KFR_STREAM_SOURCES "src/kfr_stream_stub.c" CACHE STRING
    "Semicolon-separated native bridge sources implementing kfr_stream.h")
set(KFR_MOONLIGHT_COMMON_C_DIR "" CACHE PATH
    "Path to a moonlight-common-c checkout with its submodules")

add_library(kfr_stream STATIC ${KFR_STREAM_SOURCES})
target_include_directories(kfr_stream PUBLIC "${CMAKE_CURRENT_SOURCE_DIR}/include")
target_compile_features(kfr_stream PRIVATE c_std_99)

if(KFR_MOONLIGHT_COMMON_C_DIR)
    add_subdirectory("${KFR_MOONLIGHT_COMMON_C_DIR}" moonlight-common-c EXCLUDE_FROM_ALL)
    target_link_libraries(kfr_stream PRIVATE moonlight-common-c)
endif()

if(WIN32)
    target_link_libraries(kfr_stream PRIVATE d3d11 dxgi)
elseif(APPLE)
    find_library(KFR_METAL_FRAMEWORK Metal REQUIRED)
    find_library(KFR_QUARTZCORE_FRAMEWORK QuartzCore REQUIRED)
    target_link_libraries(kfr_stream PRIVATE "${KFR_METAL_FRAMEWORK}" "${KFR_QUARTZCORE_FRAMEWORK}")
endif()
