//! Choose the outer terminal type over the active SSH connection.
use crate::ssh_connection_manager::SshConnectionManager;
use polar_ssh::{SshCommandExit, SshConnectionLease};
use std::path::PathBuf;

const GHOSTTY_TERM: &str = "xterm-ghostty";
const FALLBACK_TERM: &str = "xterm-256color";
const SOURCE_NAME: &str = "ghostty.terminfo";

pub(in crate::services) async fn negotiate<'a>(
    transport: Option<(&SshConnectionManager, &SshConnectionLease)>,
    requested: &'a str,
) -> &'a str {
    let Some((manager, lease)) = transport else {
        return requested;
    };
    if requested != GHOSTTY_TERM {
        return requested;
    }

    let source = bundled_source(std::env::current_exe().ok().as_deref());
    let result = manager
        .exec(
            lease,
            &script(source.as_deref()),
            std::time::Duration::from_secs(5),
            1024,
        )
        .await;
    let reply = result
        .as_ref()
        .ok()
        .filter(|o| o.exit == SshCommandExit::Code(0))
        .map(|o| o.stdout.as_slice());
    if reply == Some(b"missing-terminfo\n") {
        // Only stripped hosts need a second SSH request. Use the platform
        // database, never a file selected by the remote or by the user's HOME.
        if let Some(entry) = system_fallback() {
            let installed = manager
                .exec(
                    lease,
                    &fallback_script(&entry),
                    std::time::Duration::from_secs(5),
                    1024,
                )
                .await
                .is_ok_and(|o| o.exit == SshCommandExit::Code(0));
            tracing::info!(target: "polar_station_operation", component="Terminal", event="remote_fallback_terminfo", installed);
        }
    }
    let selected = if reply == Some(b"xterm-ghostty\n") {
        GHOSTTY_TERM
    } else {
        FALLBACK_TERM
    };
    tracing::info!(target: "polar_station_operation", component="Terminal", event="remote_term_selected", term=selected);
    selected
}

fn bundled_source(executable: Option<&std::path::Path>) -> Option<String> {
    let packaged = executable.and_then(|exe| {
        let dir = exe.parent()?;
        // System packages keep data under the same prefix as libexec.
        if dir.ends_with("libexec/polar-station") {
            return Some(dir.parent()?.parent()?.join("share/polar-station/terminfo"));
        }
        Some(dir.join("../share/terminfo"))
    });
    let installed = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .map(|data| data.join("polar-station/terminfo"));
    [
        packaged,
        std::env::var_os("TERMINFO").map(PathBuf::from),
        installed,
    ]
    .into_iter()
    .flatten()
    .find_map(|dir| {
        let path = dir.join(SOURCE_NAME);
        // Keep the trusted bundle resource within the remote command size budget.
        (std::fs::metadata(&path).ok()?.len() <= 16 * 1024)
            .then(|| std::fs::read_to_string(path).ok())
            .flatten()
            .filter(|source| !source.is_empty())
    })
}

const SYSTEM_DATABASES: &str =
    "/etc/terminfo /lib/terminfo /usr/lib/terminfo /usr/share/terminfo /usr/local/share/terminfo";

fn system_fallback() -> Option<Vec<u8>> {
    SYSTEM_DATABASES.split_whitespace().find_map(|dir| {
        ["x", "78"].into_iter().find_map(|prefix| {
            let path = PathBuf::from(dir).join(prefix).join(FALLBACK_TERM);
            if std::fs::metadata(&path).ok()?.len() > 8192 {
                return None;
            }
            let bytes = std::fs::read(path).ok()?;
            matches!(bytes.as_slice(), [0x1a, 1, ..] | [0x1e, 2, ..]).then_some(bytes)
        })
    })
}

fn fallback_script(entry: &[u8]) -> String {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use sha2::{Digest, Sha256};

    let digest = Sha256::digest(entry);
    format!(
        r#"
set -eu
case "$HOME" in /*) ;; *) exit 1 ;; esac
umask 077
db="$HOME/.terminfo/x"
mkdir -p "$db"
stage=$(mktemp "$db/.station-XXXXXXXX")
trap 'rm -f "$stage"' EXIT HUP INT TERM
printf '%s' '{}' | base64 -d > "$stage"
verify() {{
    digest=$(sha256sum "$1")
    [ "${{digest%% *}}" = '{digest:x}' ]
}}
verify "$stage"
entry="$db/xterm-256color"
ln "$stage" "$entry" || [ -f "$entry" ]
verify "$entry"
"#,
        STANDARD.encode(entry)
    )
}

fn script(source: Option<&str>) -> String {
    probe_script(source, SYSTEM_DATABASES)
}

fn probe_script(source: Option<&str>, databases: &str) -> String {
    // Compile in a private directory and publish one entry without overwriting.
    // Other Panes can make the same first attach concurrently.
    const CHECK_AND_INSTALL: &str = r#"
if infocmp xterm-ghostty >/dev/null 2>&1; then
    printf 'xterm-ghostty\n'
    exit
fi

install_ghostty() (
    command -v tic >/dev/null 2>&1 && command -v infocmp >/dev/null 2>&1 || exit 1
    case "$HOME" in /*) ;; *) exit 1 ;; esac
    db="$HOME/.terminfo"
    umask 077
    mkdir -p "$db" || exit 1
    stage=$(mktemp -d "$db/.station-XXXXXX") || exit 1
    trap 'rm -rf "$stage"' EXIT
    trap 'exit 1' HUP INT TERM
    printf '%s\n' "$1" > "$stage/source" || exit 1
    mkdir "$stage/db" || exit 1
    tic -x -e xterm-ghostty -o "$stage/db" "$stage/source" || exit 1
    for prefix in x 78; do
        entry="$stage/db/$prefix/xterm-ghostty"
        [ -f "$entry" ] || continue
        mkdir -p "$db/$prefix" || exit 1
        ln "$entry" "$db/$prefix/"
        break
    done
    infocmp -A "$db" xterm-ghostty && infocmp xterm-ghostty
)
"#;
    let install = source.map_or_else(
        || "false".to_owned(),
        |source| format!("install_ghostty {}", polar_ssh::quote_posix(source)),
    );
    format!(
        r#"{CHECK_AND_INSTALL}
if {install} >/dev/null 2>&1; then
    printf 'xterm-ghostty\n'
    exit
fi
if ! command -v infocmp >/dev/null 2>&1 && [ -z "$TERMINFO$TERMINFO_DIRS" ]; then
    for db in "$HOME/.terminfo" {databases}; do
        if [ -s "$db/x/xterm-256color" ] || [ -s "$db/78/xterm-256color" ]; then
            printf 'xterm-256color\n'
            exit
        fi
    done
    if command -v base64 >/dev/null 2>&1 && command -v sha256sum >/dev/null 2>&1; then
        printf 'missing-terminfo\n'
        exit
    fi
fi
printf 'xterm-256color\n'
"#
    )
}


