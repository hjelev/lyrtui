use crate::api::{Album, Artist, DstmProvider, FolderItem, NowPlaying, Player, Playlist, RadioItem, RandomMixKind, Track};
use std::cell::Cell;
use std::collections::HashMap;
use std::time::Instant;

#[derive(Debug, Clone, PartialEq)]
pub enum ConnectionState {
    Connected,
    Disconnected,
    Reconnecting,
    /// Server answered HTTP 401 — credentials missing or wrong.
    AuthFailed,
}

/// A note shown on the bottom line for a few seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusMessage {
    pub text: String,
    pub is_error: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SidebarItem {
    MyMusic,
    Search,
    Radio,
    Apps,
    Favourites,
    Queue,
    Players,
    Help,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LibraryView {
    Artists,
    AlbumArtists,
    Albums { artist_id: Option<String> },
    Tracks { album_id: Option<String> }, // None = all tracks
    Folder { folder_id: Option<u32> },
    Playlists,
    RecentlyPlayedArtists,
    NewMusic,
}

/// The entries of the "My Music" landing menu, in display order. `ALL` is the single source of
/// truth for that order, shared by the renderer (`ui::draw_my_music`) and the selection handler
/// (`handlers::handle_main_select`) so the menu layout and the per-row action can never drift
/// out of sync. Both sides `match` exhaustively on the variants, so adding or reordering an
/// entry is compiler-enforced to be reflected in both places.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MyMusicEntry {
    Artists,
    AlbumArtists,
    RecentlyPlayedArtists,
    Albums,
    NewMusic,
    Tracks,
    Playlists,
    Folders,
    RandomMix,
}

impl MyMusicEntry {
    pub const ALL: [MyMusicEntry; 9] = [
        MyMusicEntry::Artists,
        MyMusicEntry::AlbumArtists,
        MyMusicEntry::RecentlyPlayedArtists,
        MyMusicEntry::Albums,
        MyMusicEntry::NewMusic,
        MyMusicEntry::Tracks,
        MyMusicEntry::Playlists,
        MyMusicEntry::Folders,
        MyMusicEntry::RandomMix,
    ];
}

/// Rows of the "Random Mix" menu (reached from My Music), in display order. Shared by
/// `ui::draw_random_mix` and `handlers::select_random_mix`, like `MyMusicEntry::ALL`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RandomMixEntry {
    Start(RandomMixKind),
    Stop,
    DontStopTheMusic,
}

impl RandomMixEntry {
    pub const ALL: [RandomMixEntry; 6] = [
        RandomMixEntry::Start(RandomMixKind::Tracks),
        RandomMixEntry::Start(RandomMixKind::Albums),
        RandomMixEntry::Start(RandomMixKind::Artists),
        RandomMixEntry::Start(RandomMixKind::Years),
        RandomMixEntry::Stop,
        RandomMixEntry::DontStopTheMusic,
    ];
}

#[derive(Debug, Clone, PartialEq)]
pub enum MainView {
    Library(LibraryView),
    MyMusic,
    /// Random Mix menu: start/stop a RandomPlay mix and open the Don't Stop The Music picker.
    RandomMix,
    /// Picker listing the server's "Don't Stop The Music" providers for the active player.
    DontStopTheMusic,
    Queue,
    Players,
    Radio,
    Apps,
    Favourites,
    Help,
    Search,
    /// In-app search within a specific plugin (e.g. Spotty).
    /// `item_id` is the opaque ID of the "New Search" entry — used to
    /// build the correct LMS XMLBrowser request (item_id:X search:query).
    AppSearch {
        cmd: String,
        item_id: Option<String>,
    },
}

/// State for the local panel filter (`/`). Filters the current right-side list in memory:
/// the view's backing Vec is replaced with the matching subset while the full list lives in
/// `backup` for instant restore. See `crate::filter`.
#[derive(Debug, Clone)]
pub struct LocalFilter {
    pub query: String,
    pub cursor: usize,
    /// True while the input box is focused and keystrokes edit `query`. After Enter, the
    /// filter stays applied but focus moves to the (filtered) list.
    pub editing: bool,
    /// The view that owns this filter. Used to restore the right Vec and to clear the filter
    /// when the user navigates to a different view.
    pub owner: MainView,
    /// The unfiltered list, kept so `clear` can restore the panel instantly.
    pub backup: FilterBackup,
}

