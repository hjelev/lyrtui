use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use ratatui::widgets::ListState;

use crate::api::{FolderItemType, LmsClient, PlaySource, Track};
use crate::app::{
    App, AppMsg, AppSearchNav, FilterBackup, ConnectionState, ContextMenu, HistoryEntry, MenuAction, QueueMoves, SaveQueue, FieldKind, FolderNav, IMAGE_PROTOCOLS, LibraryView, ListKind,
    MainView, MyMusicEntry, RadioNav, RandomMixEntry, SearchResultItem, SearchScope, SidebarItem, StatusMessage, SyncModal,
};
use crate::discovery;
use crate::events::Action;
use crate::background::ListTx;
use crate::{background, config, filter, ui, utils};

fn point_in(col: u16, row: u16, area: Rect) -> bool {
    col >= area.x && col < area.x + area.width && row >= area.y && row < area.y + area.height
}

/// Map a clicked terminal `row` to a list index, given the list's first/last inner rows
/// (`[top, bot)`), the rendered scroll `offset`, and the per-item row height. Returns `None`
/// when the row is outside the list area.
fn list_index_at_row(row: u16, top: u16, bot: u16, offset: usize, row_h: u16) -> Option<usize> {
    (row >= top && row < bot).then(|| offset + (row - top) as usize / row_h as usize)
}

const SEARCH_SCOPES: [SearchScope; 4] = [
    SearchScope::MyMusic,
    SearchScope::Radios,
    SearchScope::Apps,
    SearchScope::All,
];

fn map_control_button_to_action(btn_idx: usize) -> Action {
    match btn_idx {
        0 => Action::Prev,
        1 => Action::PlayPause,
        2 => Action::Stop,
        3 => Action::Next,
        4 => Action::ToggleShuffle,
        5 => Action::ToggleRepeat,
        6 => Action::VolumeDown,
        _ => Action::VolumeUp,
    }
}

/// Whether a click on screen row `row` follows closely on `last`, a click on a list item.
fn is_double_click(last: &Option<(Instant, u16)>, row: u16) -> bool {
    last.is_some_and(|(t, r)| r == row && t.elapsed().as_millis() < 500)
}

/// Say for a few seconds why an action can't be done.
fn notify(app: &mut App, tx: &mpsc::Sender<AppMsg>, msg: &str) {
    background::set_timed_status(app, msg.to_string(), true, tx);
}

/// The status message for a request the server refused or didn't answer.
fn failure_msg(err: &anyhow::Error) -> String {
    format!("That didn't work: {}", err.root_cause())
}

