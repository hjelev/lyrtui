mod api;
mod app;
mod artwork;
mod background;
mod cli;
mod config;
mod discovery;
mod events;
mod filter;
mod handlers;
#[cfg(test)]
mod test_util;
mod ui;
mod utils;

use anyhow::Result;
use api::LmsClient;
use app::{App, AppMsg, ConfigModal, LibraryView, MainView};
use crossterm::{
    cursor::Show,
    event::{DisableMouseCapture, EnableMouseCapture},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use events::{Action, EventReader, InputEvent, is_ctrl_c, key_to_action};
use ratatui::{
    Terminal,
    backend::{Backend, CrosstermBackend},
    widgets::ListState,
};
use ratatui_image::{picker::Picker, protocol::StatefulProtocol};
use std::{
    collections::{HashMap, HashSet},
    io,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

const TICK_RATE: Duration = Duration::from_millis(250);
/// Retry delay after a failed now-playing artwork fetch: doubles per attempt, capped.
const ARTWORK_RETRY_BASE: Duration = Duration::from_secs(2);
const ARTWORK_RETRY_MAX: Duration = Duration::from_secs(60);

#[tokio::main]
async fn main() -> Result<()> {
    let args: std::collections::HashSet<String> = std::env::args().collect();
    let has = |flags: &[&str]| flags.iter().any(|f| args.contains(*f));

    if has(&["-v", "--version"]) {
        println!("lyrtui v{}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    if has(&["-i", "--info"]) {
        return cli::print_info().await;
    }

    if has(&["-p", "--play-pause"]) {
        return cli::cmd_play_pause().await;
    }

    if has(&["--next"]) {
        return cli::cmd_next().await;
    }

    if has(&["--prev"]) {
        return cli::cmd_prev().await;
    }

    if has(&["-h", "--help"]) {
        print!(
            "\
lyrtui v{version} — TUI for Lyrion Music Server

USAGE:
  lyrtui [OPTIONS]

OPTIONS:
  -h, --help       Print this help message and exit
  -v, --version    Print version and exit
  -i, --info       Print saved config and live server/player info, then exit
  -p, --play-pause Toggle play/pause on the default player
      --next       Skip to the next track
      --prev       Go to the previous track

NAVIGATION:
  ↑/↓ / j/k       Move up/down in lists
  Tab              Switch between panels
  Enter            Select / confirm
  Esc              Go back / close overlay
  1-8              Jump to menu item
  q                Quit

PLAYBACK:
  Space            Play / Pause
  n                Next track
  p                Previous track
  m                Mute / unmute active player
  +/-              Volume up / down

CONFIG:
  c                Open config modal

The app connects to a Lyrion Music Server (default: localhost:9000).
Config file: ~/.config/lyrtui/config.toml
",
            version = env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    }

    let mut cfg = config::Config::load()?;

    // Run discovery if this is a first run (no config file) or auto_discover is on.
    // A configured server that answers is kept.
    let config_file_exists = config::config_path().exists();
    if (!config_file_exists || cfg.auto_discover)
        && let Some((discovered_ip, discovered_port)) =
            discovery::discover_lms(
                &cfg.broadcast_mask,
                config_file_exists.then_some(cfg.host.as_str()),
                Duration::from_secs(2),
            )
    {
        cfg.host = discovered_ip;
        cfg.port = discovered_port;
    }

    let client = Arc::new(LmsClient::new(cfg.base_url(), cfg.credentials()));

    install_panic_hook();
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)?;
    // Before the picker: its query, left unanswered, goes on reading the keyboard and would take
    // the answer to this one.
    let light_background = match cfg.theme.as_str() {
        "light" => true,
        "dark" => false,
        _ => {
            let mut options = terminal_colorsaurus::QueryOptions::default();
            options.timeout = Duration::from_millis(500);
            matches!(terminal_colorsaurus::theme_mode(options), Ok(terminal_colorsaurus::ThemeMode::Light))
        }
    };
    // Picker must be created after EnterAlternateScreen, before reading events.
    let mut picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks());
    // Konsole supports kitty graphics but its DA responses don't trigger from_query_stdio's
    // detection reliably — override halfblocks to kitty when running inside Konsole.
    if picker.protocol_type() == ratatui_image::picker::ProtocolType::Halfblocks
        && (std::env::var_os("KONSOLE_VERSION").is_some()
            || std::env::var_os("KONSOLE_DBUS_SERVICE").is_some())
    {
        picker.set_protocol_type(ratatui_image::picker::ProtocolType::Kitty);
    }
    // Remember the auto-detected protocol so switching back to "auto" can restore it at runtime.
    let auto_protocol = picker.protocol_type();
    artwork::apply_image_protocol(&mut picker, &cfg.image_protocol, auto_protocol);
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut events = EventReader::default();
    let input = |tick: Duration, wake: &dyn Fn() -> bool| events.poll_event(tick, wake);
    let result = run(&mut terminal, client, cfg, picker, auto_protocol, light_background, input).await;

    restore_terminal()?;
    result
}

/// Undo the terminal setup done in `main`.
fn restore_terminal() -> io::Result<()> {
    execute!(io::stdout(), LeaveAlternateScreen, DisableMouseCapture, Show)?;
    disable_raw_mode()
}

/// Give the terminal back before a crash message is printed. Without this a panic leaves the
/// shell in raw mode, and the message is lost with the alternate screen.
fn install_panic_hook() {
    let ui_thread = std::thread::current().id();
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // tokio catches panics in spawned tasks and the app carries on, so only the thread
        // running the UI may tear it down.
        if std::thread::current().id() == ui_thread {
            let _ = restore_terminal();
        }
        default_hook(info);
    }));
}