/// The full, unfiltered list backing whichever view the local filter is applied to. Grouped
/// by element type since several views share one (e.g. Artists/AlbumArtists/RecentlyPlayed).
#[derive(Debug, Clone)]
pub enum FilterBackup {
    Artists(Vec<Artist>),
    Albums(Vec<Album>),
    Tracks(Vec<Track>),
    Playlists(Vec<Playlist>),
    Folder(Vec<FolderItem>),
    Items(Vec<RadioItem>),
}

/// A list on screen that is loaded on request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ListKind {
    Artists,
    AlbumArtists,
    RecentArtists,
    Albums,
    NewMusic,
    Tracks,
    Playlists,
    Folder,
    Radio,
    Apps,
    Favourites,
    Search,
    AppSearch,
}

impl ListKind {
    /// The list `view` shows, if it is one of these.
    pub fn of(view: &MainView) -> Option<Self> {
        Some(match view {
            MainView::Library(LibraryView::Artists) => Self::Artists,
            MainView::Library(LibraryView::AlbumArtists) => Self::AlbumArtists,
            MainView::Library(LibraryView::RecentlyPlayedArtists) => Self::RecentArtists,
            MainView::Library(LibraryView::Albums { .. }) => Self::Albums,
            MainView::Library(LibraryView::NewMusic) => Self::NewMusic,
            MainView::Library(LibraryView::Tracks { .. }) => Self::Tracks,
            MainView::Library(LibraryView::Playlists) => Self::Playlists,
            MainView::Library(LibraryView::Folder { .. }) => Self::Folder,
            MainView::Radio => Self::Radio,
            MainView::Apps => Self::Apps,
            MainView::Favourites => Self::Favourites,
            MainView::Search => Self::Search,
            MainView::AppSearch { .. } => Self::AppSearch,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone)]
pub enum SearchResultItem {
    Artist(Artist),
    Album(Album),
    Track(Track),
    Playlist(Playlist),
    AppItem(RadioItem),
    RadioItem(RadioItem),
}

#[derive(Debug, Clone, PartialEq)]
pub enum SearchScope {
    MyMusic,
    Radios,
    Apps,
    All,
}

pub const IMAGE_PROTOCOLS: &[&str] = &["auto", "halfblocks", "sixel", "kitty", "iterm2"];

/// Semantic identity of a config modal field, decoupled from the raw index
/// (which shifts when discovered servers are inserted into the list).
#[derive(Debug, Clone, PartialEq)]
pub enum FieldKind {
    TextHost,
    TextPort,
    TextUser,
    TextPass,
    ToggleNerd,
    ToggleDiscover,
    TextMask,
    ScanButton,
    DiscoveredServer(usize), // index into discovered_servers
    ToggleColors,
    SpinnerLightness,
    SelectorProtocol,
    OkButton,
    CancelButton,
}

#[derive(Debug, Clone)]
pub struct ConfigModal {
    pub host: String,
    pub port: String,
    pub username: String,
    pub password: String,
    pub use_nerd_icons: bool,
    pub auto_discover: bool,
    pub broadcast_mask: String,
    pub disable_auto_colors: bool,
    pub accent_lightness: u8,
    pub image_protocol_idx: usize, // index into IMAGE_PROTOCOLS
    pub discovered_servers: Vec<(String, u16, Option<String>)>,
    pub is_scanning: bool,
    pub scan_attempted: bool,
    pub server_version: Option<String>,
    pub version_loading: bool,
    // Field layout: 0=host 1=port 2=username 3=password 4=auto_discover 5=broadcast_mask
    //   6=scan_button 7..=6+N=discovered_servers
    //   7+N=nerd_icons 8+N=disable_auto_colors 9+N=accent_lightness 10+N=image_protocol
    //   11+N=OK 12+N=Cancel
    // (server_version is display-only; not counted in field indices)
    pub selected_field: usize,
    pub editing: bool,
    pub cursor_pos: usize,
    pub error: Option<String>,
}

impl ConfigModal {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        host: &str,
        port: u16,
        username: Option<&str>,
        password: Option<&str>,
        use_nerd_icons: bool,
        auto_discover: bool,
        broadcast_mask: &str,
        disable_auto_colors: bool,
        accent_lightness: u8,
        image_protocol: &str,
    ) -> Self {
        let image_protocol_idx = IMAGE_PROTOCOLS
            .iter()
            .position(|&p| p == image_protocol)
            .unwrap_or(0);
        Self {
            host: host.to_string(),
            port: port.to_string(),
            username: username.unwrap_or("").to_string(),
            password: password.unwrap_or("").to_string(),
            use_nerd_icons,
            auto_discover,
            broadcast_mask: broadcast_mask.to_string(),
            disable_auto_colors,
            accent_lightness,
            image_protocol_idx,
            discovered_servers: Vec::new(),
            is_scanning: false,
            scan_attempted: false,
            server_version: None,
            version_loading: true,
            selected_field: 0,
            editing: false,
            cursor_pos: 0,
            error: None,
        }
    }

    pub fn field_count(&self) -> usize {
        13 + self.discovered_servers.len()
    }

    pub fn field_kind(&self, idx: usize) -> FieldKind {
        let n = self.discovered_servers.len();
        match idx {
            0 => FieldKind::TextHost,
            1 => FieldKind::TextPort,
            2 => FieldKind::TextUser,
            3 => FieldKind::TextPass,
            4 => FieldKind::ToggleDiscover,
            5 => FieldKind::TextMask,
            6 => FieldKind::ScanButton,
            i if i >= 7 && i <= 6 + n => FieldKind::DiscoveredServer(i - 7),
            i if i == 7 + n => FieldKind::ToggleNerd,
            i if i == 8 + n => FieldKind::ToggleColors,
            i if i == 9 + n => FieldKind::SpinnerLightness,
            i if i == 10 + n => FieldKind::SelectorProtocol,
            i if i == 11 + n => FieldKind::OkButton,
            _ => FieldKind::CancelButton,
        }
    }

    pub fn current_field_char_count(&self) -> usize {
        match self.field_kind(self.selected_field) {
            FieldKind::TextHost => self.host.chars().count(),
            FieldKind::TextPort => self.port.chars().count(),
            FieldKind::TextUser => self.username.chars().count(),
            FieldKind::TextPass => self.password.chars().count(),
            FieldKind::TextMask => self.broadcast_mask.chars().count(),
            _ => 0,
        }
    }

    pub fn current_field_str_mut(&mut self) -> Option<&mut String> {
        let kind = self.field_kind(self.selected_field);
        match kind {
            FieldKind::TextHost => Some(&mut self.host),
            FieldKind::TextPort => Some(&mut self.port),
            FieldKind::TextUser => Some(&mut self.username),
            FieldKind::TextPass => Some(&mut self.password),
            FieldKind::TextMask => Some(&mut self.broadcast_mask),
            _ => None,
        }
    }
}

/// One level of radio navigation history, saved so Back is instant (no refetch).
#[derive(Debug, Clone)]
pub struct RadioNav {
    /// Title of the level we're leaving (for restoring on Back).
    pub title: String,
    /// Items at this level, moved out and stored here while browsing deeper.
    pub items: Vec<RadioItem>,
    /// Cursor position to restore on Back.
    pub selected: usize,
    /// Set when the level was opened from an in-app search: Back returns to those results.
    pub search: Option<AppSearchNav>,
}

/// An in-app search to return to: its view, results and cursor row.
#[derive(Debug, Clone)]
pub struct AppSearchNav {
    pub view: MainView,
    pub results: Vec<RadioItem>,
    pub selected: usize,
}

#[derive(Debug, Clone)]
pub struct FolderNav {
    pub folder_id: Option<u32>,
    pub title: String,
    pub items: Vec<FolderItem>,
    pub selected: usize,
}

/// What an entry of the action menu does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MenuAction {
    PlayNow,
    PlayNext,
    Append,
    ReplaceQueue,
    AddToFavourites,
    OpenAlbum,
    OpenArtist,
    AppendParent,
    ReplaceWithParent,
    /// Turn the player off after this many minutes; 0 cancels the timer.
    Sleep(u32),
    Cancel,
}

