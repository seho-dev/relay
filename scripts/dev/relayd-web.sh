#!/bin/bash
set -euo pipefail
source "$(dirname -- "${BASH_SOURCE[0]}")/_common.sh"

"$dev_scripts/package-web.sh"
export RELAY_WEB_ENABLED=true
export RELAY_WEB_DIR="$web_site"
exec "$dev_scripts/relayd.sh"
