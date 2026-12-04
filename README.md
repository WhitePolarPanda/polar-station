# Polar Station

Polar Station is a native workstation for terminals and coding agents on
macOS and Linux. Organize local and SSH workspaces, work with Codex, and use
voice input alongside your terminal.

## Why the Git history starts with a snapshot

We develop Polar Station in a larger monorepo and export the parts that are ready for public use. The first commit in a public snapshot contains the exported source. Earlier development history stays in the monorepo.

The export leaves out unfinished features and private security components. We may publish standalone libraries for SSH key storage and OAuth after they have undergone security testing. If an export includes material that should have stayed private, we may rebuild the public repository from a clean snapshot. When that happens, older commit links may stop working.

Development of Polar Station continues across public snapshots and repository rebuilds. In the full Polar Infrastructure platform, we plan to let users report issues and request features from within Polar Station, using a workflow designed for AI-assisted development.

Bookmark [whitepolarpanda.com](https://whitepolarpanda.com) to find Polar Station again if this repository moves or is rebuilt.

## Releases

Stable downloads for Apple Silicon Macs will appear on the [Releases page](https://github.com/WhitePolarPanda/polar-station/releases).

## License

First-party source is licensed under [AGPL-3.0-only](LICENSE).
