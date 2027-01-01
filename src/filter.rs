//! Local panel filter (`/`).
//!
//! Narrows the current right-side list *in memory* — no network. The view's backing Vec is
//! replaced with the matching subset while the full list is stashed in [`FilterBackup`] for an
//! instant restore. Because the Vec *is* the filtered list, every existing read (selection,
//! `main_list_len`, thumbnails, the per-view `make_row` closures) keeps working untouched.
//!
//! All the per-view `match`ing lives here so the rest of the codebase stays oblivious to the
//! filter. Lifecycle:
//! - [`open`]   — snapshot the current view's Vec, start editing.
//! - [`recompute`] — re-derive the filtered Vec from the backup (called live on each keystroke).
//! - [`clear`]  — restore the full Vec, drop the filter.
//! - [`reapply_if_active`] — a background load replaced an owned Vec (e.g. the periodic queue
//!   refresh); refresh the backup and re-filter so the load doesn't blow the filter away.
//! - [`clear_if_view_changed`] — the user navigated elsewhere; drop the filter.

use crate::api::{Album, Artist, FolderItem, Playlist, RadioItem, Track};
use crate::app::{App, FilterBackup, LibraryView, LocalFilter, MainView};

/// Case-insensitive substring test. An empty query matches everything (so an open-but-empty
/// filter box shows the full list).
fn text_matches(query_lc: &str, haystack: &str) -> bool {
    query_lc.is_empty() || haystack.to_lowercase().contains(query_lc)
}

/// Views whose list can be filtered. Excludes MyMusic (static menu), Players, Help, and the two
/// search views (which own their own `/`-style input).
pub fn is_filterable(view: &MainView) -> bool {
    matches!(
        view,
        MainView::Library(
            LibraryView::Artists
                | LibraryView::AlbumArtists
                | LibraryView::RecentlyPlayedArtists
                | LibraryView::Albums { .. }
                | LibraryView::NewMusic
                | LibraryView::Tracks { .. }
                | LibraryView::Folder { .. }
                | LibraryView::Playlists
        ) | MainView::Queue
            | MainView::Radio
            | MainView::Apps
            | MainView::Favourites
    )
}

/// Clone the full Vec backing `view` into a [`FilterBackup`]. `None` for non-filterable views.
pub fn snapshot_view(app: &App, view: &MainView) -> Option<FilterBackup> {
    Some(match view {
        MainView::Library(LibraryView::Artists) => FilterBackup::Artists(app.artists.clone()),
        MainView::Library(LibraryView::AlbumArtists) => {
            FilterBackup::Artists(app.album_artists.clone())
        }
        MainView::Library(LibraryView::RecentlyPlayedArtists) => {
            FilterBackup::Artists(app.recent_artists.clone())
        }
        MainView::Library(LibraryView::Albums { .. }) => FilterBackup::Albums(app.albums.clone()),
        MainView::Library(LibraryView::NewMusic) => {
            FilterBackup::Albums(app.new_music.clone())
        }
        MainView::Library(LibraryView::Tracks { .. }) => FilterBackup::Tracks(app.tracks.clone()),
        MainView::Queue => FilterBackup::Tracks(app.queue.clone()),
        MainView::Library(LibraryView::Folder { .. }) => {
            FilterBackup::Folder(app.folder_items.clone())
        }
        MainView::Library(LibraryView::Playlists) => {
            FilterBackup::Playlists(app.playlists.clone())
        }
        MainView::Radio => FilterBackup::Items(app.radio_items.clone()),
        MainView::Apps => FilterBackup::Items(app.app_items.clone()),
        MainView::Favourites => FilterBackup::Items(app.fav_items.clone()),
        _ => return None,
    })
}

// --- per-type predicates (title + subtitle matching) ---

fn artist_matches(a: &Artist, q: &str) -> bool {
    text_matches(q, &a.artist)
}

fn album_matches(a: &Album, q: &str) -> bool {
    text_matches(q, &a.album) || a.artist.as_deref().is_some_and(|s| text_matches(q, s))
}

fn track_matches(t: &Track, q: &str) -> bool {
    text_matches(q, &t.title) || t.artist.as_deref().is_some_and(|s| text_matches(q, s))
}

fn playlist_matches(p: &Playlist, q: &str) -> bool {
    text_matches(q, &p.name)
}

fn folder_matches(i: &FolderItem, q: &str) -> bool {
    text_matches(q, &i.filename)
}

fn item_matches(i: &RadioItem, q: &str) -> bool {
    text_matches(q, &i.name)
}

fn retain<T: Clone>(full: &[T], q: &str, matches: fn(&T, &str) -> bool) -> Vec<T> {
    full.iter().filter(|x| matches(x, q)).cloned().collect()
}