#[derive(Debug, Clone)]
pub struct ContextMenu {
    /// What the menu is about, such as the song's name.
    pub title: String,
    pub selected: usize,
    /// Always ends with `Cancel`.
    pub options: Vec<(MenuAction, String)>,
}

/// The "save queue as playlist" dialog.
#[derive(Debug, Clone, Default)]
pub struct SaveQueue {
    pub name: String,
    pub cursor: usize,
    /// A playlist of this name exists, and Enter now replaces it.
    pub replace: bool,
}

/// Queue moves on their way to the server. They run one after the other, since each one's
/// positions assume the ones before it.
pub struct QueueMoves {
    pub player: String,
    pub pending: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    pub last: Option<tokio::task::JoinHandle<()>>,
}

impl QueueMoves {
    pub fn in_progress(&self, player: &str) -> bool {
        self.player == player && self.pending.load(std::sync::atomic::Ordering::SeqCst) > 0
    }
}

/// A view to return to on Back.
pub struct HistoryEntry {
    pub view: MainView,
    pub selected: usize,
    /// The albums or tracks it showed: a deeper level may show others in the same place.
    pub list: Option<FilterBackup>,
}

#[derive(Debug, Clone)]
pub struct SyncModal {
    pub player_id: String,
    pub player_name: String,
    pub other_players: Vec<Player>,
    pub checked: Vec<bool>,
    pub initial_synced_ids: Vec<String>,
    pub list_selected: usize,
    pub focus_buttons: bool,
    pub selected_button: u8, // 0 = Synchronize, 1 = Cancel
}

