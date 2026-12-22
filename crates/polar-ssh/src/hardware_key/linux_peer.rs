//! Verify the Station desktop peer using the kernel and the system service manager.

use std::{
    fs, io, mem,
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
    process::Stdio,
    time::Duration,
};

use tokio::{net::UnixStream, process::Command, time::timeout};

enum Role {
    Client,
    Host,
}

impl Role {
    fn name(&self) -> &'static str {
        match self {
            Self::Client => "polar-station-private-client",
            Self::Host => "polar-station-private-host",
        }
    }
}
const SYSTEMCTL_TIMEOUT: Duration = Duration::from_secs(1);

fn peer_profile(socket: RawFd) -> io::Result<String> {
    let mut name = [0u8; 256];
    let mut length = name.len() as libc::socklen_t;
    // SO_PEERSEC copies the kernel's label for the peer at connect time.
    let status = unsafe {
        libc::getsockopt(
            socket,
            libc::SOL_SOCKET,
            libc::SO_PEERSEC,
            name.as_mut_ptr().cast(),
            &mut length,
        )
    };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    let name = name
        .get(..length as usize)
        .ok_or_else(|| io::Error::other("Invalid Station client security label"))?;
    let name = name.strip_suffix(&[0]).unwrap_or(name);
    std::str::from_utf8(name)
        .map(str::to_owned)
        .map_err(io::Error::other)
}

fn peer_process(socket: RawFd) -> io::Result<OwnedFd> {
    let mut fd: libc::c_int = -1;
    let mut length = mem::size_of_val(&fd) as libc::socklen_t;
    // The kernel returns the pidfd for the connected process. A pidfd opened
    // later by numeric PID could describe a replacement process.
    let status = unsafe {
        libc::getsockopt(
            socket,
            libc::SOL_SOCKET,
            libc::SO_PEERPIDFD,
            (&mut fd as *mut libc::c_int).cast(),
            &mut length,
        )
    };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    if fd < 0 {
        return Err(io::Error::other(
            "Missing Station client process descriptor",
        ));
    }
    let process = unsafe { OwnedFd::from_raw_fd(fd) };
    if length as usize != mem::size_of::<libc::c_int>() {
        return Err(io::Error::other(
            "Invalid Station client process descriptor",
        ));
    }
    Ok(process)
}

fn process_is_live(process: &OwnedFd) -> bool {
    let mut event = libc::pollfd {
        fd: process.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // An exited process makes the pidfd readable. Poll errors also deny trust.
    unsafe { libc::poll(&mut event, 1, 0) == 0 }
}

fn process_pid(process: &OwnedFd) -> Option<libc::pid_t> {
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", process.as_raw_fd())).ok()?;
    info.lines()
        .find_map(|line| line.strip_prefix("Pid:"))?
        .trim()
        .parse::<libc::pid_t>()
        .ok()
        .filter(|pid| *pid > 0)
}

async fn service_main_pid(uid: u32, role: &Role) -> Option<libc::pid_t> {
    let unit = format!("{}@{uid}.service", role.name());
    let output = timeout(
        SYSTEMCTL_TIMEOUT,
        Command::new("/usr/bin/systemctl")
            .env_clear()
            .args(["--system", "--no-pager", "--no-ask-password", "show"])
            .args(["--property=MainPID", "--value", "--", &unit])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !output.status.success() {
        return None;
    }
    std::str::from_utf8(&output.stdout)
        .ok()?
        .trim()
        .parse()
        .ok()
}

pub(super) async fn trusted_client(socket: &UnixStream) -> bool {
    trusted_peer(socket, unsafe { libc::geteuid() }, Role::Client).await
}

/// Check the kernel identity of the Host before reading a signing request.
pub async fn trusted_private_host(socket: &UnixStream, desktop_uid: u32) -> bool {
    desktop_uid != 0 && trusted_peer(socket, desktop_uid, Role::Host).await
}

async fn trusted_peer(socket: &UnixStream, uid: u32, role: Role) -> bool {
    let Ok(credentials) = socket.peer_cred() else {
        return false;
    };
    if credentials.uid() != uid {
        return false;
    }
    let fd = socket.as_raw_fd();
    if !peer_profile(fd).is_ok_and(|profile| profile == format!("{} (enforce)", role.name())) {
        return false;
    }
    let Ok(process) = peer_process(fd) else {
        return false;
    };
    let Some(pid) = credentials.pid() else {
        return false;
    };
    process_is_live(&process)
        && process_pid(&process) == Some(pid)
        && service_main_pid(uid, &role).await == Some(pid)
        && process_is_live(&process)
}