/// Index in the full list of the item shown at `row` of the filtered one.
fn full_index(filter: &LocalFilter, row: usize) -> Option<usize> {
    fn nth<T>(full: &[T], q: &str, matches: fn(&T, &str) -> bool, row: usize) -> Option<usize> {
        full.iter().enumerate().filter(|(_, x)| matches(x, q)).nth(row).map(|(i, _)| i)
    }
    let q = &filter.query.to_lowercase();
    match &filter.backup {
        FilterBackup::Artists(v) => nth(v, q, artist_matches, row),
        FilterBackup::Albums(v) => nth(v, q, album_matches, row),
        FilterBackup::Tracks(v) => nth(v, q, track_matches, row),
        FilterBackup::Playlists(v) => nth(v, q, playlist_matches, row),
        FilterBackup::Folder(v) => nth(v, q, folder_matches, row),
        FilterBackup::Items(v) => nth(v, q, item_matches, row),
    }
}

/// Open the filter on the current view (no-op if one is already active or the view isn't
/// filterable). Starts in editing mode with an empty query (full list shown).
pub fn open(app: &mut App) {
    if app.local_filter.is_some() {
        return;
    }
    let owner = app.main_view.clone();
    let Some(backup) = snapshot_view(app, &owner) else {
        return;
    };
    app.local_filter = Some(LocalFilter {
        query: String::new(),
        cursor: 0,
        editing: true,
        owner,
        backup,
    });
}

/// Re-derive the filtered Vec from the backup using the current query. Called live after each
/// keystroke. Clamps `main_selected` into the new (possibly shorter) list.
pub fn recompute(app: &mut App) {
    let Some(filter) = app.local_filter.take() else {
        return;
    };
    let q = filter.query.to_lowercase();
    match (&filter.owner, &filter.backup) {
        (MainView::Library(LibraryView::Artists), FilterBackup::Artists(full)) => {
            app.artists = retain(full, &q, artist_matches);
        }
        (MainView::Library(LibraryView::AlbumArtists), FilterBackup::Artists(full)) => {
            app.album_artists = retain(full, &q, artist_matches);
        }
        (MainView::Library(LibraryView::RecentlyPlayedArtists), FilterBackup::Artists(full)) => {
            app.recent_artists = retain(full, &q, artist_matches);
        }
        (MainView::Library(LibraryView::Albums { .. }), FilterBackup::Albums(full)) => {
            app.albums = retain(full, &q, album_matches);
        }
        (MainView::Library(LibraryView::NewMusic), FilterBackup::Albums(full)) => {
            app.new_music = retain(full, &q, album_matches);
        }
        (MainView::Library(LibraryView::Tracks { .. }), FilterBackup::Tracks(full)) => {
            app.tracks = retain(full, &q, track_matches);
        }
        (MainView::Queue, FilterBackup::Tracks(full)) => {
            app.queue = retain(full, &q, track_matches);
        }
        (MainView::Library(LibraryView::Folder { .. }), FilterBackup::Folder(full)) => {
            app.folder_items = retain(full, &q, folder_matches);
        }
        (MainView::Library(LibraryView::Playlists), FilterBackup::Playlists(full)) => {
            app.playlists = retain(full, &q, playlist_matches);
        }
        (MainView::Radio, FilterBackup::Items(full)) => {
            app.radio_items = retain(full, &q, item_matches);
        }
        (MainView::Apps, FilterBackup::Items(full)) => {
            app.app_items = retain(full, &q, item_matches);
        }
        (MainView::Favourites, FilterBackup::Items(full)) => {
            app.fav_items = retain(full, &q, item_matches);
        }
        _ => {}
    }
    app.local_filter = Some(filter);
    let len = crate::utils::main_list_len(app);
    if app.main_selected >= len {
        app.main_selected = len.saturating_sub(1);
    }
}

/// Restore the full list (matched on the filter's `owner`, not the current view) and drop the
/// filter, keeping the cursor on the same item. No-op when no filter is active.
pub fn clear(app: &mut App) {
    let Some(filter) = app.local_filter.take() else {
        return;
    };
    // Big Art Mode puts the cursor in the queue, whatever view is behind it.
    let shown = if app.full_art_mode { &MainView::Queue } else { &app.main_view };
    if filter.owner == *shown
        && let Some(i) = full_index(&filter, app.main_selected)
    {
        app.main_selected = i;
    }
    match (filter.owner, filter.backup) {
        (MainView::Library(LibraryView::Artists), FilterBackup::Artists(v)) => app.artists = v,
        (MainView::Library(LibraryView::AlbumArtists), FilterBackup::Artists(v)) => {
            app.album_artists = v
        }
        (MainView::Library(LibraryView::RecentlyPlayedArtists), FilterBackup::Artists(v)) => {
            app.recent_artists = v
        }
        (MainView::Library(LibraryView::Albums { .. }), FilterBackup::Albums(v)) => app.albums = v,
        (MainView::Library(LibraryView::NewMusic), FilterBackup::Albums(v)) => {
            app.new_music = v
        }
        (MainView::Library(LibraryView::Tracks { .. }), FilterBackup::Tracks(v)) => app.tracks = v,
        (MainView::Queue, FilterBackup::Tracks(v)) => app.queue = v,
        (MainView::Library(LibraryView::Folder { .. }), FilterBackup::Folder(v)) => {
            app.folder_items = v
        }
        (MainView::Library(LibraryView::Playlists), FilterBackup::Playlists(v)) => {
            app.playlists = v
        }
        (MainView::Radio, FilterBackup::Items(v)) => app.radio_items = v,
        (MainView::Apps, FilterBackup::Items(v)) => app.app_items = v,
        (MainView::Favourites, FilterBackup::Items(v)) => app.fav_items = v,
        _ => {}
    }
}

