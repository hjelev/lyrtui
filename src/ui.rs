use crate::api::{FolderItemType, NowPlaying, RandomMixKind, Track};
use crate::utils;
use crate::app::{
    App, ConfigModal, ConnectionState, IMAGE_PROTOCOLS, LibraryView, MainView, MyMusicEntry, RandomMixEntry,
    SearchResultItem, SearchScope, SidebarItem, SyncModal,
};
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{
        Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph, Scrollbar,
        ScrollbarOrientation, ScrollbarState,
    },
};
use unicode_width::UnicodeWidthChar;
use ratatui_image::{Resize, StatefulImage, protocol::StatefulProtocol};
use std::collections::HashMap;

pub const THUMB_W: u16 = 4; // image column width in cells
const THUMB_SEP: u16 = 1; // gap between image and text
pub const PLAYERS_PWR_BTN_W: u16 = 3; // width of the power button column in the Players screen
pub const PLAYERS_SYNC_BTN_W: u16 = 3; // width of the sync button column " ⇄ "

/// Column widths for one row of the Players screen. Computed once and shared between the
/// renderer (`draw_players`) and the mouse hit-tester (`handle_mouse_event`) so click targets
/// can never drift out of sync with what is drawn.
pub struct PlayersRowLayout {
    /// Width of the trailing " 🔊 NNN%" volume string (icon padded to constant width).
    pub vol_str_w: usize,
    /// Width of the volume bar column (shared by the global row and per-player rows).
    pub bar_w: usize,
    /// Width of the player-name column (also aligns the global "Global vol" label).
    pub name_col_w: usize,
}

/// Derive the shared Players-row column widths from the panel `area` (the outer panel rect, the
/// same value `draw_players` gets and the mouse handler holds as `main_area`). Inner usable
/// width is `area.width - 3` (2 borders + 1 reserved for the pill endcap).
pub fn players_row_layout(area: Rect, use_nerd_icons: bool) -> PlayersRowLayout {
    let vol_icon_w: usize = if use_nerd_icons { 2 } else { 0 };
    let vol_str_w = 1 + vol_icon_w + 4; // 1 space + icon + 3 digits + '%'
    let row_w = (area.width.saturating_sub(3)) as usize;
    let fixed = PLAYERS_PWR_BTN_W as usize + PLAYERS_SYNC_BTN_W as usize + vol_str_w + 1 + 3;
    let flex = row_w.saturating_sub(fixed);
    let bar_w = flex / 2;
    let name_col_w = flex.saturating_sub(bar_w);
    PlayersRowLayout {
        vol_str_w,
        bar_w,
        name_col_w,
    }
}

/// Plain text: the terminal's own colour, which is readable on light and dark themes.
const TEXT_FG: Color = Color::Reset;
const PILL_BG_FOCUSED: Color = Color::Rgb(45, 100, 170);
const PILL_FG_FOCUSED: Color = Color::Rgb(220, 235, 255);
const PILL_BG_UNFOCUSED: Color = Color::Rgb(50, 50, 68);
const THUMB_BG_DEFAULT: Color = Color::Rgb(25, 25, 35);
const THUMB_PLACEHOLDER: Color = Color::Rgb(80, 80, 110);
const BAR_FOCUSED: Color = Color::Rgb(100, 180, 255);
const BAR_UNFOCUSED: Color = Color::Rgb(60, 80, 110);
const VOL_BAR_TRACK: Color = Color::Rgb(30, 35, 50);

// Per-type accent colors for search / browse result rows.
const PLAYLIST_ACCENT: Color = Color::Rgb(220, 180, 80);
const APP_ITEM_ACCENT: Color = Color::Rgb(180, 120, 220);
const RADIO_ITEM_ACCENT: Color = Color::Rgb(100, 180, 220);
// Foreground for the time text painted over the unfilled part of the progress bar.
const PROGRESS_TEXT_OVERLAY: Color = Color::Rgb(210, 215, 225);

fn accent_to_color(accent: Option<[u8; 3]>) -> Color {
    accent.map(|c| Color::Rgb(c[0], c[1], c[2])).unwrap_or(Color::Yellow)
}

fn styled_block<'a>(title: &'a str, border_style: Style, title_color: Color) -> Block<'a> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(border_style)
        .title_style(Style::default().fg(title_color))
        .title(title)
}

/// The app version, for the right end of a panel's top border.
fn version_title() -> Line<'static> {
    Line::from(concat!(" lyrtui v", env!("CARGO_PKG_VERSION"), " ")).right_aligned()
}

fn vol_bar_spans(value: u8, bar_w: usize, bar_color: Color, bg: Color, use_nerd_icons: bool) -> Vec<Span<'static>> {
    let filled = (value as usize * bar_w) / 100;
    let unfilled = bar_w.saturating_sub(filled);
    if !use_nerd_icons || bar_w < 3 {
        return vec![Span::styled(
            format!("{}{}", "█".repeat(filled), "░".repeat(unfilled)),
            Style::default().fg(bar_color).bg(bg),
        )];
    }
    if filled == 0 {
        // Empty bar: left cap + track spaces + right cap (2 glyphs + content)
        return vec![
            Span::styled("\u{e0b6}", Style::default().fg(VOL_BAR_TRACK).bg(bg)),
            Span::styled(" ".repeat(bar_w.saturating_sub(2)), Style::default().bg(VOL_BAR_TRACK)),
            Span::styled("\u{e0b4}", Style::default().fg(VOL_BAR_TRACK).bg(bg)),
        ];
    }
    if filled >= bar_w {
        // Full bar: left cap + fill spaces + right cap (2 glyphs + content)
        return vec![
            Span::styled("\u{e0b6}", Style::default().fg(bar_color).bg(bg)),
            Span::styled(" ".repeat(bar_w.saturating_sub(2)), Style::default().bg(bar_color)),
            Span::styled("\u{e0b4}", Style::default().fg(bar_color).bg(bg)),
        ];
    }
    // Partial: left cap + fill spaces + boundary cap + track spaces + right cap
    // 3 glyphs consume 3 cells; remaining bar_w-3 cells split proportionally between fill and track.
    let content_w = bar_w - 3;
    let fill_content = (value as usize * content_w) / 100;
    let track_content = content_w.saturating_sub(fill_content);
    vec![
        Span::styled("\u{e0b6}", Style::default().fg(bar_color).bg(bg)),
        Span::styled(" ".repeat(fill_content), Style::default().bg(bar_color)),
        Span::styled("\u{e0b4}", Style::default().fg(bar_color).bg(VOL_BAR_TRACK)),
        Span::styled(" ".repeat(track_content), Style::default().bg(VOL_BAR_TRACK)),
        Span::styled("\u{e0b4}", Style::default().fg(VOL_BAR_TRACK).bg(bg)),
    ]
}

fn sidebar_nerd_icon(item: &SidebarItem) -> &'static str {
    match item {
        SidebarItem::MyMusic => "\u{F001}",    // nf-fa-music
        SidebarItem::Search => "\u{F002}",     // nf-fa-search
        SidebarItem::Radio => "\u{F130}",      // nf-fa-microphone
        SidebarItem::Apps => "\u{F009}",       // nf-fa-th-large
        SidebarItem::Favourites => "\u{F005}", // nf-fa-star
        SidebarItem::Queue => "\u{F03A}",      // nf-fa-list
        SidebarItem::Players => "\u{F028}",    // nf-fa-volume-up
        SidebarItem::Help => "\u{F059}",       // nf-fa-question-circle
    }
}

fn focus_border_color(accent: Option<[u8; 3]>) -> Color {
    match accent {
        Some([r, g, b]) => Color::Rgb(r, g, b),
        None => Color::Yellow,
    }
}

fn accent_tint(
    accent: Option<[u8; 3]>,
    pct: u16,
    r_off: u16,
    g_off: u16,
    b_off: u16,
    fallback: Color,
) -> Color {
    match accent {
        Some([r, g, b]) => Color::Rgb(
            (r as u16 * pct / 100 + r_off).min(255) as u8,
            (g as u16 * pct / 100 + g_off).min(255) as u8,
            (b as u16 * pct / 100 + b_off).min(255) as u8,
        ),
        None => fallback,
    }
}

fn unfocus_border_color(accent: Option<[u8; 3]>) -> Color {
    accent_tint(accent, 25, 20, 20, 30, Color::DarkGray)
}

fn border_style_for_focus(focused: bool, accent: Option<[u8; 3]>) -> Style {
    if focused {
        Style::default().fg(focus_border_color(accent))
    } else {
        Style::default().fg(unfocus_border_color(accent))
    }
}

fn thumbnail_bg_color(is_selected: bool, focused: bool) -> Color {
    if is_selected {
        if focused {
            PILL_BG_FOCUSED
        } else {
            PILL_BG_UNFOCUSED
        }
    } else {
        THUMB_BG_DEFAULT
    }
}

fn render_thumbnail(
    f: &mut Frame,
    thumbnails: &mut HashMap<String, StatefulProtocol>,
    thumb_url: Option<&str>,
    thumb_rect: Rect,
    bg: Color,
) {
    match thumb_url.and_then(|u| thumbnails.get_mut(u)) {
        Some(proto) => {
            let img = StatefulImage::default().resize(Resize::Fit(None));
            f.render_stateful_widget(img, thumb_rect, proto);
        }
        None => {
            f.render_widget(
                Paragraph::new(if thumb_rect.height >= 2 {
                    "\n ♪"
                } else {
                    " ♪"
                })
                .style(Style::default().fg(THUMB_PLACEHOLDER).bg(bg)),
                thumb_rect,
            );
        }
    }
}

/// Very dark accent tint used as the background for media control buttons.
fn btn_bg_color(accent: Option<[u8; 3]>) -> Color {
    accent_tint(accent, 12, 15, 15, 20, Color::Rgb(28, 32, 45))
}

/// Slightly brighter dark accent tint for active-state toggle buttons (shuffle on, repeat on).
fn btn_active_bg_color(accent: Option<[u8; 3]>) -> Color {
    accent_tint(accent, 22, 15, 15, 20, Color::Rgb(20, 45, 60))
}

/// Dimmed foreground for inactive toggle buttons (shuffle off, repeat off).
fn btn_dim_color(accent: Option<[u8; 3]>) -> Color {
    accent_tint(accent, 30, 15, 15, 20, Color::Rgb(80, 80, 100))
}

/// Mid-brightness color from the accent palette — between the bright focus color and the dark
/// unfocus color. Used for secondary labels that should feel tinted but not dominant.
fn mid_accent_color(accent: Option<[u8; 3]>) -> Color {
    accent_tint(accent, 58, 18, 18, 25, Color::Gray)
}

fn sync_scroll_offset(state: &mut ListState, selected: usize, visible: usize, total: usize) -> usize {
    // Clamp any stale offset (e.g. left over from a longer list, like the art-mode
    // queue) so we never scroll past the point where the window would show empty
    // space below the last item — which would otherwise render only a trailing item.
    let max_offset = total.saturating_sub(visible);
    // Guard against a selection left over from a longer list (e.g. the art-mode
    // queue index carried into a shorter normal view): an out-of-range `selected`
    // must not drive the offset past the end.
    let selected = selected.min(total.saturating_sub(1));
    let o = (*state.offset_mut()).min(max_offset);
    let new_o = if selected < o {
        selected
    } else if visible > 0 && selected >= o + visible {
        selected + 1 - visible
    } else {
        o
    }
    .min(max_offset);
    *state.offset_mut() = new_o;
    new_o
}

fn pill_endcap_left(bg: Color, nerd: bool) -> Span<'static> {
    if nerd {
        Span::styled("\u{e0b6}", Style::default().fg(bg).bg(Color::Reset))
    } else {
        Span::raw(" ")
    }
}

fn pill_endcap_right(bg: Color, nerd: bool) -> Span<'static> {
    if nerd {
        Span::styled("\u{e0b4}", Style::default().fg(bg).bg(Color::Reset))
    } else {
        Span::raw("")
    }
}

/// A 3-cell pill-rounded control button: rounded-left cap + single-glyph icon +
/// rounded-right cap (nerd mode), or the original " icon " flat chip (non-nerd).
/// Width-invariant: always 3 columns, so button layout/hit-test rects are unchanged.
fn pill_button(icon: &str, fg: Color, bg: Color, nerd: bool) -> Paragraph<'static> {
    if nerd {
        Paragraph::new(Line::from(vec![
            pill_endcap_left(bg, true),
            Span::styled(icon.to_string(), Style::default().fg(fg).bg(bg)),
            pill_endcap_right(bg, true),
        ]))
    } else {
        Paragraph::new(format!(" {} ", icon)).style(Style::default().fg(fg).bg(bg))
    }
}

/// Wrap a row's content spans in the pill cursor: when `selected`, a rounded left endcap before
/// and a rounded right endcap after; otherwise a single leading space and no trailing cap. This
/// is the only thing that differs between the focused/unfocused variants of the Players rows.
fn pill_row_line(
    selected: bool,
    pill_bg: Color,
    nerd: bool,
    content: Vec<Span<'static>>,
) -> Line<'static> {
    let mut spans = Vec::with_capacity(content.len() + 2);
    if selected {
        spans.push(pill_endcap_left(pill_bg, nerd));
    } else {
        spans.push(Span::raw(" "));
    }
    spans.extend(content);
    if selected {
        spans.push(pill_endcap_right(pill_bg, nerd));
    }
    Line::from(spans)
}

fn icon_vol(nerd: bool) -> &'static str {
    if nerd { "\u{F028}" } else { "♪" }
}

fn icon_mute(nerd: bool) -> &'static str {
    if nerd { "\u{F026}" } else { "×" } // nf-fa-volume-off
}

fn icon_vol_or_mute(nerd: bool, vol: u8) -> &'static str {
    if vol == 0 {
        icon_mute(nerd)
    } else {
        icon_vol(nerd)
    }
}

fn icon_power(nerd: bool) -> &'static str {
    if nerd { "\u{F011}" } else { "o" } // nf-fa-power-off
}

fn icon_player_dot(nerd: bool) -> &'static str {
    if nerd { "\u{f075a}" } else { "▶" }
}

fn icon_globe(nerd: bool) -> &'static str {
    if nerd { " \u{F0AC}" } else { " ◎" }
}

fn icon_artist(nerd: bool) -> &'static str {
    if nerd { "\u{F007} " } else { "▸ " } // nf-fa-user
}

fn icon_album(nerd: bool) -> &'static str {
    if nerd { "\u{EDE9} " } else { "▸ " } // nf-fa-compact_disc
}

/// Returns (pill_bg, pill_fg) for the yazi-style pill selector.
fn pill_colors(focused: bool) -> (Color, Color) {
    if focused {
        (PILL_BG_FOCUSED, PILL_FG_FOCUSED)
    } else {
        (PILL_BG_UNFOCUSED, Color::Rgb(190, 190, 210))
    }
}

/// Pill cursor styles: returns (primary_line_style, secondary_line_style).
/// Focused uses a solid accent color; unfocused uses a dimmed variant.
fn cursor_styles(focused: bool) -> (Style, Style) {
    let (bg, fg) = pill_colors(focused);
    if focused {
        (
            Style::default().bg(bg).fg(fg).add_modifier(Modifier::BOLD),
            Style::default().bg(bg).fg(Color::Rgb(205, 228, 250)),
        )
    } else {
        (
            Style::default().bg(bg).fg(fg),
            Style::default().bg(bg).fg(Color::Rgb(165, 165, 185)),
        )
    }
}

struct RowItem {
    thumb_url: Option<String>,
    line1: Line<'static>,
    line2: Line<'static>,
    duration: Option<String>,
}

/// Returns (sidebar_area, main_area) for a given terminal area.
pub fn compute_areas(area: Rect, status_height: u16) -> (Rect, Rect) {
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),
            Constraint::Length(status_height),
            Constraint::Length(1),
        ])
        .split(area);
    let panes = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(20), Constraint::Min(1)])
        .split(outer[0]);
    (panes[0], panes[1])
}

/// Returns (input_rect, tab_bar_rect) for the search panel within main_area.
pub fn compute_search_panel_rects(main_area: Rect) -> (Rect, Rect) {
    let inner_x = main_area.x + 1;
    let inner_y = main_area.y + 1;
    let inner_w = main_area.width.saturating_sub(2);
    let input_rect = Rect::new(inner_x, inner_y, inner_w, 3);
    let tab_rect = Rect::new(inner_x, inner_y + 3, inner_w, 1);
    (input_rect, tab_rect)
}

/// Returns the SearchScope whose tab was clicked at `col` in the tab bar.
/// Separator clicks select the preceding tab; clicks past the last tab select All.
pub fn search_scope_at_col(col: u16, tab_bar: Rect, use_nerd_icons: bool) -> Option<SearchScope> {
    if col < tab_bar.x {
        return None;
    }
    let rel = (col - tab_bar.x) as usize;
    let labels = ["My Music", "Radios", "Apps", "All"];
    let scopes = [
        SearchScope::MyMusic,
        SearchScope::Radios,
        SearchScope::Apps,
        SearchScope::All,
    ];
    let extra = if use_nerd_icons { 2usize } else { 0 };
    let sep = 3usize; // " │ "
    let mut start = 0usize;
    for (label, scope) in labels.iter().zip(scopes.iter()) {
        let tab_w = extra + label.len();
        if rel < start + tab_w + sep {
            return Some(scope.clone());
        }
        start += tab_w + sep;
    }
    Some(SearchScope::All)
}

/// Splits the Now Playing bar's inner area into (album art, track info). Used for drawing and for
/// click handling, so the two agree whatever shape the current cover has.
fn split_statusbar(app: &App, inner: Rect) -> (Rect, Rect) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(art_rendered_cols(app, inner)),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .split(inner);
    (cols[0], cols[2])
}

/// [`split_statusbar`] starting from the whole terminal area.
fn statusbar_areas(area: Rect, app: &App) -> (Rect, Rect) {
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),
            Constraint::Length(app.status_height),
            Constraint::Length(1),
        ])
        .split(area);
    let inner = Rect::new(
        outer[1].x + 1,
        outer[1].y + 1,
        outer[1].width.saturating_sub(2),
        outer[1].height.saturating_sub(2),
    );
    split_statusbar(app, inner)
}

/// The rows of the track info: [title, artist, album, spacer, controls, empty, progress]. On a
/// short terminal the progress bar sits beside the controls, and the album, which then has no
/// height, shares the artist's row.
fn statusbar_info_rows(info: Rect) -> [Rect; 7] {
    if info.height < 6 {
        let row = |i: u16| Rect { y: info.y + i, height: u16::from(i < info.height), ..info };
        // Without the volume buttons where the progress bar would get too short.
        let controls_w = if info.width < 60 { 26 } else { 35 };
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(controls_w), Constraint::Length(2), Constraint::Min(0)])
            .split(row(2));
        let none = Rect { height: 0, ..info };
        return [row(0), row(1), none, none, cols[0], none, cols[2]];
    }
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // [0] title
            Constraint::Length(1), // [1] artist
            Constraint::Length(1), // [2] album
            Constraint::Min(0),    // [3] flexible spacer
            Constraint::Length(1), // [4] playback controls
            Constraint::Length(1), // [5] empty line
            Constraint::Length(1), // [6] progress bar
        ])
        .split(info);
    std::array::from_fn(|i| rows[i])
}

/// Returns the six clickable button rects in the Now Playing controls row: [Prev, PlayPause, Stop, Next, Shuffle, Repeat].
pub fn compute_statusbar_control_rects(area: Rect, app: &App) -> [Rect; 8] {
    let (_, info) = statusbar_areas(area, app);
    let ctrl = statusbar_info_rows(info)[4];
    let btn_w: u16 = 3;
    let gap: u16 = 1;
    let sep: u16 = 2;
    std::array::from_fn(|i| {
        let x = if i < 4 {
            ctrl.x + (i as u16) * (btn_w + gap)
        } else if i < 6 {
            ctrl.x + 4 * (btn_w + gap) + sep + ((i - 4) as u16) * (btn_w + gap)
        } else {
            // volume down (6) and volume up (7) after a second sep gap
            ctrl.x
                + 4 * (btn_w + gap)
                + sep
                + 2 * (btn_w + gap)
                + sep
                + ((i - 6) as u16) * (btn_w + gap)
        };
        // A button that doesn't fit isn't drawn, so it can't be clicked either.
        Rect::new(x, ctrl.y, if x + btn_w <= ctrl.right() { btn_w } else { 0 }, 1)
    })
}

/// Derives the clickable progress-bar fill rect from the now-playing info area,
/// mirroring the bar math in `draw_now_playing_info` (non-bigscreen). The fill
/// region starts after the 1-col left pill endcap and spans `bar_w` columns.
fn progress_fill_rect(prog: Rect, use_nerd_icons: bool) -> Rect {
    let prog_w = prog.width.saturating_sub(1);
    let endcap_cols: u16 = if use_nerd_icons { 2 } else { 1 };
    let bar_w = prog_w.saturating_sub(endcap_cols);
    Rect::new(prog.x + 1, prog.y, bar_w, prog.height)
}

/// Returns the clickable progress-bar fill rect in the bottom status bar.
pub fn compute_statusbar_progress_rect(area: Rect, app: &App) -> Rect {
    let (_, info) = statusbar_areas(area, app);
    progress_fill_rect(statusbar_info_rows(info)[6], app.use_nerd_icons)
}

