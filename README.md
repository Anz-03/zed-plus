# Zed+ (`zed-plus`) — Unofficial Enhanced Fork of Zed with Seamless VS Code Migration

> **Notice:** **Zed+** ([`Anz-03/zed-plus`](https://github.com/Anz-03/zed-plus)) is an unofficial community fork of [Zed](https://github.com/zed-industries/zed) (based on stable release `v1.32.0`), not affiliated with or endorsed by Zed Industries, Inc. Licensed under **GPL-3.0-or-later** (see [`LICENSE-GPL`](./LICENSE-GPL) and [`LICENSE-APACHE`](./LICENSE-APACHE)).

---

## Why Zed+? (Seamless VS Code Migration + Native Speed)

Zed+ combines Zed's native GPU-accelerated Rust performance with **drop-in VS Code workflow & configuration compatibility**, so teams migrating from VS Code don't have to rewrite project configs or relearn their muscle memory:

- **Drop-In `.code-workspace` & `.vscode/` Compatibility**:
  - Open `.code-workspace` files directly (`folders`, `settings`, `tasks`, `launch`) — converts and persists workspace `.zed/` configs automatically, with full `${workspaceFolder}` / `${workspaceFolder:<name>}` expansion.
  - Automatic `.vscode/settings.json` support with priority **`.zed/settings.json` > `.vscode/settings.json` > Zed user/default settings**, including **`clangd.path`**, **`clangd.arguments`**, **`clangd.fallbackFlags`**, editor formatting, and file exclusions (with one-time notification when `.vscode/settings.json` is active).
  - Native `.vscode/tasks.json` and `.vscode/launch.json` conversion and hot-reload.
- **VS Code-Parity Multi-Repository & Worktree Git Panel**:
  - Multi-repository Source Control view with nested Git Worktree grouping, same-name repo disambiguation, 22px list density, section change badges, and adaptive mini GitGraph timeline.
- **VS Code UI & Ergonomics**:
  - Centered Command Center search bar & modal alignment, VS Code Light Modern / Codicons polish, Status Bar **Notification Center** (retaining toast & error history), and macOS Option-key shortcut / IME fixes.
- **Universal Runtime Localization (`zh-CN` & 14 Locales)**:
  - Integrated via [`LI-NA/zed-i18n`](https://github.com/LI-NA/zed-i18n).
- **Lean macOS Binary (WebRTC / LiveKit Stripped)**:
  - Replaced with built-in mock client and no-op echo canceller for smaller binaries and zero WebRTC dependency.

---

## Installation (macOS Apple Silicon)

Download the latest `Zed+-*-macos-arm64.zip` from [GitHub Releases](https://github.com/Anz-03/zed-plus/releases), unzip `Zed+.app`, and move it to `/Applications/`:

```zsh
xattr -cr /Applications/Zed+.app
open /Applications/Zed+.app
```

---

## Building from Source

- [Building Zed for macOS](./docs/src/development/macos.md)
- [Building Zed for Linux](./docs/src/development/linux.md)
- [Building Zed for Windows](./docs/src/development/windows.md)

```zsh
cargo build --release -p zed --bin zed
```

---

## Credits & Licensing

- **Upstream**: [Zed Industries (`zed-industries/zed`)](https://github.com/zed-industries/zed) (`v1.32.0`)
- **Multi-Repository Git Panel**: Ported from [`@jadsonbr/zed`](https://github.com/jadsonbr/zed) (`feat/multi-repository-git-panel`, Discussion #52191)
- **Localization**: [`LI-NA/zed-i18n`](https://github.com/LI-NA/zed-i18n)
- **License**: **GPL-3.0-or-later**, with Apache-2.0 components where marked.
