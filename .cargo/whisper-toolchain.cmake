# whisper-rs-sys (whisper.cpp) の CMake に読ませる設定。.cargo/config.toml の
# CMAKE_TOOLCHAIN_FILE_x86_64_pc_windows_msvc で渡す (cmake クレートだけが読む名前。CMake 自身は読まない)。
#
# Vulkan 版の ggml は、シェーダーを作る道具 (vulkan-shaders-gen) を ExternalProject の入れ子のビルドで作る。
# その場所は既定で <ビルドのフォルダ>/ggml/src/ggml-vulkan/vulkan-shaders-gen-prefix/src/vulkan-shaders-gen-build で、
# target\release\build\whisper-rs-sys\<hash>\out\build\ の下だとコンパイラーの試しのビルドのパスが 260 文字を超え、
# cl.exe が「コンパイラの生成したファイルを開けません」で失敗する。入れ子のビルドの場所を target\vkgen\<8 桁> に短くする。
#
# コンパイラーは指定しない (cmake クレートは、このファイルがあると CMAKE_C_COMPILER を渡さないが、
# PATH などをコンパイラーの環境にして CMake を起動するので、同じ cl.exe が見つかる)
string(REGEX MATCH "^(.*)/target/" _ltv_target "${CMAKE_BINARY_DIR}")
if(_ltv_target)
    string(SHA1 _ltv_hash "${CMAKE_BINARY_DIR}")
    string(SUBSTRING "${_ltv_hash}" 0 8 _ltv_hash)
    set_property(DIRECTORY PROPERTY EP_PREFIX "${CMAKE_MATCH_1}/target/vkgen/${_ltv_hash}")
endif()

# 同じく Vulkan 版: whisper.cpp (whisper-rs-sys 0.15.0) の ggml のシェーダーは rte.glsl を 2 回読むものがあり
# (copy_to_quant.comp の set_rows など)、Vulkan SDK 1.4.370 の glslc は「RoundingModeRTE を 2 回指定」として拒む。
# その版の .spv ができず、exe のリンクで set_rows_*_rte_data などが見つからなくなる。
# whisper-rs-sys が OUT_DIR に写した whisper.cpp の rte.glsl に、二重読み込みの防止を足す (元のソースは変えない)
set(_ltv_rte "${CMAKE_SOURCE_DIR}/ggml/src/ggml-vulkan/vulkan-shaders/rte.glsl")
if(EXISTS "${_ltv_rte}" AND CMAKE_SOURCE_DIR MATCHES "whisper-rs-sys")
    file(READ "${_ltv_rte}" _ltv_text)
    if(NOT _ltv_text MATCHES "LTV_RTE_GLSL")
        file(WRITE "${_ltv_rte}" "#ifndef LTV_RTE_GLSL\n#define LTV_RTE_GLSL\n${_ltv_text}\n#endif // LTV_RTE_GLSL\n")
    endif()
endif()
