#!/bin/sh
set -eu

toolchain=1.100.1
target=x86_64-unknown-linux-musl
output=${1:-outputs/linux-release}
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"
mkdir -p "$output"
rustup target add "$target" --toolchain "$toolchain"
export CC_x86_64_unknown_linux_musl=${CC_x86_64_unknown_linux_musl:-musl-gcc}
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=${CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER:-musl-gcc}
cargo "+$toolchain" build --locked --release --target "$target" -p ctalk-server
binary=${CARGO_TARGET_DIR:-target}/$target/release/ctalk-server

program_headers=$(LC_ALL=C readelf -lW "$binary")
dynamic_section=$(LC_ALL=C readelf -dW "$binary")
symbol_versions=$(LC_ALL=C readelf -VW "$binary")
if printf '%s\n' "$program_headers" "$dynamic_section" "$symbol_versions" |
    grep -Eq 'INTERP|\(NEEDED\)|GLIBC_'; then
    printf '%s\n' 'Expected an ELF without a dynamic loader, shared libraries or GLIBC version references.' >&2
    exit 1
fi
install -m 0755 "$binary" "$output/ctalk-server"
"$output/ctalk-server" --version