/// Spawn `op`, and send `ok_msg` or the error as a transient status message. Collapses the
/// repeated "clone client+tx, spawn task, send StatusMsg" pattern used throughout the
/// read-only action handlers.
fn spawn_status<F, Fut>(client: &Arc<LmsClient>, tx: &mpsc::Sender<AppMsg>, ok_msg: String, op: F)
where
    F: FnOnce(Arc<LmsClient>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = anyhow::Result<()>> + Send + 'static,
{
    let c = client.clone();
    let t = tx.clone();
    tokio::spawn(async move {
        let msg = match op(c).await {
            Ok(()) => AppMsg::StatusMsg(ok_msg),
            Err(e) => AppMsg::Error(failure_msg(&e)),
        };
        let _ = t.send(msg).await;
    });
}

/// Spawn `op` and report it only if it fails. The `spawn_status` sibling for actions whose
/// success shows by itself (e.g. play/seek/volume commands).
pub fn spawn_fire<F, Fut>(client: &Arc<LmsClient>, tx: &mpsc::Sender<AppMsg>, op: F)
where
    F: FnOnce(Arc<LmsClient>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = anyhow::Result<()>> + Send + 'static,
{
    let c = client.clone();
    let t = tx.clone();
    tokio::spawn(async move {
        if let Err(e) = op(c).await {
            let _ = t.send(AppMsg::Error(failure_msg(&e))).await;
        }
    });
}

/// Spawn an add-to-favourites call for `url`, surfacing a success or failure status message.
fn spawn_add_to_favorites(
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
    pid: String,
    url: String,
    name: String,
) {
    let c = client.clone();
    let t = tx.clone();
    tokio::spawn(async move {
        if c.add_to_favorites(&pid, &url, &name).await.is_ok() {
            let _ = t
                .send(AppMsg::StatusMsg(format!("Added \"{}\" to favourites", name)))
                .await;
        } else {
            let _ = t
                .send(AppMsg::Error("Could not add to favourites".to_string()))
                .await;
        }
    });
}

/// Seeks the current track to the position corresponding to a left-click at
/// column `col` within the progress-bar fill rect `bar`. Updates the elapsed
/// time optimistically so the bar moves immediately, then fires the seek.
fn seek_to_click(
    app: &mut App,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
    col: u16,
    bar: Rect,
) {
    let Some(pid) = app.active_pid() else {
        return;
    };
    let Some(np) = app.now_playing.as_ref() else {
        return;
    };
    if np.duration <= 0.0 || bar.width == 0 {
        return;
    }
    let frac = ((col.saturating_sub(bar.x)) as f64 / bar.width as f64).clamp(0.0, 1.0);
    let secs = frac * np.duration;
    if let Some(np) = app.now_playing.as_mut() {
        np.elapsed = secs;
    }
    spawn_fire(client, tx, move |c| async move { c.seek(&pid, secs).await });
}

/// Seconds the seek keys move by.
const SEEK_STEP: i32 = 10;

/// Move `delta` seconds within the current track. The server does the sum, so quick presses add up
/// even when a position report from before the last one arrives in between.
fn seek_by(app: &mut App, client: &Arc<LmsClient>, tx: &mpsc::Sender<AppMsg>, delta: i32) {
    let Some(pid) = app.active_pid() else {
        return;
    };
    let Some(np) = app.now_playing.as_mut().filter(|np| np.track_id.is_some()) else {
        return;
    };
    if np.duration <= 0.0 {
        // The server answers any seek in a stream without a length by restarting it.
        notify(app, tx, "Can't seek in a live stream");
        return;
    }
    np.elapsed = (np.elapsed + delta as f64).clamp(0.0, np.duration);
    spawn_fire(client, tx, move |c| async move { c.seek_by(&pid, delta).await });
}

fn set_volume_from_click(
    app: &mut App,
    vol_sync_tx: &mpsc::Sender<(String, u8)>,
    col: u16,
    bar: Rect,
    pid: &str,
) {
    if bar.width == 0 {
        return;
    }
    let frac = (col.saturating_sub(bar.x) as f64 / bar.width as f64).clamp(0.0, 1.0);
    let nv = (frac * 100.0).round() as u8;
    app.player_volumes.insert(pid.to_string(), nv);
    app.volume_pending.insert(pid.to_string(), std::time::Instant::now());
    if app.active_player.as_deref() == Some(pid)
        && let Some(np) = app.now_playing.as_mut()
    {
        np.volume = nv;
    }
    let _ = vol_sync_tx.try_send((pid.to_string(), nv));
}

fn cycle_search_scope(
    forward: bool,
    app: &mut App,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
) {
    let idx = SEARCH_SCOPES
        .iter()
        .position(|s| s == &app.search_scope)
        .unwrap_or(0);
    app.search_scope = SEARCH_SCOPES[if forward {
        (idx + 1) % 4
    } else {
        (idx + 3) % 4
    }]
    .clone();
    run_search(app, client, tx);
}

/// Run the global search for the current query and scope. Does nothing without a query.
fn run_search(app: &mut App, client: &Arc<LmsClient>, tx: &mpsc::Sender<AppMsg>) {
    if app.search_query.is_empty() {
        return;
    }
    app.search_results = vec![];
    app.main_selected = 0;
    background::trigger_search(
        app.search_query.clone(),
        app.search_scope.clone(),
        app.app_services.clone(),
        app.radio_services.clone(),
        app.active_pid().unwrap_or_default(),
        client.clone(),
        ListTx::new(app, ListKind::Search, tx),
    );
}


// --- Overlay mouse handlers --------------------------------------------------
// Each of these is called from handle_mouse_event while its overlay is open. The
// overlay always consumes the event (handle_mouse_event returns afterwards), so
// these only need to act on left-clicks (and, where relevant, scroll).

/// Sync modal: toggle player checkboxes, confirm, or dismiss.
fn handle_sync_modal_mouse(
    app: &mut App,
    mouse: MouseEvent,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
    terminal_area: Rect,
) {
    let (col, row) = (mouse.column, mouse.row);
    if let MouseEventKind::Down(MouseButton::Left) = mouse.kind {
        let n = app
            .sync_modal
            .as_ref()
            .map(|m| m.other_players.len())
            .unwrap_or(0);
        let (popup, player_rects, [sync_rect, cancel_rect]) =
            ui::compute_sync_modal_rects(terminal_area, n);
        if point_in(col, row, sync_rect) {
            apply_sync(app, client, tx);
        } else if point_in(col, row, cancel_rect) {
            app.sync_modal = None;
        } else if let Some(modal) = app.sync_modal.as_mut() {
            if let Some(i) = player_rects.iter().position(|r| point_in(col, row, *r)) {
                modal.focus_buttons = false;
                modal.list_selected = i;
                if let Some(c) = modal.checked.get_mut(i) {
                    *c = !*c;
                }
            } else if !point_in(col, row, popup) {
                app.sync_modal = None;
            }
        }
    }
}

/// Clear-queue confirmation: clear on OK, dismiss otherwise.
fn handle_clear_queue_mouse(
    app: &mut App,
    mouse: MouseEvent,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
    terminal_area: Rect,
) {
    let (col, row) = (mouse.column, mouse.row);
    if let MouseEventKind::Down(MouseButton::Left) = mouse.kind {
        let (popup, [ok_rect, cancel_rect]) = ui::compute_clear_queue_button_rects(terminal_area);
        if point_in(col, row, ok_rect) {
            app.confirm_clear_queue = false;
            if let Some(pid) = app.active_pid() {
                spawn_status(client, tx, "Queue cleared".to_string(), move |c| async move {
                    c.clear_queue(&pid).await
                });
            }
        } else if point_in(col, row, cancel_rect) || !point_in(col, row, popup) {
            app.confirm_clear_queue = false;
        }
    }
}

/// Quit confirmation: quit on Quit, dismiss otherwise.
fn handle_quit_confirm_mouse(app: &mut App, mouse: MouseEvent, terminal_area: Rect) {
    let (col, row) = (mouse.column, mouse.row);
    if let MouseEventKind::Down(MouseButton::Left) = mouse.kind {
        let (popup, [quit_rect, cancel_rect]) = ui::compute_quit_button_rects(terminal_area);
        if point_in(col, row, quit_rect) {
            app.confirm_quit = false;
            app.should_quit = true;
        } else if point_in(col, row, cancel_rect) || !point_in(col, row, popup) {
            app.confirm_quit = false;
            app.quit_selected_button = 1;
        }
    }
}

/// Delete-queue-item dialog: run the chosen action, dismiss on outside click.
fn handle_delete_queue_mouse(
    app: &mut App,
    mouse: MouseEvent,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
    terminal_area: Rect,
    idx: usize,
) {
    let (col, row) = (mouse.column, mouse.row);
    if let MouseEventKind::Down(MouseButton::Left) = mouse.kind {
        let queue_len = utils::full_queue_len(app);
        let pos = utils::server_pos(&app.queue, idx);
        let (popup, opt_rects) = ui::compute_delete_queue_button_rects(terminal_area);
        let clicked = opt_rects.iter().enumerate().find_map(|(i, r)| {
            if point_in(col, row, *r) { Some(i as u8) } else { None }
        });
        if let Some(choice) = clicked {
            let enabled = [true, pos > 0, pos + 1 < queue_len, true, true];
            if enabled[choice as usize] {
                app.confirm_delete_queue_item = None;
                app.delete_queue_selected_button = 0;
                if choice < 4 {
                    execute_delete_queue_choice(app, client, tx, idx, choice, queue_len);
                }
            }
        } else if !point_in(col, row, popup) {
            app.confirm_delete_queue_item = None;
        }
    }
}

/// Config modal: save, dismiss, or focus/activate a field.
fn handle_config_modal_mouse(
    app: &mut App,
    mouse: MouseEvent,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
    cfg: &mut config::Config,
    terminal_area: Rect,
) {
    let (col, row) = (mouse.column, mouse.row);
    if let MouseEventKind::Down(MouseButton::Left) = mouse.kind {
        let n_servers = app
            .config_modal
            .as_ref()
            .map(|m| m.discovered_servers.len())
            .unwrap_or(0);
        let (modal_area, field_rects) = ui::compute_config_modal_rects(terminal_area, n_servers);
        let (_, btn_rects) = ui::compute_config_modal_button_rects(terminal_area, n_servers);
        if point_in(col, row, btn_rects[0]) {
            apply_config_save(app, cfg, client);
        } else if point_in(col, row, btn_rects[1]) {
            app.config_modal = None;
        } else if let Some(idx) = field_rects.iter().position(|r| point_in(col, row, *r)) {
            if let Some(modal) = app.config_modal.as_mut() {
                modal.selected_field = idx;
            }
            activate_config_field(app, idx, cfg, client, tx);
        } else if !point_in(col, row, modal_area) {
            app.config_modal = None;
        }
    }
}

/// Context menu: scroll selection, run the clicked option, or dismiss.
async fn handle_context_menu_mouse(
    app: &mut App,
    mouse: MouseEvent,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
    terminal_area: Rect,
) {
    let (col, row) = (mouse.column, mouse.row);
    match mouse.kind {
        MouseEventKind::ScrollUp => {
            if let Some(m) = app.context_menu.as_mut()
                && m.selected > 0
            {
                m.selected -= 1;
            }
        }
        MouseEventKind::ScrollDown => {
            if let Some(m) = app.context_menu.as_mut()
                && m.selected + 1 < m.options.len()
            {
                m.selected += 1;
            }
        }
        MouseEventKind::Down(MouseButton::Left) => {
            let option_count = app
                .context_menu
                .as_ref()
                .map(|m| m.options.len())
                .unwrap_or(0);
            let menu_area = ui::compute_context_menu_rect(terminal_area, option_count);
            if point_in(col, row, menu_area) {
                let opt_top = menu_area.y + 1;
                let opt_bot = menu_area.y + menu_area.height.saturating_sub(1);
                if row >= opt_top && row < opt_bot {
                    let opt_idx = (row - opt_top) as usize;
                    if opt_idx < option_count {
                        if let Some(m) = app.context_menu.as_mut() {
                            m.selected = opt_idx;
                        }
                        execute_context_menu_action(app, client, tx).await;
                    }
                }
            } else {
                app.context_menu = None;
            }
        }
        _ => {}
    }
}

/// Full-art mode: clicks on the image/exit/player close it, control buttons map to
/// playback actions, the progress bar seeks, and the queue list selects/plays a track.
#[allow(clippy::too_many_arguments)]
async fn handle_full_art_mouse(
    app: &mut App,
    mouse: MouseEvent,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
    vol_sync_tx: &mpsc::Sender<(String, u8)>,
    terminal_area: Rect,
    main_state: &ListState,
) {
    let (col, row) = (mouse.column, mouse.row);
    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            let image_rect = ui::compute_full_art_image_rect(terminal_area, app);
            if point_in(col, row, image_rect) {
                exit_full_art(app);
                return;
            }
            let exit_rect = ui::compute_full_art_footer_exit_rect(terminal_area);
            if point_in(col, row, exit_rect) {
                exit_full_art(app);
                return;
            }
            let ctrl_rects = ui::compute_full_art_control_rects(terminal_area, app);
            if let Some((btn_idx, _)) = ctrl_rects
                .iter()
                .enumerate()
                .find(|(_, r)| point_in(col, row, **r))
            {
                handle_action(
                    app,
                    map_control_button_to_action(btn_idx),
                    client,
                    tx,
                    vol_sync_tx,
                )
                .await;
                return;
            }
            let prog_rect = ui::compute_full_art_progress_rect(terminal_area, app);
            if point_in(col, row, prog_rect) {
                seek_to_click(app, client, tx, col, prog_rect);
                return;
            }
            let queue_rect = ui::compute_full_art_queue_rect(terminal_area, app);
            if point_in(col, row, queue_rect) {
                let inner_top = queue_rect.y + 1;
                let inner_bot = queue_rect.y + queue_rect.height.saturating_sub(1);
                if row >= inner_top && row < inner_bot {
                    let rel = (row - inner_top) as usize;
                    let idx = main_state.offset() + rel / 2;
                    if idx < app.queue.len() {
                        app.main_selected = idx;
                        if let Some(pid) = app.active_pid() {
                            let pos = utils::server_pos(&app.queue, idx);
                            spawn_fire(client, tx, move |c| async move {
                                c.play_track_index(&pid, pos).await
                            });
                        }
                    }
                }
            }
            if let Some(vol_rect) = ui::compute_full_art_footer_vol_icon_rect(terminal_area, app)
                && point_in(col, row, vol_rect)
            {
                if let Some(pid) = app.active_pid() {
                    toggle_mute_player(app, vol_sync_tx, &pid);
                }
                return;
            }
            let player_rect = ui::compute_full_art_footer_player_rect(terminal_area, app);
            if point_in(col, row, player_rect) {
                exit_full_art(app);
                jump_to(app, MainView::Players);
            }
        }
        MouseEventKind::ScrollUp => {
            let queue_rect = ui::compute_full_art_queue_rect(terminal_area, app);
            if point_in(col, row, queue_rect) {
                app.main_selected = app.main_selected.saturating_sub(1);
            }
        }
        MouseEventKind::ScrollDown => {
            let queue_rect = ui::compute_full_art_queue_rect(terminal_area, app);
            if point_in(col, row, queue_rect) {
                let max = app.queue.len().saturating_sub(1);
                if app.main_selected < max {
                    app.main_selected += 1;
                }
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_mouse_event(
    app: &mut App,
    mouse: MouseEvent,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
    vol_sync_tx: &mpsc::Sender<(String, u8)>,
    terminal_area: Rect,
    sidebar_state: &ListState,
    main_state: &ListState,
    last_main_click: &mut Option<(Instant, u16)>,
    cfg: &mut config::Config,
) {
    let (sidebar_area, main_area) = ui::compute_areas(terminal_area, app.status_height);
    let col = mouse.column;
    let row = mouse.row;

    app.letter_jump = false;
    // Modal/menu overlays each intercept all mouse events while open.
    if app.save_queue.is_some() {
        if matches!(mouse.kind, MouseEventKind::Down(_))
            && !point_in(col, row, ui::compute_save_queue_rect(terminal_area))
        {
            app.save_queue = None;
        }
        return;
    }
    if app.sync_modal.is_some() {
        handle_sync_modal_mouse(app, mouse, client, tx, terminal_area);
        return;
    }
    if app.confirm_clear_queue {
        handle_clear_queue_mouse(app, mouse, client, tx, terminal_area);
        return;
    }
    if app.confirm_quit {
        handle_quit_confirm_mouse(app, mouse, terminal_area);
        return;
    }
    if let Some(idx) = app.confirm_delete_queue_item {
        handle_delete_queue_mouse(app, mouse, client, tx, terminal_area, idx);
        return;
    }
    if app.config_modal.is_some() {
        handle_config_modal_mouse(app, mouse, client, tx, cfg, terminal_area);
        return;
    }
    if app.context_menu.is_some() {
        // The first click of a double-click opened this menu: play the item instead.
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && is_double_click(last_main_click, row)
        {
            *last_main_click = None;
            app.context_menu = None;
            handle_main_select(app, client, tx).await;
            return;
        }
        handle_context_menu_mouse(app, mouse, client, tx, terminal_area).await;
        return;
    }

    // Full art mode intercepts all mouse events
    if app.full_art_mode {
        handle_full_art_mouse(
            app,
            mouse,
            client,
            tx,
            vol_sync_tx,
            terminal_area,
            main_state,
        )
        .await;
        return;
    }

    match mouse.kind {
        MouseEventKind::Down(MouseButton::Right) => {
            handle_action(app, Action::Back, client, tx, vol_sync_tx).await;
        }
        MouseEventKind::Down(MouseButton::Left) => {
            let ctrl_rects = ui::compute_statusbar_control_rects(terminal_area, app);
            let ctrl_hit = ctrl_rects
                .iter()
                .enumerate()
                .find(|(_, r)| point_in(col, row, **r));
            if let Some((btn_idx, _)) = ctrl_hit {
                handle_action(
                    app,
                    map_control_button_to_action(btn_idx),
                    client,
                    tx,
                    vol_sync_tx,
                )
                .await;
            } else if let Some(bar) = Some(ui::compute_statusbar_progress_rect(terminal_area, app))
            .filter(|b| point_in(col, row, *b))
            {
                seek_to_click(app, client, tx, col, bar);
            } else {
                let art_rect = ui::compute_statusbar_art_rect(terminal_area, app);
                if point_in(col, row, art_rect) && app.now_playing.is_some() {
                    enter_full_art(app);
                }
            }

            if let Some(vol_rect) =
                ui::compute_statusbar_vol_icon_rect(terminal_area, app.status_height, app)
                && point_in(col, row, vol_rect)
            {
                if let Some(pid) = app.active_pid() {
                    toggle_mute_player(app, vol_sync_tx, &pid);
                }
                return;
            }

            let title_rect = ui::compute_statusbar_title_area(terminal_area, app.status_height);
            if point_in(col, row, title_rect) {
                jump_to(app, MainView::Players);
                return;
            }

            let np_title_rect = ui::compute_statusbar_np_title_rect(terminal_area, app);
            if point_in(col, row, np_title_rect) && app.now_playing.is_some() {
                let idx = now_playing_queue_index(app);
                if matches!(app.main_view, MainView::Queue) {
                    app.main_selected = idx;
                } else {
                    jump_to(app, MainView::Queue);
                    app.main_selected = now_playing_queue_index(app);
                }
                return;
            }

            let nav_title_rect =
                ui::compute_sidebar_nav_title_rect(terminal_area, app.status_height);
            if !app.full_art_mode && point_in(col, row, nav_title_rect) {
                app.confirm_quit = true;
                app.quit_selected_button = 1;
                return;
            }

            if !app.full_art_mode && point_in(col, row, sidebar_area) {
                app.focus_sidebar = true;
                let inner_top = sidebar_area.y + 1;
                let inner_bot = sidebar_area.y + sidebar_area.height.saturating_sub(1);
                if let Some(idx) =
                    list_index_at_row(row, inner_top, inner_bot, sidebar_state.offset(), 1)
                    && idx < app.sidebar_items.len()
                {
                    app.sidebar_selected = idx;
                    handle_action(app, Action::Select, client, tx, vol_sync_tx).await;
                }
            } else if point_in(col, row, main_area) {
                app.focus_sidebar = false;
                // The local-filter box (when active) steals 3 rows off the top of the panel,
                // pushing the list down. Only filterable views can have it active, so this
                // offset is always 0 for Players/Search.
                let filter_off = if app.local_filter.is_some() { 3 } else { 0 };
                let inner_top = main_area.y + 1 + filter_off;
                let inner_bot = main_area.y + main_area.height.saturating_sub(1);

                // Players view has a special layout: power buttons + global row on top,
                // then per-player rows. Handle it independently.
                if matches!(app.main_view, MainView::Players) {
                    let inner_x = main_area.x + 1;
                    // +1 for the pill endcap / leading space on each row
                    let pwr_start_x = inner_x + 1;
                    let pwr_end_x = pwr_start_x + ui::PLAYERS_PWR_BTN_W;

                    // Use the same shared layout helper draw_players renders with, so click
                    // targets always match what's drawn.
                    let ui::PlayersRowLayout {
                        vol_str_w,
                        bar_w: player_bar_w,
                        name_col_w: player_name_col_w,
                    } = ui::players_row_layout(main_area, app.use_nerd_icons);
                    // label = " {name}  " → 1 + name_col_w + 2 = name_col_w + 3
                    let label_w = player_name_col_w + 3;
                    let sync_btn_x = pwr_end_x + label_w as u16;
                    let sync_btn_end = sync_btn_x + ui::PLAYERS_SYNC_BTN_W;
                    // Vol str starts at same column for global and per-player rows (bars are aligned)
                    let vol_str_start_x = sync_btn_end + player_bar_w as u16;

                    if row == inner_top {
                        // Global row
                        if col >= pwr_start_x && col < pwr_end_x {
                            // Global power button: toggle all players on/off
                            toggle_all_players_power(app, client, tx);
                        } else if col > pwr_end_x && col < pwr_end_x + 4 {
                            // Checkbox "[x]"/"[ ]": toggle global volume control
                            app.players_focus_global = true;
                            app.global_volume_control = !app.global_volume_control;
                        } else if col >= sync_btn_end && col < sync_btn_end + player_bar_w as u16 {
                            // Volume bar click on global row: set all players to clicked volume
                            let bar = Rect::new(sync_btn_end, row, player_bar_w as u16, 1);
                            for pid in app.player_ids() {
                                set_volume_from_click(app, vol_sync_tx, col, bar, &pid);
                            }
                            app.players_focus_global = true;
                        } else if col >= vol_str_start_x && col < vol_str_start_x + vol_str_w as u16
                        {
                            // Vol icon in global row: mute/unmute all players
                            toggle_mute_all(app, vol_sync_tx);
                        } else {
                            app.players_focus_global = true;
                        }
                    } else if row > inner_top && row < inner_bot {
                        let vis_i = (row - inner_top - 1) as usize;
                        let player_i = main_state.offset() + vis_i;
                        if col >= pwr_start_x && col < pwr_end_x {
                            // Individual player power button
                            if let Some(p) = app.players.get(player_i) {
                                let pid = p.playerid.clone();
                                let turn_on = p.power == 0;
                                spawn_fire(client, tx, move |c| async move {
                                    c.set_power(&pid, turn_on).await
                                });
                            }
                        } else if col >= sync_btn_x && col < sync_btn_end {
                            open_sync_modal(app, tx, player_i);
                        } else if col >= sync_btn_end && col < sync_btn_end + player_bar_w as u16 {
                            // Volume bar click: set this player's volume
                            if let Some(p) = app.players.get(player_i) {
                                let bar = Rect::new(sync_btn_end, row, player_bar_w as u16, 1);
                                let pid = p.playerid.clone();
                                set_volume_from_click(app, vol_sync_tx, col, bar, &pid);
                            }
                            app.players_focus_global = false;
                            app.main_selected = player_i;
                        } else if col >= vol_str_start_x && col < vol_str_start_x + vol_str_w as u16
                        {
                            // Vol icon: mute/unmute this specific player
                            if let Some(p) = app.players.get(player_i) {
                                let pid = p.playerid.clone();
                                toggle_mute_player(app, vol_sync_tx, &pid);
                            }
                        } else if player_i < app.players.len() {
                            app.players_focus_global = false;
                            app.main_selected = player_i;
                            handle_action(app, Action::Select, client, tx, vol_sync_tx).await;
                        }
                    }
                    return;
                }

                // Search view: input box, tab bar, and results have non-standard layout
                if matches!(app.main_view, MainView::Search) {
                    let (input_rect, tab_rect) = ui::compute_search_panel_rects(main_area);
                    if point_in(col, row, input_rect) {
                        app.search_input_active = true;
                        return;
                    }
                    if point_in(col, row, tab_rect) {
                        if let Some(scope) =
                            ui::search_scope_at_col(col, tab_rect, app.use_nerd_icons)
                            && scope != app.search_scope
                        {
                            app.search_scope = scope;
                            run_search(app, client, tx);
                        }
                        return;
                    }
                }
                if matches!(app.main_view, MainView::AppSearch { .. })
                    && point_in(col, row, ui::compute_search_panel_rects(main_area).0)
                {
                    app.app_search_input_active = true;
                    return;
                }

                // The search views have rows of their own above the results: the input box, and the
                // tab bar in the global search.
                let list_top = match app.main_view {
                    MainView::Search => inner_top + 4,
                    MainView::AppSearch { .. } => inner_top + 3,
                    _ => inner_top,
                };
                let row_h = if utils::uses_two_row_layout(&app.main_view) {
                    2
                } else {
                    1
                };
                if let Some(idx) =
                    list_index_at_row(row, list_top, inner_bot, main_state.offset(), row_h)
                    && idx < utils::main_list_len(app)
                {
                    *last_main_click = Some((Instant::now(), row));
                    app.main_selected = idx;
                    // Keys go to the results from here on, not to the search box.
                    app.search_input_active = false;
                    app.app_search_input_active = false;

                    if !utils::is_main_item_playable(app) {
                        handle_action(app, Action::Select, client, tx, vol_sync_tx).await;
                    } else {
                        open_action_menu(app);
                    }
                }
            }
        }
        MouseEventKind::ScrollUp => {
            if point_in(col, row, sidebar_area) {
                app.focus_sidebar = true;
            } else if point_in(col, row, main_area) {
                app.focus_sidebar = false;
            }
            handle_action(app, Action::NavUp, client, tx, vol_sync_tx).await;
        }
        MouseEventKind::ScrollDown => {
            if point_in(col, row, sidebar_area) {
                app.focus_sidebar = true;
            } else if point_in(col, row, main_area) {
                app.focus_sidebar = false;
            }
            handle_action(app, Action::NavDown, client, tx, vol_sync_tx).await;
        }
        _ => {}
    }
}

pub async fn handle_context_menu_key(
    app: &mut App,
    key: KeyEvent,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
) {
    let Some(menu) = app.context_menu.as_mut() else {
        return;
    };
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => {
            if menu.selected > 0 {
                menu.selected -= 1;
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if menu.selected < menu.options.len() - 1 {
                menu.selected += 1;
            }
        }
        KeyCode::Enter => {
            execute_context_menu_action(app, client, tx).await;
        }
        KeyCode::Esc | KeyCode::Char('q') => {
            app.context_menu = None;
        }
        _ => {}
    }
}

pub fn open_sync_modal(app: &mut App, tx: &mpsc::Sender<AppMsg>, player_index: usize) {
    let Some(player) = app.players.get(player_index) else {
        return;
    };
    if app.players.len() < 2 {
        notify(app, tx, "There is no other player to sync with");
        return;
    }
    let pid = player.playerid.clone();
    let player_name = player.name.clone();
    let synced_ids = app
        .player_sync_groups
        .get(&pid)
        .cloned()
        .unwrap_or_default();
    let other_players: Vec<_> = app
        .players
        .iter()
        .filter(|p| p.playerid != pid)
        .cloned()
        .collect();
    let checked = other_players
        .iter()
        .map(|p| {
            synced_ids
                .iter()
                .any(|id| id.eq_ignore_ascii_case(&p.playerid))
        })
        .collect();
    app.sync_modal = Some(SyncModal {
        player_id: pid,
        player_name,
        initial_synced_ids: synced_ids,
        other_players,
        checked,
        list_selected: 0,
        focus_buttons: false,
        selected_button: 0,
    });
}

fn apply_sync(app: &mut App, client: &Arc<LmsClient>, tx: &mpsc::Sender<AppMsg>) {
    let Some(modal) = app.sync_modal.take() else {
        return;
    };
    let now_checked: Vec<String> = modal
        .other_players
        .iter()
        .zip(modal.checked.iter())
        .filter(|(_, c)| **c)
        .map(|(p, _)| p.playerid.clone())
        .collect();

    // Players that were synced but are now unchecked.
    let mut leaving: Vec<String> = modal
        .initial_synced_ids
        .iter()
        .filter(|pid| !now_checked.contains(pid))
        .cloned()
        .collect();
    // If all are unchecked and self was in a group, unsync self too
    if now_checked.is_empty() && !modal.initial_synced_ids.is_empty() {
        leaving.push(modal.player_id.clone());
    }

    // One task, in order: each call changes group membership the next one depends on. A failed
    // call doesn't stop the rest.
    let player_id = modal.player_id;
    spawn_fire(client, tx, move |c| async move {
        let mut outcome = Ok(());
        for pid in &leaving {
            outcome = outcome.and(c.unsync(pid).await);
        }
        // Every checked player joins player_id's group, so it keeps playing its own queue.
        for pid in &now_checked {
            outcome = outcome.and(c.sync_with(&player_id, pid).await);
        }
        outcome
    });
}

pub async fn handle_sync_modal_key(
    app: &mut App,
    key: KeyEvent,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
) {
    let Some(modal) = app.sync_modal.as_mut() else {
        return;
    };
    let n = modal.other_players.len();
    match key.code {
        KeyCode::Esc => {
            app.sync_modal = None;
        }
        KeyCode::Up | KeyCode::Char('k') => {
            if !modal.focus_buttons {
                if modal.list_selected > 0 {
                    modal.list_selected -= 1;
                }
            } else {
                modal.focus_buttons = false;
                if n > 0 {
                    modal.list_selected = n - 1;
                }
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if !modal.focus_buttons {
                if modal.list_selected + 1 < n {
                    modal.list_selected += 1;
                } else {
                    modal.focus_buttons = true;
                }
            }
        }
        KeyCode::Tab => {
            modal.focus_buttons = !modal.focus_buttons;
        }
        KeyCode::Char(' ') => {
            if !modal.focus_buttons
                && let Some(c) = modal.checked.get_mut(modal.list_selected)
            {
                *c = !*c;
            }
        }
        KeyCode::Left | KeyCode::Char('h') => {
            if modal.focus_buttons {
                modal.selected_button = 0;
            }
        }
        KeyCode::Right | KeyCode::Char('l') => {
            if modal.focus_buttons {
                modal.selected_button = 1;
            }
        }
        KeyCode::Enter => {
            if modal.focus_buttons {
                if modal.selected_button == 0 {
                    apply_sync(app, client, tx);
                } else {
                    app.sync_modal = None;
                }
            } else {
                // Toggle checkbox on Enter when list is focused
                if let Some(c) = modal.checked.get_mut(modal.list_selected) {
                    *c = !*c;
                }
            }
        }
        _ => {}
    }
}

pub async fn handle_confirm_clear_queue_key(
    app: &mut App,
    key: KeyEvent,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
) {
    match key.code {
        KeyCode::Tab | KeyCode::Right | KeyCode::Left => {
            app.clear_queue_selected_button = 1 - app.clear_queue_selected_button;
        }
        KeyCode::Char('y') => {
            app.confirm_clear_queue = false;
            app.clear_queue_selected_button = 0;
            if let Some(pid) = app.active_pid() {
                spawn_status(client, tx, "Queue cleared".to_string(), move |c| async move {
                    c.clear_queue(&pid).await
                });
            }
        }
        KeyCode::Enter => {
            let confirmed = app.clear_queue_selected_button == 0;
            app.confirm_clear_queue = false;
            app.clear_queue_selected_button = 0;
            if confirmed && let Some(pid) = app.active_pid() {
                spawn_status(client, tx, "Queue cleared".to_string(), move |c| async move {
                    c.clear_queue(&pid).await
                });
            }
        }
        KeyCode::Esc => {
            app.confirm_clear_queue = false;
            app.clear_queue_selected_button = 0;
        }
        _ => {}
    }
}

pub async fn handle_confirm_quit_key(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Tab | KeyCode::Right | KeyCode::Left => {
            app.quit_selected_button = 1 - app.quit_selected_button;
        }
        KeyCode::Char('y') => {
            app.confirm_quit = false;
            app.should_quit = true;
        }
        KeyCode::Enter => {
            let confirmed = app.quit_selected_button == 0;
            app.confirm_quit = false;
            app.quit_selected_button = 1;
            if confirmed {
                app.should_quit = true;
            }
        }
        KeyCode::Esc | KeyCode::Char('n') => {
            app.confirm_quit = false;
            app.quit_selected_button = 1;
        }
        _ => {}
    }
}

fn next_enabled_delete_option(sel: u8, dir: i8, enabled: &[bool; 5]) -> u8 {
    let mut s = sel as i8;
    for _ in 0..5 {
        s = (s + dir).rem_euclid(5);
        if enabled[s as usize] { return s as u8; }
    }
    sel
}

/// Show a freshly loaded queue. It is reloaded while the remove dialog may be open, so the dialog
/// follows its track to the new row, or closes if that track is no longer in the queue.
pub fn replace_queue(app: &mut App, queue: Vec<Track>, tx: &mpsc::Sender<AppMsg>) {
    let target = app
        .confirm_delete_queue_item
        .and_then(|idx| app.queue.get(idx).map(|t| (t.clone(), utils::server_pos(&app.queue, idx))));
    app.queue = queue;
    // Re-apply an active queue filter so the refresh doesn't discard it.
    filter::reapply_if_active(app, &MainView::Queue);

    if app.confirm_delete_queue_item.is_none() {
        return;
    }
    let row = target.and_then(|(track, pos)| {
        // A stream's title changes while it plays, so only go by title when there is no id.
        let same = |t: &Track| match (&t.id, &track.id) {
            (Some(a), Some(b)) => a == b,
            (None, None) => t.title == track.title,
            _ => false,
        };
        // The queue may hold the track more than once: take the copy nearest the old position.
        (0..app.queue.len())
            .filter(|&i| same(&app.queue[i]))
            .min_by_key(|&i| utils::server_pos(&app.queue, i).abs_diff(pos))
    });
    if row.is_none() {
        notify(app, tx, "The queue changed: that song is no longer in it");
    }
    app.confirm_delete_queue_item = row;
}

/// Execute one of the four queue-removal choices (0=this, 1=before, 2=after, 3=all).
fn execute_delete_queue_choice(
    app: &mut App,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
    idx: usize,
    choice: u8,
    queue_len: usize,
) {
    let Some(pid) = app.active_pid() else { return };
    // `idx` is the row; the server needs the track's queue position. They differ while the local
    // filter is active. `queue_len` is the full (unfiltered) queue length.
    let pos = utils::server_pos(&app.queue, idx);
    let p_of = |t: &Track| t.pos.unwrap_or(0);
    match choice {
        0 => {
            if idx < app.queue.len() {
                let name = app.queue[idx].title.clone();
                spawn_status(client, tx, format!("Removed \"{}\" from queue", name),
                    move |c| async move { c.delete_queue_item(&pid, pos).await });
                app.queue.remove(idx);
                // Keep the remaining rows' positions in step with the server until the reload.
                for t in app.queue.iter_mut().filter(|t| p_of(t) > pos) {
                    t.pos = Some(p_of(t) - 1);
                }
                if !app.queue.is_empty() && app.main_selected >= app.queue.len() {
                    app.main_selected = app.queue.len() - 1;
                }
            }
        }
        1 => {
            if pos > 0 {
                spawn_status(client, tx, format!("Removed {} songs before this", pos),
                    move |c| async move { c.delete_queue_items_before(&pid, pos).await });
                app.queue.retain(|t| p_of(t) >= pos);
                for t in app.queue.iter_mut() {
                    t.pos = Some(p_of(t) - pos);
                }
                app.main_selected = 0;
            }
        }
        2 => {
            let after = queue_len.saturating_sub(pos + 1);
            if after > 0 {
                spawn_status(client, tx, format!("Removed {} songs after this", after),
                    move |c| async move { c.delete_queue_items_after(&pid, pos, queue_len).await });
                app.queue.retain(|t| p_of(t) <= pos);
                if app.main_selected > idx { app.main_selected = idx; }
            }
        }
        3 => {
            spawn_status(client, tx, "Queue cleared".to_string(),
                move |c| async move { c.clear_queue(&pid).await });
            app.queue.clear();
            app.main_selected = 0;
        }
        _ => {}
    }
}

pub async fn handle_confirm_delete_queue_item_key(
    app: &mut App,
    key: KeyEvent,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
) {
    let Some(idx) = app.confirm_delete_queue_item else { return };
    let queue_len = utils::full_queue_len(app);
    let pos = utils::server_pos(&app.queue, idx);
    let enabled = [true, pos > 0, pos + 1 < queue_len, true, true];
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => {
            app.delete_queue_selected_button =
                next_enabled_delete_option(app.delete_queue_selected_button, -1, &enabled);
        }
        KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
            app.delete_queue_selected_button =
                next_enabled_delete_option(app.delete_queue_selected_button, 1, &enabled);
        }
        KeyCode::Char('y') | KeyCode::Char('d') => {
            app.confirm_delete_queue_item = None;
            app.delete_queue_selected_button = 0;
            execute_delete_queue_choice(app, client, tx, idx, 0, queue_len);
        }
        KeyCode::Enter => {
            let choice = app.delete_queue_selected_button;
            app.confirm_delete_queue_item = None;
            app.delete_queue_selected_button = 0;
            if choice < 4 {
                execute_delete_queue_choice(app, client, tx, idx, choice, queue_len);
            }
        }
        KeyCode::Esc | KeyCode::Char('q') => {
            app.confirm_delete_queue_item = None;
            app.delete_queue_selected_button = 0;
        }
        _ => {}
    }
}

async fn execute_context_menu_action(
    app: &mut App,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
) {
    let Some(menu) = app.context_menu.take() else {
        return;
    };
    let Some((action, _)) = menu.options.get(menu.selected) else { return };
    match *action {
        MenuAction::PlayNow => handle_main_select(app, client, tx).await,
        MenuAction::PlayNext => handle_insert_next(app, client, tx).await,
        MenuAction::Append => handle_add_to_queue(app, client, tx).await,
        MenuAction::ReplaceQueue => handle_replace_queue(app, client, tx).await,
        MenuAction::AddToFavourites => handle_add_to_favorites(app, client, tx).await,
        MenuAction::OpenAlbum => open_album(app, client, tx),
        MenuAction::OpenArtist => open_artist(app, client, tx),
        MenuAction::AppendParent => handle_add_parent_to_queue(app, client, tx).await,
        MenuAction::ReplaceWithParent => handle_replace_queue_with_parent(app, client, tx).await,
        MenuAction::Sleep(minutes) => set_sleep_timer(app, client, tx, minutes),
        MenuAction::Cancel => {}
    }
}

/// Open the action menu for the selected song or stream.
fn open_action_menu(app: &mut App) {
    let title = current_queue_target(app).map(|t| t.name().to_string()).unwrap_or_default();
    let mut options = vec![
        (MenuAction::PlayNow, "Play now".to_string()),
        (MenuAction::PlayNext, "Play next".to_string()),
        (MenuAction::Append, "Add to end of queue".to_string()),
        (MenuAction::ReplaceQueue, "Replace queue".to_string()),
        (MenuAction::AddToFavourites, "Add to favourites".to_string()),
    ];
    if let Origin { album: Some(id), .. } = selected_origin(app)
        && app.main_view != MainView::Library(LibraryView::Tracks { album_id: Some(id) })
    {
        options.push((MenuAction::OpenAlbum, "Go to album".to_string()));
    }
    if selected_origin(app).artist.is_some() {
        options.push((MenuAction::OpenArtist, "Go to artist".to_string()));
    }
    let (add, replace) = utils::compute_parent_labels(app);
    options.extend(add.map(|label| (MenuAction::AppendParent, label)));
    options.extend(replace.map(|label| (MenuAction::ReplaceWithParent, label)));
    options.push((MenuAction::Cancel, "Cancel".to_string()));
    app.context_menu = Some(ContextMenu { title, selected: 0, options });
}

/// Library ids of the album and the artist something belongs to.
#[derive(Default)]
struct Origin {
    album: Option<String>,
    artist: Option<String>,
    /// For streams, which have no ids: the names to look for in the library.
    album_name: String,
    artist_name: String,
}

impl Origin {
    fn of(track: &Track) -> Self {
        let id = |v: &Option<serde_json::Value>| v.as_ref().and_then(utils::json_id_to_opt_string);
        Self {
            album: id(&track.album_id),
            artist: id(&track.artist_id),
            album_name: track.album.clone().unwrap_or_default(),
            artist_name: track.artist.clone().unwrap_or_default(),
        }
    }
}

/// Where the selected item belongs, or the playing song where no song or album is selected.
fn selected_origin(app: &App) -> Origin {
    let album = |a: &crate::api::Album| Origin {
        album: utils::json_id_to_opt_string(&a.id),
        artist: a.artist_id.as_ref().and_then(utils::json_id_to_opt_string),
        ..Origin::default()
    };
    // The song changes while a stream plays, which only the Now Playing data follows.
    let playing_pos = app.now_playing.as_ref().and_then(|np| np.playlist_cur_index);
    let queued = |row: usize| {
        let track = app.queue.get(row)?;
        let mut origin = Origin::of(track);
        if let Some(np) = &app.now_playing
            && playing_pos == Some(utils::server_pos(&app.queue, row))
        {
            origin.album_name = np.album.clone();
            origin.artist_name = np.artist.clone();
        }
        Some(origin)
    };
    let row = app.main_selected;
    let selected = if app.focus_sidebar {
        None
    } else if app.full_art_mode || app.main_view == MainView::Queue {
        queued(row)
    } else if let Some(albums) = app.view_albums() {
        albums.get(row).map(album)
    } else if matches!(app.main_view, MainView::Library(LibraryView::Tracks { .. })) {
        app.tracks.get(row).map(Origin::of)
    } else if app.main_view == MainView::Search {
        match app.search_results.get(row) {
            Some(SearchResultItem::Track(t)) => Some(Origin::of(t)),
            Some(SearchResultItem::Album(a)) => Some(album(a)),
            _ => None,
        }
    } else if let Some(track) = selected_folder_track(app) {
        Some(Origin::of(track))
    } else if utils::is_main_item_playable(app) {
        Some(Origin::default()) // a stream: the server doesn't say where it belongs
    } else {
        None
    };
    selected.unwrap_or_else(|| {
        playing_pos.and_then(|pos| queued(utils::row_for_pos(&app.queue, pos)?)).unwrap_or_default()
    })
}

fn selected_folder_track(app: &App) -> Option<&Track> {
    match &app.main_view {
        MainView::Library(LibraryView::Folder { .. }) => app.folder_items.get(app.main_selected)?.track.as_deref(),
        _ => None,
    }
}

/// The library's artist called `name`, or the first one where it lists several.
fn artist_id_by_name(app: &App, name: &str) -> Option<String> {
    let find = |name: &str| {
        let name = name.trim().to_lowercase();
        let artist = app.artists.iter().find(|a| !name.is_empty() && a.artist.to_lowercase() == name)?;
        utils::json_id_to_opt_string(&artist.id)
    };
    find(name).or_else(|| find(name.split([',', ';']).next()?))
}

/// Show the songs of the album the selected, else the playing, song is on.
fn open_album(app: &mut App, client: &Arc<LmsClient>, tx: &mpsc::Sender<AppMsg>) {
    if still_loading(app, tx) {
        return;
    }
    let origin = selected_origin(app);
    let Some(id) = origin.album else {
        if origin.album_name.is_empty() {
            notify(app, tx, "No album in the library for this");
            return;
        }
        let (from, c, t) = (app.main_view.clone(), client.clone(), tx.clone());
        tokio::spawn(async move {
            let msg = match c.find_album(&origin.album_name, &origin.artist_name).await {
                Ok(id) => AppMsg::AlbumFound(from, id),
                Err(e) => AppMsg::Error(failure_msg(&e)),
            };
            let _ = t.send(msg).await;
        });
        return;
    };
    show_album(app, client, tx, id);
}

/// The answer to looking a stream's album up by name.
pub fn album_found(
    app: &mut App,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
    from: MainView,
    id: Option<String>,
) {
    match id {
        None => notify(app, tx, "No album in the library for this"),
        // Only if the user hasn't moved on in the meantime.
        Some(id) if app.main_view == from && !utils::has_overlay(app) => show_album(app, client, tx, id),
        Some(_) => {}
    }
}

fn show_album(app: &mut App, client: &Arc<LmsClient>, tx: &mpsc::Sender<AppMsg>, id: String) {
    let view = MainView::Library(LibraryView::Tracks { album_id: Some(id.clone()) });
    if prepare_to_open(app, &view) {
        go_to(app, view);
        background::load_tracks(id, client.clone(), ListTx::new(app, ListKind::Tracks, tx));
    }
}

/// Show the albums of the artist of the selected, else the playing, song.
fn open_artist(app: &mut App, client: &Arc<LmsClient>, tx: &mpsc::Sender<AppMsg>) {
    if still_loading(app, tx) {
        return;
    }
    let origin = selected_origin(app);
    let Some(id) = origin.artist.or_else(|| artist_id_by_name(app, &origin.artist_name)) else {
        notify(app, tx, "No artist in the library for this");
        return;
    };
    let view = MainView::Library(LibraryView::Albums { artist_id: Some(id.clone()) });
    if prepare_to_open(app, &view) {
        go_to(app, view);
        background::load_albums(Some(id), client.clone(), ListTx::new(app, ListKind::Albums, tx));
    }
}

/// Get ready to leave for `view` from anywhere. `false` if there is nothing to do.
fn prepare_to_open(app: &mut App, view: &MainView) -> bool {
    if app.full_art_mode {
        exit_full_art(app);
    }
    app.focus_sidebar = false;
    app.players_focus_global = false;
    app.main_view != *view
}

/// Whether the list on screen hasn't arrived yet, with a message if so: nothing is selected in it,
/// and Back would return to an empty list.
fn still_loading(app: &mut App, tx: &mpsc::Sender<AppMsg>) -> bool {
    let loading = app.is_loading();
    if loading {
        notify(app, tx, "Still loading, try again in a moment");
    }
    loading
}

/// Move the selected queue entry one place up or down, and the cursor with it.
fn move_queue_item(app: &mut App, client: &Arc<LmsClient>, tx: &mpsc::Sender<AppMsg>, down: bool) {
    if !(app.full_art_mode || app.main_view == MainView::Queue) || app.focus_sidebar {
        return;
    }
    let Some(pid) = app.active_pid() else { return };
    if app.local_filter.as_ref().is_some_and(|f| f.owner == MainView::Queue) {
        notify(app, tx, "Clear the filter to move songs");
        return;
    }
    let from = app.main_selected;
    let to = if down { from + 1 } else { from.wrapping_sub(1) };
    if from >= app.queue.len() || to >= app.queue.len() {
        return;
    }
    app.queue.swap(from, to);
    utils::number_positions(&mut app.queue);
    app.main_selected = to;
    if let Some(cur) = app.now_playing.as_mut().and_then(|np| np.playlist_cur_index.as_mut()) {
        if *cur == from {
            *cur = to;
        } else if *cur == to {
            *cur = from;
        }
    }

    if app.queue_moves.as_ref().is_none_or(|m| m.player != pid) {
        app.queue_moves =
            Some(QueueMoves { player: pid.clone(), pending: Default::default(), last: None });
    }
    let moves = app.queue_moves.as_mut().unwrap();
    let (pending, previous) = (moves.pending.clone(), moves.last.take());
    pending.fetch_add(1, Ordering::SeqCst);
    let (c, t) = (client.clone(), tx.clone());
    moves.last = Some(tokio::spawn(async move {
        if let Some(previous) = previous {
            let _ = previous.await;
        }
        if let Err(e) = c.move_queue_item(&pid, from, to).await {
            let _ = t.send(AppMsg::Error(failure_msg(&e))).await;
        }
        // After the last one, show what the server really has.
        if pending.fetch_sub(1, Ordering::SeqCst) == 1
            && let Ok(queue) = c.get_queue(&pid).await
        {
            let _ = t.send(AppMsg::QueueLoaded(pid, queue)).await;
        }
    }));
}

/// Keys of the "save queue as playlist" dialog.
pub fn handle_save_queue_key(
    app: &mut App,
    key: KeyEvent,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
) {
    let Some(dialog) = app.save_queue.as_mut() else { return };
    if handle_text_edit_key(key.code, &mut dialog.name, &mut dialog.cursor) {
        dialog.replace = false;
        return;
    }
    match key.code {
        KeyCode::Esc => app.save_queue = None,
        KeyCode::Enter if !dialog.name.trim().is_empty() => {
            let (name, replace) = (dialog.name.trim().to_string(), dialog.replace);
            app.save_queue = None;
            let Some(pid) = app.active_pid() else { return };
            let (c, t) = (client.clone(), tx.clone());
            tokio::spawn(async move {
                let msg = match save_queue_as(&c, &t, &pid, &name, replace).await {
                    Ok(true) => AppMsg::StatusMsg(format!("Queue saved as \"{name}\"")),
                    Ok(false) => AppMsg::SaveQueueExists(name),
                    Err(e) => AppMsg::Error(failure_msg(&e)),
                };
                let _ = t.send(msg).await;
            });
        }
        _ => {}
    }
}

/// Save the queue as a playlist. `false` if the name is taken and `replace` is off: the server
/// would overwrite that playlist without asking.
async fn save_queue_as(
    client: &LmsClient,
    tx: &mpsc::Sender<AppMsg>,
    pid: &str,
    name: &str,
    replace: bool,
) -> anyhow::Result<bool> {
    // The server replaces characters that can't be in a file name, so compare what it would use.
    let file_name = |name: &str| {
        let parts = name.split(|c: char| ":/\\".contains(c) || c.is_control() || c == ' ');
        parts.filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ").trim_start_matches('.').to_lowercase()
    };
    let wanted = file_name(name);
    let exists = |lists: &[crate::api::Playlist]| lists.iter().any(|p| file_name(&p.name) == wanted);
    if !replace && exists(&client.get_playlists().await?) {
        return Ok(false);
    }
    client.save_queue(pid, name).await?;
    let playlists = client.get_playlists().await?;
    // A server without a playlist folder ignores the command.
    anyhow::ensure!(exists(&playlists), "the server has no folder for playlists");
    let _ = tx.send(AppMsg::PlaylistsLoaded(playlists)).await;
    Ok(true)
}

/// The key after `g`: move to the next entry starting with that letter, from the top if there is
/// none further down.
pub fn handle_letter_jump_key(app: &mut App, key: KeyEvent, tx: &mpsc::Sender<AppMsg>) {
    app.letter_jump = false;
    let KeyCode::Char(letter) = key.code else { return };
    let wanted = letter.to_lowercase().to_string();
    let len = utils::main_list_len(app);
    let hit = |i: &usize| {
        utils::initial_at(app, *i).is_some_and(|c| c.to_lowercase().to_string() == wanted)
    };
    // From another letter go to the first entry; within the letter go on to the next one.
    let start = if hit(&app.main_selected) { app.main_selected + 1 } else { 0 };
    match (start..len).chain(0..start.min(len)).find(hit) {
        Some(i) => app.main_selected = i,
        None => notify(app, tx, &format!("Nothing here starts with \"{letter}\"")),
    }
}

/// Offer times after which to turn the active player off.
fn open_sleep_menu(app: &mut App, tx: &mpsc::Sender<AppMsg>) {
    let Some(pid) = app.active_pid() else {
        notify(app, tx, "No active player");
        return;
    };
    let player = app.players.iter().find(|p| p.playerid == pid).map_or("player", |p| &p.name);
    let title = format!("Sleep timer: {player}");
    let mut options: Vec<(MenuAction, String)> = [15, 30, 45, 60, 90]
        .map(|m| (MenuAction::Sleep(m), format!("Turn off in {m} minutes")))
        .into();
    if app.now_playing.as_ref().is_some_and(|np| np.sleep_in.is_some()) {
        options.push((MenuAction::Sleep(0), "Cancel the sleep timer".to_string()));
    }
    options.push((MenuAction::Cancel, "Close".to_string()));
    app.context_menu = Some(ContextMenu { title, selected: 0, options });
}

fn set_sleep_timer(app: &mut App, client: &Arc<LmsClient>, tx: &mpsc::Sender<AppMsg>, minutes: u32) {
    let Some(pid) = app.active_pid() else { return };
    let msg = match minutes {
        0 => "Sleep timer cancelled".to_string(),
        m => format!("The player turns off in {m} minutes"),
    };
    spawn_status(client, tx, msg, move |c| async move { c.set_sleep(&pid, minutes * 60).await });
}

async fn handle_insert_next(app: &mut App, client: &Arc<LmsClient>, tx: &mpsc::Sender<AppMsg>) {
    let Some(pid) = app.active_pid() else {
        notify(app, tx, "No active player");
        return;
    };

    let next_msg = |name: &str| format!("\"{}\" will play next", name);
    match app.main_view.clone() {
        MainView::Library(LibraryView::Playlists) => {
            if let Some(playlist) = app.playlists.get(app.main_selected) {
                let id = utils::json_id_to_string(&playlist.id);
                let name = playlist.name.clone();
                spawn_status(client, tx, next_msg(&name), move |c| async move {
                    c.insert_playlist_next(&pid, &id).await
                });
            }
        }
        MainView::Library(LibraryView::Tracks { .. }) => {
            if let Some(track) = app.tracks.get(app.main_selected) {
                let id = utils::extract_id(track.id.as_ref());
                let name = track.title.clone();
                spawn_status(client, tx, next_msg(&name), move |c| async move {
                    c.insert_track_next(&pid, &id).await
                });
            }
        }
        MainView::Queue => {
            if let Some(track) = app.queue.get(app.main_selected) {
                let name = track.title.clone();
                if let Some(id_val) = &track.id {
                    let id = utils::json_id_to_string(id_val);
                    spawn_status(client, tx, next_msg(&name), move |c| async move {
                        c.insert_track_next(&pid, &id).await
                    });
                }
            }
        }
        MainView::Library(LibraryView::Folder { .. }) => {
            if let Some(item) = app.folder_items.get(app.main_selected).cloned()
                && item.item_type == FolderItemType::Track
            {
                let id = item.id.to_string();
                let name = item.filename.clone();
                spawn_status(client, tx, next_msg(&name), move |c| async move {
                    c.insert_track_next(&pid, &id).await
                });
            }
        }
        MainView::Radio => {
            if let Some(item) = app.radio_items.get(app.main_selected).cloned()
                && let Some(src) = item.play_source()
            {
                let name = item.name.clone();
                spawn_status(client, tx, next_msg(&name), move |c| async move {
                    c.playlist_source(&pid, "insert", &src, &name).await
                });
            }
        }
        MainView::Apps => {
            if let Some(item) = app.app_items.get(app.main_selected).cloned()
                && let Some(src) = item.play_source()
            {
                let name = item.name.clone();
                spawn_status(client, tx, next_msg(&name), move |c| async move {
                    c.playlist_source(&pid, "insert", &src, &name).await
                });
            }
        }
        MainView::AppSearch { .. } => {
            if let Some(item) = app.app_search_results.get(app.main_selected).cloned()
                && let Some(src) = item.play_source()
            {
                let name = item.name.clone();
                spawn_status(client, tx, next_msg(&name), move |c| async move {
                    c.playlist_source(&pid, "insert", &src, &name).await
                });
            }
        }
        MainView::Favourites => {
            if let Some(item) = app.fav_items.get(app.main_selected).cloned()
                && let Some(src) = item.play_source()
            {
                let name = item.name.clone();
                spawn_status(client, tx, next_msg(&name), move |c| async move {
                    c.playlist_source(&pid, "insert", &src, &name).await
                });
            }
        }
        MainView::Search => match app.search_results.get(app.main_selected).cloned() {
            Some(SearchResultItem::Track(track)) => {
                let id = utils::extract_id(track.id.as_ref());
                let name = track.title.clone();
                spawn_status(client, tx, next_msg(&name), move |c| async move {
                    c.insert_track_next(&pid, &id).await
                });
            }
            Some(SearchResultItem::Playlist(pl)) => {
                let id = utils::json_id_to_string(&pl.id);
                let name = pl.name.clone();
                spawn_status(client, tx, next_msg(&name), move |c| async move {
                    c.insert_playlist_next(&pid, &id).await
                });
            }
            Some(SearchResultItem::AppItem(item) | SearchResultItem::RadioItem(item)) => {
                if let Some(src) = item.play_source() {
                    let name = item.name;
                    spawn_status(client, tx, next_msg(&name), move |c| async move {
                        c.playlist_source(&pid, "insert", &src, &name).await
                    });
                }
            }
            _ => {}
        },
        _ => {}
    }
}

async fn handle_add_to_favorites(
    app: &mut App,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
) {
    let Some(pid) = app.active_pid() else {
        notify(app, tx, "No active player");
        return;
    };

    match app.main_view.clone() {
        MainView::Library(LibraryView::Tracks { .. }) => {
            if let Some(track) = app.tracks.get(app.main_selected) {
                let id = utils::extract_id(track.id.as_ref());
                let name = track.title.clone();
                spawn_add_to_favorites(client, tx, pid, format!("db:track.id={}", id), name);
            }
        }
        MainView::Radio => {
            if let Some(item) = app.radio_items.get(app.main_selected).cloned()
                && let Some(url) = item.url
            {
                spawn_add_to_favorites(client, tx, pid, url, item.name);
            }
        }
        MainView::Apps | MainView::AppSearch { .. } => {
            let item = if matches!(app.main_view, MainView::Apps) {
                app.app_items.get(app.main_selected).cloned()
            } else {
                app.app_search_results.get(app.main_selected).cloned()
            };
            if let Some(item) = item
                && let Some(url) = item.url
            {
                spawn_add_to_favorites(client, tx, pid, url, item.name);
            }
        }
        MainView::Search => match app.search_results.get(app.main_selected).cloned() {
            Some(SearchResultItem::Track(track)) => {
                let id = utils::extract_id(track.id.as_ref());
                spawn_add_to_favorites(client, tx, pid, format!("db:track.id={}", id), track.title);
            }
            Some(SearchResultItem::AppItem(item) | SearchResultItem::RadioItem(item))
                if item.url.is_some() =>
            {
                spawn_add_to_favorites(client, tx, pid, item.url.unwrap_or_default(), item.name);
            }
            _ => notify(app, tx, "Cannot add this item to favourites"),
        },
        _ => {
            notify(app, tx, "Cannot add this item to favourites");
        }
    }
}

fn toggle_mute_player(app: &mut App, vol_sync_tx: &mpsc::Sender<(String, u8)>, pid: &str) {
    let mute = app.player_volumes.get(pid).is_some_and(|&v| v > 0);
    set_muted(app, vol_sync_tx, pid, mute);
}

/// Mute `pid`, or bring it back to the level it had (50 when that isn't known). Does nothing if it
/// is in that state already.
fn set_muted(app: &mut App, vol_sync_tx: &mpsc::Sender<(String, u8)>, pid: &str, mute: bool) {
    let current = app.player_volumes.get(pid).copied().unwrap_or(0);
    if mute == (current == 0) {
        return;
    }
    let new_vol = if mute {
        app.muted_volumes.insert(pid.to_string(), current);
        0u8
    } else {
        app.muted_volumes.remove(pid).unwrap_or(50)
    };
    app.player_volumes.insert(pid.to_string(), new_vol);
    app.volume_pending
        .insert(pid.to_string(), std::time::Instant::now());
    let _ = vol_sync_tx.try_send((pid.to_string(), new_vol));
    if app.active_player.as_deref() == Some(pid)
        && let Some(np) = app.now_playing.as_mut()
    {
        np.volume = new_vol;
    }
}

/// Mute every player if any can be heard, otherwise unmute them all. Players whose volume hasn't
/// been reported yet are left alone.
fn toggle_mute_all(app: &mut App, vol_sync_tx: &mpsc::Sender<(String, u8)>) {
    let mut pids = app.player_ids();
    pids.retain(|pid| app.player_volumes.contains_key(pid));
    let mute = pids.iter().any(|pid| app.player_volumes[pid] > 0);
    for pid in pids {
        set_muted(app, vol_sync_tx, &pid, mute);
    }
}

/// Power every player on if any is currently off, otherwise power all off.
fn toggle_all_players_power(app: &App, client: &Arc<LmsClient>, tx: &mpsc::Sender<AppMsg>) {
    let all_on = !app.players.is_empty() && app.players.iter().all(|p| p.power > 0);
    let turn_on = !all_on;
    let pids = app.player_ids();
    spawn_fire(client, tx, move |c| async move {
        let mut outcome = Ok(());
        for pid in pids {
            outcome = outcome.and(c.set_power(&pid, turn_on).await);
        }
        outcome
    });
}

/// Current volume for `pid`, defaulting to 50 when the player hasn't reported one yet.
fn player_volume_or_default(app: &App, pid: &str) -> u8 {
    app.player_volumes.get(pid).copied().unwrap_or(50)
}

/// Record a new local volume for `pid` and queue it for debounced sync to the server:
/// update the cached volume, mark it locally-pending so polls don't clobber it, and send it
/// down the volume-sync channel.
fn bump_player_volume(
    app: &mut App,
    pid: &str,
    nv: u8,
    now: std::time::Instant,
    vol_sync_tx: &mpsc::Sender<(String, u8)>,
) {
    app.player_volumes.insert(pid.to_string(), nv);
    app.volume_pending.insert(pid.to_string(), now);
    let _ = vol_sync_tx.try_send((pid.to_string(), nv));
}

fn adjust_volume(app: &mut App, vol_sync_tx: &mpsc::Sender<(String, u8)>, delta: i16) {
    let new_vol = |v: u8| -> u8 { ((v as i16) + delta).clamp(0, 100) as u8 };

    let now = std::time::Instant::now();
    if app.global_volume_control {
        for pid in app.player_ids() {
            let nv = new_vol(player_volume_or_default(app, &pid));
            bump_player_volume(app, &pid, nv, now, vol_sync_tx);
        }
        if let Some(active_pid) = app.active_pid()
            && let Some(nv) = app.player_volumes.get(&active_pid).copied()
            && let Some(np) = app.now_playing.as_mut()
        {
            np.volume = nv;
        }
    } else if in_players_view(app) {
        if app.players_focus_global {
            for pid in app.player_ids() {
                let nv = new_vol(player_volume_or_default(app, &pid));
                bump_player_volume(app, &pid, nv, now, vol_sync_tx);
            }
        } else if let Some(player) = app.players.get(app.main_selected) {
            let pid = player.playerid.clone();
            let nv = new_vol(player_volume_or_default(app, &pid));
            bump_player_volume(app, &pid, nv, now, vol_sync_tx);
            if app.active_player.as_deref() == Some(&pid)
                && let Some(np) = app.now_playing.as_mut()
            {
                np.volume = nv;
            }
        }
    } else if let Some(pid) = app.active_pid() {
        let nv = new_vol(app.now_playing.as_ref().map(|n| n.volume).unwrap_or(50));
        if let Some(np) = app.now_playing.as_mut() {
            np.volume = nv;
        }
        bump_player_volume(app, &pid, nv, now, vol_sync_tx);
    }
}

/// ↑/k: move the selection (or scroll/focus) up within the focused pane.
fn nav_up(app: &mut App) {
    if app.full_art_mode {
        app.main_selected = app.main_selected.saturating_sub(1);
    } else if app.focus_sidebar {
        app.sidebar_selected = app.sidebar_selected.saturating_sub(1);
    } else if let MainView::Help = &app.main_view {
        app.help_scroll = app.help_scroll.saturating_sub(1);
    } else if let MainView::Players = &app.main_view {
        if !app.players_focus_global && app.main_selected == 0 {
            app.players_focus_global = true;
        } else if !app.players_focus_global {
            app.main_selected -= 1;
        }
    } else if matches!(app.main_view, MainView::Search)
        && !app.search_input_active
        && app.main_selected == 0
    {
        app.search_input_active = true;
    } else if matches!(app.main_view, MainView::AppSearch { .. })
        && !app.app_search_input_active
        && app.main_selected == 0
    {
        app.app_search_input_active = true;
    } else if app.local_filter.as_ref().is_some_and(|f| !f.editing)
        && app.main_selected == 0
    {
        // At the top of a filtered list, ↑/k re-enters the filter input box.
        if let Some(f) = &mut app.local_filter {
            f.editing = true;
        }
    } else {
        app.main_selected = app.main_selected.saturating_sub(1);
    }
}

/// ↓/j: move the selection (or scroll/focus) down within the focused pane.
fn nav_down(app: &mut App) {
    if app.full_art_mode {
        let max = app.queue.len().saturating_sub(1);
        if app.main_selected < max {
            app.main_selected += 1;
        }
    } else if app.focus_sidebar {
        let max = app.sidebar_items.len().saturating_sub(1);
        if app.sidebar_selected < max {
            app.sidebar_selected += 1;
        }
    } else if let MainView::Help = &app.main_view {
        app.help_scroll = app.help_scroll.saturating_add(1).min(app.help_max_scroll.get());
    } else if let MainView::Players = &app.main_view {
        if app.players_focus_global {
            app.players_focus_global = false;
            app.main_selected = 0;
        } else {
            let max = utils::main_list_len(app).saturating_sub(1);
            if app.main_selected < max {
                app.main_selected += 1;
            }
        }
    } else {
        let max = utils::main_list_len(app).saturating_sub(1);
        if app.main_selected < max {
            app.main_selected += 1;
        }
    }
}

/// Open `view` one level below the current one: Back returns here, to the same row.
fn go_to(app: &mut App, view: MainView) {
    filter::clear(app); // maps the cursor to its row in the full list
    let list = match &app.main_view {
        MainView::Library(LibraryView::Albums { .. } | LibraryView::Tracks { .. }) => {
            filter::snapshot_view(app, &app.main_view)
        }
        _ => None,
    };
    app.history.push(HistoryEntry { view: app.main_view.clone(), selected: app.main_selected, list });
    app.main_view = view;
    app.main_selected = 0;
}

/// Jump to a view that isn't below the current one, such as a sidebar section.
fn jump_to(app: &mut App, view: MainView) {
    filter::clear(app);
    app.history.clear();
    app.main_view = view;
    app.main_selected = 0;
    app.focus_sidebar = false;
    app.players_focus_global = false;
}

/// Undo the last `go_to`, or focus the sidebar at the top of a section.
fn go_back(app: &mut App) {
    if let Some(HistoryEntry { view, selected, list }) = app.history.pop() {
        app.main_view = view;
        // A reply still on its way is for the level being left.
        match list {
            Some(FilterBackup::Albums(albums)) => {
                app.cancel_load(ListKind::Albums);
                app.albums = albums;
            }
            Some(FilterBackup::Tracks(tracks)) => {
                app.cancel_load(ListKind::Tracks);
                app.tracks = tracks;
            }
            _ => {}
        }
        app.main_selected = selected.min(utils::main_list_len(app).saturating_sub(1));
    } else {
        app.focus_sidebar = true;
        app.players_focus_global = false;
    }
}

/// Esc/Backspace: clear an active filter, else pop one level of navigation for the current view.
fn navigate_back(app: &mut App) {
    if app.local_filter.is_some() {
        // While a local filter is applied (and not editing — those keys are routed to
        // handle_local_filter_key upstream), Back/Esc/Backspace clears the filter and
        // stays on the same view rather than navigating away.
        filter::clear(app);
        return;
    }
    if app.focus_sidebar {
        return;
    }
    match &app.main_view {
        MainView::Library(LibraryView::Folder { .. }) => {
            if let Some(prev) = app.folder_nav_stack.pop() {
                app.cancel_load(ListKind::Folder);
                app.folder_items = prev.items;
                app.main_selected = prev.selected;
                app.folder_title = prev.title;
                app.main_view = MainView::Library(LibraryView::Folder {
                    folder_id: prev.folder_id,
                });
            } else {
                go_back(app);
            }
        }
        MainView::Radio => {
            if let Some(prev) = app.radio_nav_stack.pop() {
                app.cancel_load(ListKind::Radio);
                app.radio_items = prev.items;
                app.main_selected = prev.selected;
                app.radio_title = prev.title;
            } else {
                go_back(app);
            }
        }
        MainView::Apps => {
            if let Some(prev) = app.app_nav_stack.pop() {
                app.cancel_load(ListKind::Apps);
                app.app_items = prev.items;
                app.main_selected = prev.selected;
                app.app_title = prev.title;
                if let Some(search) = prev.search {
                    app.main_view = search.view;
                    app.app_search_results = search.results;
                    app.main_selected = search.selected;
                }
            } else {
                go_back(app);
            }
        }
        MainView::Favourites => {
            if let Some(prev) = app.fav_nav_stack.pop() {
                app.cancel_load(ListKind::Favourites);
                app.fav_items = prev.items;
                app.main_selected = prev.selected;
                app.fav_title = prev.title;
            } else {
                go_back(app);
            }
        }
        MainView::Search => {
            app.search_input_active = false;
            go_back(app);
        }
        MainView::AppSearch { .. } => {
            if app.app_search_input_active {
                app.app_search_input_active = false;
            } else {
                app.app_search_query = String::new();
                app.app_search_cursor_pos = 0;
                app.app_search_results = vec![];
                go_back(app);
            }
        }
        _ => go_back(app),
    }
}

/// Show Big Art Mode. The cursor moves to its queue list; the view behind keeps its own row.
fn enter_full_art(app: &mut App) {
    app.saved_main_selected = Some(app.main_selected);
    app.main_selected = now_playing_queue_index(app);
    app.full_art_mode = true;
    app.focus_sidebar = false;
    // No input box of the view behind may go on taking keys.
    app.search_input_active = false;
    app.app_search_input_active = false;
    if let Some(f) = &mut app.local_filter {
        f.editing = false;
    }
}

/// Return from Big Art Mode to the view behind it.
fn exit_full_art(app: &mut App) {
    app.full_art_mode = false;
    app.main_selected = app.saved_main_selected.take().unwrap_or(0);
}

/// Whether the Players view has the keyboard: it may also be hidden behind Big Art Mode.
fn in_players_view(app: &App) -> bool {
    matches!(app.main_view, MainView::Players) && !app.full_art_mode
}

/// How far PgUp/PgDn move: a screenful, less one row to keep your place by.
fn page_step(app: &App) -> usize {
    app.page_rows.get().saturating_sub(1).max(1)
}

/// Returns true if the app should quit.
pub async fn handle_action(
    app: &mut App,
    action: Action,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
    vol_sync_tx: &mpsc::Sender<(String, u8)>,
) -> bool {
    // Big Art Mode covers the whole screen, so nothing may act on the view hidden behind it.
    if app.full_art_mode {
        match action {
            Action::Back => {
                exit_full_art(app);
                return false;
            }
            Action::NavToSidebar(_) | Action::OpenHelp => exit_full_art(app),
            Action::FocusSidebar
            | Action::FocusMain
            | Action::ToggleFocus
            | Action::AddToQueue
            | Action::TogglePower
            | Action::ScopePrev
            | Action::ScopeNext
            | Action::JumpToLetter
            | Action::SaveQueue
            | Action::OpenLocalFilter => return false,
            _ => {}
        }
    }
    match action {
        Action::Quit => return true,

        Action::FocusSidebar => {
            if !app.full_art_mode {
                if matches!(app.main_view, MainView::Players) && !app.focus_sidebar {
                    adjust_volume(app, vol_sync_tx, -5);
                } else {
                    app.focus_sidebar = true;
                    app.players_focus_global = false;
                    app.search_input_active = false;
                    app.app_search_input_active = false;
                }
            }
        }
        Action::FocusMain => {
            if matches!(app.main_view, MainView::Players) && !app.focus_sidebar {
                adjust_volume(app, vol_sync_tx, 5);
            } else {
                app.focus_sidebar = false;
                if matches!(app.main_view, MainView::Search) {
                    app.search_input_active = true;
                }
                if matches!(app.main_view, MainView::AppSearch { .. }) {
                    app.app_search_input_active = true;
                }
            }
        }
        Action::ToggleFocus => {
            if !app.full_art_mode {
                app.focus_sidebar = !app.focus_sidebar;
                app.players_focus_global = false;
                app.search_input_active =
                    !app.focus_sidebar && matches!(app.main_view, MainView::Search);
                app.app_search_input_active =
                    !app.focus_sidebar && matches!(app.main_view, MainView::AppSearch { .. });
            }
        }

        Action::NavUp => nav_up(app),

        Action::NavDown => nav_down(app),

        Action::PageUp => {
            if !app.focus_sidebar {
                let page = page_step(app);
                if let MainView::Help = &app.main_view {
                    app.help_scroll = app.help_scroll.saturating_sub(page as u16);
                } else {
                    app.main_selected = app.main_selected.saturating_sub(page);
                }
            }
        }

        Action::PageDown => {
            if !app.focus_sidebar {
                let page = page_step(app);
                if let MainView::Help = &app.main_view {
                    app.help_scroll =
                        app.help_scroll.saturating_add(page as u16).min(app.help_max_scroll.get());
                } else {
                    let max = utils::main_list_len(app).saturating_sub(1);
                    app.main_selected = (app.main_selected + page).min(max);
                }
            }
        }

        Action::Home => {
            if !app.focus_sidebar {
                if let MainView::Help = &app.main_view {
                    app.help_scroll = 0;
                } else {
                    app.main_selected = 0;
                }
            }
        }

        Action::End => {
            if !app.focus_sidebar {
                if let MainView::Help = &app.main_view {
                    app.help_scroll = app.help_max_scroll.get();
                } else {
                    app.main_selected = utils::main_list_len(app).saturating_sub(1);
                }
            }
        }

        Action::Select => {
            if app.full_art_mode {
                if let Some(pid) = app.active_pid() {
                    let pos = utils::server_pos(&app.queue, app.main_selected);
                    spawn_fire(client, tx, move |c| async move {
                        c.play_track_index(&pid, pos).await
                    });
                }
            } else if app.focus_sidebar {
                activate_sidebar_item(app, client, tx).await;
            } else if utils::is_main_item_playable(app) {
                open_action_menu(app);
            } else {
                handle_main_select(app, client, tx).await;
            }
        }

        Action::Back => navigate_back(app),

        Action::PlayPause => {
            if let Some(pid) = app.active_pid() {
                let playing = app.is_playing();
                spawn_fire(client, tx, move |c| async move {
                    if playing { c.pause(&pid).await } else { c.play(&pid).await }
                });
            }
        }

        Action::Next => {
            if let Some(pid) = app.active_pid() {
                spawn_fire(client, tx, move |c| async move { c.next(&pid).await });
            }
        }

        Action::Stop => {
            if let Some(pid) = app.active_pid() {
                spawn_fire(client, tx, move |c| async move { c.stop(&pid).await });
            }
        }

        Action::SeekBack => seek_by(app, client, tx, -SEEK_STEP),

        Action::SeekForward => seek_by(app, client, tx, SEEK_STEP),

        Action::Prev => {
            if let Some(pid) = app.active_pid() {
                spawn_fire(client, tx, move |c| async move { c.prev(&pid).await });
            }
        }

        Action::VolumeUp => adjust_volume(app, vol_sync_tx, 5),

        Action::VolumeDown => adjust_volume(app, vol_sync_tx, -5),

        Action::ToggleMute => {
            if app.global_volume_control {
                toggle_mute_all(app, vol_sync_tx);
            } else if in_players_view(app) {
                if app.players_focus_global {
                    toggle_mute_all(app, vol_sync_tx);
                } else if let Some(player) = app.players.get(app.main_selected) {
                    let pid = player.playerid.clone();
                    toggle_mute_player(app, vol_sync_tx, &pid);
                }
            } else if let Some(pid) = app.active_pid() {
                toggle_mute_player(app, vol_sync_tx, &pid);
            }
        }

        Action::TogglePower => {
            if let MainView::Players = &app.main_view {
                if app.players_focus_global {
                    toggle_all_players_power(app, client, tx);
                } else if let Some(player) = app.players.get(app.main_selected) {
                    let pid = player.playerid.clone();
                    let turn_on = player.power == 0;
                    spawn_fire(
                        client,
                        tx,
                        move |c| async move { c.set_power(&pid, turn_on).await },
                    );
                }
            }
        }

        Action::AddToQueue => {
            if !app.focus_sidebar {
                handle_add_to_queue(app, client, tx).await;
            }
        }

        Action::ClearQueue => {
            if app.active_player.is_some() && !app.queue.is_empty() {
                app.confirm_clear_queue = true;
                app.clear_queue_selected_button = 0;
            }
        }

        Action::ToggleShuffle => {
            if let (Some(pid), Some(np)) = (app.active_pid(), app.now_playing.as_ref()) {
                let new_val = if np.shuffle > 0 { 0u8 } else { 1 };
                spawn_fire(client, tx, move |c| async move {
                    c.set_shuffle(&pid, new_val).await
                });
            }
        }

        Action::ToggleRepeat => {
            if let (Some(pid), Some(np)) = (app.active_pid(), app.now_playing.as_ref()) {
                let new_val = match np.repeat {
                    0 => 1u8, // off → repeat single track
                    1 => 2u8, // repeat single → repeat queue
                    2 => 3u8, // repeat queue → don't stop the music
                    _ => 0u8, // don't stop → off
                };
                spawn_fire(
                    client,
                    tx,
                    move |c| async move { c.set_repeat(&pid, new_val).await },
                );
            }
        }

        Action::ToggleFullArtMode => {
            if app.full_art_mode {
                exit_full_art(app);
            } else {
                enter_full_art(app);
            }
        }

        Action::DeleteQueueItem => {
            let in_queue = matches!(app.main_view, MainView::Queue) || app.full_art_mode;
            if in_queue && !app.focus_sidebar {
                let idx = app.main_selected;
                if app.active_player.is_some() && idx < app.queue.len() {
                    app.confirm_delete_queue_item = Some(idx);
                    app.delete_queue_selected_button = 0;
                }
            }
        }

        Action::ScopePrev => {
            if matches!(app.main_view, MainView::Search) && !app.focus_sidebar {
                cycle_search_scope(false, app, client, tx);
            }
        }

        Action::ScopeNext => {
            if matches!(app.main_view, MainView::Search) && !app.focus_sidebar {
                cycle_search_scope(true, app, client, tx);
            }
        }

        Action::NavToSidebar(idx) => {
            if idx < app.sidebar_items.len() {
                app.sidebar_selected = idx;
                activate_sidebar_item(app, client, tx).await;
            }
        }

        Action::OpenHelp => {
            if let Some(i) = app.sidebar_items.iter().position(|s| matches!(s, SidebarItem::Help)) {
                app.sidebar_selected = i;
                activate_sidebar_item(app, client, tx).await;
            }
        }

        Action::OpenLocalFilter => {
            if !utils::has_overlay(app) {
                if let Some(f) = &mut app.local_filter {
                    // Re-open editing on the existing query.
                    f.editing = true;
                    app.focus_sidebar = false;
                } else if filter::is_filterable(&app.main_view) {
                    filter::open(app);
                    app.focus_sidebar = false;
                }
            }
        }

        Action::JumpToLetter => {
            if !app.focus_sidebar && utils::initial_at(app, app.main_selected).is_some() {
                app.letter_jump = true;
            }
        }

        Action::OpenAlbum => open_album(app, client, tx),

        Action::OpenArtist => open_artist(app, client, tx),

        Action::MoveUp => move_queue_item(app, client, tx, false),

        Action::MoveDown => move_queue_item(app, client, tx, true),

        Action::SaveQueue => {
            if app.main_view == MainView::Queue && utils::full_queue_len(app) > 0 {
                app.save_queue = Some(SaveQueue::default());
            }
        }

        Action::SleepTimer => open_sleep_menu(app, tx),

        Action::OpenConfig | Action::None => {}
    }
    false
}

/// Reset and focus a top-level browse view (Radio/Apps/Favourites) before kicking off its
/// background load: clear the view's item list, nav stack and title, then set the shared
/// focus/loading flags. The caller still spawns the appropriate `background::load_*` task.
fn enter_browse_view(app: &mut App, view: MainView) {
    match view {
        MainView::Radio => {
            app.radio_items.clear();
            app.radio_nav_stack.clear();
            app.radio_title = "Radio".to_string();
        }
        MainView::Apps => {
            app.app_items.clear();
            app.app_nav_stack.clear();
            app.app_title = "Apps".to_string();
        }
        MainView::Favourites => {
            app.fav_items.clear();
            app.fav_nav_stack.clear();
            app.fav_title = "Favourites".to_string();
        }
        _ => {}
    }
    app.main_view = view;
    app.focus_sidebar = false;
}

/// Push the current browse view onto a nav stack so we can return to it after descending into
/// a child item.
fn push_nav(
    stack: &mut Vec<RadioNav>,
    title: String,
    items: Vec<crate::api::RadioItem>,
    selected: usize,
) {
    stack.push(RadioNav {
        title,
        items,
        selected,
        search: None,
    });
}

async fn activate_sidebar_item(app: &mut App, client: &Arc<LmsClient>, tx: &mpsc::Sender<AppMsg>) {
    // Re-entering the same section doesn't change `main_view`, so drop its filter here.
    filter::clear(app);
    app.history.clear();
    app.main_selected = 0;
    app.players_focus_global = false;
    match app.sidebar_items.get(app.sidebar_selected).cloned() {
        Some(SidebarItem::MyMusic) => {
            app.main_view = MainView::MyMusic;
            app.main_selected = 0;
            app.focus_sidebar = false;
        }
        Some(SidebarItem::Radio) => {
            enter_browse_view(app, MainView::Radio);
            background::load_radio_services(client.clone(), ListTx::new(app, ListKind::Radio, tx));
        }
        Some(SidebarItem::Apps) => {
            enter_browse_view(app, MainView::Apps);
            background::load_app_services(client.clone(), ListTx::new(app, ListKind::Apps, tx));
        }
        Some(SidebarItem::Favourites) => {
            enter_browse_view(app, MainView::Favourites);
            background::load_fav_items(
                app.active_pid().unwrap_or_default(),
                None,
                client.clone(),
                ListTx::new(app, ListKind::Favourites, tx),
            );
        }
        Some(SidebarItem::Queue) => {
            app.main_view = MainView::Queue;
            app.focus_sidebar = false;
            app.main_selected = now_playing_queue_index(app);
        }
        Some(SidebarItem::Players) => {
            app.main_view = MainView::Players;
            app.focus_sidebar = false;
        }
        Some(SidebarItem::Search) => {
            app.main_view = MainView::Search;
            app.search_input_active = true;
            app.focus_sidebar = false;
            app.main_selected = 0;
        }
        Some(SidebarItem::Help) => {
            app.main_view = MainView::Help;
            app.focus_sidebar = false;
            app.help_scroll = 0;
        }
        None => {}
    }
}

/// Returns the queue index of the currently playing track.
/// Uses `playlist_cur_index` from NowPlaying when available, otherwise falls
/// back to matching by title in the queue vec.
fn now_playing_queue_index(app: &App) -> usize {
    let np = match app.now_playing.as_ref() {
        Some(np) => np,
        None => return 0,
    };
    // Map the server position to a row: they differ while the local filter is active.
    if let Some(row) = np.playlist_cur_index.and_then(|p| utils::row_for_pos(&app.queue, p)) {
        return row;
    }
    // Fallback: find by title
    let title = &np.title;
    app.queue
        .iter()
        .position(|t| &t.title == title)
        .unwrap_or(0)
}

fn set_modal_error(app: &mut App, msg: &str) {
    if let Some(m) = app.config_modal.as_mut() {
        m.error = Some(msg.to_string());
    }
}

fn apply_config_save(app: &mut App, cfg: &mut config::Config, client: &Arc<LmsClient>) {
    let Some(modal) = app.config_modal.as_ref() else {
        return;
    };
    let host = modal.host.trim().to_string();
    let port_str = modal.port.trim().to_string();
    let username = modal.username.trim().to_string();
    let password = modal.password.clone();
    let use_nerd_icons = modal.use_nerd_icons;
    let auto_discover = modal.auto_discover;
    let broadcast_mask = modal.broadcast_mask.trim().to_string();
    let disable_auto_colors = modal.disable_auto_colors;
    let accent_lightness = modal.accent_lightness;
    let image_protocol = IMAGE_PROTOCOLS[modal.image_protocol_idx].to_string();
    // immutable borrow of modal ends here; mutable borrows below are now allowed

    if host.is_empty() {
        set_modal_error(app, "Host cannot be empty");
        return;
    }
    if broadcast_mask.is_empty() {
        set_modal_error(app, "Broadcast mask cannot be empty");
        return;
    }
    match port_str.parse::<u16>() {
        Ok(port) if port > 0 => {
            // Built aside and only adopted once saved, so a failed save leaves `cfg` matching the
            // live connection and a retry still sees what changed.
            let new_cfg = config::Config {
                host,
                port,
                use_nerd_icons,
                auto_discover,
                broadcast_mask,
                disable_auto_colors,
                accent_lightness,
                image_protocol,
                username: Some(username).filter(|s| !s.is_empty()),
                password: Some(password).filter(|s| !s.is_empty()),
                ..cfg.clone()
            };
            match new_cfg.save() {
                Ok(()) => {
                    let connection_changed = new_cfg.base_url() != cfg.base_url()
                        || new_cfg.credentials() != cfg.credentials();
                    let server_changed = new_cfg.base_url() != cfg.base_url();
                    *cfg = new_cfg;
                    app.use_nerd_icons = use_nerd_icons;
                    app.disable_auto_colors = disable_auto_colors;
                    app.accent_lightness = accent_lightness;
                    app.config_modal = None;
                    // A cosmetic change must not drop the session: that would hand control to
                    // whichever player the server lists first.
                    if server_changed {
                        app.forget_library();
                    }
                    if connection_changed {
                        client.update_base_url(cfg.base_url());
                        client.update_credentials(cfg.credentials());
                        app.connection = ConnectionState::Reconnecting;
                        app.players = vec![];
                        app.active_player = None;
                        app.now_playing = None;
                        app.status_message = Some(StatusMessage {
                            text: "Reconnecting...".to_string(),
                            is_error: false,
                        });
                    }
                }
                Err(e) => set_modal_error(app, &format!("Save error: {e}")),
            }
        }
        _ => set_modal_error(app, "Invalid port (1–65535)"),
    }
}

/// Activate config-modal field `idx` (the action triggered by pressing Enter on it, or
/// clicking it): toggles flip, the scan button starts discovery, a discovered-server row
/// fills the host field, OK saves, Cancel closes, and text fields enter edit mode. Shared by
/// the keyboard and mouse handlers so the two can't drift apart.
fn activate_config_field(
    app: &mut App,
    idx: usize,
    cfg: &mut config::Config,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
) {
    let Some(modal) = app.config_modal.as_mut() else {
        return;
    };
    let kind = modal.field_kind(idx);
    // A mouse click can land on another field mid-edit: that ends the edit. Left on, `cursor_pos`
    // would belong to the old field's text. The text fields below turn it back on.
    modal.editing = false;
    match kind {
        FieldKind::ToggleNerd => {
            if let Some(m) = app.config_modal.as_mut() {
                m.use_nerd_icons ^= true;
            }
        }
        FieldKind::ToggleDiscover => {
            if let Some(m) = app.config_modal.as_mut() {
                m.auto_discover ^= true;
            }
        }
        FieldKind::ToggleColors => {
            if let Some(m) = app.config_modal.as_mut() {
                m.disable_auto_colors ^= true;
            }
        }
        FieldKind::SpinnerLightness => {
            if let Some(m) = app.config_modal.as_mut() {
                m.accent_lightness = (m.accent_lightness + 5).min(90);
            }
        }
        FieldKind::SelectorProtocol => {
            if let Some(m) = app.config_modal.as_mut() {
                m.image_protocol_idx = (m.image_protocol_idx + 1) % IMAGE_PROTOCOLS.len();
            }
        }
        FieldKind::ScanButton => {
            if let Some(modal) = app.config_modal.as_mut()
                && !modal.is_scanning
            {
                modal.is_scanning = true;
                modal.scan_attempted = true;
                modal.discovered_servers.clear();
                let mask = modal.broadcast_mask.clone();
                let host = modal.host.clone();
                let username = modal.username.clone();
                let password = modal.password.clone();
                let tx2 = tx.clone();
                tokio::spawn(async move {
                    let servers = tokio::task::spawn_blocking(move || {
                        discovery::discover_lms_all(&mask, Duration::from_secs(3))
                    })
                    .await
                    .unwrap_or_default();
                    let handles: Vec<_> = servers
                        .iter()
                        .map(|(ip, port)| {
                            let url = format!("http://{}:{}/jsonrpc.js", ip, port);
                            // Anything on the network can answer a scan, so the login only goes
                            // to the server it was entered for.
                            let creds = (*ip == host && !username.is_empty())
                                .then(|| (username.clone(), password.clone()));
                            tokio::spawn(async move {
                                LmsClient::new(url, creds)
                                    .get_server_info()
                                    .await
                                    .ok()
                                    .and_then(|i| i.version)
                            })
                        })
                        .collect();
                    let mut with_versions = Vec::with_capacity(servers.len());
                    for ((ip, port), handle) in servers.into_iter().zip(handles) {
                        let version = handle.await.unwrap_or(None);
                        with_versions.push((ip, port, version));
                    }
                    let _ = tx2.send(AppMsg::DiscoveredServers(with_versions)).await;
                });
            }
        }
        FieldKind::DiscoveredServer(i) => {
            if let Some(modal) = app.config_modal.as_mut()
                && let Some((ip, port, _)) = modal.discovered_servers.get(i).cloned()
            {
                modal.host = ip;
                modal.port = port.to_string();
                modal.selected_field = 0;
            }
        }
        FieldKind::OkButton => apply_config_save(app, cfg, client),
        FieldKind::CancelButton => app.config_modal = None,
        // Text fields (host/port/username/password/broadcast-mask): enter edit mode.
        _ => {
            if let Some(modal) = app.config_modal.as_mut() {
                modal.editing = true;
                modal.error = None;
                modal.cursor_pos = modal.current_field_char_count();
            }
        }
    }
}

pub fn handle_config_key(
    app: &mut App,
    key: KeyEvent,
    cfg: &mut config::Config,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
) {
    let editing = app
        .config_modal
        .as_ref()
        .map(|m| m.editing)
        .unwrap_or(false);
    let selected = app.config_modal.as_ref().map(|m| m.selected_field);
    let Some(selected) = selected else { return };

    if editing {
        // The edits below index by cursor position, so never let it point past the field's end.
        if let Some(m) = app.config_modal.as_mut() {
            m.cursor_pos = m.cursor_pos.min(m.current_field_char_count());
        }
        match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Tab => {
                if let Some(m) = app.config_modal.as_mut() {
                    m.editing = false;
                }
            }
            KeyCode::Left => {
                if let Some(modal) = app.config_modal.as_mut()
                    && modal.cursor_pos > 0
                {
                    modal.cursor_pos -= 1;
                }
            }
            KeyCode::Right => {
                if let Some(modal) = app.config_modal.as_mut() {
                    let len = modal.current_field_char_count();
                    if modal.cursor_pos < len {
                        modal.cursor_pos += 1;
                    }
                }
            }
            KeyCode::Home => {
                if let Some(modal) = app.config_modal.as_mut() {
                    modal.cursor_pos = 0;
                }
            }
            KeyCode::End => {
                if let Some(modal) = app.config_modal.as_mut() {
                    modal.cursor_pos = modal.current_field_char_count();
                }
            }
            KeyCode::Char(c) => {
                if let Some(modal) = app.config_modal.as_mut() {
                    if modal.field_kind(modal.selected_field) == FieldKind::TextPort
                        && !c.is_ascii_digit()
                    {
                        // port field: digits only
                    } else {
                        let cp = modal.cursor_pos;
                        if let Some(field) = modal.current_field_str_mut() {
                            let mut chars: Vec<char> = field.chars().collect();
                            chars.insert(cp, c);
                            *field = chars.into_iter().collect();
                        }
                        modal.cursor_pos += 1;
                    }
                }
            }
            KeyCode::Backspace => {
                if let Some(modal) = app.config_modal.as_mut() {
                    let cp = modal.cursor_pos;
                    if cp > 0 {
                        if let Some(field) = modal.current_field_str_mut() {
                            let mut chars: Vec<char> = field.chars().collect();
                            chars.remove(cp - 1);
                            *field = chars.into_iter().collect();
                        }
                        modal.cursor_pos -= 1;
                    }
                }
            }
            KeyCode::Delete => {
                if let Some(modal) = app.config_modal.as_mut() {
                    let cp = modal.cursor_pos;
                    if let Some(field) = modal.current_field_str_mut() {
                        let len = field.chars().count();
                        if cp < len {
                            let mut chars: Vec<char> = field.chars().collect();
                            chars.remove(cp);
                            *field = chars.into_iter().collect();
                        }
                    }
                }
            }
            _ => {}
        }
    } else {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                if let Some(modal) = app.config_modal.as_mut()
                    && modal.selected_field > 0
                {
                    modal.selected_field -= 1;
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if let Some(modal) = app.config_modal.as_mut() {
                    let max = modal.field_count() - 1;
                    if modal.selected_field < max {
                        modal.selected_field += 1;
                    }
                }
            }
            KeyCode::Tab => {
                if let Some(modal) = app.config_modal.as_mut() {
                    let count = modal.field_count();
                    modal.selected_field = (modal.selected_field + 1) % count;
                }
            }
            KeyCode::Enter | KeyCode::Char('i') => {
                activate_config_field(app, selected, cfg, client, tx);
            }
            // Left/Right navigate the field list like Up/Down, except on the image-protocol
            // selector and accent-lightness spinner where they cycle/adjust the value.
            KeyCode::Left => {
                let kind = app.config_modal.as_ref().map(|m| m.field_kind(selected));
                if let Some(FieldKind::SelectorProtocol) = kind
                    && let Some(modal) = app.config_modal.as_mut()
                {
                    modal.image_protocol_idx = if modal.image_protocol_idx == 0 {
                        IMAGE_PROTOCOLS.len() - 1
                    } else {
                        modal.image_protocol_idx - 1
                    };
                } else if let Some(FieldKind::SpinnerLightness) = kind
                    && let Some(modal) = app.config_modal.as_mut()
                {
                    modal.accent_lightness = modal.accent_lightness.saturating_sub(5).max(10);
                } else if let Some(modal) = app.config_modal.as_mut()
                    && modal.selected_field > 0
                {
                    modal.selected_field -= 1;
                }
            }
            KeyCode::Right => {
                let kind = app.config_modal.as_ref().map(|m| m.field_kind(selected));
                if let Some(FieldKind::SelectorProtocol) = kind
                    && let Some(modal) = app.config_modal.as_mut()
                {
                    modal.image_protocol_idx =
                        (modal.image_protocol_idx + 1) % IMAGE_PROTOCOLS.len();
                } else if let Some(FieldKind::SpinnerLightness) = kind
                    && let Some(modal) = app.config_modal.as_mut()
                {
                    modal.accent_lightness = (modal.accent_lightness + 5).min(90);
                } else if let Some(modal) = app.config_modal.as_mut() {
                    let max = modal.field_count() - 1;
                    if modal.selected_field < max {
                        modal.selected_field += 1;
                    }
                }
            }
            KeyCode::Char(' ') => {
                let kind = app.config_modal.as_ref().map(|m| m.field_kind(selected));
                if let Some(modal) = app.config_modal.as_mut() {
                    match kind {
                        Some(FieldKind::ToggleNerd) => modal.use_nerd_icons = !modal.use_nerd_icons,
                        Some(FieldKind::ToggleDiscover) => {
                            modal.auto_discover = !modal.auto_discover
                        }
                        Some(FieldKind::ToggleColors) => {
                            modal.disable_auto_colors = !modal.disable_auto_colors
                        }
                        Some(FieldKind::SpinnerLightness) => {
                            modal.accent_lightness = (modal.accent_lightness + 5).min(90);
                        }
                        Some(FieldKind::SelectorProtocol) => {
                            modal.image_protocol_idx =
                                (modal.image_protocol_idx + 1) % IMAGE_PROTOCOLS.len();
                        }
                        _ => {}
                    }
                }
            }
            KeyCode::Char('s') => {
                apply_config_save(app, cfg, client);
            }
            KeyCode::Esc | KeyCode::Char('c') | KeyCode::Char('q') => {
                app.config_modal = None;
            }
            _ => {}
        }
    }
}

