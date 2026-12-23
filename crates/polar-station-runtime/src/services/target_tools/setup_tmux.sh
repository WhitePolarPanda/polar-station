# Runs inside the existing setup PTY. Only generated tmux commands are applied.
ask() {
 while :; do
  printf '%s %s ' "$1" "$2"
  IFS= read -r answer || exit 1
  case "$answer" in
   y|Y|yes|Yes|YES) return 0;;
   n|N|no|No|NO) return 1;;
   '') [ "$2" = '[Y/n]' ] && return 0; return 1;;
  esac
 done
}
unchanged() {
 current=$(station_probe) || exit 1
 if [ "$current" != "$station_expected" ]; then
  echo 'tmux changed. Reopen Setup to check the current settings.' >&2
  exit 1
 fi
}
offer_restart() {
 [ "$station_live" = yes ] || return 0
 if [ "$upgrade" = yes ]; then
  [ "${station_restart_after_upgrade:-no}" = yes ] || return 0
  wanted=$station_version
 else
  [ "${station_pending:-no}" = yes ] || return 0
  wanted=$station_disk
 fi
 # Match the server observed by the Host. Bind the confirmation to the exact
 # session set and check again *inside* tmux, in the same command queue.
 observed=$(printf '%s\n' "$station_expected" | sed -n '2p')
 [ "$(station_tmux -N display-message -p '#{version} #{server_sessions} #{pid}')" = "$observed" ] ||
  { echo 'Server changed. Reopen Setup.' >&2; exit 1; }
 fields='#{pid}:#{start_time}:#{server_sessions}:#{S:#{session_id}.}'
 identity=$(station_tmux -N display-message -p "$fields")
 case "$identity" in
  "${observed##* }:"*":$station_sessions:"*) ;;
  *) echo 'Session list changed. Reopen Setup.' >&2; exit 1;;
 esac
 printf '\nRestart tmux server %s now to use %s?\n' "$station_server" "$wanted"
 printf 'This will interrupt all %s sessions on this server, including sessions outside Station.\n' "$station_sessions"
 echo 'Running jobs may stop or restart from the beginning. Unsaved work may be lost.'
 echo 'Sessions and processes are not guaranteed to return. Save your work first.'
 printf 'Type RESTART to restart now, or press Enter to wait: '
 if ! IFS= read -r confirmation || [ "$confirmation" != RESTART ]; then
  echo 'Pending switch. The current server will stay running until it exits naturally.'
  return 0
 fi
 [ "$("$station_exe" -V)" = "tmux $wanted" ] || { echo 'Client changed. Reopen Setup.' >&2; exit 1; }
 result=$(station_tmux -N if-shell -F "#{==:$fields,$identity}" kill-server 'display-message -p changed')
 [ -z "$result" ] || { echo 'Sessions changed. Restart cancelled.' >&2; exit 1; }
 # Wait for the old socket to close. Never stop a replacement server.
 attempts=0
 while station_tmux -N display-message -p '#{pid}' >/dev/null 2>&1; do
  attempts=$((attempts+1))
  [ "$attempts" -lt 30 ] || break
  sleep 0.1
 done
 # Same empty-server convention as TmuxClient::start_empty_server. Do not
 # manufacture a placeholder session or replay previous terminal commands.
 station_tmux start-server \; if-shell -F '#{==:#{server_sessions},0}' 'set-option -s exit-empty off'
 actual=$(station_tmux -N display-message -p '#{version}')
 [ "$actual" = "$wanted" ] || { echo "Expected tmux $wanted, found $actual." >&2; exit 1; }
 printf 'Server running tmux %s. Check your sessions before resuming tasks.\n' "$actual"
}

station_conf
unchanged
printf '\ntmux setup\nClient     %s    Recommended  %s (preview)\n' "$station_disk" "$station_version"
printf 'Server     %s    Sessions     %s\n' "$station_server" "$station_sessions"
printf 'Mouse      %s    Wheel        %s' "$station_mouse" "$station_lines"
if [ "$station_custom" = yes ]; then printf ' (custom)'; fi
printf '\n\n'
upgrade=no
if [ "${station_switch_only:-no}" = yes ]; then offer_restart; exit 0; fi
mouse=no
wheel=
if [ "$station_upgrade" = yes ]; then
 action=Upgrade
 if [ "$station_disk" = missing ]; then action=Install; fi
 if ask "$action tmux client and server for this account?" '[Y/n]'; then
  upgrade=yes
  echo 'Station and new shells will use the bundled version.'
 elif [ "$station_disk" = missing ]; then
  echo 'No changes made.'
  exit 0
 fi
fi
if [ "$station_mouse" = off ] && ask 'Enable mouse support?' '[Y/n]'; then mouse=yes; fi
if [ "$station_custom" = no ] || ask 'Replace custom wheel bindings?' '[y/N]'; then
 while :; do
  printf 'Lines per wheel step in copy mode [1] '
  IFS= read -r wheel || exit 1
  wheel=${wheel:-1}
  case "$wheel" in
   0*|*[!0-9]*) ;;
   *) if [ "$wheel" -le 2147483647 ] 2>/dev/null; then break; fi;;
  esac
  echo 'Enter a positive whole number.'
 done
 echo 'Applies to copy-mode and copy-mode-vi.'
fi
if [ "$upgrade$mouse$wheel" = nono ]; then echo 'No changes made.'; offer_restart; exit 0; fi
printf '\nChanges\n'
if [ "$upgrade" = yes ]; then
 printf '  Client  %s -> %s for new commands\n' "$station_disk" "$station_version"
 if [ "$station_live" = yes ]; then
  printf '  Server  %s -> %s after the current server exits naturally\n' "$station_server" "$station_version"
 else
  printf '  Server  %s on next start\n' "$station_version"
 fi
fi
if [ "$mouse" = yes ]; then echo '  Mouse on'; fi
if [ -n "$wheel" ]; then printf '  Wheel %s -> %s lines\n' "$station_lines" "$wheel"; fi
if [ "$mouse" = yes ] || [ -n "$wheel" ]; then printf '  Append settings to %s\n' "$station_config"; fi
if [ "$station_live" = yes ]; then printf 'All %s sessions stay on the current server.\n' "$station_sessions"; fi
if ! ask 'Apply changes?' '[y/N]'; then echo 'No changes made.'; exit 0; fi
unchanged
if [ "$upgrade" = yes ]; then
 install_official_tmux
 station_exe="$HOME/.local/share/tmux/bin/tmux"
fi
if [ "$mouse" = yes ] || [ -n "$wheel" ]; then
 settings=$(
  if [ "$mouse" = yes ]; then echo 'set-option -g mouse on'; fi
  if [ -n "$wheel" ]; then
   for table in copy-mode copy-mode-vi; do
    printf 'bind-key -T %s WheelUpPane select-pane \\; send-keys -X -N %s scroll-up\n' "$table" "$wheel"
    printf 'bind-key -T %s WheelDownPane select-pane \\; send-keys -X -N %s scroll-down\n' "$table" "$wheel"
   done
  fi
 )
 # Preserve includes, comments and all existing bytes. Never source the entire rc.
 printf '\n# Polar Station tmux\n%s\n' "$settings" >> "$station_config"
 if [ "$station_live" = yes ]; then
  printf '%s\n' "$settings" | station_tmux -N source-file -
 fi
fi
offer_restart
echo 'Setup complete.'
