station_start_codex_daemon() {
    station_codex_home=${CODEX_HOME:-"$HOME/.codex"}
    station_daemon_state="$station_codex_home/app-server-daemon"
    if [ ! -e "$station_daemon_state" ] && [ ! -L "$station_daemon_state" ]; then
        station_cli_version=$("$station_codex" --version)
        station_cli_version=${station_cli_version#codex-cli }
        station_cli_major=${station_cli_version%%.*}
        station_cli_minor=${station_cli_version#*.}
        station_cli_minor=${station_cli_minor%%.*}
        if [ "$station_cli_major" -gt 0 ] 2>/dev/null ||
            { [ "$station_cli_major" -eq 0 ] 2>/dev/null && [ "$station_cli_minor" -ge 174 ] 2>/dev/null; }; then
            "$station_codex" -c features.tui_workspace=false app-server daemon start
            return
        fi
    fi
    "$station_codex" app-server daemon start
}