/// Enter on a My Music menu row: open the corresponding library view and start its load.
fn select_my_music(app: &mut App, client: &Arc<LmsClient>, tx: &mpsc::Sender<AppMsg>) {
    // Map the selected row through the shared MyMusicEntry order (single source of truth
    // with ui::draw_my_music) rather than matching raw indices.
    let Some(&entry) = MyMusicEntry::ALL.get(app.main_selected) else {
        return;
    };
    match entry {
        // Artists are normally loaded on connect; ask again if that failed or isn't done yet.
        MyMusicEntry::Artists => {
            if app.artists.is_empty() {
                background::load_artists(client.clone(), ListTx::new(app, ListKind::Artists, tx));
            }
            go_to(app, MainView::Library(LibraryView::Artists));
        }
        MyMusicEntry::AlbumArtists => {
            if app.album_artists.is_empty() {
                background::load_album_artists(client.clone(), ListTx::new(app, ListKind::AlbumArtists, tx));
            }
            go_to(app, MainView::Library(LibraryView::AlbumArtists));
        }
        MyMusicEntry::RecentlyPlayedArtists => {
            background::load_recent_artists(50, client.clone(), ListTx::new(app, ListKind::RecentArtists, tx));
            go_to(app, MainView::Library(LibraryView::RecentlyPlayedArtists));
        }
        MyMusicEntry::Albums => {
            background::load_albums(None, client.clone(), ListTx::new(app, ListKind::Albums, tx));
            go_to(app, MainView::Library(LibraryView::Albums { artist_id: None }));
        }
        MyMusicEntry::NewMusic => {
            background::load_new_music(50, client.clone(), ListTx::new(app, ListKind::NewMusic, tx));
            go_to(app, MainView::Library(LibraryView::NewMusic));
        }
        MyMusicEntry::Tracks => {
            background::load_all_tracks(client.clone(), ListTx::new(app, ListKind::Tracks, tx));
            go_to(app, MainView::Library(LibraryView::Tracks { album_id: None }));
        }
        MyMusicEntry::Playlists => {
            background::load_playlists(client.clone(), ListTx::new(app, ListKind::Playlists, tx));
            go_to(app, MainView::Library(LibraryView::Playlists));
        }
        MyMusicEntry::Folders => {
            app.folder_items = vec![];
            app.folder_nav_stack = vec![];
            app.folder_title = "Folders".to_string();
            go_to(app, MainView::Library(LibraryView::Folder { folder_id: None }));
            background::load_folder_items(None, client.clone(), ListTx::new(app, ListKind::Folder, tx));
        }
        MyMusicEntry::RandomMix => {
            go_to(app, MainView::RandomMix);
            refresh_random_mix(app, client, tx);
        }
    }
}