#[allow(clippy::too_many_arguments)]
pub fn draw(
    f: &mut Frame,
    app: &App,
    album_art: Option<&mut StatefulProtocol>,
    album_art_full: Option<&mut StatefulProtocol>,
    sidebar_state: &mut ListState,
    main_state: &mut ListState,
    thumbnails: &mut HashMap<String, StatefulProtocol>,
    server_host: &str,
    server_port: u16,
) {
    let area = f.area();

    if app.full_art_mode {
        draw_full_art_mode(f, app, area, album_art_full, main_state, thumbnails);
    } else {
        // Outer layout: main content | status bar | notification line
        let outer = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Min(1),
                Constraint::Length(app.status_height),
                Constraint::Length(1),
            ])
            .split(area);

        let main_area = outer[0];
        let status_area = outer[1];
        let notif_area = outer[2];

        // Split main into sidebar | content
        let panes = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(20), Constraint::Min(1)])
            .split(main_area);

        let base = format!("http://{}:{}", server_host, server_port);
        draw_sidebar(f, app, panes[0], sidebar_state);
        draw_main(f, app, panes[1], main_state, thumbnails, &base);
        draw_statusbar(f, app, status_area, album_art);

        draw_footer(f, app, notif_area);
    }

    if app.connection != ConnectionState::Connected {
        draw_disconnected_overlay(f, area, &app.connection);
    }

    if let Some(modal) = &app.config_modal {
        draw_config_modal(f, modal, app.effective_accent(), app.use_nerd_icons);
    }

    if let Some(modal) = &app.sync_modal {
        draw_sync_modal(f, modal, app.effective_accent(), area);
    }

    if app.confirm_clear_queue {
        draw_confirm_clear_queue(
            f,
            utils::full_queue_len(app),
            app.clear_queue_selected_button,
            app.effective_accent(),
            app.use_nerd_icons,
        );
    }

    if app.confirm_quit {
        draw_confirm_quit(f, app.quit_selected_button, app.effective_accent(), app.use_nerd_icons);
    }

    if let Some(idx) = app.confirm_delete_queue_item {
        let queue_len = utils::full_queue_len(app);
        let track = app.queue.get(idx);
        let title = track.map(|t| t.title.as_str()).unwrap_or("");
        let artist = track.and_then(|t| t.artist.as_deref()).unwrap_or("");
        let album = track.and_then(|t| t.album.as_deref()).unwrap_or("");
        let accent = app.effective_accent();
        draw_confirm_delete_queue_item(
            f, title, artist, album, utils::server_pos(&app.queue, idx), queue_len,
            app.delete_queue_selected_button, accent,
        );
    }

    if app.context_menu.is_some() {
        draw_context_menu(f, app, area);
    }

    if let Some(dialog) = &app.save_queue {
        draw_save_queue(f, app, dialog, area);
    }

    if app.light_background {
        darken_pale_text(f.buffer_mut());
    }
}

/// The colours are chosen for dark terminals. On a light one, darken the text that has no background
/// of its own until it is readable, keeping its hue.
fn darken_pale_text(buf: &mut ratatui::buffer::Buffer) {
    const MIN_CONTRAST: f64 = 5.0; // against white; most light themes are a little darker
    // Pictures (block characters, Kitty's placeholder) and the round ends of pills, whose colour
    // has to match their neighbour's.
    let is_text = |symbol: &str| {
        !symbol.starts_with(|c| matches!(c, ' ' | '\u{2580}'..='\u{259F}' | '\u{E0B0}'..='\u{E0BF}' | '\u{10EEEE}' | '\u{1b}'))
    };
    for cell in buf.content.iter_mut().filter(|c| c.bg == Color::Reset && is_text(c.symbol())) {
        let (r, g, b) = match cell.fg {
            Color::Rgb(r, g, b) => (r, g, b),
            Color::Yellow => (200, 150, 0),
            Color::Gray => (130, 130, 130),
            Color::Green => (0, 150, 0),
            _ => continue,
        };
        let contrast = |k: f64| {
            let lum = |v: u8| (v as f64 * k / 255.0).powf(2.2);
            1.05 / (0.2126 * lum(r) + 0.7152 * lum(g) + 0.0722 * lum(b) + 0.05)
        };
        let k = (0..=20).map(|i| 1.0 - i as f64 / 20.0).find(|&k| contrast(k) >= MIN_CONTRAST).unwrap_or(0.0);
        let scale = |v: u8| (v as f64 * k) as u8;
        cell.fg = Color::Rgb(scale(r), scale(g), scale(b));
    }
}

fn draw_sidebar(f: &mut Frame, app: &App, area: Rect, state: &mut ListState) {
    let border_style = border_style_for_focus(app.focus_sidebar, app.effective_accent());

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(border_style)
        .title_style(Style::default().fg(focus_border_color(app.effective_accent())))
        .title(" Navigation ");

    let (pill_bg, pill_fg) = pill_colors(app.focus_sidebar);

    let items: Vec<ListItem> = app
        .sidebar_items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let label = app.sidebar_label(item);
            let selected = i == app.sidebar_selected;
            if selected {
                if app.use_nerd_icons {
                    ListItem::new(Line::from(vec![
                        pill_endcap_left(pill_bg, true),
                        Span::styled(
                            format!(" {} ", sidebar_nerd_icon(item)),
                            Style::default()
                                .fg(focus_border_color(app.effective_accent()))
                                .bg(pill_bg),
                        ),
                        Span::styled(
                            format!("{} ", label),
                            Style::default()
                                .fg(pill_fg)
                                .add_modifier(Modifier::BOLD)
                                .bg(pill_bg),
                        ),
                        pill_endcap_right(pill_bg, true),
                    ]))
                } else {
                    ListItem::new(Line::from(vec![
                        pill_endcap_left(pill_bg, false),
                        Span::styled(
                            format!(" {} ", label),
                            Style::default()
                                .fg(pill_fg)
                                .add_modifier(Modifier::BOLD)
                                .bg(pill_bg),
                        ),
                        pill_endcap_right(pill_bg, false),
                    ]))
                }
            } else if app.use_nerd_icons {
                ListItem::new(Line::from(vec![
                    Span::styled(
                        format!("  {} ", sidebar_nerd_icon(item)),
                        Style::default().fg(focus_border_color(app.effective_accent())),
                    ),
                    Span::raw(label.to_string()),
                ]))
            } else {
                ListItem::new(format!("  {}", label))
            }
        })
        .collect();

    let total = items.len();
    let visible = area.height.saturating_sub(2) as usize;

    state.select(Some(app.sidebar_selected));

    let list = List::new(items)
        .block(block)
        .highlight_style(Style::default())
        .highlight_symbol("");

    f.render_stateful_widget(list, area, state);

    if total > visible {
        let offset = *state.offset_mut();
        let scroll_area = Rect::new(
            area.x + area.width.saturating_sub(1),
            area.y + 1,
            1,
            area.height.saturating_sub(2),
        );
        render_scrollbar(
            f,
            scroll_area,
            total.saturating_sub(visible),
            offset,
            visible,
            app.effective_accent(),
            app.focus_sidebar,
        );
    }
}

/// Render the local-filter (`/`) input box. Mirrors the search-view input styling: bright
/// border while editing, dim once committed. Reuses [`render_search_input`].
fn render_local_filter_box(f: &mut Frame, app: &App, area: Rect) {
    let Some(filter) = &app.local_filter else {
        return;
    };
    let accent = app.effective_accent();
    let border_style = if filter.editing {
        Style::default().fg(focus_border_color(accent))
    } else {
        Style::default().fg(unfocus_border_color(accent))
    };
    render_search_input(
        f,
        area,
        " Filter ",
        &filter.query,
        filter.editing,
        filter.cursor,
        app.use_nerd_icons,
        border_style,
    );
}

fn draw_main(
    f: &mut Frame,
    app: &App,
    area: Rect,
    state: &mut ListState,
    thumbnails: &mut HashMap<String, StatefulProtocol>,
    base: &str,
) {
    // When a local filter is active, carve a 3-row input box off the top of the panel; the
    // per-view list draws (unchanged) into the remaining rect below it.
    let area = if app.local_filter.is_some() {
        let parts = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(3), Constraint::Min(0)])
            .split(area);
        render_local_filter_box(f, app, parts[0]);
        parts[1]
    } else {
        area
    };
    match &app.main_view {
        MainView::MyMusic => draw_my_music(f, app, area, state),
        MainView::RandomMix => draw_random_mix(f, app, area, state),
        MainView::DontStopTheMusic => draw_dstm_picker(f, app, area, state),
        MainView::Library(lib) => draw_library(f, app, area, lib, state, thumbnails, base),
        MainView::Queue => draw_queue(f, app, area, state, thumbnails),
        MainView::Players => draw_players(f, app, area, state),
        MainView::Radio => draw_radio(f, app, area, state, thumbnails),
        MainView::Apps => draw_apps(f, app, area, state, thumbnails),
        MainView::Favourites => draw_favourites(f, app, area, state, thumbnails),
        MainView::Help => draw_help(f, app, area),
        MainView::Search => draw_search(f, app, area, state, thumbnails, base),
        MainView::AppSearch { .. } => draw_app_search(f, app, area, state, thumbnails),
    }
}

/// Display metadata (icon, label, subtitle) for a "My Music" menu entry. The order of the menu
/// lives in `MyMusicEntry::ALL`; this only maps each entry to how it renders.
fn my_music_entry_display(
    entry: MyMusicEntry,
    nerd: bool,
) -> (&'static str, &'static str, &'static str) {
    let (nerd_icon, label, sub) = match entry {
        MyMusicEntry::Artists => ("\u{F0C0}", "Artists", "your music library by artist"), // nf-fa-users
        MyMusicEntry::AlbumArtists => ("\u{F2BD}", "Album Artists", "artists with full albums"), // nf-fa-user_circle
        MyMusicEntry::RecentlyPlayedArtists => {
            ("\u{F017}", "Recently Played Artists", "artists you played lately") // nf-fa-clock-o
        }
        MyMusicEntry::Albums => ("\u{EDE9}", "Albums", "all albums"), // nf-cod-disc
        MyMusicEntry::NewMusic => ("\u{F1741}", "New Music", "recently added albums"),
        MyMusicEntry::Tracks => ("\u{F025}", "Tracks", "all tracks"), // nf-fa-headphones
        MyMusicEntry::Playlists => ("\u{F0C9}", "Playlists", "saved playlists"), // nf-fa-list
        MyMusicEntry::Folders => ("\u{F07B}", "Folders", "browse by folder"), // nf-fa-folder
        MyMusicEntry::RandomMix => {
            ("\u{F049D}", "Random Mix", "random songs, albums, artists & Don't Stop The Music") // nf-md-shuffle_variant
        }
    };
    let icon = if nerd { nerd_icon } else { "▸" };
    (icon, label, sub)
}

/// One row of a static menu view (My Music, Random Mix, Don't Stop The Music).
struct MenuRow {
    icon: &'static str,
    label: String,
    /// Dimmed description after the label; omitted when empty.
    sub: String,
    /// Mark the row as the active choice (running mix, chosen provider).
    active: bool,
}

fn draw_my_music(f: &mut Frame, app: &App, area: Rect, state: &mut ListState) {
    let rows: Vec<MenuRow> = MyMusicEntry::ALL
        .iter()
        .map(|&entry| {
            let (icon, label, sub) = my_music_entry_display(entry, app.use_nerd_icons);
            MenuRow { icon, label: label.to_string(), sub: sub.to_string(), active: false }
        })
        .collect();
    draw_menu_list(f, app, area, state, " My Music ", &rows);
}

/// Display row for a Random Mix menu entry, reflecting plugin availability and live state.
fn random_mix_row(entry: RandomMixEntry, app: &App) -> MenuRow {
    let nerd = app.use_nerd_icons;
    let unavailable = app.random_mix_available == Some(false);
    let (nerd_icon, label, sub, active) = match entry {
        RandomMixEntry::Start(kind) => {
            let (icon, sub) = match kind {
                RandomMixKind::Tracks => ("\u{F001}", "endless random songs"), // nf-fa-music
                RandomMixKind::Albums => ("\u{EDE9}", "whole albums at random"), // nf-cod-disc
                RandomMixKind::Artists => ("\u{F0C0}", "random artists, a few songs each"), // nf-fa-users
                RandomMixKind::Years => ("\u{F073}", "songs from a random year"), // nf-fa-calendar
            };
            let sub = if unavailable { "Random Mix plugin not enabled on server" } else { sub };
            (icon, kind.label().to_string(), sub.to_string(), app.random_mix_active == Some(kind))
        }
        RandomMixEntry::Stop => {
            let sub = match app.random_mix_active {
                Some(kind) => format!("now running: {}", kind.label()),
                None => "no mix running".to_string(),
            };
            ("\u{F04D}", "Stop Random Mix".to_string(), sub, false) // nf-fa-stop
        }
        RandomMixEntry::DontStopTheMusic => {
            let sub = match app.dstm_providers.iter().find(|p| p.selected) {
                Some(p) => p.label.clone(),
                None if app.dstm_providers.is_empty() => "not available".to_string(),
                None => "Disabled".to_string(),
            };
            let enabled = app
                .dstm_providers
                .iter()
                .any(|p| p.selected && p.value != serde_json::json!(0));
            ("\u{F0456}", "Don't Stop The Music".to_string(), sub, enabled) // nf-md-repeat
        }
    };
    MenuRow { icon: if nerd { nerd_icon } else { "▸" }, label, sub, active }
}

fn draw_random_mix(f: &mut Frame, app: &App, area: Rect, state: &mut ListState) {
    let rows: Vec<MenuRow> =
        RandomMixEntry::ALL.iter().map(|&e| random_mix_row(e, app)).collect();
    draw_menu_list(f, app, area, state, " My Music › Random Mix ", &rows);
}

fn draw_dstm_picker(f: &mut Frame, app: &App, area: Rect, state: &mut ListState) {
    let icon = if app.use_nerd_icons { "\u{F0456}" } else { "▸" };
    let rows: Vec<MenuRow> = app
        .dstm_providers
        .iter()
        .map(|p| MenuRow {
            icon,
            label: strip_emoji(&p.label),
            sub: String::new(),
            active: p.selected,
        })
        .collect();
    draw_menu_list(f, app, area, state, " Random Mix › Don't Stop The Music ", &rows);
}

/// Render a bordered single-line menu with the pill-highlighted selection, an optional
/// active marker, and a scrollbar when the rows overflow.
fn draw_menu_list(
    f: &mut Frame,
    app: &App,
    area: Rect,
    state: &mut ListState,
    title: &str,
    rows: &[MenuRow],
) {
    let focused = !app.focus_sidebar;
    let mid = mid_accent_color(app.effective_accent());
    let border_style = border_style_for_focus(focused, app.effective_accent());
    let accent_fg = focus_border_color(app.effective_accent());

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(border_style)
        .title_style(Style::default().fg(accent_fg))
        .title(title.to_string());

    let (pill_bg, pill_fg) = pill_colors(focused);
    let marker = |bg: Option<Color>| {
        let style = Style::default().fg(Color::Green).add_modifier(Modifier::BOLD);
        Span::styled(" ●", bg.map_or(style, |b| style.bg(b)))
    };

    let items: Vec<ListItem> = rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let sub = if row.sub.is_empty() { String::new() } else { format!("  — {}", row.sub) };
            if i == app.main_selected {
                let mut spans = vec![
                    pill_endcap_left(pill_bg, app.use_nerd_icons),
                    Span::styled(format!(" {}  ", row.icon), Style::default().fg(accent_fg).bg(pill_bg)),
                    Span::styled(
                        row.label.clone(),
                        Style::default().fg(pill_fg).add_modifier(Modifier::BOLD).bg(pill_bg),
                    ),
                ];
                if row.active {
                    spans.push(marker(Some(pill_bg)));
                }
                spans.push(Span::styled(format!("{} ", sub), cursor_styles(focused).1));
                spans.push(pill_endcap_right(pill_bg, app.use_nerd_icons));
                ListItem::new(Line::from(spans))
            } else {
                let mut spans = vec![
                    Span::styled(format!("  {}  ", row.icon), Style::default().fg(accent_fg)),
                    Span::raw(row.label.clone()),
                ];
                if row.active {
                    spans.push(marker(None));
                }
                spans.push(Span::styled(sub, Style::default().fg(mid)));
                ListItem::new(Line::from(spans))
            }
        })
        .collect();

    state.select(Some(app.main_selected));

    let list = List::new(items)
        .block(block)
        .highlight_style(Style::default())
        .highlight_symbol("");

    f.render_stateful_widget(list, area, state);

    // Vertical scrollbar when the entries don't fit (short terminals). The List widget
    // manages its own offset during render to keep the selection visible, so read it back
    // afterwards and draw the scrollbar on the right border column, matching the browse views.
    let total = rows.len();
    let visible = area.height.saturating_sub(2) as usize;
    app.page_rows.set(visible);
    if total > visible {
        let scroll_area = Rect::new(
            area.x + area.width.saturating_sub(1),
            area.y + 1,
            1,
            area.height.saturating_sub(2),
        );
        render_scrollbar(
            f,
            scroll_area,
            total.saturating_sub(visible),
            state.offset(),
            visible,
            app.effective_accent(),
            focused,
        );
    }
}

/// Build the shared two-row item for a track, used by both the Tracks library view and the
/// Queue. `is_current` paints the row green; `thumb_url` is passed in because the Tracks view
/// falls back to a cover-by-id URL while the Queue uses the track's own artwork URL.
fn track_row_item(
    t: &Track,
    index: usize,
    is_current: bool,
    thumb_url: Option<String>,
    mid: Color,
    nerd: bool,
) -> RowItem {
    let (icon_style, title_style, l2_style) = if is_current {
        (
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
            Style::default().fg(Color::Green),
        )
    } else {
        (
            Style::default().fg(mid),
            Style::default().fg(TEXT_FG),
            Style::default().fg(mid),
        )
    };
    let icon = if is_current {
        if nerd { "\u{F04B} " } else { "▶ " }
    } else if nerd {
        "\u{F001} "
    } else {
        "▸ "
    };
    let artist_album = match (t.artist.as_deref(), t.album.as_deref()) {
        (Some(ar), Some(al)) => format!("{} — {}", ar, al),
        (Some(ar), None) => ar.to_string(),
        _ => String::new(),
    };
    let subtitle = if artist_album.is_empty() {
        format!("{}", index + 1)
    } else {
        format!("{}  {}", index + 1, artist_album)
    };
    RowItem {
        thumb_url,
        line1: Line::from(vec![
            Span::styled(icon, icon_style),
            Span::styled(strip_emoji(&t.title), title_style),
        ]),
        line2: Line::from(Span::styled(subtitle, l2_style)),
        duration: t.duration.map(format_duration),
    }
}

