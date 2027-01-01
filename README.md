<p align="center">
  <img src="screenshots/logo_tr.png" alt="lyrtui - lyrion music server in your terminal" width="500">
</p>

___

<p align="center">
<a href="https://github.com/hjelev/lyrtui/actions"><img src="https://github.com/hjelev/lyrtui/actions/workflows/release.yml/badge.svg" alt="Build Status"></a>&nbsp;<a href="https://crates.io/crates/lyrtui"><img src="https://img.shields.io/crates/v/lyrtui.svg" alt="Crates.io Version"></a>&nbsp;<a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License"></a>&nbsp;<a href="https://crates.io/crates/lyrtui"><img src="https://img.shields.io/crates/d/lyrtui.svg?label=crates%20downloads" alt="Crates.io Downloads"></a>&nbsp;<a href="https://github.com/hjelev/lyrtui/releases"><img src="https://img.shields.io/github/downloads/hjelev/lyrtui/total?color=2ea44f&label=github%20downloads" alt="GitHub Downloads"></a>
  <a href="https://cli.masoko.net/tools/lyrtui/"><img src="https://cli.masoko.net/badge/lyrtui.svg" alt="lyrtui on The Terminal Index"></a>
</p>

<p align="center">
<img src="https://img.shields.io/badge/Linux-FCC624?style=for-the-badge&logo=linux&logoColor=black" alt="Linux">&nbsp;<img src="https://img.shields.io/badge/macOS-000000?style=for-the-badge&logo=apple&logoColor=white" alt="macOS">&nbsp;<img src="https://img.shields.io/badge/Windows-0078D6?style=for-the-badge&logo=windows&logoColor=white" alt="Windows">
</p>

<p align="center"><strong>Runs on Linux, macOS and Windows.</strong></p>

![lyrtui Demo](screenshots/lyrtui.gif)

<details>
  <summary>Show screenshots</summary>
  <img src="screenshots/screenshot.png"   alt="lyrtui screenshot 1" width="1024"/>
  <img src="screenshots/screenshot-1.png" alt="lyrtui screenshot 2" width="1024"/>
  <img src="screenshots/screenshot-2.png" alt="lyrtui screenshot 3" width="1024"/>
  <img src="screenshots/screenshot-3.png" alt="lyrtui screenshot 4" width="1024"/>
  <img src="screenshots/screenshot-4.png" alt="lyrtui screenshot 5" width="1024"/>
  <img src="screenshots/screenshot-5.png" alt="lyrtui screenshot 6" width="1024"/>
  <img src="screenshots/screenshot-6.png" alt="lyrtui screenshot 7" width="1024"/>
  <img src="screenshots/screenshot-7.png" alt="lyrtui screenshot 8" width="1024"/>
</details>


