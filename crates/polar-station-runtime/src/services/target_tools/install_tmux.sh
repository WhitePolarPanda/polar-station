# Official payloads are staged by the Host on the original verified transport.
install_official_tmux() (
 set -eu
 : "${STATION_TMUX_ARCHIVE:?Official tmux payload is unavailable; prepare setup again.}"
 : "${STATION_TMUX_SHA256:?Missing official tmux digest}"
 : "${STATION_TMUX_LICENSES:?Missing official dependency notices}"
 digest() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d ' ' -f 1
  else shasum -a 256 "$1" | cut -d ' ' -f 1; fi
 }
 [ "$(digest "$STATION_TMUX_ARCHIVE")" = "$STATION_TMUX_SHA256" ] || { echo 'Official tmux archive checksum mismatch.' >&2; exit 1; }
 [ "$(digest "$STATION_TMUX_LICENSES")" = "$STATION_TMUX_LICENSES_SHA256" ] || { echo 'Official tmux notices checksum mismatch.' >&2; exit 1; }
 station_bin="$HOME/.local/bin"
 mkdir -p "$station_bin" "$HOME/.local/share/tmux/licenses"
 station_unpack=$(mktemp -d "$station_bin/.tmux-install.XXXXXXXX")
 trap 'rm -rf -- "$station_unpack"' EXIT HUP INT TERM
 tar -xzf "$STATION_TMUX_ARCHIVE" -C "$station_unpack"
 chmod 755 "$station_unpack/tmux"
 [ "$("$station_unpack/tmux" -V)" = 'tmux next-3.9' ] || { echo 'Official tmux cannot run on this target.' >&2; exit 1; }
 if { [ -e "$station_bin/tmux" ] || [ -L "$station_bin/tmux" ]; } && [ ! -x "$station_bin/tmux" ]; then
  echo "Existing user tmux path is unavailable; it was preserved." >&2; exit 1
 fi
 station_managed="$HOME/.local/share/tmux/bin"
 mkdir -p "$station_managed"
 tar -xzf "$STATION_TMUX_LICENSES" -C "$HOME/.local/share/tmux/licenses"
 # Verify compatibility on the existing socket before changing executable selection.
 if [ "${station_live:-no}" = yes ]; then
  ( station_exe="$station_unpack/tmux"; station_tmux -N display-message -p '#{version}' >/dev/null ) ||
   { echo 'The new client cannot use the running server. No switch was made.' >&2; exit 1; }
 fi
 if [ -e "$station_managed/tmux" ] || [ -L "$station_managed/tmux" ]; then
  cmp -s "$station_unpack/tmux" "$station_managed/tmux" ||
   { echo 'Another binary occupies the managed path. It was preserved.' >&2; exit 1; }
 else
  ln "$station_unpack/tmux" "$station_managed/tmux"
 fi
 if [ ! -e "$station_bin/tmux" ] && [ ! -L "$station_bin/tmux" ]; then
  ln "$station_unpack/tmux" "$station_bin/tmux"
 fi
 add_path() {
  if ! grep -Fxq "$station_line" "$1" 2>/dev/null; then
   printf '\n# Polar Station tmux\n%s\n' "$station_line" >> "$1"
  fi
 }
 station_line='export PATH="$HOME/.local/share/tmux/bin:$PATH"'
 case "${SHELL:-/bin/sh}" in
  */zsh) add_path "${ZDOTDIR:-$HOME}/.zshrc";;
  */bash)
   add_path "$HOME/.bashrc"
   for profile in "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do
    if [ -f "$profile" ] || [ "$profile" = "$HOME/.profile" ]; then add_path "$profile"; break; fi
   done;;
  */fish)
   station_line='fish_add_path --prepend "$HOME/.local/share/tmux/bin"'
   station_fish="${XDG_CONFIG_HOME:-$HOME/.config}/fish/conf.d"
   mkdir -p "$station_fish"
   add_path "$station_fish/polar-tmux.fish";;
  *) add_path "$HOME/.profile";;
 esac
 "$station_managed/tmux" -V
 echo 'tmux is installed independently of Polar Station. Existing servers were not restarted.'
)
