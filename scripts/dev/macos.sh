#!/bin/bash
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/_common.sh"

if [[ $OSTYPE != darwin* ]]; then
    printf 'The Relay macOS development app requires macOS.\n' >&2
    exit 1
fi
require_nsh
exec nsh run --target macos
