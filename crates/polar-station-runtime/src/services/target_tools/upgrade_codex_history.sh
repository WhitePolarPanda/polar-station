# shellcheck shell=sh
# Embedded in a single-line Command Pane launch. Keep explicit shell separators.
: "${station_codex:?missing Codex CLI}" "${expected_home:?missing verified account}";
account_home=$(CDPATH="" cd -P "${CODEX_HOME:-$HOME/.codex}" && pwd -P) || exit 126;
[ "$account_home" = "$expected_home" ] || { echo 'Codex home changed. Reopen Resume and check the account.' >&2; exit 126; };
export CODEX_HOME="$account_home";

confirm() {
    printf '%s [y/N] ' "$1";
    IFS= read -r answer || return 1;
    case "$answer" in y|Y|yes|Yes|YES) return 0;; *) return 1;; esac;
};

start_server() {
    echo 'codex app-server daemon start';
    "$station_codex" app-server daemon start </dev/null &&
    "$station_codex" app-server daemon version </dev/null;
};

finish() {
    rc=$?;
    trap '' HUP INT TERM;
    trap - 0;
    if ! start_server && ! start_server; then
        echo 'Could not verify restart. Check the errors above and run: codex app-server daemon start' >&2;
        rc=1;
    fi;
    rmdir "$lock";
    exit "$rc";
};

printf 'Host: %s   CODEX_HOME: %s\n' "$(uname -n)" "$CODEX_HOME";
printf '\033[1;31mWARNING: All clients disconnect. Work may be lost.\033[0m\n';
echo 'This affects ALL threads on this shared server, including other devices.';
echo 'Wait for work to finish. Some clients may need to reconnect manually.';
echo '1. codex app-server daemon stop';
echo '2. codex migrate-rollouts --thread @THREAD@ --apply';
echo '3. codex app-server daemon start (automatic, even if migration is cancelled)';
confirm 'Stop the shared Codex server?' || { echo 'Cancelled. No changes.'; exit 0; };

lock="$CODEX_HOME/.polar-station-history-upgrade";
mkdir "$lock" || { echo 'Could not lock this account. Check for another upgrade.' >&2; exit 1; };
trap finish 0;
trap 'exit 130' INT;
trap 'exit 143' TERM;
trap 'exec </dev/null >/dev/null 2>&1; exit 129' HUP;
echo 'codex app-server daemon stop';
"$station_codex" app-server daemon stop </dev/null || exit $?;
echo 'codex migrate-rollouts --thread @THREAD@ --apply';
confirm 'Migrate this thread now?' || { echo 'Migration skipped. Restarting automatically.'; exit 0; };
"$station_codex" migrate-rollouts --thread @THREAD@ --apply </dev/null;
exit $?;
