# Run by OpenSSH on the selected account, with the selected public key and fingerprint.
set -eu
umask 077
dir=$HOME/.ssh
file=$dir/authorized_keys
[ ! -L "$dir" ] && [ ! -L "$file" ] && { [ ! -e "$file" ] || [ -f "$file" ]; } || {
    echo 'This account uses a managed SSH key location. Ask the administrator to install the key.' >&2
    exit 1
}
mkdir -p "$dir"
lock=$dir/.polar-authorize-key.lock
mkdir "$lock" || { echo 'Another key installation is active or was interrupted. Verify access first.' >&2; exit 1; }
trap 'rmdir "$lock"' 0
trap 'exit 1' HUP INT TERM
if [ -s "$file" ]; then
    while IFS= read -r line || [ -n "$line" ]; do
        trimmed=${line#"${line%%[![:space:]]*}"}
        case "$trimmed" in ''|'#'*) continue ;; esac
        entry=$(printf '%s\n' "$line" | ssh-keygen -E sha256 -lf -) || {
            if [ "$?" -eq 127 ]; then
                echo 'ssh-keygen was not found in the remote PATH. It is needed to check existing authorized keys.' >&2
                exit 1
            fi
            echo 'Cannot verify an existing key entry. Ask the administrator to install this key.' >&2
            exit 1
        }
        fingerprint=${entry#* }
        if [ "${fingerprint%% *}" = "$2" ]; then
            echo 'Public key is already authorized.'
            exit 0
        fi
    done < "$file"
fi
printf '\n%s\n' "$1" >> "$file"
echo 'Public key added.'
