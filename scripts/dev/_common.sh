dev_scripts=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
repo_root=$(CDPATH= cd -- "$dev_scripts/../.." && pwd -P)
dev_dir="$repo_root/.nsh/relay-dev"
web_out="$dev_dir/web"
web_site="$web_out/Relay"

if (( $# )); then
    printf 'Usage: %s (no arguments)\n' "${0##*/}" >&2
    exit 2
fi

cd -- "$repo_root"

require_nsh() {
    if ! command -v nsh >/dev/null; then
        printf 'NSH is required. Install NSH and put nsh on PATH.\n' >&2
        exit 1
    fi
}

prepare_dev_dir() {
    local path
    for path in "$repo_root/.nsh" "$dev_dir" "$@"; do
        if [[ -L $path || ( -e $path && ! -O $path ) ]]; then
            printf 'Refusing unsafe development directory: %s\n' "$path" >&2
            exit 1
        fi
    done
    mkdir -p -- "$dev_dir" "$@"
    chmod 700 "$dev_dir"
}
