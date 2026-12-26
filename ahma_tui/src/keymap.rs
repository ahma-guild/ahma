//! Maps raw crossterm `KeyEvent`s to semantic `Action`s for the TUI event loop.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::state::{Focus, ModalState};

/// High-level action emitted from a key press.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Quit,
    Up,
    Down,
    Top,
    Bottom,
    Enter,
    Tab,
    BackTab,
    // Approval
    Approve,
    ApproveAlways,
    Reject,
    // Op actions
    CancelOp,
    /// Fold/unfold the selected task-tree node inline (Space) — Enter drills
    /// into the full-screen detail view instead.
    ToggleNode,
    /// Close the full-screen operation detail overlay.
    DetailClose,
    /// In the Files view: out of a document, or up a folder (SPEC R24.16).
    FilesBack,
    // Chat mode input
    FocusChat,
    /// A printable character typed into the chat input box.
    InputChar(char),
    /// A character typed while the work list or the log pane has the
    /// keyboard: the keyboard goes to the box and the character is typed
    /// there (SPEC R24.15.8), with AltGr or without (SPEC R24.15.10).
    TypeInBox(char, crossterm::event::KeyModifiers),
    /// Backspace in the chat input box.
    InputBackspace,
    /// Submit the chat input (Enter without Shift).
    InputSubmit,
    /// Insert a real newline (Shift+Enter) in the chat input.
    InputNewline,
    /// Clear the chat input (Esc when non-empty, or double-Esc).
    InputClear,
    // `/` command navigator
    NavChar(char),
    NavBackspace,
    NavComplete,
    NavEsc,
    NavSubmit,
    NavUp,
    NavDown,
    // Log monitor actions
    ToggleZoom,
    CloseLogSwitcher,
    SubmitLogSwitcher,
    Unknown,
}

// ─── Key reference (help overlay and footer) ──────────────────────────────────

/// Where a documented key applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyScope {
    /// Any panel except while typing in the chat input.
    Global,
    /// The work view (sections and tasks).
    Work,
    /// The log pane.
    Log,
    /// The chat input.
    Chat,
    /// A pending approval / scope-grant / web-access prompt.
    Gate,
}

/// One documented key binding.
pub struct KeyDoc {
    pub scope: KeyScope,
    /// The keys, as `map_key` receives them; checked by the tests below, so a
    /// documented key that does nothing fails the build's tests.
    pub keys: &'static [(KeyCode, KeyModifiers)],
    /// How the keys are written in help and the footer.
    pub label: &'static str,
    pub action: &'static str,
    /// The footer's short form (a word or two); `None` = only in `?` help.
    /// The footer is one line, so the help text is too long for it.
    pub footer: Option<&'static str>,
}

const NONE: KeyModifiers = KeyModifiers::NONE;
const CTRL: KeyModifiers = KeyModifiers::CONTROL;
const SHIFT: KeyModifiers = KeyModifiers::SHIFT;
/// Ctrl and Alt held together: how the Windows console reports AltGr.
const ALTGR: KeyModifiers = CTRL.union(KeyModifiers::ALT);

/// Whether the terminal this build reads reports a character typed with
/// AltGr as Ctrl+Alt with that character (SPEC R24.15.10). The Windows
/// console does: `@` on a Nordic or German layout arrives as `Char('@')`
/// with CONTROL | ALT. No other terminal does: there AltGr text arrives with
/// no modifier, and Ctrl+Alt with a character is a chord somebody pressed.
pub(crate) const ALTGR_IS_CTRL_ALT: bool = cfg!(windows);

/// The key as a text field takes it (SPEC R24.15.10): a character typed with
/// AltGr is that character, without the Ctrl+Alt it was reported under.
/// Shift stays, and every other key comes back as it was.
///
/// For the places that take text, and no other: a question is answered by a
/// key pressed alone, so its handlers are given the key as it came.
pub fn as_typed(key: KeyEvent) -> KeyEvent {
    as_typed_where(key, ALTGR_IS_CTRL_ALT)
}

fn as_typed_where(mut key: KeyEvent, altgr_is_ctrl_alt: bool) -> KeyEvent {
    if altgr_is_ctrl_alt
        && matches!(key.code, KeyCode::Char(c) if !c.is_control())
        && key.modifiers.difference(SHIFT) == ALTGR
    {
        key.modifiers = key.modifiers.intersection(SHIFT);
    }
    key
}

