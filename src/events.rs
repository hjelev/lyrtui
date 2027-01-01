use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use std::io::Write;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub enum InputEvent {
    Key(KeyEvent),
    Mouse(MouseEvent),
    Resize,
    Tick,
    /// The input stream is producing a continuous flood of events we drop (a half-closed/EOF
    /// stdin, a detached session, or garbled escape sequences). Signals the main loop to exit
    /// cleanly instead of spinning a CPU core at 100%.
    Disconnected,
}

/// Cap on same-direction scroll events drained per wheel tick, so a stuck terminal/mouse can't
/// spin the drain loop indefinitely.
const MAX_SCROLL_DRAIN: u32 = 64;

/// If a single `poll_event` call reads this many dropped (non-actionable) events without the
/// tick budget elapsing, the input stream is treated as broken. A real user cannot generate
/// this many dropped events inside one ~250 ms tick; a half-closed/EOF stdin produces them
/// instantly and unboundedly.
const MAX_DROPPED_EVENTS: u32 = 1024;

/// Whether `LYRTUI_DEBUG_EVENTS` is set. Evaluated once; the hot path is a single load when off.
fn debug_events_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("LYRTUI_DEBUG_EVENTS").is_some())
}

/// Append a diagnostic line to `<tmp>/lyrtui-events.log` when `LYRTUI_DEBUG_EVENTS` is set.
/// No-op (single bool check) otherwise. Used to pinpoint a flooding event kind if a hang recurs.
fn log_event_debug(msg: &str) {
    if !debug_events_enabled() {
        return;
    }
    let path = std::env::temp_dir().join("lyrtui-events.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{:?} {msg}", std::time::SystemTime::now());
    }
}

/// Drop further scroll events in the same direction that are already waiting: the OS sends several
/// per wheel tick. Bounded so a stuck terminal/mouse can't spin this at 100% CPU. Returns the first
/// other event it comes across, which still has to be handled.
fn drain_scroll(
    kind: MouseEventKind,
    mut next: impl FnMut() -> std::io::Result<Option<Event>>,
) -> std::io::Result<Option<Event>> {
    for _ in 0..MAX_SCROLL_DRAIN {
        match next()? {
            Some(Event::Mouse(m)) if m.kind == kind => {}
            other => return Ok(other),
        }
    }
    Ok(None)
}

/// Reads terminal input. Holds the event that ended a scroll burst until the next call.
#[derive(Default)]
pub struct EventReader {
    pending: Option<Event>,
}

/// How long to block on input before checking `wake`. Short enough that a server reply shows up
/// at once, long enough to merge a burst of replies into one redraw and cost no noticeable CPU.
const WAKE_CHECK: Duration = Duration::from_millis(25);

/// Block until input is ready (`true`), or until `deadline` passes or `wake` reports true
/// (`false`). `poll` is `event::poll`; a parameter so the timing can be tested without a terminal.
fn wait_for_input(
    deadline: Instant,
    wake: &dyn Fn() -> bool,
    mut poll: impl FnMut(Duration) -> std::io::Result<bool>,
) -> Result<bool> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(false);
        }
        if poll(remaining.min(WAKE_CHECK))? {
            return Ok(true);
        }
        if wake() {
            return Ok(false);
        }
    }
}