/// A background load just replaced the Vec backing `view`; if the active filter owns that view
/// (notably the periodic `QueueLoaded`), refresh the backup from the new full list and re-filter
/// so the reload doesn't discard the filter.
pub fn reapply_if_active(app: &mut App, view: &MainView) {
    match &app.local_filter {
        Some(f) if &f.owner == view => {}
        _ => return,
    }
    if let Some(new_backup) = snapshot_view(app, view) {
        if let Some(f) = &mut app.local_filter {
            f.backup = new_backup;
        }
        recompute(app);
    }
}

/// [`reapply_if_active`] for a load whose view carries an id: `owns` picks the views the new list
/// belongs to.
pub fn reapply_after_load(app: &mut App, owns: fn(&MainView) -> bool) {
    if let Some(owner) = app.local_filter.as_ref().map(|f| f.owner.clone())
        && owns(&owner)
    {
        reapply_if_active(app, &owner);
    }
}

/// Drop the filter if the user has navigated to a different view than the one it was opened on.
/// Called once per event-loop iteration, catching every navigation path from one place.
pub fn clear_if_view_changed(app: &mut App) {
    if let Some(f) = &app.local_filter
        && f.owner != app.main_view
    {
        clear(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Track;
    use serde_json::json;

    fn track(title: &str, artist: &str) -> Track {
        serde_json::from_value(json!({"title": title, "artist": artist})).unwrap()
    }

    fn queue_app() -> App {
        let mut app = App::new(None);
        app.main_view = MainView::Queue;
        app.queue = vec![
            track("So What", "Miles Davis"),
            track("Naima", "Coltrane"),
            track("Blue in Green", "Miles Davis"),
        ];
        app
    }

    #[test]
    fn filter_matches_title_or_artist_and_restores() {
        let mut app = queue_app();
        open(&mut app);
        app.local_filter.as_mut().unwrap().query = "MILES".into();
        recompute(&mut app);
        assert_eq!(app.queue.len(), 2);
        app.local_filter.as_mut().unwrap().query = "naima".into();
        recompute(&mut app);
        assert_eq!(app.queue.len(), 1);
        clear(&mut app);
        assert_eq!(app.queue.len(), 3);
        assert!(app.local_filter.is_none());
    }

    #[test]
    fn clearing_keeps_the_cursor_on_the_same_item() {
        let mut app = queue_app();
        open(&mut app);
        app.local_filter.as_mut().unwrap().query = "miles".into();
        recompute(&mut app);
        app.main_selected = 1; // "Blue in Green"
        clear(&mut app);
        assert_eq!(app.main_selected, 2);
    }

    #[test]
    fn recompute_clamps_selection() {
        let mut app = queue_app();
        app.main_selected = 2;
        open(&mut app);
        app.local_filter.as_mut().unwrap().query = "naima".into();
        recompute(&mut app);
        assert_eq!(app.main_selected, 0);
    }

    #[test]
    fn reload_keeps_filter_and_navigation_clears_it() {
        let mut app = queue_app();
        open(&mut app);
        app.local_filter.as_mut().unwrap().query = "miles".into();
        recompute(&mut app);
        // A periodic queue refresh replaces the Vec with a new full list.
        app.queue.push(track("Freddie Freeloader", "Miles Davis"));
        app.queue.insert(0, track("So What", "Miles Davis"));
        reapply_if_active(&mut app, &MainView::Queue);
        assert!(app.queue.iter().all(|t| t.artist.as_deref() == Some("Miles Davis")));
        app.main_view = MainView::Radio;
        clear_if_view_changed(&mut app);
        assert!(app.local_filter.is_none());
    }

    #[test]
    fn filtered_rows_keep_server_positions() {
        use crate::utils::{full_queue_len, number_positions, row_for_pos, server_pos};
        let mut app = queue_app();
        number_positions(&mut app.queue);
        open(&mut app);
        app.local_filter.as_mut().unwrap().query = "blue".into();
        recompute(&mut app);
        // "Blue in Green" is row 0 of the filtered list but position 2 in the real queue.
        assert_eq!(app.queue.len(), 1);
        assert_eq!(server_pos(&app.queue, 0), 2);
        assert_eq!(row_for_pos(&app.queue, 2), Some(0));
        assert_eq!(row_for_pos(&app.queue, 0), None);
        assert_eq!(full_queue_len(&app), 3);
    }

    #[test]
    fn non_filterable_view_is_noop() {
        let mut app = App::new(None);
        app.main_view = MainView::Help;
        open(&mut app);
        assert!(app.local_filter.is_none());
    }
}