/// The single source for every key the help overlay and footer mention. The
/// help used to be hand-written next to the bindings and drifted: it said Enter
/// opened a section after Enter started opening chat, and omitted half the
/// work-view keys. `every_bound_key_is_documented` and
/// `every_documented_key_does_something` keep this table and `map_key` in step.
pub const KEY_REFERENCE: &[KeyDoc] = &[
    KeyDoc {
        scope: KeyScope::Global,
        keys: &[(KeyCode::Char('c'), CTRL)],
        label: "Ctrl-C",
        action: "cancel the running turn; again to quit",
        // Shown where `q` is a letter: see `ui::footer_keys_for_focus`.
        footer: Some("quit"),
    },
    KeyDoc {
        scope: KeyScope::Global,
        keys: &[(KeyCode::Tab, NONE), (KeyCode::BackTab, SHIFT)],
        label: "Tab",
        action: "next panel (Shift-Tab: previous)",
        footer: Some("panels"),
    },
    KeyDoc {
        scope: KeyScope::Global,
        keys: &[(KeyCode::Esc, NONE)],
        label: "Esc",
        action: "back to the message box",
        footer: None,
    },
    KeyDoc {
        scope: KeyScope::Global,
        keys: &[(KeyCode::Up, NONE), (KeyCode::Down, NONE)],
        label: "↑↓",
        action: "move / scroll",
        footer: Some("move"),
    },
    KeyDoc {
        scope: KeyScope::Global,
        keys: &[(KeyCode::Home, NONE), (KeyCode::End, NONE)],
        label: "Home End",
        action: "top / bottom",
        footer: None,
    },
    KeyDoc {
        scope: KeyScope::Global,
        keys: &[],
        label: "PgUp PgDn",
        action: "page what the pointer is over, else what has the keyboard",
        footer: None,
    },
    KeyDoc {
        scope: KeyScope::Work,
        keys: &[(KeyCode::Enter, NONE)],
        label: "Enter",
        action: "on a header: chat with that window · on a task: full detail",
        footer: Some("chat / detail"),
    },
    KeyDoc {
        scope: KeyScope::Work,
        keys: &[(KeyCode::Char(' '), NONE)],
        label: "Space",
        action: "fold/unfold; expand a task's output",
        footer: Some("expand"),
    },
    // No letter is a key here (SPEC R24.15.8): these rows say what a letter
    // does instead, and what took the letters' place.
    KeyDoc {
        scope: KeyScope::Work,
        keys: &[],
        label: "a-z",
        action: "typing starts a message: the keyboard goes to the box",
        footer: Some("write a message"),
    },
    KeyDoc {
        scope: KeyScope::Work,
        keys: &[],
        label: "/cancel",
        action: "cancel the selected operation · also /pin, /access, /projects",
        footer: None,
    },
    KeyDoc {
        scope: KeyScope::Work,
        keys: &[],
        label: "/help",
        action: "keys and commands",
        footer: Some("keys"),
    },
    KeyDoc {
        scope: KeyScope::Log,
        keys: &[(KeyCode::Enter, NONE)],
        label: "Enter",
        action: "zoom / restore the pane",
        footer: Some("zoom"),
    },
    // No letter is a key here either (SPEC R24.15.8): these rows say what a
    // letter does instead, and what took the letters' place (R24.15.9).
    KeyDoc {
        scope: KeyScope::Log,
        keys: &[],
        label: "a-z",
        action: "typing starts a message: the keyboard goes to the box",
        footer: Some("write a message"),
    },
    KeyDoc {
        scope: KeyScope::Log,
        keys: &[],
        label: "/log",
        action: "/log wrap · /log files · /log filter [text] · also /chat",
        footer: Some("wrap, files, filter"),
    },
    KeyDoc {
        scope: KeyScope::Log,
        keys: &[],
        label: "/help",
        action: "keys and commands",
        footer: Some("keys"),
    },
    KeyDoc {
        scope: KeyScope::Chat,
        keys: &[(KeyCode::Enter, NONE)],
        label: "Enter",
        action: "send",
        footer: Some("send"),
    },
    KeyDoc {
        scope: KeyScope::Chat,
        keys: &[(KeyCode::Enter, SHIFT)],
        label: "Shift-Enter",
        action: "newline",
        // In the help, not the footer: the box is on the first screen now,
        // and its one line has to say how to leave it and how to quit.
        footer: None,
    },
    KeyDoc {
        scope: KeyScope::Chat,
        keys: &[(KeyCode::Esc, NONE)],
        label: "Esc",
        action: "clear input; if empty, cancel the turn or go to the work list",
        footer: Some("clear / cancel"),
    },
    KeyDoc {
        scope: KeyScope::Chat,
        keys: &[(KeyCode::Tab, NONE), (KeyCode::BackTab, SHIFT)],
        label: "Tab",
        action: "work list, other panels (Shift-Tab: back)",
        footer: Some("work list"),
    },
    KeyDoc {
        scope: KeyScope::Chat,
        keys: &[(KeyCode::Up, NONE), (KeyCode::Down, NONE)],
        label: "↑↓",
        action: "earlier / later message (on the first / last line)",
        footer: None,
    },
    KeyDoc {
        scope: KeyScope::Chat,
        keys: &[(KeyCode::Char('t'), CTRL)],
        label: "Ctrl-T",
        action: "start `/run <tool>`",
        footer: None,
    },
    KeyDoc {
        scope: KeyScope::Chat,
        keys: &[(KeyCode::Char('/'), NONE)],
        label: "/",
        action: "commands (from an empty input)",
        footer: Some("commands"),
    },
    KeyDoc {
        scope: KeyScope::Chat,
        keys: &[(KeyCode::Char('?'), NONE)],
        label: "?",
        action: "help (from an empty input)",
        footer: Some("help"),
    },
    KeyDoc {
        scope: KeyScope::Chat,
        keys: &[(KeyCode::Char('@'), SHIFT)],
        label: "@",
        action: "name a file (where a word starts)",
        footer: None,
    },
    KeyDoc {
        scope: KeyScope::Gate,
        keys: &[(KeyCode::Char('y'), NONE)],
        label: "y",
        action: "approve (a scope grant: read+write)",
        footer: None,
    },
    KeyDoc {
        scope: KeyScope::Gate,
        keys: &[(KeyCode::Char('a'), NONE)],
        label: "a",
        action: "always allow this tool here (web: always this domain)",
        footer: None,
    },
    KeyDoc {
        scope: KeyScope::Gate,
        keys: &[(KeyCode::Char('n'), NONE)],
        label: "n",
        action: "reject — Enter and Esc also deny a grant",
        footer: None,
    },
    KeyDoc {
        scope: KeyScope::Gate,
        keys: &[
            (KeyCode::Up, NONE),
            (KeyCode::Down, NONE),
            (KeyCode::Char('k'), NONE),
            (KeyCode::Char('j'), NONE),
            (KeyCode::PageUp, NONE),
            (KeyCode::PageDown, NONE),
        ],
        label: "↑↓ j k PgUp PgDn",
        action: "scroll a grant question (its answers stay put)",
        footer: None,
    },
];

/// The documented keys for a scope, in table order.
pub fn key_docs(scope: KeyScope) -> impl Iterator<Item = &'static KeyDoc> {
    KEY_REFERENCE.iter().filter(move |d| d.scope == scope)
}

