#!/bin/sh
# Copies the speech library of a Linux build of the app into a folder: libtranscribe and the ggml
# libraries it links, by the names the loader looks for, and the CPU modules and the GPU's module of
# a build with the `gpu` feature, which libtranscribe loads from its own folder. Each copy is stripped, and its run path is $ORIGIN, which finds the
# others in the same folder.
#
# Usage: speech-libs.sh <app built by cargo> <folder>
# The library's folder is the one in the app's run path, where cockpit_desktop's build script puts
# it. The app itself is left as it is.
set -eu
app=${1:?the app built by cargo}
folder=${2:?the folder to copy the library to}

speech=
IFS=:
for dir in $(patchelf --print-rpath "$app"); do
    if [ -e "$dir/libtranscribe.so" ]; then
        speech=$dir
    fi
done
unset IFS
: "${speech:?$app has no run path to a folder with libtranscribe.so}"

mkdir -p "$folder"
# Copies the library $1 into the folder.
add() {
    cp -L "$1" "$folder/"
    strip --strip-unneeded "$folder/${1##*/}"
    # shellcheck disable=SC2016 # $ORIGIN is for the loader, not for the shell.
    patchelf --set-rpath '$ORIGIN' "$folder/${1##*/}"
}
for library in libtranscribe libggml libggml-base; do
    soname=$(readelf -d "$speech/$library.so" | sed -n 's/.*(SONAME).*\[\(.*\)\]/\1/p')
    add "$speech/${soname:?$library.so has no SONAME}"
done
for module in "$speech"/libggml-cpu*.so; do
    [ -e "$module" ] || { echo "no CPU module in $speech" >&2; exit 1; }
    add "$module"
done
# The GPU's module links the system's Vulkan loader, libvulkan.so.1, which GPU drivers bring.
# Without it the module does not load, and the model runs on the CPU.
if [ -e "$speech/libggml-vulkan.so" ]; then
    add "$speech/libggml-vulkan.so"
fi
