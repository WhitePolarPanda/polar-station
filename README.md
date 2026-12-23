**Attention is All You Need.**

In the age of AI, human attention has become the single scarcest resource. Mine included, so I am concentrating it.

You might notice some changes on my GitHub: I’ve archived a few older projects (now private) and just released two new open-source repositories. Alongside my learning theory research, I’ve decided to refocus my efforts on Polar Station—an open-source ADE designed to reduce the friction and cognitive tax of human-AI collaboration.

By building the foundational groundwork to harness the full potential of AI-facilitated work, I believe this endeavor will ultimately fuel all my other pursuits.

---

# Polar Station

Polar Station is a native workstation for terminals and coding agents on
macOS and Linux. Organize local and SSH workspaces, work with Codex, and use
voice input alongside your terminal.

**[Download for Mac](https://github.com/WhitePolarPanda/polar-station-release/releases) · [Quick Start](https://whitepolarpanda.github.io/polar-station-release/quick-start.html) · [User Guide](https://whitepolarpanda.github.io/polar-station-release/)**

After installation, press **⌘⌥0** to open **Setup & diagnostics**.

## SSH connections

- **Polar Private Key.** Use the Secure Enclave on a supported Mac or a
  compatible TPM on Linux. Scripts and coding agents have no private key
  file to copy. On Mac, you can require Touch ID at startup.
  [Test a backup sign-in](https://whitepolarpanda.github.io/polar-station-release/remote.html), then disable SSH password
  login where possible. If you keep it enabled, use a password manager to
  generate and store a unique, random password of at least 16 characters.
- **Built-in jump hosts and automatic reconnect.** Route connections through
  a bastion, race multiple configured routes, and reconnect automatically if
  the active route drops.
- **P-384 authentication and hybrid key exchange.** Polar Private Keys use
  ECDSA P-384 for SSH authentication. Polar SSH prefers the hybrid
  ML-KEM-768 + X25519 key exchange, followed by SNTRUP761 + X25519.
  OpenSSH profiles follow their own configuration.

## Why the Git history starts with a snapshot

We develop Polar Station in a larger monorepo and export the parts that are ready for public use. The first commit in a public snapshot contains the exported source. Earlier development history stays in the monorepo.

The export leaves out unfinished features and private security components. We may publish standalone libraries for SSH key storage and OAuth after they have undergone security testing. If an export includes material that should have stayed private, we may rebuild the public repository from a clean snapshot. When that happens, older commit links may stop working.

Development of Polar Station continues across public snapshots and repository rebuilds. In the full Polar Infrastructure platform, we plan to let users report issues and request features from within Polar Station, using a workflow designed for AI-assisted development.

Bookmark [whitepolarpanda.com](https://whitepolarpanda.com) to find Polar Station again if this repository moves or is rebuilt.

## Download and install

Download the [latest macOS release](https://github.com/WhitePolarPanda/polar-station-release/releases)
for **Apple Silicon Macs**. Open the DMG and drag Polar Station to Applications.
The release page lists supported macOS versions and known limitations.
Linux users can build from source using the instructions below.

## Before your first session

Create or select a local or SSH workspace. Use Settings to configure coding
agents and voice input. The selected target's tmux can be installed by Polar
Station. Codex account login and voice-service credentials remain yours to set
up. macOS asks for microphone permission when recording is first requested.

The iPhone Companion is currently unavailable in this public build.

## Build and contribute

Run `python3 build-macos.py --help` or `python3 build-linux.py --help`.
See [macOS](BUILD_MACOS.md) or [Linux](BUILD_LINUX.md) prerequisites and commands.
Both entries compile editable source, including ZIP downloads, using pinned
Ghostty and Godot sources.

Report problems in [Issues](https://github.com/WhitePolarPanda/polar-station/issues)
with your version, operating system and steps to reproduce.

## License

Polar Station's first-party code is licensed under the
[GNU Affero General Public License, version 3 only](LICENSE) (`AGPL-3.0-only`).
You may use, modify and redistribute it, including commercially, under these terms.
If you modify the program and users interact with that version remotely over
a network, you must prominently offer those users free access to its
Corresponding Source as described in section 13.

Third-party components retain their own terms. See the
[third-party notices](THIRD_PARTY_NOTICES.md).
Binary releases include full notices and source/rebuild directions.

## Trademarks

All trademark rights in the Polar Station name and polar bear logo are reserved.
The software license grants no trademark rights. You may refer to Polar Station
to describe the origin of a fork or compatibility with the project. Do not use
the name or logo to imply official sponsorship, endorsement or affiliation.
