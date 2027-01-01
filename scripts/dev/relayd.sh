#!/bin/bash
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/_common.sh"
umask 077

if [[ -z ${RELAY_DATA_DIR:-} ]]; then
    RELAY_DATA_DIR="$dev_dir/data"
    set -- "$@" "$RELAY_DATA_DIR"
fi
if [[ -z ${RELAY_PLUGIN_DIR:-} ]]; then
    RELAY_PLUGIN_DIR="$dev_dir/plugins"
    set -- "$@" "$RELAY_PLUGIN_DIR"
fi
if (( $# )); then
    prepare_dev_dir "$@"
fi
export RELAY_DATA_DIR RELAY_PLUGIN_DIR
export RELAY_LISTEN=${RELAY_LISTEN-127.0.0.1:3000}
export RELAY_WEB_ENABLED=${RELAY_WEB_ENABLED:-false}

exec cargo run --locked -p relayd