impl EventReader {
    /// Wait up to `tick_rate` for the next input event. Returns `Tick` early once `wake` reports true
    /// (the app has messages to process); pending input always goes first.
    pub fn poll_event(&mut self, tick_rate: Duration, wake: &dyn Fn() -> bool) -> Result<InputEvent> {
        // Treat `tick_rate` as a hard budget. Events we drop (key Release, focus change, bracketed
        // paste, partial/garbled escape sequences, EOF spam) return from `event::read` instantly and
        // do NOT consume the poll timeout. Returning `Tick` on each one would let a continuous stream
        // bypass the budget and spin the outer loop at 100% CPU, so instead we keep waiting within the
        // deadline and bail out as `Disconnected` if the stream floods without bound.
        let deadline = Instant::now() + tick_rate;
        let mut dropped: u32 = 0;
        loop {
            let event = match self.pending.take() {
                Some(event) => event,
                None if wait_for_input(deadline, wake, event::poll)? => event::read()?,
                None => return Ok(InputEvent::Tick),
            };
            match event {
                // Filter Release events: on Windows, crossterm emits both Press and Release for each
                // keystroke. Processing Release would cause each key to fire twice (e.g., 'c' opens
                // the config modal on Press, then immediately closes it on Release).
                Event::Key(key) if key.kind != crossterm::event::KeyEventKind::Release => {
                    return Ok(InputEvent::Key(key));
                }
                Event::Mouse(m) => {
                    if matches!(m.kind, MouseEventKind::ScrollUp | MouseEventKind::ScrollDown) {
                        self.pending = drain_scroll(m.kind, || {
                            Ok(if event::poll(Duration::ZERO)? { Some(event::read()?) } else { None })
                        })?;
                    }
                    return Ok(InputEvent::Mouse(m));
                }
                Event::Resize(_, _) => return Ok(InputEvent::Resize),
                other => {
                    dropped += 1;
                    log_event_debug(&format!("dropped #{dropped}: {other:?}"));
                    if dropped >= MAX_DROPPED_EVENTS {
                        log_event_debug("input stream flooded with dropped events; disconnecting");
                        return Ok(InputEvent::Disconnected);
                    }
                }
            }
        }
    }
}

// Actions that map to app behavior
#[derive(Debug)]
pub enum Action {
    Quit,
    NavUp,
    NavDown,
    Select,
    Back,
    FocusSidebar,
    FocusMain,
    PlayPause,
    Next,
    Prev,
    VolumeUp,
    VolumeDown,
    ToggleMute,
    TogglePower,
    OpenConfig,
    AddToQueue,
    ClearQueue,
    DeleteQueueItem,
    Stop,
    SeekBack,
    SeekForward,
    ToggleShuffle,
    ToggleRepeat,
    ToggleFullArtMode,
    PageUp,
    PageDown,
    Home,
    End,
    ToggleFocus,
    ScopePrev,
    ScopeNext,
    NavToSidebar(usize),
    OpenLocalFilter,
    OpenHelp,
    JumpToLetter,
    OpenAlbum,
    OpenArtist,
    MoveUp,
    MoveDown,
    SaveQueue,
    SleepTimer,
    None,
}

/// Ctrl-C quits from anywhere, including text fields and dialogs.
pub fn is_ctrl_c(key: &KeyEvent) -> bool {
    key.code == KeyCode::Char('c') && key.modifiers == KeyModifiers::CONTROL
}

