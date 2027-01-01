# Usage

- [Views and features](#views-and-features)
- [Keyboard shortcuts](#keyboard-shortcuts)
- [Mouse support](#mouse-support)
- [Command-line options](#command-line-options)

Press `?` in the app to see the shortcuts. The bottom line shows the keys that work in the current view, and any error in red.

## Views and features

### Library

- Browse Artists → Albums → Tracks, or jump straight to All Tracks.
- **Recently Played Artists** lists the artists you have been listening to, last played first. **New Music** lists recently added albums.
- Every list has cover-art thumbnails. Artists show a cover from one of their albums; folders show the cover of their first track, looking into subfolders if needed.
- **Go to album / artist** (`o` / `O`, or the action menu) works on the selected song, or else the playing one. For streams, lyrtui looks them up in your library by name.
- **Jump to a letter** in long lists with `g`, then the letter.

### Search and filter

- **Search** covers artists, albums, tracks and playlists. Type a query, press `Enter`, then open or play the results.
- **Local filter** (`/`) narrows the list you are viewing by title and artist as you type: any library list, the queue, radio, apps or favourites.
  - `Esc` or `Backspace` restores the full list. Changing views also clears the filter.
  - `↓` moves from the filter box into the results; `↑` on the top result moves back.

### Radio and apps

Browse and play internet radio (TuneIn and others) and the apps installed on your server (Spotify, Deezer, Bandcamp, Podcasts and others). A **Loading...** indicator shows while remote content is fetched.

### Queue

- Jump to a song, reorder with `J` / `K`, and save the queue as a playlist with `w`.
- `a` adds the selected track, album, artist or radio stream to the end.
- **Random Mix** (My Music → Random Mix) starts an endless mix of random Songs, Albums, Artists or Years, shows which mix is running, and stops it. It needs the server's *Random Mix* plugin.
- **Don't Stop The Music**, in the same menu, sets what plays when the queue runs out: any provider or favourite the server offers, or Disabled.

### Players

- Switch between players and turn them on or off.
- **Sync** — press `s` or click the `⇄` button next to a player, then check the players that should join its group.
- **Global volume** — when enabled, `+` / `-` changes all players from any screen. A globe icon (◎) in the status panel shows that it is on.
- **Sleep timer** (`z`) applies to the active player.

### Now playing

The album art grows with the terminal, up to about a third of its height. Below 30 rows the bar shrinks to three lines to leave room for the list. Press `` ` `` for Big Art Mode.

## Keyboard shortcuts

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
| `r` | Cycle repeat mode (off → song → queue → Don't Stop The Music) |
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

## Mouse support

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
- **Left click** on a navigable item (artist, album, radio folder) — navigate into it
- **Left click** on the volume `−` / `+` buttons in the now-playing bar — adjust volume
- **Left click** on a player's volume bar (Players view) — set that player's volume; on its volume icon — mute / unmute it. The *Global vol* icon mutes every player, or unmutes them all if none can be heard
- **Left click** on the shuffle or repeat buttons — toggle/cycle playback mode
- **Left click** on the progress bar (now-playing bar or full-art view) — seek the current track to that position
- **Left click** on the `Navigation` title (sidebar header) — opens a "Close lyrtui?" confirmation dialog (mouse-only; pressing `q` still quits directly)
- **Right click** anywhere — go back (same as `Esc` / `h`)
- **Scroll wheel** — scroll the list under the cursor

The action menu can be navigated with `↑`/`↓` (or `j`/`k`), confirmed with `Enter`, and dismissed with `Esc` or a click outside.

## Command-line options

| Flag | Description |
|------|-------------|
| `-h`, `--help` | Print help and exit |
| `-v`, `--version` | Print version and exit |
| `-i`, `--info` | Print saved config and live server/player info, then exit |
| `-p`, `--play-pause` | Toggle play/pause on the default player |
| `--next` | Skip to the next track |
| `--prev` | Go to the previous track |

The playback flags (`-p`, `--next`, `--prev`) target the `default_player` from config, or the first available player if none is set. They print the affected track name and exit without opening the TUI — useful for binding to media keys or shell aliases.
