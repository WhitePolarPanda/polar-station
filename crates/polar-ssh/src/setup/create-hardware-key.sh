set -eu
umask 077
algorithm=$1
bits=$2
comment=$3
stem=$4
socket=$5
reuse=$6

for tool in ssh-tpm-keygen ssh-tpm-add flock; do
    command -v "$tool" >/dev/null || { echo "Required key setup command unavailable: $tool" >&2; exit 1; }
done
[ -S "$socket" ] || { echo 'The selected SSH agent is unavailable. Return to the key form and recheck.' >&2; exit 1; }

directory=$HOME/.ssh
[ ! -L "$directory" ] || { echo 'The Station key directory is a symlink.' >&2; exit 1; }
mkdir -p "$directory"
[ -O "$directory" ] && [ ! -L "$directory/.polar-station-device.lock" ] || { echo 'The Station key directory is not owned by this user.' >&2; exit 1; }
(
    flock -w 10 9 || { echo 'Device key setup is already running. Return to its Shell Pane.' >&2; exit 1; }
    key=$directory/$stem.tpm
    public=$directory/$stem.pub
    if [ -e "$key" ] || [ -e "$public" ] || [ -L "$key" ] || [ -L "$public" ]; then
        [ "$reuse" = yes ] ||
            { echo 'A hardware key with this name already exists. Choose another name.' >&2; exit 1; }
        [ -f "$key" ] && [ -f "$public" ] && [ ! -L "$key" ] && [ ! -L "$public" ] ||
            { echo 'The existing Station device key is incomplete. Keep it for recovery.' >&2; exit 1; }
    else
        temporary=$(mktemp -d "$directory/.create-XXXXXXXX")
        trap 'rm -f "$temporary/device.tpm" "$temporary/device.pub"; rmdir "$temporary"' 0
        ssh-tpm-keygen -t "$algorithm" -b "$bits" -f "$temporary/device" -C "$comment"
        test -s "$temporary/device.tpm"
        test -s "$temporary/device.pub"
        ln -T -- "$temporary/device.tpm" "$key"
        if ! ln -T -- "$temporary/device.pub" "$public"; then
            [ "$key" -ef "$temporary/device.tpm" ] && rm -- "$key"
            exit 1
        fi
    fi
    # Select the same TPM agent that was checked before enrollment.
    if ! SSH_TPM_AUTH_SOCK="$socket" SSH_AUTH_SOCK="$socket" ssh-tpm-add "$key"; then
        echo "The key is saved at $key. The SSH agent refused to load it." >&2
        exit 1
    fi
) 9>>"$directory/.polar-station-device.lock"