/// Primary list line `<icon> <name>`: the icon is tinted with the focus accent when nerd
/// icons are enabled, otherwise just the name is shown. Collapses the identical
/// `if app.use_nerd_icons { ... } else { ... }` blocks repeated across the library views.
fn nerd_line(app: &App, icon: &'static str, name: String) -> Line<'static> {
    let clean = strip_emoji(&name);
    if app.use_nerd_icons {
        Line::from(vec![
            Span::styled(
                icon,
                Style::default().fg(focus_border_color(app.effective_accent())),
            ),
            Span::raw(clean),
        ])
    } else {
        Line::from(Span::raw(clean))
    }
}

/// Shared tail for the library views: renders a collected `RowItem` list with the common
/// arguments (selection, focus, accent) so each arm only supplies its title, items and
/// loading flag.
#[allow(clippy::too_many_arguments)]
fn render_two_row_view(
    f: &mut Frame,
    app: &App,
    area: Rect,
    title: &str,
    total: usize,
    make_row: impl Fn(usize) -> RowItem,
    is_loading: bool,
    state: &mut ListState,
    thumbnails: &mut HashMap<String, StatefulProtocol>,
) {
    draw_two_row_list(
        f,
        app,
        area,
        title,
        total,
        make_row,
        app.main_selected,
        !app.focus_sidebar,
        is_loading,
        state,
        thumbnails,
    );
}

fn artist_and_album(t: &Track) -> String {
    let known = [&t.artist, &t.album].into_iter().filter_map(|s| s.as_deref().filter(|s| !s.is_empty()));
    known.collect::<Vec<_>>().join(" — ")
}

/// "12 albums" for an artist, or `unknown` until the count has arrived.
fn album_count(app: &App, artist_id: &serde_json::Value, unknown: &str) -> String {
    match app.artist_album_counts.get(&utils::json_id_to_string(artist_id)) {
        Some(1) => "1 album".to_string(),
        Some(n) => format!("{n} albums"),
        None => unknown.to_string(),
    }
}

fn draw_library(
    f: &mut Frame,
    app: &App,
    area: Rect,
    view: &LibraryView,
    state: &mut ListState,
    thumbnails: &mut HashMap<String, StatefulProtocol>,
    base: &str,
) {
    let mid = mid_accent_color(app.effective_accent());
    match view {
        LibraryView::Artists => {
            let total = app.artists.len();
            let title = format!(" Artists ({}) ", total);
            render_two_row_view(f, app, area, &title, total, |i| {
                let a = &app.artists[i];
                RowItem {
                    thumb_url: crate::utils::artist_artwork_url(app, &a.id),
                    line1: nerd_line(app, "\u{F007} ", a.artist.clone()), // nf-fa-user
                    line2: Line::from(Span::styled(album_count(app, &a.id, "artist"), Style::default().fg(mid))),
                    duration: None,
                }
            }, false, state, thumbnails);
        }
        LibraryView::AlbumArtists => {
            let total = app.album_artists.len();
            let title = format!(" Album Artists ({}) ", total);
            render_two_row_view(f, app, area, &title, total, |i| {
                let a = &app.album_artists[i];
                RowItem {
                    thumb_url: crate::utils::artist_artwork_url(app, &a.id),
                    line1: nerd_line(app, "\u{F2BD} ", a.artist.clone()), // nf-fa-user_circle
                    line2: Line::from(Span::styled(album_count(app, &a.id, "album artist"), Style::default().fg(mid))),
                    duration: None,
                }
            }, false, state, thumbnails);
        }
        LibraryView::Albums { .. } => {
            let total = app.albums.len();
            let title = format!(" Albums ({}) ", total);
            render_two_row_view(f, app, area, &title, total, |i| {
                let a = &app.albums[i];
                let sub = a.subtitle();
                RowItem {
                    thumb_url: Some(a.cover_url(base)),
                    line1: nerd_line(app, "\u{EDE9} ", a.album.clone()), // nf-fa-compact_disc
                    line2: Line::from(Span::styled(sub, Style::default().fg(mid))),
                    duration: None,
                }
            }, app.is_loading(), state, thumbnails);
        }
        LibraryView::Tracks { album_id } => {
            let label = if album_id.is_some() { "Tracks" } else { "All Tracks" };
            let playing = app.now_playing.as_ref().and_then(|n| n.track_id.as_deref());
            let total = app.tracks.len();
            let title = format!(" {} ({}) ", label, total);
            render_two_row_view(f, app, area, &title, total, |i| {
                let t = &app.tracks[i];
                let id = t.id.as_ref().and_then(utils::json_id_to_opt_string);
                let is_current = id.is_some() && id.as_deref() == playing;
                let thumb_url = t.artwork_url.clone().or_else(|| {
                    t.id.as_ref().map(|id| {
                        crate::utils::music_image_url(
                            base,
                            crate::utils::json_id_to_string(id),
                            "cover.jpg",
                        )
                    })
                });
                track_row_item(t, i, is_current, thumb_url, mid, app.use_nerd_icons)
            }, app.is_loading(), state, thumbnails);
        }
        LibraryView::Folder { .. } => {
            let breadcrumb = breadcrumb_str(
                app.folder_nav_stack.iter().map(|n| n.title.as_str()),
                &app.folder_title,
            );
            let total = app.folder_items.len();
            let title = format!(" {} ({}) ", breadcrumb, total);
            render_two_row_view(f, app, area, &title, total, |i| {
                let item = &app.folder_items[i];
                let (icon, fg, thumb_url, label, duration) = match item.item_type {
                    FolderItemType::Track => (
                        if app.use_nerd_icons { "\u{F001} " } else { "▶ " },
                        focus_border_color(app.effective_accent()),
                        Some(crate::utils::music_image_url(base, item.id, "cover.jpg")),
                        item.track.as_deref().map(artist_and_album).unwrap_or_default(),
                        item.duration.map(format_duration),
                    ),
                    FolderItemType::Folder => (
                        if app.use_nerd_icons { "\u{F07B} " } else { "▸ " },
                        TEXT_FG,
                        app.folder_artwork.get(&item.id).cloned().flatten(),
                        match app.folder_item_counts.get(&item.id) {
                            Some(1) => "1 item".to_string(),
                            Some(n) => format!("{n} items"),
                            None => "folder".to_string(),
                        },
                        None,
                    ),
                    FolderItemType::Playlist => (
                        if app.use_nerd_icons { "\u{F0C9} " } else { "≡ " },
                        focus_border_color(app.effective_accent()),
                        None,
                        "playlist".to_string(),
                        None,
                    ),
                };
                RowItem {
                    thumb_url,
                    line1: Line::from(Span::styled(
                        format!("{}{}", icon, strip_emoji(&item.filename)),
                        Style::default().fg(fg),
                    )),
                    line2: Line::from(Span::styled(label, Style::default().fg(mid))),
                    duration,
                }
            }, app.is_loading(), state, thumbnails);
        }
        LibraryView::Playlists => {
            let total = app.playlists.len();
            let title = format!(" Playlists ({}) ", total);
            render_two_row_view(f, app, area, &title, total, |i| {
                let p = &app.playlists[i];
                RowItem {
                    thumb_url: Some(crate::utils::music_image_url(
                        base,
                        crate::utils::json_id_to_string(&p.id),
                        "cover.jpg",
                    )),
                    line1: nerd_line(app, "\u{F0C9} ", p.name.clone()), // nf-fa-list
                    line2: Line::from(Span::styled(
                        match app.playlist_track_counts.get(&utils::json_id_to_string(&p.id)) {
                            Some(Some(1)) => "1 song".to_string(),
                            Some(Some(n)) => format!("{n} songs"),
                            _ => "playlist".to_string(),
                        },
                        Style::default().fg(mid),
                    )),
                    duration: None,
                }
            }, app.is_loading(), state, thumbnails);
        }
        LibraryView::RecentlyPlayedArtists => {
            let total = app.recent_artists.len();
            let title = format!(" Recently Played Artists ({}) ", total);
            render_two_row_view(f, app, area, &title, total, |i| {
                let a = &app.recent_artists[i];
                RowItem {
                    thumb_url: crate::utils::artist_artwork_url(app, &a.id),
                    line1: nerd_line(app, "\u{F007} ", a.artist.clone()), // nf-fa-user
                    line2: Line::from(Span::styled(
                        album_count(app, &a.id, "recently played"),
                        Style::default().fg(mid),
                    )),
                    duration: None,
                }
            }, app.is_loading(), state, thumbnails);
        }
        LibraryView::NewMusic => {
            let total = app.new_music.len();
            let title = format!(" New Music ({}) ", total);
            render_two_row_view(f, app, area, &title, total, |i| {
                let a = &app.new_music[i];
                let sub = a.subtitle();
                RowItem {
                    thumb_url: Some(a.cover_url(base)),
                    line1: nerd_line(app, "\u{EDE9} ", a.album.clone()), // nf-fa-compact_disc
                    line2: Line::from(Span::styled(sub, Style::default().fg(mid))),
                    duration: None,
                }
            }, app.is_loading(), state, thumbnails);
        }
    }
}

fn draw_queue(
    f: &mut Frame,
    app: &App,
    area: Rect,
    state: &mut ListState,
    thumbnails: &mut HashMap<String, StatefulProtocol>,
) {
    let focused = !app.focus_sidebar;
    let mid = mid_accent_color(app.effective_accent());
    let cur_idx = app.now_playing.as_ref().and_then(|n| n.playlist_cur_index);

    let total = app.queue.len();
    let queue_title = format!(" Queue ({}) ", total);
    draw_two_row_list(
        f,
        app,
        area,
        &queue_title,
        total,
        |i| {
            let t = &app.queue[i];
            // Compare/number by server position: rows shift while the local filter is active.
            let pos = t.pos.unwrap_or(i);
            let is_current = cur_idx == Some(pos);
            track_row_item(
                t,
                pos,
                is_current,
                t.artwork_url.clone(),
                mid,
                app.use_nerd_icons,
            )
        },
        app.main_selected,
        focused,
        false,
        state,
        thumbnails,
    );
}

fn draw_players(f: &mut Frame, app: &App, area: Rect, state: &mut ListState) {
    let focused = !app.focus_sidebar;
    let accent = app.effective_accent();
    let mid = mid_accent_color(accent);
    let border_style = border_style_for_focus(focused, accent);

    let block = styled_block(" Players ", border_style, focus_border_color(accent));
    let inner = render_bordered_panel(f, block, area);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(0)])
        .split(inner);

    let pwr_icon = icon_power(app.use_nerd_icons);

    // Shared layout: compute bar/name widths once via the same helper the mouse handler uses,
    // so global row and per-player rows align and click targets match what's drawn.
    let vol_icon_str: &str = if app.use_nerd_icons { "\u{F028} " } else { "" };
    let mute_icon_str: &str = if app.use_nerd_icons { "\u{F026} " } else { "" };
    let PlayersRowLayout {
        vol_str_w: _,
        bar_w: player_bar_w,
        name_col_w: player_name_col_w,
    } = players_row_layout(area, app.use_nerd_icons);

    let (pill_bg, _pill_fg) = pill_colors(focused);

    // --- Global volume row ---
    let global_avg: u8 = if app.players.is_empty() {
        0
    } else {
        let sum: u32 = app
            .players
            .iter()
            .map(|p| app.player_volumes.get(&p.playerid).copied().unwrap_or(0) as u32)
            .sum();
        (sum / app.players.len() as u32) as u8
    };

    let glob_focused = focused && app.players_focus_global;
    let glob_bg = if glob_focused { PILL_BG_FOCUSED } else { Color::Reset };
    let glob_fg = if glob_focused { PILL_FG_FOCUSED } else { mid };

    let checkbox = if app.global_volume_control {
        "[x]"
    } else {
        "[ ]"
    };
    let glob_icon = if global_avg == 0 {
        mute_icon_str
    } else {
        vol_icon_str
    };
    let vol_str = format!(" {}{:3}%", glob_icon, global_avg);

    // Pad the label suffix so the bar starts at the same column as per-player bars.
    // Per-player bar starts at: pwr(3) + label(player_name_col_w+3) + sync(3) = player_name_col_w+9.
    // Global bar must start at: pwr(3) + " "(1) + checkbox(3) + suffix = player_name_col_w+9.
    // So suffix must be player_name_col_w+9-3-1-3 = player_name_col_w+2 chars.
    let glob_suffix_w = player_name_col_w + 2; // " Global vol" = 11 core chars + padding
    let glob_suffix = format!("{:<width$}", " Global vol", width = glob_suffix_w);

    let all_powered = !app.players.is_empty() && app.players.iter().all(|p| p.power > 0);
    let glob_pwr_fg = if all_powered {
        focus_border_color(accent)
    } else {
        btn_dim_color(accent)
    };
    let checkbox_color = if app.global_volume_control {
        focus_border_color(accent)
    } else {
        mid
    };
    let glob_bar_color = if glob_focused { BAR_FOCUSED } else { BAR_UNFOCUSED };
    let glob_vol_fg = if glob_focused { Color::White } else { mid };
    let mut glob_content = vec![
        Span::styled(format!(" {} ", pwr_icon), Style::default().fg(glob_pwr_fg).bg(glob_bg)),
        Span::styled(" ", Style::default().fg(glob_fg).bg(glob_bg)),
        Span::styled(checkbox, Style::default().fg(checkbox_color).bg(glob_bg).add_modifier(Modifier::BOLD)),
        Span::styled(glob_suffix, Style::default().fg(glob_fg).bg(glob_bg)),
    ];
    glob_content.extend(vol_bar_spans(global_avg, player_bar_w, glob_bar_color, glob_bg, app.use_nerd_icons));
    glob_content.push(Span::styled(vol_str, Style::default().fg(glob_vol_fg).bg(glob_bg)));
    let global_line = pill_row_line(glob_focused, pill_bg, app.use_nerd_icons, glob_content);
    f.render_widget(Paragraph::new(global_line), chunks[0]);

    // --- Player list ---
    if app.players.is_empty() {
        state.select(None);
        f.render_widget(
            Paragraph::new("(no players)").style(Style::default().fg(mid)),
            chunks[1],
        );
        return;
    }

    let list_area = chunks[1];
    let total = app.players.len();
    let visible = list_area.height as usize;
    app.page_rows.set(visible);

    let offset = if !app.players_focus_global {
        sync_scroll_offset(state, app.main_selected, visible, total)
    } else {
        let clamped = (*state.offset_mut()).min(total.saturating_sub(visible));
        *state.offset_mut() = clamped;
        clamped
    };

    for (vis_i, item_i) in (offset..).zip(0usize..) {
        if vis_i >= total {
            break;
        }
        let y = list_area.y + item_i as u16;
        if y >= list_area.y + list_area.height {
            break;
        }

        let p = &app.players[vis_i];
        let active = app.active_player.as_deref() == Some(p.playerid.as_str());
        let powered = p.power > 0;
        let is_sel = focused && !app.players_focus_global && vis_i == app.main_selected;
        let vol = app.player_volumes.get(&p.playerid).copied().unwrap_or(0);

        // Use shared bar/name widths so all rows (global + per-player) are aligned.
        let player_vol_icon = if vol == 0 {
            mute_icon_str
        } else {
            vol_icon_str
        };
        let vol_str = format!(" {}{:3}%", player_vol_icon, vol);
        let bar_w = player_bar_w;
        let name_col_w = player_name_col_w;

        let marker = if active { "● " } else { "○ " };
        let name_raw = format!("{}{}", marker, p.name);

        let label = format!(" {}  ", fit_to_cols(&name_raw, name_col_w));

        let row_bg = if is_sel { PILL_BG_FOCUSED } else { Color::Reset };
        let name_fg = if is_sel {
            PILL_FG_FOCUSED
        } else if active {
            Color::Green
        } else if powered {
            TEXT_FG
        } else {
            mid
        };
        let bar_color = if is_sel { BAR_FOCUSED } else { BAR_UNFOCUSED };
        let vol_fg = if is_sel { Color::White } else { mid };

        // Power button: accent when on, dim when off (always uses btn_bg_color background).
        let player_pwr_fg = if powered {
            focus_border_color(accent)
        } else {
            btn_dim_color(accent)
        };

        // Sync button — bright accent if player is currently in a sync group, dim otherwise
        let is_synced = app
            .player_sync_groups
            .get(&p.playerid)
            .map(|v| !v.is_empty())
            .unwrap_or(false);
        let sync_fg = if is_synced {
            focus_border_color(accent)
        } else {
            btn_dim_color(accent)
        };

        let mut content = vec![
            Span::styled(format!(" {} ", pwr_icon), Style::default().fg(player_pwr_fg).bg(row_bg)),
            Span::styled(label, Style::default().fg(name_fg).bg(row_bg)),
            Span::styled(" ⇄ ", Style::default().fg(sync_fg).bg(row_bg)),
        ];
        content.extend(vol_bar_spans(vol, bar_w, bar_color, row_bg, app.use_nerd_icons));
        content.push(Span::styled(vol_str, Style::default().fg(vol_fg).bg(row_bg)));
        let line = pill_row_line(is_sel, pill_bg, app.use_nerd_icons, content);
        f.render_widget(
            Paragraph::new(line),
            Rect::new(list_area.x, y, list_area.width, 1),
        );
    }

    if total > visible {
        let scroll_area = Rect::new(
            area.x + area.width.saturating_sub(1),
            list_area.y,
            1,
            list_area.height,
        );
        let mut ss = ScrollbarState::new(total.saturating_sub(visible) + 1)
            .position(offset)
            .viewport_content_length(visible);
        let (track_style, thumb_style) = scrollbar_accent_styles(accent, focused);
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .thumb_symbol("║")
            .track_symbol(Some("│"))
            .begin_symbol(None)
            .end_symbol(None)
            .track_style(track_style)
            .thumb_style(thumb_style);
        f.render_stateful_widget(scrollbar, scroll_area, &mut ss);
    }
}

/// Shared renderer for the Radio / Apps / Favourites browse views. They differ only in their
/// data source, breadcrumb title, and whether playable item names are accent-tinted (Radio) or
/// rendered white (Apps/Favourites).
#[allow(clippy::too_many_arguments)]
fn draw_browse_list(
    f: &mut Frame,
    app: &App,
    area: Rect,
    items: &[crate::api::RadioItem],
    title: &str,
    tint_playable_name: bool,
    state: &mut ListState,
    thumbnails: &mut HashMap<String, StatefulProtocol>,
) {
    let focused = !app.focus_sidebar;
    let mid = mid_accent_color(app.effective_accent());
    let accent = app.effective_accent();
    let nerd = app.use_nerd_icons;
    let total = items.len();
    let titled = format!("{} ({}) ", title.trim_end(), total);
    draw_two_row_list(
        f,
        app,
        area,
        &titled,
        total,
        |i| {
            let item = &items[i];
            let (icon, icon_fg): (&str, Color) = match (nerd, item.is_playable()) {
                (true, true) => ("\u{F130} ", focus_border_color(accent)), // nf-fa-microphone
                (true, false) => ("\u{F07B} ", TEXT_FG),              // nf-fa-folder
                (false, true) => ("▶ ", focus_border_color(accent)),
                (false, false) => ("▸ ", TEXT_FG),
            };
            let name_fg = if tint_playable_name {
                icon_fg
            } else {
                TEXT_FG
            };
            RowItem {
                thumb_url: item.artwork_url.clone(),
                line1: Line::from(Span::styled(
                    format!("{}{}", icon, strip_emoji(&item.name)),
                    Style::default().fg(name_fg),
                )),
                line2: Line::from(Span::styled(
                    if item.item_type == "playlist" {
                        "playlist"
                    } else if item.is_playable() {
                        "stream"
                    } else {
                        "folder"
                    },
                    Style::default().fg(mid),
                )),
                duration: None,
            }
        },
        app.main_selected,
        focused,
        app.is_loading(),
        state,
        thumbnails,
    );
}

/// Title bar for a browse view (` Radio `, ` Apps `, ` Favourites `, and their sub-levels):
/// the current level name preceded by the breadcrumb of parent levels. Shared by the three
/// browse wrappers below.
fn browse_title(nav_stack: &[crate::app::RadioNav], current: &str) -> String {
    format!(
        " {} ",
        breadcrumb_str(nav_stack.iter().map(|n| n.title.as_str()), current)
    )
}

fn draw_radio(
    f: &mut Frame,
    app: &App,
    area: Rect,
    state: &mut ListState,
    thumbnails: &mut HashMap<String, StatefulProtocol>,
) {
    let title = browse_title(&app.radio_nav_stack, &app.radio_title);
    draw_browse_list(
        f,
        app,
        area,
        &app.radio_items,
        &title,
        true,
        state,
        thumbnails,
    );
}

fn draw_apps(
    f: &mut Frame,
    app: &App,
    area: Rect,
    state: &mut ListState,
    thumbnails: &mut HashMap<String, StatefulProtocol>,
) {
    let title = browse_title(&app.app_nav_stack, &app.app_title);
    draw_browse_list(
        f,
        app,
        area,
        &app.app_items,
        &title,
        false,
        state,
        thumbnails,
    );
}

fn draw_favourites(
    f: &mut Frame,
    app: &App,
    area: Rect,
    state: &mut ListState,
    thumbnails: &mut HashMap<String, StatefulProtocol>,
) {
    let title = browse_title(&app.fav_nav_stack, &app.fav_title);
    draw_browse_list(
        f,
        app,
        area,
        &app.fav_items,
        &title,
        false,
        state,
        thumbnails,
    );
}

/// Build the `(line1, line2, duration)` tuple for one search-result row: an icon span + white
/// name on the first line, a `mid`-colored subtitle on the second, and an optional duration.
fn search_row(
    icon: &'static str,
    icon_color: Color,
    name: String,
    subtitle: String,
    duration: Option<String>,
    mid: Color,
) -> (Line<'static>, Line<'static>, Option<String>) {
    (
        Line::from(vec![
            Span::styled(icon, Style::default().fg(icon_color)),
            Span::styled(name, Style::default().fg(TEXT_FG)),
        ]),
        Line::from(Span::styled(subtitle, Style::default().fg(mid))),
        duration,
    )
}

/// Render the rounded search input box (icon + query) into `area` and place the caret when
/// `active`. `border_style` is computed by the caller (the two search views differ there).
/// `title` is drawn on the top border (empty string for no title).
#[allow(clippy::too_many_arguments)]
fn render_search_input(
    f: &mut Frame,
    area: Rect,
    title: &str,
    query: &str,
    active: bool,
    cursor_pos: usize,
    nerd_icons: bool,
    border_style: Style,
) {
    let search_icon = if nerd_icons { "\u{F002}" } else { "/" }; // nf-fa-search
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(border_style);
    if !title.is_empty() {
        block = block.title(Span::styled(title, border_style));
    }
    let input = Paragraph::new(format!(" {} {}", search_icon, query))
        .style(Style::default().fg(TEXT_FG))
        .block(block);
    f.render_widget(input, area);
    if active {
        // prefix inside block: left border(1) + " icon "(3) + cursor_pos
        f.set_cursor_position((area.x + 1 + 3 + cursor_pos as u16, area.y + 1));
    }
}

/// Placeholder text shown when a search view has no results: a spinner-ish loading note, a
/// prompt before the first query, or a no-matches note. Shared by both search views.
fn search_empty_msg(loading: bool, query_empty: bool) -> &'static str {
    if loading {
        "Searching..."
    } else if query_empty {
        "Type a query above and press Enter to search"
    } else {
        "No results found"
    }
}

/// Render a single-line placeholder message centered vertically in `area`. Used for the
/// empty/loading states of the search views.
fn draw_centered_msg(f: &mut Frame, area: Rect, msg: &str, color: Color) {
    f.render_widget(
        Paragraph::new(msg.to_string())
            .style(Style::default().fg(color))
            .alignment(Alignment::Center),
        Rect::new(area.x, area.y + area.height / 2, area.width, 1),
    );
}

