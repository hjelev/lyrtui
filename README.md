<p align="center">
  <img src="screenshots/logo.png" alt="lyrtui - lyrion music server in your terminal" width="500">
</p>

<p align="center">
<a href="https://github.com/hjelev/lyrtui/actions"><img src="https://github.com/hjelev/lyrtui/actions/workflows/release.yml/badge.svg" alt="Build Status"></a>&nbsp;<a href="https://crates.io/crates/lyrtui"><img src="https://img.shields.io/crates/v/lyrtui.svg" alt="Crates.io Version"></a>&nbsp;<a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License"></a>&nbsp;<a href="https://crates.io/crates/lyrtui"><img src="https://img.shields.io/crates/d/lyrtui.svg?label=crates%20downloads" alt="Crates.io Downloads"></a>&nbsp;<a href="https://github.com/hjelev/lyrtui/releases"><img src="https://img.shields.io/github/downloads/hjelev/lyrtui/total?color=2ea44f&label=github%20downloads" alt="GitHub Downloads"></a>
  <a href="https://cli.masoko.net/tools/lyrtui/"><img src="https://cli.masoko.net/badge/lyrtui.svg" alt="lyrtui on The Terminal Index"></a>
</p>

<p align="center">
A fast, keyboard and mouse driven terminal UI for <a href="https://lyrion.org/">Lyrion Music Server</a><br>
(formerly Logitech Media Server / Squeezebox Server), written in Rust.<br>
<strong>Runs on Linux, macOS and Windows.</strong>
</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="docs/usage.md">Usage</a> ·
  <a href="docs/configuration.md">Configuration</a> ·
  <a href="http://masoko.net/lyrtui/#screenshots">Screenshots</a> ·
  <a href="CHANGELOG.md">Changelog</a>
</p>

![lyrtui Demo](screenshots/lyrtui.gif)

## Features

- **Your whole library** — artists, albums, tracks, folders and playlists, with cover-art thumbnails in every list
- **Radio and streaming apps** — TuneIn, Spotify, Deezer, Bandcamp, podcasts and anything else installed on your server
- **Search and filter** — search the whole library, or press `/` to narrow the list you are looking at
- **Queue control** — reorder, save as a playlist, play next, or keep going with Random Mix and Don't Stop The Music
- **Multi-room** — switch players, sync them, and change every volume at once
- **Album art** — inline covers (Kitty, Sixel, iTerm2 or halfblocks), a Big Art Mode, and an accent color taken from the current cover
- **Keyboard and mouse** — everything has a shortcut, and nearly everything is clickable
- **Zero setup** — finds your server on the local network and reconnects when it goes away

See the [usage guide](docs/usage.md) for the details.

## Install

```sh
# Homebrew
brew install hjelev/tap/lyrtui

# Cargo: compile it, or download the prebuilt binary
cargo install lyrtui
cargo binstall lyrtui

# Arch Linux (AUR, community maintained)
yay -S lyrtui-bin

# Debian 12+, Ubuntu 22.04+, 64-bit Raspberry Pi OS
curl -LO "https://github.com/hjelev/lyrtui/releases/latest/download/lyrtui-$(dpkg --print-architecture).deb"
sudo apt install ./lyrtui-*.deb

# Nix (flake): run without installing
nix run github:hjelev/lyrtui

# Installer script (Linux, macOS)
curl -LsSf https://github.com/hjelev/lyrtui/releases/latest/download/lyrtui-installer.sh | sh
```

```powershell
# Installer script (Windows)
irm https://github.com/hjelev/lyrtui/releases/latest/download/lyrtui-installer.ps1 | iex
```

Prebuilt binaries are on the [releases page](https://github.com/hjelev/lyrtui/releases). To build from source, see [development](docs/development.md).

You need a running [Lyrion Music Server](https://lyrion.org/). A terminal with image support and a [Nerd Font](https://www.nerdfonts.com/) are optional.

## Quick start

```sh
lyrtui
```

lyrtui looks for a server on your local network. If it finds none, press `c` and enter the host and port.

| Key | Action |
|-----|--------|
| `↑` `↓` / `j` `k` | Move |
| `Enter` / `Esc` | Open / back |
| `Tab` | Switch between sidebar and list |
| `Space` | Play / pause |
| `n` / `p` | Next / previous track |
| `+` / `-` | Volume |
| `a` | Add to queue |
| `/` | Filter the current list |
| `` ` `` | Big Art Mode |
| `?` | Show all shortcuts |
| `q` | Quit |

You can also control playback without opening the UI, for example from media keys: `lyrtui --play-pause`, `--next`, `--prev`.

## Documentation

- [Usage](docs/usage.md) — views, all keyboard shortcuts, mouse support, command-line options
- [Configuration](docs/configuration.md) — config file, discovery, icons, theme, troubleshooting
- [Development](docs/development.md) — building, testing, architecture
- [Changelog](CHANGELOG.md)

## License

[MIT](LICENSE). Not affiliated with Lyrion Music Server or Logitech.
