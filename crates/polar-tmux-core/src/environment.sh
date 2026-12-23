# Shared by the read-only probe and the interactive setup on the same socket.
station_tmux() {
 if [ -n "$station_socket" ]; then "$station_exe" -L "$station_socket" "$@"
 else "$station_exe" "$@"; fi
}
station_conf() {
 station_config="$HOME/.tmux.conf"
 for candidate in "$HOME/.config/tmux/tmux.conf" "${XDG_CONFIG_HOME:-$HOME/.config}/tmux/tmux.conf"; do
  if [ ! -f "$station_config" ] && [ -f "$candidate" ]; then station_config=$candidate; fi
 done
}
station_probe() (
 export LC_ALL=C
 station_conf
 disk=missing
 if command -v "$station_exe" >/dev/null 2>&1; then
  disk=$("$station_exe" -V) || exit 1
  disk=${disk#tmux }
 fi
 server=none
 if [ "$disk" != missing ]; then
  if info=$(station_tmux -N display-message -p '#{version} #{server_sessions} #{pid}' 2>&1); then
   server=$info
  else
   case "$info" in
    *"no server running"*|*"No such file or directory"*|*"Connection refused"*) ;;
    *) printf '%s\n' "$info" >&2; exit 1;;
   esac
  fi
 fi
 printf '%s\n%s\n' "$disk" "$server"
 # Never source a user file during inspection. Unknown includes and dynamic
 # commands must be treated conservatively when considering replacement.
 if [ -e "$station_config" ]; then
  [ -f "$station_config" ] && [ -r "$station_config" ] || exit 1
  awk '
   /^[ \t]*#/ {next}
   $1 ~ /^set(-option)?$/ && $2 ~ /^-g/ && $3=="mouse" {mouse=$4}
   /Wheel(Up|Down)Pane/ && /copy-mode/ {
    table=($0 ~ /copy-mode-vi/ ? "vi" : "emacs")
    dir=($0 ~ /WheelUpPane/ ? "up" : "down")
    lines[table,dir]=0
    if ($1 ~ /^bind(-key)?$/ && $(NF-2)=="-N" && $(NF-1) ~ /^[1-9][0-9]*$/ && $NF=="scroll-" dir)
     lines[table,dir]=$(NF-1)
    custom=1
   }
   $1 ~ /^(source|source-file|run|run-shell)$/ {custom=1}
   END {
    n=lines["vi","up"]
    if (!n || n!=lines["vi","down"] || n!=lines["emacs","up"] || n!=lines["emacs","down"]) n=0
    print (mouse=="on" || mouse=="1" ? "on" : "off"), n, (custom ? "custom" : "default")
   }' "$station_config" || exit 1
 else
  echo 'off 0 default'
 fi
 if [ "$server" != none ]; then
  station_tmux -N show-options -gv mouse || exit 1
  for table in copy-mode copy-mode-vi; do
   for key in WheelUpPane WheelDownPane; do
    binding=$(station_tmux -N list-keys -T "$table" "$key" 2>/dev/null) || binding=
    printf '%s\n' "$binding" | awk '{
     if (NF==11 && $1=="bind-key" && $5=="select-pane" && $6=="\\;" && $7=="send-keys" && $8=="-X" && $9=="-N" && $10 ~ /^[1-9][0-9]*$/ && $11==($4=="WheelUpPane"?"scroll-up":"scroll-down")) print $10
     else print 0
    }'
   done
  done
 fi
)