/// Re-query the Random Mix state and Don't Stop The Music providers for the active player.
fn refresh_random_mix(app: &mut App, client: &Arc<LmsClient>, tx: &mpsc::Sender<AppMsg>) {
    if let Some(pid) = app.active_pid() {
        background::load_random_mix_state(pid.clone(), client.clone(), tx.clone());
        background::load_dstm_providers(pid, client.clone(), tx.clone());
    }
}

/// Enter on a Random Mix menu row: start/stop a mix, or open the Don't Stop The Music picker.
fn select_random_mix(app: &mut App, client: &Arc<LmsClient>, tx: &mpsc::Sender<AppMsg>) {
    let Some(&entry) = RandomMixEntry::ALL.get(app.main_selected) else {
        return;
    };
    let Some(pid) = app.active_pid() else {
        notify(app, tx, "No active player");
        return;
    };
    match entry {
        RandomMixEntry::Start(_) | RandomMixEntry::Stop
            if app.random_mix_available == Some(false) =>
        {
            notify(app, tx, "Random Mix plugin is not enabled on the server");
        }
        RandomMixEntry::Start(kind) => {
            app.random_mix_active = Some(kind);
            background::random_mix_action(pid, Some(kind), client.clone(), tx.clone());
        }
        RandomMixEntry::Stop => {
            app.random_mix_active = None;
            background::random_mix_action(pid, None, client.clone(), tx.clone());
        }
        RandomMixEntry::DontStopTheMusic => {
            if app.dstm_providers.is_empty() {
                background::load_dstm_providers(pid, client.clone(), tx.clone());
                notify(app, tx, "Don't Stop The Music is not available on the server");
                return;
            }
            go_to(app, MainView::DontStopTheMusic);
            app.main_selected = app.dstm_providers.iter().position(|p| p.selected).unwrap_or(0);
        }
    }
}

