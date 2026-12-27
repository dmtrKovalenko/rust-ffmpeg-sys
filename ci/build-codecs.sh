#!/usr/bin/env bash
# Compiles static x264 and x265 for the prebuilt archives.
# usage: build-codecs.sh <prefix> [x264] [x265]
#
# On Windows run it in an MSYS2 shell with the MSVC tools (cl, lib) in PATH.
set -euo pipefail

X264_REV=b35605ace3ddf7c1a5d67a2eb553f034aef41d55 # stable, 0.165.3222
X265_VERSION=4.4
X265_SHA256=b33b181351b004994cc02a92b4d24f389c2d666caf5edb8a96a43422e0989aee

mkdir -p "$1"
prefix="$(cd "$1" && pwd)"
shift
jobs="$(getconf _NPROCESSORS_ONLN 2>/dev/null || nproc)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$prefix/lib/pkgconfig" "$prefix/include"

case "$(uname -s)" in
  MINGW* | MSYS* | CYGWIN*) os=windows ;;
  Darwin) os=macos ;;
  *) os=linux ;;
esac
# cl does not know the paths of MSYS2
if [ "$os" = windows ]; then prefix="$(cygpath -m "$prefix")"; fi

build_x264() {
  local src="$work/x264"
  git init -q "$src"
  git -C "$src" fetch -q --depth 1 https://code.videolan.org/videolan/x264.git "$X264_REV"
  git -C "$src" -c core.autocrlf=false checkout -q FETCH_HEAD
  local args=(--prefix="$prefix" --enable-static --enable-pic --disable-cli --disable-opencl)
  (
    cd "$src"
    if [ "$os" = windows ]; then
      # -MD: the C runtime Rust links by default
      CC=cl ./configure "${args[@]}" --extra-cflags=-MD
    else
      ./configure "${args[@]}"
    fi
    make -j"$jobs"
    make install-lib-static
  )
}

# A shared x265 of a distribution encodes 8, 10 and 12 bit, so the static one has to as well.
# Same steps as build/linux/multilib.sh and build/vc17-x86_64/multilib.bat of x265.
build_x265() {
  local archive="$work/x265.tar.gz" src="$work/x265" lib
  curl -fsSL --retry 3 -o "$archive" \
    "https://github.com/Multicorewareinc/x265/releases/download/$X265_VERSION/x265_$X265_VERSION.tar.gz"
  echo "$X265_SHA256  $archive" | if command -v sha256sum >/dev/null; then sha256sum -c -; else shasum -a 256 -c -; fi
  mkdir "$src"
  tar -xzf "$archive" -C "$src" --strip-components 1

  local common=(
    -DCMAKE_BUILD_TYPE=Release -DENABLE_SHARED=OFF -DENABLE_CLI=OFF -DENABLE_PIC=ON
    -DENABLE_LIBNUMA=OFF
  )
  if [ "$os" = windows ]; then
    common+=(-G Ninja -DCMAKE_C_COMPILER=cl -DCMAKE_CXX_COMPILER=cl)
    lib=x265-static.lib
    # The vectorized algorithms of the MSVC standard library call helpers that its older versions
    # don't have (__std_max_element_4i).
    export CXXFLAGS="-D_USE_STD_VECTOR_ALGORITHMS=0"
  else
    lib=libx265.a
  fi
  # GCC of Ubuntu 22.04 does not compile the SVE2 code
  if [ "$os" = linux ] && [ "$(uname -m)" = aarch64 ]; then common+=(-DENABLE_SVE2=OFF); fi

  local high=(-DHIGH_BIT_DEPTH=ON -DEXPORT_C_API=OFF)
  cmake -S "$src/source" -B "$work/10" "${common[@]}" "${high[@]}"
  cmake --build "$work/10" --parallel "$jobs"
  cmake -S "$src/source" -B "$work/12" "${common[@]}" "${high[@]}" -DMAIN12=ON
  cmake --build "$work/12" --parallel "$jobs"
  # LINKED_* only count with EXTRA_LIB; a static library doesn't link it, so the names don't matter
  cmake -S "$src/source" -B "$work/8" "${common[@]}" \
    -DEXTRA_LIB="x265_main10;x265_main12" -DLINKED_10BIT=ON -DLINKED_12BIT=ON
  cmake --build "$work/8" --parallel "$jobs"

  # The three builds have objects with the same names, merge archives and not object files.
  case "$os" in
    windows)
      (cd "$work" && MSYS2_ARG_CONV_EXCL='*' lib /NOLOGO /IGNORE:4006 /IGNORE:4221 \
        /OUT:x265.lib "8\\$lib" "10\\$lib" "12\\$lib")
      cp "$work/x265.lib" "$prefix/lib/"
      ;;
    macos) libtool -static -o "$prefix/lib/libx265.a" "$work/8/$lib" "$work/10/$lib" "$work/12/$lib" ;;
    linux)
      (cd "$work" && printf 'CREATE x265.a\nADDLIB 8/%s\nADDLIB 10/%s\nADDLIB 12/%s\nSAVE\nEND\n' \
        "$lib" "$lib" "$lib" | ar -M)
      cp "$work/x265.a" "$prefix/lib/libx265.a"
      ;;
  esac
  cp "$src/source/x265.h" "$work/8/x265_config.h" "$prefix/include/"

  # x265 is C++, FFmpeg links with the C compiler
  local runtime=
  case "$os" in
    macos) runtime="-lc++" ;;
    linux) runtime="-lstdc++ -lm -lpthread -ldl" ;;
    windows) runtime="-ladvapi32" ;; # the registry, MSVC adds the C++ runtime itself
  esac
  cat >"$prefix/lib/pkgconfig/x265.pc" <<EOF
prefix=$prefix
libdir=\${prefix}/lib
includedir=\${prefix}/include

Name: x265
Description: H.265/HEVC video encoder
Version: $X265_VERSION
Libs: -L\${libdir} -lx265 $runtime
Cflags: -I\${includedir}
EOF
}

for codec in "$@"; do
  case "$codec" in
    x264) build_x264 ;;
    x265) build_x265 ;;
    *) echo "unknown codec $codec" >&2 && exit 1 ;;
  esac
done
ls -l "$prefix/lib"