pub struct App {
    pub connection: ConnectionState,
    pub players: Vec<Player>,
    /// The player being controlled right now. May be a stand-in while `preferred_player` is away.
    pub active_player: Option<String>,
    /// The player the user chose: `default_player` from the config, or an explicit pick in the
    /// Players view. This, not a stand-in, is what gets saved back as the default.
    pub preferred_player: Option<String>,
    pub now_playing: Option<NowPlaying>,
    pub queue: Vec<Track>,

    // Library data
    pub artists: Vec<Artist>,
    pub album_artists: Vec<Artist>,
    pub albums: Vec<Album>,
    pub tracks: Vec<Track>,
    pub playlists: Vec<Playlist>,
    pub recent_artists: Vec<Artist>,
    pub new_music: Vec<Album>,
    /// Random Mix plugin status for the active player: `None` = not yet queried,
    /// `Some(false)` = plugin not enabled on the server.
    pub random_mix_available: Option<bool>,
    /// The Random Mix currently running on the active player, if any.
    pub random_mix_active: Option<RandomMixKind>,
    /// "Don't Stop The Music" choices for the active player (empty = unknown / plugin missing).
    pub dstm_providers: Vec<DstmProvider>,
    /// Lazily resolved per-artist cover art: artist_id → resolved cover URL. A present key with
    /// `None` means "resolved, but the artist has no art" (so we stop retrying); an absent key
    /// means "not yet resolved". See [`crate::api::LmsClient::get_artist_artwork`].
    pub artist_artwork: HashMap<String, Option<String>>,
    /// Lazily resolved per-folder cover art: folder_id → resolved cover URL (from the folder's
    /// first track). Same semantics as [`Self::artist_artwork`]. See
    /// [`crate::api::LmsClient::get_folder_artwork`].
    pub folder_artwork: HashMap<u32, Option<String>>,
    /// Number of albums per artist id and of items per folder id, learned with the artwork.
    pub artist_album_counts: HashMap<String, u64>,
    pub folder_item_counts: HashMap<u32, u64>,
    /// Number of songs per playlist id; `None` if the server didn't say.
    pub playlist_track_counts: HashMap<String, Option<u64>>,
    /// The terminal has a light background, so pale text must be darkened.
    pub light_background: bool,

    // Radio data
    pub radio_items: Vec<RadioItem>,
    pub radio_nav_stack: Vec<RadioNav>,
    pub radio_title: String,

    // Apps data
    pub app_services: Vec<RadioItem>, // top-level app list, never mutated during navigation
    pub app_items: Vec<RadioItem>,
    pub app_nav_stack: Vec<RadioNav>,
    pub app_title: String,

    // Favourites data
    pub fav_items: Vec<RadioItem>,
    pub fav_nav_stack: Vec<RadioNav>,
    pub fav_title: String,

    // Folder view data
    pub folder_items: Vec<FolderItem>,
    pub folder_nav_stack: Vec<FolderNav>,
    pub folder_title: String,

    // Per-player volumes (updated by background polling)
    pub player_volumes: HashMap<String, u8>,
    // Volumes saved before muting, for unmute restore
    pub muted_volumes: HashMap<String, u8>,
    // Tracks pids with locally-pending volume changes so polls don't overwrite them
    pub volume_pending: HashMap<String, std::time::Instant>,
    // Per-player sync group members (updated by background polling)
    pub player_sync_groups: HashMap<String, Vec<String>>,

