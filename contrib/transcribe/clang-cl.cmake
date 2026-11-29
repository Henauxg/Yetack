# A CMAKE_PROJECT_INCLUDE for transcribe.cpp's build with clang-cl, the compiler of the Windows
# release (docs/releasing.md). ggml's MSVC branch gives two CPU modules their instructions through
# defines and /arch values, which clang-cl takes differently from Microsoft's compiler:
# - ggml-cpu-alderlake defines __AVXVNNI__ without -mavxvnni, and its sgemm.cpp does not compile;
# - ggml-cpu-sse42 gets /arch:SSE4.2, which clang-cl ignores, so the module has no SSE4.2 code.
#   With -msse4.2 its SSSE3 code compiles too, where clang takes a pointer passed to _mm_prefetch
#   for an error, which the second flag makes a warning.
# The hook adds the flags once the targets exist. Microsoft's compiler builds without it.
# llama.cpp #26187 and #33271 fix this in ggml: once transcribe.cpp has them, this file goes.
if(NOT COMMAND _yetack_clang_cl_flags)
  function(_yetack_clang_cl_flags)
    if(MSVC AND CMAKE_C_COMPILER_ID STREQUAL "Clang")
      if(TARGET ggml-cpu-alderlake)
        target_compile_options(ggml-cpu-alderlake PRIVATE -mavxvnni)
      endif()
      if(TARGET ggml-cpu-sse42)
        target_compile_options(ggml-cpu-sse42 PRIVATE -msse4.2 -Wno-error=incompatible-pointer-types)
      endif()
    endif()
  endfunction()
  # The hook runs at each project() call, before ggml's targets exist.
  cmake_language(DEFER DIRECTORY "${CMAKE_SOURCE_DIR}" CALL _yetack_clang_cl_flags)
endif()
