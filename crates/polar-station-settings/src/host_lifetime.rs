//! The local service and desktop need this preference before IPC or SQLite opens.
//! File existence is the saved switch. A separate shared lock belongs to the
//! desktop process, not a window, Workspace or individual IPC connection.
use std::{
    env,
    fs::{self, File},
    io,
    path::PathBuf,
};

#[derive(Clone, Debug)]
pub struct HostLifetime(PathBuf);

impl HostLifetime {
    pub fn local() -> io::Result<Self> {
        let home = env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .ok_or_else(|| io::Error::other("Home directory is unavailable"))?;
        let dir = if cfg!(target_os = "macos") {
            "Library/Application Support/Polar Station"
        } else {
            ".config/polar-station"
        };
        Ok(Self(PathBuf::from(home).join(dir)))
    }

    pub fn follows_app(&self) -> io::Result<bool> {
        self.0.join("follow-app").try_exists()
    }

    pub fn apply(&self, follow: bool) -> io::Result<()> {
        self.set_flag("follow-app", follow)
    }

    pub fn paused(&self) -> io::Result<bool> {
        self.0.join("manually-stopped").try_exists()
    }

    pub fn pid(&self) -> io::Result<Option<u32>> {
        if !self.managed()? {
            return Ok(None);
        }
        Ok(fs::read_to_string(self.0.join("managed.lease"))?
            .trim()
            .parse()
            .ok())
    }

    pub fn control(&self, action: &str) -> io::Result<()> {
        self.transition(action, || self.invoke(action))
    }

