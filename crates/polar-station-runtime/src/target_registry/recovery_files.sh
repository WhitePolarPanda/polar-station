# A fixed, one-shot request on an authenticated channel. Input contains only
# operation names and hex fields. No data supplied by a caller is evaluated.
set -eu
umask 077
export LC_ALL=C
PATH=/usr/bin:/bin:/usr/sbin:/sbin
export PATH
fail() { exit 75; }
hex() { case "$1" in ''|*[!0-9a-f]*) fail;; esac; }
owner=$(id -u)
case "$(uname -s)" in
 Linux)
    machine=$(cat /etc/machine-id)
    digest() { sha256sum | awk '{print $1}'; }
    stat_mode() { stat -c '%u:%a' "$1"; }
    file_info() { stat -c '%u:%a:%s' "$1"; }
    ;;
 Darwin)
    machine=$(/usr/sbin/ioreg -rd1 -c IOPlatformExpertDevice | awk -F '"' '/"IOPlatformUUID"/ {print $4; exit}')
    digest() { shasum -a 256 | awk '{print $1}'; }
    stat_mode() { stat -f '%u:%Lp' "$1"; }
    file_info() { stat -f '%u:%Lp:%z' "$1"; }
    ;;
 *) fail;;
esac
[ -n "$machine" ] || fail
case "$HOME" in /*) ;; *) fail;; esac
[ ! -L "$HOME" ] && [ -d "$HOME" ] || fail
cd -P "$HOME" || fail
IFS= read -r socket || fail
hex "$socket"
[ "${#socket}" -le 512 ] || fail
tmp_dir=$(cd -P "${TMUX_TMPDIR:-/tmp}" && pwd -P) || fail
scope=$(printf '%s\000' "$machine" "$owner" "$tmp_dir" "$socket" | digest)
hex "$scope"
[ "${#scope}" = 64 ] || fail
private_dir() {
    [ ! -L "$1" ] && [ -d "$1" ] && [ "$(stat_mode "$1")" = "$owner:700" ] || fail
}
private_file() {
    [ ! -L "$1" ] && [ -f "$1" ] || fail
    info=$(file_info "$1") || fail
    [ "${info%:*}" = "$owner:600" ] && [ "${info##*:}" -le 16512 ] || fail
}
# Only exclusive creation may create directories. A read of an absent
# directory does not mutate the target.
root="$PWD/.local/share/polar-station/sessions/v1/$scope"
walk() {
    p="$PWD"
    private_parent=0
    for component in .local share polar-station sessions v1 "$scope"; do
        p="$p/$component"
        [ ! -L "$p" ] || fail
        if [ ! -d "$p" ]; then
            [ ! -e "$p" ] || fail
            [ "$op" != read ] && [ "$op" != list ] || return 1
            mkdir "$p" 2>/dev/null || [ -d "$p" ] || fail
        fi
        case "$component" in
            .local|share|polar-station)
                [ ! -L "$p" ] || fail
                case "$(stat_mode "$p")" in
                    "$owner":700) private_parent=1;;
                    "$owner":7[015][015]) ;;
                    "$owner":77[015]) [ "$private_parent" = 1 ] || fail;;
                    *) fail;;
                esac;;
            *) private_dir "$p";;
        esac
    done
}
# Check a complete file before publication. No process opens another Host's
# claim for writing. The temporary name lives on the same filesystem.
temp=
trap 'if [ -n "$temp" ]; then rm -f "$temp"; fi' EXIT
put() {
    [ ! -L "$1" ] && [ ! -d "$1" ] || fail
    temp=$(mktemp "$work/.write.XXXXXXXX") || fail
    printf '%s\n' "$2" > "$temp"
    if ln "$temp" "$1" 2>/dev/null; then
        rm -f "$temp"; temp=; return 0
    fi
    rm -f "$temp"; temp=
    private_file "$1"
    return 1
}
show() {
    private_dir "$work"
    private_file "$work/head"
    read -r rev value previous < "$work/head" || fail
    hex "$rev"; hex "$value"; [ "${#rev}" = 32 ] || fail
    phase=ready
    if [ -e "$work/$rev/claim" ]; then
        private_dir "$work/$rev"
        private_file "$work/$rev/claim"
        phase=claimed
        if [ -e "$work/$rev/decision" ]; then phase=unknown; fi
    fi
    printf '%s %s %s %s\n' "$key" "$phase" "$rev" "$value"
}
checked=0
n=0
while read -r op key expected token data; do
    n=$((n+1)); [ "$n" -le 64 ] || fail
    hex "$key"; hex "$token"; hex "$expected"; hex "$data"
    [ "${#key}" = 64 ] && [ "${#expected}" = 32 ] && [ "${#token}" = 32 ] && [ "${#data}" -le 16384 ] || fail
    case "$op" in read|list|create|claim|take|decide|finish) ;; *) fail;; esac
    if [ "$checked" = 0 ]; then
        if ! walk; then [ "$op" != list ] || exit 0; printf '%s missing\n' "$key"; continue; fi
        checked=1
    fi
    if [ "$op" = list ]; then
        after=$key
        emitted=0
        for work in "$root"/*; do
            [ -e "$work" ] || continue
            key=${work##*/}
            [ "${#key}" = 64 ] || continue
            case "$key" in *[!0-9a-f]*) continue;; esac
            [ "$key" \> "$after" ] || continue
            # Isolate malformed entries, including symlinks, from the page.
            (show) || printf '%s invalid\n' "$key"
            emitted=$((emitted+1))
            [ "$emitted" -lt 30 ] || break
        done
        exit 0
    fi
    work="$root/$key"
    [ ! -L "$work" ] || fail
    if [ "$op" = create ]; then
        mkdir "$work" 2>/dev/null || [ -d "$work" ] || fail
        private_dir "$work"
        if put "$work/head" "$token $data"; then printf '%s created\n' "$key"; else printf '%s conflict\n' "$key"; fi
        continue
    fi
    if [ ! -d "$work" ]; then printf '%s missing\n' "$key"; continue; fi
    if [ "$op" = read ]; then
        (show) || printf '%s invalid\n' "$key"
        continue
    fi
    private_dir "$work"
    private_file "$work/head"
    read -r rev value previous < "$work/head" || fail
    if [ "$rev" != "$expected" ]; then printf '%s stale\n' "$key"; continue; fi
    slot="$work/$rev"
    if [ "$op" = claim ] || [ "$op" = take ]; then
        mkdir "$slot" 2>/dev/null || [ -d "$slot" ] || fail
        private_dir "$slot"
        if ! put "$slot/claim" "$token"; then printf '%s busy\n' "$key"; continue; fi
        # An old slot may have been retired while this caller was blocked.
        # Never decide on the basis of the head read before winning the slot.
        read -r current body parent < "$work/head" || fail
        if [ "$current" != "$expected" ] || [ "$body" != "$value" ]; then
            printf '%s stale\n' "$key"
            continue
        fi
        if [ "$op" = claim ]; then printf '%s claimed\n' "$key"; continue; fi
    fi
    private_dir "$slot"
    private_file "$slot/claim"
    read -r holder < "$slot/claim" || fail
    [ "$holder" = "$token" ] || fail
    if [ "$op" = decide ] || [ "$op" = take ]; then
        [ ! -L "$slot/decision" ] && [ ! -d "$slot/decision" ] || fail
        if ln "$slot/claim" "$slot/decision" 2>/dev/null; then printf '%s execute\n' "$key"; else printf '%s unknown\n' "$key"; fi
        continue
    fi
    private_file "$slot/decision"
    read -r decided < "$slot/decision" || fail
    [ "$decided" = "$token" ] || fail
    put "$slot/result" "$token $data" || fail
    temp=$(mktemp "$work/.head.XXXXXXXX")
    printf '%s %s %s\n' "$token" "$data" "$rev" > "$temp"
    mv "$temp" "$work/head"
    temp=
    # Retain the latest receipt. Only retire its committed predecessor,
    # never an unresolved slot, and never follow links for maintenance.
    case "$previous" in
        ''|*[!0-9a-f]*|"$rev"|"$token") ;;
        *) if [ "${#previous}" = 32 ]; then
            old="$work/$previous"
            if [ ! -L "$old" ] && [ -d "$old" ] && [ ! -L "$old/result" ] && [ -f "$old/result" ] &&
                read -r successor ignored < "$old/result" && [ "$successor" = "$rev" ]; then
                rm -f "$old/claim" "$old/decision" "$old/result" || :
                rmdir "$old" 2>/dev/null || :
            fi
        fi;;
    esac
    printf '%s finished\n' "$key"
done
