set -eu
umask 077
name=$1
algorithm=$2
device=$3
provider=$4
directory=$HOME/.ssh/polar-station-fido
for parent in "$HOME/.ssh" "$directory"; do
    [ ! -L "$parent" ] || { echo 'The Station key directory is a symlink.' >&2; exit 1; }
    mkdir -p "$parent"
    [ -O "$parent" ] || { echo 'The Station key directory must be owned by this user.' >&2; exit 1; }
done
key=$directory/$name
[ ! -e "$key" ] && [ ! -L "$key" ] || { echo 'A key with this name already exists.' >&2; exit 1; }
temporary=$(mktemp -d "$directory/.create-XXXXXXXX")
trap 'rm -f "$temporary/handle" "$temporary/handle.pub"; rmdir "$temporary"' EXIT
echo 'Touch your security key when OpenSSH asks.'
ssh-keygen -w "$provider" -t "$algorithm" -O "device=$device" -N '' -C "$name" -f "$temporary/handle"
# Publish only the handle. Its OpenSSH record already contains the public key.
# A hard link cannot overwrite an existing regular file in a concurrent enrollment.
[ ! -d "$key" ] && ln "$temporary/handle" "$key"