/// Enter in the Don't Stop The Music picker: make the highlighted provider the active one.
fn select_dstm_provider(app: &mut App, client: &Arc<LmsClient>, tx: &mpsc::Sender<AppMsg>) {
    let Some(provider) = app.dstm_providers.get(app.main_selected).cloned() else {
        return;
    };
    let Some(pid) = app.active_pid() else {
        notify(app, tx, "No active player");
        return;
    };
    // Optimistic: move the marker now; the reload after the server call confirms it.
    for (i, p) in app.dstm_providers.iter_mut().enumerate() {
        p.selected = i == app.main_selected;
    }
    background::set_dstm_provider(pid, provider, client.clone(), tx.clone());
}

/// Enter in the Folders view: descend into a sub-folder, or play a track/playlist file.
fn select_folder_item(
    app: &mut App,
    folder_id: Option<u32>,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
) {
    if let Some(item) = app.folder_items.get(app.main_selected).cloned() {
        match item.item_type {
            FolderItemType::Folder => {
                filter::clear(app); // so the whole list is what Back returns to
                let nav = FolderNav {
                    folder_id,
                    title: app.folder_title.clone(),
                    items: std::mem::take(&mut app.folder_items),
                    selected: app.main_selected,
                };
                app.folder_nav_stack.push(nav);
                app.folder_title = item.filename.clone();
                app.main_view = MainView::Library(LibraryView::Folder {
                    folder_id: Some(item.id),
                });
                app.main_selected = 0;
                background::load_folder_items(Some(item.id), client.clone(), ListTx::new(app, ListKind::Folder, tx));
            }
            FolderItemType::Track => {
                if let Some(pid) = app.active_pid() {
                    let track_id = item.id.to_string();
                    spawn_fire(client, tx, move |c| async move {
                        c.play_track(&pid, &track_id).await
                    });
                }
            }
            FolderItemType::Playlist => {
                if let (Some(pid), Some(url)) = (app.active_pid(), item.url.clone()) {
                    let name = item.filename.clone();
                    spawn_status(
                        client,
                        tx,
                        format!("Playing \"{}\"", name),
                        move |c| async move { c.play_url_with_title(&pid, &url, &name).await },
                    );
                }
            }
        }
    }
}

/// Enter on a global search result: drill into artists/albums, play tracks/playlists/items.
fn select_search_result(app: &mut App, client: &Arc<LmsClient>, tx: &mpsc::Sender<AppMsg>) {
    let Some(item) = app.search_results.get(app.main_selected).cloned() else {
        return;
    };
    match item {
        SearchResultItem::Artist(a) => {
            let id = utils::json_id_to_string(&a.id);
            background::load_albums(Some(id.clone()), client.clone(), ListTx::new(app, ListKind::Albums, tx));
            go_to(app, MainView::Library(LibraryView::Albums {
                artist_id: Some(id),
            }));
        }
        SearchResultItem::Album(alb) => {
            let id = utils::json_id_to_string(&alb.id);
            background::load_tracks(id.clone(), client.clone(), ListTx::new(app, ListKind::Tracks, tx));
            go_to(app, MainView::Library(LibraryView::Tracks { album_id: Some(id) }));
        }
        SearchResultItem::Track(t) => {
            if let Some(pid) = app.active_pid() {
                let track_id = utils::extract_id(t.id.as_ref());
                spawn_fire(client, tx, move |c| async move {
                    c.play_track(&pid, &track_id).await
                });
            }
        }
        SearchResultItem::Playlist(pl) => {
            if let Some(pid) = app.active_pid() {
                let playlist_id = utils::json_id_to_string(&pl.id);
                spawn_fire(client, tx, move |c| async move {
                    c.play_playlist(&pid, &playlist_id).await
                });
            }
        }
        SearchResultItem::AppItem(item) => {
            if item.is_playable() && !item.is_navigable() {
                if let Some(pid) = app.active_pid() {
                    play_browse_item(client, tx, pid, item);
                }
            } else if let Some(cmd) = item.cmd {
                let item_id = item.item_id.clone();
                let pid = app.active_pid().unwrap_or_default();
                app.app_items = vec![];
                app.app_nav_stack = vec![];
                app.app_title = item.name.clone();
                go_to(app, MainView::Apps);
                background::load_app_items(pid, cmd, item_id, client.clone(), ListTx::new(app, ListKind::Apps, tx));
            }
        }
        SearchResultItem::RadioItem(item) => {
            if item.is_navigable()
                && let Some(cmd) = item.cmd
            {
                let item_id = item.item_id.clone();
                let pid = app.active_pid().unwrap_or_default();
                app.radio_items = vec![];
                app.radio_nav_stack = vec![];
                app.radio_title = item.name.clone();
                go_to(app, MainView::Radio);
                background::load_radio_items(pid, cmd, item_id, client.clone(), ListTx::new(app, ListKind::Radio, tx));
            } else if item.is_playable()
                && let Some(pid) = app.active_pid()
            {
                play_browse_item(client, tx, pid, item);
            }
        }
    }
}

pub async fn handle_main_select(app: &mut App, client: &Arc<LmsClient>, tx: &mpsc::Sender<AppMsg>) {
    match app.main_view.clone() {
        MainView::MyMusic => select_my_music(app, client, tx),
        MainView::RandomMix => select_random_mix(app, client, tx),
        MainView::DontStopTheMusic => select_dstm_provider(app, client, tx),
        // Every artist list drills into the same Albums view; they differ only in source vec.
        MainView::Library(
            LibraryView::Artists | LibraryView::AlbumArtists | LibraryView::RecentlyPlayedArtists,
        ) => {
            if let Some(artist) = app.view_artists().and_then(|l| l.get(app.main_selected)) {
                let id = utils::json_id_to_string(&artist.id);
                background::load_albums(Some(id.clone()), client.clone(), ListTx::new(app, ListKind::Albums, tx));
                go_to(app, MainView::Library(LibraryView::Albums {
                    artist_id: Some(id),
                }));
            }
        }
        MainView::Library(LibraryView::Albums { .. }) => {
            if let Some(album) = app.albums.get(app.main_selected) {
                let id = utils::json_id_to_string(&album.id);
                background::load_tracks(id.clone(), client.clone(), ListTx::new(app, ListKind::Tracks, tx));
                go_to(app, MainView::Library(LibraryView::Tracks { album_id: Some(id) }));
            }
        }
        MainView::Library(LibraryView::Folder { folder_id }) => {
            select_folder_item(app, folder_id, client, tx)
        }
        MainView::Library(LibraryView::Playlists) => {
            if let Some(pid) = app.active_pid()
                && let Some(playlist) = app.playlists.get(app.main_selected)
            {
                let id = utils::json_id_to_string(&playlist.id);
                let name = playlist.name.clone();
                spawn_status(
                    client,
                    tx,
                    format!("Playing \"{}\"", name),
                    move |c| async move { c.play_playlist(&pid, &id).await },
                );
            }
        }
        MainView::Library(LibraryView::NewMusic) => {
            if let Some(album) = app.new_music.get(app.main_selected) {
                let id = utils::json_id_to_string(&album.id);
                background::load_tracks(id.clone(), client.clone(), ListTx::new(app, ListKind::Tracks, tx));
                go_to(app, MainView::Library(LibraryView::Tracks { album_id: Some(id) }));
            }
        }
        MainView::Library(LibraryView::Tracks { album_id }) => {
            if let Some(pid) = app.active_pid() {
                let idx = app.main_selected;
                match album_id {
                    Some(aid) => {
                        let pos = utils::server_pos(&app.tracks, idx);
                        spawn_fire(client, tx, move |c| async move {
                            c.play_album_from(&pid, &aid, pos).await
                        });
                    }
                    None => {
                        if let Some(track) = app.tracks.get(idx) {
                            let track_id = utils::extract_id(track.id.as_ref());
                            spawn_fire(client, tx, move |c| async move {
                                c.play_track(&pid, &track_id).await
                            });
                        }
                    }
                }
            }
        }
        MainView::Queue => {
            if let Some(pid) = app.active_pid() {
                let pos = utils::server_pos(&app.queue, app.main_selected);
                spawn_fire(client, tx, move |c| async move {
                    c.play_track_index(&pid, pos).await
                });
            }
        }
        MainView::Players => {
            if app.players_focus_global {
                app.global_volume_control = !app.global_volume_control;
            } else if let Some(player) = app.players.get(app.main_selected) {
                let pid = player.playerid.clone();
                app.active_player = Some(pid.clone());
                app.preferred_player = Some(pid.clone());
                if let Some(h) = app.now_playing_handle.take() {
                    h.abort();
                }
                app.now_playing_handle = Some(background::start_now_playing_loop(
                    pid,
                    client.clone(),
                    tx.clone(),
                ));
            }
        }
        MainView::Radio => {
            if let Some(item) = app.radio_items.get(app.main_selected).cloned() {
                if item.is_navigable()
                    && let Some(cmd) = item.cmd
                {
                    let item_id = item.item_id;
                    let pid = app.active_pid().unwrap_or_default();
                    filter::clear(app); // so the whole list is what Back returns to
                    push_nav(
                        &mut app.radio_nav_stack,
                        app.radio_title.clone(),
                        std::mem::take(&mut app.radio_items),
                        app.main_selected,
                    );
                    app.radio_title = item.name;
                    app.main_selected = 0;
                    background::load_radio_items(pid, cmd, item_id, client.clone(), ListTx::new(app, ListKind::Radio, tx));
                } else if item.is_playable()
                    && let Some(pid) = app.active_pid()
                {
                    play_browse_item(client, tx, pid, item);
                }
            }
        }
        MainView::Apps => {
            if let Some(item) = app.app_items.get(app.main_selected).cloned() {
                if item.item_type == "search"
                    && let Some(cmd) = item.cmd.clone()
                {
                    let item_id = item.item_id.clone();
                    go_to(app, MainView::AppSearch { cmd, item_id });
                    app.app_search_query = String::new();
                    app.app_search_cursor_pos = 0;
                    app.app_search_results = vec![];
                    app.app_search_input_active = true;
                    app.focus_sidebar = false;
                } else if item.is_navigable()
                    && let Some(cmd) = item.cmd
                {
                    let item_id = item.item_id;
                    let pid = app.active_pid().unwrap_or_default();
                    filter::clear(app); // so the whole list is what Back returns to
                    push_nav(
                        &mut app.app_nav_stack,
                        app.app_title.clone(),
                        std::mem::take(&mut app.app_items),
                        app.main_selected,
                    );
                    app.app_title = item.name;
                    app.main_selected = 0;
                    background::load_app_items(pid, cmd, item_id, client.clone(), ListTx::new(app, ListKind::Apps, tx));
                } else if item.is_playable()
                    && let Some(pid) = app.active_pid()
                {
                    play_browse_item(client, tx, pid, item);
                }
            }
        }
        MainView::AppSearch { .. } => {
            if let Some(item) = app.app_search_results.get(app.main_selected).cloned() {
                if item.is_navigable()
                    && let Some(item_cmd) = item.cmd.clone()
                    && item.item_id.is_some()
                {
                    let pid = app.active_pid().unwrap_or_default();
                    app.app_nav_stack.push(RadioNav {
                        title: app.app_title.clone(),
                        items: std::mem::take(&mut app.app_items),
                        selected: 0,
                        search: Some(AppSearchNav {
                            view: app.main_view.clone(),
                            results: std::mem::take(&mut app.app_search_results),
                            selected: app.main_selected,
                        }),
                    });
                    app.app_title = item.name.clone();
                    app.main_selected = 0;
                    app.main_view = MainView::Apps;
                    background::load_app_items(
                        pid,
                        item_cmd,
                        item.item_id,
                        client.clone(),
                        ListTx::new(app, ListKind::Apps, tx),
                    );
                } else if item.is_playable()
                    && let Some(pid) = app.active_pid()
                {
                    play_browse_item(client, tx, pid, item);
                }
            } else {
                // No item selected, activate input box
                app.app_search_input_active = true;
            }
        }
        MainView::Favourites => {
            if let Some(item) = app.fav_items.get(app.main_selected).cloned() {
                if item.is_navigable()
                    && let Some(item_id) = item.item_id.clone()
                {
                    let pid = app.active_pid().unwrap_or_default();
                    filter::clear(app); // so the whole list is what Back returns to
                    push_nav(
                        &mut app.fav_nav_stack,
                        app.fav_title.clone(),
                        std::mem::take(&mut app.fav_items),
                        app.main_selected,
                    );
                    app.fav_title = item.name;
                    app.main_selected = 0;
                    background::load_fav_items(pid, Some(item_id), client.clone(), ListTx::new(app, ListKind::Favourites, tx));
                } else if item.is_playable()
                    && let Some(pid) = app.active_pid()
                {
                    play_browse_item(client, tx, pid, item);
                }
            }
        }
        MainView::Help => {}
        MainView::Search => select_search_result(app, client, tx),
    }
}

/// Play a radio/app/favourite browse item: by stream URL when the server gave one, else by
/// its XMLBrowser item id (podcast episodes and other URL-less audio leaves).
fn play_browse_item(
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
    pid: String,
    item: crate::api::RadioItem,
) {
    if let Some(src) = item.play_source() {
        let name = item.name;
        spawn_fire(client, tx, move |c| async move {
            c.playlist_source(&pid, "play", &src, &name).await
        });
    }
}

fn collect_url_items(items: &[crate::api::RadioItem]) -> Vec<(String, PlaySource)> {
    items
        .iter()
        .filter_map(|i| i.play_source().map(|src| (i.name.clone(), src)))
        .collect()
}

fn spawn_add_url_folder(
    pid: String,
    items: Vec<(String, PlaySource)>,
    title: String,
    queue_was_empty: bool,
    client: Arc<LmsClient>,
    tx: mpsc::Sender<AppMsg>,
) {
    tokio::spawn(async move {
        // LMS has no batch add for URLs, so items go one round-trip each. Start playback right
        // after the first success instead of waiting for the whole list.
        let mut added = 0usize;
        for (name, src) in &items {
            if client
                .playlist_source(&pid, "add", src, name)
                .await
                .is_ok()
            {
                added += 1;
                if added == 1 && queue_was_empty {
                    let _ = client.play(&pid).await;
                }
            }
        }
        let msg = if added > 0 || items.is_empty() {
            AppMsg::StatusMsg(format!("Added {} items from \"{}\" to queue", added, title))
        } else {
            AppMsg::Error(format!("Couldn't add \"{}\" to the queue", title))
        };
        let _ = tx.send(msg).await;
    });
}

fn spawn_replace_with_url_folder(
    pid: String,
    items: Vec<(String, PlaySource)>,
    title: String,
    client: Arc<LmsClient>,
    tx: mpsc::Sender<AppMsg>,
) {
    tokio::spawn(async move {
        // `playlist play <url>` replaces the queue and starts the first item in one call, so
        // music begins immediately; the rest are appended behind it.
        let mut rest = items.iter();
        let mut started = false;
        for (name, src) in rest.by_ref() {
            if client.playlist_source(&pid, "play", src, name).await.is_ok() {
                started = true;
                break;
            }
        }
        if !started {
            let msg = format!("Couldn't play \"{}\"", title);
            let _ = tx.send(AppMsg::Error(msg)).await;
            return;
        }
        for (name, src) in rest {
            let _ = client.playlist_source(&pid, "add", src, name).await;
        }
        let _ = tx
            .send(AppMsg::StatusMsg(format!("Playing \"{}\" folder", title)))
            .await;
    });
}