fn draw_search(
    f: &mut Frame,
    app: &App,
    area: Rect,
    state: &mut ListState,
    thumbnails: &mut HashMap<String, StatefulProtocol>,
    base: &str,
) {
    let focused = !app.focus_sidebar;
    let accent = app.effective_accent();
    let mid = mid_accent_color(accent);

    let border_style = border_style_for_focus(focused, accent);
    let search_title = if app.search_results.is_empty() {
        " Search ".to_string()
    } else {
        format!(" Search ({}) ", app.search_results.len())
    };
    let block = styled_block(&search_title, border_style, focus_border_color(accent));
    let inner = render_bordered_panel(f, block, area);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .split(inner);

    // Search input box
    let input_border_style = if app.search_input_active {
        Style::default().fg(focus_border_color(accent))
    } else {
        Style::default().fg(unfocus_border_color(accent))
    };
    render_search_input(
        f,
        chunks[0],
        "",
        &app.search_query,
        app.search_input_active,
        app.search_cursor_pos,
        app.use_nerd_icons,
        input_border_style,
    );

    // Scope tab bar
    {
        let accent = focus_border_color(app.effective_accent());
        let dim = unfocus_border_color(app.effective_accent());
        let tabs: [(&str, &str, SearchScope); 4] = if app.use_nerd_icons {
            [
                ("\u{F001}", "My Music", SearchScope::MyMusic), // nf-fa-music
                ("\u{F130}", "Radios", SearchScope::Radios),    // nf-fa-microphone
                ("\u{F109}", "Apps", SearchScope::Apps),        // nf-fa-laptop
                ("\u{F002}", "All", SearchScope::All),          // nf-fa-search
            ]
        } else {
            [
                ("♪", "My Music", SearchScope::MyMusic),
                ("○", "Radios", SearchScope::Radios),
                ("□", "Apps", SearchScope::Apps),
                ("*", "All", SearchScope::All),
            ]
        };
        let mut spans: Vec<Span> = Vec::new();
        for (i, (icon, label, scope)) in tabs.iter().enumerate() {
            if i > 0 {
                spans.push(Span::styled(" │ ", Style::default().fg(dim)));
            }
            let is_sel = &app.search_scope == scope;
            let style = if is_sel {
                Style::default().fg(accent).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(dim)
            };
            let text = if app.use_nerd_icons {
                format!("{} {}", icon, label)
            } else {
                label.to_string()
            };
            spans.push(Span::styled(text, style));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), chunks[1]);
    }

    let results_area = chunks[2];

    if app.search_results.is_empty() {
        let msg = search_empty_msg(app.is_loading(), app.search_query.is_empty());
        draw_centered_msg(f, results_area, msg, mid);
        return;
    }

    let results_focused = focused && !app.search_input_active;
    let total = app.search_results.len();

    let make_row = |i: usize| -> RowItem {
        let thumb_url = match &app.search_results[i] {
            SearchResultItem::Artist(a) => crate::utils::artist_artwork_url(app, &a.id),
            SearchResultItem::Album(alb) => Some(alb.cover_url(base)),
            SearchResultItem::Track(t) => t.id.as_ref().map(|id| {
                crate::utils::music_image_url(
                    base,
                    crate::utils::json_id_to_string(id),
                    "cover.jpg",
                )
            }),
            SearchResultItem::AppItem(item) | SearchResultItem::RadioItem(item) => {
                item.artwork_url.clone()
            }
            SearchResultItem::Playlist(_) => None,
        };

        let (line1, line2, duration) = match &app.search_results[i] {
            SearchResultItem::Artist(a) => search_row(
                icon_artist(app.use_nerd_icons),
                focus_border_color(accent),
                a.artist.clone(),
                match app.artist_album_counts.contains_key(&utils::json_id_to_string(&a.id)) {
                    true => format!("artist  {}", album_count(app, &a.id, "")),
                    false => "artist".to_string(),
                },
                None,
                mid,
            ),
            SearchResultItem::Album(alb) => search_row(
                icon_album(app.use_nerd_icons),
                focus_border_color(accent),
                alb.album.clone(),
                format!("album  {}", alb.subtitle()),
                None,
                mid,
            ),
            SearchResultItem::Track(t) => search_row(
                "▶ ",
                focus_border_color(accent),
                t.title.clone(),
                artist_and_album(t),
                t.duration.map(format_duration),
                mid,
            ),
            SearchResultItem::Playlist(pl) => search_row(
                "▸ ",
                PLAYLIST_ACCENT,
                pl.name.clone(),
                "playlist".to_string(),
                None,
                mid,
            ),
            SearchResultItem::AppItem(item) => search_row(
                "▸ ",
                APP_ITEM_ACCENT,
                item.name.clone(),
                "app".to_string(),
                None,
                mid,
            ),
            SearchResultItem::RadioItem(item) => search_row(
                "▸ ",
                RADIO_ITEM_ACCENT,
                item.name.clone(),
                "radio".to_string(),
                None,
                mid,
            ),
        };

        RowItem {
            thumb_url,
            line1,
            line2,
            duration,
        }
    };

    draw_windowed_rows(
        f,
        app,
        results_area,
        total,
        make_row,
        app.main_selected,
        results_focused,
        state,
        thumbnails,
    );
}

/// " Spotty Search ", after the app being searched. Its level is the one below the list of apps.
fn app_search_title(app: &App) -> String {
    let name = match &app.app_nav_stack[..] {
        [_, level, ..] => &level.title,
        _ => &app.app_title,
    };
    format!(" {} Search ", fit_title(name, 40))
}

fn draw_app_search(
    f: &mut Frame,
    app: &App,
    area: Rect,
    state: &mut ListState,
    thumbnails: &mut HashMap<String, StatefulProtocol>,
) {
    let focused = !app.focus_sidebar;
    let raw_accent = app.effective_accent();
    let mid = mid_accent_color(raw_accent);
    let accent = focus_border_color(raw_accent);

    let border_style = if focused {
        Style::default().fg(accent)
    } else {
        Style::default().fg(unfocus_border_color(raw_accent))
    };
    let title = app_search_title(app);
    let block = styled_block(&title, border_style, accent);
    let inner = render_bordered_panel(f, block, area);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(0)])
        .split(inner);

    // Search input box
    let input_border_style = if app.app_search_input_active {
        Style::default().fg(accent)
    } else {
        Style::default().fg(unfocus_border_color(raw_accent))
    };
    render_search_input(
        f,
        chunks[0],
        "",
        &app.app_search_query,
        app.app_search_input_active,
        app.app_search_cursor_pos,
        app.use_nerd_icons,
        input_border_style,
    );

    let results_area = chunks[1];

    if app.app_search_results.is_empty() {
        let msg = search_empty_msg(app.is_loading(), app.app_search_query.is_empty());
        draw_centered_msg(f, results_area, msg, mid);
        return;
    }

    let results_focused = focused && !app.app_search_input_active;
    let total = app.app_search_results.len();

    let make_row = |i: usize| -> RowItem {
        let item = &app.app_search_results[i];

        // Determine type label and icon from item metadata
        let (icon, type_label, icon_color) = if item.is_audio || item.item_type == "audio" {
            let icon = if app.use_nerd_icons { "  " } else { "▶ " };
            (icon, "song", accent)
        } else if item.item_type == "playlist" {
            let icon = if app.use_nerd_icons { "  " } else { "▸ " };
            (icon, "playlist", PLAYLIST_ACCENT)
        } else if item.has_items {
            let icon = if app.use_nerd_icons { "  " } else { "▸ " };
            (icon, "folder", Color::Rgb(100, 200, 180))
        } else {
            let icon = if app.use_nerd_icons { "  " } else { "▸ " };
            (icon, item.item_type.as_str(), mid)
        };

        RowItem {
            thumb_url: item.artwork_url.clone(),
            line1: Line::from(vec![
                Span::styled(icon, Style::default().fg(icon_color)),
                Span::styled(item.name.clone(), Style::default().fg(TEXT_FG)),
            ]),
            line2: Line::from(Span::styled(
                type_label.to_string(),
                Style::default().fg(mid),
            )),
            duration: None,
        }
    };

    draw_windowed_rows(
        f,
        app,
        results_area,
        total,
        make_row,
        app.main_selected,
        results_focused,
        state,
        thumbnails,
    );
}

/// A heading of the Help panel and its keys.
type HelpSection = (&'static str, &'static [(&'static str, &'static str)]);

const HELP_LEFT: &[HelpSection] = &[
    (
        "Navigation",
        &[
            ("j / ↓", "Move down"),
            ("k / ↑", "Move up"),
            ("PgDn / PgUp", "Move by a page"),
            ("Home / End", "Jump to top / bottom"),
            ("g + letter", "Jump to entries with that letter"),
            ("Enter / l", "Open, or show an item's actions"),
            ("Esc / h", "Back"),
            ("← / →", "Focus sidebar / list"),
            ("Tab", "Switch between sidebar and list"),
            ("1–8", "Open a sidebar section"),
        ],
    ),
    (
        "Playback",
        &[
            ("Space", "Play / pause"),
            ("S", "Stop"),
            ("n / p", "Next / previous track"),
            (", / .", "Back / forward 10 seconds"),
            ("+ / -", "Volume up / down"),
            ("m", "Mute / unmute"),
            ("s", "Toggle shuffle"),
            ("r", "Repeat: off → song → queue → ∞"),
            ("z", "Sleep timer"),
        ],
    ),
];

const HELP_RIGHT: &[HelpSection] = &[
    (
        "Library & Queue",
        &[
            ("a", "Add selected item to queue"),
            ("d / Del", "Remove selected item from queue"),
            ("x", "Clear queue"),
            ("J / K", "Move song down / up in queue"),
            ("w", "Save queue as playlist"),
            ("o / O", "Go to the song's album / artist"),
            ("/", "Filter the list (Esc clears)"),
        ],
    ),
    (
        "Search",
        &[("[ / ]", "Previous / next scope"), ("Tab", "Next scope while typing")],
    ),
    (
        "Players",
        &[
            ("Enter", "Select player / toggle Global vol"),
            ("← / →", "Volume down / up"),
            ("s", "Sync with other players"),
            ("t", "Power on / off"),
        ],
    ),
    (
        "App",
        &[
            ("`", "Toggle Big Art Mode"),
            ("c", "Open server configuration"),
            ("?", "Show this help"),
            ("q / Ctrl-c", "Quit"),
            ("Esc Esc", "Ask whether to quit"),
        ],
    ),
];

fn draw_help(f: &mut Frame, app: &App, area: Rect) {
    let raw_accent = app.effective_accent();
    let accent = focus_border_color(raw_accent);
    let mid = mid_accent_color(raw_accent);
    let focused = !app.focus_sidebar;
    let border_style = if focused {
        Style::default().fg(accent)
    } else {
        Style::default().fg(unfocus_border_color(raw_accent))
    };
    let block = styled_block(" Keyboard Shortcuts ", border_style, accent).title(version_title());
    let inner = render_bordered_panel(f, block, area);

    // Two columns when nothing has to wrap for it, else one below the other.
    let (left_w, right_w) = (help_width(HELP_LEFT) + 2, help_width(HELP_RIGHT));
    let (left, right, left_w) = if left_w + right_w <= inner.width as usize {
        (help_lines(HELP_LEFT, left_w, accent, mid), help_lines(HELP_RIGHT, right_w, accent, mid), left_w as u16)
    } else {
        let all = [HELP_LEFT, HELP_RIGHT].concat();
        (help_lines(&all, inner.width as usize, accent, mid), vec![], inner.width)
    };
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(left_w), Constraint::Min(0)])
        .split(inner);

    let content_lines = left.len().max(right.len()) as u16;
    let visible = inner.height;
    app.page_rows.set(visible as usize);
    let max_scroll = content_lines.saturating_sub(visible);
    app.help_max_scroll.set(max_scroll);
    let scroll = app.help_scroll.min(max_scroll);

    f.render_widget(Paragraph::new(left).scroll((scroll, 0)), cols[0]);
    f.render_widget(Paragraph::new(right).scroll((scroll, 0)), cols[1]);

    if content_lines > visible {
        let scroll_area = Rect::new(
            area.x + area.width.saturating_sub(1),
            inner.y,
            1,
            inner.height,
        );
        let mut ss = ScrollbarState::new((max_scroll + 1) as usize)
            .position(scroll as usize)
            .viewport_content_length(visible as usize);
        let (track_style, thumb_style) = scrollbar_accent_styles(app.effective_accent(), focused);
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .thumb_symbol("║")
            .track_symbol(Some("│"))
            .begin_symbol(None)
            .end_symbol(None)
            .track_style(track_style)
            .thumb_style(thumb_style);
        f.render_stateful_widget(scrollbar, scroll_area, &mut ss);
    }
}

/// Columns the Help panel's key names take, with their indent.
const HELP_KEY_W: usize = 15;

/// Columns `sections` need so that no description wraps.
fn help_width(sections: &[HelpSection]) -> usize {
    let descs = sections.iter().flat_map(|(_, keys)| keys.iter().map(|(_, d)| d.chars().count()));
    HELP_KEY_W + descs.max().unwrap_or(0)
}

/// The Help text for `sections`, wrapped to `width` columns.
fn help_lines(sections: &[HelpSection], width: usize, accent: Color, mid: Color) -> Vec<Line<'static>> {
    let mut lines = vec![];
    for (title, keys) in sections {
        if !lines.is_empty() {
            lines.push(Line::from(""));
        }
        lines.push(Line::styled(*title, Style::default().fg(accent).add_modifier(Modifier::BOLD)));
        for (key, desc) in *keys {
            for (i, part) in wrap_words(desc, width.saturating_sub(HELP_KEY_W)).into_iter().enumerate() {
                let key = if i == 0 { format!("  {key}") } else { String::new() };
                lines.push(Line::from(vec![
                    Span::styled(format!("{key:<HELP_KEY_W$}"), Style::default().fg(TEXT_FG)),
                    Span::styled(part, Style::default().fg(mid)),
                ]));
            }
        }
    }
    lines
}

/// Split `text` between words into lines of at most `width` characters. A longer word gets a line
/// of its own.
fn wrap_words(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split(' ') {
        let line = lines.last_mut().unwrap();
        if line.is_empty() {
            line.push_str(word);
        } else if line.chars().count() + 1 + word.chars().count() <= width {
            line.push(' ');
            line.push_str(word);
        } else {
            lines.push(word.to_string());
        }
    }
    lines
}

/// A key and what it does, for the footer.
type Hint = (&'static str, &'static str);

/// The footer's hints for whatever has the keyboard, most useful first. The second list is always
/// shown in full; the first gives way from its end when the terminal is narrow.
fn footer_hints(app: &App) -> (Vec<Hint>, &'static [Hint]) {
    const TYPING: &[Hint] = &[("Ctrl-c", "quit")];
    const ANYWHERE: &[Hint] = &[("?", "help"), ("q", "quit")];
    let mut playback: Vec<Hint> = vec![("Spc", "play/pause"), ("n/p", "next/prev")];
    if app.now_playing.as_ref().is_some_and(|np| np.duration > 0.0) {
        playback.push((",/.", "seek"));
    }
    playback.push(("+/-", "vol"));

    if app.letter_jump {
        return (vec![("a-z", "jump to that letter"), ("Esc", "cancel")], TYPING);
    }
    if app.full_art_mode {
        // "exit art" stays first: that spot is clickable.
        let own = [("`", "exit art"), ("Enter", "play"), ("d", "remove")];
        return ([&own[..], &playback, &[("c", "config")]].concat(), ANYWHERE);
    }
    if matches!(app.main_view, MainView::Search) && app.search_input_active {
        return (vec![("Enter", "search"), ("Tab", "scope"), ("↓", "results")], TYPING);
    }
    if matches!(app.main_view, MainView::AppSearch { .. }) && app.app_search_input_active {
        return (vec![("Enter", "search"), ("↓", "results")], TYPING);
    }
    if app.local_filter.as_ref().is_some_and(|f| f.editing) {
        return (vec![("Enter", "to the list"), ("Esc", "clear filter")], TYPING);
    }

    let mut hints: Vec<Hint> = vec![];
    if app.local_filter.is_some() {
        hints.push(("Esc", "clear filter"));
    }
    let enter = ("Enter", enter_action(app));
    if app.focus_sidebar {
        hints.extend([("Enter", "open"), ("1-8", "jump")]);
    } else {
        match &app.main_view {
            MainView::MyMusic => hints.push(enter),
            MainView::RandomMix | MainView::DontStopTheMusic => hints.push(("Enter", "select")),
            MainView::Library(_) | MainView::Radio | MainView::Apps | MainView::Favourites => {
                hints.extend([enter, ("a", "add to queue"), ("/", "filter"), ("g", "letter")]);
                if matches!(app.main_view, MainView::Library(LibraryView::Tracks { .. })) {
                    hints.push(("o/O", "album/artist"));
                }
            }
            MainView::Queue if app.queue.is_empty() => {}
            MainView::Queue => {
                hints.extend([enter, ("d", "remove"), ("x", "clear"), ("/", "filter")]);
                hints.extend([("J/K", "move"), ("w", "save"), ("o/O", "album/artist")]);
            }
            MainView::Players => hints.extend([
                ("Enter", "select"),
                ("t", "power"),
                ("s", "sync"),
                ("←/→", "vol"),
                ("m", "mute"),
            ]),
            MainView::Help => hints.extend([("↑/↓", "scroll"), ("Esc", "back")]),
            MainView::Search => hints.extend([
                enter,
                ("a", "add to queue"),
                ("[/]", "scope"),
                ("→", "edit query"),
            ]),
            MainView::AppSearch { .. } => {
                hints.extend([enter, ("a", "add to queue"), ("→", "edit query")]);
            }
        }
    }
    hints.extend(playback);
    hints.extend([("`", "art mode"), ("z", "sleep"), ("c", "config")]);
    (hints, ANYWHERE)
}

/// What Enter does with the selected item: queue entries and playlists play at once, other songs
/// and streams open the action menu, and the rest is somewhere to go.
fn enter_action(app: &App) -> &'static str {
    let plays = match &app.main_view {
        MainView::Queue | MainView::Library(LibraryView::Playlists) => true,
        MainView::Library(LibraryView::Folder { .. }) => app
            .folder_items
            .get(app.main_selected)
            .is_some_and(|i| i.item_type == FolderItemType::Playlist),
        _ => false,
    };
    if plays {
        "play"
    } else if utils::is_main_item_playable(app) {
        "actions"
    } else {
        "open"
    }
}

/// Columns `hint_line` needs for `hints`.
fn hints_width(hints: &[Hint]) -> usize {
    let text: usize = hints.iter().map(|(k, a)| k.chars().count() + a.chars().count() + 3).sum();
    text + 2 * hints.len().saturating_sub(1)
}

/// As many of `hints` as fit in `width` columns in front of all of `always`.
fn fit_hints(mut hints: Vec<Hint>, always: &[Hint], width: usize) -> Vec<Hint> {
    while !hints.is_empty() && hints_width(&hints) + 2 + hints_width(always) > width {
        hints.pop();
    }
    hints.extend(always);
    hints
}

/// The bottom line: the current status message, else the keys that work here.
fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    let line = if let Some(msg) = &app.status_message {
        let style = if msg.is_error {
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Green)
        };
        Line::styled(msg.text.clone(), style)
    } else {
        let (hints, always) = footer_hints(app);
        let hints = fit_hints(hints, always, area.width as usize);
        hint_line(&hints, app.effective_accent(), app.use_nerd_icons)
    };
    f.render_widget(Paragraph::new(line), area);
}

/// Builds a styled hint line: keys are rendered as dark-background chips, descriptions beside them.
/// In nerd mode the chips use pill rounded endcaps.
fn hint_line(pairs: &[Hint], accent: Option<[u8; 3]>, nerd: bool) -> Line<'static> {
    let dim = mid_accent_color(accent);
    let chip_bg = btn_bg_color(accent);
    let mut spans: Vec<Span<'static>> = Vec::new();
    for (i, (key, action)) in pairs.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled("  ", Style::default().fg(dim)));
        }
        if nerd {
            spans.push(pill_endcap_left(chip_bg, true));
            spans.push(Span::styled(
                key.to_string(),
                Style::default().fg(Color::White).bg(chip_bg),
            ));
            spans.push(pill_endcap_right(chip_bg, true));
        } else {
            spans.push(Span::styled(
                format!(" {key} "),
                Style::default().fg(Color::White).bg(chip_bg),
            ));
        }
        spans.push(Span::styled(format!(" {action}"), Style::default().fg(dim)));
    }
    Line::from(spans)
}

/// Rounded bordered block for the Now Playing panel: left + center titles always, plus an
/// optional right title (volume/globe), all bordered in `color`.
fn now_playing_block<'a>(
    color: Color,
    left: Line<'a>,
    center: Line<'a>,
    right: Option<Line<'a>>,
) -> Block<'a> {
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(color))
        .title(left)
        .title(center);
    if let Some(right) = right {
        block = block.title(right);
    }
    block
}

/// Title of the Now Playing panel, with the time left on the sleep timer.
fn now_playing_title(app: &App, width: u16) -> String {
    match app.now_playing.as_ref().and_then(|np| np.sleep_in) {
        // The player's name is in the middle of the same line.
        Some(secs) if width < 80 => format!(" Sleep {}m ", (secs / 60.0).ceil()),
        Some(secs) => format!(" Now Playing · sleep {}m ", (secs / 60.0).ceil()),
        None => " Now Playing ".to_string(),
    }
}

fn draw_statusbar(f: &mut Frame, app: &App, area: Rect, album_art: Option<&mut StatefulProtocol>) {
    let player_name = app
        .active_player
        .as_ref()
        .and_then(|id| app.players.iter().find(|p| &p.playerid == id))
        .map(|p| p.name.clone())
        .unwrap_or_else(|| "Now Playing".to_string());
    let mid = mid_accent_color(app.effective_accent());
    let accent = focus_border_color(app.effective_accent());
    let player_icon = icon_player_dot(app.use_nerd_icons);
    let left_title = Line::styled(now_playing_title(app, area.width), Style::default().fg(accent));
    let center_title = Line::from(vec![
        Span::styled(format!(" {} ", player_icon), Style::default().fg(mid)),
        Span::styled(format!("{} ", player_name), Style::default().fg(accent)),
    ])
    .alignment(Alignment::Center);
    let right_title = app.now_playing.as_ref().map(|np| {
        let vol_icon = icon_vol_or_mute(app.use_nerd_icons, np.volume);
        let globe = if app.global_volume_control {
            icon_globe(app.use_nerd_icons)
        } else {
            ""
        };
        Line::from(vec![
            Span::styled(format!(" {} ", vol_icon), Style::default().fg(mid)),
            Span::styled(format!("{}%", np.volume), Style::default().fg(accent)),
            Span::styled(
                if globe.is_empty() { " ".to_string() } else { format!(" {} ", globe) },
                Style::default().fg(accent),
            ),
        ])
        .alignment(Alignment::Right)
    });
    let block = now_playing_block(accent, left_title, center_title, right_title);
    let inner = render_bordered_panel(f, block, area);

    let Some(np) = &app.now_playing else {
        let msg = Paragraph::new("No player selected — press → then navigate to Players")
            .style(Style::default().fg(Color::DarkGray));
        f.render_widget(msg, inner);
        return;
    };

    let (art, info) = split_statusbar(app, inner);

    if let Some(proto) = album_art {
        let img = StatefulImage::<StatefulProtocol>::default().resize(Resize::Scale(None));
        f.render_stateful_widget(img, art, proto);
    }

    draw_now_playing_info(f, app, np, info, false);
}

