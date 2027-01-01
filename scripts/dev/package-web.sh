#!/bin/bash
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/_common.sh"
require_nsh
umask 077

version=$(awk -F '"' '
    /^\[workspace\.package\][[:space:]]*$/ { package = 1; next }
    /^\[/ { package = 0 }
    package && /^[[:space:]]*version[[:space:]]*=/ { print $2; exit }
' Cargo.toml)
if [[ -z $version ]]; then
    printf 'Could not read workspace.package.version from Cargo.toml.\n' >&2
    exit 1
fi

if [[ $OSTYPE == darwin* && ( -z ${CC_wasm32_unknown_unknown:-} || -z ${AR_wasm32_unknown_unknown:-} ) ]]; then
    brew_llvm=$(brew --prefix llvm 2>/dev/null) || brew_llvm=
    for bin in "${brew_llvm:+$brew_llvm/bin}" /opt/homebrew/opt/llvm/bin /usr/local/opt/llvm/bin; do
        [[ -n $bin && -x $bin/clang && -x $bin/llvm-ar ]] || continue
        export CC_wasm32_unknown_unknown="${CC_wasm32_unknown_unknown:-$bin/clang}"
        export AR_wasm32_unknown_unknown="${AR_wasm32_unknown_unknown:-$bin/llvm-ar}"
        break
    done
fi

prepare_dev_dir "$web_out" "$web_site"
if ! nsh package --target web --app-version "$version" --out "$web_out"; then
    if [[ $OSTYPE == darwin* && ( -z ${CC_wasm32_unknown_unknown:-} || -z ${AR_wasm32_unknown_unknown:-} ) ]]; then
        printf 'For macOS WASM builds, run `brew install llvm` or point CC_wasm32_unknown_unknown and AR_wasm32_unknown_unknown at WASM-capable tools.\n' >&2
    fi
    exit 1
fi
if [[ ! -s "$web_site/index.html" ]]; then
    printf 'NSH did not create %s/index.html.\n' "$web_site" >&2
    exit 1
fi
printf 'Relay Web: %s\n' "$web_site"