    // UI state
    pub sidebar_selected: usize,
    pub main_selected: usize,
    pub saved_main_selected: Option<usize>,
    pub sidebar_items: Vec<SidebarItem>,
    pub main_view: MainView,
    /// Views to return to on Back, oldest first, each with its cursor row. Starts over at every
    /// sidebar section. Radio/Apps/Favourites/Folder levels have their own `*_nav_stack`s.
    pub history: Vec<HistoryEntry>,
    pub focus_sidebar: bool,
    pub players_focus_global: bool,
    pub global_volume_control: bool,

    pub status_message: Option<StatusMessage>,
    pub status_message_gen: u64,
    pub config_modal: Option<ConfigModal>,
    pub context_menu: Option<ContextMenu>,
    pub save_queue: Option<SaveQueue>,
    pub queue_moves: Option<QueueMoves>,
    /// `g` was pressed: the next key is the letter to jump to.
    pub letter_jump: bool,
    pub sync_modal: Option<SyncModal>,
    pub confirm_clear_queue: bool,
    pub clear_queue_selected_button: u8, // 0 = OK, 1 = Cancel
    pub confirm_quit: bool,         // "close lyrtui?" dialog
    pub quit_selected_button: u8,   // 0 = OK, 1 = Cancel
    pub should_quit: bool,          // set when the quit dialog is confirmed
    pub esc_last_pressed: Option<Instant>,
    pub confirm_delete_queue_item: Option<usize>, // Some(idx) when pending confirmation
    pub delete_queue_selected_button: u8, // 0 = OK, 1 = Cancel
    /// Height (in terminal rows) of the Now Playing panel, computed from font metrics.
    pub status_height: u16,

    // Search state
    pub search_query: String,
    pub search_cursor_pos: usize,
    pub search_results: Vec<SearchResultItem>,
    pub search_input_active: bool,
    pub search_scope: SearchScope,
    pub radio_services: Vec<RadioItem>,

    // In-app search state (e.g. Spotty search)
    pub app_search_query: String,
    pub app_search_cursor_pos: usize,
    pub app_search_results: Vec<RadioItem>,
    pub app_search_input_active: bool,

    /// Local panel filter (`/`); `None` when inactive. See `crate::filter`.
    pub local_filter: Option<LocalFilter>,

    pub use_nerd_icons: bool,
    pub full_art_mode: bool,
    pub accent_color: Option<[u8; 3]>,
    pub disable_auto_colors: bool,
    pub accent_lightness: u8,

    /// Newest request still in flight for each list. Only its reply is accepted: see `begin_load`.
    pub pending_loads: HashMap<ListKind, u64>,
    pub last_load_id: u64,

    pub help_scroll: u16,
    /// How far the Help panel can scroll, written by `draw_help` each frame and read by
    /// handlers to clamp scrolling. This is a deliberate, isolated exception to the "ui.rs is
    /// pure" rule: an interior-mutable measurement feedback (not state mutation), kept in a
    /// `Cell` so `draw` can keep taking `&App`.
    pub help_max_scroll: Cell<u16>,
    /// Rows the focused list shows at once, measured while drawing: how far PgUp/PgDn move.
    pub page_rows: Cell<usize>,

    /// Pixel dimensions of the current album art image (width, height).
    pub art_image_size: Option<(u32, u32)>,
    /// Terminal font size in pixels (width, height), set once from the picker.
    pub font_size: (u16, u16),

    pub now_playing_handle: Option<tokio::task::AbortHandle>,
}

impl App {
    /// The artist list backing the current view, for every view that lists artists.
    pub fn view_artists(&self) -> Option<&[Artist]> {
        match &self.main_view {
            MainView::Library(LibraryView::Artists) => Some(&self.artists),
            MainView::Library(LibraryView::AlbumArtists) => Some(&self.album_artists),
            MainView::Library(LibraryView::RecentlyPlayedArtists) => Some(&self.recent_artists),
            _ => None,
        }
    }

    /// The album list backing the current view, for every view that lists albums.
    pub fn view_albums(&self) -> Option<&[Album]> {
        match &self.main_view {
            MainView::Library(LibraryView::Albums { .. }) => Some(&self.albums),
            MainView::Library(LibraryView::NewMusic) => Some(&self.new_music),
            _ => None,
        }
    }