A fast, keyboard and mouse driven terminal UI for [Lyrion Music Server](https://lyrion.org/) (formerly Logitech Media Server / Squeezebox Server), written in Rust.

Browse and search your music library, internet radio, and installed streaming apps (Spotify, Deezer ...). Control playback across multiple players with sync and global-volume support; and enjoy a now-playing panel with inline album art that adapts the UI's accent color to the current cover. Full mouse support throughout — click to navigate, play, seek the progress bar, adjust volume, manage queues, sync players, and edit server settings — while every action also has a keyboard shortcut. It auto-discovers your server on the local network and reconnects gracefully when it goes away.

## Features

- Browse your music library: Artists → Albums → Tracks, or jump straight to All Tracks
- **Cover-art thumbnails** in every library list — albums use their real cover art (via the LMS coverid, not the placeholder), artists/album-artists show a representative cover resolved from one of their albums, and folders show the cover of their first track (descending through subfolders for multi-disc/discography layouts)
- **Recently Played Artists** — quickly jump back to artists you've been listening to, sorted by last played
- **New Music** — browse recently added albums at a glance
- **Random Mix** (My Music → Random Mix) — start an endless Random Songs / Albums / Artists / Years mix on the active player, stop it, and see which mix is running (needs the server's *Random Mix* plugin enabled)
- **Don't Stop The Music** — pick what the player keeps playing when the queue runs out (any provider or favourite the server offers, or Disabled), from the same Random Mix menu
- **Search** your music library (artists, albums, tracks, playlists) — type a query, press Enter, then drill in or play results directly
- **Local filter** (`/`) — instantly narrow the list you're already viewing (any library list, the queue, radio, apps, favourites). Type to filter live by title and artist; `Esc` or `Backspace` restores the full list, and changing views clears it automatically. Press `↓` to move from the filter box into the results; press `↑` at the top result to jump back into the filter box
- Browse and play internet radio via Lyrion's radio services (TuneIn, etc.) with full hierarchical navigation
- Browse and play installed Lyrion apps (Spotify, Deezer, Bandcamp, Podcasts, etc.) with the same hierarchical navigation — shows a **Loading...** indicator while fetching remote content so navigation never blocks
- View, jump to and reorder (`J` / `K`) items in the playback queue, and save it as a playlist (`w`)
- **Go to album / artist** (`o` / `O`, or from the action menu) of the selected song, or of the playing one. For streams they are looked up in your library by name
- **Jump to a letter** (`g`, then the letter) in long lists
- **Sleep timer** (`z`) for the active player
- Select and switch between multiple players; toggle player power on/off
- **Player sync** — click the `⇄` sync button next to any player in the Players view to open a sync modal; check/uncheck other players to join or leave a sync group; confirms or cancels with keyboard or mouse
- **Global volume control** — toggle a persistent checkbox in the Players view to make `+`/`-` adjust all players simultaneously from any screen; a globe icon (◎) appears in the status panel when active
- Playback controls: play/pause, stop, next, previous, seek, volume up/down (keyboard and mouse)
- The bottom line shows the keys that work in the current view, and any error in red
- Toggle **shuffle** (`s`) and cycle **repeat** modes (`r`): off → one → all → repeat-all
- Expanded now-playing panel with album art that **dynamically fills the available height** — the Now Playing bar scales to ~1/3 of the terminal height so the cover art grows when you expand your terminal; below 30 rows it shrinks to three lines to leave room for the list (supports Kitty, Sixel, iTerm2, and halfblock protocols — auto-detected)
- **Adaptive theme** — accent color is auto-generated from the current track's album art and applied to the progress bar and UI borders
- Live now-playing bar with progress and volume display
- Scrollbar in the navigation panel for long lists
- In-app server configuration with full mouse support — changes apply immediately without restart
- **Auto-discovery** — automatically finds a Lyrion server on the local network via UDP broadcast on startup; open config (`c`) and press **[ Scan Servers ]** to discover all available servers and pick one from the list
- Optional **Nerd Font icons** throughout the UI (toggle in config)
- Add any selected track, album, artist, or radio stream to the queue with `a` (non-destructive append)
- In-app help screen listing all keyboard shortcuts
- App version shown in the top border of the help and config screens
- Graceful reconnection when the server is unreachable
- **Cross-platform** — runs natively on Linux, macOS, and Windows

<details>
<summary><strong>Requirements</strong></summary>

- A running [Lyrion Music Server](https://lyrion.org/) instance (default: `localhost:9000`)
- (Optional) A terminal that supports one of: Kitty graphics protocol, Sixel, iTerm2 inline images, or Unicode halfblocks (fallback — works everywhere)
- (Optional) A [Nerd Font](https://www.nerdfonts.com/) for icon support

</details>

<details>
<summary><strong>Installation</strong></summary>

### Install via cargo

```sh
cargo install lyrtui
```

### Install prebuilt binaries via Homebrew

```sh
brew install hjelev/tap/lyrtui
```

### Build from source
```sh
git clone https://github.com/hjelev/lyrtui
cd lyrtui
cargo build --release
# binary at: target/release/lyrtui
```

### Use the installer from the releases page

Download from the [releases page](https://github.com/hjelev/lyrtui/releases) and run it. This will place the `lyrtui` binary in your system's PATH.

</details>

<details>
<summary><strong>Usage</strong></summary>

```sh
lyrtui
```

On first launch, lyrtui broadcasts a UDP discovery packet to find a Lyrion server on the local network. If discovery fails or the server is on a different subnet, press `c` to open the configuration menu and set the correct host and port. Settings are saved to `~/.config/lyrtui/config.toml`.

### Command-line options

| Flag | Description |
|------|-------------|
| `-h`, `--help` | Print help and exit |
| `-v`, `--version` | Print version and exit |
| `-i`, `--info` | Print saved config and live server/player info, then exit |
| `-p`, `--play-pause` | Toggle play/pause on the default player |
| `--next` | Skip to the next track |
| `--prev` | Go to the previous track |

The playback flags (`-p`, `--next`, `--prev`) target the `default_player` from config, or the first available player if none is set. They print the affected track name and exit without opening the TUI — useful for binding to media keys or shell aliases.

### Mouse support

- **Left click** on a sidebar item — navigate to that section
- **Left click** on the `⇄` sync button next to a player (Players view) — opens the sync modal to manage that player's sync group
- **Left click** on a queue entry — play it
- **Left click** on a playable item (track, playlist search result, radio stream) — opens an action menu:
  - **Play now** — immediately start playing
  - **Play next** — insert after the current track
  - **Add to end of queue** — append to the queue
  - **Add to favourites** — save to LMS favourites
  - **Go to album** / **Go to artist** — open it in the library (for library songs)
  - **Add [album/folder] to queue** — add the whole parent album or radio/app/favourites folder (shown when applicable)
- **Double-click** on a playable item — play immediately (skips the menu)
- **Left click** on a navigable item (artist, album, radio folder) — navigate into it (unchanged)
- **Left click** on the volume `−` / `+` buttons in the now-playing bar — adjust volume
- **Left click** on a player's volume bar (Players view) — set that player's volume; on its volume icon — mute / unmute it. The *Global vol* icon mutes every player, or unmutes them all if none can be heard
- **Left click** on the shuffle or repeat buttons — toggle/cycle playback mode
- **Left click** on the progress bar (now-playing bar or full-art view) — seek the current track to that position
- **Left click** on the `Navigation` title (sidebar header) — opens a "Close lyrtui?" confirmation dialog (mouse-only; pressing `q` still quits directly)
- **Right click** anywhere — go back (same as `Esc` / `h`)
- **Scroll wheel** — scroll the list under the cursor

The action menu can be navigated with `↑`/`↓` (or `j`/`k`), confirmed with `Enter`, and dismissed with `Esc` or a click outside.

### Keyboard shortcuts

| Key | Action |
|-----|--------|
| `j` / `↓` | Move down |
| `k` / `↑` | Move up |
| `PgDn` / `PgUp` | Move down / up by a page |
| `Home` | Jump to top of list |
| `End` | Jump to bottom of list |
| `g` + letter | Jump to the entries starting with that letter; repeat for the next one |
| `o` / `O` | Go to the album / artist of the selected song, else of the playing one |
| `Enter` / `l` | Select / navigate; opens action menu on playable items |
| `Esc` / `h` | Back |
| `←` / `→` | Focus sidebar / list (in Players view: volume down / up) |
| `Space` | Play / pause |
| `S` | Stop |
| `n` | Next track |
| `p` | Previous track |
| `,` / `.` | Seek 10 seconds back / forward (not in live streams) |
| `+` / `=` | Volume up |
| `-` | Volume down |
| `s` | Toggle shuffle (in Players view: open the sync modal) |
| `r` | Cycle repeat mode (off → one → all → repeat-all) |
| `a` | Add selected item to queue |
| `d` / `Del` | Remove selected item from queue |
| `x` | Clear queue |
| `J` / `K` | Move the selected song down / up (in the queue) |
| `w` | Save the queue as a playlist (in Queue view) |
| `z` | Sleep timer for the active player |
| `[` / `]` | Cycle search scope prev / next (in Search view) |
| `/` | Filter the current list — type to narrow live, `Esc` / `Backspace` to clear |
| `m` | Mute / unmute the active player |
| `t` | Toggle player power (in Players view) |
| `1`–`8` | Jump directly to sidebar section by number |
| `Space` | Toggle sync checkbox (in sync modal) |
| `Tab` | Switch between sidebar and list; next scope while typing a search; player list / buttons in the sync modal |
| `c` | Open server configuration |
| `?` | Open the help screen |
| `` ` `` | Toggle Big Art Mode (`Esc` also leaves it, `1`–`8` leaves it and opens that section) |
| `Esc` `Esc` | Double-press to open the "Close lyrtui?" dialog |
| `q` | Quit |
| `Ctrl-c` | Quit from anywhere, including text fields and dialogs |

### Configuration

The config file lives at `~/.config/lyrtui/config.toml`:

```toml
host = "localhost"
port = 9000
default_player = ""          # optional: player ID to select on startup (updated when you pick a player)
use_nerd_icons = false       # set to true if your terminal uses a Nerd Font
auto_discover = true         # broadcast UDP to find LMS on startup
broadcast_mask = "255.255.255.255"  # subnet for discovery broadcast
global_volume_control = true # enable global volume control (globe icon in status panel when active)
full_art_mode = false        # start in big art mode 
disable_auto_colors = false  # disable adaptive theme colors extracted from album art
username = ""                # optional: LMS HTTP basic auth username
password = ""                # optional: LMS HTTP basic auth password
theme = "auto"               # terminal background: "light", "dark", or "auto" (detect it at startup)
image_protocol = ""          # override image protocol: "kitty", "sixel", "iterm2", "halfblocks", or "" (auto-detect)
```

You can edit this file directly or use the in-app config menu (`c`). Inside the menu, move between fields with the arrow keys (`↑`/`↓` or `←`/`→`) or `Tab`, press `Enter` to edit a field or toggle a setting, and click any field with the mouse. On the image-protocol selector, `←`/`→` cycle the value.

The config file is saved with owner-only permissions (`0600`) on Unix because it may contain your password in plain text.

#### Auto-discovery

When `auto_discover = true` (the default), lyrtui sends a SLIM-protocol UDP broadcast on port 3483 at startup. The configured `host` is kept if that server answers; otherwise the first server that does is used instead. Turn this off to only ever connect to the configured `host`. Set `broadcast_mask` to a subnet address (e.g. `192.168.1.255`) if your server is on a different interface.

#### Nerd Font icons

Set `use_nerd_icons = true` to enable Nerd Font glyphs in the sidebar, now-playing bar, search box, and library lists (artist/album icons and volume indicator). With Nerd Fonts enabled, the progress bar, player volume bars, and the now-playing media control buttons also render with rounded "pill" ends for a softer, cohesive look. Requires a [Nerd Font](https://www.nerdfonts.com/) installed in your terminal.

#### Adaptive theme

lyrtui extracts a dominant color from the current track's album art and uses it as the accent color for the progress bar, UI borders, and scrollbars. No configuration required — it updates automatically when the track changes.

#### Troubleshooting

If the server rejects your credentials (HTTP 401), lyrtui shows **"Authentication failed — press c to edit config"** instead of a generic "Disconnected" message. Set `username`/`password` in the config menu.

Your username and password are only ever sent to the configured server, never to third-party hosts that serve artwork.

If the input stream floods with events lyrtui can't act on (e.g. a detached terminal/SSH
session or garbled escape sequences), the app exits cleanly rather than spinning a CPU core.
Set `LYRTUI_DEBUG_EVENTS=1` to log dropped-event diagnostics to `<tmpdir>/lyrtui-events.log`
(e.g. `/tmp/lyrtui-events.log`) for inspection.

</details>

<details>
<summary><strong>Architecture</strong></summary>

```
main.rs       — terminal init, event loop, action dispatch
app.rs        — all mutable state; AppMsg channel types
ui.rs         — pure ratatui rendering (no async, no side effects)
api.rs        — all JSON-RPC calls via reqwest
events.rs     — crossterm key events → Action enum
handlers.rs   — action handlers; mouse event routing
background.rs — background polling task (now-playing, queue sync)
config.rs     — TOML config load/save
discovery.rs  — UDP broadcast discovery for LMS servers
utils.rs      — shared helpers
```

Network I/O runs in background `tokio` tasks and communicates with the UI via `mpsc` channels. The render loop never blocks on I/O.

Cover-art thumbnails are kept in a bounded cache (300 entries, least-recently-shown evicted first), so browsing a large library doesn't keep growing memory. Thumbnails that failed to load while the server was unreachable are retried after reconnecting.

Large lists (e.g. *All Tracks* with thousands of entries) stay fluid because navigation cost is independent of both list length and image-load state: each frame builds only the rows in the visible window (not the whole list), and cover-art thumbnails are fully resized **and** encoded for the terminal in the background task before being handed to the UI — so the draw call never blocks waiting for an image to encode.

</details>

<details>
<summary><strong>Development</strong></summary>

```sh
cargo run           # run with debug build
cargo test          # run tests
cargo clippy -- -D warnings   # lint (warnings are errors)
```

CI (`.github/workflows/ci.yml`) runs clippy, the test suite and a release build on every push to `main` and on pull requests.

</details>