/// Convert a raw crossterm `KeyEvent` into an `Action`.
///
/// Checked in priority order:
/// 1. Command navigator (if visible)
/// 2. Log switcher modal (if open)
/// 3. Log filter (if active)
/// 4. Chat input (if in Chat mode and input is focused)
/// 5. Global / Monitor shortcuts
pub fn map_key(key: KeyEvent, focus: Focus, modal: &ModalState) -> Action {
    // Open overlays take key priority, in this order: navigator > log-file
    // switcher. (Help and the inline pickers are dispatched before map_key is
    // reached.)
    match modal {
        // The `@` file picker is typed in and chosen from with the
        // navigator's keys (SPEC R24.17).
        ModalState::Navigator(_) | ModalState::Mention(_) => return map_navigator_key(key),
        ModalState::LogFiles { .. } => return map_log_modal_key(key),
        ModalState::OperationDetail(_) => return map_op_detail_key(key),
        ModalState::LogLineDetail(_) => return map_log_line_detail_key(key),
        ModalState::Files(_) => return map_files_key(key),
        _ => {}
    }

    // If the input box is focused, let it handle key inputs.
    if focus == Focus::Chat {
        return map_chat_input_key(key);
    }

    map_global_key(key, focus)
}

// ─── Chat input ───────────────────────────────────────────────────────────────

fn map_chat_input_key(key: KeyEvent) -> Action {
    use KeyCode::*;
    use KeyModifiers as KM;

    let key = as_typed(key);

    match (key.code, key.modifiers) {
        // Submit with Enter (no modifier).
        (Enter, KM::NONE) => Action::InputSubmit,
        // Real newline with Shift+Enter.
        (Enter, KM::SHIFT) => Action::InputNewline,
        // Ctrl-C always quits.
        (Char('c'), KM::CONTROL) => Action::Quit,
        // Esc clears input.
        (Esc, _) => Action::InputClear,
        // `/` at start of line opens the navigator.
        // Detected at Action dispatch time (app.rs) because we can't easily
        // check cursor position here; InputChar('/') is emitted and app.rs
        // intercepts it when the input is empty.
        (Backspace, _) => Action::InputBackspace,
        // Tab cycles focus to monitor panels while keeping input context.
        (Tab, KM::NONE) => Action::Tab,
        (BackTab, _) => Action::BackTab,
        (Char(c), KM::NONE) | (Char(c), KM::SHIFT) => Action::InputChar(c),
        _ => Action::Unknown,
    }
}

// ─── Navigator ────────────────────────────────────────────────────────────────

fn map_navigator_key(key: KeyEvent) -> Action {
    use KeyCode::*;
    use KeyModifiers as KM;

    let key = as_typed(key);

    match (key.code, key.modifiers) {
        (Char('c'), KM::CONTROL) => Action::Quit,
        (Esc, _) => Action::NavEsc,
        (Enter, _) => Action::NavSubmit,
        (Tab, _) => Action::NavComplete,
        // The arrows only: this is a field that is typed in, and `j` and `k`
        // are letters of `/skill` and `/tasks` (ahma_tui/SPEC.md, "The command
        // navigator is a menu until something is typed").
        (Up, _) => Action::NavUp,
        (Down, _) => Action::NavDown,
        (Backspace, _) => Action::NavBackspace,
        (Char(c), KM::NONE) | (Char(c), KM::SHIFT) => Action::NavChar(c),
        _ => Action::Unknown,
    }
}

// ─── Log Switcher Modal ───────────────────────────────────────────────────────

fn map_log_modal_key(key: KeyEvent) -> Action {
    use KeyCode::*;
    use KeyModifiers as KM;

    match (key.code, key.modifiers) {
        (Char('c'), KM::CONTROL) => Action::Quit,
        (Esc, _) => Action::CloseLogSwitcher,
        (Enter, _) => Action::SubmitLogSwitcher,
        (Up, _) | (Char('k'), KM::NONE) => Action::Up,
        (Down, _) | (Char('j'), KM::NONE) => Action::Down,
        _ => Action::Unknown,
    }
}

// ─── Operation detail overlay ─────────────────────────────────────────────────

/// Keys inside the full-screen operation detail view: close (Esc/q/Enter),
/// scroll (j/k/arrows, g/G), and cancel the viewed operation (c).
fn map_op_detail_key(key: KeyEvent) -> Action {
    use KeyCode::*;
    use KeyModifiers as KM;

    match (key.code, key.modifiers) {
        (Esc, _) | (Char('q'), KM::NONE) | (Enter, _) => Action::DetailClose,
        (Char('c'), KM::CONTROL) => Action::Quit,
        (Up, _) | (Char('k'), KM::NONE) => Action::Up,
        (Down, _) | (Char('j'), KM::NONE) => Action::Down,
        (Char('g'), KM::NONE) => Action::Top,
        (Char('G'), KM::SHIFT) | (Char('G'), KM::NONE) => Action::Bottom,
        (Char('c'), KM::NONE) => Action::CancelOp,
        _ => Action::Unknown,
    }
}

/// Keys for the log-line overlay: the same close/scroll vocabulary as the
/// operation overlay, minus `c` — there is no operation behind a log line to
/// cancel, and silently accepting the key would suggest otherwise.
fn map_log_line_detail_key(key: KeyEvent) -> Action {
    use KeyCode::*;
    use KeyModifiers as KM;

    match (key.code, key.modifiers) {
        (Char('c'), KM::NONE) => Action::Unknown,
        _ => map_op_detail_key(key),
    }
}

/// Keys in the Files view (SPEC R24.16). No letter is one: it is moved in
/// with keys that are not text, and its bottom edge names them.
fn map_files_key(key: KeyEvent) -> Action {
    use KeyCode::*;
    use KeyModifiers as KM;

    match (key.code, key.modifiers) {
        (Char('c'), KM::CONTROL) => Action::Quit,
        (Esc, _) => Action::DetailClose,
        (Enter, _) | (Right, _) => Action::Enter,
        (Left, _) | (Backspace, _) => Action::FilesBack,
        (Up, _) => Action::Up,
        (Down, _) => Action::Down,
        (Home, _) => Action::Top,
        (End, _) => Action::Bottom,
        _ => Action::Unknown,
    }
}

// ─── Global (monitor) keys ───────────────────────────────────────────────────