async fn handle_add_parent_to_queue(
    app: &mut App,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
) {
    let Some(pid) = app.active_pid() else {
        notify(app, tx, "No active player");
        return;
    };
    let queue_was_empty = app.queue.is_empty();
    let Some(target) = current_parent_target(app) else {
        return;
    };

    match target {
        ParentTarget::Album { id, name } => spawn_add_to_queue(
            client,
            tx,
            pid,
            queue_was_empty,
            format!("Added \"{}\" to queue", name),
            move |c, p| async move { c.add_album_to_queue(&p, &id).await },
        ),
        ParentTarget::Folder { id, name } => spawn_add_to_queue(
            client,
            tx,
            pid,
            queue_was_empty,
            format!("Added \"{}\" to queue", name),
            move |c, p| async move { c.add_folder_to_queue(&p, id).await },
        ),
        ParentTarget::UrlFolder { items, title } => {
            spawn_add_url_folder(pid, items, title, queue_was_empty, client.clone(), tx.clone())
        }
    }
}

/// The currently-selected item resolved to a queueable target, independent of whether
/// the caller wants to append it (`handle_add_to_queue`) or play it now
/// (`handle_replace_queue`). Centralises the per-view id/name extraction those two share.
enum QueueTarget {
    Artist { id: String, name: String },
    Album { id: String, name: String },
    Track { id: String, name: String },
    Playlist { id: String, name: String },
    FolderTrack { id: String, name: String },
    FolderFolder { id: u32, name: String },
    Url { src: PlaySource, name: String },
}

impl QueueTarget {
    fn name(&self) -> &str {
        match self {
            Self::Artist { name, .. }
            | Self::Album { name, .. }
            | Self::Track { name, .. }
            | Self::Playlist { name, .. }
            | Self::FolderTrack { name, .. }
            | Self::FolderFolder { name, .. }
            | Self::Url { name, .. } => name,
        }
    }
}

/// The "parent" container of the current view (the album/folder/url-list being browsed),
/// shared by `handle_add_parent_to_queue` and `handle_replace_queue_with_parent`.
enum ParentTarget {
    Album { id: String, name: String },
    Folder { id: u32, name: String },
    UrlFolder { items: Vec<(String, PlaySource)>, title: String },
}

fn current_queue_target(app: &App) -> Option<QueueTarget> {
    let url_target = |item: Option<&crate::api::RadioItem>| {
        let item = item?;
        Some(QueueTarget::Url {
            src: item.play_source()?,
            name: item.name.clone(),
        })
    };
    match app.main_view.clone() {
        MainView::Library(
            LibraryView::Artists | LibraryView::AlbumArtists | LibraryView::RecentlyPlayedArtists,
        ) => {
            let artist = app.view_artists()?.get(app.main_selected)?;
            Some(QueueTarget::Artist {
                id: utils::json_id_to_string(&artist.id),
                name: artist.artist.clone(),
            })
        }
        MainView::Library(LibraryView::Albums { .. } | LibraryView::NewMusic) => {
            let album = app.view_albums()?.get(app.main_selected)?;
            Some(QueueTarget::Album {
                id: utils::json_id_to_string(&album.id),
                name: album.album.clone(),
            })
        }
        MainView::Library(LibraryView::Tracks { .. }) => {
            let track = app.tracks.get(app.main_selected)?;
            Some(QueueTarget::Track {
                id: utils::extract_id(track.id.as_ref()),
                name: track.title.clone(),
            })
        }
        MainView::Library(LibraryView::Playlists) => {
            let playlist = app.playlists.get(app.main_selected)?;
            Some(QueueTarget::Playlist {
                id: utils::json_id_to_string(&playlist.id),
                name: playlist.name.clone(),
            })
        }
        MainView::Library(LibraryView::Folder { .. }) => {
            let item = app.folder_items.get(app.main_selected)?;
            let name = item.filename.clone();
            match item.item_type {
                FolderItemType::Track => Some(QueueTarget::FolderTrack {
                    id: item.id.to_string(),
                    name,
                }),
                FolderItemType::Folder => Some(QueueTarget::FolderFolder { id: item.id, name }),
                FolderItemType::Playlist => item.url.clone().map(|url| QueueTarget::Url { src: PlaySource::Url(url), name }),
            }
        }
        MainView::Radio => url_target(app.radio_items.get(app.main_selected)),
        MainView::Apps => url_target(app.app_items.get(app.main_selected)),
        MainView::AppSearch { .. } => url_target(app.app_search_results.get(app.main_selected)),
        MainView::Favourites => url_target(app.fav_items.get(app.main_selected)),
        MainView::Search => match app.search_results.get(app.main_selected)? {
            SearchResultItem::Track(track) => Some(QueueTarget::Track {
                id: utils::extract_id(track.id.as_ref()),
                name: track.title.clone(),
            }),
            SearchResultItem::Album(alb) => Some(QueueTarget::Album {
                id: utils::json_id_to_string(&alb.id),
                name: alb.album.clone(),
            }),
            SearchResultItem::Artist(artist) => Some(QueueTarget::Artist {
                id: utils::json_id_to_string(&artist.id),
                name: artist.artist.clone(),
            }),
            SearchResultItem::Playlist(pl) => Some(QueueTarget::Playlist {
                id: utils::json_id_to_string(&pl.id),
                name: pl.name.clone(),
            }),
            SearchResultItem::AppItem(item) | SearchResultItem::RadioItem(item) => url_target(Some(item)),
        },
        _ => None,
    }
}

fn current_parent_target(app: &App) -> Option<ParentTarget> {
    match app.main_view.clone() {
        MainView::Library(LibraryView::Tracks { album_id: Some(id) }) => {
            let name = app
                .albums
                .iter()
                .find(|a| utils::json_id_to_string(&a.id) == id)
                .map(|a| a.album.clone())
                .or_else(|| app.tracks.first()?.album.clone())
                .unwrap_or_else(|| "album".to_string());
            Some(ParentTarget::Album { id, name })
        }
        MainView::Radio => Some(ParentTarget::UrlFolder {
            items: collect_url_items(&app.radio_items),
            title: app.radio_title.clone(),
        }),
        MainView::Apps => Some(ParentTarget::UrlFolder {
            items: collect_url_items(&app.app_items),
            title: app.app_title.clone(),
        }),
        MainView::Favourites => Some(ParentTarget::UrlFolder {
            items: collect_url_items(&app.fav_items),
            title: app.fav_title.clone(),
        }),
        MainView::Library(LibraryView::Folder {
            folder_id: Some(folder_id),
        }) => Some(ParentTarget::Folder {
            id: folder_id,
            name: app.folder_title.clone(),
        }),
        _ => None,
    }
}

/// Append-to-queue variant of `spawn_status`: runs `op` (which receives the client and
/// player id), and if it succeeds while the queue was previously empty, starts playback.
fn spawn_add_to_queue<F, Fut>(
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
    pid: String,
    queue_was_empty: bool,
    ok_msg: String,
    op: F,
) where
    F: FnOnce(Arc<LmsClient>, String) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = anyhow::Result<()>> + Send + 'static,
{
    spawn_status(client, tx, ok_msg, move |c| async move {
        let res = op(c.clone(), pid.clone()).await;
        if res.is_ok() && queue_was_empty {
            let _ = c.play(&pid).await;
        }
        res
    });
}

async fn handle_add_to_queue(app: &mut App, client: &Arc<LmsClient>, tx: &mpsc::Sender<AppMsg>) {
    let Some(pid) = app.active_pid() else {
        notify(app, tx, "No active player");
        return;
    };
    let queue_was_empty = app.queue.is_empty();
    let Some(target) = current_queue_target(app) else {
        notify(app, tx, "This item can't be added to the queue");
        return;
    };

    match target {
        QueueTarget::Artist { id, name } => spawn_add_to_queue(
            client,
            tx,
            pid,
            queue_was_empty,
            format!("Added \"{}\" to queue", name),
            move |c, p| async move { c.add_artist_to_queue(&p, &id).await },
        ),
        QueueTarget::Album { id, name } => spawn_add_to_queue(
            client,
            tx,
            pid,
            queue_was_empty,
            format!("Added \"{}\" to queue", name),
            move |c, p| async move { c.add_album_to_queue(&p, &id).await },
        ),
        QueueTarget::Track { id, name } | QueueTarget::FolderTrack { id, name } => spawn_add_to_queue(
            client,
            tx,
            pid,
            queue_was_empty,
            format!("Added \"{}\" to queue", name),
            move |c, p| async move { c.add_track_to_queue(&p, &id).await },
        ),
        QueueTarget::Playlist { id, name } => spawn_add_to_queue(
            client,
            tx,
            pid,
            queue_was_empty,
            format!("Added \"{}\" to queue", name),
            move |c, p| async move { c.add_playlist_to_queue(&p, &id).await },
        ),
        QueueTarget::FolderFolder { id, name } => spawn_add_to_queue(
            client,
            tx,
            pid,
            queue_was_empty,
            format!("Added folder \"{}\" to queue", name),
            move |c, p| async move { c.add_folder_to_queue(&p, id).await },
        ),
        QueueTarget::Url { src, name } => {
            spawn_add_to_queue(
            client,
            tx,
            pid,
            queue_was_empty,
            format!("Added \"{}\" to queue", name),
            move |c, p| async move { c.playlist_source(&p, "add", &src, &name).await },
        )
        }
    }
}

async fn handle_replace_queue(app: &mut App, client: &Arc<LmsClient>, tx: &mpsc::Sender<AppMsg>) {
    let Some(pid) = app.active_pid() else {
        notify(app, tx, "No active player");
        return;
    };
    let Some(target) = current_queue_target(app) else {
        notify(app, tx, "This item can't be added to the queue");
        return;
    };

    match target {
        QueueTarget::Artist { id, name } => spawn_status(
            client,
            tx,
            format!("Playing \"{}\"", name),
            move |c| async move { c.play_artist(&pid, &id).await },
        ),
        QueueTarget::Album { id, name } => spawn_status(
            client,
            tx,
            format!("Playing \"{}\"", name),
            move |c| async move { c.play_album(&pid, &id).await },
        ),
        QueueTarget::Track { id, name } | QueueTarget::FolderTrack { id, name } => spawn_status(
            client,
            tx,
            format!("Playing \"{}\"", name),
            move |c| async move { c.play_track(&pid, &id).await },
        ),
        QueueTarget::Playlist { id, name } => spawn_status(
            client,
            tx,
            format!("Playing \"{}\"", name),
            move |c| async move { c.play_playlist(&pid, &id).await },
        ),
        QueueTarget::FolderFolder { id, name } => spawn_status(
            client,
            tx,
            format!("Playing folder \"{}\"", name),
            move |c| async move { c.play_folder(&pid, id).await },
        ),
        QueueTarget::Url { src, name } => {
            spawn_status(
            client,
            tx,
            format!("Playing \"{}\"", name),
            // One call that replaces the queue and starts playing, so a stream that can't be added
            // doesn't leave the queue empty.
            move |c| async move { c.playlist_source(&pid, "play", &src, &name).await },
        )
        }
    }
}

async fn handle_replace_queue_with_parent(
    app: &mut App,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
) {
    let Some(pid) = app.active_pid() else {
        notify(app, tx, "No active player");
        return;
    };

    let Some(target) = current_parent_target(app) else {
        return;
    };

    match target {
        ParentTarget::Album { id, name } => spawn_status(
            client,
            tx,
            format!("Playing \"{}\"", name),
            move |c| async move { c.play_album(&pid, &id).await },
        ),
        ParentTarget::Folder { id, name } => spawn_status(
            client,
            tx,
            format!("Playing \"{}\"", name),
            move |c| async move { c.play_folder(&pid, id).await },
        ),
        ParentTarget::UrlFolder { items, title } => {
            spawn_replace_with_url_folder(pid, items, title, client.clone(), tx.clone())
        }
    }
}