fn draw_now_playing_info(f: &mut Frame, app: &App, np: &NowPlaying, area: Rect, bigscreen: bool) {
    // Controls and progress bar are pinned to the bottom; metadata fills the top.
    let rows = if bigscreen {
        Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1), // [0] title
                Constraint::Length(1), // [1] artist
                Constraint::Length(1), // [2] album
                Constraint::Length(1), // [3] empty line
                Constraint::Length(1), // [4] player + volume
                Constraint::Min(0),    // [5] flexible spacer
                Constraint::Length(1), // [6] playback controls
                Constraint::Length(1), // [7] empty line
                Constraint::Length(1), // [8] progress bar
            ])
            .split(area)
            .to_vec()
    } else {
        statusbar_info_rows(area).to_vec()
    };
    let ctrl_row = if bigscreen { 6 } else { 4 };
    let progress_row = if bigscreen { 8 } else { 6 };
    let indent: &str = if bigscreen { " " } else { "" };
    let raw_accent = app.effective_accent();
    let mid = mid_accent_color(raw_accent);

    let play_icon = if app.use_nerd_icons {
        if np.is_playing {
            "\u{F04B}"
        } else {
            "\u{F04C}"
        } // nf-fa-play / nf-fa-pause
    } else if np.is_playing {
        "▶"
    } else {
        "⏸"
    };
    let shuffle_icon = if np.shuffle > 0 {
        if app.use_nerd_icons {
            " \u{F074}"
        } else {
            " ⇌"
        } // nf-fa-random
    } else {
        ""
    };
    let repeat_icon = if app.use_nerd_icons {
        match np.repeat {
            1 => " \u{F01E}1", // repeat single track
            2 => " \u{F01E}",  // repeat queue
            3 => " \u{221E}",  // don't stop the music
            _ => "",
        }
    } else {
        match np.repeat {
            1 => " ↺1", // repeat single track
            2 => " ↺",  // repeat queue
            3 => " ∞",  // don't stop the music
            _ => "",
        }
    };

    let accent = focus_border_color(raw_accent);
    let queue_pos = match (np.playlist_cur_index, np.playlist_tracks) {
        (Some(idx), Some(total)) => format!("  ({}/{})", idx + 1, total),
        _ => String::new(),
    };
    let title_line = Line::from(vec![
        Span::raw(indent),
        Span::styled(format!("{} ", play_icon), Style::default().fg(Color::Green)),
        Span::styled(
            np.title.clone(),
            Style::default()
                .fg(accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(queue_pos, Style::default().fg(Color::DarkGray)),
        Span::styled(
            format!("{}{}", shuffle_icon, repeat_icon),
            Style::default().fg(Color::DarkGray),
        ),
    ]);
    f.render_widget(Paragraph::new(title_line), rows[0]);
    // Radio often has no artist or album: leave such a line out rather than show a bare label.
    let mut details: Vec<(&str, String)> = vec![];
    if !np.artist.is_empty() {
        let label = if app.use_nerd_icons { "  \u{F007} " } else { "  by " }; // nf-fa-user
        details.push((label, np.artist.clone()));
    }
    if !np.album.is_empty() {
        let label = if app.use_nerd_icons { "  \u{F025} " } else { "  from " }; // nf-fa-headphones
        let text = match np.year {
            Some(y) => format!("{} ({})", np.album, y),
            None => np.album.clone(),
        };
        details.push((label, text));
    }
    let mut lines = details.into_iter().map(|(label, text)| {
        vec![
            Span::raw(indent),
            Span::styled(label, Style::default().fg(mid)),
            Span::styled(text, Style::default().fg(accent)),
        ]
    });
    if rows[2].height == 0 {
        f.render_widget(Paragraph::new(Line::from(lines.flatten().collect::<Vec<_>>())), rows[1]);
    } else {
        for row in [rows[1], rows[2]] {
            f.render_widget(Paragraph::new(Line::from(lines.next().unwrap_or_default())), row);
        }
    }

    if bigscreen {
        let player_name = app
            .active_player
            .as_ref()
            .and_then(|id| app.players.iter().find(|p| &p.playerid == id))
            .map(|p| p.name.as_str())
            .unwrap_or("—");
        let vol_icon = icon_vol_or_mute(app.use_nerd_icons, np.volume);
        let globe_icon = if app.global_volume_control {
            icon_globe(app.use_nerd_icons)
        } else {
            ""
        };
        let player_vol_line = Line::from(vec![
            Span::styled(
                if app.use_nerd_icons {
                    " \u{f075a} "
                } else {
                    " ▶ "
                },
                Style::default().fg(mid),
            ),
            Span::styled(player_name.to_string(), Style::default().fg(accent)),
            Span::styled(format!("  {} ", vol_icon), Style::default().fg(mid)),
            Span::styled(format!("{}%", np.volume), Style::default().fg(accent)),
            Span::styled(globe_icon, Style::default().fg(accent)),
        ]);
        f.render_widget(Paragraph::new(player_vol_line), rows[4]);
    }

    // Playback control buttons: Prev | Play/Pause | Stop | Next  Shuffle | Repeat
    {
        let ctrl = rows[ctrl_row];
        let ctrl_x = ctrl.x + if bigscreen { 1 } else { 0 };
        let ctrl_max_x = ctrl.x + ctrl.width;
        let play_pause_icon = if app.use_nerd_icons {
            if np.is_playing {
                "\u{F04C}"
            } else {
                "\u{F04B}"
            } // nf-fa-pause / nf-fa-play
        } else if np.is_playing {
            "‖"
        } else {
            "▶"
        };
        let prev_icon = if app.use_nerd_icons { "\u{F048}" } else { "«" }; // nf-fa-step-backward
        let stop_icon = if app.use_nerd_icons {
            "\u{F04D}"
        } else {
            "■"
        }; // nf-fa-stop
        let next_icon = if app.use_nerd_icons { "\u{F051}" } else { "»" }; // nf-fa-step-forward
        let btn_w: u16 = 3;
        let gap: u16 = 1;
        let sep: u16 = 2;
        let media_icons = [prev_icon, play_pause_icon, stop_icon, next_icon];
        for (i, icon) in media_icons.iter().enumerate() {
            let x = ctrl_x + (i as u16) * (btn_w + gap);
            if x + btn_w > ctrl_max_x {
                break;
            }
            f.render_widget(
                pill_button(
                    icon,
                    focus_border_color(raw_accent),
                    btn_bg_color(raw_accent),
                    app.use_nerd_icons,
                ),
                Rect::new(x, ctrl.y, btn_w, 1),
            );
        }
        let shuf_icon = if app.use_nerd_icons {
            "\u{F074}"
        } else {
            "⇄"
        }; // nf-fa-random
        let shuffle_x = ctrl_x + 4 * (btn_w + gap) + sep;
        if shuffle_x + btn_w <= ctrl_max_x {
            let (sfg, sbg) = if np.shuffle > 0 {
                (
                    focus_border_color(raw_accent),
                    btn_active_bg_color(raw_accent),
                )
            } else {
                (
                    btn_dim_color(raw_accent),
                    btn_bg_color(raw_accent),
                )
            };
            f.render_widget(
                pill_button(shuf_icon, sfg, sbg, app.use_nerd_icons),
                Rect::new(shuffle_x, ctrl.y, btn_w, 1),
            );
        }
        let repeat_x = shuffle_x + btn_w + gap;
        if repeat_x + btn_w <= ctrl_max_x {
            let (rfg, rbg) = match np.repeat {
                1..=3 => (
                    focus_border_color(raw_accent),
                    btn_active_bg_color(raw_accent),
                ),
                _ => (btn_dim_color(raw_accent), btn_bg_color(raw_accent)),
            };
            let rect = Rect::new(repeat_x, ctrl.y, btn_w, 1);
            if app.use_nerd_icons {
                // Single-glyph pill — distinct glyphs for single-track vs queue repeat.
                let rep_icon = match np.repeat {
                    1 => "\u{f0458}", // mdi repeat-once (single track)
                    3 => "∞",         // repeat-all / infinite
                    _ => "\u{f0456}", // mdi repeat (queue + off)
                };
                f.render_widget(pill_button(rep_icon, rfg, rbg, true), rect);
            } else {
                let rep_btn = match np.repeat {
                    1 => " ↺1",
                    3 => " ∞ ",
                    _ => " ↺ ",
                };
                f.render_widget(
                    Paragraph::new(rep_btn).style(Style::default().fg(rfg).bg(rbg)),
                    rect,
                );
            }
        }
        let vol_down_x = repeat_x + btn_w + sep;
        if vol_down_x + btn_w <= ctrl_max_x {
            let vol_down_icon = if app.use_nerd_icons {
                "\u{F027}"
            } else {
                "−"
            }; // nf-fa-volume-down
            f.render_widget(
                pill_button(
                    vol_down_icon,
                    focus_border_color(raw_accent),
                    btn_bg_color(raw_accent),
                    app.use_nerd_icons,
                ),
                Rect::new(vol_down_x, ctrl.y, btn_w, 1),
            );
        }
        let vol_up_x = vol_down_x + btn_w + gap;
        if vol_up_x + btn_w <= ctrl_max_x {
            let vol_up_icon = if app.use_nerd_icons { "\u{F028}" } else { "+" }; // nf-fa-volume-up
            f.render_widget(
                pill_button(
                    vol_up_icon,
                    focus_border_color(raw_accent),
                    btn_bg_color(raw_accent),
                    app.use_nerd_icons,
                ),
                Rect::new(vol_up_x, ctrl.y, btn_w, 1),
            );
        }
    }

    let pct = if np.duration > 0.0 {
        ((np.elapsed / np.duration) * 100.0).clamp(0.0, 100.0) as usize
    } else {
        0
    };
    let prog = rows[progress_row];
    let prog_x = prog.x + if bigscreen { 1 } else { 0 };
    let prog_w = prog.width.saturating_sub(if bigscreen { 2 } else { 1 });
    // Reserve columns for pill endcaps (nerd: left+right = 2 cols; plain: left space = 1 col)
    let endcap_cols: u16 = if app.use_nerd_icons { 2 } else { 1 };
    let bar_w = prog_w.saturating_sub(endcap_cols) as usize;
    let filled = pct * bar_w / 100;

    let elapsed = format_duration(np.elapsed);
    let time = if np.duration > 0.0 {
        format!("{} / {}", elapsed, format_duration(np.duration))
    } else if np.track_id.is_some() {
        format!("{elapsed} · LIVE") // a stream has no length
    } else {
        elapsed
    };
    let tw = time.chars().count();

    // Right-align time text over the progress bar; blend colors at the fill boundary
    let text_start = bar_w.saturating_sub(tw);
    let pure_filled = text_start.min(filled);
    let pure_unfilled = text_start.saturating_sub(filled);
    let over_filled = filled.saturating_sub(text_start).min(tw);

    let text_bytes: Vec<char> = time.chars().collect();
    let over_filled_text: String = text_bytes[..over_filled].iter().collect();
    let over_unfilled_text: String = text_bytes[over_filled..].iter().collect();

    let (accent, track_color) = match raw_accent {
        Some([r, g, b]) => (
            Color::Rgb(r, g, b),
            Color::Rgb(
                (r as u16 * 25 / 100 + 20).min(255) as u8,
                (g as u16 * 25 / 100 + 20).min(255) as u8,
                (b as u16 * 25 / 100 + 30).min(255) as u8,
            ),
        ),
        None => (Color::Yellow, Color::Rgb(55, 55, 70)),
    };
    let left_cap_color = if pct > 0 { accent } else { track_color };
    let right_cap_color = if filled >= bar_w { accent } else { track_color };
    let bar = if app.use_nerd_icons && filled > 0 && filled < bar_w {
        // Inner pill right-cap at the fill boundary: replaces the last filled cell so the
        // filled indicator is pill-shaped (rounded right edge) against the track background.
        let inner_cap = Span::styled("\u{e0b4}", Style::default().fg(accent).bg(track_color));
        if filled <= text_start {
            // Fill boundary sits before the time text — clean cap placement.
            Line::from(vec![
                pill_endcap_left(left_cap_color, true),
                Span::styled(" ".repeat(filled.saturating_sub(1)), Style::default().bg(accent)),
                inner_cap,
                Span::styled(" ".repeat(pure_unfilled), Style::default().bg(track_color)),
                Span::styled(over_unfilled_text, Style::default().bg(track_color).fg(PROGRESS_TEXT_OVERLAY)),
                pill_endcap_right(right_cap_color, true),
            ])
        } else {
            // Fill boundary falls within the time text — cap appears mid-text at the boundary.
            let pre_cap: String = text_bytes[..over_filled.saturating_sub(1)].iter().collect();
            Line::from(vec![
                pill_endcap_left(left_cap_color, true),
                Span::styled(" ".repeat(pure_filled), Style::default().bg(accent)),
                Span::styled(pre_cap, Style::default().bg(accent).fg(Color::Black).add_modifier(Modifier::BOLD)),
                inner_cap,
                Span::styled(over_unfilled_text, Style::default().bg(track_color).fg(PROGRESS_TEXT_OVERLAY)),
                pill_endcap_right(right_cap_color, true),
            ])
        }
    } else {
        Line::from(vec![
            pill_endcap_left(left_cap_color, app.use_nerd_icons),
            Span::styled(" ".repeat(pure_filled), Style::default().bg(accent)),
            Span::styled(" ".repeat(pure_unfilled), Style::default().bg(track_color)),
            Span::styled(
                over_filled_text,
                Style::default()
                    .bg(accent)
                    .fg(Color::Black)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                over_unfilled_text,
                Style::default()
                    .bg(track_color)
                    .fg(PROGRESS_TEXT_OVERLAY),
            ),
            pill_endcap_right(right_cap_color, app.use_nerd_icons),
        ])
    };
    let progress_rect = Rect::new(prog_x, prog.y, prog_w, prog.height);
    f.render_widget(Paragraph::new(bar), progress_rect);
}

/// Returns the number of terminal columns the album art will actually occupy after
/// proportional scaling, replicating ratatui-image's `Resize::Scale` logic.
/// Falls back to half the available width when image dimensions are unknown.
fn art_rendered_cols(app: &App, area: Rect) -> u16 {
    let Some((img_w, img_h)) = app.art_image_size else {
        return area.width / 2;
    };
    if img_w == 0 || img_h == 0 {
        return area.width / 2;
    }
    let (fw, fh) = app.font_size;
    if fw == 0 || fh == 0 {
        return area.width / 2;
    }
    let avail_w_px = area.width as u32 * fw as u32;
    let avail_h_px = area.height as u32 * fh as u32;
    let wratio = avail_w_px as f64 / img_w as f64;
    let hratio = avail_h_px as f64 / img_h as f64;
    let ratio = wratio.min(hratio);
    let rendered_w_px = (img_w as f64 * ratio).round() as u32;
    let rendered_cols = (rendered_w_px as f32 / fw as f32).ceil() as u16;
    rendered_cols.min(area.width)
}

fn draw_full_art_mode(
    f: &mut Frame,
    app: &App,
    area: Rect,
    album_art: Option<&mut StatefulProtocol>,
    main_state: &mut ListState,
    thumbnails: &mut HashMap<String, StatefulProtocol>,
) {
    // Outer: content row | footer
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(area);

    let content_area = outer[0];
    let footer_area = outer[1];

    // Compute how many columns the image will actually occupy after proportional scaling,
    // so the right panel can claim any leftover space.
    let image_col_w = art_rendered_cols(app, content_area);

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(image_col_w), Constraint::Min(1)])
        .split(content_area);

    let image_area = cols[0];
    let info_area = cols[1];

    if let Some(proto) = album_art {
        let img = StatefulImage::<StatefulProtocol>::default().resize(Resize::Scale(None));
        f.render_stateful_widget(img, image_area, proto);
    } else {
        let placeholder = Paragraph::new("♪")
            .style(Style::default().fg(Color::DarkGray))
            .alignment(Alignment::Center);
        f.render_widget(placeholder, image_area);
    }

    let info_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(8), Constraint::Min(1)])
        .split(info_area);

    let fc = focus_border_color(app.effective_accent());
    let mid = mid_accent_color(app.effective_accent());
    let player_name = app
        .active_player
        .as_ref()
        .and_then(|id| app.players.iter().find(|p| &p.playerid == id))
        .map(|p| p.name.clone())
        .unwrap_or_else(|| "Now Playing".to_string());
    let player_icon = icon_player_dot(app.use_nerd_icons);
    let left_title = Line::styled(now_playing_title(app, info_area.width), Style::default().fg(fc));
    let center_title = Line::from(vec![
        Span::styled(format!(" {} ", player_icon), Style::default().fg(mid)),
        Span::styled(format!("{} ", player_name), Style::default().fg(fc)),
    ])
    .alignment(Alignment::Center);
    let right_title = app.now_playing.as_ref().map(|np| {
        let vol_icon = icon_vol_or_mute(app.use_nerd_icons, np.volume);
        let globe = if app.global_volume_control {
            icon_globe(app.use_nerd_icons)
        } else {
            ""
        };
        Line::from(vec![
            Span::styled(format!(" {} ", vol_icon), Style::default().fg(mid)),
            Span::styled(format!("{}%", np.volume), Style::default().fg(fc)),
            Span::styled(
                if globe.is_empty() { " ".to_string() } else { format!(" {} ", globe) },
                Style::default().fg(fc),
            ),
        ])
        .alignment(Alignment::Right)
    });
    let np_block = now_playing_block(fc, left_title, center_title, right_title);
    let np_inner = np_block.inner(info_rows[0]);
    f.render_widget(np_block, info_rows[0]);

    if let Some(np) = &app.now_playing {
        draw_now_playing_info(f, app, np, np_inner, false);
    } else {
        let msg = Paragraph::new("No player selected — press → then navigate to Players")
            .style(Style::default().fg(Color::DarkGray));
        f.render_widget(msg, np_inner);
    }

    draw_queue(f, app, info_rows[1], main_state, thumbnails);

    draw_footer(f, app, footer_area);
}

fn draw_disconnected_overlay(f: &mut Frame, area: Rect, state: &ConnectionState) {
    let msg = match state {
        ConnectionState::Disconnected => " Disconnected from Lyrion server ",
        ConnectionState::Reconnecting => " Reconnecting to Lyrion server... ",
        ConnectionState::AuthFailed => " Authentication failed — press c to edit config ",
        ConnectionState::Connected => return,
    };

    let w = (msg.chars().count() as u16 + 2).max(area.width * 40 / 100);
    let popup_area = centered_rect_abs(w, 3, area);
    f.render_widget(Clear, popup_area);
    let p = Paragraph::new(msg)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::Red)),
        )
        .alignment(Alignment::Center)
        .style(Style::default().fg(Color::Red).add_modifier(Modifier::BOLD));
    f.render_widget(p, popup_area);
}

fn breadcrumb_str<'a>(stack: impl Iterator<Item = &'a str>, current: &'a str) -> String {
    let parts: Vec<&str> = stack.chain(std::iter::once(current)).collect();
    parts.join(" › ")
}

/// Core windowed renderer for a two-row-per-item list with thumbnails: computes the visible
/// window, draws each row (thumbnail + line1 with optional right-aligned duration + line2), and
/// a right-edge scrollbar when the list overflows. Operates on `rows_area` — the already
/// border-inset rectangle the rows occupy — so callers that own their own block/input chrome
/// (search views) and the bordered-panel wrapper (`draw_two_row_list`) share one implementation.
/// The scrollbar lands on the column just past `rows_area` (the panel's right border).
#[allow(clippy::too_many_arguments)]
fn draw_windowed_rows(
    f: &mut Frame,
    app: &App,
    rows_area: Rect,
    total: usize,
    make_row: impl Fn(usize) -> RowItem,
    selected: usize,
    focused: bool,
    state: &mut ListState,
    thumbnails: &mut HashMap<String, StatefulProtocol>,
) {
    let visible = ((rows_area.height / 2) as usize).max(1);
    app.page_rows.set(visible);
    let offset = sync_scroll_offset(state, selected, visible, total);

    let text_x = rows_area.x + THUMB_W + THUMB_SEP;
    let text_w = rows_area.width.saturating_sub(THUMB_W + THUMB_SEP);

    for (vis_i, item_i) in (offset..).zip(0usize..) {
        if vis_i >= total {
            break;
        }
        let y = rows_area.y + (item_i as u16) * 2;
        if y + 1 >= rows_area.y + rows_area.height {
            break;
        }

        let mut item = make_row(vis_i);
        let is_sel = vis_i == selected;
        if is_sel {
            // The accent-tinted second line all but vanishes on the cursor's background.
            for span in &mut item.line2.spans {
                span.style.fg = None;
            }
            // The cursor has a dark background whatever the theme, so plain text takes its colour.
            for span in item.line1.spans.iter_mut().filter(|s| s.style.fg == Some(TEXT_FG)) {
                span.style.fg = None;
            }
        }

        let (s1, s2) = if is_sel {
            cursor_styles(focused)
        } else {
            (Style::default(), Style::default())
        };

        let thumb_rect = Rect::new(rows_area.x, y, THUMB_W, 2);
        let thumb_bg = thumbnail_bg_color(is_sel, focused);
        render_thumbnail(
            f,
            thumbnails,
            item.thumb_url.as_deref(),
            thumb_rect,
            thumb_bg,
        );

        if let Some(dur) = item.duration.as_deref().filter(|d| !d.is_empty()) {
            let dur_w = dur.len() as u16;
            if dur_w < text_w {
                let title_w = text_w - dur_w;
                f.render_widget(
                    Paragraph::new(truncate_line_to_cols(item.line1.clone(), title_w)).style(s1),
                    Rect::new(text_x, y, title_w, 1),
                );
                f.render_widget(
                    Paragraph::new(dur).style(s2),
                    Rect::new(text_x + title_w, y, dur_w, 1),
                );
            } else {
                f.render_widget(
                    Paragraph::new(truncate_line_to_cols(item.line1.clone(), text_w)).style(s1),
                    Rect::new(text_x, y, text_w, 1),
                );
            }
        } else {
            f.render_widget(
                Paragraph::new(truncate_line_to_cols(item.line1.clone(), text_w)).style(s1),
                Rect::new(text_x, y, text_w, 1),
            );
        }
        f.render_widget(
            Paragraph::new(truncate_line_to_cols(item.line2.clone(), text_w)).style(s2),
            Rect::new(text_x, y + 1, text_w, 1),
        );
    }

    if total > visible {
        // Place on the right border column, just past the rows; skip the two corner cells.
        let scroll_area = Rect::new(rows_area.x + rows_area.width, rows_area.y, 1, rows_area.height);
        render_scrollbar(
            f,
            scroll_area,
            total.saturating_sub(visible),
            offset,
            visible,
            app.effective_accent(),
            focused,
        );
    }
}