fn map_global_key(key: KeyEvent, focus: Focus) -> Action {
    use KeyCode::*;
    use KeyModifiers as KM;

    // Neither the work list nor the log pane has letter keys: what is typed
    // there is for the box (SPEC R24.15.8). Space is not the start of a
    // message: in the work list it unfolds a row, in the log pane it does
    // nothing. So no arm below is a letter. Only this decision reads the key
    // as typed (SPEC R24.15.10): Space with AltGr still unfolds nothing.
    let typed = as_typed(key);
    if let Char(c) = typed.code
        && c != ' '
        && (typed.modifiers == KM::NONE || typed.modifiers == KM::SHIFT)
    {
        return Action::TypeInBox(c, typed.modifiers);
    }

    match (key.code, key.modifiers) {
        (Char('c'), KM::CONTROL) => Action::Quit,

        // Navigation
        (Up, _) => Action::Up,
        (Down, _) => Action::Down,
        (Home, _) => Action::Top,
        (End, _) => Action::Bottom,
        (Tab, KM::NONE) => Action::Tab,
        (BackTab, _) => Action::BackTab,

        // Enter zooms the log pane to full screen and back; in the work list
        // it opens what is selected.
        (Enter, _) if focus == Focus::Log => Action::ToggleZoom,
        (Enter, _) => Action::Enter,

        (Char(' '), KM::NONE) if focus == Focus::Work => Action::ToggleNode,

        (Esc, _) => Action::FocusChat,

        _ => Action::Unknown,
    }
}

