//! One directory monitor per Host. Only subscribed, paired sockets get snapshots.
use anyhow::{ensure, Context, Result};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use polar_station_client::keyboard::pack::{self, Pack};
use serde_json::{json, Value};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::watch;

pub(super) struct Keyboards {
    dir: PathBuf,
    gate: Arc<std::sync::Mutex<()>>,
    snapshot: watch::Sender<Arc<Pack>>,
    worker: tokio::task::JoinHandle<()>,
}
impl Drop for Keyboards {
    fn drop(&mut self) {
        self.worker.abort()
    }
}
impl Keyboards {
    pub(super) fn open() -> Result<Self> {
        let dir = if let Some(dir) = std::env::var_os("POLAR_STATION_KEYBOARDS") {
            PathBuf::from(dir)
        } else {
            PathBuf::from(std::env::var_os("HOME").context("Missing Host home")?)
                .join(".config/polar-station/keyboards")
        };
        Self::at(dir)
    }
    pub(super) fn at(dir: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&dir)?;
        let parent = dir.parent().context("Invalid keyboard directory")?;
        let (signal, mut changed) = tokio::sync::mpsc::channel(1);
        let root = dir.clone();
        let mut watcher: RecommendedWatcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if let Ok(e) = event {
                    if !e.kind.is_access() && e.paths.iter().any(|p| p.starts_with(&root)) {
                        let _ = signal.try_send(());
                    }
                }
            })?;
        watcher.watch(parent, RecursiveMode::NonRecursive)?;
        watcher.watch(&dir, RecursiveMode::NonRecursive)?;
        let snapshot = watch::channel(Arc::new(pack::read(&dir)?.unwrap_or_else(Pack::builtin))).0;
        let gate = Arc::new(std::sync::Mutex::new(()));
        let reload_gate = gate.clone();
        let target = dir.clone();
        let current = snapshot.clone();
        let worker = tokio::spawn(async move {
            while changed.recv().await.is_some() {
                tokio::time::sleep(std::time::Duration::from_millis(180)).await;
                while changed.try_recv().is_ok() {}
                let _ = watcher.unwatch(&target);
                let _ = watcher.watch(&target, RecursiveMode::NonRecursive);
                let path = target.clone();
                let output = current.clone();
                let lock = reload_gate.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let Ok(_guard) = lock.lock() else { return };
                    match pack::read(&path) {
                        Ok(Some(pack)) => Self::publish(&output, pack),
                        Ok(None) => Self::publish(&output, Pack::builtin()),
                        Err(error) => tracing::warn!(%error,"Keeping previous keyboard layout"),
                    }
                })
                .await;
            }
        });
        Ok(Self {
            gate,
            dir,
            snapshot,
            worker,
        })
    }
    fn publish(tx: &watch::Sender<Arc<Pack>>, p: Pack) {
        tx.send_if_modified(|old| {
            if old.hash == p.hash {
                return false;
            }
            *old = Arc::new(p);
            true
        });
    }
    pub(super) fn subscribe(&self) -> watch::Receiver<Arc<Pack>> {
        self.snapshot.subscribe()
    }
    pub(super) fn apply(&self, args: &Value) -> Result<Value> {
        let expected = args["hash"].as_str().context("Expected layout hash")?;
        let action = args["action"].as_str().context("Missing action")?;
        if action == "watch" {
            return Ok(self.snapshot.borrow().reply(expected));
        }
        let _guard = self
            .gate
            .lock()
            .map_err(|_| anyhow::anyhow!("Keyboard store unavailable"))?;
        let previous = || pack::previous(&self.dir);
        if action == "previous" {
            return Ok(previous()?.reply(""));
        }
        let next = match action {
            "replace" => serde_json::from_value::<Pack>(args["pack"].clone())?,
            "restore" => {
                let old = previous()?;
                ensure!(args["source"] == old.hash, "Previous layout changed");
                old
            }
            _ => anyhow::bail!("Unknown keyboard operation"),
        };
        let disk = pack::read(&self.dir)?;
        let current = disk.clone().unwrap_or_else(Pack::builtin);
        ensure!(expected == current.hash, "Keyboard changed. Review again.");
        if disk.is_none() {
            pack::replace(&self.dir, "", &current)?;
        }
        pack::replace(&self.dir, expected, &next)?;
        let reply = json!({"hash":next.hash});
        Self::publish(&self.snapshot, next);
        Ok(reply)
    }
}