    fn transition(&self, action: &str, invoke: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        if !matches!(action, "start" | "stop" | "restart" | "wake") {
            return Err(io::Error::other("Unknown Host action"));
        }
        fs::create_dir_all(&self.0)?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.0.join("service.lock"))?;
        lock.try_lock()
            .map_err(|_| io::Error::other("Another Host operation is in progress"))?;
        let old = self.paused()?;
        if action == "wake" && (old || self.managed()?) {
            return Ok(());
        }
        let stop = action == "stop";
        if !stop && self.follows_app()? && !self.desktop_present()? {
            return Err(io::Error::other(
                "Open Polar Station first in app-only mode",
            ));
        }
        if action == "restart" && !self.managed()? {
            return Err(io::Error::other("Host is stopped. Select Start Host."));
        }
        self.set_flag("manually-stopped", stop)?;
        if let Err(err) = invoke() {
            self.set_flag("manually-stopped", old)?;
            return Err(err);
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn system_unit() -> io::Result<Option<String>> {
        unsafe extern "C" {
            fn getuid() -> u32;
        }
        // SAFETY: getuid has no arguments or preconditions.
        let uid = unsafe { getuid() };
        Ok(
            std::path::Path::new(&format!("/etc/polar-station/private/{uid}/enabled"))
                .try_exists()?
                .then(|| format!("polar-station-private-host@{uid}.service")),
        )
    }

    #[cfg(target_os = "linux")]
    pub fn wake(&self) -> io::Result<()> {
        // The protected desktop unit already pulls in the sole system service.
        if Self::system_unit()?.is_some() {
            return Ok(());
        }
        self.transition("wake", || self.invoke("start"))
    }

    #[cfg(target_os = "linux")]
    fn ensure_user_unit(&self) -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let base = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| self.0.parent().unwrap().to_owned());
        let dir = base.join("systemd/user");
        let path = dir.join("polar-tmux-host.service");
        let host = env::current_exe()?.with_file_name("polar-station-host");
        if !host.is_file() || host.metadata()?.permissions().mode() & 0o111 == 0 {
            return Err(io::Error::other("Matching Polar Station Host is missing"));
        }
        let unit = Self::user_unit(&host)?;
        let old = match fs::read_to_string(&path) {
            Ok(old) if old == unit => return Ok(()),
            Ok(old) if old.starts_with("# Managed by Polar Station\n") => Some(old),
            Ok(_) => return Ok(()), // Preserve administrator/installer-owned units.
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        fs::create_dir_all(&dir)?;
        let temp = dir.join(format!(".polar-station-{}.tmp", std::process::id()));
        let write = || -> io::Result<()> {
            use std::io::Write;
            File::create_new(&temp)?.write_all(unit.as_bytes())?;
            fs::rename(&temp, &path)
        };
        if let Err(e) = write() {
            let _ = fs::remove_file(&temp);
            return Err(e);
        }
        // enable reloads the manager and registers the sign-in dependency.
        let result = std::process::Command::new("/usr/bin/systemctl")
            .args(["--user", "enable", "polar-tmux-host.service"])
            .output();
        if !result.as_ref().is_ok_and(|o| o.status.success()) {
            if let Some(old) = old {
                fs::write(path, old)?;
            } else {
                fs::remove_file(path)?;
            }
            return Err(io::Error::other(
                String::from_utf8_lossy(&result?.stderr).to_string(),
            ));
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn user_unit(host: &std::path::Path) -> io::Result<String> {
        let path = host
            .to_str()
            .filter(|s| host.is_absolute() && !s.chars().any(char::is_control))
            .ok_or_else(|| io::Error::other("Invalid Host executable path"))?;
        let escaped = path
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
            .replace('$', "$$");
        let unit =
            include_str!("../../../apps/polar-station-linux/systemd/polar-tmux-host.service")
                .replace("/usr/bin/polar-station-host ", &format!("\"{escaped}\" "));
        Ok(format!("# Managed by Polar Station\n{unit}"))
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn invoke(&self, action: &str) -> io::Result<()> {
        use std::{
            process::Command,
            time::{Duration, Instant},
        };
        let previous = self.pid()?;
        #[cfg(target_os = "macos")]
        let mut cmd = {
            unsafe extern "C" {
                fn getuid() -> u32;
            }
            // SAFETY: getuid has no arguments or preconditions.
            let uid = unsafe { getuid() };
            let label = "com.polarealm.polar-station.host";
            let domain = format!("gui/{uid}");
            let job = format!("{domain}/{label}");
            let mut c = Command::new("/bin/launchctl");
            if action == "stop" {
                if !self.managed()? {
                    return Ok(());
                }
                c.args(["bootout", &job]);
            } else if action == "restart" {
                c.args(["kickstart", "-k", &job]);
            } else if Command::new("/bin/launchctl")
                .args(["print", &job])
                .output()?
                .status
                .success()
            {
                c.args(["kickstart", &job]);
            } else {
                c.args(["bootstrap", &domain]).arg(
                    self.0
                        .parent()
                        .unwrap()
                        .parent()
                        .unwrap()
                        .join("LaunchAgents")
                        .join(format!("{label}.plist")),
                );
            }
            c
        };
        #[cfg(not(target_os = "macos"))]
        let mut cmd = {
            let mut c = Command::new("/usr/bin/systemctl");
            if let Some(unit) = Self::system_unit()? {
                c.args([action, &unit]);
            } else {
                if action != "stop" {
                    self.ensure_user_unit()?;
                }
                c.args(["--user", action, "polar-tmux-host.service"]);
            }
            c
        };
        let output = cmd.output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "Host {action} failed ({}). {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let running = self.managed()?;
            if running == (action != "stop")
                && (action != "restart" || self.pid()?.is_some_and(|pid| Some(pid) != previous))
            {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(io::Error::other("Host state change timed out"));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn invoke(&self, _: &str) -> io::Result<()> {
        Err(io::Error::other("Host control unavailable"))
    }

    fn set_flag(&self, name: &str, follow: bool) -> io::Result<()> {
        let path = self.0.join(name);
        if follow {
            fs::create_dir_all(&self.0)?;
            match File::create_new(&path) {
                Ok(_) => Ok(()),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && path.try_exists()? => Ok(()),
                Err(e) => Err(e),
            }
        } else {
            match fs::remove_file(path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                result => result,
            }
        }
    }

    pub fn mark_managed(&self) -> io::Result<File> {
        fs::create_dir_all(&self.0)?;
        let f = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.0.join("managed.lease"))?;
        f.try_lock().map_err(io::Error::from)?;
        use std::io::Write;
        f.set_len(0)?;
        writeln!(&f, "{}", std::process::id())?;
        Ok(f)
    }

    pub fn managed(&self) -> io::Result<bool> {
        let f = match File::open(self.0.join("managed.lease")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            result => result?,
        };
        match f.try_lock_shared() {
            Ok(()) => Ok(false),
            Err(std::fs::TryLockError::WouldBlock) => Ok(true),
            Err(std::fs::TryLockError::Error(e)) => Err(e),
        }
    }

    fn lease_file(&self) -> io::Result<File> {
        fs::create_dir_all(&self.0)?;
        File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.0.join("desktop.lease"))
    }

    pub fn acquire_desktop(&self) -> io::Result<File> {
        let file = self.lease_file()?;
        file.lock_shared()?;
        Ok(file)
    }

    pub fn desktop_present(&self) -> io::Result<bool> {
        match self.lease_file()?.try_lock() {
            Ok(()) => Ok(false),
            Err(std::fs::TryLockError::WouldBlock) => Ok(true),
            Err(std::fs::TryLockError::Error(e)) => Err(e),
        }
    }

    pub fn wait_for_last_desktop(&self) -> io::Result<bool> {
        let lease = self.lease_file()?;
        lease.lock()?;
        self.follows_app()
    }
}


