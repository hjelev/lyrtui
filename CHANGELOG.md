# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.3.3] - 2027-01-02

### Added
- Nix flake: run with `nix run github:hjelev/lyrtui`, or use `nix build` and `nix develop` in a checkout. Based on a contribution by @bertbesser (#10).
- `.deb` packages for amd64 and arm64 on the releases page (Debian 12+, Ubuntu 22.04+).

## [0.3.2] - 2027-01-01

### Added
- `,` and `.` seek 10 seconds back and forward, `S` stops playback and `?` opens the help screen
- `g` and a letter jumps to the entries starting with it
- `o` / `O` and the action menu go to the album / artist of a song
- `J` / `K` move a song in the queue, and `w` saves the queue as a playlist, asking before it replaces one
- Sleep timer (`z`), with the time left shown in the Now Playing bar

### Changed
- On terminals with fewer than 30 rows, the Now Playing bar is compact and leaves more room for the list
- Artists show how many albums they have, albums their year, folders and playlists how many items they contain, and songs in folders their artist and album
- The action menu is titled with the selected item
- The bottom line lists the keys that work in the current view and always fits the terminal
- `PgUp` / `PgDn` move by what is on screen instead of always 10 items
- Radio streams show the time played and `LIVE` instead of `/ 0:00`, without bare labels for a missing artist or album

### Fixed
- The second line of the selected row was almost invisible
- Albums and songs found by the search were listed without their artist
- Text was white or pale on light terminal themes. The background is detected at startup; `theme = "light"` or `"dark"` in the config file overrides that
- The search inside any app was titled "Spotify Search"
- Errors were shown in green like successes, and not at all in Big Art Mode
- Playback, seek, volume, power and sync commands that failed gave no sign of it
- The help screen was cut off on most terminals and missed several keys
- The sync dialog opened empty when there is only one player

## [0.3.1] - 2027-01-01

### Added
- The help and config screens show the app version

### Security
- The server username and password were sent along with every cover-art request, including to third-party hosts serving station logos and podcast covers; they now only go to the Lyrion server itself. If you use a password, consider changing it
- With auto-discover on, whichever server on the network answered first replaced the configured one and was sent its username and password. The configured server is now kept whenever it answers, and a network scan from the config menu no longer sends your login to every server it finds

### Changed
- Server replies appear on screen almost immediately instead of about half a second later
- Only a player you pick in the Players view is remembered as the default, not one the app fell back to

### Fixed
- Player sync worked backwards: the chosen player was pulled into the other players' groups. Checked players now join the chosen one
- Saving any setting, even a cosmetic one, switched control to the first player in the list; the app now only reconnects when the server or login changed
- If your default player was offline, the app switched to another player for good and saved that as the new default; it now returns to your player when it comes back
- Artists, album artists and playlists stayed empty for the whole session if the server wasn't up when the app started; they now load whenever the server becomes reachable
- After switching to another server, the old server's library was still shown
- Queues longer than 500 tracks were cut off, and "Remove songs after this" left the tracks past the cut in the queue
- *Recently Played Artists* listed artists alphabetically by track title; it now shows the ones you played last
- Playing a track from an album started a different one when shuffle was on, and briefly played the first track when it was off
- Opening an item from a list narrowed with `/` broke *Back*: items went missing or showed up under the wrong title. Clearing the filter also keeps the cursor on the same item now
- Opening the `/` filter before a list had finished loading threw the loaded list away when the filter was closed
- *Back* skipped levels (an album opened from an artist went to all albums, then to My Music) and could jump to an old search. It now retraces your steps one at a time, with the cursor where you left it
- Reconnecting to the server replaced an open Radio or Apps submenu with the top-level list, and opening a search result could break later Radios and Apps searches
- A slow reply from the server could replace the list you had moved on to, or move the cursor in another view
- A list that failed to load showed "Loading..." forever, or kept the previous list on screen; it now says so. Global search shows "Searching..." instead of "No results found" while it runs
- In Big Art Mode, `a`, `/`, `Esc`, the number keys, volume and mute acted on the view hidden behind it. `Esc` now leaves the mode, the number keys leave it and open that section, and `a` and `/` do nothing there
- The *Remove from Queue* dialog could remove a different song if the queue changed while it was open; it now follows its song, and closes if the song is gone
- Muting all players while some were already muted swapped them around instead of muting everyone. Unmuting a player that was muted from another app now restores its level instead of jumping to 50%
- Search never found playlists
- `a` and "Add folder" in Radios and Apps put menu entries in the queue as if they were streams
- Tracks from apps found in the global search could not be played, queued or added to favourites
- Clicking *OK* or *Cancel* in the config menu missed by one row on some terminal sizes
- The Now Playing bar's buttons, seek bar and title were clickable beside where they were drawn unless the cover was square; the same went for the player name in Big Art Mode
- Double-clicking a track opened the action menu instead of playing it
- Clicking a result in an app's search selected a different one. Clicking its search box, or another scope in the global search, now works too
- Chinese, Japanese and Korean titles were shown as blank
- The last line of the Help screen could not be scrolled to; Help also lists the `m` (mute) key now
- Startup always waited two seconds for server discovery; it now continues as soon as your server answers
- A short freeze, longer with large covers, each time a dialog or menu closed
- Global volume control switched with the mouse, and leaving Big Art Mode with the *Exit* button, were not remembered; an image protocol saved with a mouse click took effect only after a restart
- Actions the server refused or didn't answer failed silently; a message now says so. Messages like "No active player" disappear again after a few seconds
- Replacing the queue with a stream that could not be added left the queue empty
- Track lengths were missing in Music Folder, one unreadable item emptied a whole list, and one Radio Paradise channel without a picture hid the others' pictures
- Radio, app and favourites lists stopped at 200 entries without saying so; the limit is now 2,000
- Every track with the same title as the current song was marked as playing in an album
- A key pressed right after scrolling was ignored. `Ctrl-c` typed a "c" in text fields and did nothing in dialogs; it now quits everywhere
- A crash or full disk while saving settings could leave a damaged config file
- Updated dependencies, including ten with published security or soundness advisories
- Crash in the config menu when typing after clicking a discovered server while a field was being edited
- A crash no longer leaves the terminal in an unusable state

## [0.3.0] - 2026-12-16

### Added
- Random Mix menu under My Music: start/stop Random Songs, Albums, Artists or Years mixes, with the running mix marked
- Don't Stop The Music picker: choose or disable the player's "keep playing" provider from the TUI
- Clear "Authentication failed" message when the server rejects your username/password, instead of a generic "Disconnected"
- CI workflow running clippy, tests and a release build on pushes and pull requests
- Unit tests for the config, local filter, helpers and API response parsing
- Windows executable now has an embedded application icon and version info

### Changed
- Playing or adding a radio/app folder now starts playback after the first item instead of waiting for the whole list to be queued
- Cover-art thumbnail cache is now bounded, keeping memory flat while browsing large libraries; failed thumbnails are retried after reconnecting
- The config file is written with owner-only (`0600`) permissions since it can contain a password
- Updated `toml` to 1.x and `dirs` to 7

### Fixed
- Album tracklists are listed in disc/track order instead of alphabetically (affected albums opened from search results and from the library)
- Add to queue / replace queue did nothing in the *Recently Played Artists* and *New Music* views
- With the `/` filter active, playing or removing a song in the Queue or an album played/removed the wrong track; the now-playing highlight and the remove/clear dialogs also used the filtered position
- A cover image that failed to download was re-requested about four times a second; it is now retried with a growing delay (up to a minute)
- A slow cover download for a track you had already skipped could replace the current track's art

## [0.2.12] - 2026-06-14

### Added
- Support for `.m3u` playlists in the My Music section
- Lyrion server version now shown in the configuration menu

### Changed
- Renamed the "Popular Albums" browsing section to "New Albums"

## [0.2.11] - 2026-06-05

### Added
- **Local panel filter** (`/`) — instantly narrow the list you're currently viewing (any library list, the queue, radio, apps, favourites). Type to filter live by title and artist; `Esc` or `Backspace` restores the full list, and changing views clears it automatically. Press `↓` to jump from the filter box into the results; press `↑` at the top result to jump back into the filter box
- Rounded buttons throughout the UI
- Rounded shortcut badges in the footer when Nerd Fonts are enabled

### Fixed
- Image protocol auto-detection for Konsole terminals
- Auto-discovery ignoring a custom port number
- Now Playing header color not rendering correctly
- Auto-color brightness normalization for better visual consistency across album art themes

## [0.2.10] - 2026-06-04

### Added
- Vertical scroll bars in sections that were previously missing them

### Fixed
- Art mode toggle not working correctly
- Queue navigation broken in art mode
- Album art failing to load correctly on startup

## [0.2.9] - 2026-06-02

### Added
- **Popular Albums** and **Recently Played Artists** browsing sections
- Mouse support for the "What do you want to do now?" action menu
- Press Esc twice quickly from any sub-section to jump back to the root navigation
- Mouse support for volume bars

### Changed
- Mouse scroll now moves exactly one item at a time for more precise navigation
- Improved search bar with better input handling and responsiveness
- Improved album art display quality in the My Music section
- Special characters that could break the UI layout are now stripped from displayed items

### Fixed
- Performance degraded noticeably when browsing large folders or playlists
- Performance degraded while album art was still loading in the background

## [0.2.8] - 2026-06-01

### Changed
- Improved delete-from-queue confirmation dialog
- Improved stability and error handling throughout

## [0.2.7] - 2026-06-01

### Added
- Click on the Navigation panel to exit a sub-section
- Mouse support for the playback progress bar (seek by clicking)
- CLI flags to control playback (`play`, `next`, `previous`) without opening the TUI
- CLI flag `-i` to display current configuration, server, and player information
- Support for discovering and connecting to multiple Lyrion servers on the network

### Changed
- Improved configuration menu design and layout

## [0.2.6] - 2026-05-30

### Changed
- Rounded corners on the Now Playing album art display

### Fixed
- Minor UI rendering bug

## [0.2.5] - 2026-05-29

### Added
- Press `m` to mute the active player
- Press `1`–`9` to jump directly to a menu section; click volume icons to mute individual players
- Pill-style track progress bar

### Changed
- Improved footer color scheme
- Improved auto-sizing of the Now Playing album art in normal mode

### Fixed
- Bug when switching playback modes (repeat, shuffle)

## [0.2.4] - 2026-05-28

### Added
- Image render mode option in the configuration menu (useful when the default causes visual artifacts on certain terminals)

## [0.2.3] - 2026-05-28

### Fixed
- Album art blinking / flickering on Windows

## [0.2.2] - 2026-05-28

### Added
- Song duration displayed on the right side of the track list

### Changed
- Improved global search with better support for the Spotty (Spotify) plugin
- Improved search widget with clearer input and result handling
- Improved configuration window layout

## [0.2.1] - 2026-05-27

### Changed
- Improved Windows compatibility and rendering
- Media control button icons now adapt automatically when Nerd Fonts are disabled

## [0.2.0] - 2026-05-27

### Added
- Queue position displayed alongside the track title in the Now Playing header
- Album art images for the Paradise Radio app integration

### Changed
- Improved Now Playing title display and formatting

## [0.1.10] - 2026-05-26

### Added
- Playlists section integrated into the My Music widget
- Album Artists section in the My Music widget
- Status messages now auto-dismiss after a short delay

### Changed
- Improved icons and volume menu display when Nerd Fonts are disabled
- Improved item listing display for long lists

### Fixed
- Several mouse-support bugs
- Now Playing indicator not highlighting the correct track in the queue view

## [0.1.9] - 2026-05-25

### Changed
- Improved sync dialog layout (removed stray hit areas below action buttons)

### Fixed
- Multiple performance regressions that caused slow rendering in certain views

## [0.1.8] - 2026-05-25

### Added
- Player synchronization — sync and unsync players from the Players view
- Add to Queue option for tracks inside My Music folders

### Changed
- Improved UI layout in the Players widget
- Improved art mode to make better use of available screen space
- Improved color palette

### Fixed
- Various stability bugs

## [0.1.7] - 2026-05-24

### Added
- Global volume control — adjust volume across all players simultaneously
- Page Up / Page Down and Home / End keyboard shortcuts for list navigation
- Option to disable auto-generated UI colors (for users who prefer a fixed theme)

### Changed
- Improved art mode view layout
- Improved UI styles and overall color consistency
- Improved volume control responsiveness

## [0.1.6] - 2026-05-24

### Added
- Automatic UI theme color generation based on the Now Playing album art
- Automatic Lyrion server discovery on the local network (no manual IP configuration needed)

## [0.1.5] - 2026-05-24

### Added
- Volume control buttons for better mouse-only operation
- Mouse support for the configuration menu and the Nerd Icons toggle

### Changed
- Progress bar color now adapts to the current album art theme
- Improved repeat mode behavior and icon

## [0.1.4] - 2026-05-23

### Added
- Scroll bar in the navigation panel

### Fixed
- Various label corrections in the UI

## [0.1.2] - 2026-05-23

### Added
- Full-text search functionality
- Automated binary installer via cargo-dist

## [0.1.1] - 2026-05-23

### Added
- Homebrew installer for macOS

### Changed
- Improved navigation flow between sections
- Improved overall UI

### Fixed
- Bugs in the Radio and Apps browsing sections

## [0.1.0] - 2026-05-22

Initial release.