// ─── Tests ──────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{CommandNavigator, Focus, ModalState};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    /// Build a KeyEvent with the given code and modifiers.
    fn k(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    fn documented(scopes: &[KeyScope], code: KeyCode) -> bool {
        KEY_REFERENCE
            .iter()
            .filter(|d| scopes.contains(&d.scope))
            .any(|d| d.keys.iter().any(|(c, _)| *c == code))
    }

    /// Every key the work view and log pane act on is in the help. The help
    /// was hand-written and drifted from the bindings; this is what stops it.
    #[test]
    fn every_bound_key_is_documented() {
        let mut universe: Vec<KeyEvent> = Vec::new();
        for c in ('a'..='z').chain('0'..='9').chain([' ', '/', '?']) {
            universe.push(k(KeyCode::Char(c), KeyModifiers::NONE));
        }
        for c in 'A'..='Z' {
            universe.push(k(KeyCode::Char(c), KeyModifiers::SHIFT));
        }
        for code in [
            KeyCode::Enter,
            KeyCode::Esc,
            KeyCode::Tab,
            KeyCode::BackTab,
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::Left,
            KeyCode::Right,
            KeyCode::Backspace,
        ] {
            universe.push(kn(code));
        }
        universe.push(k(KeyCode::Char('c'), KeyModifiers::CONTROL));

        for (focus, scope) in [(Focus::Work, KeyScope::Work), (Focus::Log, KeyScope::Log)] {
            for key in &universe {
                let action = map_key(*key, focus, &ModalState::None);
                // Typed in the work list, a character is text for the box,
                // which the table says once, not once a letter.
                if matches!(action, Action::Unknown | Action::TypeInBox(..)) {
                    continue;
                }
                assert!(
                    documented(&[KeyScope::Global, scope, KeyScope::Gate], key.code),
                    "{:?} does {action:?} in {focus:?} but is not in KEY_REFERENCE",
                    key.code
                );
            }
        }
    }

    /// Every documented work-view, log and global key does something there.
    #[test]
    fn every_documented_key_does_something() {
        for doc in KEY_REFERENCE {
            let focuses: &[Focus] = match doc.scope {
                KeyScope::Global => &[Focus::Work, Focus::Log],
                KeyScope::Work => &[Focus::Work],
                KeyScope::Log => &[Focus::Log],
                // Handled before map_key; checked in app.rs.
                KeyScope::Chat | KeyScope::Gate => continue,
            };
            for &(code, mods) in doc.keys {
                for &focus in focuses {
                    assert_ne!(
                        map_key(k(code, mods), focus, &ModalState::None),
                        Action::Unknown,
                        "`{}` is documented as '{}' but does nothing in {focus:?}",
                        doc.label,
                        doc.action
                    );
                }
            }
        }
    }

    /// Build a KeyEvent with no modifiers.
    fn kn(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn navigator_modal() -> ModalState {
        ModalState::Navigator(CommandNavigator::default())
    }

    fn logfiles_modal() -> ModalState {
        ModalState::LogFiles { selected: 0 }
    }

    fn none_modal() -> ModalState {
        ModalState::None
    }

    fn op_detail_modal() -> ModalState {
        ModalState::OperationDetail(crate::state::OperationDetailState {
            op_id: "op_1".into(),
            instance_id: None,
            scroll: 0,
        })
    }

    fn log_line_modal() -> ModalState {
        ModalState::LogLineDetail(crate::state::LogLineDetailState {
            text: "pid=1 role=bridge INFO something long".into(),
            scroll: 0,
        })
    }

    /// The log-line overlay shares the close/scroll vocabulary of the operation
    /// overlay, so muscle memory carries over between the two.
    #[test]
    fn log_line_detail_close_and_scroll_keys() {
        for (key, want) in [
            (kn(KeyCode::Esc), Action::DetailClose),
            (kn(KeyCode::Char('q')), Action::DetailClose),
            (kn(KeyCode::Enter), Action::DetailClose),
            (kn(KeyCode::Char('j')), Action::Down),
            (kn(KeyCode::Char('k')), Action::Up),
            (kn(KeyCode::Char('g')), Action::Top),
            (k(KeyCode::Char('G'), KeyModifiers::SHIFT), Action::Bottom),
        ] {
            assert_eq!(
                map_key(key, Focus::Log, &log_line_modal()),
                want,
                "key {key:?}"
            );
        }
    }

    /// `c` cancels the operation behind the *operation* overlay. There is no
    /// operation behind a log line, so the key must do nothing rather than
    /// silently imply one was cancelled.
    #[test]
    fn log_line_detail_does_not_borrow_the_cancel_key() {
        assert_eq!(
            map_key(kn(KeyCode::Char('c')), Focus::Log, &log_line_modal()),
            Action::Unknown
        );
        assert_eq!(
            map_key(kn(KeyCode::Char('c')), Focus::Log, &op_detail_modal()),
            Action::CancelOp,
            "the operation overlay keeps its cancel key"
        );
    }

    // ─── Operation detail overlay dispatch (map_op_detail_key) ──────────────────

    #[test]
    fn op_detail_close_and_scroll_keys() {
        for (key, want) in [
            (kn(KeyCode::Esc), Action::DetailClose),
            (kn(KeyCode::Char('q')), Action::DetailClose),
            (kn(KeyCode::Enter), Action::DetailClose),
            (kn(KeyCode::Char('j')), Action::Down),
            (kn(KeyCode::Char('k')), Action::Up),
            (kn(KeyCode::Char('g')), Action::Top),
            (k(KeyCode::Char('G'), KeyModifiers::SHIFT), Action::Bottom),
            (kn(KeyCode::Char('c')), Action::CancelOp),
        ] {
            assert_eq!(
                map_key(key, Focus::Chat, &op_detail_modal()),
                want,
                "key {key:?}"
            );
        }
    }

    /// The overlay outranks chat-input mapping even while chat is focused —
    /// typing must not leak into the input box behind the overlay.
    #[test]
    fn op_detail_swallows_plain_chars() {
        assert_eq!(
            map_key(kn(KeyCode::Char('x')), Focus::Chat, &op_detail_modal()),
            Action::Unknown
        );
    }

    #[test]
    fn space_folds_tree_node_in_ops_focus() {
        assert_eq!(
            map_key(kn(KeyCode::Char(' ')), Focus::Work, &none_modal()),
            Action::ToggleNode
        );
    }

    // ─── Navigator modal dispatch (map_navigator_key) ───────────────────────────

    #[test]
    fn navigator_esc() {
        assert_eq!(
            map_key(kn(KeyCode::Esc), Focus::Chat, &navigator_modal()),
            Action::NavEsc
        );
    }

    #[test]
    fn navigator_enter() {
        assert_eq!(
            map_key(kn(KeyCode::Enter), Focus::Chat, &navigator_modal()),
            Action::NavSubmit
        );
    }

    #[test]
    fn navigator_tab() {
        assert_eq!(
            map_key(kn(KeyCode::Tab), Focus::Chat, &navigator_modal()),
            Action::NavComplete
        );
    }

    #[test]
    fn navigator_up_and_k() {
        assert_eq!(
            map_key(kn(KeyCode::Up), Focus::Chat, &navigator_modal()),
            Action::NavUp
        );
        // `k` is a letter of `/skill`: it is typed, not a way up the list.
        assert_eq!(
            map_key(kn(KeyCode::Char('k')), Focus::Chat, &navigator_modal()),
            Action::NavChar('k')
        );
    }

    #[test]
    fn navigator_down_and_j() {
        assert_eq!(
            map_key(kn(KeyCode::Down), Focus::Chat, &navigator_modal()),
            Action::NavDown
        );
        assert_eq!(
            map_key(kn(KeyCode::Char('j')), Focus::Chat, &navigator_modal()),
            Action::NavChar('j')
        );
    }

    #[test]
    fn navigator_backspace() {
        assert_eq!(
            map_key(kn(KeyCode::Backspace), Focus::Chat, &navigator_modal()),
            Action::NavBackspace
        );
    }

    #[test]
    fn navigator_char_none_and_shift() {
        assert_eq!(
            map_key(kn(KeyCode::Char('x')), Focus::Chat, &navigator_modal()),
            Action::NavChar('x')
        );
        assert_eq!(
            map_key(
                k(KeyCode::Char('X'), KeyModifiers::SHIFT),
                Focus::Chat,
                &navigator_modal()
            ),
            Action::NavChar('X')
        );
    }

    #[test]
    fn navigator_unknown_fallthrough() {
        // A control char that matches no arm.
        assert_eq!(
            map_key(
                k(KeyCode::Char('a'), KeyModifiers::CONTROL),
                Focus::Chat,
                &navigator_modal()
            ),
            Action::Unknown
        );
    }

    #[test]
    fn navigator_ctrl_c_quits() {
        // Ctrl-C is documented as a universal quit; the navigator modal must
        // not swallow it (matches the fix already applied to chat input,
        // global keys, and the op-detail overlay).
        assert_eq!(
            map_key(
                k(KeyCode::Char('c'), KeyModifiers::CONTROL),
                Focus::Chat,
                &navigator_modal()
            ),
            Action::Quit
        );
    }

    // ─── Log switcher modal dispatch (map_log_modal_key) ────────────────────────

    #[test]
    fn log_modal_esc() {
        assert_eq!(
            map_key(kn(KeyCode::Esc), Focus::Chat, &logfiles_modal()),
            Action::CloseLogSwitcher
        );
    }

    #[test]
    fn log_modal_enter() {
        assert_eq!(
            map_key(kn(KeyCode::Enter), Focus::Chat, &logfiles_modal()),
            Action::SubmitLogSwitcher
        );
    }

    #[test]
    fn log_modal_up_and_k() {
        assert_eq!(
            map_key(kn(KeyCode::Up), Focus::Chat, &logfiles_modal()),
            Action::Up
        );
        assert_eq!(
            map_key(kn(KeyCode::Char('k')), Focus::Chat, &logfiles_modal()),
            Action::Up
        );
    }

    #[test]
    fn log_modal_down_and_j() {
        assert_eq!(
            map_key(kn(KeyCode::Down), Focus::Chat, &logfiles_modal()),
            Action::Down
        );
        assert_eq!(
            map_key(kn(KeyCode::Char('j')), Focus::Chat, &logfiles_modal()),
            Action::Down
        );
    }

    #[test]
    fn log_modal_unknown_fallthrough() {
        assert_eq!(
            map_key(kn(KeyCode::Char('z')), Focus::Chat, &logfiles_modal()),
            Action::Unknown
        );
    }

    #[test]
    fn log_modal_ctrl_c_quits() {
        assert_eq!(
            map_key(
                k(KeyCode::Char('c'), KeyModifiers::CONTROL),
                Focus::Chat,
                &logfiles_modal()
            ),
            Action::Quit
        );
    }

    // ─── Chat input dispatch (map_chat_input_key) ───────────────────────────────

    #[test]
    fn chat_input_submit() {
        assert_eq!(
            map_key(kn(KeyCode::Enter), Focus::Chat, &none_modal()),
            Action::InputSubmit
        );
    }

    #[test]
    fn chat_input_newline_shift_enter() {
        assert_eq!(
            map_key(
                k(KeyCode::Enter, KeyModifiers::SHIFT),
                Focus::Chat,
                &none_modal()
            ),
            Action::InputNewline
        );
    }

    #[test]
    fn chat_input_ctrl_c_quits() {
        assert_eq!(
            map_key(
                k(KeyCode::Char('c'), KeyModifiers::CONTROL),
                Focus::Chat,
                &none_modal()
            ),
            Action::Quit
        );
    }

    #[test]
    fn chat_input_esc_clears() {
        assert_eq!(
            map_key(kn(KeyCode::Esc), Focus::Chat, &none_modal()),
            Action::InputClear
        );
    }

    #[test]
    fn chat_input_backspace() {
        assert_eq!(
            map_key(kn(KeyCode::Backspace), Focus::Chat, &none_modal()),
            Action::InputBackspace
        );
    }

    #[test]
    fn chat_input_tab() {
        assert_eq!(
            map_key(kn(KeyCode::Tab), Focus::Chat, &none_modal()),
            Action::Tab
        );
    }

    #[test]
    fn chat_input_backtab() {
        assert_eq!(
            map_key(kn(KeyCode::BackTab), Focus::Chat, &none_modal()),
            Action::BackTab
        );
    }

    #[test]
    fn chat_input_char_none_and_shift() {
        assert_eq!(
            map_key(kn(KeyCode::Char('h')), Focus::Chat, &none_modal()),
            Action::InputChar('h')
        );
        assert_eq!(
            map_key(
                k(KeyCode::Char('H'), KeyModifiers::SHIFT),
                Focus::Chat,
                &none_modal()
            ),
            Action::InputChar('H')
        );
    }

    #[test]
    fn chat_input_slash_emits_inputchar() {
        // `/` in the chat box is emitted as InputChar; app.rs intercepts it.
        assert_eq!(
            map_key(kn(KeyCode::Char('/')), Focus::Chat, &none_modal()),
            Action::InputChar('/')
        );
    }

    #[test]
    fn chat_input_unknown_fallthrough() {
        // Ctrl + non-'c' char hits no arm in the chat input map.
        assert_eq!(
            map_key(
                k(KeyCode::Char('x'), KeyModifiers::CONTROL),
                Focus::Chat,
                &none_modal()
            ),
            Action::Unknown
        );
    }

    // ─── Global / monitor dispatch (map_global_key) ─────────────────────────────

    #[test]
    fn global_quit_ctrl_c() {
        assert_eq!(
            map_key(
                k(KeyCode::Char('c'), KeyModifiers::CONTROL),
                Focus::Work,
                &none_modal()
            ),
            Action::Quit
        );
    }

    #[test]
    fn global_up_and_down_arrows() {
        assert_eq!(
            map_key(kn(KeyCode::Up), Focus::Work, &none_modal()),
            Action::Up
        );
        assert_eq!(
            map_key(kn(KeyCode::Down), Focus::Work, &none_modal()),
            Action::Down
        );
    }

    /// A navigator that is open takes the key, whatever has the keyboard
    /// under it.
    #[test]
    fn an_open_navigator_takes_the_key_before_the_box() {
        assert_eq!(
            map_key(kn(KeyCode::Esc), Focus::Chat, &navigator_modal()),
            Action::NavEsc
        );
    }

    #[test]
    fn global_tab_and_backtab() {
        assert_eq!(
            map_key(kn(KeyCode::Tab), Focus::Work, &none_modal()),
            Action::Tab
        );
        assert_eq!(
            map_key(kn(KeyCode::BackTab), Focus::Work, &none_modal()),
            Action::BackTab
        );
    }

    #[test]
    fn global_enter_on_log_is_zoom() {
        assert_eq!(
            map_key(kn(KeyCode::Enter), Focus::Log, &none_modal()),
            Action::ToggleZoom
        );
    }

    #[test]
    fn global_enter_elsewhere_is_enter() {
        assert_eq!(
            map_key(kn(KeyCode::Enter), Focus::Work, &none_modal()),
            Action::Enter
        );
    }

    /// The log pane has no letter keys either (SPEC R24.15.8). Its `q` quit
    /// ahma and its `i` hid the conversation for anyone who typed a moment
    /// after the keyboard had moved there; what they did is `/quit`, `/chat`,
    /// `/help` and the `/log` commands (R24.15.9).
    #[test]
    fn in_the_log_pane_every_character_is_for_the_box() {
        let plain = ('a'..='z').chain('0'..='9').chain("/?!#.,-'\"".chars());
        for c in plain {
            assert_eq!(
                map_key(kn(KeyCode::Char(c)), Focus::Log, &none_modal()),
                Action::TypeInBox(c, KeyModifiers::NONE),
                "{c:?}"
            );
        }
        for c in ('A'..='Z').chain("?!#".chars()) {
            assert_eq!(
                map_key(
                    k(KeyCode::Char(c), KeyModifiers::SHIFT),
                    Focus::Log,
                    &none_modal()
                ),
                Action::TypeInBox(c, KeyModifiers::SHIFT),
                "Shift {c:?}"
            );
        }
        // Space starts no message, and a viewer has nothing to unfold.
        assert_eq!(
            map_key(kn(KeyCode::Char(' ')), Focus::Log, &none_modal()),
            Action::Unknown
        );
    }

    /// The pane is still moved in and left with keys that are not text.
    #[test]
    fn the_log_pane_is_moved_in_with_keys_that_are_not_text() {
        for (code, action) in [
            (KeyCode::Up, Action::Up),
            (KeyCode::Down, Action::Down),
            (KeyCode::Home, Action::Top),
            (KeyCode::End, Action::Bottom),
            (KeyCode::Enter, Action::ToggleZoom),
            (KeyCode::Tab, Action::Tab),
            (KeyCode::Esc, Action::FocusChat),
        ] {
            assert_eq!(
                map_key(kn(code), Focus::Log, &none_modal()),
                action,
                "{code:?}"
            );
        }
        assert_eq!(
            map_key(
                k(KeyCode::Char('c'), KeyModifiers::CONTROL),
                Focus::Log,
                &none_modal()
            ),
            Action::Quit
        );
    }

    /// The work list has no letter keys (SPEC R24.15.8): whatever is typed
    /// there is for the box. `q` quit ahma, `c` cancelled a command and `i`
    /// hid the conversation for anyone who typed a moment after the keyboard
    /// had moved.
    #[test]
    fn in_the_work_list_every_character_is_for_the_box() {
        let plain = ('a'..='z').chain('0'..='9').chain("/?!#.,-'\"".chars());
        for c in plain {
            assert_eq!(
                map_key(kn(KeyCode::Char(c)), Focus::Work, &none_modal()),
                Action::TypeInBox(c, KeyModifiers::NONE),
                "{c:?}"
            );
        }
        for c in ('A'..='Z').chain("?!#".chars()) {
            assert_eq!(
                map_key(
                    k(KeyCode::Char(c), KeyModifiers::SHIFT),
                    Focus::Work,
                    &none_modal()
                ),
                Action::TypeInBox(c, KeyModifiers::SHIFT),
                "Shift {c:?}"
            );
        }
        // Space is not the start of a message: it unfolds the selected row.
        assert_eq!(
            map_key(kn(KeyCode::Char(' ')), Focus::Work, &none_modal()),
            Action::ToggleNode
        );
        // Ctrl-C is not text.
        assert_eq!(
            map_key(
                k(KeyCode::Char('c'), KeyModifiers::CONTROL),
                Focus::Work,
                &none_modal()
            ),
            Action::Quit
        );
    }

    /// With no letters, the ends of a list are reached by the keys named for
    /// it, in the log pane as well.
    #[test]
    fn home_and_end_go_to_the_top_and_the_bottom() {
        for focus in [Focus::Work, Focus::Log] {
            assert_eq!(
                map_key(kn(KeyCode::Home), focus, &none_modal()),
                Action::Top,
                "{focus:?}"
            );
            assert_eq!(
                map_key(kn(KeyCode::End), focus, &none_modal()),
                Action::Bottom,
                "{focus:?}"
            );
        }
    }

    #[test]
    fn global_esc_focuses_chat() {
        assert_eq!(
            map_key(kn(KeyCode::Esc), Focus::Work, &none_modal()),
            Action::FocusChat
        );
    }
}

#[cfg(test)]
mod files_view_tests {
    use super::*;
    use crate::state::{Focus, ModalState};

    /// The Files view is moved in with keys that are not text (SPEC R24.16):
    /// no letter does anything there, whichever pane had the keyboard.
    #[test]
    fn the_files_view_has_its_own_keys() {
        let root = tempfile::tempdir().unwrap();
        let (files, _) = crate::files::FilesState::open(root.path(), "").unwrap();
        let modal = ModalState::Files(files);
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);

        for focus in [Focus::Chat, Focus::Work, Focus::Log] {
            for (code, does) in [
                (KeyCode::Esc, Action::DetailClose),
                (KeyCode::Enter, Action::Enter),
                (KeyCode::Right, Action::Enter),
                (KeyCode::Left, Action::FilesBack),
                (KeyCode::Backspace, Action::FilesBack),
                (KeyCode::Up, Action::Up),
                (KeyCode::Down, Action::Down),
                (KeyCode::Home, Action::Top),
                (KeyCode::End, Action::Bottom),
                (KeyCode::Char('q'), Action::Unknown),
                (KeyCode::Char('j'), Action::Unknown),
                (KeyCode::Char('/'), Action::Unknown),
                (KeyCode::Tab, Action::Unknown),
            ] {
                assert_eq!(
                    map_key(key(code), focus, &modal),
                    does,
                    "{code:?} in {focus:?}"
                );
            }
            assert_eq!(
                map_key(
                    KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                    focus,
                    &modal
                ),
                Action::Quit
            );
        }
    }
}

