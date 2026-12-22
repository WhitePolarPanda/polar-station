"""Rebuild the pinned Codex dependency from official sources."""
from __future__ import annotations

import fcntl
import hashlib
import os
from pathlib import Path
import re
import subprocess
import tempfile

UPSTREAM = "https://github.com/openai/codex.git"
LOCAL = "file:///polar/codex.git"
BUILDER = "Polar Station"


def patch_queue(root: Path, manifest: dict) -> list[bytes]:
    """Check the exact bytes supplied to Git, including on warm builds."""
    for key in ("base_rev", "patched_tree", "patched_rev"):
        if not re.fullmatch("[0-9a-f]{40}", manifest.get(key, "")):
            raise ValueError(f"invalid Codex {key}")
    if manifest["repository"] != UPSTREAM or not re.fullmatch(r"rust-v[0-9]+\.[0-9]+\.[0-9]+", manifest["base_tag"]):
        raise ValueError("expected the official Codex repository and a fixed release tag")
    directory = root / "patches/codex" / manifest["base_tag"]
    queue = []
    previous = 0
    for entry in manifest["patches"]:
        if entry["kind"] != "upstream-source" or entry["status"] != "required":
            continue
        path = root / entry["replay_patch"]
        # A distribution may select a subset without renaming reviewed patches.
        prefix = re.match(r"([0-9]{4})-", path.name)
        if (path.parent != directory or path.resolve() != path
                or not prefix or int(prefix[1]) <= previous
                or entry["last_replayed_upstream_rev"] != manifest["base_rev"]):
            raise ValueError(f"unexpected Codex patch order, path or revision: {path}")
        previous = int(prefix[1])
        data = path.read_bytes()
        if hashlib.sha256(data).hexdigest() != entry["replay_patch_sha256"]:
            raise ValueError(f"Codex patch digest mismatch: {path}")
        queue.append(data)
    if not queue:
        raise ValueError("empty local Codex patch queue")
    return queue


def snapshot(root: Path, home: Path, manifest: dict, offline: bool, *, inspect_only: bool = False) -> tuple[Path, str, str]:
    queue = patch_queue(root, manifest)
    base = manifest["base_rev"]
    cache = home / "polar-codex"
    cache.mkdir(parents=True, exist_ok=True)
    objects = cache / f"{base}.git"
    with (cache / f"{base}.lock").open("a") as lock, tempfile.TemporaryDirectory(dir=cache) as temp:
        fcntl.flock(lock, fcntl.LOCK_EX)
        env = dict(os.environ, GIT_INDEX_FILE=str(Path(temp) / "index"), GIT_NO_REPLACE_OBJECTS="1")
        for key in ("GIT_DIR", "GIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_OBJECT_DIRECTORY",
                    "GIT_ALTERNATE_OBJECT_DIRECTORIES"):
            env.pop(key, None)

        def git(*args: str, data: bytes | None = None) -> str:
            return subprocess.check_output(["git", "--git-dir", str(objects), *args],
                                           input=data, env=env).decode().strip()

        if not (objects / "HEAD").exists():
            git("init", "--quiet", "--bare", "--object-format=sha1")
        if not git("cat-file", "--batch-check", data=f"{base}\n".encode()).startswith(f"{base} commit "):
            if offline:
                raise ValueError(f"missing offline Codex base {base}, prepare it once with network access")
            git("fetch", "--no-tags", "--depth=1", UPSTREAM, f"{base}:refs/polar/base")
        git("read-tree", base)
        for patch in queue:
            git("apply", "--cached", "--whitespace=error", "-", data=patch)
        tree = git("write-tree")
        # A parentless commit keeps Cargo independent of the upstream shallow history.
        identity = f"{BUILDER} <build@polar.invalid> 1000000000 +0000"
        raw = (f"tree {tree}\nauthor {identity}\ncommitter {identity}\n\n"
               f"Codex source {base} with {BUILDER} patches\n")
        revision = git("hash-object", "-w", "-t", "commit", "--stdin", data=raw.encode())
        if inspect_only:
            return objects, tree, revision
        if tree != manifest["patched_tree"]:
            raise ValueError(f"Codex tree mismatch after replay: {tree}")
        if revision != manifest["patched_rev"]:
            raise ValueError(f"Codex snapshot revision mismatch: {revision}")
        git("update-ref", "--no-deref", "HEAD", revision)
    return objects, tree, revision


def cargo_environment(environment, objects: Path, home: Path) -> dict[str, str]:
    # Scope the logical file URL to Cargo. Never edit global Git settings.
    env = dict(environment, CARGO_HOME=str(home), CARGO_NET_GIT_FETCH_WITH_CLI="true")
    index = int(env.get("GIT_CONFIG_COUNT", "0"))
    env["GIT_CONFIG_COUNT"] = str(index + 1)
    env[f"GIT_CONFIG_KEY_{index}"] = f"url.{objects.as_uri()}.insteadOf"
    env[f"GIT_CONFIG_VALUE_{index}"] = LOCAL
    return env


PIN = {
    "base_rev": "def35dcf1e9d26e96d542cbe87d9db15d088cb6b",
    "base_tag": "rust-v0.179.0",
    "patched_rev": "759c2533ef3b047698ced83321617bc0585d2617",
    "patched_tree": "d30150781f62a25b159559a9b4f874841d9aaee5",
    "patches": [
        {
            "kind": "upstream-source",
            "status": "required",
            "replay_patch": "patches/codex/rust-v0.179.0/0001-independent-auth-home.patch",
            "replay_patch_sha256": "fd637aefc02e84a6c1fab1e24cb5c4565482c6294b7202e00c06c127b136e6b2",
            "last_replayed_upstream_rev": "def35dcf1e9d26e96d542cbe87d9db15d088cb6b"
        },
        {
            "kind": "upstream-source",
            "status": "required",
            "replay_patch": "patches/codex/rust-v0.179.0/0002-frameless-session-closed.patch",
            "replay_patch_sha256": "7886bfd982143e06f5f3468c5ce38331bb84d66274de009f1c349c8135bfe0c6",
            "last_replayed_upstream_rev": "def35dcf1e9d26e96d542cbe87d9db15d088cb6b"
        },
        {
            "kind": "upstream-source",
            "status": "required",
            "replay_patch": "patches/codex/rust-v0.179.0/0003-embedded-unix-listener.patch",
            "replay_patch_sha256": "e881f4e19034bbaa8d176ec4dc57038f84fd17341e6b1f35b9bb423c6b4fb5d5",
            "last_replayed_upstream_rev": "def35dcf1e9d26e96d542cbe87d9db15d088cb6b"
        },
        {
            "kind": "upstream-source",
            "status": "required",
            "replay_patch": "patches/codex/rust-v0.179.0/0004-retire-rpc-waiters.patch",
            "replay_patch_sha256": "2dea8a9250914272e934405c323803d42fca190a8032445e970372cbeb1c9739",
            "last_replayed_upstream_rev": "def35dcf1e9d26e96d542cbe87d9db15d088cb6b"
        }
    ]
}


def configure(root, env):
    home = Path(env.get("CARGO_HOME", "~/.cargo")).expanduser().resolve()
    pin = dict(PIN, repository=UPSTREAM)
    objects, _, _ = snapshot(root.resolve(), home, pin, env.get("CARGO_NET_OFFLINE") == "true")
    return cargo_environment(env, objects, home)