/// The event loop. Generic over the backend and the input source (`EventReader` in the app) so
/// tests can drive it without a real terminal.
async fn run<B: Backend>(
    terminal: &mut Terminal<B>,
    client: Arc<LmsClient>,
    cfg: config::Config,
    mut picker: Picker,
    auto_protocol: ratatui_image::picker::ProtocolType,
    light_background: bool,
    mut next_input: impl FnMut(Duration, &dyn Fn() -> bool) -> Result<InputEvent>,
) -> Result<()>
where
    B::Error: Send + Sync + 'static,
{
    let mut cfg = cfg;
    let (tx, mut rx) = mpsc::channel::<AppMsg>(64);
    let (vol_sync_tx, mut vol_sync_rx) = mpsc::channel::<(String, u8)>(32);
    let mut app = App::new(cfg.default_player.clone());
    app.apply_config(&cfg);
    app.light_background = light_background;
    if app.full_art_mode {
        app.focus_sidebar = false;
    }
    // Compute Now Playing panel height: art column is 18 cols; height = ceil(18 * fw / fh) + 2 borders.
    let base_status_height;
    {
        let fs = picker.font_size();
        let art_rows = (18u16 * fs.width).div_ceil(fs.height);
        app.status_height = art_rows;
        app.font_size = (fs.width, fs.height);
        base_status_height = art_rows;
    }
    // Set initial dynamic status height from actual terminal size (avoids a per-frame poll).
    // After this, dimensions are updated only on resize events so the image area stays stable.
    if let Ok(sz) = terminal.size() {
        utils::update_status_height(&mut app, sz.height, base_status_height);
    }
    let mut album_art: Option<StatefulProtocol> = None;
    let mut album_art_full: Option<StatefulProtocol> = None;
    let mut last_cover: Option<artwork::CoverImages> = None;
    let mut last_artwork_url: Option<String> = None;
    // Backoff state for a failed fetch of `last_artwork_url`: (next attempt at, attempts so far).
    let mut artwork_retry: Option<(Instant, u32)> = None;
    let mut sidebar_state = ListState::default();
    let mut main_state = ListState::default();
    let mut last_main_click: Option<(Instant, u16)> = None;
    let mut thumbnails: HashMap<String, StatefulProtocol> = HashMap::new();
    let mut thumbnail_images: HashMap<String, image::DynamicImage> = HashMap::new();
    let mut pending_thumbs: HashSet<String> = HashSet::new();
    let mut failed_thumbs: HashSet<String> = HashSet::new();
    let mut thumb_lru = artwork::ThumbLru::default();
    // Artist ids whose representative cover art is currently being resolved (see resolution loop).
    let mut pending_artist_art: HashSet<String> = HashSet::new();
    // Folder ids whose representative cover art is currently being resolved.
    let mut pending_folder_art: HashSet<u32> = HashSet::new();
    let mut pending_playlists: HashSet<String> = HashSet::new();

    // Background: server health + player list polling
    {
        let c = client.clone();
        let t = tx.clone();
        tokio::spawn(async move {
            loop {
                match c.server_status().await {
                    Ok(_) => {
                        let _ = t.send(AppMsg::Connected).await;
                        if let Ok(players) = c.get_players().await {
                            let pids: Vec<String> =
                                players.iter().map(|p| p.playerid.clone()).collect();
                            let _ = t.send(AppMsg::PlayersLoaded(players)).await;
                            // Fan the per-player status calls out concurrently instead of
                            // awaiting them serially (N round-trips → ~1 round-trip latency).
                            let mut set = tokio::task::JoinSet::new();
                            for pid in pids {
                                let c2 = c.clone();
                                set.spawn(async move {
                                    c2.get_player_status_info(&pid)
                                        .await
                                        .ok()
                                        .map(|(vol, synced)| (pid, vol, synced))
                                });
                            }
                            let mut volumes = std::collections::HashMap::new();
                            let mut sync_groups = std::collections::HashMap::new();
                            while let Some(res) = set.join_next().await {
                                if let Ok(Some((pid, vol, synced))) = res {
                                    volumes.insert(pid.clone(), vol);
                                    sync_groups.insert(pid, synced);
                                }
                            }
                            if !volumes.is_empty() {
                                let _ = t.send(AppMsg::PlayerVolumesLoaded(volumes)).await;
                            }
                            if !sync_groups.is_empty() {
                                let _ = t.send(AppMsg::PlayerSyncGroupsLoaded(sync_groups)).await;
                            }
                        }
                    }
                    Err(e) => {
                        let msg = if e.is::<api::AuthError>() {
                            AppMsg::AuthFailed
                        } else {
                            AppMsg::Disconnected
                        };
                        let _ = t.send(msg).await;
                    }
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });
    }

    // Background: debounced volume sync — coalesces rapid +/- keypresses into one API call
    {
        let c = client.clone();
        let tx = tx.clone();
        tokio::spawn(async move {
            use std::collections::HashMap;
            let debounce = Duration::from_millis(200);
            let far = || tokio::time::Instant::now() + Duration::from_secs(3600);
            let mut pending: HashMap<String, u8> = HashMap::new();
            let mut deadline = far();
            loop {
                tokio::select! {
                    msg = vol_sync_rx.recv() => match msg {
                        Some((pid, vol)) => {
                            pending.insert(pid, vol);
                            deadline = tokio::time::Instant::now() + debounce;
                        }
                        None => break,
                    },
                    _ = tokio::time::sleep_until(deadline) => {
                        for (pid, vol) in pending.drain() {
                            handlers::spawn_fire(&c, &tx, move |c| async move {
                                c.set_volume(&pid, vol).await
                            });
                        }
                        deadline = far();
                    }
                }
            }
        });
    }

    let mut needs_redraw = true;
    loop {
        // Drain all pending messages without blocking. This comes before the draw so that new data
        // is on screen in the same iteration it arrives.
        while let Ok(msg) = rx.try_recv() {
            needs_redraw = true;
            match msg {
                AppMsg::ArtworkDecoded { url, cover, accent, dimensions } => {
                    // A fetch for a track we have since skipped past: don't show its art.
                    if last_artwork_url.as_deref() != Some(url.as_str()) {
                        continue;
                    }
                    artwork_retry = None;
                    if let Some(c) = accent {
                        app.accent_color = Some(c);
                    }
                    app.art_image_size = Some(dimensions);
                    last_cover = Some(cover);
                    artwork::refresh_album_art(&last_cover, &mut picker, &mut album_art, &mut album_art_full);
                }
                AppMsg::ThumbnailLoaded(url, img, proto) => {
                    pending_thumbs.remove(&url);
                    thumb_lru.touch(&url);
                    thumbnail_images.insert(url.clone(), img);
                    thumbnails.insert(url, proto);
                    for old in thumb_lru.evict(artwork::MAX_THUMBS) {
                        thumbnails.remove(&old);
                        thumbnail_images.remove(&old);
                    }
                }
                AppMsg::ThumbnailFailed(url) => {
                    pending_thumbs.remove(&url);
                    failed_thumbs.insert(url);
                }
                AppMsg::ArtworkFetchFailed(url) => {
                    // Keep `last_artwork_url` so the loop below doesn't refetch on the very next
                    // iteration; schedule a retry with exponential backoff instead.
                    if last_artwork_url.as_deref() == Some(url.as_str()) {
                        let attempts = artwork_retry.map_or(0, |(_, n)| n) + 1;
                        let delay = ARTWORK_RETRY_BASE
                            .saturating_mul(1 << (attempts - 1).min(5))
                            .min(ARTWORK_RETRY_MAX);
                        artwork_retry = Some((Instant::now() + delay, attempts));
                    }
                }
                AppMsg::ArtistArtworkResolved(artist_id, url, albums) => {
                    pending_artist_art.remove(&artist_id);
                    if let Some(n) = albums {
                        app.artist_album_counts.insert(artist_id.clone(), n);
                    }
                    // Cache `None` too, so an artist with no resolvable art is not re-queried.
                    app.artist_artwork.insert(artist_id, url);
                }
                AppMsg::PlaylistCounted(id, count) => {
                    pending_playlists.remove(&id);
                    app.playlist_track_counts.insert(id, count);
                }
                AppMsg::FolderArtworkResolved(folder_id, url, items) => {
                    pending_folder_art.remove(&folder_id);
                    if let Some(n) = items {
                        app.folder_item_counts.insert(folder_id, n);
                    }
                    app.folder_artwork.insert(folder_id, url);
                }
                AppMsg::Connected if app.connection != app::ConnectionState::Connected => {
                    // Thumbnails/artwork that failed while the server was unreachable deserve a retry.
                    failed_thumbs.clear();
                    if let Some((at, _)) = artwork_retry.as_mut() {
                        *at = Instant::now();
                    }
                    handle_msg(&mut app, AppMsg::Connected, &client, &tx).await;
                }
                other => handle_msg(&mut app, other, &client, &tx).await,
            }
        }

        // Fetch artwork when the playing track changes
        let current_url = app
            .now_playing
            .as_ref()
            .and_then(|np| np.artwork_url.clone());
        if current_url != last_artwork_url {
            last_artwork_url = current_url.clone();
            artwork_retry = None;
            album_art = None;
            last_cover = None;
            // Only clear the image size when the new track has no artwork — if artwork is
            // coming, keep the old dimensions so the layout doesn't jump during the fetch.
            if current_url.is_none() {
                app.art_image_size = None;
            }
            // Keep the previous accent_color until the new image resolves.
            if let Some(url) = current_url {
                background::spawn_artwork_fetch(url, client.clone(), tx.clone());
            }
        } else if let Some((at, n)) = artwork_retry
            && Instant::now() >= at
            && let Some(url) = current_url
        {
            // Retry a failed fetch for the same track once its backoff has elapsed. Push the
            // deadline out until the result comes back so we don't fire again meanwhile.
            artwork_retry = Some((Instant::now() + ARTWORK_RETRY_MAX, n));
            background::spawn_artwork_fetch(url, client.clone(), tx.clone());
        }

        // Only redraw when something changed; prevents Sixel retransmission flicker and Kitty
        // blank-frame blinks on idle ticks.
        if needs_redraw {
            terminal.draw(|f| {
                ui::draw(
                    f,
                    &app,
                    album_art.as_mut(),
                    album_art_full.as_mut(),
                    &mut sidebar_state,
                    &mut main_state,
                    &mut thumbnails,
                    &cfg.host,
                    cfg.port,
                )
            })?;
        }
        needs_redraw = false;

        let term_h = terminal.size().map(|s| s.height).unwrap_or(24);

        // Resolve representative cover art for visible artists/folders. Resolved URLs land in
        // `app.artist_artwork` / `app.folder_artwork` and are then fetched by the thumbnail
        // prefetch block below.
        for idx in utils::thumb_range(term_h, &main_state, &app) {
            background::resolve_artist_art(&app, idx, &mut pending_artist_art, &client, &tx);
            background::resolve_folder_art(&app, idx, &mut pending_folder_art, &client, &tx);
            background::resolve_playlist_count(&app, idx, &mut pending_playlists, &client, &tx);
        }

        // Request thumbnails for currently visible items
        {
            let base = client.server_base_url();
            for idx in utils::thumb_range(term_h, &main_state, &app) {
                let Some(url) = utils::thumbnail_url_for(&app, idx, &base) else { continue };
                if thumbnails.contains_key(&url) {
                    thumb_lru.touch(&url);
                } else if !pending_thumbs.contains(&url)
                    && !failed_thumbs.contains(&url)
                {
                    pending_thumbs.insert(url.clone());
                    let c = client.clone();
                    let t = tx.clone();
                    let u = url.clone();
                    let pk = picker.clone();
                    let (fw, fh) = app.font_size;
                    let target_w = (crate::ui::THUMB_W as u32 * fw as u32).max(1);
                    let target_h = (2u32 * fh as u32).max(1);
                    tokio::spawn(async move {
                        match background::fetch_and_decode(&c, &u).await {
                            Some(img) => {
                                let small = img.resize(
                                    target_w,
                                    target_h,
                                    image::imageops::FilterType::Triangle,
                                );
                                // Fully resize+encode the protocol off the UI thread so the
                                // draw call never blocks: at render time needs_resize is None.
                                let proto = artwork::encode_thumb_protocol(&pk, small.clone());
                                let _ = t.send(AppMsg::ThumbnailLoaded(u, small, proto)).await;
                            }
                            None => {
                                let _ = t.send(AppMsg::ThumbnailFailed(u)).await;
                            }
                        }
                    });
                }
            }
        }

        let had_overlay = utils::has_overlay(&app);
        let prev_protocol = cfg.image_protocol.clone();

        match next_input(TICK_RATE, &|| !rx.is_empty())? {
            InputEvent::Key(key) if is_ctrl_c(&key) => break,
            InputEvent::Key(key) => {
                if app.config_modal.is_some() {
                    handlers::handle_config_key(&mut app, key, &mut cfg, &client, &tx);
                } else if app.sync_modal.is_some() {
                    handlers::handle_sync_modal_key(&mut app, key, &client, &tx).await;
                } else if app.confirm_quit {
                    handlers::handle_confirm_quit_key(&mut app, key).await;
                    if app.should_quit {
                        break;
                    }
                } else if app.confirm_clear_queue {
                    handlers::handle_confirm_clear_queue_key(&mut app, key, &client, &tx).await;
                } else if app.confirm_delete_queue_item.is_some() {
                    handlers::handle_confirm_delete_queue_item_key(&mut app, key, &client, &tx)
                        .await;
                } else if app.save_queue.is_some() {
                    handlers::handle_save_queue_key(&mut app, key, &client, &tx);
                } else if app.letter_jump {
                    handlers::handle_letter_jump_key(&mut app, key, &tx);
                } else if app.context_menu.is_some() {
                    handlers::handle_context_menu_key(&mut app, key, &client, &tx).await;
                } else if matches!(app.main_view, MainView::Search) && app.search_input_active {
                    handlers::handle_search_input_key(&mut app, key, &client, &tx).await;
                } else if matches!(app.main_view, MainView::AppSearch { .. })
                    && app.app_search_input_active
                {
                    handlers::handle_app_search_input_key(&mut app, key, &client, &tx).await;
                } else if app.local_filter.as_ref().is_some_and(|f| f.editing) {
                    handlers::handle_local_filter_key(&mut app, key);
                } else if matches!(app.main_view, MainView::Players)
                    && !app.focus_sidebar
                    && !app.full_art_mode
                    && matches!(key.code, crossterm::event::KeyCode::Char('s'))
                {
                    let idx = app.main_selected;
                    handlers::open_sync_modal(&mut app, &tx, idx);
                } else {
                    if key.code == crossterm::event::KeyCode::Esc {
                        let double = app
                            .esc_last_pressed
                            .take()
                            .map(|t| t.elapsed() < Duration::from_millis(500))
                            .unwrap_or(false);
                        if double {
                            app.confirm_quit = true;
                            app.quit_selected_button = 1;
                            needs_redraw = true;
                            continue;
                        }
                        app.esc_last_pressed = Some(Instant::now());
                    } else {
                        app.esc_last_pressed = None;
                    }
                    let action = key_to_action(key);
                    if matches!(action, Action::OpenConfig) {
                        app.config_modal = Some(ConfigModal::new(
                            &cfg.host,
                            cfg.port,
                            cfg.username.as_deref(),
                            cfg.password.as_deref(),
                            cfg.use_nerd_icons,
                            cfg.auto_discover,
                            &cfg.broadcast_mask,
                            cfg.disable_auto_colors,
                            cfg.accent_lightness,
                            &cfg.image_protocol,
                        ));
                        let c = client.clone();
                        let tx2 = tx.clone();
                        tokio::spawn(async move {
                            let v = c.get_server_info().await.ok().and_then(|i| i.version);
                            let _ = tx2.send(AppMsg::CurrentServerVersionLoaded(v)).await;
                        });
                    } else {
                        if handlers::handle_action(&mut app, action, &client, &tx, &vol_sync_tx)
                            .await
                        {
                            break;
                        }
                    }
                }
                needs_redraw = true;
            }
            InputEvent::Mouse(mouse) => {
                let area = terminal.size()?.into();
                handlers::handle_mouse_event(
                    &mut app,
                    mouse,
                    &client,
                    &tx,
                    &vol_sync_tx,
                    area,
                    &sidebar_state,
                    &main_state,
                    &mut last_main_click,
                    &mut cfg,
                )
                .await;
                if app.should_quit {
                    break;
                }
                needs_redraw = true;
            }
            InputEvent::Resize => {
                if let Ok(sz) = terminal.size() {
                    utils::update_status_height(&mut app, sz.height, base_status_height);
                }
                needs_redraw = true;
            }
            InputEvent::Tick => {}
            InputEvent::Disconnected => break,
        }

        // Apply and remember settings here, whichever key or click changed them.
        if cfg.image_protocol != prev_protocol {
            artwork::apply_image_protocol(&mut picker, &cfg.image_protocol, auto_protocol);
            artwork::refresh_album_art(&last_cover, &mut picker, &mut album_art, &mut album_art_full);
            thumbnails = artwork::rebuild_all_thumbnails(&thumbnail_images, &mut picker);
        }
        if app.global_volume_control != cfg.global_volume_control {
            cfg.global_volume_control = app.global_volume_control;
            let _ = cfg.save();
        }
        if app.full_art_mode != cfg.full_art_mode {
            cfg.full_art_mode = app.full_art_mode;
            let _ = cfg.save();
            // Render area size changes between modes; recreate protocol so the image is
            // retransmitted at the correct dimensions.
            artwork::refresh_album_art(&last_cover, &mut picker, &mut album_art, &mut album_art_full);
        }

        // When an overlay closes its Clear widget may overwrite image cells, causing terminals
        // to discard stored graphic-protocol data. Recreate affected protocols on overlay close.
        if had_overlay && !utils::has_overlay(&app) {
            let base = client.server_base_url();
            for idx in utils::thumb_range(term_h, &main_state, &app) {
                if let Some(url) = utils::thumbnail_url_for(&app, idx, &base)
                    && let Some(img) = thumbnail_images.get(&url)
                {
                    thumbnails.insert(url, picker.new_resize_protocol(img.clone()));
                }
            }
            artwork::refresh_album_art(&last_cover, &mut picker, &mut album_art, &mut album_art_full);
            needs_redraw = true;
        }

        // Navigating to a different view drops any active local filter (restores the full list
        // of the view it was opened on). One check here covers every navigation path.
        filter::clear_if_view_changed(&mut app);
    }

    if app.preferred_player != cfg.default_player {
        cfg.default_player = app.preferred_player.clone();
        let _ = cfg.save();
    }

    Ok(())
}

async fn handle_msg(
    app: &mut App,
    msg: AppMsg,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
) {
    use app::ConnectionState;
    // List replies can take a while. One the user has moved on from must not touch the screen, and
    // none of them may move the cursor, which was reset when the request went out.
    let msg = match msg {
        AppMsg::List { kind, id, .. } if !app.finish_load(kind, id) => return,
        AppMsg::List { reply: Some(list), .. } => *list,
        AppMsg::List { reply: None, .. } => AppMsg::Error("Couldn't load the list".to_string()),
        other => other,
    };
    match msg {
        AppMsg::List { .. } => {} // unwrapped above
        AppMsg::Connected => {
            let was_connected = app.connection == ConnectionState::Connected;
            app.connection = ConnectionState::Connected;
            if app.status_message.as_ref().is_some_and(|s| s.text == "Reconnecting...") {
                app.status_message = None;
            }
            if !was_connected {
                background::load_library(client.clone(), tx.clone());
                background::refresh_services(client.clone(), tx.clone());
            }
        }
        AppMsg::Disconnected => app.connection = ConnectionState::Disconnected,
        AppMsg::AuthFailed => app.connection = ConnectionState::AuthFailed,
        AppMsg::PlayersLoaded(players) => {
            if let Some(pid) = app.pick_active_player(&players) {
                if app.active_player.as_deref() != Some(&pid) {
                    // These dialogs ask about the queue of the player that was active.
                    app.confirm_delete_queue_item = None;
                    app.confirm_clear_queue = false;
                }
                if app.active_player.as_deref() != Some(&pid) || app.now_playing_handle.is_none() {
                    if let Some(h) = app.now_playing_handle.take() {
                        h.abort();
                    }
                    app.now_playing_handle = Some(background::start_now_playing_loop(
                        pid.clone(),
                        client.clone(),
                        tx.clone(),
                    ));
                }
                app.active_player = Some(pid);
            }
            app.players = players;
        }
        AppMsg::NowPlayingUpdated(pid, mut np) => {
            if app.active_player.as_deref() == Some(pid.as_str()) {
                // Preserve locally-pending volume so the 500ms poll doesn't overwrite
                // an optimistic mute/unmute before the server has processed the command.
                if app.volume_pending.contains_key(&pid)
                    && let Some(cur) = app.now_playing.as_ref()
                {
                    np.volume = cur.volume;
                }
                app.now_playing = Some(np);
            }
        }
        AppMsg::QueueLoaded(pid, mut q) => {
            // While songs are being moved the list on screen is ahead of the server's.
            let moving = app.queue_moves.as_ref().is_some_and(|m| m.in_progress(&pid));
            if app.active_player.as_deref() == Some(pid.as_str()) && !moving {
                utils::number_positions(&mut q);
                handlers::replace_queue(app, q, tx);
            }
        }
        // These three also arrive on a reconnect, possibly while their list is being filtered.
        AppMsg::ArtistsLoaded(a) => {
            app.artists = a;
            filter::reapply_if_active(app, &MainView::Library(LibraryView::Artists));
        }
        AppMsg::AlbumArtistsLoaded(a) => {
            app.album_artists = a;
            filter::reapply_if_active(app, &MainView::Library(LibraryView::AlbumArtists));
        }
        AppMsg::AlbumFound(from, id) => handlers::album_found(app, client, tx, from, id),
        AppMsg::PlaylistsLoaded(p) => {
            app.playlist_track_counts.clear(); // they may have changed too
            app.playlists = p;
            filter::reapply_if_active(app, &MainView::Library(LibraryView::Playlists));
        }
        AppMsg::SaveQueueExists(name) => {
            app.save_queue = Some(app::SaveQueue { cursor: name.chars().count(), name, replace: true });
        }
        AppMsg::RandomMixStateLoaded(avail, active) => {
            app.random_mix_available = Some(avail);
            app.random_mix_active = active;
        }
        AppMsg::DstmProvidersLoaded(list) => {
            // Keep the picker cursor on the active provider when the list first arrives.
            if matches!(app.main_view, MainView::DontStopTheMusic) && app.dstm_providers.is_empty()
                && let Some(i) = list.iter().position(|p| p.selected)
            {
                app.main_selected = i;
            }
            app.dstm_providers = list;
        }
        AppMsg::AlbumsLoaded(a) => {
            app.albums = a;
            filter::reapply_after_load(app, |v| matches!(v, MainView::Library(LibraryView::Albums { .. })));
        }
        AppMsg::TracksLoaded(mut t) => {
            utils::number_positions(&mut t);
            app.tracks = t;
            filter::reapply_after_load(app, |v| matches!(v, MainView::Library(LibraryView::Tracks { .. })));
        }
        AppMsg::RecentArtistsLoaded(a) => {
            app.recent_artists = a;
            filter::reapply_after_load(app, |v| matches!(v, MainView::Library(LibraryView::RecentlyPlayedArtists)));
        }
        AppMsg::NewMusicLoaded(a) => {
            app.new_music = a;
            filter::reapply_after_load(app, |v| matches!(v, MainView::Library(LibraryView::NewMusic)));
        }
        // Also sent on every reconnect, so it may only touch the list on screen at the top level.
        AppMsg::RadioServicesLoaded(items) => {
            app.radio_services = items.clone();
            if app.at_browse_root(&MainView::Radio) {
                app.radio_items = items;
                filter::reapply_if_active(app, &MainView::Radio);
            }
        }
        AppMsg::RadioItemsLoaded(items) => {
            app.radio_items = items;
            filter::reapply_after_load(app, |v| matches!(v, MainView::Radio));
        }
        // Also sent on every reconnect, so it may only touch the list on screen at the top level.
        AppMsg::AppServicesLoaded(items) => {
            app.app_services = items.clone();
            if app.at_browse_root(&MainView::Apps) {
                app.app_items = items;
                filter::reapply_if_active(app, &MainView::Apps);
            }
        }
        AppMsg::AppItemsLoaded(items) => {
            app.app_items = items;
            filter::reapply_after_load(app, |v| matches!(v, MainView::Apps));
        }
        AppMsg::FavItemsLoaded(items) => {
            app.fav_items = items;
            filter::reapply_after_load(app, |v| matches!(v, MainView::Favourites));
        }
        AppMsg::FolderItemsLoaded(items) => {
            app.folder_items = items;
            filter::reapply_after_load(app, |v| matches!(v, MainView::Library(LibraryView::Folder { .. })));
        }
        AppMsg::PlayerVolumesLoaded(volumes) => {
            let now = std::time::Instant::now();
            // Drop stale pending entries, then skip pids still within the guard window
            app.volume_pending
                .retain(|_, t| now.duration_since(*t).as_secs() < 3);
            for (pid, vol) in volumes {
                if !app.volume_pending.contains_key(&pid) {
                    if vol < 0 {
                        app.muted_volumes.insert(pid.clone(), vol.unsigned_abs() as u8);
                    }
                    app.player_volumes.insert(pid, vol.max(0) as u8);
                }
            }
        }
        AppMsg::PlayerSyncGroupsLoaded(groups) => {
            app.player_sync_groups = groups;
        }
        AppMsg::StatusMsg(msg) => background::set_timed_status(app, msg, false, tx),
        AppMsg::ClearStatusMsg(seq) => {
            if app.status_message_gen == seq {
                app.status_message = None;
            }
        }
        AppMsg::SearchResultsLoaded(results) => { app.search_results = results; }
        AppMsg::AppSearchResultsLoaded(items) => { app.app_search_results = items; }
        AppMsg::Error(e) => background::set_timed_status(app, e, true, tx),
        AppMsg::DiscoveredServers(servers) => {
            if let Some(modal) = app.config_modal.as_mut() {
                modal.is_scanning = false;
                modal.discovered_servers = servers;
                // Move focus to first discovered server (or back to scan button if none found),
                // unless the user went on to type in a field while the scan was running.
                if !modal.editing {
                    modal.selected_field = 7;
                }
            }
        }
        AppMsg::CurrentServerVersionLoaded(v) => {
            if let Some(modal) = app.config_modal.as_mut() {
                modal.server_version = v;
                modal.version_loading = false;
            }
        }
        AppMsg::ArtworkDecoded { .. }
        | AppMsg::ThumbnailLoaded(..)
        | AppMsg::ThumbnailFailed(_)
        | AppMsg::ArtworkFetchFailed(_)
        | AppMsg::ArtistArtworkResolved(..)
        | AppMsg::PlaylistCounted(..)
        | AppMsg::FolderArtworkResolved(..) => {
            // handled inline in the event loop
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use std::cell::Cell;

    fn screen(terminal: &Terminal<TestBackend>) -> String {
        terminal.backend().buffer().content().iter().map(|c| c.symbol()).collect()
    }

    // Regression: the loop drew before it read new messages, so every server reply sat unseen for
    // another full input wait.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn server_reply_is_drawn_before_waiting_for_input_again() {
        let lms = test_util::MockLms::start().await;
        let client = Arc::new(LmsClient::new(lms.url(), None));
        let cfg = config::Config {
            host: "127.0.0.1".into(),
            port: lms.port(),
            ..Default::default()
        };
        let picker = Picker::halfblocks();
        let protocol = picker.protocol_type();
        let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();

        // The server answers only once the loop is waiting for input. That wait ends when the
        // `Connected` message is queued, which is certain once the follow-up `players` request
        // has gone out. The next wait quits, so the message has to be on screen by then.
        lms.hold(true);
        let waits = Cell::new(0);
        let input = |_: Duration, has_messages: &dyn Fn() -> bool| {
            waits.set(waits.get() + 1);
            if waits.get() == 2 {
                return Ok(InputEvent::Disconnected);
            }
            assert!(!has_messages(), "the server was supposed to be silent so far");
            lms.hold(false);
            let start = Instant::now();
            while !lms.calls().iter().any(|c| c[1][0] == "players") {
                assert!(start.elapsed() < Duration::from_secs(10), "no players request");
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(has_messages());
            Ok(InputEvent::Tick)
        };
        run(&mut terminal, client, cfg, picker, protocol, false, input).await.unwrap();

        let screen = screen(&terminal);
        assert!(!screen.contains("Reconnecting to Lyrion server"), "stale frame: {screen}");
        assert!(screen.contains("Navigation"));
    }

    // Regression: the library was fetched once at launch, so it stayed empty for the whole session
    // if the server wasn't up yet.
    #[tokio::test]
    async fn library_loads_whenever_the_server_becomes_reachable() {
        let lms = test_util::MockLms::start_with(|params| match params[1][0].as_str() {
            Some("artists") => serde_json::json!({"artists_loop": [{"id": 1, "artist": "Abba"}]}),
            _ => serde_json::json!({}),
        })
        .await;
        let client = Arc::new(LmsClient::new(lms.url(), None));
        let (tx, mut rx) = mpsc::channel(64);
        let mut app = App::new(None);
        for _ in 0..2 {
            app.artists.clear();
            app.album_artists.clear();
            handle_msg(&mut app, AppMsg::Disconnected, &client, &tx).await;
            handle_msg(&mut app, AppMsg::Connected, &client, &tx).await;
            while app.artists.is_empty() || app.album_artists.is_empty() {
                let msg = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await;
                handle_msg(&mut app, msg.expect("library not loaded").unwrap(), &client, &tx).await;
            }
        }
    }

    #[tokio::test]
    async fn a_library_reload_keeps_an_open_filter() {
        let client = Arc::new(LmsClient::new("http://127.0.0.1:9/jsonrpc.js".into(), None));
        let (tx, _rx) = mpsc::channel(64);
        let artists = |names: &[&str]| -> Vec<api::Artist> {
            names
                .iter()
                .map(|n| serde_json::from_value(serde_json::json!({"id": 1, "artist": n})).unwrap())
                .collect()
        };
        let mut app = App::new(None);
        app.main_view = MainView::Library(LibraryView::Artists);
        filter::open(&mut app); // opened before the list arrived
        handle_msg(&mut app, AppMsg::ArtistsLoaded(artists(&["Abba", "Queen"])), &client, &tx).await;
        filter::clear(&mut app);
        assert_eq!(app.artists.len(), 2);
    }
}