#[cfg(test)]
mod altgr_tests {
    use super::*;
    use crate::state::{CommandNavigator, Focus, ModalState};

    /// What a Nordic or German layout types with AltGr, and a letter and a
    /// digit that other layouts put there.
    const ALTGR_TEXT: &str = "@{[]}\\|~$€µą2";

    /// The key the Windows console reports for a character typed with AltGr.
    fn altgr(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), ALTGR)
    }

    fn parts(key: KeyEvent) -> (KeyCode, KeyModifiers) {
        (key.code, key.modifiers)
    }

    /// A character typed with AltGr is that character (SPEC R24.15.10). The
    /// Windows console reports it as Ctrl+Alt with the character; read as a
    /// chord, `@` and `{` were typed nowhere.
    #[test]
    fn a_character_typed_with_altgr_is_that_character() {
        for c in ALTGR_TEXT.chars().chain([' ']) {
            assert_eq!(
                parts(as_typed_where(altgr(c), true)),
                (KeyCode::Char(c), KeyModifiers::NONE),
                "{c:?}"
            );
        }
        // Shift stays: it is how the character was typed, as without AltGr.
        let shifted = KeyEvent::new(KeyCode::Char('Ä'), ALTGR.union(SHIFT));
        assert_eq!(
            parts(as_typed_where(shifted, true)),
            (KeyCode::Char('Ä'), KeyModifiers::SHIFT)
        );
    }

    /// Only Ctrl and Alt together, on a character, is AltGr. Every other key
    /// comes back as it was pressed.
    #[test]
    fn a_key_that_is_not_an_altgr_character_is_left_alone() {
        for key in [
            KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('X'), KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Char('C'), CTRL.union(SHIFT)),
            KeyEvent::new(KeyCode::Char('b'), KeyModifiers::ALT),
            KeyEvent::new(KeyCode::Char('@'), ALTGR.union(KeyModifiers::SUPER)),
            KeyEvent::new(KeyCode::Char('\u{3}'), ALTGR),
            KeyEvent::new(KeyCode::Left, ALTGR),
            KeyEvent::new(KeyCode::Enter, ALTGR),
            KeyEvent::new(KeyCode::Backspace, ALTGR),
        ] {
            assert_eq!(parts(as_typed_where(key, true)), parts(key), "{key:?}");
        }
    }

    /// Off Windows a character never arrives as Ctrl+Alt unless somebody held
    /// Ctrl and Alt: there the chord stays a chord.
    #[test]
    fn where_altgr_is_not_ctrl_alt_the_chord_stays_a_chord() {
        for c in ALTGR_TEXT.chars().chain(['b', 't', ' ']) {
            assert_eq!(
                parts(as_typed_where(altgr(c), false)),
                parts(altgr(c)),
                "{c:?}"
            );
        }
    }

    /// In the work list and the log pane an AltGr character is the start of
    /// a message like any other (SPEC R24.15.8, R24.15.10). Where AltGr is
    /// not reported as Ctrl+Alt, the same key is a chord and does nothing.
    #[test]
    fn an_altgr_character_starts_a_message_from_the_list_and_the_pane() {
        for focus in [Focus::Work, Focus::Log] {
            for c in ALTGR_TEXT.chars() {
                let want = if ALTGR_IS_CTRL_ALT {
                    Action::TypeInBox(c, KeyModifiers::NONE)
                } else {
                    Action::Unknown
                };
                assert_eq!(
                    map_key(altgr(c), focus, &ModalState::None),
                    want,
                    "{c:?} in {focus:?}"
                );
            }
            // Space typed with AltGr starts no message and unfolds no row.
            assert_eq!(
                map_key(altgr(' '), focus, &ModalState::None),
                Action::Unknown,
                "{focus:?}"
            );
        }
    }

    /// The commands and the box take it as text too.
    #[test]
    fn an_altgr_character_is_text_in_the_commands_and_the_box() {
        let navigator = ModalState::Navigator(CommandNavigator::default());
        for c in ALTGR_TEXT.chars() {
            let (in_commands, in_box) = if ALTGR_IS_CTRL_ALT {
                (Action::NavChar(c), Action::InputChar(c))
            } else {
                (Action::Unknown, Action::Unknown)
            };
            assert_eq!(
                map_key(altgr(c), Focus::Chat, &navigator),
                in_commands,
                "{c:?}"
            );
            assert_eq!(
                map_key(altgr(c), Focus::Chat, &ModalState::None),
                in_box,
                "{c:?}"
            );
        }
    }

    /// Ctrl-C is not text anywhere, and a view that takes no text has no
    /// AltGr keys: `q` and `c` of the operation view are keys pressed alone.
    #[test]
    fn chords_and_viewer_keys_are_as_they_were() {
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        let navigator = ModalState::Navigator(CommandNavigator::default());
        for (focus, modal) in [
            (Focus::Work, ModalState::None),
            (Focus::Log, ModalState::None),
            (Focus::Chat, ModalState::None),
            (Focus::Chat, navigator),
        ] {
            assert_eq!(map_key(ctrl_c, focus, &modal), Action::Quit, "{focus:?}");
            assert_eq!(
                map_key(
                    KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL),
                    focus,
                    &modal
                ),
                Action::Unknown,
                "Ctrl-X in {focus:?}"
            );
        }

        let detail = ModalState::OperationDetail(crate::state::OperationDetailState {
            op_id: "op_1".into(),
            instance_id: None,
            scroll: 0,
        });
        let log_files = ModalState::LogFiles { selected: 0 };
        let root = tempfile::tempdir().unwrap();
        let (files, _) = crate::files::FilesState::open(root.path(), "").unwrap();
        let files = ModalState::Files(files);
        for modal in [&detail, &log_files, &files] {
            for c in ['q', 'c', 'j', 'k', '@'] {
                assert_eq!(
                    map_key(altgr(c), Focus::Work, modal),
                    Action::Unknown,
                    "AltGr {c:?}"
                );
            }
        }
    }
}