/// Maps a key event to a context-free `Action`. Note: some keys are intercepted upstream in
/// `main.rs` before this runs and never reach here in that context — most notably `'s'`, which
/// opens the sync modal in the Players view but maps to `ToggleShuffle` everywhere else. Keep
/// that interception in mind when changing `'s'`/`ToggleShuffle`.
pub fn key_to_action(key: KeyEvent) -> Action {
    match (key.code, key.modifiers) {
        (KeyCode::Char('q'), _) | (KeyCode::Char('c'), KeyModifiers::CONTROL) => Action::Quit,
        (KeyCode::Up, _) | (KeyCode::Char('k'), _) => Action::NavUp,
        (KeyCode::Down, _) | (KeyCode::Char('j'), _) => Action::NavDown,
        (KeyCode::Enter, _) | (KeyCode::Char('l'), _) => Action::Select,
        (KeyCode::Esc, _) | (KeyCode::Char('h'), _) | (KeyCode::Backspace, _) => Action::Back,
        (KeyCode::Left, _) => Action::FocusSidebar,
        (KeyCode::Right, _) => Action::FocusMain,
        (KeyCode::Char(' '), _) => Action::PlayPause,
        (KeyCode::Char('S'), _) => Action::Stop,
        (KeyCode::Char(','), _) => Action::SeekBack,
        (KeyCode::Char('.'), _) => Action::SeekForward,
        (KeyCode::Char('n'), _) => Action::Next,
        (KeyCode::Char('p'), _) => Action::Prev,
        (KeyCode::Char('+'), _) | (KeyCode::Char('='), _) => Action::VolumeUp,
        (KeyCode::Char('-'), _) => Action::VolumeDown,
        (KeyCode::Char('m'), _) => Action::ToggleMute,
        (KeyCode::Char('t'), _) => Action::TogglePower,
        (KeyCode::Char('c'), _) => Action::OpenConfig,
        (KeyCode::Char('a'), _) => Action::AddToQueue,
        (KeyCode::Char('x'), _) => Action::ClearQueue,
        (KeyCode::Char('d'), _) | (KeyCode::Delete, _) => Action::DeleteQueueItem,
        (KeyCode::Char('s'), _) => Action::ToggleShuffle,
        (KeyCode::Char('r'), _) => Action::ToggleRepeat,
        (KeyCode::Char('`'), _) => Action::ToggleFullArtMode,
        (KeyCode::PageUp, _) => Action::PageUp,
        (KeyCode::PageDown, _) => Action::PageDown,
        (KeyCode::Home, _) => Action::Home,
        (KeyCode::End, _) => Action::End,
        (KeyCode::Tab, _) | (KeyCode::BackTab, _) => Action::ToggleFocus,
        (KeyCode::Char('['), _) => Action::ScopePrev,
        (KeyCode::Char(']'), _) => Action::ScopeNext,
        (KeyCode::Char('/'), _) => Action::OpenLocalFilter,
        (KeyCode::Char('?'), _) => Action::OpenHelp,
        (KeyCode::Char('g'), _) => Action::JumpToLetter,
        (KeyCode::Char('o'), _) => Action::OpenAlbum,
        (KeyCode::Char('O'), _) => Action::OpenArtist,
        (KeyCode::Char('K'), _) => Action::MoveUp,
        (KeyCode::Char('J'), _) => Action::MoveDown,
        (KeyCode::Char('w'), _) => Action::SaveQueue,
        (KeyCode::Char('z'), _) => Action::SleepTimer,
        (KeyCode::Char(c @ '1'..='8'), _) => Action::NavToSidebar(c as usize - '1' as usize),
        _ => Action::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stands in for a terminal with no input: every poll runs into its timeout.
    fn no_input(timeout: Duration) -> std::io::Result<bool> {
        std::thread::sleep(timeout);
        Ok(false)
    }

    // Regression: a message arriving while the loop waited for input stayed unprocessed until the
    // whole tick had passed.
    #[test]
    fn a_queued_message_ends_the_input_wait_early() {
        let start = Instant::now();
        let ready = wait_for_input(start + Duration::from_secs(5), &|| true, no_input).unwrap();
        assert!(!ready);
        assert!(start.elapsed() < Duration::from_secs(1), "waited {:?}", start.elapsed());
    }

    #[test]
    fn without_messages_the_full_wait_is_used() {
        let start = Instant::now();
        assert!(!wait_for_input(start + Duration::from_millis(80), &|| false, no_input).unwrap());
        assert!(start.elapsed() >= Duration::from_millis(80));
    }

    // Regression: a key pressed or a resize right after scrolling was thrown away.
    #[test]
    fn scrolling_does_not_swallow_the_next_event() {
        let scroll = |kind| {
            Event::Mouse(MouseEvent { kind, column: 0, row: 0, modifiers: KeyModifiers::NONE })
        };
        let key = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let down = MouseEventKind::ScrollDown;
        let mut queue = vec![scroll(down), scroll(down), key.clone()].into_iter();
        assert_eq!(drain_scroll(down, || Ok(queue.next())).unwrap(), Some(key));
        let up = scroll(MouseEventKind::ScrollUp);
        let mut queue = vec![up.clone()].into_iter();
        assert_eq!(drain_scroll(down, || Ok(queue.next())).unwrap(), Some(up));
    }

    #[test]
    fn shift_s_stops_and_s_shuffles() {
        let key = |c, m| key_to_action(KeyEvent::new(KeyCode::Char(c), m));
        assert!(matches!(key('S', KeyModifiers::SHIFT), Action::Stop));
        assert!(matches!(key('s', KeyModifiers::NONE), Action::ToggleShuffle));
        assert!(matches!(key(',', KeyModifiers::NONE), Action::SeekBack));
        assert!(matches!(key('.', KeyModifiers::NONE), Action::SeekForward));
        assert!(matches!(key('?', KeyModifiers::SHIFT), Action::OpenHelp));
    }

    #[test]
    fn input_goes_before_queued_messages() {
        let deadline = Instant::now() + Duration::from_secs(5);
        assert!(wait_for_input(deadline, &|| true, |_| Ok(true)).unwrap());
    }
}