/// Renders a two-row list, building only the rows in the visible window via `make_row`.
/// `total` is the full item count (drives the title count, scrollbar and bounds); rows are
/// constructed lazily so list length no longer affects per-frame cost (5k items == 20 items).
#[allow(clippy::too_many_arguments)]
fn draw_two_row_list(
    f: &mut Frame,
    app: &App,
    area: Rect,
    title: &str,
    total: usize,
    make_row: impl Fn(usize) -> RowItem,
    selected: usize,
    focused: bool,
    is_loading: bool,
    state: &mut ListState,
    thumbnails: &mut HashMap<String, StatefulProtocol>,
) {
    let accent = app.effective_accent();
    let border_style = if focused {
        Style::default().fg(focus_border_color(accent))
    } else {
        Style::default().fg(unfocus_border_color(accent))
    };
    let block = styled_block(title, border_style, focus_border_color(accent));

    if total == 0 {
        state.select(None);
        let msg = if is_loading {
            "  Loading..."
        } else {
            "(empty)"
        };
        f.render_widget(
            Paragraph::new(msg)
                .block(block)
                .style(Style::default().fg(Color::DarkGray)),
            area,
        );
        return;
    }

    let inner = render_bordered_panel(f, block, area);
    draw_windowed_rows(f, app, inner, total, make_row, selected, focused, state, thumbnails);
}

/// Render a left/right button pair into `row`, highlighting the one matching
/// `selected_button` (0 = left, 1 = right) with the accent background.
fn render_two_button_dialog(
    f: &mut Frame,
    row: Rect,
    selected_button: u8,
    accent_color: Color,
    left_label: &str,
    right_label: &str,
    nerd: bool,
) {
    let btn_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(row);
    render_pill_dialog_button(f, btn_cols[0], left_label, selected_button == 0, accent_color, nerd);
    render_pill_dialog_button(f, btn_cols[1], right_label, selected_button == 1, accent_color, nerd);
}

/// Render a single centered dialog button. In nerd mode it draws a rounded pill
/// (endcaps + padded label); otherwise the flat `[ Label ]` chip. Selected uses
/// the accent fill, unselected a muted pill background.
fn render_pill_dialog_button(
    f: &mut Frame,
    cell: Rect,
    label: &str,
    selected: bool,
    accent_color: Color,
    nerd: bool,
) {
    let line = if nerd {
        let bg = if selected { accent_color } else { PILL_BG_UNFOCUSED };
        let fg = if selected { Color::Black } else { Color::White };
        let mut label_style = Style::default().fg(fg).bg(bg);
        if selected {
            label_style = label_style.bold();
        }
        Line::from(vec![
            pill_endcap_left(bg, true),
            Span::styled(format!(" {} ", label), label_style),
            pill_endcap_right(bg, true),
        ])
    } else {
        let style = if selected {
            Style::default().fg(Color::Black).bg(accent_color).bold()
        } else {
            Style::default().fg(TEXT_FG)
        };
        Line::from(Span::styled(format!("[ {} ]", label), style))
    };
    f.render_widget(Paragraph::new(line).alignment(Alignment::Center), cell);
}

/// Render `block` into `area` and return its inner area. Pairs the two-step
/// "compute inner, then render border" dance used by every bordered panel/modal.
fn render_bordered_panel(f: &mut Frame, block: Block<'_>, area: Rect) -> Rect {
    let inner = block.inner(area);
    f.render_widget(block, area);
    inner
}

/// Render a vertical accent-tinted scrollbar into `scroll_area`. `content_len` is the
/// scrollable span (items beyond the visible window), `offset` the current top index, and
/// `visible` the number of items visible at once (used to size the thumb proportionally).
fn render_scrollbar(
    f: &mut Frame,
    scroll_area: Rect,
    content_len: usize,
    offset: usize,
    visible: usize,
    accent: Option<[u8; 3]>,
    focused: bool,
) {
    let mut ss = ScrollbarState::new(content_len + 1)
        .position(offset)
        .viewport_content_length(visible);
    let (track_style, thumb_style) = scrollbar_accent_styles(accent, focused);
    let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
        .thumb_symbol("║")
        .track_symbol(Some("│"))
        .begin_symbol(None)
        .end_symbol(None)
        .track_style(track_style)
        .thumb_style(thumb_style);
    f.render_stateful_widget(scrollbar, scroll_area, &mut ss);
}

/// Returns (track_style, thumb_style) for a scrollbar tinted from the accent color.
/// Uses focus/unfocus border color to match the surrounding panel border.
fn scrollbar_accent_styles(accent: Option<[u8; 3]>, focused: bool) -> (Style, Style) {
    let color = if focused {
        focus_border_color(accent)
    } else {
        unfocus_border_color(accent)
    };
    let style = Style::default().fg(color);
    (style, style)
}

fn format_duration(secs: f64) -> String {
    let s = secs as u64;
    let m = s / 60;
    let h = m / 60;
    if h > 0 {
        format!("{}:{:02}:{:02}", h, m % 60, s % 60)
    } else {
        format!("{}:{:02}", m, s % 60)
    }
}

/// Returns the queue widget rect in full art mode (right column, below the Now Playing block).
pub fn compute_full_art_queue_rect(area: Rect, app: &App) -> Rect {
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(area);
    let content_area = outer[0];
    let image_col_w = art_rendered_cols(app, content_area);
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(image_col_w), Constraint::Min(1)])
        .split(content_area);
    let info_area = cols[1];
    let info_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(8), Constraint::Min(1)])
        .split(info_area);
    info_rows[1]
}

/// Returns the eight clickable button rects in the big-screen (full art) controls row: [Prev, PlayPause, Stop, Next, Shuffle, Repeat, VolumeDown, VolumeUp].
pub fn compute_full_art_control_rects(area: Rect, app: &App) -> [Rect; 8] {
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(area);
    let content_area = outer[0];
    let image_col_w = art_rendered_cols(app, content_area);
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(image_col_w), Constraint::Min(1)])
        .split(content_area);
    let info_area = cols[1];
    let info_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(8), Constraint::Min(1)])
        .split(info_area);
    let np_inner = Rect::new(
        info_rows[0].x + 1,
        info_rows[0].y + 1,
        info_rows[0].width.saturating_sub(2),
        info_rows[0].height.saturating_sub(2),
    );
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // title
            Constraint::Length(1), // artist
            Constraint::Length(1), // album
            Constraint::Min(0),    // flexible spacer
            Constraint::Length(1), // controls
            Constraint::Length(1), // empty line
            Constraint::Length(1), // progress
        ])
        .split(np_inner);
    let ctrl = rows[4];
    let btn_w: u16 = 3;
    let gap: u16 = 1;
    let sep: u16 = 2;
    std::array::from_fn(|i| {
        let x = if i < 4 {
            ctrl.x + (i as u16) * (btn_w + gap)
        } else if i < 6 {
            ctrl.x + 4 * (btn_w + gap) + sep + ((i - 4) as u16) * (btn_w + gap)
        } else {
            // volume down (6) and volume up (7) after a second sep gap
            ctrl.x
                + 4 * (btn_w + gap)
                + sep
                + 2 * (btn_w + gap)
                + sep
                + ((i - 6) as u16) * (btn_w + gap)
        };
        Rect::new(x, ctrl.y, btn_w, 1)
    })
}

/// Returns the clickable progress-bar fill rect in big-screen (full art) mode.
pub fn compute_full_art_progress_rect(area: Rect, app: &App) -> Rect {
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(area);
    let content_area = outer[0];
    let image_col_w = art_rendered_cols(app, content_area);
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(image_col_w), Constraint::Min(1)])
        .split(content_area);
    let info_area = cols[1];
    let info_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(8), Constraint::Min(1)])
        .split(info_area);
    let np_inner = Rect::new(
        info_rows[0].x + 1,
        info_rows[0].y + 1,
        info_rows[0].width.saturating_sub(2),
        info_rows[0].height.saturating_sub(2),
    );
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // title
            Constraint::Length(1), // artist
            Constraint::Length(1), // album
            Constraint::Min(0),    // flexible spacer
            Constraint::Length(1), // controls
            Constraint::Length(1), // empty line
            Constraint::Length(1), // progress
        ])
        .split(np_inner);
    progress_fill_rect(rows[6], app.use_nerd_icons)
}

/// Returns the rect covering the "`:exit art`" footer hint at the bottom-left of big-screen mode.
pub fn compute_full_art_footer_exit_rect(area: Rect) -> Rect {
    let footer_y = area.y + area.height.saturating_sub(1);
    // "`" (1) + ":exit art" (9) = 10 chars; add 2 for padding
    Rect::new(area.x, footer_y, 12, 1)
}

fn compute_full_art_np_block_rect(area: Rect, app: &App) -> Rect {
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(area);
    let content_area = outer[0];
    let image_col_w = art_rendered_cols(app, content_area);
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(image_col_w), Constraint::Min(1)])
        .split(content_area);
    let info_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(8), Constraint::Min(1)])
        .split(cols[1]);
    info_rows[0]
}

/// Returns the rect covering the player name area in the Now Playing block border (centred title).
pub fn compute_full_art_footer_player_rect(area: Rect, app: &App) -> Rect {
    let np_rect = compute_full_art_np_block_rect(area, app);
    let player_icon = icon_player_dot(app.use_nerd_icons);
    let player_name = app
        .active_player
        .as_ref()
        .and_then(|id| app.players.iter().find(|p| &p.playerid == id))
        .map(|p| p.name.clone())
        .unwrap_or_else(|| "Now Playing".to_string());
    // Centred title " {player_icon} {player_name} ", placed between the corners as ratatui does.
    let w = Line::raw(format!(" {player_icon} {player_name} ")).width() as u16;
    let inner_w = np_rect.width.saturating_sub(2);
    Rect::new(np_rect.x + 1 + inner_w.saturating_sub(w) / 2, np_rect.y, w.min(inner_w), 1)
}

/// Returns the rect of the volume icon in the Now Playing block border (right title).
/// Returns None when there is no now-playing track.
pub fn compute_full_art_footer_vol_icon_rect(area: Rect, app: &App) -> Option<Rect> {
    app.now_playing.as_ref()?;
    let np_rect = compute_full_art_np_block_rect(area, app);
    let vol = app.now_playing.as_ref().map(|np| np.volume).unwrap_or(0);
    let vol_icon = icon_vol_or_mute(app.use_nerd_icons, vol);
    let vol_str = format!("{}%", vol);
    let globe = if app.global_volume_control {
        icon_globe(app.use_nerd_icons)
    } else {
        ""
    };
    let globe_part_w = if globe.is_empty() { 1usize } else { 1 + globe.chars().count() + 1 };
    // Right title (right-aligned): " {vol_icon} {vol%}{globe_part}"
    let right_title_w =
        1 + vol_icon.chars().count() + 1 + vol_str.chars().count() + globe_part_w;
    // Title ends at np_rect.x + np_rect.width - 2 (before right corner)
    let right_title_start_x =
        (np_rect.x + np_rect.width).saturating_sub(1 + right_title_w as u16);
    let x = right_title_start_x + 1; // skip leading space
    let w = (vol_icon.chars().count() + 1) as u16; // icon + trailing space
    if x + w > np_rect.x + np_rect.width {
        return None;
    }
    Some(Rect::new(x, np_rect.y, w, 1))
}

/// Returns the rect of the volume icon in the Now Playing statusbar block title (right title).
/// Returns None when there is no now-playing track.
pub fn compute_statusbar_vol_icon_rect(area: Rect, status_height: u16, app: &App) -> Option<Rect> {
    app.now_playing.as_ref()?;
    let title_rect = compute_statusbar_title_area(area, status_height);
    let vol = app.now_playing.as_ref().map(|np| np.volume).unwrap_or(0);
    let vol_icon = icon_vol_or_mute(app.use_nerd_icons, vol);
    let vol_str = format!("{}%", vol);
    let globe = if app.global_volume_control {
        icon_globe(app.use_nerd_icons)
    } else {
        ""
    };
    let globe_part_w = if globe.is_empty() { 1usize } else { 1 + globe.chars().count() + 1 };
    // Right title (right-aligned): " {vol_icon} {vol%}{globe_part}"
    let right_title_w =
        1 + vol_icon.chars().count() + 1 + vol_str.chars().count() + globe_part_w;
    // Title ends at title_rect.x + title_rect.width - 2 (before right corner)
    let right_title_start_x =
        (title_rect.x + title_rect.width).saturating_sub(1 + right_title_w as u16);
    let x = right_title_start_x + 1; // skip leading space
    let w = (vol_icon.chars().count() + 1) as u16; // icon + trailing space
    if x + w > title_rect.x + title_rect.width {
        return None;
    }
    Some(Rect::new(x, title_rect.y, w, 1))
}

/// Returns the left-column image area in full art mode.
pub fn compute_full_art_image_rect(area: Rect, app: &App) -> Rect {
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(area);
    let content_area = outer[0];
    let image_col_w = art_rendered_cols(app, content_area);
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(image_col_w), Constraint::Min(1)])
        .split(content_area);
    cols[0]
}

/// Returns the top border row of the Now Playing status bar (player name + volume title area).
pub fn compute_statusbar_title_area(area: Rect, status_height: u16) -> Rect {
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),
            Constraint::Length(status_height),
            Constraint::Length(1),
        ])
        .split(area);
    Rect::new(outer[1].x, outer[1].y, outer[1].width, 1)
}

/// Returns the album art column rect inside the Now Playing status bar.
pub fn compute_statusbar_art_rect(area: Rect, app: &App) -> Rect {
    statusbar_areas(area, app).0
}

/// Returns the rect for the song title row in the Now Playing status bar info column.
pub fn compute_statusbar_np_title_rect(area: Rect, app: &App) -> Rect {
    let (_, info) = statusbar_areas(area, app);
    Rect { height: 1, ..info }
}

pub fn compute_context_menu_rect(area: Rect, option_count: usize) -> Rect {
    centered_rect_abs(44, (option_count + 2) as u16, area)
}

/// `text` without emoji, cut to `cols` columns.
fn fit_title(text: &str, cols: usize) -> String {
    fit_to_cols(strip_emoji(text).trim(), cols).trim_end().to_string()
}

pub fn compute_save_queue_rect(area: Rect) -> Rect {
    centered_rect_abs(50, 5, area)
}

fn draw_save_queue(f: &mut Frame, app: &App, dialog: &crate::app::SaveQueue, area: Rect) {
    let popup = compute_save_queue_rect(area);
    f.render_widget(Clear, popup);
    let accent = focus_border_color(app.effective_accent());
    let block = styled_block(" Save queue as playlist ", Style::default().fg(accent), accent);
    let inner = render_bordered_panel(f, block, popup);
    let field = Rect::new(inner.x + 1, inner.y, inner.width.saturating_sub(2), inner.height.min(1));

    // Scrolled so that the cursor stays in view.
    let before: String = dialog.name.chars().take(dialog.cursor).collect();
    let cursor = Line::raw(before).width() as u16;
    let scroll = (cursor + 1).saturating_sub(field.width);
    f.render_widget(
        Paragraph::new(format!("{} ", dialog.name))
            .style(Style::default().add_modifier(Modifier::UNDERLINED))
            .scroll((0, scroll)),
        field,
    );
    f.set_cursor_position((field.x + cursor - scroll, field.y));

    let (note, color) = if dialog.replace {
        ("That playlist exists. Enter replaces it.", Color::Red)
    } else {
        ("Enter save   Esc cancel", mid_accent_color(app.effective_accent()))
    };
    if inner.height > 2 {
        let row = Rect::new(field.x, inner.y + 2, field.width, 1);
        f.render_widget(Paragraph::new(note).style(Style::default().fg(color)), row);
    }
}

fn draw_context_menu(f: &mut Frame, app: &App, area: Rect) {
    let Some(menu) = &app.context_menu else {
        return;
    };

    let popup = compute_context_menu_rect(area, menu.options.len());
    f.render_widget(Clear, popup);

    let accent = focus_border_color(app.effective_accent());
    let (pill_bg, pill_fg) = pill_colors(true);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(accent))
        .title_style(Style::default().fg(accent))
        .title(format!(" {} ", fit_title(&menu.title, popup.width.saturating_sub(4) as usize)));

    let inner = render_bordered_panel(f, block, popup);

    let last = menu.options.len() - 1;
    let items: Vec<ListItem> = menu
        .options
        .iter()
        .enumerate()
        .map(|(i, (_, o))| {
            if i == menu.selected {
                ListItem::new(Line::from(vec![
                    pill_endcap_left(pill_bg, app.use_nerd_icons),
                    Span::styled(
                        format!(" {} ", o),
                        Style::default()
                            .fg(pill_fg)
                            .add_modifier(Modifier::BOLD)
                            .bg(pill_bg),
                    ),
                    pill_endcap_right(pill_bg, app.use_nerd_icons),
                ]))
            } else if i == last {
                ListItem::new(Line::from(Span::styled(
                    format!("  {}", o),
                    Style::default().fg(Color::DarkGray),
                )))
            } else {
                ListItem::new(Line::from(Span::raw(format!("  {}", o))))
            }
        })
        .collect();

    let mut state = ListState::default();
    state.select(Some(menu.selected));

    let list = List::new(items)
        .highlight_style(Style::default())
        .highlight_symbol("");

    f.render_stateful_widget(list, inner, &mut state);
}

fn centered_rect_abs(width: u16, height: u16, area: Rect) -> Rect {
    let x = area.x + (area.width.saturating_sub(width)) / 2;
    let y = area.y + (area.height.saturating_sub(height)) / 2;
    Rect::new(x, y, width.min(area.width), height.min(area.height))
}

/// The config modal's outer rect: a fixed part plus one row per discovered server.
fn config_modal_popup(area: Rect, n_servers: usize) -> Rect {
    centered_rect_abs(54, 22 + n_servers as u16, area)
}

/// Returns (popup_rect, field_rects) where `field_rects[i]` is the clickable row for config
/// field index `i` (0=host … 10+N=image-protocol, with N discovered-server rows in between).
/// Must mirror `draw_config_modal`'s dynamic layout exactly so click hit-testing lands on the
/// same rows that are rendered. OK/Cancel are returned by `compute_config_modal_button_rects`.
pub fn compute_config_modal_rects(area: Rect, n_servers: usize) -> (Rect, Vec<Rect>) {
    let popup = config_modal_popup(area, n_servers);
    let inner_x = popup.x + 1;
    let inner_y = popup.y + 1;
    let inner_w = popup.width.saturating_sub(2);
    // Offsets mirror the renderer's constraint rows:
    //   [0] pad, [1] host, [2] port, [3] username, [4] password,
    //   [5] server-version (display-only), [6] auto-discover, [7] broadcast-mask,
    //   [8] scan-button, [9..8+N] discovered servers, [9+N] divider (not clickable),
    //   [10+N] nerd-icons, [11+N] disable-auto-colors, [12+N] accent-lightness,
    //   [13+N] image-protocol.
    let row = |off: u16| Rect::new(inner_x, inner_y + off, inner_w, 1);
    let mut rects = vec![
        row(1), // 0 host
        row(2), // 1 port
        row(3), // 2 username
        row(4), // 3 password
        row(6), // 4 auto-discover (row 5 is the version display, not clickable)
        row(7), // 5 broadcast-mask
        row(8), // 6 scan-button
    ];
    for j in 0..n_servers as u16 {
        rects.push(row(9 + j)); // 7+j discovered server
    }
    // [9+N] divider sits here (not clickable)
    rects.push(row(10 + n_servers as u16)); // 7+N nerd-icons
    rects.push(row(11 + n_servers as u16)); // 8+N disable-auto-colors
    rects.push(row(12 + n_servers as u16)); // 9+N accent-lightness
    rects.push(row(13 + n_servers as u16)); // 10+N image-protocol
    (popup, rects)
}

fn draw_confirm_clear_queue(
    f: &mut Frame,
    queue_len: usize,
    selected_button: u8,
    accent: Option<[u8; 3]>,
    nerd: bool,
) {
    let area = f.area();
    let popup = centered_rect_abs(44, 7, area);

    f.render_widget(Clear, popup);

    let ac = accent_to_color(accent);
    let block = styled_block(" Clear Queue ", Style::default().fg(ac), ac);
    let inner = render_bordered_panel(f, block, popup);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .split(inner);

    let song_word = if queue_len == 1 { "song" } else { "songs" };
    let msg = Paragraph::new(format!(
        "Remove {} {} from the queue?",
        queue_len, song_word
    ))
    .alignment(Alignment::Center)
    .style(Style::default().fg(TEXT_FG));
    f.render_widget(msg, rows[1]);

    render_two_button_dialog(f, rows[3], selected_button, ac, "OK", "Cancel", nerd);
}

/// Returns (popup_rect, [ok_button_rect, cancel_button_rect]).
pub fn compute_clear_queue_button_rects(area: Rect) -> (Rect, [Rect; 2]) {
    let popup = centered_rect_abs(44, 7, area);
    let inner_x = popup.x + 1;
    let inner_y = popup.y + 1;
    let inner_w = popup.width.saturating_sub(2);
    // Layout rows: pad(1), message(1), spacer(min→2), buttons(1) → buttons at offset 4
    let btn_y = inner_y + 4;
    let half_w = inner_w / 2;
    let ok_rect = Rect::new(inner_x, btn_y, half_w, 1);
    let cancel_rect = Rect::new(inner_x + half_w, btn_y, inner_w - half_w, 1);
    (popup, [ok_rect, cancel_rect])
}