#[cfg(test)]
mod mention_tests {
    use super::*;
    use crate::state::{CommandNavigator, Focus, ModalState};

    /// The file picker is typed in and chosen from with the navigator's keys
    /// (SPEC R24.17), whichever pane had the keyboard.
    #[test]
    fn the_file_picker_has_the_navigators_keys() {
        let root = tempfile::tempdir().unwrap();
        let (picker, _) = crate::mention::MentionPicker::open(root.path());
        let modal = ModalState::Mention(picker);
        let navigator = ModalState::Navigator(CommandNavigator::default());
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);

        for focus in [Focus::Chat, Focus::Work, Focus::Log] {
            for (code, does) in [
                (KeyCode::Esc, Action::NavEsc),
                (KeyCode::Enter, Action::NavSubmit),
                (KeyCode::Tab, Action::NavComplete),
                (KeyCode::Up, Action::NavUp),
                (KeyCode::Down, Action::NavDown),
                (KeyCode::Backspace, Action::NavBackspace),
                (KeyCode::Char('j'), Action::NavChar('j')),
                (KeyCode::Char('/'), Action::NavChar('/')),
                (KeyCode::Char(' '), Action::NavChar(' ')),
            ] {
                assert_eq!(
                    map_key(key(code), focus, &modal),
                    does,
                    "{code:?} in {focus:?}"
                );
                assert_eq!(
                    map_key(key(code), focus, &modal),
                    map_key(key(code), focus, &navigator),
                    "{code:?} is the navigator's key too"
                );
            }
            assert_eq!(
                map_key(
                    KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                    focus,
                    &modal
                ),
                Action::Quit
            );
        }
    }
}
