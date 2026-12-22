//! One prompt per operation. Only public labels and a bounded row number
//! cross the private service socket. Device paths stay with the credential owner.
use super::*;
use std::{process::Stdio, time::Duration};
use tokio::net::UnixStream;

pub(super) async fn devices() -> io::Result<Vec<Device>> {
    let devices = tokio::task::spawn_blocking(polar_fido_client::devices)
        .await
        .map_err(io::Error::other)??;
    if devices.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Connect the FIDO2 security key.",
        ));
    }
    Ok(devices)
}

fn index_for(eligible: &[bool]) -> io::Result<Option<usize>> {
    match eligible {
        [true] => Ok(Some(0)),
        _ if eligible.contains(&true) => Ok(None),
        _ => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "No connected security key supports this algorithm and verification method.",
        )),
    }
}

fn label(index: usize, name: &str, alg: Cose, uv: bool, pin: bool) -> String {
    let name: String = name
        .chars()
        .filter(|c| c.is_alphanumeric() || " -_().".contains(*c))
        .take(48)
        .collect();
    let name = if name.trim().is_empty() {
        "FIDO2"
    } else {
        name.trim()
    };
    let method = if uv {
        "Device verification"
    } else if pin {
        "PIN"
    } else {
        "Touch"
    };
    let kind = match alg {
        Cose::Es256 => "P-256",
        Cose::Ed25519 => "Ed25519",
        Cose::Es384 => "P-384",
    };
    format!("{} · {name} · {kind} · {method}", index + 1)
}

pub(super) async fn choose(
    alg: Cose,
    verify: bool,
    channel: Option<&mut UnixStream>,
) -> io::Result<Device> {
    let mut available = devices().await?;
    let eligible: Vec<_> = available
        .iter()
        .map(|d| d.supports(alg) && (!verify || d.uv_configured || d.pin_configured))
        .collect();
    if let Some(index) = index_for(&eligible)? {
        return Ok(available.swap_remove(index));
    }
    let rows: Vec<_> = available
        .iter()
        .enumerate()
        .filter(|(i, _)| eligible[*i])
        .collect();
    let labels: Vec<_> = rows
        .iter()
        .map(|(i, d)| label(*i, &d.name, alg, d.uv_configured, d.pin_configured))
        .collect();
    let selected = if let Some(stream) = channel {
        #[cfg(target_os = "linux")]
        {
            use polar_local_access_runtime::codec::write_json_frame;
            use tokio::io::AsyncReadExt;
            write_json_frame(stream, &crate::private_tpm::Response::ChooseDevice(labels))
                .await
                .map_err(io::Error::other)?;
            tokio::time::timeout(Duration::from_secs(30), stream.read_u8())
                .await
                .map_err(|_| io::ErrorKind::TimedOut)??
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = stream;
            return Err(invalid());
        }
    } else {
        prompt(&labels).await?
    };
    let (_, d) = rows.get(usize::from(selected)).ok_or_else(invalid)?;
    // A USB list can reorder while the picker is visible. Never apply its
    // ordinal to a second enumeration.
    devices()
        .await?
        .into_iter()
        .find(|current| {
            current.path() == d.path()
                && current.name == d.name
                && current.cose == d.cose
                && current.pin_configured == d.pin_configured
                && current.uv_configured == d.uv_configured
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "The selected security key changed. Recheck and choose again.",
            )
        })
}

fn selected_row(labels: &[String], output: &[u8]) -> io::Result<u8> {
    let text = std::str::from_utf8(output)
        .map_err(|_| invalid())?
        .trim_end_matches(['\r', '\n']);
    labels
        .iter()
        .position(|item| item == text)
        .and_then(|i| u8::try_from(i).ok())
        .ok_or_else(invalid)
}

pub(crate) async fn prompt(labels: &[String]) -> io::Result<u8> {
    if labels.is_empty()
        || labels.len() > 64
        || labels.iter().any(|s| {
            s.len() > 300
                || s.chars().any(char::is_control)
                || !s.starts_with(|c: char| c.is_ascii_digit())
        })
    {
        return Err(invalid());
    }
    #[cfg(target_os = "linux")]
    let mut cmd = {
        let mut cmd = tokio::process::Command::new("/usr/bin/zenity");
        cmd.args([
            "--list",
            "--title=Polar SSH",
            "--text=Choose your FIDO2 security key",
            "--column=Security key",
            "--width=540",
            "--height=300",
            "--ok-label=Use key",
        ]);
        cmd
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut cmd = tokio::process::Command::new("/usr/bin/osascript");
        cmd.args(["-e","on run argv","-e",r#"set picked to choose from list argv with title "Polar SSH" with prompt "Choose your FIDO2 security key" OK button name "Use key""#,"-e","if picked is false then error number -128","-e","return item 1 of picked","-e","end run","--"]);
        cmd
    };
    let output = tokio::time::timeout(
        Duration::from_secs(29),
        cmd.args(labels)
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output(),
    )
    .await
    .map_err(|_| io::ErrorKind::TimedOut)??;
    if !output.status.success() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Security key selection cancelled.",
        ));
    }
    selected_row(labels, &output.stdout)
}