fn char_byte_offset(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

fn input_insert(s: &mut String, cursor: &mut usize, c: char) {
    let byte = char_byte_offset(s, *cursor);
    s.insert(byte, c);
    *cursor += 1;
}

fn input_backspace(s: &mut String, cursor: &mut usize) {
    if *cursor > 0 {
        *cursor -= 1;
        let byte = char_byte_offset(s, *cursor);
        s.remove(byte);
    }
}

fn input_delete(s: &mut String, cursor: usize) {
    let char_len = s.chars().count();
    if cursor < char_len {
        let byte = char_byte_offset(s, cursor);
        s.remove(byte);
    }
}

/// Handle a caret/edit key (Char/Backspace/Delete/Left/Right/Home/End) against a text field.
/// Returns `true` if the key was consumed, `false` if the caller should handle it.
fn handle_text_edit_key(key: KeyCode, query: &mut String, cursor: &mut usize) -> bool {
    match key {
        KeyCode::Char(c) => input_insert(query, cursor, c),
        KeyCode::Backspace => input_backspace(query, cursor),
        KeyCode::Delete => input_delete(query, *cursor),
        KeyCode::Left => {
            if *cursor > 0 {
                *cursor -= 1;
            }
        }
        KeyCode::Right => {
            if *cursor < query.chars().count() {
                *cursor += 1;
            }
        }
        KeyCode::Home => *cursor = 0,
        KeyCode::End => *cursor = query.chars().count(),
        _ => return false,
    }
    true
}

/// Handle a key while the local panel filter (`/`) box is being edited. Filters live: any text
/// edit re-derives the filtered list immediately. Routed here from the event loop only when
/// `app.local_filter` is `Some` and `editing` is true.
pub fn handle_local_filter_key(app: &mut App, key: KeyEvent) {
    match key.code {
        // Enter or ↓ commits: keep the filter applied, move focus down to the (filtered) list.
        KeyCode::Enter | KeyCode::Down => {
            if let Some(f) = &mut app.local_filter {
                f.editing = false;
            }
            app.main_selected = 0;
        }
        KeyCode::Esc => filter::clear(app),
        // Backspace on an empty query closes the filter (mirrors typical TUI behavior).
        KeyCode::Backspace if app.local_filter.as_ref().is_some_and(|f| f.query.is_empty()) => {
            filter::clear(app);
        }
        _ => {
            let edited = if let Some(f) = &mut app.local_filter {
                handle_text_edit_key(key.code, &mut f.query, &mut f.cursor)
            } else {
                false
            };
            if edited {
                filter::recompute(app);
            }
        }
    }
}

pub async fn handle_search_input_key(
    app: &mut App,
    key: KeyEvent,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
) {
    if handle_text_edit_key(key.code, &mut app.search_query, &mut app.search_cursor_pos) {
        return;
    }
    match key.code {
        KeyCode::Enter => {
            if !app.search_query.is_empty() {
                run_search(app, client, tx);
                app.search_input_active = false;
                app.search_cursor_pos = 0;
            }
        }
        KeyCode::Tab => {
            cycle_search_scope(true, app, client, tx);
        }
        KeyCode::BackTab => {
            cycle_search_scope(false, app, client, tx);
        }
        KeyCode::Esc | KeyCode::Down => {
            app.search_input_active = false;
        }
        _ => {}
    }
}

pub async fn handle_app_search_input_key(
    app: &mut App,
    key: KeyEvent,
    client: &Arc<LmsClient>,
    tx: &mpsc::Sender<AppMsg>,
) {
    let MainView::AppSearch { cmd, item_id } = &app.main_view else {
        return;
    };
    let cmd = cmd.clone();
    let item_id = item_id.clone();
    if handle_text_edit_key(
        key.code,
        &mut app.app_search_query,
        &mut app.app_search_cursor_pos,
    ) {
        return;
    }
    match key.code {
        KeyCode::Enter => {
            if !app.app_search_query.is_empty() {
                app.app_search_results = vec![];
                app.main_selected = 0;
                let player_id = app.active_pid().unwrap_or_default();
                background::trigger_app_specific_search(
                    app.app_search_query.clone(),
                    cmd,
                    item_id,
                    player_id,
                    client.clone(),
                    ListTx::new(app, ListKind::AppSearch, tx),
                );
                app.app_search_input_active = false;
                app.app_search_cursor_pos = 0;
            }
        }
        KeyCode::Esc | KeyCode::Down => {
            app.app_search_input_active = false;
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Player;
    use crate::app::ConfigModal;
    use crate::test_util::{MockLms, find, render};
    use crossterm::event::KeyModifiers;
    use serde_json::json;

    struct Ctx {
        app: App,
        cfg: config::Config,
        lms: MockLms,
        client: Arc<LmsClient>,
        tx: mpsc::Sender<AppMsg>,
        _rx: mpsc::Receiver<AppMsg>,
    }

    /// An app connected to a mock server, with `playing` as the active player.
    async fn ctx(players: &[&str], playing: &str) -> Ctx {
        let lms = MockLms::start().await;
        let (tx, _rx) = mpsc::channel(64);
        let mut app = App::new(None);
        app.connection = ConnectionState::Connected;
        app.players = players
            .iter()
            .map(|id| serde_json::from_value::<Player>(json!({"playerid": id, "name": id})).unwrap())
            .collect();
        app.active_player = Some(playing.to_string());
        let cfg = config::Config {
            host: "127.0.0.1".into(),
            port: lms.port(),
            auto_discover: false,
            broadcast_mask: "127.0.0.1".into(),
            ..Default::default()
        };
        let client = Arc::new(LmsClient::new(cfg.base_url(), None));
        Ctx { app, cfg, lms, client, tx, _rx }
    }

    impl Ctx {
        fn open_config(&mut self) -> &mut ConfigModal {
            let c = &self.cfg;
            self.app.config_modal.insert(ConfigModal::new(
                &c.host,
                c.port,
                c.username.as_deref(),
                c.password.as_deref(),
                c.use_nerd_icons,
                c.auto_discover,
                &c.broadcast_mask,
                c.disable_auto_colors,
                c.accent_lightness,
                &c.image_protocol,
            ))
        }

        fn config_key(&mut self, code: KeyCode) {
            let key = KeyEvent::new(code, KeyModifiers::NONE);
            handle_config_key(&mut self.app, key, &mut self.cfg, &self.client, &self.tx);
        }

        /// Left-click config-modal field `idx`.
        fn click_config_field(&mut self, idx: usize) {
            let area = Rect::new(0, 0, 120, 50);
            let n = self.app.config_modal.as_ref().unwrap().discovered_servers.len();
            let r = ui::compute_config_modal_rects(area, n).1[idx];
            let click = MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: r.x + 1,
                row: r.y,
                modifiers: KeyModifiers::NONE,
            };
            handle_config_modal_mouse(
                &mut self.app, click, &self.client, &self.tx, &mut self.cfg, area,
            );
        }

        async fn apply_sync(&mut self, checked: &[bool]) {
            let modal = self.app.sync_modal.as_mut().unwrap();
            modal.checked = checked.to_vec();
            modal.focus_buttons = true;
            let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
            handle_sync_modal_key(&mut self.app, enter, &self.client, &self.tx).await;
        }
    }

    // Regression: LMS reads `A sync B` as "B joins A", but the calls were sent the other way
    // round, pulling the chosen player out of its own group and into each checked one in turn.
    #[tokio::test]
    async fn checked_players_join_the_player_whose_modal_is_open() {
        let mut x = ctx(&["A", "B", "C"], "A").await;
        open_sync_modal(&mut x.app, &x.tx, 0);
        x.apply_sync(&[true, true]).await;
        assert_eq!(
            x.lms.wait_for_calls(2).await,
            [json!(["A", ["sync", "B"]]), json!(["A", ["sync", "C"]])]
        );
    }

    #[tokio::test]
    async fn players_leave_the_group_before_others_join() {
        let mut x = ctx(&["A", "B", "C"], "A").await;
        x.app.player_sync_groups.insert("A".into(), vec!["B".into()]);
        open_sync_modal(&mut x.app, &x.tx, 0);
        x.apply_sync(&[false, true]).await;
        assert_eq!(
            x.lms.wait_for_calls(2).await,
            [json!(["B", ["sync", "-"]]), json!(["A", ["sync", "C"]])]
        );
    }

    #[tokio::test]
    async fn unchecking_everyone_dissolves_the_group() {
        let mut x = ctx(&["A", "B"], "A").await;
        x.app.player_sync_groups.insert("A".into(), vec!["B".into()]);
        open_sync_modal(&mut x.app, &x.tx, 0);
        x.apply_sync(&[false]).await;
        assert_eq!(
            x.lms.wait_for_calls(2).await,
            [json!(["B", ["sync", "-"]]), json!(["A", ["sync", "-"]])]
        );
    }

    // Regression: the album was loaded and then `playlist index` sent, which counts in the shuffled
    // queue, so with shuffle on another track played. The server must get both in one command.
    #[tokio::test]
    async fn playing_an_album_track_starts_on_that_track() {
        let mut x = ctx(&["A"], "A").await;
        x.app.main_view = MainView::Library(LibraryView::Tracks { album_id: Some("5".into()) });
        x.app.tracks = (0..12)
            .map(|i| serde_json::from_value(json!({"id": i, "title": format!("t{i}")})).unwrap())
            .collect();
        utils::number_positions(&mut x.app.tracks);
        x.app.tracks.drain(..3); // as if filtered: row 1 is the album's fifth track
        x.app.main_selected = 1;
        handle_main_select(&mut x.app, &x.client, &x.tx).await;

        x.lms.wait_for_calls(1).await;
        tokio::time::sleep(Duration::from_millis(400)).await; // no follow-up command either
        assert_eq!(
            x.lms.calls(),
            [json!(["A", ["playlistcontrol", "cmd:load", "album_id:5", "play_index:4"]])]
        );
    }

    fn folder(name: &str) -> crate::api::RadioItem {
        crate::api::RadioItem {
            name: name.into(),
            item_type: "link".into(),
            url: None,
            cmd: Some("plugin".into()),
            item_id: Some(name.into()),
            artwork_url: None,
            has_items: true,
            is_audio: false,
        }
    }

    fn names(items: &[crate::api::RadioItem]) -> Vec<&str> {
        items.iter().map(|i| i.name.as_str()).collect()
    }

    fn filter_by(app: &mut App, query: &str) {
        filter::open(app);
        app.local_filter.as_mut().unwrap().query = query.into();
        filter::recompute(app);
    }

    // Regression: only the queue refreshed an open filter, so any other list that arrived while the
    // filter was open was thrown away on Esc.
    #[tokio::test]
    async fn a_list_that_loads_under_an_open_filter_survives_it() {
        let album = || serde_json::from_value(json!({"id": 1, "album": "a"})).unwrap();
        let track = || serde_json::from_value(json!({"id": 1, "title": "t"})).unwrap();
        let artist = || serde_json::from_value(json!({"id": 1, "artist": "a"})).unwrap();
        let file = || crate::api::FolderItem {
            id: 1,
            filename: "f".into(),
            item_type: FolderItemType::Folder,
            duration: None,
            url: None,
            track: None,
        };
        let lib = MainView::Library;
        let cases = [
            (lib(LibraryView::Albums { artist_id: Some("7".into()) }), AppMsg::AlbumsLoaded(vec![album()])),
            (lib(LibraryView::Tracks { album_id: Some("7".into()) }), AppMsg::TracksLoaded(vec![track()])),
            (lib(LibraryView::RecentlyPlayedArtists), AppMsg::RecentArtistsLoaded(vec![artist()])),
            (lib(LibraryView::NewMusic), AppMsg::NewMusicLoaded(vec![album()])),
            (lib(LibraryView::Folder { folder_id: Some(7) }), AppMsg::FolderItemsLoaded(vec![file()])),
            (MainView::Radio, AppMsg::RadioItemsLoaded(vec![folder("r")])),
            (MainView::Apps, AppMsg::AppItemsLoaded(vec![folder("r")])),
            (MainView::Favourites, AppMsg::FavItemsLoaded(vec![folder("r")])),
        ];
        for (view, reply) in cases {
            let mut x = ctx(&["A"], "A").await;
            x.app.main_view = view.clone();
            filter::open(&mut x.app);
            crate::handle_msg(&mut x.app, reply, &x.client, &x.tx).await;
            filter::clear(&mut x.app);
            assert_eq!(utils::main_list_len(&x.app), 1, "{view:?}");
        }
    }

    async fn select(x: &mut Ctx, row: usize) {
        x.app.main_selected = row;
        handle_main_select(&mut x.app, &x.client, &x.tx).await;
    }

    fn artist(id: u32) -> crate::api::Artist {
        serde_json::from_value(json!({"id": id, "artist": format!("artist{id}")})).unwrap()
    }

    fn album(id: u32) -> crate::api::Album {
        serde_json::from_value(json!({"id": id, "album": format!("album{id}")})).unwrap()
    }

    fn my_music_row(entry: MyMusicEntry) -> usize {
        MyMusicEntry::ALL.iter().position(|e| *e == entry).unwrap()
    }

    // Regression: there was a single "previous view" slot, which most paths never set, so Back from
    // an album skipped the artist's albums and the artist list.
    #[tokio::test]
    async fn back_retraces_every_level_with_its_cursor() {
        let mut x = ctx(&["A"], "A").await;
        x.app.focus_sidebar = false;
        x.app.artists = (0..5).map(artist).collect();
        let row = my_music_row(MyMusicEntry::Artists);
        select(&mut x, row).await;
        select(&mut x, 3).await;
        x.app.albums = (0..4).map(album).collect();
        select(&mut x, 2).await;
        assert_eq!(x.app.main_view, MainView::Library(LibraryView::Tracks { album_id: Some("2".into()) }));

        let albums = LibraryView::Albums { artist_id: Some("3".into()) };
        for (view, selected) in [
            (MainView::Library(albums), 2),
            (MainView::Library(LibraryView::Artists), 3),
            (MainView::MyMusic, row),
        ] {
            navigate_back(&mut x.app);
            assert_eq!((&x.app.main_view, x.app.main_selected), (&view, selected));
        }
        assert!(!x.app.focus_sidebar);
        navigate_back(&mut x.app);
        assert!(x.app.focus_sidebar, "top of the section");
    }

    #[tokio::test]
    async fn back_from_a_search_result_retraces_to_the_results() {
        let mut x = ctx(&["A"], "A").await;
        x.app.focus_sidebar = false;
        x.app.main_view = MainView::Search;
        x.app.search_results = (0..3).map(|i| SearchResultItem::Artist(artist(i))).collect();
        select(&mut x, 1).await;
        x.app.albums = vec![album(0)];
        select(&mut x, 0).await;
        navigate_back(&mut x.app);
        assert!(matches!(x.app.main_view, MainView::Library(LibraryView::Albums { .. })));
        navigate_back(&mut x.app);
        assert_eq!((&x.app.main_view, x.app.main_selected), (&MainView::Search, 1));
    }

    // Regression: leaving a search drill-down through the sidebar kept the slot, and a later Back
    // elsewhere jumped to Search.
    #[tokio::test]
    async fn a_sidebar_jump_forgets_where_back_led() {
        let mut x = ctx(&["A"], "A").await;
        x.app.main_view = MainView::Search;
        x.app.search_results = vec![SearchResultItem::Artist(artist(0))];
        select(&mut x, 0).await;
        x.app.sidebar_selected = 0; // My Music
        activate_sidebar_item(&mut x.app, &x.client, &x.tx).await;
        let row = my_music_row(MyMusicEntry::Albums);
        select(&mut x, row).await;
        navigate_back(&mut x.app);
        assert_eq!(x.app.main_view, MainView::MyMusic);
    }

    #[tokio::test]
    async fn back_from_an_in_app_search_result_returns_to_the_results() {
        let mut x = ctx(&["A"], "A").await;
        x.app.focus_sidebar = false;
        x.app.main_view = MainView::Apps;
        let mut search = folder("New Search");
        search.item_type = "search".into();
        x.app.app_items = vec![folder("Home"), search];
        select(&mut x, 1).await;
        x.app.app_search_input_active = false;
        x.app.app_search_results = vec![folder("one"), folder("two")];
        select(&mut x, 1).await;
        assert_eq!(x.app.main_view, MainView::Apps);

        navigate_back(&mut x.app);
        assert!(matches!(x.app.main_view, MainView::AppSearch { .. }));
        assert_eq!(names(&x.app.app_search_results), ["one", "two"]);
        assert_eq!(x.app.main_selected, 1);
        navigate_back(&mut x.app);
        assert_eq!((&x.app.main_view, x.app.main_selected), (&MainView::Apps, 1));
        assert_eq!(names(&x.app.app_items), ["Home", "New Search"]);
    }

    // Regression: any reply arriving with an empty nav stack counted as the top-level list. A
    // reconnect replaced the open submenu, and a search result's contents became the "services" that
    // later searches ran against.
    #[tokio::test]
    async fn top_level_lists_and_submenus_stay_apart() {
        let mut x = ctx(&["A"], "A").await;
        x.app.main_view = MainView::Radio;
        for reply in [
            AppMsg::RadioServicesLoaded(vec![folder("TuneIn"), folder("Local")]),
            AppMsg::AppServicesLoaded(vec![folder("Spotty")]),
        ] {
            crate::handle_msg(&mut x.app, reply, &x.client, &x.tx).await;
        }
        assert_eq!(names(&x.app.radio_items), ["TuneIn", "Local"]);

        // Inside a submenu, a reconnect refreshes the services only.
        select(&mut x, 0).await;
        x.app.radio_items = vec![folder("Jazz")];
        let reload = AppMsg::RadioServicesLoaded(vec![folder("TuneIn")]);
        crate::handle_msg(&mut x.app, reload, &x.client, &x.tx).await;
        assert_eq!(names(&x.app.radio_items), ["Jazz"]);
        assert_eq!(names(&x.app.radio_services), ["TuneIn"]);

        // An app opened from a search result has an empty nav stack too.
        jump_to(&mut x.app, MainView::Search);
        x.app.search_results = vec![SearchResultItem::AppItem(folder("Album"))];
        select(&mut x, 0).await;
        let tracks = AppMsg::AppItemsLoaded(vec![folder("track")]);
        crate::handle_msg(&mut x.app, tracks, &x.client, &x.tx).await;
        let reload = AppMsg::AppServicesLoaded(vec![folder("Spotty")]);
        crate::handle_msg(&mut x.app, reload, &x.client, &x.tx).await;
        assert_eq!(names(&x.app.app_items), ["track"]);
        assert_eq!(names(&x.app.app_services), ["Spotty"]);
    }

    /// The reply to the newest request for `kind`, as its background task would send it.
    fn reply_to(x: &Ctx, kind: ListKind, list: AppMsg) -> AppMsg {
        AppMsg::List { kind, id: x.app.pending_loads[&kind], reply: Some(Box::new(list)) }
    }

    async fn receive(x: &mut Ctx, msg: AppMsg) {
        crate::handle_msg(&mut x.app, msg, &x.client, &x.tx).await;
    }

    // Regression: replies weren't tied to what was asked for, so the last one to arrive won and a
    // screen could list another album's tracks.
    #[tokio::test]
    async fn a_late_reply_does_not_replace_the_list_on_screen() {
        let track = |t: &str| serde_json::from_value::<Track>(json!({"id": 1, "title": t})).unwrap();
        let mut x = ctx(&["A"], "A").await;
        x.app.focus_sidebar = false;
        x.app.main_view = MainView::Library(LibraryView::Albums { artist_id: None });
        x.app.albums = vec![album(0), album(1)];

        select(&mut x, 0).await;
        let late = reply_to(&x, ListKind::Tracks, AppMsg::TracksLoaded(vec![track("from album 0")]));
        navigate_back(&mut x.app);
        select(&mut x, 1).await;
        let wanted = reply_to(&x, ListKind::Tracks, AppMsg::TracksLoaded(vec![track("from album 1")]));
        receive(&mut x, wanted).await;
        receive(&mut x, late).await;
        assert_eq!(x.app.tracks[0].title, "from album 1");
    }

    #[tokio::test]
    async fn a_submenu_reply_after_back_is_ignored() {
        let mut x = ctx(&["A"], "A").await;
        x.app.focus_sidebar = false;
        x.app.main_view = MainView::Radio;
        x.app.radio_items = vec![folder("TuneIn"), folder("Local")];
        select(&mut x, 1).await;
        assert!(x.app.is_loading());
        let late = reply_to(&x, ListKind::Radio, AppMsg::RadioItemsLoaded(vec![folder("station")]));
        navigate_back(&mut x.app);
        receive(&mut x, late).await;
        assert_eq!(names(&x.app.radio_items), ["TuneIn", "Local"]);
        assert!(!x.app.is_loading());
    }

    // Regression: several replies reset the cursor in whatever view was open when they arrived.
    #[tokio::test]
    async fn a_reply_for_another_view_leaves_the_cursor_alone() {
        let mut x = ctx(&["A"], "A").await;
        for (kind, list) in [
            (ListKind::Favourites, AppMsg::FavItemsLoaded(vec![])),
            (ListKind::Folder, AppMsg::FolderItemsLoaded(vec![])),
            (ListKind::Search, AppMsg::SearchResultsLoaded(vec![])),
            (ListKind::AppSearch, AppMsg::AppSearchResultsLoaded(vec![])),
        ] {
            x.app.begin_load(kind);
            jump_to(&mut x.app, MainView::Queue);
            x.app.main_selected = 7;
            let reply = reply_to(&x, kind, list);
            receive(&mut x, reply).await;
            assert_eq!(x.app.main_selected, 7, "{kind:?}");
        }
    }

    // Regression: failed requests were dropped silently, leaving "Loading..." up or the previous
    // artist's albums on screen.
    #[tokio::test]
    async fn a_failed_load_ends_with_a_message() {
        let mut x = ctx(&["A"], "A").await;
        let (tx, mut rx) = mpsc::channel(8);
        x.tx = tx;
        x.client = Arc::new(LmsClient::new("http://127.0.0.1:1/jsonrpc.js".into(), None));
        x.app.main_view = MainView::Library(LibraryView::Artists);
        x.app.artists = vec![artist(1)];
        x.app.albums = vec![album(9)]; // left over from another artist
        select(&mut x, 0).await;
        assert!(x.app.albums.is_empty() && x.app.is_loading());

        let reply = rx.recv().await.unwrap();
        receive(&mut x, reply).await;
        assert!(!x.app.is_loading());
        let msg = x.app.status_message.as_ref().unwrap();
        assert!(msg.is_error && msg.text == "Couldn't load the list");
    }

    // Regression: these keys acted on the view behind Big Art Mode, using the queue's cursor row.
    #[tokio::test]
    async fn big_art_mode_keys_leave_the_hidden_view_alone() {
        let (vol, _vol_rx) = mpsc::channel(8);
        let mut x = ctx(&["A", "B"], "A").await;
        x.app.focus_sidebar = false;
        x.app.main_view = MainView::Library(LibraryView::Artists);
        x.app.artists = (0..50).map(artist).collect();
        x.app.main_selected = 4;
        macro_rules! press {
            ($a:expr) => {
                handle_action(&mut x.app, $a, &x.client, &x.tx, &vol).await
            };
        }
        press!(Action::ToggleFullArtMode);
        x.app.main_selected = 38; // moved down the queue
        press!(Action::AddToQueue);
        press!(Action::OpenLocalFilter);
        press!(Action::FocusMain);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(x.lms.calls(), Vec::<serde_json::Value>::new());
        assert!(x.app.local_filter.is_none() && x.app.full_art_mode);

        // Back leaves the mode, and the view behind is as it was.
        press!(Action::Back);
        assert!(!x.app.full_art_mode);
        assert_eq!(x.app.main_view, MainView::Library(LibraryView::Artists));
        assert_eq!(x.app.main_selected, 4);

        // A section key leaves it too, and goes there.
        press!(Action::ToggleFullArtMode);
        press!(Action::NavToSidebar(0));
        assert!(!x.app.full_art_mode);
        assert_eq!(x.app.main_view, MainView::MyMusic);
    }

    #[tokio::test]
    async fn big_art_mode_volume_is_the_active_players() {
        let (vol, _vol_rx) = mpsc::channel(8);
        let mut x = ctx(&["A", "B"], "A").await;
        x.app.player_volumes = [("A".to_string(), 40), ("B".to_string(), 40)].into();
        x.app.main_view = MainView::Players;
        enter_full_art(&mut x.app);
        x.app.main_selected = 1; // a queue row, not player B
        handle_action(&mut x.app, Action::VolumeUp, &x.client, &x.tx, &vol).await;
        assert_eq!(x.app.player_volumes["B"], 40);
    }

    // Regression: each player was toggled on its own, so with one of them muted, "mute all"
    // swapped who could be heard.
    #[tokio::test]
    async fn mute_all_moves_every_player_the_same_way() {
        let (vol, _vol_rx) = mpsc::channel(8);
        let mut x = ctx(&["A", "B"], "A").await;
        x.app.player_volumes = [("A".to_string(), 40), ("B".to_string(), 0)].into();
        x.app.muted_volumes.insert("B".into(), 30);
        toggle_mute_all(&mut x.app, &vol);
        assert_eq!((x.app.player_volumes["A"], x.app.player_volumes["B"]), (0, 0));
        toggle_mute_all(&mut x.app, &vol);
        assert_eq!((x.app.player_volumes["A"], x.app.player_volumes["B"]), (40, 30));
    }

    // Regression: playlists were read from the server's search reply, which never has any.
    #[tokio::test]
    async fn search_finds_playlists() {
        let lms = MockLms::start_with(|params| match params[1][0].as_str() {
            Some("search") => json!({"tracks_loop": [{"track_id": 5, "track": "Jazz 1"}]}),
            Some("playlists") => json!({"playlists_loop": [
                {"id": 1, "playlist": "Evening Jazz"}, {"id": 2, "playlist": "Rock"},
            ]}),
            _ => json!({}),
        })
        .await;
        let client = LmsClient::new(lms.url(), None);
        let (_, _, tracks, playlists) = client.search_library("jazz").await.unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(playlists.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Evening Jazz"]);
    }

    fn browse_item(v: serde_json::Value) -> crate::api::RadioItem {
        let text = |k: &str| v[k].as_str().map(String::from);
        crate::api::RadioItem {
            name: text("name").unwrap(),
            item_type: text("type").unwrap(),
            url: text("url"),
            cmd: Some("app".into()),
            item_id: text("id"),
            artwork_url: None,
            has_items: v["hasitems"] == 1,
            is_audio: v["isaudio"] == 1,
        }
    }

    // Regression: a menu entry's browse address was taken for a stream and put in the queue, one by
    // one with `a` and all at once with "Add folder".
    #[tokio::test]
    async fn menu_links_are_not_queued() {
        let mut x = ctx(&["A"], "A").await;
        x.app.queue = queue_of(&[1]);
        x.app.main_view = MainView::Radio;
        x.app.radio_items = vec![
            browse_item(json!({"name": "Jazz", "type": "link", "url": "http://menu", "hasitems": 1})),
            browse_item(json!({"name": "FM", "type": "audio", "url": "http://fm", "isaudio": 1})),
        ];
        handle_add_to_queue(&mut x.app, &x.client, &x.tx).await;
        handle_add_parent_to_queue(&mut x.app, &x.client, &x.tx).await;
        let calls = x.lms.wait_for_calls(1).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(x.lms.calls(), calls);
        assert!(calls[0].to_string().contains("http://fm"), "{calls:?}");
    }

    // Regression: Enter on a track from an app opened it as a menu, and `a` ignored it.
    #[tokio::test]
    async fn app_tracks_in_search_results_play_and_queue() {
        let mut x = ctx(&["A"], "A").await;
        x.app.queue = queue_of(&[1]);
        x.app.main_view = MainView::Search;
        let song = json!({"name": "Song", "type": "audio", "url": "app://1", "isaudio": 1, "hasitems": 1});
        x.app.search_results = vec![SearchResultItem::AppItem(browse_item(song))];
        assert!(utils::is_main_item_playable(&x.app));
        handle_main_select(&mut x.app, &x.client, &x.tx).await;
        x.lms.wait_for_calls(1).await;
        handle_add_to_queue(&mut x.app, &x.client, &x.tx).await;
        x.lms.wait_for_calls(2).await;
        handle_insert_next(&mut x.app, &x.client, &x.tx).await;
        let calls = x.lms.wait_for_calls(3).await;
        assert_eq!(x.app.main_view, MainView::Search);
        let actions: Vec<_> = calls.iter().map(|c| (&c[1][1], &c[1][2])).collect();
        let url = json!("app://1");
        assert_eq!(actions, [(&json!("play"), &url), (&json!("add"), &url), (&json!("insert"), &url)]);
    }

    impl Ctx {
        /// The cell where `text` is drawn.
        fn locate(&self, text: &str) -> (u16, u16) {
            find(&render(&self.app, Rect::new(0, 0, 120, 50)), text).expect(text)
        }

        async fn click(&mut self, (column, row): (u16, u16), last: &mut Option<(Instant, u16)>) {
            let (vol, _vol_rx) = mpsc::channel(8);
            let area = Rect::new(0, 0, 120, 50);
            let kind = MouseEventKind::Down(MouseButton::Left);
            let click = MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE };
            let (side, main) = (ListState::default(), ListState::default());
            handle_mouse_event(
                &mut self.app, click, &self.client, &self.tx, &vol, area, &side, &main, last, &mut self.cfg,
            )
            .await;
        }
    }

    // Regression: clicks in an app's search ignored the input box above the results and the height
    // of a row, so they landed on a result further down.
    #[tokio::test]
    async fn app_search_clicks_hit_the_row_under_the_mouse() {
        let mut x = ctx(&["A"], "A").await;
        x.app.main_view = MainView::AppSearch { cmd: "app".into(), item_id: None };
        x.app.app_search_results = (0..5)
            .map(|i| browse_item(json!({"name": format!("song{i}"), "type": "audio", "url": "u", "isaudio": 1})))
            .collect();
        x.app.app_search_input_active = true;
        let song2 = x.locate("song2");
        x.click(song2, &mut None).await;
        assert_eq!(x.app.main_selected, 2);
        assert!(x.app.context_menu.take().is_some() && !x.app.app_search_input_active);
    }

    // Regression: the menu opened by the first click swallowed the second one.
    #[tokio::test]
    async fn double_click_plays_a_track() {
        let mut x = ctx(&["A"], "A").await;
        x.app.main_view = MainView::Radio;
        x.app.radio_items =
            vec![browse_item(json!({"name": "Jazz FM", "type": "audio", "url": "http://fm", "isaudio": 1}))];
        let (mut last, station) = (None, x.locate("Jazz FM"));
        x.click(station, &mut last).await;
        assert!(x.app.context_menu.is_some());
        x.click(station, &mut last).await;
        assert!(x.app.context_menu.is_none());
        let calls = x.lms.wait_for_calls(1).await;
        assert!(calls[0].to_string().contains("http://fm"), "{calls:?}");
    }

    // Regression: nothing was shown when the server couldn't be reached, as if the key did nothing.
    #[tokio::test]
    async fn a_failed_action_says_so() {
        let mut x = ctx(&["A"], "A").await;
        let dead = Arc::new(LmsClient::new("http://127.0.0.1:9/jsonrpc.js".into(), None));
        x.app.main_view = MainView::Radio;
        x.app.radio_items =
            vec![browse_item(json!({"name": "FM", "type": "audio", "url": "http://fm", "isaudio": 1}))];
        handle_replace_queue(&mut x.app, &dead, &x.tx).await;
        let msg = tokio::time::timeout(Duration::from_secs(5), x._rx.recv()).await.unwrap();
        assert!(matches!(&msg, Some(AppMsg::Error(m)) if m.starts_with("That didn't work")));
    }

    async fn next_error(x: &mut Ctx) -> String {
        let msg = tokio::time::timeout(Duration::from_secs(5), x._rx.recv()).await.unwrap();
        let Some(AppMsg::Error(text)) = msg else { panic!("not an error") };
        text
    }

    // Regression: playback commands dropped their errors, so a failed one looked like a dead key.
    #[tokio::test]
    async fn failed_playback_commands_say_so() {
        for action in [Action::PlayPause, Action::Next, Action::Prev, Action::Stop, Action::SeekForward] {
            let name = format!("{action:?}");
            let mut x = ctx(&["A"], "A").await;
            x.app.now_playing = Some(song(200.0));
            x.client = Arc::new(LmsClient::new("http://127.0.0.1:9/jsonrpc.js".into(), None));
            act(&mut x, action).await;
            assert!(next_error(&mut x).await.starts_with("That didn't work"), "{name}");
        }
    }

    async fn act(x: &mut Ctx, action: Action) {
        let (vol, _vol_rx) = mpsc::channel(8);
        handle_action(&mut x.app, action, &x.client, &x.tx, &vol).await;
    }

    fn song(duration: f64) -> crate::api::NowPlaying {
        crate::api::NowPlaying {
            track_id: Some("7".into()),
            title: "Song".into(),
            artist: String::new(),
            album: String::new(),
            year: None,
            duration,
            elapsed: 5.0,
            volume: 40,
            is_playing: true,
            shuffle: 0,
            repeat: 0,
            artwork_url: None,
            playlist_cur_index: Some(0),
            playlist_tracks: Some(1),
            playlist_timestamp: 1.0,
            sleep_in: None,
        }
    }

    #[tokio::test]
    async fn seek_keys_move_within_the_track() {
        let mut x = ctx(&["A"], "A").await;
        x.app.now_playing = Some(song(200.0));
        act(&mut x, Action::SeekForward).await;
        assert_eq!(x.app.now_playing.as_ref().unwrap().elapsed, 15.0);
        x.lms.wait_for_calls(1).await;
        act(&mut x, Action::SeekBack).await;
        act(&mut x, Action::SeekBack).await;
        assert_eq!(x.app.now_playing.as_ref().unwrap().elapsed, 0.0);
        let calls = x.lms.wait_for_calls(3).await;
        let (fwd, back) = (json!(["A", ["time", "+10"]]), json!(["A", ["time", "-10"]]));
        assert_eq!(calls, [fwd, back.clone(), back]);
    }

    // The server answers any seek in a stream without a length by restarting the stream.
    #[tokio::test]
    async fn seek_keys_leave_a_live_stream_alone() {
        let mut x = ctx(&["A"], "A").await;
        x.app.now_playing = Some(song(0.0));
        act(&mut x, Action::SeekForward).await;
        assert!(x.app.status_message.as_ref().unwrap().is_error);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(x.lms.calls().is_empty());
    }

    // Regression: with a single player the sync dialog opened with nothing in it.
    #[tokio::test]
    async fn a_lone_player_has_nothing_to_sync_with() {
        let mut x = ctx(&["A"], "A").await;
        open_sync_modal(&mut x.app, &x.tx, 0);
        assert!(x.app.sync_modal.is_none() && x.app.status_message.is_some());
    }

    #[tokio::test]
    async fn the_help_key_works_everywhere() {
        let mut x = ctx(&["A"], "A").await;
        enter_full_art(&mut x.app);
        act(&mut x, Action::OpenHelp).await;
        assert!(!x.app.full_art_mode && x.app.main_view == MainView::Help);
        let help = &x.app.sidebar_items[x.app.sidebar_selected];
        assert!(matches!(help, SidebarItem::Help));
    }

    // Regression: PgUp/PgDn always moved 10 rows, past unseen ones on a short terminal.
    #[tokio::test]
    async fn page_keys_move_by_what_is_on_screen() {
        let mut x = ctx(&["A"], "A").await;
        x.app.main_view = MainView::Library(LibraryView::Artists);
        x.app.focus_sidebar = false;
        x.app.artists = (0..100).map(artist).collect();
        for height in [24, 60] {
            x.app.main_selected = 0;
            let frame = render(&x.app, Rect::new(0, 0, 100, height));
            let screen: String = frame.content.iter().map(|cell| cell.symbol()).collect();
            let shown = (0..100).filter(|i| screen.contains(&format!("artist{i} "))).count();
            assert!(shown > 1);
            act(&mut x, Action::PageDown).await;
            assert_eq!(x.app.main_selected, shown - 1, "height {height}");
            act(&mut x, Action::PageUp).await;
            assert_eq!(x.app.main_selected, 0);
        }
    }

    fn press(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn tracks(v: serde_json::Value) -> Vec<Track> {
        let mut list: Vec<Track> = serde_json::from_value(v).unwrap();
        utils::number_positions(&mut list);
        list
    }

    fn ids(list: &[Track]) -> Vec<String> {
        list.iter().map(|t| utils::extract_id(t.id.as_ref())).collect()
    }

    // Each move's positions assume the ones before it, so they must arrive in order; and a queue
    // fetched halfway must not undo on screen what the user just did.
    #[tokio::test]
    async fn queue_moves_reach_the_server_in_order() {
        let mut x = ctx(&["A"], "A").await;
        x.app.main_view = MainView::Queue;
        x.app.focus_sidebar = false;
        x.app.now_playing = Some(song(200.0));
        x.app.queue = tracks(json!([{"id": 1, "title": "a"}, {"id": 2, "title": "b"}, {"id": 3, "title": "c"}]));
        act(&mut x, Action::MoveUp).await; // already at the top
        x.lms.hold(true);
        act(&mut x, Action::MoveDown).await;
        act(&mut x, Action::MoveDown).await;
        act(&mut x, Action::MoveDown).await; // already at the bottom
        assert_eq!((ids(&x.app.queue), x.app.main_selected), (vec!["2".into(), "3".into(), "1".into()], 2));
        assert_eq!(x.app.now_playing.as_ref().unwrap().playlist_cur_index, Some(2));

        let stale = tracks(json!([{"id": 1, "title": "a"}, {"id": 2, "title": "b"}]));
        receive(&mut x, AppMsg::QueueLoaded("A".into(), stale)).await;
        assert_eq!(ids(&x.app.queue), ["2", "3", "1"]);

        x.lms.hold(false);
        let calls = x.lms.wait_for_calls(3).await;
        assert_eq!(calls[0], json!(["A", ["playlist", "move", 0, 1]]));
        assert_eq!(calls[1], json!(["A", ["playlist", "move", 1, 2]]));
        assert_eq!(calls[2][1][0], "status", "ends by asking for the real queue");
        let msg = tokio::time::timeout(Duration::from_secs(5), x._rx.recv()).await.unwrap().unwrap();
        assert!(matches!(msg, AppMsg::QueueLoaded(..)));
        receive(&mut x, msg).await;
        assert!(x.app.queue.is_empty(), "the server's answer counts again");
    }

    #[tokio::test]
    async fn a_filtered_queue_is_not_reordered() {
        let mut x = ctx(&["A"], "A").await;
        x.app.main_view = MainView::Queue;
        x.app.focus_sidebar = false;
        x.app.queue = tracks(json!([{"id": 1, "title": "a"}, {"id": 2, "title": "b"}]));
        filter::open(&mut x.app);
        act(&mut x, Action::MoveDown).await;
        assert_eq!(ids(&x.app.queue), ["1", "2"]);
        assert!(x.app.status_message.is_some());
    }

    async fn save_as(x: &mut Ctx, name: &str, replace: bool) -> AppMsg {
        x.app.save_queue = Some(SaveQueue { name: name.into(), cursor: 0, replace });
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        handle_save_queue_key(&mut x.app, enter, &x.client, &x.tx);
        assert!(x.app.save_queue.is_none());
        loop {
            let msg = tokio::time::timeout(Duration::from_secs(5), x._rx.recv()).await.unwrap().unwrap();
            if !matches!(msg, AppMsg::PlaylistsLoaded(_)) {
                return msg;
            }
        }
    }

    // The server replaces a playlist of the same name without a word.
    #[tokio::test]
    async fn saving_the_queue_asks_before_replacing_a_playlist() {
        let mut x = ctx(&["A"], "A").await;
        x.lms = MockLms::start_with(|params| match params[1][0].as_str() {
            Some("playlists") => json!({"playlists_loop": [{"id": 1, "playlist": "AC DC"}]}),
            _ => json!({}),
        })
        .await;
        x.client = Arc::new(LmsClient::new(x.lms.url(), None));
        let saves = |x: &Ctx| x.lms.calls().iter().filter(|c| c[1][1] == "save").count();

        // "/" can't be in a file name: this is the same playlist to the server.
        let msg = save_as(&mut x, "ac/dc", false).await;
        assert!(matches!(&msg, AppMsg::SaveQueueExists(n) if n == "ac/dc"));
        assert_eq!(saves(&x), 0);
        receive(&mut x, msg).await;
        assert!(x.app.save_queue.as_ref().unwrap().replace);
        let screen = render(&x.app, Rect::new(0, 0, 80, 24));
        assert!(find(&screen, "Enter replaces it").is_some());
        // Another name is a new question.
        handle_save_queue_key(&mut x.app, press('!'), &x.client, &x.tx);
        assert!(!x.app.save_queue.as_ref().unwrap().replace);

        assert!(matches!(save_as(&mut x, "ac/dc", true).await, AppMsg::StatusMsg(_)));
        assert!(x.lms.calls().contains(&json!(["A", ["playlist", "save", "ac/dc", "silent:1"]])));
        // Not in the server's list afterwards: it was not saved.
        assert!(matches!(save_as(&mut x, "New", false).await, AppMsg::Error(_)));
    }

    // Back only knew the view, so it showed the songs of whichever album was opened last.
    #[tokio::test]
    async fn back_from_another_album_returns_to_the_first_ones_songs() {
        let mut x = ctx(&["A"], "A").await;
        x.app.focus_sidebar = false;
        x.app.main_view = MainView::Library(LibraryView::Tracks { album_id: Some("10".into()) });
        x.app.tracks = tracks(json!([
            {"id": 1, "title": "a", "album_id": "10", "artist_id": "5"},
            {"id": 2, "title": "b", "album_id": "10", "artist_id": "5"},
        ]));
        x.app.main_selected = 1;
        act(&mut x, Action::OpenAlbum).await; // already there
        assert!(x.app.history.is_empty());
        act(&mut x, Action::OpenArtist).await;
        assert_eq!(x.app.main_view, MainView::Library(LibraryView::Albums { artist_id: Some("5".into()) }));
        let reply = reply_to(&x, ListKind::Albums, AppMsg::AlbumsLoaded(vec![album(11)]));
        receive(&mut x, reply).await;
        select(&mut x, 0).await;
        let late = reply_to(&x, ListKind::Tracks, AppMsg::TracksLoaded(tracks(json!([{"id": 9, "title": "z"}]))));
        navigate_back(&mut x.app);
        assert_eq!(x.app.albums.len(), 1);
        navigate_back(&mut x.app);
        receive(&mut x, late).await;
        assert_eq!((ids(&x.app.tracks), x.app.main_selected), (vec!["1".into(), "2".into()], 1));
    }

    #[tokio::test]
    async fn go_to_album_follows_the_playing_song_when_none_is_selected() {
        let mut x = ctx(&["A"], "A").await;
        x.app.now_playing = Some(song(200.0));
        x.app.queue = tracks(json!([{"id": 7, "title": "a", "album_id": 10}]));
        act(&mut x, Action::OpenArtist).await;
        assert!(x.app.status_message.is_some() && x.app.main_view == MainView::MyMusic);
        enter_full_art(&mut x.app);
        act(&mut x, Action::OpenAlbum).await;
        assert!(!x.app.full_art_mode && !x.app.focus_sidebar);
        assert_eq!(x.app.main_view, MainView::Library(LibraryView::Tracks { album_id: Some("10".into()) }));
    }

    // A stream has no library ids, so its artist and album are looked up by name.
    #[tokio::test]
    async fn a_streams_artist_and_album_are_found_by_name() {
        let mut x = ctx(&["A"], "A").await;
        x.lms = MockLms::start_with(|params| match params[1][0].as_str() {
            Some("albums") => json!({"albums_loop": [
                {"id": 20, "album": "Laundry Service", "artist": "Shakira"},
                {"id": 21, "album": "Laundry Service", "artist": "Somebody"},
            ]}),
            _ => json!({}),
        })
        .await;
        x.client = Arc::new(LmsClient::new(x.lms.url(), None));
        x.app.main_view = MainView::Queue;
        x.app.focus_sidebar = false;
        x.app.artists = serde_json::from_value(json!([{"id": 5, "artist": "Shakira"}])).unwrap();
        x.app.queue = tracks(json!([{"id": -9, "title": "an earlier song", "artist": "Pink"}]));
        let mut np = song(0.0);
        (np.artist, np.album) = ("SHAKIRA, BURNA BOY".into(), "laundry service".into());
        x.app.now_playing = Some(np);
        act(&mut x, Action::OpenArtist).await;
        assert_eq!(x.app.main_view, MainView::Library(LibraryView::Albums { artist_id: Some("5".into()) }));

        navigate_back(&mut x.app);
        x.app.now_playing.as_mut().unwrap().artist = "Shakira".into();
        act(&mut x, Action::OpenAlbum).await;
        let found = loop {
            let msg = tokio::time::timeout(Duration::from_secs(5), x._rx.recv()).await.unwrap().unwrap();
            if matches!(msg, AppMsg::AlbumFound(..)) {
                break msg;
            }
        };
        receive(&mut x, found).await;
        assert_eq!(x.app.main_view, MainView::Library(LibraryView::Tracks { album_id: Some("20".into()) }));

        // An answer that comes after the user has left is dropped.
        x.app.main_view = MainView::Help;
        receive(&mut x, AppMsg::AlbumFound(MainView::Queue, Some("20".into()))).await;
        assert_eq!(x.app.main_view, MainView::Help);
    }

    #[tokio::test]
    async fn folder_songs_know_their_artist_and_album() {
        let mut x = ctx(&["A"], "A").await;
        x.lms = MockLms::start_with(|params| match params[1][0].as_str() {
            Some("musicfolder") => json!({"folder_loop": [
                {"id": 3, "filename": "Sub", "type": "folder"},
                {"id": 7, "filename": "x.mp3", "type": "track"}, {"id": 8, "filename": "y.mp3", "type": "track"},
            ]}),
            Some("titles") => json!({"titles_loop": [
                {"id": 7, "title": "X", "artist": "Ann", "album": "Disc", "album_id": "20", "artist_id": "5"},
            ]}),
            _ => json!({}),
        })
        .await;
        x.client = Arc::new(LmsClient::new(x.lms.url(), None));
        x.app.folder_items = x.client.browse_music_folder(None).await.unwrap();
        assert!(x.lms.calls()[1].to_string().contains("track_id:7,8"));
        x.app.main_view = MainView::Library(LibraryView::Folder { folder_id: None });
        x.app.focus_sidebar = false;
        assert!(find(&render(&x.app, Rect::new(0, 0, 100, 40)), "Ann — Disc").is_some());
        x.app.main_selected = 1;
        act(&mut x, Action::Select).await;
        choose(&mut x, MenuAction::OpenAlbum).await;
        assert_eq!(x.app.main_view, MainView::Library(LibraryView::Tracks { album_id: Some("20".into()) }));
    }

    #[tokio::test]
    async fn playlists_show_how_many_songs_they_have() {
        let mut x = ctx(&["A"], "A").await;
        x.lms = MockLms::start_with(|_| json!({"count": 101})).await;
        x.client = Arc::new(LmsClient::new(x.lms.url(), None));
        x.app.main_view = MainView::Library(LibraryView::Playlists);
        x.app.playlists = vec![crate::api::Playlist { id: json!(4), name: "Mix".into() }];
        let mut pending = Default::default();
        for _ in 0..2 {
            background::resolve_playlist_count(&x.app, 0, &mut pending, &x.client, &x.tx);
        }
        let Some(AppMsg::PlaylistCounted(id, count)) = x._rx.recv().await else { panic!() };
        assert_eq!((x.lms.calls().len(), count), (1, Some(101)));
        x.app.playlist_track_counts.insert(id, count);
        assert!(find(&render(&x.app, Rect::new(0, 0, 100, 40)), "101 songs").is_some());
    }

    #[tokio::test]
    async fn letters_jump_to_where_the_server_sorts_a_name() {
        let mut x = ctx(&["A"], "A").await;
        x.app.main_view = MainView::Library(LibraryView::Artists);
        x.app.focus_sidebar = false;
        x.app.artists = serde_json::from_value(json!([
            {"id": 1, "artist": "ABBA", "textkey": "A"}, {"id": 2, "artist": "The Beatles", "textkey": "B"},
            {"id": 3, "artist": "Blur", "textkey": "B"}, {"id": 4, "artist": "Щурците", "textkey": "Щ"},
        ]))
        .unwrap();
        for (letter, row) in [('b', 1), ('b', 2), ('b', 1), ('щ', 3), ('A', 0), ('t', 0)] {
            act(&mut x, Action::JumpToLetter).await;
            assert!(x.app.letter_jump);
            handle_letter_jump_key(&mut x.app, press(letter), &x.tx);
            assert_eq!((x.app.main_selected, x.app.letter_jump), (row, false), "{letter}");
        }
        assert!(x.app.status_message.is_some(), "nothing under t");
    }

    async fn choose(x: &mut Ctx, action: MenuAction) {
        let menu = x.app.context_menu.as_mut().unwrap();
        menu.selected = menu.options.iter().position(|(a, _)| *a == action).expect("in the menu");
        execute_context_menu_action(&mut x.app, &x.client, &x.tx).await;
    }

    #[tokio::test]
    async fn the_action_menu_names_the_song_and_leads_to_its_artist() {
        let mut x = ctx(&["A"], "A").await;
        x.app.focus_sidebar = false;
        x.app.main_view = MainView::Library(LibraryView::Tracks { album_id: None });
        x.app.tracks = tracks(json!([{"id": 1, "title": "Naima", "album_id": "10", "artist_id": "5"}]));
        act(&mut x, Action::Select).await;
        assert!(find(&render(&x.app, Rect::new(0, 0, 80, 24)), "Cancel").is_some());
        assert_eq!(x.app.context_menu.as_ref().unwrap().title, "Naima");
        choose(&mut x, MenuAction::OpenArtist).await;
        assert_eq!(x.app.main_view, MainView::Library(LibraryView::Albums { artist_id: Some("5".into()) }));

        // Inside the album there is no "go to album", but its own entries are there.
        x.app.main_view = MainView::Library(LibraryView::Tracks { album_id: Some("10".into()) });
        act(&mut x, Action::Select).await;
        let options = &x.app.context_menu.as_ref().unwrap().options;
        assert!(!options.iter().any(|(a, _)| *a == MenuAction::OpenAlbum));
        assert!(options.iter().any(|(a, _)| *a == MenuAction::AppendParent));
        assert_eq!(options.last().unwrap().0, MenuAction::Cancel);
    }

    #[tokio::test]
    async fn the_sleep_timer_is_set_and_cancelled() {
        let mut x = ctx(&["A"], "A").await;
        act(&mut x, Action::SleepTimer).await;
        choose(&mut x, MenuAction::Sleep(30)).await;
        x.lms.wait_for_calls(1).await;
        let mut np = song(200.0);
        np.sleep_in = Some(1790.0);
        x.app.now_playing = Some(np);
        assert!(find(&render(&x.app, Rect::new(0, 0, 100, 40)), "sleep 30m").is_some());
        act(&mut x, Action::SleepTimer).await;
        choose(&mut x, MenuAction::Sleep(0)).await;
        let calls = x.lms.wait_for_calls(2).await;
        assert_eq!(calls, [json!(["A", ["sleep", 1800]]), json!(["A", ["sleep", 0]])]);
    }

    fn queue_of(ids: &[i64]) -> Vec<Track> {
        let mut q: Vec<Track> = ids
            .iter()
            .map(|id| serde_json::from_value(json!({"id": id, "title": format!("t{id}")})).unwrap())
            .collect();
        utils::number_positions(&mut q);
        q
    }

    // Regression: the dialog remembered a row number, so when the queue changed under it, it
    // removed whichever song had moved into that row.
    #[tokio::test]
    async fn remove_dialog_follows_its_song_when_the_queue_reloads() {
        let mut x = ctx(&["A"], "A").await;
        x.app.queue = queue_of(&[1, 2, 3, 2]);
        x.app.confirm_delete_queue_item = Some(3);
        replace_queue(&mut x.app, queue_of(&[2, 3, 2]), &x.tx);
        assert_eq!(x.app.confirm_delete_queue_item, Some(2));
        let yes = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);
        handle_confirm_delete_queue_item_key(&mut x.app, yes, &x.client, &x.tx).await;
        assert_eq!(x.lms.wait_for_calls(1).await, [json!(["A", ["playlist", "delete", 2]])]);

        x.app.confirm_delete_queue_item = Some(0);
        replace_queue(&mut x.app, queue_of(&[3]), &x.tx);
        assert_eq!(x.app.confirm_delete_queue_item, None);
    }

    // Regression: the filtered subset was saved as the parent list, and the filter stayed active one
    // level down, so Back showed the parent under the child's title and then lost items.
    #[tokio::test]
    async fn back_from_a_filtered_list_restores_all_of_it() {
        let all = ["Deezer", "Qobuz", "Spotty"];
        let list = || all.map(folder).to_vec();
        for view in [MainView::Radio, MainView::Apps, MainView::Favourites] {
            let mut x = ctx(&["A"], "A").await;
            x.app.focus_sidebar = false;
            x.app.main_view = view.clone();
            (x.app.radio_items, x.app.app_items, x.app.fav_items) = (list(), list(), list());
            filter_by(&mut x.app, "spot");
            handle_main_select(&mut x.app, &x.client, &x.tx).await;
            assert!(x.app.local_filter.is_none());

            navigate_back(&mut x.app);
            let items = match view {
                MainView::Radio => &x.app.radio_items,
                MainView::Apps => &x.app.app_items,
                _ => &x.app.fav_items,
            };
            assert_eq!(names(items), all);
            assert_eq!(x.app.main_selected, 2, "cursor is back on the opened item");
        }
    }

    #[tokio::test]
    async fn back_from_a_filtered_music_folder_restores_all_of_it() {
        let mut x = ctx(&["A"], "A").await;
        x.app.focus_sidebar = false;
        x.app.main_view = MainView::Library(LibraryView::Folder { folder_id: None });
        x.app.folder_items = ["Jazz", "Pop", "Rock"]
            .iter()
            .enumerate()
            .map(|(i, n)| crate::api::FolderItem {
                id: i as u32,
                filename: n.to_string(),
                item_type: FolderItemType::Folder,
                duration: None,
                url: None,
                track: None,
            })
            .collect();
        filter_by(&mut x.app, "rock");
        handle_main_select(&mut x.app, &x.client, &x.tx).await;
        navigate_back(&mut x.app);
        assert_eq!(x.app.folder_items.len(), 3);
        assert_eq!(x.app.main_selected, 2);
    }

    // Regression: clicking a discovered server mid-edit swapped the field's text but kept the old
    // cursor, and the next key panicked with an out-of-range index.
    #[tokio::test]
    async fn picking_a_discovered_server_mid_edit_ends_the_edit() {
        let mut x = ctx(&["A"], "A").await;
        let modal = x.open_config();
        modal.host = "a-rather-long-hostname.local".into();
        modal.discovered_servers = vec![("10.0.0.5".into(), 9000, None)];

        x.click_config_field(0); // start editing the host, cursor at its end
        assert!(x.app.config_modal.as_ref().unwrap().editing);
        x.click_config_field(7); // pick the discovered server
        assert!(!x.app.config_modal.as_ref().unwrap().editing);

        for code in [KeyCode::Char('x'), KeyCode::Backspace, KeyCode::Delete] {
            x.config_key(code);
        }
        let modal = x.app.config_modal.as_ref().unwrap();
        assert_eq!((modal.host.as_str(), modal.port.as_str()), ("10.0.0.5", "9000"));
    }

    #[tokio::test]
    async fn typing_with_a_stale_cursor_does_not_panic() {
        for code in [KeyCode::Char('x'), KeyCode::Backspace, KeyCode::Delete, KeyCode::Left] {
            let mut x = ctx(&["A"], "A").await;
            let modal = x.open_config();
            modal.host = "short".into();
            modal.editing = true;
            modal.cursor_pos = 20;
            x.config_key(code);
            assert!(x.app.config_modal.as_ref().unwrap().cursor_pos <= 6);
        }
    }

    // Regression: saving any setting dropped the session, and the first listed player took over.
    #[tokio::test]
    async fn saving_a_cosmetic_setting_keeps_the_active_player() {
        let mut x = ctx(&["A", "B"], "B").await;
        x.open_config().use_nerd_icons = true;
        x.config_key(KeyCode::Char('s'));

        assert!(x.app.config_modal.is_none(), "the save went through");
        assert!(x.cfg.use_nerd_icons && x.app.use_nerd_icons);
        assert_eq!(x.app.active_player.as_deref(), Some("B"));
        assert_eq!(x.app.players.len(), 2);
        assert_eq!(x.app.connection, ConnectionState::Connected);
    }

    // Regression: the old server's artists stayed listed, with ids that mean nothing to the new one.
    #[tokio::test]
    async fn changing_server_drops_the_old_library() {
        let mut x = ctx(&["A"], "A").await;
        let artist = serde_json::from_value(json!({"id": 7, "artist": "Old"})).unwrap();
        x.app.artists = vec![artist];
        x.app.artist_artwork.insert("7".into(), None);
        x.app.main_view = MainView::Library(LibraryView::Albums { artist_id: None });
        // An open filter holds a copy of the old list and must not bring it back.
        filter::open(&mut x.app);

        x.open_config().host = "10.0.0.5".into();
        x.config_key(KeyCode::Char('s'));
        filter::clear_if_view_changed(&mut x.app);

        assert!(x.app.artists.is_empty() && x.app.artist_artwork.is_empty());
        assert!(x.app.local_filter.is_none());
        assert_eq!(x.app.main_view, MainView::MyMusic);
    }

    #[tokio::test]
    async fn opening_an_empty_artist_list_asks_the_server_again() {
        let mut x = ctx(&["A"], "A").await;
        for entry in [MyMusicEntry::Artists, MyMusicEntry::AlbumArtists] {
            x.app.main_selected = MyMusicEntry::ALL.iter().position(|e| *e == entry).unwrap();
            select_my_music(&mut x.app, &x.client, &x.tx);
        }
        assert!(x.app.is_loading());
        let calls = x.lms.wait_for_calls(2).await;
        assert!(calls.iter().all(|c| c[1][0] == "artists"), "{calls:?}");
    }

    // Regression: on an 800-track queue this deleted 490 tracks and left the last 300.
    #[tokio::test]
    async fn remove_after_covers_a_queue_longer_than_500() {
        let mut x = ctx(&["A"], "A").await;
        let rows: Vec<_> = (0..800).map(|i| json!({"id": i, "title": format!("t{i}")})).collect();
        let server = MockLms::start_with(move |p| {
            let (start, n) = (p[1][1].as_u64().unwrap() as usize, p[1][2].as_u64().unwrap() as usize);
            json!({"playlist_tracks": 800, "playlist_loop": rows[start..800.min(start + n)]})
        })
        .await;
        x.app.queue = LmsClient::new(server.url(), None).get_queue("A").await.unwrap();
        utils::number_positions(&mut x.app.queue);
        let len = utils::full_queue_len(&x.app);
        execute_delete_queue_choice(&mut x.app, &x.client, &x.tx, 9, 2, len);

        assert_eq!(x.lms.wait_for_calls(790).await.len(), 790);
        assert_eq!(x.app.queue.len(), 10);
    }

    #[tokio::test]
    async fn saving_a_new_server_or_login_reconnects() {
        let edits: [fn(&mut ConfigModal); 3] = [
            |m| m.host = "10.0.0.5".into(),
            |m| m.port = "9999".into(),
            |m| (m.username, m.password) = ("user".into(), "secret".into()),
        ];
        for edit in edits {
            let mut x = ctx(&["A", "B"], "B").await;
            edit(x.open_config());
            x.config_key(KeyCode::Char('s'));

            assert_eq!(x.app.connection, ConnectionState::Reconnecting);
            assert_eq!(x.app.active_player, None);
            assert_eq!(x.client.server_base_url(), format!("http://{}:{}", x.cfg.host, x.cfg.port));
        }
    }
}