    /// Copy the user-configurable settings from `cfg` onto the running app state. Called at
    /// startup so there is a single place to keep in sync when a new setting is added.
    pub fn apply_config(&mut self, cfg: &crate::config::Config) {
        self.use_nerd_icons = cfg.use_nerd_icons;
        self.global_volume_control = cfg.global_volume_control;
        self.full_art_mode = cfg.full_art_mode;
        self.disable_auto_colors = cfg.disable_auto_colors;
        self.accent_lightness = cfg.accent_lightness;
    }

    pub fn new(default_player: Option<String>) -> Self {
        Self {
            connection: ConnectionState::Reconnecting,
            players: vec![],
            active_player: default_player.clone(),
            preferred_player: default_player,
            now_playing: None,
            queue: vec![],
            artists: vec![],
            album_artists: vec![],
            albums: vec![],
            tracks: vec![],
            playlists: vec![],
            recent_artists: vec![],
            new_music: vec![],
            random_mix_available: None,
            random_mix_active: None,
            dstm_providers: vec![],
            artist_artwork: HashMap::new(),
            folder_artwork: HashMap::new(),
            artist_album_counts: HashMap::new(),
            folder_item_counts: HashMap::new(),
            playlist_track_counts: HashMap::new(),
            light_background: false,
            radio_items: vec![],
            radio_nav_stack: vec![],
            radio_title: "Radio".to_string(),
            app_services: vec![],
            app_items: vec![],
            app_nav_stack: vec![],
            app_title: "Apps".to_string(),
            fav_items: vec![],
            fav_nav_stack: vec![],
            fav_title: "Favourites".to_string(),
            folder_items: vec![],
            folder_nav_stack: vec![],
            folder_title: "Folders".to_string(),
            player_volumes: HashMap::new(),
            muted_volumes: HashMap::new(),
            volume_pending: HashMap::new(),
            player_sync_groups: HashMap::new(),
            sidebar_selected: 0,
            main_selected: 0,
            saved_main_selected: None,
            sidebar_items: vec![
                SidebarItem::MyMusic,
                SidebarItem::Search,
                SidebarItem::Radio,
                SidebarItem::Apps,
                SidebarItem::Favourites,
                SidebarItem::Queue,
                SidebarItem::Players,
                SidebarItem::Help,
            ],
            main_view: MainView::MyMusic,
            history: vec![],
            focus_sidebar: true,
            players_focus_global: false,
            global_volume_control: false,
            status_message: None,
            status_message_gen: 0,
            config_modal: None,
            context_menu: None,
            save_queue: None,
            queue_moves: None,
            letter_jump: false,
            sync_modal: None,
            confirm_clear_queue: false,
            clear_queue_selected_button: 0,
            confirm_quit: false,
            quit_selected_button: 1,
            should_quit: false,
            esc_last_pressed: None,
            confirm_delete_queue_item: None,
            delete_queue_selected_button: 0,
            status_height: 11, // overwritten in run() from picker font metrics
            search_query: String::new(),
            search_cursor_pos: 0,
            search_results: vec![],
            search_input_active: false,
            search_scope: SearchScope::MyMusic,
            radio_services: vec![],
            app_search_query: String::new(),
            app_search_cursor_pos: 0,
            app_search_results: vec![],
            app_search_input_active: false,
            local_filter: None,
            pending_loads: HashMap::new(),
            last_load_id: 0,
            use_nerd_icons: false,
            full_art_mode: false,
            accent_color: None,
            disable_auto_colors: false,
            accent_lightness: 65,
            help_scroll: 0,
            help_max_scroll: Cell::new(0),
            page_rows: Cell::new(10),
            art_image_size: None,
            font_size: (8, 16),
            now_playing_handle: None,
        }
    }

