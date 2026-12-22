# Only remove a plain user key when its replacement is present in the same file.
set -eu
umask 077
dir=$HOME/.ssh
file=$dir/authorized_keys
unsafe() {
    echo 'Cannot remove this key safely. Ask the administrator to check the account authorization.' >&2
    exit 1
}
[ "$1" != "$2" ] && [ -d "$dir" ] && [ -O "$dir" ] && [ ! -L "$dir" ] &&
    [ -f "$file" ] && [ -O "$file" ] && [ ! -L "$file" ] || unsafe
lock=$dir/.polar-authorize-key.lock
mkdir "$lock" || unsafe
trap 'rm -f "$lock/original" "$lock/next"; rmdir "$lock"' 0
trap 'exit 1' HUP INT TERM
cp -p "$file" "$lock/original"
cp -p "$lock/original" "$lock/next"
replacement=false
while :; do
    newline=true
    IFS= read -r line || { newline=false; [ -n "$line" ] || break; }
    trimmed=${line#"${line%%[![:space:]]*}"}
    case "$trimmed" in
        ''|'#'*) ;;
        *)
            entry=$(printf '%s\n' "$line" | ssh-keygen -E sha256 -lf -) || unsafe
            fingerprint=${entry#* }
            case "${fingerprint%% *}" in
                "$1")
                    case "${trimmed%%[[:space:]]*}" in
                        ssh-ed25519|ssh-rsa|ecdsa-sha2-nistp256|ecdsa-sha2-nistp384|ecdsa-sha2-nistp521|sk-ssh-ed25519@openssh.com|sk-ecdsa-sha2-nistp256@openssh.com|sk-ecdsa-sha2-nistp384@openssh.com) continue ;;
                        *) unsafe ;;
                    esac
                    ;;
                "$2") replacement=true ;;
            esac
            ;;
    esac
    printf '%s' "$line"
    if "$newline"; then printf '\n'; fi
done < "$lock/original" > "$lock/next"
"$replacement" || unsafe
[ ! -L "$file" ] && [ -O "$file" ] && cmp -s "$file" "$lock/original" || unsafe
if ! cmp -s "$file" "$lock/next"; then mv -f "$lock/next" "$file"; fi
