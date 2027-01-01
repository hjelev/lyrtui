# Configuration

Press `c` in the app to edit the settings; changes apply without a restart. Move between fields with the arrow keys or `Tab`, and press `Enter` to edit a field or toggle a setting. You can also click any field. On the image-protocol selector, `←` / `→` change the value.

## Config file

You can also edit the file directly:

| System | Path |
|--------|------|
| Linux | `~/.config/lyrtui/config.toml` |
| macOS | `~/Library/Application Support/lyrtui/config.toml` |
| Windows | `%APPDATA%\lyrtui\config.toml` |

`lyrtui --info` prints the path in use. The values below are the defaults:

```toml
host = "localhost"
port = 9000
default_player = ""          # optional: player ID to select on startup (updated when you pick a player)
use_nerd_icons = false       # set to true if your terminal uses a Nerd Font
auto_discover = true         # broadcast UDP to find LMS on startup
broadcast_mask = "255.255.255.255"  # subnet for discovery broadcast
global_volume_control = false # make +/- change all players at once
full_art_mode = false        # start in Big Art Mode
disable_auto_colors = false  # disable adaptive theme colors extracted from album art
accent_lightness = 65        # lightness of the accent color, 10-90
username = ""                # optional: LMS HTTP basic auth username
password = ""                # optional: LMS HTTP basic auth password
theme = "auto"               # terminal background: "light", "dark", or "auto" (detect it at startup)
image_protocol = "auto"      # "auto" (detect it), "kitty", "sixel", "iterm2", or "halfblocks"
```

On Unix the file is saved with owner-only permissions (`0600`), because it may contain your password in plain text.

## Auto-discovery

When `auto_discover = true` (the default), lyrtui sends a SLIM-protocol UDP broadcast on port 3483 at startup. The configured `host` is kept if that server answers; otherwise the first server that does is used instead. Turn this off to only ever connect to the configured `host`. Set `broadcast_mask` to a subnet address (e.g. `192.168.1.255`) if your server is on a different interface.

To choose between several servers, open the config menu (`c`) and press **[ Scan Servers ]**.

## Album art

lyrtui detects whether your terminal supports the Kitty, Sixel or iTerm2 image protocol, and falls back to Unicode halfblocks, which work everywhere. On Windows, `auto` always uses halfblocks. Set `image_protocol` to override the choice.

## Nerd Font icons

Set `use_nerd_icons = true` to show Nerd Font glyphs in the sidebar, now-playing bar, search box and library lists, and to draw the progress bar, volume bars and media buttons with rounded ends. Your terminal must use a [Nerd Font](https://www.nerdfonts.com/).

## Adaptive theme

lyrtui takes a dominant color from the current album art and uses it for the progress bar, borders and scrollbars. Set `disable_auto_colors = true` to turn this off.

## Troubleshooting

**No server found.** If the server is on a different subnet, discovery cannot reach it. Press `c` and set the host and port.

**"Authentication failed — press c to edit config".** The server rejected your credentials (HTTP 401). Set the username and password in the config menu. They are only ever sent to the configured server, never to third-party hosts that serve artwork.

**lyrtui exits by itself.** It quits when the input stream floods with events it can't act on, such as from a detached terminal or SSH session, rather than spinning a CPU core. Set `LYRTUI_DEBUG_EVENTS=1` to log the dropped events to `lyrtui-events.log` in the system temp directory (e.g. `/tmp/lyrtui-events.log`).
