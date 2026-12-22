set -eu
umask 077
case "$HOME" in /*) ;; *) exit 1 ;; esac
dir="$HOME/.local/share/polar-station/tools"
file="$dir/codex-inputs-v1"
digest() {
    if command -v sha256sum >/dev/null 2>&1; then
        value=$(sha256sum "$1")
    else
        value=$(shasum -a 256 "$1")
    fi
    printf '%s\n' "${value%% *}"
}
if [ "$1" = probe ]; then
    shift
    index=0
    for p do
        if command -v "$p" >/dev/null 2>&1 && "$p" columbus-inputs-v1 --help >/dev/null 2>&1; then
            printf 'host %s\n' "$index"
            exit 0
        fi
        index=$((index+1))
    done
    set -- probe
fi
[ ! -L "$dir" ] && [ ! -L "$file" ] || exit 1
case "$1" in
    probe)
        uname -sm
        if [ -f "$file" ] && [ -x "$file" ]; then digest "$file"; else echo missing; fi
        ;;
    install)
        mkdir -p "$dir"
        [ ! -e "$file" ] || [ -f "$file" ] || exit 1
        tmp=$(mktemp "$dir/.inputs.XXXXXXXX")
        trap 'rm -f "$tmp"' EXIT
        trap 'exit 1' HUP INT TERM
        gzip -dc > "$tmp"
        [ "$(digest "$tmp")" = "$2" ]
        chmod 700 "$tmp"
        [ "$("$tmp" --version)" = columbus-inputs-v1 ]
        mv -f "$tmp" "$file"
        ;;
    *) exit 1 ;;
esac
