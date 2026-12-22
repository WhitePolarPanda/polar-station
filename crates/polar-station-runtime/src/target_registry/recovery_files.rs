//! One-shot operations on the target account. Use the same authenticated
//! transport and socket namespace as the terminal, without a resident agent.
use anyhow::{ensure, Context, Result};
use polar_tmux_core::{TmuxClient, TmuxTarget};
use std::{process::Stdio, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SCRIPT: &str = include_str!("recovery_files.sh");
const MAX: usize = 512 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) fn encode(data: &[u8]) -> String {
    use std::fmt::Write;
    let mut value = String::with_capacity(data.len() * 2);
    for b in data {
        write!(value, "{b:02x}").expect("string");
    }
    value
}

pub(crate) async fn exchange(client: &TmuxClient, lines: &str) -> Result<String> {
    let input = format!("{}\n{lines}", encode(client.socket_label().as_bytes())).into_bytes();
    ensure!(
        input.len() <= MAX && lines.lines().count() <= 64,
        "Recovery request too large"
    );
    let data = match client.target() {
        TmuxTarget::Local => {
            let mut command = tokio::process::Command::new("/bin/sh");
            command.args(["-c", SCRIPT]);
            // Keep disposable test namespaces out of the developer's account.
            
            tokio::time::timeout(TIMEOUT, local(command, input)).await??
        }
        TmuxTarget::Ssh { .. } => {
            let out = client
                .execute_remote_script_with_input(SCRIPT, input, TIMEOUT, MAX)
                .await?;
            ensure!(
                out.status.success(),
                "Shared recovery directory unavailable"
            );
            out.stdout
        }
        TmuxTarget::Wsl { .. } => anyhow::bail!("Shared recovery unavailable on WSL"),
    };
    ensure!(data.len() <= MAX, "Recovery response too large");
    Ok(String::from_utf8(data)?)
}

async fn local(mut command: tokio::process::Command, input: Vec<u8>) -> Result<Vec<u8>> {
    let mut child = command
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = child.stdin.take().context("recovery input")?;
    let mut stdout = child
        .stdout
        .take()
        .context("recovery output")?
        .take(MAX as u64 + 1);
    let mut data = Vec::new();
    tokio::try_join!(
        async move {
            stdin.write_all(&input).await?;
            stdin.shutdown().await
        },
        stdout.read_to_end(&mut data)
    )?;
    ensure!(
        data.len() <= MAX && child.wait().await?.success(),
        "Shared recovery directory unavailable"
    );
    Ok(data)
}