fn draw_confirm_quit(f: &mut Frame, selected_button: u8, accent: Option<[u8; 3]>, nerd: bool) {
    let area = f.area();
    let popup = centered_rect_abs(44, 7, area);

    f.render_widget(Clear, popup);

    let ac = accent_to_color(accent);
    let block = styled_block(" Quit lyrtui ", Style::default().fg(ac), ac);
    let inner = render_bordered_panel(f, block, popup);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .split(inner);

    let msg = Paragraph::new("Close lyrtui?")
        .alignment(Alignment::Center)
        .style(Style::default().fg(TEXT_FG));
    f.render_widget(msg, rows[1]);

    render_two_button_dialog(f, rows[3], selected_button, ac, "Quit", "Cancel", nerd);
}

/// Returns (popup_rect, [quit_button_rect, cancel_button_rect]) for the quit dialog.
/// Same geometry as the clear-queue confirmation.
pub fn compute_quit_button_rects(area: Rect) -> (Rect, [Rect; 2]) {
    compute_clear_queue_button_rects(area)
}

/// Returns the rect covering the " Navigation " title text on the sidebar's top border.
pub fn compute_sidebar_nav_title_rect(area: Rect, status_height: u16) -> Rect {
    let (sidebar_area, _) = compute_areas(area, status_height);
    // ratatui renders a left-aligned block title starting one column in from the corner.
    let title_w = " Navigation ".chars().count() as u16;
    let w = title_w.min(sidebar_area.width.saturating_sub(1));
    Rect::new(sidebar_area.x + 1, sidebar_area.y, w, 1)
}

fn sync_modal_popup_height(n_players: usize) -> u16 {
    // border(2) + pad(1) + player_rows(n) + pad(1) + buttons(1) + hint(1) = n + 6
    (n_players as u16) + 6
}

fn draw_sync_modal(f: &mut Frame, modal: &SyncModal, accent: Option<[u8; 3]>, area: Rect) {
    let n = modal.other_players.len();
    let height = sync_modal_popup_height(n);
    let popup = centered_rect_abs(54, height, area);

    f.render_widget(Clear, popup);

    let ac = accent_to_color(accent);
    let title = format!(" Sync: {} ", modal.player_name);
    let block = styled_block(&title, Style::default().fg(ac), ac);
    let inner = render_bordered_panel(f, block, popup);

    // Layout: pad | player rows (n) | pad | buttons | hint
    let mut constraints = vec![Constraint::Length(1)];
    for _ in 0..n {
        constraints.push(Constraint::Length(1));
    }
    constraints.push(Constraint::Length(1)); // pad
    constraints.push(Constraint::Length(1)); // buttons
    constraints.push(Constraint::Length(1)); // hint

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(inner);

    // Player rows start at index 1
    for (i, player) in modal.other_players.iter().enumerate() {
        let row_idx = 1 + i;
        let checked = modal.checked.get(i).copied().unwrap_or(false);
        let is_sel = !modal.focus_buttons && modal.list_selected == i;

        let checkbox = if checked { "[x]" } else { "[ ]" };
        let check_fg = if checked { ac } else { Color::DarkGray };
        let row_bg = if is_sel { PILL_BG_FOCUSED } else { Color::Reset };
        let name_fg = if is_sel { PILL_FG_FOCUSED } else { TEXT_FG };

        let row_line = Line::from(vec![
            Span::styled(" ", Style::default().bg(row_bg)),
            Span::styled(checkbox, Style::default().fg(check_fg).bg(row_bg)),
            Span::styled(" ", Style::default().bg(row_bg)),
            Span::styled(player.name.clone(), Style::default().fg(name_fg).bg(row_bg)),
        ]);
        f.render_widget(Paragraph::new(row_line), rows[row_idx]);
    }

    // Buttons row
    let btn_row = rows[n + 2];
    let btn_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(btn_row);

    let sync_style = if modal.focus_buttons && modal.selected_button == 0 {
        Style::default().fg(Color::Black).bg(ac).bold()
    } else {
        Style::default().fg(TEXT_FG)
    };
    let cancel_style = if modal.focus_buttons && modal.selected_button == 1 {
        Style::default().fg(Color::Black).bg(ac).bold()
    } else {
        Style::default().fg(TEXT_FG)
    };

    f.render_widget(
        Paragraph::new("[ Synchronize ]")
            .alignment(Alignment::Center)
            .style(sync_style),
        btn_cols[0],
    );
    f.render_widget(
        Paragraph::new("[ Cancel ]")
            .alignment(Alignment::Center)
            .style(cancel_style),
        btn_cols[1],
    );

    // // Hint row
    // let hint_row = rows[1 + n + 2];
    // let hint = Paragraph::new("↑/↓:move  Space:toggle  Tab:buttons  Enter:confirm  Esc:cancel")
    //     .alignment(Alignment::Center)
    //     .style(Style::default().fg(Color::DarkGray));
    // f.render_widget(hint, hint_row);
}

/// Returns (popup_rect, player_row_rects, [sync_button_rect, cancel_button_rect]).
pub fn compute_sync_modal_rects(area: Rect, n_players: usize) -> (Rect, Vec<Rect>, [Rect; 2]) {
    let height = sync_modal_popup_height(n_players);
    let popup = centered_rect_abs(54, height, area);
    let inner_x = popup.x + 1;
    let inner_y = popup.y + 1;
    let inner_w = popup.width.saturating_sub(2);

    // player rows start at inner_y + 1 (after top pad)
    let player_rects: Vec<Rect> = (0..n_players)
        .map(|i| Rect::new(inner_x, inner_y + 1 + i as u16, inner_w, 1))
        .collect();

    // buttons row: inner_y + 1(pad) + n(players) + 1(pad) = inner_y + n + 2
    let btn_y = inner_y + 1 + n_players as u16 + 1;
    let half_w = inner_w / 2;
    let sync_rect = Rect::new(inner_x, btn_y, half_w, 1);
    let cancel_rect = Rect::new(inner_x + half_w, btn_y, inner_w - half_w, 1);

    (popup, player_rects, [sync_rect, cancel_rect])
}

#[allow(clippy::too_many_arguments)]
fn draw_confirm_delete_queue_item(
    f: &mut Frame,
    title: &str,
    artist: &str,
    album: &str,
    idx: usize,
    queue_len: usize,
    selected: u8,
    accent: Option<[u8; 3]>,
) {
    let area = f.area();
    let popup = centered_rect_abs(54, 12, area);

    f.render_widget(Clear, popup);

    let ac = accent_to_color(accent);
    let block = styled_block(" Remove from Queue ", Style::default().fg(ac), ac);
    let inner = render_bordered_panel(f, block, popup);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // padding
            Constraint::Length(1), // song title
            Constraint::Length(1), // artist · album
            Constraint::Length(1), // padding
            Constraint::Length(1), // option 0
            Constraint::Length(1), // option 1
            Constraint::Length(1), // option 2
            Constraint::Length(1), // option 3
            Constraint::Length(1), // option 4 (cancel)
            Constraint::Min(0),
        ])
        .split(inner);

    let max_w = inner.width.saturating_sub(2) as usize;

    let display_title = truncate_ellipsis(title, max_w);
    f.render_widget(
        Paragraph::new(display_title)
            .alignment(Alignment::Center)
            .style(Style::default().fg(TEXT_FG).add_modifier(Modifier::BOLD)),
        rows[1],
    );

    let meta = match (artist, album) {
        ("", "") => String::new(),
        (a, "") => a.to_string(),
        ("", al) => al.to_string(),
        (a, al) => format!("{} · {}", a, al),
    };
    if !meta.is_empty() {
        let display_meta = truncate_ellipsis(&meta, max_w);
        f.render_widget(
            Paragraph::new(display_meta)
                .alignment(Alignment::Center)
                .style(Style::default().fg(Color::DarkGray)),
            rows[2],
        );
    }

    let options = [
        ("Remove this song", true),
        ("Remove songs before this", idx > 0),
        ("Remove songs after this", idx + 1 < queue_len),
        ("Clear entire queue", true),
        ("Cancel", true),
    ];

    for (i, (label, enabled)) in options.iter().enumerate() {
        let is_selected = selected as usize == i;
        let prefix = if is_selected { "▶ " } else { "  " };
        let style = if !enabled {
            Style::default().fg(Color::DarkGray)
        } else if is_selected {
            Style::default().fg(ac).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(TEXT_FG)
        };
        f.render_widget(Paragraph::new(format!("{}{}", prefix, label)).style(style), rows[4 + i]);
    }
}

fn truncate_ellipsis(s: &str, max_chars: usize) -> String {
    if s.chars().count() > max_chars {
        let cut: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{}…", cut)
    } else {
        s.to_string()
    }
}

/// Whether a double-width character is text (Chinese, Japanese, Korean) rather than an emoji.
fn is_wide_text(ch: char) -> bool {
    match ch as u32 {
        0x3000..=0x30FF | 0xFF00..=0xFFEF => true, // CJK punctuation, kana, full-width forms
        0x1F000..=0x1FFFF => false,                // emoji, some of which count as alphabetic
        _ => ch.is_alphabetic(),
    }
}

/// Removes emoji, which terminals disagree on the width of, and the double spaces they leave.
fn strip_emoji(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for ch in s.chars() {
        match ch {
            '\u{200D}' | '\u{FE0F}' | '\u{20E3}' => continue,
            _ => {}
        }
        if UnicodeWidthChar::width(ch).unwrap_or(1) >= 2 && !is_wide_text(ch) {
            continue;
        }
        if ch == ' ' {
            if prev_space {
                continue;
            }
            prev_space = true;
        } else {
            prev_space = false;
        }
        out.push(ch);
    }
    out.trim_end().to_string()
}

/// Pad or truncate `s` to exactly `cols` terminal columns.
fn fit_to_cols(s: &str, cols: usize) -> String {
    let width = Line::raw(s).width();
    if width <= cols {
        return format!("{s}{}", " ".repeat(cols - width));
    }
    let (mut out, mut used) = (String::new(), 0);
    for ch in s.chars() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w + 1 > cols {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    // A double-width character that didn't fit leaves a column over.
    out.push_str(&" ".repeat(cols.saturating_sub(used + 1)));
    out
}

fn truncate_line_to_cols(line: Line<'static>, max_cols: u16) -> Line<'static> {
    let max = max_cols as usize;
    let mut remaining = max;
    let spans: Vec<Span<'static>> = line
        .spans
        .into_iter()
        .filter_map(|span| {
            if remaining == 0 {
                return None;
            }
            let s = span.content.as_ref();
            let mut w = 0usize;
            let mut end = s.len();
            for (i, ch) in s.char_indices() {
                let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
                if w + cw > remaining {
                    end = i;
                    break;
                }
                w += cw;
            }
            remaining -= w;
            let content = s[..end].to_string();
            if content.is_empty() {
                None
            } else {
                Some(Span::styled(content, span.style))
            }
        })
        .collect();
    Line::from(spans)
}

/// Returns (popup_rect, [option_rects; 5]) for click-hit-testing the 5 menu rows.
pub fn compute_delete_queue_button_rects(area: Rect) -> (Rect, [Rect; 5]) {
    let popup = centered_rect_abs(54, 12, area);
    let inner_x = popup.x + 1;
    let inner_y = popup.y + 1;
    let inner_w = popup.width.saturating_sub(2);
    // rows: padding(0), title(1), meta(2), padding(3), opt0(4), opt1(5), opt2(6), opt3(7), opt4(8)
    let rects = [
        Rect::new(inner_x, inner_y + 4, inner_w, 1),
        Rect::new(inner_x, inner_y + 5, inner_w, 1),
        Rect::new(inner_x, inner_y + 6, inner_w, 1),
        Rect::new(inner_x, inner_y + 7, inner_w, 1),
        Rect::new(inner_x, inner_y + 8, inner_w, 1),
    ];
    (popup, rects)
}

// Right-align every config-modal field label to this width so all colons share one column.
const CONFIG_LABEL_W: usize = 19; // == "Disable auto colors".len(), the longest label

/// Label style shared by config-modal rows: bright when the row is selected, mid otherwise.
fn config_label_style(is_selected: bool, accent_bright: Color, accent_mid: Color) -> Style {
    Style::default().fg(if is_selected { accent_bright } else { accent_mid })
}

/// Value style for a selected (bold accent) or unselected (plain white) config-modal row.
fn config_value_style(is_selected: bool, accent_bright: Color) -> Style {
    if is_selected {
        Style::default().fg(accent_bright).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(TEXT_FG)
    }
}

/// A `Label: value` text-input row of the config modal; the value is inverted while editing.
fn config_text_line(
    label: &str,
    value: &str,
    is_selected: bool,
    is_editing: bool,
    accent_bright: Color,
    accent_mid: Color,
) -> Line<'static> {
    let val_style = if is_editing {
        Style::default().fg(Color::Black).bg(accent_bright)
    } else {
        config_value_style(is_selected, accent_bright)
    };
    Line::from(vec![
        Span::styled(
            format!("  {:>w$}: ", label, w = CONFIG_LABEL_W),
            config_label_style(is_selected, accent_bright, accent_mid),
        ),
        Span::styled(value.to_string(), val_style),
    ])
}

/// A `Label: < value >` spinner/selector row of the config modal; arrows show only when selected.
fn config_spinner_line(
    label: &str,
    value: String,
    is_selected: bool,
    accent_bright: Color,
    accent_mid: Color,
) -> Line<'static> {
    let lbl_style = config_label_style(is_selected, accent_bright, accent_mid);
    Line::from(vec![
        Span::styled(format!("  {:>w$}: ", label, w = CONFIG_LABEL_W), lbl_style),
        Span::styled(if is_selected { "< " } else { "  " }, lbl_style),
        Span::styled(value, config_value_style(is_selected, accent_bright)),
        Span::styled(if is_selected { " >" } else { "  " }, lbl_style),
    ])
}

fn draw_config_modal(f: &mut Frame, modal: &ConfigModal, accent: Option<[u8; 3]>, nerd: bool) {
    use crate::app::FieldKind;

    let area = f.area();
    let n_servers = modal.discovered_servers.len();
    let popup = config_modal_popup(area, n_servers);

    f.render_widget(Clear, popup);

    let accent_bright = focus_border_color(accent);
    let accent_mid = mid_accent_color(accent);
    let accent_dim = unfocus_border_color(accent);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(accent_bright))
        .title_style(Style::default().fg(accent_bright))
        .title(" Configuration ")
        .title(version_title());

    let inner = render_bordered_panel(f, block, popup);

    // Build constraints dynamically:
    // [0] pad | [1] host | [2] port | [3] username | [4] password
    // [5] server-version (display-only) | [6] auto-discover | [7] broadcast-mask
    // [8] scan-button | [9..8+N] discovered servers
    // [9+N] divider | [10+N] nerd-icons | [11+N] disable-auto-colors | [12+N] accent-lightness
    // [13+N] image-protocol | [14+N] error | [15+N] spacer | [16+N] help/buttons
    let mut constraints = vec![
        Constraint::Length(1), // [0] top pad
        Constraint::Length(1), // [1] host
        Constraint::Length(1), // [2] port
        Constraint::Length(1), // [3] username
        Constraint::Length(1), // [4] password
        Constraint::Length(1), // [5] server version (read-only)
        Constraint::Length(1), // [6] auto-discover
        Constraint::Length(1), // [7] broadcast-mask
        Constraint::Length(1), // [8] scan-button
    ];
    for _ in 0..n_servers {
        constraints.push(Constraint::Length(1)); // discovered server entry
    }
    constraints.push(Constraint::Length(1)); // divider
    constraints.push(Constraint::Length(1)); // nerd-icons
    constraints.push(Constraint::Length(1)); // disable-auto-colors
    constraints.push(Constraint::Length(1)); // accent-lightness
    constraints.push(Constraint::Length(1)); // image-protocol
    constraints.push(Constraint::Length(1)); // error
    constraints.push(Constraint::Min(0)); // spacer
    constraints.push(Constraint::Length(1)); // buttons

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(inner);

    // Row indices. Group 1: host..password, server-version, auto-discover, broadcast-mask,
    // scan-button, then the N discovered-server rows. Divider. Group 2: nerd-icons,
    // disable-auto-colors, accent-lightness, image-protocol. Then error, flexible spacer, buttons.
    let row_auto = 6usize;
    let row_mask = 7usize;
    let row_scan = 8usize;
    // discovered servers render at rows[9 + i]
    let row_divider = 9 + n_servers;
    let row_nerd = 10 + n_servers;
    let row_colors = 11 + n_servers;
    let row_lightness = 12 + n_servers;
    let row_proto = 13 + n_servers;
    let row_error = 14 + n_servers;
    let row_buttons = 16 + n_servers;

    // Text input fields: (label, value, field_index)
    let pass_masked = "*".repeat(modal.password.len());
    let text_fields: &[(&str, &str, usize)] = &[
        ("Host", &modal.host, 0),
        ("Port", &modal.port, 1),
        ("Username", &modal.username, 2),
        ("Password", &pass_masked, 3),
    ];
    for (i, (label, value, idx)) in text_fields.iter().enumerate() {
        let is_selected = modal.selected_field == *idx;
        let editing = is_selected && modal.editing;
        let line = config_text_line(label, value, is_selected, editing, accent_bright, accent_mid);
        f.render_widget(Paragraph::new(line), rows[i + 1]);
    }

    // Server version row (display-only, rows[5])
    {
        let ver_text = if modal.version_loading {
            "Loading...".to_string()
        } else {
            modal.server_version.as_deref().unwrap_or("Unknown").to_string()
        };
        let ver_line = Line::from(vec![
            Span::styled(
                format!("  {:>w$}: ", "Server version", w = CONFIG_LABEL_W),
                Style::default().fg(accent_mid),
            ),
            Span::styled(ver_text, Style::default().fg(TEXT_FG)),
        ]);
        f.render_widget(Paragraph::new(ver_line), rows[5]);
    }

    // Divider (separates connection/discovery settings from display settings)
    f.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(inner.width as usize),
            Style::default().fg(accent_dim),
        )),
        rows[row_divider],
    );

    // Toggle helper closure
    let render_toggle = |f: &mut Frame, row: Rect, label: &str, checked: bool, selected: bool| {
        let checkbox = if checked { "[x]" } else { "[ ]" };
        let val_style = if selected {
            Style::default()
                .fg(accent_bright)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(TEXT_FG)
        };
        let lbl_style = if selected {
            Style::default().fg(accent_bright)
        } else {
            Style::default().fg(accent_mid)
        };
        let line = Line::from(vec![
            Span::styled(format!("  {:>w$}: ", label, w = CONFIG_LABEL_W), lbl_style),
            Span::styled(checkbox, val_style),
        ]);
        f.render_widget(Paragraph::new(line), row);
    };

    render_toggle(
        f,
        rows[row_nerd],
        "Nerd icons",
        modal.use_nerd_icons,
        modal.field_kind(modal.selected_field) == FieldKind::ToggleNerd,
    );
    render_toggle(
        f,
        rows[row_auto],
        "Auto discover",
        modal.auto_discover,
        modal.field_kind(modal.selected_field) == FieldKind::ToggleDiscover,
    );

    // Broadcast mask text field
    {
        let is_selected = modal.field_kind(modal.selected_field) == FieldKind::TextMask;
        let editing = is_selected && modal.editing;
        let mask = &modal.broadcast_mask;
        let line = config_text_line("Bcast mask", mask, is_selected, editing, accent_bright, accent_mid);
        f.render_widget(Paragraph::new(line), rows[row_mask]);
    }

    // Scan button
    {
        let is_selected = modal.field_kind(modal.selected_field) == FieldKind::ScanButton;
        let no_results =
            modal.scan_attempted && !modal.is_scanning && modal.discovered_servers.is_empty();
        let (btn_text, mut btn_style) = if modal.is_scanning {
            (
                "Scanning...",
                Style::default().fg(accent_dim).add_modifier(Modifier::DIM),
            )
        } else if no_results {
            ("No servers found", Style::default().fg(accent_dim))
        } else if is_selected {
            (
                "Scan Servers",
                Style::default().fg(Color::Black).bg(accent_bright).bold(),
            )
        } else {
            ("Scan Servers", Style::default().fg(TEXT_FG))
        };
        let line = if nerd {
            let bg = if is_selected { accent_bright } else { PILL_BG_UNFOCUSED };
            btn_style = btn_style.bg(bg);
            Line::from(vec![
                pill_endcap_left(bg, true),
                Span::styled(format!(" {} ", btn_text), btn_style),
                pill_endcap_right(bg, true),
            ])
        } else {
            Line::from(Span::styled(format!("[ {} ]", btn_text), btn_style))
        };
        f.render_widget(
            Paragraph::new(line).alignment(Alignment::Center),
            rows[row_scan],
        );
    }

    // Discovered server entries (fields 7..6+N)
    for (i, (ip, port, version)) in modal.discovered_servers.iter().enumerate() {
        let field_idx = 7 + i;
        let is_selected = modal.selected_field == field_idx;
        let (prefix, ip_style, hint) = if is_selected {
            (
                "  ▶ ",
                Style::default()
                    .fg(accent_bright)
                    .add_modifier(Modifier::BOLD),
                "  (Enter to use)",
            )
        } else {
            ("    ", Style::default().fg(TEXT_FG), "")
        };
        let lbl_style = if is_selected {
            Style::default().fg(accent_bright)
        } else {
            Style::default().fg(accent_mid)
        };
        let ver_str = version.as_deref().map(|v| format!("  v{}", v)).unwrap_or_default();
        let line = Line::from(vec![
            Span::styled(prefix, lbl_style),
            Span::styled(format!("{}:{}{}", ip, port, ver_str), ip_style),
            Span::styled(hint, Style::default().fg(accent_dim)),
        ]);
        f.render_widget(Paragraph::new(line), rows[9 + i]);
    }

    render_toggle(
        f,
        rows[row_colors],
        "Disable auto colors",
        modal.disable_auto_colors,
        modal.field_kind(modal.selected_field) == FieldKind::ToggleColors,
    );

    // Accent lightness spinner: < NN% >
    let is_selected = modal.field_kind(modal.selected_field) == FieldKind::SpinnerLightness;
    let pct = format!("{}%", modal.accent_lightness);
    let line = config_spinner_line("Accent lightness", pct, is_selected, accent_bright, accent_mid);
    f.render_widget(Paragraph::new(line), rows[row_lightness]);

    // Image protocol selector: < protocol >
    let is_selected = modal.field_kind(modal.selected_field) == FieldKind::SelectorProtocol;
    let proto_name = IMAGE_PROTOCOLS[modal.image_protocol_idx].to_string();
    let line =
        config_spinner_line("Image protocol", proto_name, is_selected, accent_bright, accent_mid);
    f.render_widget(Paragraph::new(line), rows[row_proto]);

    if let Some(err) = &modal.error {
        let p = Paragraph::new(err.as_str())
            .alignment(Alignment::Center)
            .style(Style::default().fg(Color::Red));
        f.render_widget(p, rows[row_error]);
    }

    let btn_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(rows[row_buttons]);

    let ok_selected = modal.field_kind(modal.selected_field) == FieldKind::OkButton;
    let cancel_selected = modal.field_kind(modal.selected_field) == FieldKind::CancelButton;
    render_pill_dialog_button(f, btn_cols[0], "OK", ok_selected, accent_bright, nerd);
    render_pill_dialog_button(f, btn_cols[1], "Cancel", cancel_selected, accent_bright, nerd);

    // Place the terminal's native blinking cursor at the edit position. Every label shares
    // the same prefix width ("  " + CONFIG_LABEL_W + ": "), so the value always starts there.
    if modal.editing {
        let prefix_w = (2 + CONFIG_LABEL_W + 2) as u16;
        let row_y = match modal.selected_field {
            f @ 0..=3 => Some(rows[f + 1].y), // host/port/username/password
            f if modal.field_kind(f) == FieldKind::TextMask => Some(rows[row_mask].y),
            _ => None,
        };
        if let Some(row_y) = row_y {
            f.set_cursor_position((inner.x + prefix_w + modal.cursor_pos as u16, row_y));
        }
    }
}

