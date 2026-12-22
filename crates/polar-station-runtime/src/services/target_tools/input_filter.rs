//! Prepare once per forwarded endpoint, exclusively on its authenticated SSH lease.
use crate::services::ssh_socket_forward::SshSocketForward;
use anyhow::{ensure, Context, Result};
use std::time::Duration;

const SCRIPT: &str = include_str!("input_filter.sh");
const MANIFEST: &str = include_str!("codex-inputs/manifest.json");

// Only a numeric index crosses back from the probe. Never interpolate remote output.
const HOSTS: &[&str] = &[
    r#""$HOME/Applications/Polar Station Host.app/Contents/MacOS/polar-station-host""#,
    r#""$HOME/.local/bin/polar-station-host""#,
    r#""/Applications/Polar Station.app/Contents/Helpers/Polar Station Host.app/Contents/MacOS/polar-station-host""#,
    "/usr/local/bin/polar-station-host",
    "/usr/bin/polar-station-host",
    "polar-station-host",
    // Older remote installations retain the original executable name.
    r#""$HOME/Applications/Polar Station Host.app/Contents/MacOS/polar-tmux""#,
    r#""$HOME/.local/bin/polar-tmux""#,
    r#""/Applications/Polar Station.app/Contents/Helpers/polar-tmux""#,
    "/usr/local/bin/polar-tmux",
    "/usr/bin/polar-tmux",
    "polar-tmux",
];

fn command(args: &str) -> String {
    format!(
        "/bin/sh -c {} station-inputs {args}",
        polar_ssh::quote_posix(SCRIPT)
    )
}

fn payload(platform: &str) -> Result<(&'static [u8], String)> {
    let (name, bytes): (&str, &[u8]) = match platform {
        "Linux x86_64" => (
            "linux-x86_64",
            include_bytes!("codex-inputs/linux-x86_64.gz"),
        ),
        "Linux arm64" | "Linux aarch64" => {
            ("linux-arm64", include_bytes!("codex-inputs/linux-arm64.gz"))
        }
        "Darwin x86_64" => (
            "macos-x86_64",
            include_bytes!("codex-inputs/macos-x86_64.gz"),
        ),
        "Darwin arm64" => ("macos-arm64", include_bytes!("codex-inputs/macos-arm64.gz")),
        _ => anyhow::bail!("unsupported input filter target"),
    };
    let manifest: serde_json::Value = serde_json::from_str(MANIFEST)?;
    let sha = manifest[name].as_str().context("missing filter digest")?;
    ensure!(
        sha.len() == 64 && sha.bytes().all(|x| x.is_ascii_hexdigit()),
        "invalid filter digest"
    );
    Ok((bytes, sha.to_owned()))
}

async fn prepare(forward: &SshSocketForward) -> Result<String> {
    let probe = forward
        .exec_with_input(
            &command(&format!("probe {}", HOSTS.join(" "))),
            &[],
            Duration::from_secs(8),
            1024,
        )
        .await?;
    ensure!(
        probe.exit == polar_ssh::SshCommandExit::Code(0),
        "input filter probe failed: {:?}",
        probe.exit
    );
    let reply = std::str::from_utf8(&probe.stdout)?.trim();
    if let Some(index) = reply.strip_prefix("host ") {
        let index = index.parse::<usize>()?;
        let host = HOSTS.get(index).context("invalid Host index")?;
        return Ok(format!("exec {host} columbus-inputs-v1"));
    }
    let (platform, installed) = reply
        .split_once('\n')
        .context("invalid input filter probe")?;
    let (bytes, sha) = payload(platform)?;
    if installed != sha {
        let result = forward
            .exec_with_input(
                &command(&format!("install {sha}")),
                bytes,
                Duration::from_secs(45),
                1024,
            )
            .await?;
        ensure!(
            result.exit == polar_ssh::SshCommandExit::Code(0),
            "input filter installation failed: {:?}",
            result.exit
        );
        tracing::debug!(
            platform,
            bytes = bytes.len(),
            "installed remote Columbus input filter"
        );
    }
    Ok(r#"exec "$HOME/.local/share/polar-station/tools/codex-inputs-v1""#.into())
}

pub(in crate::services) async fn ensure_ready<'a>(
    cache: &'a tokio::sync::OnceCell<Result<String, String>>,
    forward: &SshSocketForward,
) -> Result<&'a str> {
    cache
        .get_or_init(|| async { prepare(forward).await.map_err(|err| err.to_string()) })
        .await
        .as_deref()
        .map_err(|msg| anyhow::anyhow!("{msg}"))
}


