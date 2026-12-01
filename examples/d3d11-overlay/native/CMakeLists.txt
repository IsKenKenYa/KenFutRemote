cmake_minimum_required(VERSION 3.20)
project(kfr_overlay LANGUAGES C)

add_library(kfr_overlay STATIC renderer.c)
target_compile_features(kfr_overlay PRIVATE c_std_11)
target_compile_definitions(kfr_overlay PRIVATE WIN32_LEAN_AND_MEAN COBJMACROS)
install(TARGETS kfr_overlay ARCHIVE DESTINATION lib)