/// Returns (popup_rect, [ok_button_rect, cancel_button_rect]). The buttons are pushed to the
/// last inner row by the layout's flexible spacer, so their position is `popup.height - 2`
/// regardless of how many discovered-server rows are present.
pub fn compute_config_modal_button_rects(area: Rect, n_servers: usize) -> (Rect, [Rect; 2]) {
    let popup = config_modal_popup(area, n_servers);
    let inner_x = popup.x + 1;
    let inner_w = popup.width.saturating_sub(2);
    let btn_y = popup.y + popup.height.saturating_sub(2);
    let half_w = inner_w / 2;
    let ok_rect = Rect::new(inner_x, btn_y, half_w, 1);
    let cancel_rect = Rect::new(inner_x + half_w, btn_y, inner_w - half_w, 1);
    (popup, [ok_rect, cancel_rect])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::{find, render};

    fn connected_app() -> App {
        let mut app = App::new(None);
        app.connection = ConnectionState::Connected;
        app
    }

    // Regression: the click areas assumed a modal one row shorter than the one drawn, which put
    // them a row too high on terminals with an even number of rows.
    #[test]
    fn config_buttons_are_clickable_where_they_are_drawn() {
        let mut app = connected_app();
        app.config_modal =
            Some(ConfigModal::new("h", 9000, None, None, false, false, "m", false, 65, "auto"));
        for height in [40, 41] {
            let area = Rect::new(0, 0, 120, height);
            let drawn = find(&render(&app, area), "[ OK ]").unwrap().1;
            assert_eq!(compute_config_modal_button_rects(area, 0).1[0].y, drawn, "height {height}");
        }
    }

    fn playing_app(name: &str) -> App {
        let mut app = connected_app();
        app.players = vec![serde_json::from_value(serde_json::json!({"playerid": "A", "name": name})).unwrap()];
        app.active_player = Some("A".into());
        app.now_playing = Some(NowPlaying {
            track_id: Some("7".into()),
            title: "Some Song".into(),
            artist: String::new(),
            album: String::new(),
            year: None,
            duration: 200.0,
            elapsed: 0.0,
            volume: 40,
            is_playing: true,
            shuffle: 0,
            repeat: 0,
            artwork_url: None,
            playlist_cur_index: Some(0),
            playlist_tracks: Some(1),
            playlist_timestamp: 1.0,
            sleep_in: None,
        });
        app
    }

    // Regression: the click areas assumed a square cover, so with any other shape, or none, the
    // buttons, the seek bar and the title were drawn to one side of where they could be clicked.
    #[test]
    fn now_playing_bar_is_clickable_where_it_is_drawn() {
        let area = Rect::new(0, 0, 120, 50);
        let mut app = playing_app("Kitchen");
        for cover in [None, Some((600, 600)), Some((1280, 720)), Some((300, 600))] {
            app.art_image_size = cover;
            let frame = render(&app, area);
            let stop = find(&frame, " ■ ").unwrap();
            let rect = compute_statusbar_control_rects(area, &app)[2];
            assert_eq!((rect.x, rect.y), stop, "cover {cover:?}");
            let title = compute_statusbar_np_title_rect(area, &app);
            let (x, y) = find(&frame, "Some Song").unwrap();
            assert!(title.y == y && title.x <= x && x < title.x + 4, "cover {cover:?}");
            assert_eq!(compute_statusbar_art_rect(area, &app).right() + 1, title.x);
        }
    }

    #[test]
    fn short_terminals_get_a_compact_bar_that_still_works() {
        for (width, height) in [(60, 16), (80, 24), (120, 29)] {
            let area = Rect::new(0, 0, width, height);
            let mut app = playing_app("Kitchen");
            app.art_image_size = Some((600, 600));
            let np = app.now_playing.as_mut().unwrap();
            (np.artist, np.album, np.elapsed) = ("Ann".into(), "Disc".into(), 20.0);
            utils::update_status_height(&mut app, height, 9);
            let frame = render(&app, area);
            let at = |s: &str| find(&frame, s).unwrap_or_else(|| panic!("{s} at {width}x{height}"));
            assert_eq!(at("by Ann  from Disc").1, at("Some Song").1 + 1);
            let rects = compute_statusbar_control_rects(area, &app);
            assert_eq!((rects[2].x, rects[2].y), at(" ■ "));
            let bar = compute_statusbar_progress_rect(area, &app);
            assert_eq!(bar.y, at("0:20 / 3:20").1);
            assert!(rects.iter().all(|r| r.width == 0 || r.right() <= bar.x), "{rects:?} {bar:?}");
            assert_eq!(rects[7].width > 0, width >= 80);
        }
        let mut app = playing_app("Kitchen");
        utils::update_status_height(&mut app, 30, 9);
        assert_eq!(app.status_height, 10);
    }

    #[test]
    fn rows_say_something_useful_below_the_name() {
        let area = Rect::new(0, 0, 120, 50);
        let mut app = connected_app();
        app.focus_sidebar = false;
        app.main_view = MainView::Library(LibraryView::Artists);
        app.artists = serde_json::from_value(serde_json::json!([{"id": 1, "artist": "Ann"}, {"id": 2, "artist": "Bob"}])).unwrap();
        app.artist_album_counts = [("1".to_string(), 12), ("2".to_string(), 1)].into();
        let frame = render(&app, area);
        assert!(find(&frame, "12 albums").is_some() && find(&frame, "1 album ").is_some());
        app.main_view = MainView::Library(LibraryView::NewMusic);
        app.new_music = serde_json::from_value(serde_json::json!([
            {"id": 1, "album": "X", "artist": "Ann", "year": 1994}, {"id": 2, "album": "Y", "artist": "Bob", "year": 0},
        ]))
        .unwrap();
        let frame = render(&app, area);
        assert!(find(&frame, "Ann · 1994").is_some() && find(&frame, "Bob ·").is_none());
    }

    #[test]
    fn a_light_terminal_gets_dark_text() {
        let mut app = playing_app("Kitchen");
        app.light_background = true;
        for accent in [None, Some([250, 240, 90]), Some([237, 69, 81]), Some([90, 200, 250])] {
            app.accent_color = accent;
            for view in [MainView::MyMusic, MainView::Help, MainView::Players] {
                app.main_view = view;
                let frame = render(&app, Rect::new(0, 0, 120, 50));
                for cell in frame.content.iter().filter(|c| c.bg == Color::Reset) {
                    if matches!(cell.fg, Color::Rgb(..)) && cell.symbol().starts_with(|c: char| c.is_alphanumeric()) {
                        let ratio = contrast(cell.fg, Color::Rgb(255, 255, 255));
                        assert!(ratio >= 4.5, "{accent:?} {:?} {ratio:.1}", cell.symbol());
                    }
                }
            }
        }
    }

    #[test]
    fn app_search_is_titled_after_the_app() {
        let mut app = connected_app();
        app.main_view = MainView::AppSearch { cmd: "qobuz".into(), item_id: None };
        app.app_title = "Qobuz".into();
        let area = Rect::new(0, 0, 100, 40);
        assert!(find(&render(&app, area), " Qobuz Search ").is_some());
        let level = |title: &str| crate::app::RadioNav { title: title.into(), items: vec![], selected: 0, search: None };
        app.app_nav_stack = vec![level("Apps"), level("Qobuz")];
        app.app_title = "Discover".into();
        assert!(find(&render(&app, area), " Qobuz Search ").is_some());
    }

    // White text can't be seen on a light theme.
    #[test]
    fn plain_text_uses_the_terminals_colour() {
        let mut app = playing_app("Kitchen");
        app.search_results = serde_json::from_value::<Vec<crate::api::Track>>(serde_json::json!([{"title": "a"}, {"title": "b"}]))
            .unwrap().into_iter().map(SearchResultItem::Track).collect();
        for view in [MainView::Help, MainView::Players, MainView::Search] {
            app.main_view = view.clone();
            let frame = render(&app, Rect::new(0, 0, 120, 50));
            let bad = frame.content.iter().filter(|c| c.symbol() != " " && c.bg == Color::Reset && c.fg == Color::White);
            assert_eq!(bad.count(), 0, "{view:?}");
        }
    }

    // Regression: the name is drawn in the middle of the border, but was clickable on the left.
    #[test]
    fn big_art_player_name_is_clickable_where_it_is_drawn() {
        for (width, name) in [(120, "Kitchen"), (121, "Kitchen"), (120, "Den"), (160, "Спалня")] {
            let area = Rect::new(0, 0, width, 50);
            let mut app = playing_app(name);
            app.full_art_mode = true;
            let (x, y) = find(&render(&app, area), name).unwrap();
            let rect = compute_full_art_footer_player_rect(area, &app);
            assert_eq!((rect.right() - 1 - name.chars().count() as u16, rect.y), (x, y), "{width} {name}");
        }
    }

    // Regression: every double-width character was dropped as if it were an emoji, so titles in
    // Chinese, Japanese or Korean came out blank.
    #[test]
    fn east_asian_titles_are_shown() {
        assert_eq!(strip_emoji("東京事変「能動的三分間」"), "東京事変「能動的三分間」");
        assert_eq!(strip_emoji("방탄소년단 ラジオ！"), "방탄소년단 ラジオ！");
        assert_eq!(strip_emoji("🎵 Hits 🎉 2024 🈁"), " Hits 2024");

        let mut app = connected_app();
        app.main_view = MainView::Library(LibraryView::Artists);
        app.artists = vec![serde_json::from_value(serde_json::json!({"id": 1, "artist": "東京事変"})).unwrap()];
        assert!(find(&render(&app, Rect::new(0, 0, 120, 50)), "東").is_some());
    }

    #[test]
    fn names_fill_their_column_exactly() {
        assert_eq!(fit_to_cols("abc", 5), "abc  ");
        assert_eq!(fit_to_cols("abcdef", 5), "abcd…");
        assert_eq!(fit_to_cols("東京事変", 6), "東京… ");
        assert_eq!(fit_to_cols("東京", 4), "東京");
    }

    // Regression: how far Help scrolls came from a hand-kept line count that had fallen behind, so
    // its last line could not be reached.
    #[test]
    fn help_scrolls_to_its_last_line() {
        for (width, height) in [(130, 24), (80, 24), (60, 24)] {
            let area = Rect::new(0, 0, width, height);
            let mut app = connected_app();
            app.main_view = MainView::Help;
            assert!(find(&render(&app, area), "Esc Esc").is_none(), "width {width}");
            app.help_scroll = app.help_max_scroll.get();
            assert!(find(&render(&app, area), "Esc Esc").is_some(), "width {width}");
        }
    }

    // Regression: the two columns always got half the panel each and were cut off at its edge.
    #[test]
    fn help_is_never_cut_off() {
        let sections = [HELP_LEFT, HELP_RIGHT].concat();
        for width in [60, 80, 100, 120, 130, 200] {
            let mut app = connected_app();
            app.main_view = MainView::Help;
            let frame = render(&app, Rect::new(0, 0, width, 120));
            let screen: String = frame.content.iter().map(|cell| cell.symbol()).collect();
            for (key, desc) in sections.iter().flat_map(|(_, keys)| *keys) {
                for word in desc.split(' ') {
                    assert!(screen.contains(word), "width {width}: {word:?} of {key}");
                }
            }
        }
        for line in help_lines(&sections, 30, Color::Red, Color::Red) {
            assert!(line.width() <= 30, "{line}");
        }
    }

    fn contrast(a: Color, b: Color) -> f64 {
        let lum = |c| {
            let Color::Rgb(r, g, b) = c else { panic!("not an RGB colour: {c:?}") };
            let [r, g, b] = [r, g, b].map(|v| {
                let v = v as f64 / 255.0;
                if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            });
            0.2126 * r + 0.7152 * g + 0.0722 * b
        };
        let (a, b) = (lum(a), lum(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    // Regression: the accent-tinted text kept its colour on the cursor, where it has next to no
    // contrast whatever the cover's colour.
    #[test]
    fn the_selected_row_is_readable() {
        let mut app = connected_app();
        for accent in [None, Some([237, 69, 81]), Some([60, 120, 220]), Some([90, 200, 90])] {
            app.accent_color = accent;
            for focus_sidebar in [false, true] {
                app.focus_sidebar = focus_sidebar;
                app.main_view = MainView::Library(LibraryView::Albums { artist_id: None });
                app.albums = vec![serde_json::from_value(
                    serde_json::json!({"id": 1, "album": "Record", "artist": "Somebody"}),
                )
                .unwrap()];
                let frame = render(&app, Rect::new(0, 0, 120, 50));
                let album_artist = &frame[find(&frame, "Somebody").unwrap()];
                app.main_view = MainView::MyMusic;
                let frame = render(&app, Rect::new(0, 0, 120, 50));
                let description = &frame[find(&frame, "your music library").unwrap()];
                for cell in [album_artist, description] {
                    let ratio = contrast(cell.fg, cell.bg);
                    assert!(ratio >= 4.5, "{accent:?} {focus_sidebar}: {ratio:.1}");
                }
            }
        }
    }

    // Regression: radio showed "4:29 / 0:00" and bare labels for its missing artist and album.
    #[test]
    fn a_live_stream_has_no_length() {
        let area = Rect::new(0, 0, 120, 50);
        let mut app = playing_app("Kitchen");
        let np = app.now_playing.as_mut().unwrap();
        (np.duration, np.elapsed) = (0.0, 269.0);
        let frame = render(&app, area);
        assert!(find(&frame, "4:29 · LIVE").is_some());
        assert!(find(&frame, "0:00").is_none());
        assert!(find(&frame, "  by ").is_none() && find(&frame, "  from ").is_none());

        // An album without an artist takes the first line.
        app.now_playing.as_mut().unwrap().album = "Show".into();
        let frame = render(&app, area);
        assert_eq!(find(&frame, "from Show").unwrap().1, find(&frame, "Some Song").unwrap().1 + 1);

        app.now_playing.as_mut().unwrap().duration = 300.0;
        assert!(find(&render(&app, area), "4:29 / 5:00").is_some());
    }

    // Regression: errors looked like successes, and Big Art Mode showed neither.
    #[test]
    fn messages_show_in_every_layout_and_errors_stand_out() {
        let area = Rect::new(0, 0, 120, 50);
        for full_art_mode in [false, true] {
            for (is_error, color) in [(false, Color::Green), (true, Color::Red)] {
                let mut app = playing_app("Kitchen");
                app.full_art_mode = full_art_mode;
                app.status_message = Some(crate::app::StatusMessage { text: "Note".into(), is_error });
                let frame = render(&app, area);
                let (x, y) = find(&frame, "Note").unwrap();
                assert_eq!((y, frame[(x, y)].fg), (49, color), "art {full_art_mode}");
            }
        }
    }

    fn footer(app: &App, width: u16) -> String {
        let frame = render(app, Rect::new(0, 0, width, 30));
        (0..width).map(|x| frame[(x, 29)].symbol()).collect()
    }

    // Regression: one fixed list for most views, cut off at the edge of an 80-column terminal.
    #[test]
    fn the_footer_fits_and_names_the_keys_of_the_view() {
        let mut app = playing_app("Kitchen");
        app.queue = vec![serde_json::from_value(serde_json::json!({"title": "t"})).unwrap()];
        let views = [
            (MainView::MyMusic, " Enter  open"),
            (MainView::Library(LibraryView::Artists), " /  filter"),
            (MainView::Library(LibraryView::Playlists), " Enter  play "),
            (MainView::Queue, " Enter  play "),
            (MainView::Queue, " d  remove"),
            (MainView::Players, " s  sync"),
            (MainView::Help, " ↑/↓  scroll"),
            (MainView::Search, " [/]  scope"),
        ];
        app.focus_sidebar = false;
        for (view, key) in views {
            app.main_view = view;
            for width in [60, 80, 130] {
                let text = footer(&app, width);
                assert!(width < 80 || text.contains(key), "{key:?} missing at {width}: {text}");
                assert!(text.trim_end().ends_with(" ?  help   q  quit"), "{width}: {text}");
            }
        }
        assert!(footer(&app, 130).contains(",/."));
        app.now_playing.as_mut().unwrap().duration = 0.0; // radio can't seek
        assert!(!footer(&app, 130).contains(",/."));
        // `q` is just a letter while typing.
        app.search_input_active = true;
        assert!(!footer(&app, 130).contains(" q  quit"));
        assert!(footer(&app, 130).contains(" Ctrl-c  quit"));
        app.search_input_active = false;
        app.full_art_mode = true;
        assert!(footer(&app, 80).starts_with(" `  exit art"));
    }

    #[test]
    fn help_and_config_show_the_version() {
        let area = Rect::new(0, 0, 80, 30);
        let version = concat!("lyrtui v", env!("CARGO_PKG_VERSION"));
        let mut app = connected_app();
        assert!(find(&render(&app, area), version).is_none());
        app.main_view = MainView::Help;
        assert!(find(&render(&app, area), version).is_some());
        app.main_view = MainView::MyMusic;
        app.config_modal = Some(ConfigModal::new("h", 9000, None, None, false, false, "m", false, 65, "auto"));
        assert!(find(&render(&app, area), version).is_some());
    }

    // Regression: every track with the title of the current song was marked as playing.
    #[test]
    fn only_the_playing_track_is_marked() {
        let mut app = playing_app("Kitchen");
        app.main_view = MainView::Library(LibraryView::Tracks { album_id: Some("1".into()) });
        let tracks = serde_json::json!([{"id": 6, "title": "Intro"}, {"id": 7, "title": "Intro"}]);
        app.tracks = serde_json::from_value(tracks).unwrap();
        app.now_playing.as_mut().unwrap().title = "Intro".into();
        app.main_selected = 5; // neither row is highlighted
        let frame = render(&app, Rect::new(0, 0, 120, 50));
        let (x, y) = find(&frame, "Intro").unwrap();
        assert_eq!((frame[(x, y)].fg, frame[(x, y + 2)].fg), (Color::Reset, Color::Green));
    }

    fn state_with_offset(off: usize) -> ListState {
        let mut s = ListState::default();
        *s.offset_mut() = off;
        s
    }

    // Regression: toggling full-art-mode pushes the shared `main_state` offset down to
    // follow the now-playing queue index. Returning to a SHORTER normal-view list must
    // not leave that stale offset in place, or the window renders starting near the end
    // and only a trailing item is visible.
    #[test]
    fn stale_large_offset_clamped_for_short_list() {
        // Offset 33 left over from a 50-item queue; new list has 3 items, panel fits all.
        let mut s = state_with_offset(33);
        let off = sync_scroll_offset(&mut s, 0, 40, 3);
        assert_eq!(off, 0, "short list must render from the top, not a trailing item");
        assert_eq!(*s.offset_mut(), 0);
    }

    #[test]
    fn out_of_range_selection_does_not_push_offset_past_end() {
        // saved_main_selected was None (mouse / config-startup art-mode entry), so the
        // queue index (47) is carried into a 5-item list. Offset must stay in range.
        let mut s = state_with_offset(40);
        let off = sync_scroll_offset(&mut s, 47, 10, 5);
        assert_eq!(off, 0, "max_offset for total=5,visible=10 is 0");
    }

    #[test]
    fn normal_scrolling_still_follows_selection() {
        // Selection below the window scrolls down; above scrolls up.
        let mut s = state_with_offset(0);
        assert_eq!(sync_scroll_offset(&mut s, 12, 10, 100), 3); // 12+1-10
        let mut s = state_with_offset(20);
        assert_eq!(sync_scroll_offset(&mut s, 5, 10, 100), 5);
    }
}