    pub fn sidebar_label(&self, item: &SidebarItem) -> &'static str {
        match item {
            SidebarItem::MyMusic => " My Music",
            SidebarItem::Search => " Search",
            SidebarItem::Radio => " Radio",
            SidebarItem::Apps => " Apps",
            SidebarItem::Favourites => " Favourites",
            SidebarItem::Queue => " Queue",
            SidebarItem::Players => " Players",
            SidebarItem::Help => " Help",
        }
    }

    /// The active player id, cloned. Most action handlers no-op without one; this names the
    /// repeated `self.active_player.clone()` access used throughout the handlers.
    pub fn active_pid(&self) -> Option<String> {
        self.active_player.clone()
    }

    /// Drop everything loaded from the server's library, for when the app moves to another server:
    /// ids are only valid on the server they came from. Leaves any library view that shows it.
    pub fn forget_library(&mut self) {
        self.pending_loads.clear();
        self.local_filter = None; // its backup is a copy of one of these lists
        self.artists.clear();
        self.album_artists.clear();
        self.albums.clear();
        self.tracks.clear();
        self.playlists.clear();
        self.recent_artists.clear();
        self.new_music.clear();
        self.folder_items.clear();
        self.folder_nav_stack.clear();
        self.artist_artwork.clear();
        self.folder_artwork.clear();
        self.artist_album_counts.clear();
        self.folder_item_counts.clear();
        self.playlist_track_counts.clear();
        self.history.clear();
        if matches!(self.main_view, MainView::Library(_)) {
            self.main_view = MainView::MyMusic;
            self.main_selected = 0;
        }
    }

    /// Which of `players` to control: the user's chosen player whenever the server lists it,
    /// else whatever is already active, else the first one. `None` when the list is empty.
    pub fn pick_active_player(&self, players: &[Player]) -> Option<String> {
        let listed = |id: &&String| players.iter().any(|p| p.playerid == **id);
        self.preferred_player
            .as_ref()
            .filter(listed)
            .or(self.active_player.as_ref().filter(listed))
            .or(players.first().map(|p| &p.playerid))
            .cloned()
    }

    /// Register a new request for `kind` and return its id; replies to older ones are ignored from
    /// now on. Empties the list, as what it holds belongs to another item. The exceptions are the
    /// lists that always have the same contents, which stay visible while they are refreshed.
    pub fn begin_load(&mut self, kind: ListKind) -> u64 {
        match kind {
            ListKind::Artists | ListKind::AlbumArtists | ListKind::Playlists => {}
            ListKind::RecentArtists => self.recent_artists.clear(),
            ListKind::Albums => self.albums.clear(),
            ListKind::NewMusic => self.new_music.clear(),
            ListKind::Tracks => self.tracks.clear(),
            ListKind::Folder => self.folder_items.clear(),
            ListKind::Radio => self.radio_items.clear(),
            ListKind::Apps => self.app_items.clear(),
            ListKind::Favourites => self.fav_items.clear(),
            ListKind::Search => self.search_results.clear(),
            ListKind::AppSearch => self.app_search_results.clear(),
        }
        self.last_load_id += 1;
        self.pending_loads.insert(kind, self.last_load_id);
        self.last_load_id
    }

    /// Whether a reply to request `id` is still wanted. Settles the request if so.
    pub fn finish_load(&mut self, kind: ListKind, id: u64) -> bool {
        let wanted = self.pending_loads.get(&kind) == Some(&id);
        if wanted {
            self.pending_loads.remove(&kind);
        }
        wanted
    }

    /// Ignore the reply to any request for `kind`: the list was just restored to an older level.
    pub fn cancel_load(&mut self, kind: ListKind) {
        self.pending_loads.remove(&kind);
    }

    /// Whether the list on screen is still being fetched.
    pub fn is_loading(&self) -> bool {
        ListKind::of(&self.main_view).is_some_and(|k| self.pending_loads.contains_key(&k))
    }

    /// Whether the top level of Radio or Apps is on screen. An empty nav stack alone doesn't say so:
    /// a search result opens an item directly, with the search in `history`.
    pub fn at_browse_root(&self, view: &MainView) -> bool {
        let stack = if *view == MainView::Radio { &self.radio_nav_stack } else { &self.app_nav_stack };
        self.main_view == *view && stack.is_empty() && self.history.is_empty()
    }

    /// Ids of every known player, cloned. Used by the "all players" volume/power/mute actions.
    pub fn player_ids(&self) -> Vec<String> {
        self.players.iter().map(|p| p.playerid.clone()).collect()
    }

    pub fn is_playing(&self) -> bool {
        self.now_playing
            .as_ref()
            .map(|n| n.is_playing)
            .unwrap_or(false)
    }

    pub fn effective_accent(&self) -> Option<[u8; 3]> {
        if self.disable_auto_colors {
            None
        } else {
            self.accent_color
                .map(|c| crate::utils::normalize_accent_lightness(c, self.accent_lightness))
        }
    }
}

