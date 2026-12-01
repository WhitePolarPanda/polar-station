# Polar Station

Polar Station is a native workstation for terminals and coding agents on
macOS and Linux. Organize local and SSH workspaces, work with Codex, and use
voice input alongside your terminal.

## Why the Git history starts with a snapshot

We develop Polar Station in a larger monorepo and export the parts that are ready for public use. The first commit in a public snapshot contains the exported source. Earlier development history stays in the monorepo.

The export leaves out unfinished features and private security components. We may publish standalone libraries for SSH key storage and OAuth after they have undergone security testing. If an export includes material that should have stayed private, we may rebuild the public repository from a clean snapshot. When that happens, older commit links may stop working.

### 为什么公开仓库的 Git 历史从快照开始？

Polar Station 在一个更大的 monorepo 中开发。这里发布的是从中筛选出的开源代码。快照之前的开发记录保存在 monorepo 中，因此公开仓库看不到那段提交历史。

导出时会移除尚未成熟的功能，以及私有的安全组件。用于保存 SSH 密钥和处理 OAuth 的库还需要安全测试，以后可能单独开源。如果一次导出误带了应保留在私有仓库里的内容，我们可能会从干净快照重建公开仓库。重建后，旧提交链接可能失效。

## Releases

Stable builds will appear on the [Releases page](https://github.com/WhitePolarPanda/polar-station/releases). The first stable release is awaiting testing.

## License

First-party source is licensed under [AGPL-3.0-only](LICENSE).