// Messages sent from background tasks to the app
pub enum AppMsg {
    /// The reply to a `begin_load` request: the list, or `None` if it couldn't be fetched.
    List { kind: ListKind, id: u64, reply: Option<Box<AppMsg>> },
    Connected,
    Disconnected,
    AuthFailed,
    PlayersLoaded(Vec<Player>),
    NowPlayingUpdated(String, NowPlaying), // player_id, data
    QueueLoaded(String, Vec<Track>),       // player_id, data
    ArtistsLoaded(Vec<Artist>),
    AlbumArtistsLoaded(Vec<Artist>),
    AlbumsLoaded(Vec<Album>),
    TracksLoaded(Vec<Track>),
    RecentArtistsLoaded(Vec<Artist>),
    NewMusicLoaded(Vec<Album>),
    RadioItemsLoaded(Vec<RadioItem>),
    /// The top-level radio list, as opposed to the contents of an item in it.
    RadioServicesLoaded(Vec<RadioItem>),
    AppItemsLoaded(Vec<RadioItem>),
    /// The top-level app list, as opposed to the contents of an item in it.
    AppServicesLoaded(Vec<RadioItem>),
    FavItemsLoaded(Vec<RadioItem>),
    FolderItemsLoaded(Vec<FolderItem>),
    PlaylistsLoaded(Vec<Playlist>),
    RandomMixStateLoaded(bool, Option<RandomMixKind>), // plugin available, active mix
    DstmProvidersLoaded(Vec<DstmProvider>),
    ArtworkDecoded {
        url: String, // the artwork URL this image was fetched for
        cover: crate::artwork::CoverImages,
        accent: Option<[u8; 3]>,
        dimensions: (u32, u32),
    },
    ThumbnailLoaded(String, image::DynamicImage, ratatui_image::protocol::StatefulProtocol), // url, pre-resized image, pre-encoded protocol
    ThumbnailFailed(String),                      // url
    ArtworkFetchFailed(String),                   // url — schedules a backoff retry
    ArtistArtworkResolved(String, Option<String>, Option<u64>), // artist_id, resolved cover url (None = no art), albums
    FolderArtworkResolved(u32, Option<String>, Option<u64>),    // folder_id, resolved cover url (None = no art), items
    PlayerVolumesLoaded(HashMap<String, i16>), // negative: muted, with the level to return to
    PlayerSyncGroupsLoaded(HashMap<String, Vec<String>>),
    /// A playlist of this name exists already: ask before replacing it.
    SaveQueueExists(String),
    PlaylistCounted(String, Option<u64>), // playlist_id, songs
    /// The library album a stream's song is on, if there is one, for the view it was asked from.
    AlbumFound(MainView, Option<String>),
    StatusMsg(String),
    ClearStatusMsg(u64),
    SearchResultsLoaded(Vec<SearchResultItem>),
    AppSearchResultsLoaded(Vec<RadioItem>),
    #[allow(dead_code)]
    Error(String),
    DiscoveredServers(Vec<(String, u16, Option<String>)>),
    CurrentServerVersionLoaded(Option<String>),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn players(ids: &[&str]) -> Vec<Player> {
        ids.iter()
            .map(|id| serde_json::from_value(serde_json::json!({"playerid": id, "name": id})).unwrap())
            .collect()
    }

    // Regression: a default player that was briefly offline was replaced by the first listed one
    // for good, and that stand-in was then saved as the new default on quit.
    #[test]
    fn chosen_player_is_kept_while_away_and_restored_when_back() {
        let mut app = App::new(Some("kitchen".into()));

        app.active_player = app.pick_active_player(&players(&["bedroom", "office"]));
        assert_eq!(app.active_player.as_deref(), Some("bedroom"));
        assert_eq!(app.preferred_player.as_deref(), Some("kitchen"));

        // The stand-in doesn't hop around when the list order changes.
        app.active_player = app.pick_active_player(&players(&["office", "bedroom"]));
        assert_eq!(app.active_player.as_deref(), Some("bedroom"));

        app.active_player = app.pick_active_player(&players(&["bedroom", "kitchen"]));
        assert_eq!(app.active_player.as_deref(), Some("kitchen"));
    }

    #[test]
    fn first_player_is_used_when_none_was_chosen() {
        let app = App::new(None);
        assert_eq!(app.pick_active_player(&players(&["a", "b"])).as_deref(), Some("a"));
        assert_eq!(app.pick_active_player(&[]), None);
    }
}
