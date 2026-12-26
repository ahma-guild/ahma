//! Ratatui event loop and action dispatcher.
//!
//! [`run`] launches the ratatui terminal UI and restores the terminal on the
//! way out, including on panic.

use anyhow::Result;
use tracing::debug;

use crate::connection::ResolvedConnection;

// ─── Public entry point ───────────────────────────────────────────────────────

/// Launch the TUI. Restores the terminal on exit, even on error.
pub async fn run(
    connection: &ResolvedConnection,
    profile_override: Option<String>,
    workspace_path: Option<std::path::PathBuf>,
    token_prefs: crate::TokenPrefs,
    initial_command: Option<String>,
) -> Result<()> {
    use crate::session::{Session, SessionOptions, run_session};
    use crate::state::Capabilities;
    use crate::theme::Theme;

    let unicode = detect_unicode();
    let theme = Theme::with_color(unicode, !no_color());
    let mut session = Session::start(
        connection,
        SessionOptions {
            profile_override,
            workspace_path,
            token_prefs,
            initial_command,
            unicode,
            surface: ahma_common::hub::Surface::Tui,
            caps: Capabilities::terminal(),
        },
    );
    // The terminal is attached from the first frame: it is always a subscriber,
    // never the hub (SPEC R-HUB.9). It used to bind the hub socket itself when it
    // started first, which made the observability of every other client depend on
    // this window staying open: quitting the TUI unlinked the socket and every
    // attached instance lost its event stream until it reconnected. The per-user
    // hub owns the hub; this process only watches it, and quitting sends nothing
    // but EOF.
    session.set_attended(true);

    let mut frontend = TerminalFrontend::enter(theme)?;
    let result = run_session(&mut session, &mut frontend).await;

    // Always restore the terminal: one restore path, shared with the guard's
    // `Drop` and its panic hook, so a crash cannot leave the user in raw mode on
    // the alternate screen with the panic message written somewhere they cannot
    // see (ahma_tui/SPEC.md, Non-Functional Requirements). Explicit here rather
    // than left to the drop at end of scope so the terminal is back to normal
    // before anything else this function might print.
    frontend.restore();
    // End the hub MCP session now, so the hub stops this session's worker
    // instead of leaving it until the session idles out.
    session.close(std::time::Duration::from_secs(3)).await;
    result
}

/// The terminal as a surface (SPEC R-UI): crossterm events in, ratatui frames
/// out.
struct TerminalFrontend {
    terminal: ratatui::Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>,
    events: crossterm::event::EventStream,
    theme: crate::theme::Theme,
    guard: crate::terminal_guard::TerminalGuard,
}

impl TerminalFrontend {
    /// Take over the terminal.
    fn enter(theme: crate::theme::Theme) -> Result<Self> {
        use crossterm::{
            event::{
                EnableBracketedPaste, EnableMouseCapture, EventStream, KeyboardEnhancementFlags,
                PushKeyboardEnhancementFlags,
            },
            execute,
            terminal::{EnterAlternateScreen, enable_raw_mode, supports_keyboard_enhancement},
        };
        use ratatui::{Terminal, backend::CrosstermBackend};

        // The teardown counterparts of these (LeaveAlternateScreen, DisableMouseCapture,
        // DisableBracketedPaste, PopKeyboardEnhancementFlags, disable_raw_mode) are
        // deliberately not imported here: they belong to `terminal_guard`, which owns
        // the single restore path. Undoing the setup from two places is how the panic
        // path came to be missed.
        enable_raw_mode()?;
        // Arm the restore *immediately*, before the rest of the setup. From here on
        // every exit path — normal, `?`, or panic — puts the terminal back; see
        // `terminal_guard`. Armed before `execute!` rather than after, because a
        // failure partway through the setup used to return `Err` with raw mode
        // already on.
        let guard = crate::terminal_guard::TerminalGuard::arm();
        let mut stdout = std::io::stdout();
        // Bracketed paste makes the terminal deliver a paste as a single `Event::Paste`
        // (interior newlines included) instead of a stream of keystrokes. Without it, a
        // pasted trailing newline arrives as `Enter` and auto-submits, and a multi-line
        // paste fires one submission per line. See the `Event::Paste` handler below.
        execute!(
            stdout,
            EnterAlternateScreen,
            EnableMouseCapture,
            EnableBracketedPaste
        )?;
        // Enable the Kitty keyboard protocol's escape-code disambiguation when the
        // terminal supports it. Without it, terminals collapse Shift+Enter into a
        // plain Enter, so it would submit instead of inserting a newline. We remember
        // whether the push succeeded so teardown only pops when we actually enabled it.
        let keyboard_enhanced = matches!(supports_keyboard_enhancement(), Ok(true));
        if keyboard_enhanced {
            execute!(
                stdout,
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            )?;
            // Tell the guard only once the push has actually succeeded: popping a
            // flag that was never pushed unbalances crossterm's stack.
            guard.set_keyboard_enhanced(true);
        }
        let mut terminal = Terminal::new(CrosstermBackend::new(stdout))?;
        terminal.clear()?;
        Ok(Self {
            terminal,
            events: EventStream::new(),
            theme,
            guard,
        })
    }

    fn restore(&self) {
        self.guard.restore();
    }
}

impl crate::session::Frontend for TerminalFrontend {
    type Input = crossterm::event::Event;

    async fn next_input(&mut self) -> Option<crossterm::event::Event> {
        use futures::StreamExt;
        loop {
            match self.events.next().await {
                Some(Ok(event)) => return Some(event),
                Some(Err(e)) => debug!("terminal event error: {e}"),
                None => return None,
            }
        }
    }

    fn handle_input(
        &mut self,
        event: crossterm::event::Event,
        session: &mut crate::session::Session,
    ) -> Result<()> {
        use crossterm::event::Event;
        let state = &mut session.state;
        match event {
            Event::Key(key) => handle_key(key, state),
            Event::Resize(..) => {
                self.terminal.autoresize()?;
            }
            Event::Mouse(mouse_event) => {
                state
                    .last_mouse_pos
                    .set(Some((mouse_event.column, mouse_event.row)));
                match mouse_event.kind {
                    crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left) => {
                        // A click is user input: disarm the startup
                        // auto-switch to the task view.
                        state.auto_view_pending = false;
                        handle_mouse_click(mouse_event.column, mouse_event.row, state);
                    }
                    crossterm::event::MouseEventKind::ScrollUp => {
                        handle_mouse_scroll(mouse_event.column, mouse_event.row, true, state);
                    }
                    crossterm::event::MouseEventKind::ScrollDown => {
                        handle_mouse_scroll(mouse_event.column, mouse_event.row, false, state);
                    }
                    _ => {}
                }
            }
            Event::Paste(text) => {
                // Show the pasted text in the chat input but do NOT submit it.
                // A trailing newline (e.g. pasting "somecommand\n") is dropped so
                // it does not trigger a send; the user must press Enter themselves.
                // Interior newlines are kept, so a multi-line paste appears as
                // multiple lines in one input rather than many separate requests.
                paste(state, &text);
            }
            _ => {}
        }
        Ok(())
    }

    fn tick_interval(&self, state: &crate::state::AppState) -> std::time::Duration {
        use std::time::Duration;
        if (state.chat_scroll_current.get() - state.chat_scroll_target.get()).abs() > 0.01
            || (state.log_scroll_current.get() - state.log_scroll_target.get()).abs() > 0.01
            || (state.chat_input_height_current.get() - state.chat_input_height_target.get()).abs()
                > 0.01
            || state
                .accordion
                .as_ref()
                .is_some_and(|a| a.is_active(crate::ui::wall_ms()))
        {
            Duration::from_millis(15)
        } else if chat_in_progress(state) {
            Duration::from_millis(100)
        } else {
            Duration::from_millis(250)
        }
    }

    fn on_tick(&mut self, session: &mut crate::session::Session) {
        update_scroll_animations(&mut session.state);
    }

    fn present(&mut self, state: &crate::state::AppState) -> Result<()> {
        self.terminal
            .draw(|f| crate::ui::draw(f, state, &self.theme))?;
        Ok(())
    }
}

// ─── Action handler ───────────────────────────────────────────────────────────

fn handle_action(action: crate::keymap::Action, state: &mut crate::state::AppState) {
    use crate::keymap::Action;
    if handle_log_monitor_action(&action, state)
        || handle_picker_action(&action, state)
        || handle_navigation_action(&action, state)
        || handle_approval_action(&action, state)
        || handle_operation_action(&action, state)
        || handle_chat_action(&action, state)
        || handle_navigator_action(&action, state)
    {
        return;
    }

    match action {
        Action::Quit => request_quit(state),
        Action::Tab => state.focus = state.focus.cycle_next_active(state.log_window_open),
        Action::BackTab => state.focus = state.focus.cycle_prev_active(state.log_window_open),
        Action::FocusChat => focus_chat_or_unzoom(state),
        // Typing in the work list is typing a message (SPEC R24.15.8). The
        // key is the box's from here on, so what the box does with a first
        // `/` or `?` it does with this one.
        Action::TypeInBox(c, modifiers) => {
            state.focus = crate::state::Focus::Chat;
            let key =
                crossterm::event::KeyEvent::new(crossterm::event::KeyCode::Char(c), modifiers);
            if !handle_chat_input_key(key, state) {
                insert_chat_character(c, state);
            }
        }
        Action::Enter if state.focus == crate::state::Focus::Work => enter_work_selection(state),
        Action::ToggleNode if state.focus == crate::state::Focus::Work => {
            // Space: inline accordion-expand the selected task into its
            // live/historic output view (or fold a header) without leaving
            // the tree.
            state.toggle_selected_tree_node(crate::ui::wall_ms());
        }
        Action::DetailClose => state.close_modal(),
        Action::Unknown | Action::Enter => {}
        _ => {}
    }
}

/// One key press, in the order that decides who gets it: Ctrl-C, paging, the
/// topmost overlay, a question waiting for an answer, the message box, and
/// then the key map for whichever pane has the keyboard.
/// A paste goes to whatever takes text. It is input like any key, so it is
/// not the second press an offer to save was waiting for (SPEC R24.10.4).
fn paste(state: &mut crate::state::AppState, text: &str) {
    state.withdraw_always_offer();
    // A paste is not a name being typed: it ends one (SPEC R24.17.4).
    close_mention_keeping_text(state);
    state.handle_paste(text);
}

fn handle_key(key: crossterm::event::KeyEvent, state: &mut crate::state::AppState) {
    use crossterm::event::{KeyCode, KeyModifiers};

    // A key acts when it goes down (SPEC R24.15.6). A Windows terminal also
    // reports it coming up, which is not a second press.
    if key.kind == crossterm::event::KeyEventKind::Release {
        return;
    }

    // Any keystroke disarms the startup auto-open: the user has taken the
    // wheel.
    state.auto_view_pending = false;
    // Only a plain `a` can be the second press of "always allow" (SPEC
    // R24.10.4). Every other key takes the offer back here, whichever handler
    // it goes on to; an `a` that turns out to be text does so where that is
    // known (`handle_approval_key`).
    if (key.code, key.modifiers) != (KeyCode::Char('a'), KeyModifiers::NONE) {
        state.withdraw_always_offer();
    }
    if key.code == KeyCode::Char('c') && key.modifiers == KeyModifiers::CONTROL {
        // One meaning everywhere, ahead of every overlay: cancel the turn,
        // else quit.
        interrupt(state);
    } else if matches!(key.code, KeyCode::PageUp | KeyCode::PageDown)
        && !state.is_help_open()
        && state.log_files_selected().is_none()
    {
        handle_page_up_down(key.code == KeyCode::PageUp, state);
    } else if handle_overlay_key(key, state) {
        // handled directly by an overlay/editor widget
    } else {
        let action = crate::keymap::map_key(key, state.focus, &state.modal);
        handle_action(action, state);
    }
}

fn focus_chat_or_unzoom(state: &mut crate::state::AppState) {
    // Esc backs out one level: restore a zoomed pane first, then go between
    // the work list and the message box, which is there whether or not a
    // conversation is open (SPEC R24.15.3).
    if state.zoomed.is_some() {
        state.zoomed = None;
    } else if state.focus == crate::state::Focus::Work {
        state.focus = crate::state::Focus::Chat;
    } else {
        state.focus = crate::state::Focus::Work;
    }
}

/// Show the conversation if something was added to it since `before`, a value
/// of [`crate::state::ChatHistory::end_id`] read earlier (SPEC R24.15.2): what
/// a human sent, and what was said back, is never written to a pane that is
/// not on screen.
fn show_what_was_said(state: &mut crate::state::AppState, before: u64) {
    if state.chat.end_id() > before {
        state.chat_open = true;
    }
}

fn enter_work_selection(state: &mut crate::state::AppState) {
    if let Some(key) = selected_instance_header_key(state) {
        activate_window_chat(&key, state);
    } else {
        // Drill in: open the full-screen detail view for an operation
        // (or open the accordion section for an instance/session header).
        state.open_selected_tree_detail(crate::ui::wall_ms());
    }
}

fn submit_log_switcher(state: &mut crate::state::AppState) {
    let Some(idx) = state.log_files_selected() else {
        return;
    };
    let new_file: Option<String> = if idx == 0 {
        None
    } else {
        let file_idx = idx - 1;
        if file_idx < state.log_files.len() {
            Some(state.log_files[file_idx].name.clone())
        } else {
            state.close_modal();
            return;
        }
    };
    state.active_log_file = new_file.clone();
    state.active_log_lines.clear();
    // A freshly opened/switched log tails from the bottom by default.
    state.log_follow = true;
    state.log_scroll = 0;
    state.sync_log_scroll_to_animation();
    if let Some(ref tx) = state.mcp_source_tx {
        let _ = tx.try_send(crate::mcp_source::McpSourceCommand::SetActiveFile(new_file));
    }
    state.close_modal();
    // Choosing a blocked log is asking to read it.
    state.log_link_ask = None;
    ask_about_blocked_log(state, true);
}

/// Ask whether to read the log on screen, when it is a link to a file outside
/// the scope (SPEC R9.2, R24.15.9).
///
/// Raised by what the human does (choosing the log in the list, opening the
/// pane on it), never by the list of logs arriving: `chosen` says the human
/// picked this file just now, which asks again after an earlier no. A session
/// that may not save an answer is not asked, because a yes here is saved; nor
/// is one whose surface does not draw the question (SPEC R-UI.4).
pub(crate) fn ask_about_blocked_log(state: &mut crate::state::AppState, chosen: bool) {
    if !state.caps.asks_in_terminal_views() || state.log_link_ask.is_some() {
        return;
    }
    let Some(info) = state
        .active_log_file
        .as_ref()
        .and_then(|active| state.log_files.iter().find(|f| &f.name == active))
        .filter(|info| !info.is_approved)
        .cloned()
    else {
        return;
    };
    let refused = (info.name.clone(), info.symlink_target.clone());
    if chosen {
        state.log_links_refused.retain(|r| r != &refused);
    } else if state.log_links_refused.contains(&refused) {
        return;
    }
    state.log_link_ask = Some(crate::state::LogLinkAsk {
        file: info.name,
        path: info.path,
        target: info.symlink_target,
        shown_at: std::time::Instant::now(),
    });
}

/// Keys for the blocked-log question. **Enter-safe** like every gate: only
/// `y` reads the file, and not in the question's first moment (SPEC
/// R-PERM.3.5); `n`, Enter and Esc leave it blocked at once.
///
/// `y` is the human's decision, so it is recorded here, straight into the
/// ledger through the one `log-target` write path
/// (`ahma_mcp::sandbox::approve_log_link`, denylisted and audited), not by
/// calling `logs_approve`. That tool only *asks*: over MCP every caller is
/// the model's word, and no argument a client could send may stand in for a
/// human. An MCP client cannot press a key here. The link is resolved again
/// at the press and must still point at the file the question named.
///
/// Blocking ledger write on a key press, like "Trust this folder?".
fn handle_log_link_key(
    key: crossterm::event::KeyEvent,
    state: &mut crate::state::AppState,
) -> bool {
    use crate::state::{LogEntry, LogLevel};
    use crossterm::event::{KeyCode, KeyModifiers};

    if state.log_link_ask.is_none() || state.text_entry_modal_open() || state.typing_in_chat() {
        return false;
    }
    let read = match (key.code, key.modifiers) {
        (KeyCode::Char('y'), KeyModifiers::NONE) => true,
        (KeyCode::Char('n'), KeyModifiers::NONE) | (KeyCode::Esc, _) | (KeyCode::Enter, _) => false,
        _ => return false,
    };
    if read && !state.log_link_ask.as_ref().is_some_and(|ask| ask.armed()) {
        // Typed before the question could be read: it answers nothing.
        return true;
    }
    let Some(ask) = state.log_link_ask.take() else {
        return false;
    };
    let (level, message) = if read {
        try_approve_log_link(state, &ask)
    } else {
        state
            .log_links_refused
            .push((ask.file.clone(), ask.target.clone()));
        (
            LogLevel::Info,
            format!(
                "{} stays blocked. Choose it in the log file list (/log files) to be asked again.",
                ask.file
            ),
        )
    };
    set_footer_hint(state, message.clone());
    state.push_log(LogEntry {
        timestamp: ahma_common::timestamp::local_now(),
        level,
        message,
    });
    true
}

fn try_approve_log_link(
    state: &mut crate::state::AppState,
    ask: &crate::state::LogLinkAsk,
) -> (crate::state::LogLevel, String) {
    use crate::state::LogLevel;
    if state.workspace.is_empty() {
        return (
            LogLevel::Warn,
            format!(
                "Could not approve {}: this session has no workspace to record it for.",
                ask.file
            ),
        );
    }
    let workspace = std::path::PathBuf::from(&state.workspace);
    match ahma_mcp::sandbox::approve_log_link(
        &workspace,
        std::path::Path::new(&ask.path),
        ask.target.as_deref().map(std::path::Path::new),
        "ahma tui",
        &ahma_common::approver::ApproverSurface::from(state.surface),
    ) {
        Ok((target, _newly)) => {
            if let Some(file) = state.log_files.iter_mut().find(|f| f.name == ask.file) {
                file.is_approved = true;
            }
            if state.active_log_file.as_deref() == Some(ask.file.as_str())
                && let Some(ref src_tx) = state.mcp_source_tx
            {
                let _ = src_tx.try_send(crate::mcp_source::McpSourceCommand::SetActiveFile(Some(
                    ask.file.clone(),
                )));
            }
            (
                LogLevel::Info,
                format!(
                    "Approved reading {target} for this workspace (saved to \
                     ~/.ahma/settings.toml; sandboxed log monitors read it from the next \
                     session). Undo: ahma permissions revoke log-target {target} \
                     --workspace {workspace}",
                    target = target.display(),
                    workspace = workspace.display()
                ),
            )
        }
        Err(why) => (
            LogLevel::Warn,
            format!("Could not approve {}: {why}", ask.file),
        ),
    }
}

/// Maximise/restore the focused pane. Enter on the log pane and `z` on any
/// zoomable pane both land here.
fn toggle_focused_pane_zoom(state: &mut crate::state::AppState) {
    if state.zoomed.is_some() {
        state.zoomed = None;
    } else if state.focus.is_zoomable() {
        state.zoomed = Some(state.focus);
    }
}

fn open_log_switcher(state: &mut crate::state::AppState) {
    state.open_log_files_modal(0);
    // Proactively request logs list refresh when modal is opened
    if let Some(ref tx) = state.mcp_source_tx {
        let _ = tx.try_send(crate::mcp_source::McpSourceCommand::RefreshLogs);
    }
}

fn close_log_switcher(state: &mut crate::state::AppState) {
    if state.log_files_selected().is_some() {
        state.close_modal();
    }
}

/// Move the log-switcher selection one row up or down, clamped to the modal's
/// range. Index `log_files.len()` is a valid selection (the trailing row), so
/// the forward bound is the length itself.
fn move_log_files_selection(state: &mut crate::state::AppState, forward: bool) {
    let Some(sel) = state.log_files_selected() else {
        return;
    };
    if forward {
        if sel < state.log_files.len() {
            state.set_log_files_selected(sel + 1);
        }
    } else if sel > 0 {
        state.set_log_files_selected(sel - 1);
    }
}

fn handle_log_monitor_action(
    action: &crate::keymap::Action,
    state: &mut crate::state::AppState,
) -> bool {
    use crate::keymap::Action;
    // Thin dispatch table: every arm delegates, so adding an action never
    // deepens this function.
    match action {
        Action::ToggleZoom => toggle_focused_pane_zoom(state),
        Action::CloseLogSwitcher => close_log_switcher(state),
        Action::SubmitLogSwitcher => submit_log_switcher(state),
        // The guards matter: without them Up/Down would be swallowed here
        // instead of falling through to the other panes' handlers.
        Action::Up if state.log_files_selected().is_some() => {
            move_log_files_selection(state, false)
        }
        Action::Down if state.log_files_selected().is_some() => {
            move_log_files_selection(state, true)
        }
        _ => return false,
    }
    true
}

fn handle_picker_action(
    action: &crate::keymap::Action,
    state: &mut crate::state::AppState,
) -> bool {
    use crate::keymap::Action;

    if active_picker_mut(state).is_none() {
        return false;
    }

    match action {
        Action::Up | Action::NavUp => select_active_picker_prev(state),
        Action::Down | Action::NavDown => select_active_picker_next(state),
        Action::Enter | Action::NavSubmit | Action::InputSubmit => submit_active_picker(state),
        Action::NavEsc | Action::InputClear => close_active_pickers(state),
        Action::Quit => request_quit(state),
        _ => {}
    }

    true
}

fn select_active_picker_prev(state: &mut crate::state::AppState) {
    if let Some(picker) = active_picker_mut(state) {
        picker.select_prev();
    }
}

fn select_active_picker_next(state: &mut crate::state::AppState) {
    if let Some(picker) = active_picker_mut(state) {
        picker.select_next();
    }
}

fn submit_active_picker(state: &mut crate::state::AppState) {
    if let Some(picker) = state.take_provider_picker() {
        submit_provider_picker(picker, state);
        return;
    }

    if let Some(picker) = state.take_model_picker() {
        submit_model_picker(picker, state);
        return;
    }

    if let Some(picker) = state.take_llm_setup_provider() {
        submit_llm_setup_provider(picker, state);
        return;
    }

    if let Some((picker, provider_name, base_url)) = state.take_llm_setup_model() {
        submit_llm_setup_model(picker, provider_name, base_url, state);
    }
}

fn submit_provider_picker(picker: crate::state::PickerState, state: &mut crate::state::AppState) {
    use crate::llm_bridge::spawn_model_refresh;

    let Some(item) = picker.selected_item() else {
        return;
    };

    let (name_part, base_url_part) = item.split_once("  ").unwrap_or((item, ""));
    let name = name_part.trim().to_string();
    // The row is `name  base_url[  · num_ctx …]`; the base_url is the first
    // whitespace-delimited token of the remainder (URLs never contain spaces).
    let base_url = base_url_part
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_string();
    let old_model = state.selected_model();
    state.current_provider_url = Some(base_url.clone());
    state.available_models.clear();
    state.llm_selection = Some(crate::state::LlmSelection::named(name, old_model));

    if let Some(tx) = &state.bridge_tx {
        spawn_model_refresh(base_url, tx.clone());
        state.model_picker_requested = true;
    }

    save_session(state);
}

fn submit_model_picker(picker: crate::state::PickerState, state: &mut crate::state::AppState) {
    let Some(item) = picker.selected_item() else {
        return;
    };

    if let Some((provider_name, model_name)) = item.split_once(" / ") {
        let provider_name = provider_name.trim();
        let model_name = model_name.trim();
        if let Some(provider) = state
            .available_providers
            .iter()
            .find(|p| p.name == provider_name)
        {
            state.current_provider_url = Some(provider.base_url.clone());
            state.available_models = provider.models.clone();
            state.llm_selection =
                Some(crate::state::LlmSelection::named(provider_name, model_name));
            save_session(state);
        }
    } else {
        // Keep whatever provider is already selected and swap only the model.
        if let Some(sel) = &mut state.llm_selection {
            sel.model = item.to_string();
        }
        save_session(state);
    }
}

/// The picker that is open (`/provider`, `/model`, or a step of `/connect`),
/// for a surface that draws it from data: its title, and each row with whether
/// it is the one in use. Every row, whatever a terminal's filter narrowed it to.
pub(crate) fn picker_rows(state: &crate::state::AppState) -> Option<(String, Vec<(String, bool)>)> {
    use crate::state::ModalState;
    match &state.modal {
        ModalState::ProviderPicker(picker) => {
            let row = current_provider_row(state);
            Some(rows_of(picker, |item| {
                row.as_deref().is_some_and(|row| {
                    item.strip_prefix(row)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
                })
            }))
        }
        ModalState::ModelPicker(picker) => {
            let row = current_model_row(state);
            let model = state.selected_model();
            // A bare model name is a row of the provider in use.
            Some(rows_of(picker, |item| {
                row.as_deref() == Some(item) || (!model.is_empty() && item == model)
            }))
        }
        // `/connect` is for when nothing is connected: no row is in use.
        ModalState::LlmSetupProvider(picker) | ModalState::LlmSetupModel { picker, .. } => {
            Some(rows_of(picker, |_| false))
        }
        _ => None,
    }
}

/// What a surface that draws the open picker from data says above its rows
/// (SPEC R-DESK.4): for a step of `/connect`, where a cloud provider's key is
/// read from, and what choosing a model writes. `None` for a picker that
/// needs no such line, and for step 2 when choosing writes no configuration.
///
/// Plain text, with no file read: whether step 2 registers a provider was
/// settled when its model list arrived ([`handle_setup_models`]).
pub(crate) fn picker_note(state: &crate::state::AppState) -> Option<String> {
    use crate::state::ModalState;
    match &state.modal {
        ModalState::LlmSetupProvider(_) => Some(format!(
            "A cloud provider's key is read from the environment this was started with \
             ({ANTHROPIC_KEY_ENV}, {OPENAI_KEY_ENV}): start ahma {surface} from a shell that \
             has it. The key is never typed here or stored.",
            surface = state.surface.as_str()
        )),
        ModalState::LlmSetupModel { provider_name, .. } => {
            let cloud = state.setup_pending.as_ref()?.cloud.as_ref()?;
            Some(format!(
                "Choosing a model saves {provider_name} to ~/.ahma/config.toml as the provider \
                 \"{name}\". Its key is written there as ${{{var}}}, never the key itself.",
                name = cloud.config_name,
                var = cloud.key_env
            ))
        }
        _ => None,
    }
}

/// A picker's title and its rows, each with whether `current` says it is in use.
fn rows_of(
    picker: &crate::state::PickerState,
    current: impl Fn(&str) -> bool,
) -> (String, Vec<(String, bool)>) {
    let rows = picker
        .items
        .iter()
        .map(|item| (item.clone(), current(item)))
        .collect();
    (picker.title.clone(), rows)
}

/// Choose the row `value` of the picker that is open (`/provider`, `/model`,
/// or a step of `/connect`), for a surface that names a row instead of moving
/// a highlight to it. A row that is not in the list is refused, so nothing a
/// surface sends becomes a provider or a model the picker did not offer.
pub(crate) fn choose_in_picker(
    state: &mut crate::state::AppState,
    value: &str,
) -> Result<(), crate::controller::Refused> {
    use crate::controller::Refused;
    let Some(picker) = active_picker_mut(state) else {
        return Err(Refused::NotOffered);
    };
    let Some(index) = picker.items.iter().position(|item| item == value) else {
        return Err(Refused::NotOffered);
    };
    picker.filter.clear();
    picker.selected = index;
    submit_active_picker(state);
    Ok(())
}

fn close_active_pickers(state: &mut crate::state::AppState) {
    use crate::state::ModalState;
    if matches!(
        state.modal,
        ModalState::ProviderPicker(_) | ModalState::ModelPicker(_)
    ) {
        state.close_modal();
    } else if matches!(
        state.modal,
        ModalState::LlmSetupProvider(_) | ModalState::LlmSetupModel { .. }
    ) {
        close_llm_setup(state);
    }
}

/// Close `/connect` at either step and forget the provider it was connecting,
/// on every surface: a model list that arrives later must not open step 2 of
/// a wizard that was closed.
pub(crate) fn close_llm_setup(state: &mut crate::state::AppState) {
    state.close_modal();
    state.setup_pending = None;
}

fn selected_instance_header_key(state: &crate::state::AppState) -> Option<String> {
    use crate::task_tree::RowKind;
    let rows = state.task_rows.borrow();
    rows.get(state.ops_selected).and_then(|r| match &r.kind {
        RowKind::Instance { group_id, .. } => Some(group_id.clone()),
        _ => None,
    })
}

/// Send chat turns to the window `key` (SPEC R-UI.8): the request a surface
/// makes through the controller. It names where chat should be, so asking for
/// where it already is changes nothing; the terminal's own key, which opens
/// and closes a window's chat, is [`activate_window_chat`].
///
/// With no model configured, a session that does not run `/connect` says
/// where one is connected.
pub(crate) fn chat_with(
    state: &mut crate::state::AppState,
    key: &str,
) -> Result<(), crate::controller::Refused> {
    if has_no_model_and_cannot_set_one(state) {
        return Err(crate::controller::Refused::NotAllowed);
    }
    if state.active_target_instance.as_deref() == Some(key) {
        return Ok(());
    }
    if state.turn.is_some() {
        return Err(crate::controller::Refused::TurnRunning);
    }
    point_chat_at(key, state);
    Ok(())
}

/// With no model configured, a session that does not run `/connect` says in
/// the conversation where one is connected, and the caller refuses what was
/// asked. Where `/connect` runs (the terminal, ahma's own window) the caller
/// goes on and the wizard opens: it is a dialog every surface that runs the
/// command can draw (SPEC R-UI.4, R-DESK.4).
fn has_no_model_and_cannot_set_one(state: &mut crate::state::AppState) -> bool {
    if state.llm_selection.is_some() || state.caps.allows_command("/connect") {
        return false;
    }
    push_assistant_message(
        state,
        "No model is configured. Connect one in `ahma tui` or `ahma desktop` (/connect), \
         then chat here.",
    );
    true
}

/// Ask ahma about the operation `op` (SPEC R-UI.9): the request a surface
/// makes for a row it shows, naming the instance as well as the id.
pub(crate) fn ask_about(
    state: &mut crate::state::AppState,
    op: &crate::state::OpKey,
) -> Result<(), crate::controller::Refused> {
    use crate::controller::Refused;
    if state.find_op(op).is_none() {
        return Err(Refused::Nothing);
    }
    if state.turn.is_some() {
        return Err(Refused::TurnRunning);
    }
    if has_no_model_and_cannot_set_one(state) {
        return Err(Refused::NotAllowed);
    }
    // The question goes to ahma, so chat is pointed there first: the answer
    // is read where the next message will go.
    chat_with_ahma(state)?;
    analyze_operation(state, op);
    Ok(())
}

/// Send chat turns to ahma, not to a window (SPEC R-UI.8). The window's
/// conversation is kept for when it is returned to, and its section in the
/// work list stays as it was: this moves who is spoken to, nothing else.
pub(crate) fn chat_with_ahma(
    state: &mut crate::state::AppState,
) -> Result<(), crate::controller::Refused> {
    if state.active_target_instance.is_none() {
        return Ok(());
    }
    if state.turn.is_some() {
        return Err(crate::controller::Refused::TurnRunning);
    }
    state.active_target_instance = None;
    state.switch_transcript("");
    Ok(())
}

fn activate_window_chat(key: &str, state: &mut crate::state::AppState) {
    let now = crate::ui::wall_ms();
    // A running turn streams into the transcript on screen; changing window
    // under it would pour one window's answer into another's conversation.
    if state.turn.is_some() && state.active_target_instance.as_deref() != Some(key) {
        set_footer_hint(
            state,
            "A reply is still coming — Esc cancels it, then switch windows",
        );
        return;
    }
    // Closing is for the window already being chatted with, from the box.
    // The box has the keyboard from the first frame (SPEC R24.15), so having
    // it says nothing about which window, if any, was chosen.
    let chatting_with_it = state.focus == crate::state::Focus::Chat
        && state.active_target_instance.as_deref() == Some(key);
    if state.open_section.as_deref() == Some(key)
        && (chatting_with_it || state.llm_selection.is_none())
    {
        state.toggle_section(key, now);
        state.chat_open = false;
        state.focus = crate::state::Focus::Work;
        state.active_target_instance = None;
        state.switch_transcript("");
        return;
    }

    point_chat_at(key, state);
}

/// Open the window `key`'s section and conversation and send chat turns to it,
/// with the model that window last used.
fn point_chat_at(key: &str, state: &mut crate::state::AppState) {
    state.open_section(key, crate::ui::wall_ms());
    state.active_target_instance = Some(key.to_string());
    state.switch_transcript(key);

    // Restore or assign default LLM for this window
    if let Some(win_cfg) = state.get_window_llm(key).cloned() {
        state.current_provider_url = win_cfg.provider_url;
        state.llm_selection = Some(crate::state::LlmSelection::named(
            win_cfg.provider,
            win_cfg.model,
        ));
    } else if let Some(sel) = &state.llm_selection {
        state.set_window_llm(
            key,
            crate::session_config::WindowLlmConfig {
                provider: sel.persistable_provider().to_string(),
                model: sel.model.clone(),
                provider_url: state.current_provider_url.clone(),
            },
        );
        save_session(state);
    }

    state.focus = crate::state::Focus::Work;
    // If still no LLM configured anywhere, start the setup wizard!
    if state.llm_selection.is_none() {
        start_llm_setup_wizard(state);
    } else {
        state.chat_open = true;
        state.focus = crate::state::Focus::Chat;
    }
}

const SETUP_OLLAMA: &str = "Ollama — local, free, private";
const SETUP_LM_STUDIO: &str = "LM Studio — local";
const SETUP_ANTHROPIC: &str = "Anthropic Claude — key from $ANTHROPIC_API_KEY";
const SETUP_OPENAI: &str = "OpenAI — key from $OPENAI_API_KEY";
const SETUP_OTHER: &str = "Another OpenAI-compatible server — see /provider add";
const SETUP_SAMPLING: &str = "Use the client's own model: ";
/// The environment variables `/connect` reads a cloud provider's key from:
/// what is registered as `${VAR}`, and what a surface is told ([`picker_note`]).
const ANTHROPIC_KEY_ENV: &str = "ANTHROPIC_API_KEY";
const OPENAI_KEY_ENV: &str = "OPENAI_API_KEY";

/// Step 1 of `/setup`: choose where the model runs.
///
/// Every choice is checked before it is saved: the provider's model list is
/// fetched (that *is* the connection test) and the picker in step 2 offers
/// what it actually has, rather than a hard-coded list of names that may not
/// exist there.
fn start_llm_setup_wizard(state: &mut crate::state::AppState) {
    use crate::state::PickerState;
    let mut ollama = SETUP_OLLAMA.to_string();
    if state
        .available_providers
        .iter()
        .any(|p| p.name.to_lowercase().contains("ollama"))
    {
        ollama.push_str(" · running");
    }
    let mut items = vec![
        ollama,
        SETUP_LM_STUDIO.to_string(),
        SETUP_ANTHROPIC.to_string(),
        SETUP_OPENAI.to_string(),
    ];
    for inst in &state.active_instances {
        if let Some(p) = virtual_provider_for_instance(inst) {
            items.push(format!("{SETUP_SAMPLING}{}", p.name));
        }
    }
    items.push(SETUP_OTHER.to_string());

    let picker = PickerState::new("Connect an LLM · step 1/2 — where does it run?", items);
    state.modal = crate::state::ModalState::LlmSetupProvider(picker);
}

fn submit_llm_setup_provider(
    picker: crate::state::PickerState,
    state: &mut crate::state::AppState,
) {
    use crate::state::{CloudSetup, SetupPending};
    use ahma_common::config::ProviderKind;
    let Some(item) = picker.selected_item().map(str::to_string) else {
        return;
    };
    let local = |name: &str, url: &str| SetupPending {
        provider_name: name.to_string(),
        base_url: url.to_string(),
        cloud: None,
        connected: false,
    };
    if item.starts_with(SETUP_OLLAMA) {
        // `/v1`: the client posts to `{base}/chat/completions`, which Ollama
        // serves under `/v1` only. The bare port 404'd every request.
        begin_setup_connect(state, local("Ollama", "http://localhost:11434/v1"), None);
    } else if item.starts_with(SETUP_LM_STUDIO) {
        begin_setup_connect(state, local("LM Studio", "http://localhost:1234/v1"), None);
    } else if item.starts_with(SETUP_ANTHROPIC) {
        let cloud = CloudSetup {
            config_name: "anthropic",
            kind: ProviderKind::Anthropic,
            key_env: ANTHROPIC_KEY_ENV,
        };
        begin_cloud_setup(state, "Anthropic", "https://api.anthropic.com/v1", cloud);
    } else if item.starts_with(SETUP_OPENAI) {
        let cloud = CloudSetup {
            config_name: "openai",
            kind: ProviderKind::OpenAi,
            key_env: OPENAI_KEY_ENV,
        };
        begin_cloud_setup(state, "OpenAI", "https://api.openai.com/v1", cloud);
    } else if item.starts_with(SETUP_OTHER) {
        push_assistant_message(
            state,
            "Register any OpenAI-compatible server with\n\
             `/provider add <name> <base_url> <model> - ${YOUR_KEY_VAR}`\n\
             (e.g. `/provider add groq https://api.groq.com/openai/v1 llama-3.3-70b - ${GROQ_API_KEY}`), \
             then choose it with /provider.",
        );
    } else if let Some(name) = item.strip_prefix(SETUP_SAMPLING) {
        let chosen = state
            .active_instances
            .iter()
            .find_map(|inst| virtual_provider_for_instance(inst).filter(|p| p.name == name));
        if let Some(p) = chosen {
            let model = p.models.first().cloned().unwrap_or_default();
            finish_llm_setup(p.name, model, Some(p.base_url), state);
        }
    }
}

/// A cloud provider needs its key in the environment first. The key is never
/// typed into any surface or written anywhere: the provider is registered
/// with a `${VAR}` reference that ahma resolves when it calls the API.
///
/// The environment is this process's, so without the key the sentence names
/// the surface to start again: in ahma's own window that is `ahma desktop`.
fn begin_cloud_setup(
    state: &mut crate::state::AppState,
    name: &str,
    base_url: &str,
    cloud: crate::state::CloudSetup,
) {
    let key = std::env::var(cloud.key_env)
        .ok()
        .filter(|k| !k.trim().is_empty());
    let Some(key) = key else {
        let surface = state.surface.as_str();
        push_assistant_message(
            state,
            format!(
                "{name} needs an API key in the environment: set `{var}` (e.g. \
                 `export {var}=…` in your shell profile), restart `ahma {surface}` from that \
                 shell, and run /connect again. The key is never typed here or stored — \
                 ahma reads it from `${var}` when it calls {name}.",
                var = cloud.key_env
            ),
        );
        return;
    };
    let pending = crate::state::SetupPending {
        provider_name: name.to_string(),
        base_url: base_url.to_string(),
        cloud: Some(cloud),
        connected: false,
    };
    begin_setup_connect(state, pending, Some(key));
}

/// Fetch the provider's model list; its arrival (or its absence) is the
/// connection test. See [`handle_setup_models`].
fn begin_setup_connect(
    state: &mut crate::state::AppState,
    pending: crate::state::SetupPending,
    api_key: Option<String>,
) {
    push_assistant_message(
        state,
        format!(
            "Connecting to {} at {}…",
            pending.provider_name, pending.base_url
        ),
    );
    if let Some(tx) = &state.bridge_tx {
        crate::llm_bridge::spawn_model_refresh_with_key(
            pending.base_url.clone(),
            api_key,
            tx.clone(),
        );
    }
    state.setup_pending = Some(pending);
}

/// The wizard's connection result: a model list opens step 2; nothing means
/// the provider is not reachable (or the key is wrong), and says what to fix.
fn handle_setup_models(models: Vec<String>, state: &mut crate::state::AppState) {
    let Some(mut pending) = state.setup_pending.take() else {
        return;
    };
    if models.is_empty() {
        let advice = match (&pending.cloud, pending.provider_name.as_str()) {
            (Some(cloud), name) => format!(
                "{name} did not return a model list. Check that `${}` holds a valid key, \
                 then /connect.",
                cloud.key_env
            ),
            (None, "Ollama") => "No models from Ollama. Is it running (`ollama serve`) with a \
                 model pulled (e.g. `ollama pull qwen2.5-coder`)? Then /connect."
                .to_string(),
            (None, name) => format!(
                "No models from {name} at {}. Start its server with a model loaded, then /connect.",
                pending.base_url
            ),
        };
        push_assistant_message(state, advice);
        return;
    }
    // A provider the configuration already has at this address is not
    // registered again. Settled here, once, so that a surface can say before
    // a model is chosen whether choosing writes the file ([`picker_note`])
    // without reading it each time it draws.
    if pending.cloud.is_some()
        && ahma_common::config::AhmaConfig::load()
            .provider_for_base_url(&pending.base_url)
            .is_some()
    {
        pending.cloud = None;
    }
    let picker = crate::state::PickerState::new(
        format!(
            "Connect an LLM · step 2/2 — {} model",
            pending.provider_name
        ),
        models,
    );
    state.modal = crate::state::ModalState::LlmSetupModel {
        picker,
        provider_name: pending.provider_name.clone(),
        base_url: pending.base_url.clone(),
    };
    pending.connected = true;
    state.setup_pending = Some(pending);
}

fn submit_llm_setup_model(
    picker: crate::state::PickerState,
    provider_name: String,
    base_url: String,
    state: &mut crate::state::AppState,
) {
    let Some(model) = picker.selected_item().map(|s| s.to_string()) else {
        return;
    };
    let pending = state.setup_pending.take();
    if let Some(cloud) = pending.and_then(|p| p.cloud).filter(|_| {
        ahma_common::config::AhmaConfig::load()
            .provider_for_base_url(&base_url)
            .is_none()
    }) {
        let entry = ahma_common::config::ProviderEntry {
            name: cloud.config_name.to_string(),
            kind: cloud.kind,
            base_url: base_url.clone(),
            default_model: model.clone(),
            api_key: Some(format!("${{{}}}", cloud.key_env)),
            num_ctx: None,
        };
        if let Err(e) = ahma_common::config::AhmaConfig::add_provider(entry) {
            push_assistant_message(
                state,
                format!("Could not register {provider_name} in ~/.ahma/config.toml: {e}"),
            );
        }
    }
    finish_llm_setup(provider_name, model, Some(base_url), state);
}

fn finish_llm_setup(
    provider_name: String,
    model: String,
    base_url: Option<String>,
    state: &mut crate::state::AppState,
) {
    state.current_provider_url = base_url.clone();
    let selection = crate::state::LlmSelection::named(provider_name.clone(), model.clone());
    state.llm_selection = Some(selection);

    if let Some(target) = state.active_target_instance.clone() {
        state.set_window_llm(
            &target,
            crate::session_config::WindowLlmConfig {
                provider: provider_name,
                model,
                provider_url: base_url,
            },
        );
    }
    save_session(state);
    state.close_modal();
    state.chat_open = true;
    state.focus = crate::state::Focus::Chat;
}

fn handle_navigation_action(
    action: &crate::keymap::Action,
    state: &mut crate::state::AppState,
) -> bool {
    use crate::keymap::Action;

    // The Files view has its own keys, and its own meaning for the shared
    // ones (SPEC R24.16).
    if matches!(state.modal, crate::state::ModalState::Files(_)) {
        return handle_files_action(action, state);
    }

    // The full-screen detail overlays capture navigation while open.
    if matches!(
        state.modal,
        crate::state::ModalState::OperationDetail(_) | crate::state::ModalState::LogLineDetail(_)
    ) {
        return match action {
            Action::Up | Action::Down | Action::Top | Action::Bottom => {
                scroll_detail_overlay(action, state);
                true
            }
            _ => false,
        };
    }

    match action {
        Action::Up => scroll_focus_up(state),
        Action::Down => scroll_focus_down(state),
        Action::Top => move_focus_to_top(state),
        Action::Bottom => move_focus_to_bottom(state),
        _ => return false,
    }

    true
}

/// What a key does in the Files view (SPEC R24.16). `false` for an action
/// that is not the view's own, which the caller then handles as anywhere
/// (Ctrl-C, and Esc on a folder, which closes the view).
fn handle_files_action(action: &crate::keymap::Action, state: &mut crate::state::AppState) -> bool {
    use crate::keymap::Action;
    let ask = match action {
        Action::Up => return move_in_files(-1, state),
        Action::Down => return move_in_files(1, state),
        Action::Top => return move_in_files(isize::MIN, state),
        Action::Bottom => return move_in_files(isize::MAX, state),
        Action::Enter => files_enter(state),
        Action::FilesBack => files_back(state),
        // Esc leaves a document for its folder; on a folder it is not the
        // view's, and closes it.
        Action::DetailClose if files_document_open(state) => files_back(state),
        _ => return false,
    };
    if let Some(ask) = ask {
        send_files_ask(state, ask);
    }
    true
}

fn files_document_open(state: &crate::state::AppState) -> bool {
    matches!(&state.modal, crate::state::ModalState::Files(files) if files.document.is_some())
}

/// Move in the Files view by `rows`, up when negative: through a document's
/// text when one is open, else the highlight through the folder. `false`
/// when the view is not open.
fn move_in_files(rows: isize, state: &mut crate::state::AppState) -> bool {
    let max = state.detail_max_scroll.get();
    let crate::state::ModalState::Files(files) = &mut state.modal else {
        return false;
    };
    match &mut files.document {
        Some(doc) => doc.scroll = doc.scroll.saturating_add_signed(rows).min(max),
        None => files.move_by(rows),
    }
    true
}

/// Open the Files view on `folder`, a path below the workspace as typed
/// (nothing for the workspace itself), and return what to ask the worker.
/// `None`, with the reason said, when `folder` is not below the workspace.
fn open_files_view(state: &mut crate::state::AppState, folder: &str) -> Option<crate::files::Ask> {
    let root = std::path::PathBuf::from(&state.workspace);
    match crate::files::FilesState::open(&root, folder) {
        Ok((files, ask)) => {
            state.detail_max_scroll.set(0);
            state.modal = crate::state::ModalState::Files(files);
            Some(ask)
        }
        Err(crate::files::NotBelow) => {
            push_assistant_message(
                state,
                format!(
                    "`{}` is not a folder inside this workspace. /files shows the workspace; \
                     name a folder inside it, as in `/files docs`.",
                    folder.trim()
                ),
            );
            None
        }
    }
}

/// Enter in the Files view: what to ask the worker for, if anything.
fn files_enter(state: &mut crate::state::AppState) -> Option<crate::files::Ask> {
    let crate::state::ModalState::Files(files) = &mut state.modal else {
        return None;
    };
    let ask = files.enter();
    if ask.is_some() {
        state.detail_max_scroll.set(0);
    }
    ask
}

/// Back in the Files view: out of a document, or up a folder. At the
/// workspace itself it does nothing, and the view stays open.
fn files_back(state: &mut crate::state::AppState) -> Option<crate::files::Ask> {
    let crate::state::ModalState::Files(files) = &mut state.modal else {
        return None;
    };
    match files.back() {
        crate::files::Back::Up(ask) => Some(ask),
        crate::files::Back::ToFolder | crate::files::Back::Nowhere => None,
    }
}

/// Send a Files request to the session's worker. Its answer comes back as
/// `BridgeEvent::FilesAnswered`. A session with no way to its worker says so
/// in the view, where the folder would have been.
fn send_files_ask(state: &mut crate::state::AppState, ask: crate::files::Ask) {
    if let Some(tx) = &state.bridge_tx {
        crate::llm_bridge::spawn_files_task(ask, mcp_chat_config(state), tx.clone());
    } else if let crate::state::ModalState::Files(files) = &mut state.modal {
        files.answer(ask.id, Err(NO_WORKER.to_string()));
    }
}

/// Ask this session's worker for a folder or a document below its workspace,
/// for a surface that shows it itself (a page: root SPEC R-GUI.14). `names`
/// are the names walked down from the workspace. The worker's text, or its
/// words for why not, go to `reply` and nowhere else: nothing here changes
/// the session, the conversation or any view.
pub fn ask_worker_for_files(
    state: &crate::state::AppState,
    want: crate::files::Want,
    names: &[String],
    reply: tokio::sync::oneshot::Sender<Result<String, String>>,
) {
    let root = std::path::PathBuf::from(&state.workspace);
    let answer = match (
        crate::files::Ask::below(&root, want, names),
        &state.bridge_tx,
    ) {
        (Err(crate::files::NotBelow), _) => Err("That is not inside this workspace."),
        (Ok(_), None) => Err(NO_WORKER),
        (Ok(ask), Some(tx)) => Ok((ask, tx.clone())),
    };
    match answer {
        Ok((ask, tx)) => {
            crate::llm_bridge::spawn_files_reply_task(ask, mcp_chat_config(state), tx, reply)
        }
        // The surface may have stopped waiting; then nobody is told.
        Err(why) => drop(reply.send(Err(why.to_string()))),
    }
}

/// What a surface shows where a folder, a document or the files found would
/// be when the session has no way to its worker. Nothing is read from the
/// disk instead (SPEC R24.16.1).
const NO_WORKER: &str = "This session cannot reach its worker, so nothing can be read.";

// ─── The `@` file picker (SPEC R24.17) ───────────────────────────────────────

/// Whether an `@` typed now starts a file's name: the session has a
/// workspace, and the cursor is where a word starts (SPEC R24.17.2).
fn mention_opens_here(state: &crate::state::AppState) -> bool {
    if state.workspace.is_empty() {
        return false;
    }
    let (row, column) = state.chat_input.cursor();
    let before: String = state
        .chat_input
        .lines()
        .get(row)
        .map(|line| line.chars().take(column).collect())
        .unwrap_or_default();
    crate::mention::opens_after(&before)
}

/// Open the file picker over the message box and return what to ask the
/// worker. The box is not touched until the picker closes.
fn open_mention_picker(state: &mut crate::state::AppState) -> crate::files::Ask {
    let root = std::path::PathBuf::from(&state.workspace);
    let (picker, ask) = crate::mention::MentionPicker::open(&root);
    state.modal = crate::state::ModalState::Mention(picker);
    ask
}

/// Send the picker's search to the session's worker. A session with no way
/// to its worker says so in the list.
fn send_mention_ask(state: &mut crate::state::AppState, ask: crate::files::Ask) {
    if let Some(tx) = &state.bridge_tx {
        crate::llm_bridge::spawn_files_task(ask, mcp_chat_config(state), tx.clone());
    } else {
        answer_mention(state, ask.id, Err(NO_WORKER.to_string()));
    }
}

/// Give the picker the worker's answer, and ask again when what is typed
/// has changed since that search was made (SPEC R24.17.5).
fn answer_mention(state: &mut crate::state::AppState, id: u64, result: Result<String, String>) {
    let crate::state::ModalState::Mention(picker) = &mut state.modal else {
        return;
    };
    if let Some(next) = picker.answer(id, result) {
        send_mention_ask(state, next);
    }
}

/// Close the picker with nothing chosen: `@` and what was typed after it go
/// in the message as text (SPEC R24.17.4).
fn close_mention_keeping_text(state: &mut crate::state::AppState) {
    if !matches!(state.modal, crate::state::ModalState::Mention(_)) {
        return;
    }
    if let crate::state::ModalState::Mention(picker) = std::mem::take(&mut state.modal) {
        state.chat_input.insert_str(picker.typed_text());
    }
}

/// Put a chosen file's path in the message, with one space after it unless
/// one is there already (SPEC R24.17.3). Nothing is sent.
fn insert_mention(state: &mut crate::state::AppState, path: &str) {
    state.modal = crate::state::ModalState::None;
    state.chat_input.insert_str(path);
    let (row, column) = state.chat_input.cursor();
    let next = state
        .chat_input
        .lines()
        .get(row)
        .and_then(|line| line.chars().nth(column));
    if !next.is_some_and(char::is_whitespace) {
        state.chat_input.insert_char(' ');
    }
}

/// A key in the file picker. It has the navigator's keys, so it is given the
/// navigator's actions.
fn handle_mention_action(
    action: &crate::keymap::Action,
    state: &mut crate::state::AppState,
) -> bool {
    use crate::keymap::Action;
    use crate::mention::{Backspace, Enter};

    let crate::state::ModalState::Mention(picker) = &mut state.modal else {
        return false;
    };
    match action {
        // White space ends the name: what was typed is text.
        Action::NavChar(c) if c.is_whitespace() => {
            close_mention_keeping_text(state);
            state.chat_input.insert_char(*c);
        }
        Action::NavChar(c) => {
            if let Some(ask) = picker.type_char(*c) {
                send_mention_ask(state, ask);
            }
        }
        Action::NavBackspace => match picker.backspace() {
            Backspace::Closed => state.modal = crate::state::ModalState::None,
            Backspace::Edited(Some(ask)) => send_mention_ask(state, ask),
            Backspace::Edited(None) => {}
        },
        Action::NavUp => picker.select_prev(),
        Action::NavDown => picker.select_next(),
        Action::NavSubmit | Action::NavComplete => match picker.enter() {
            Enter::Insert(path) => insert_mention(state, &path),
            Enter::Wait => {}
            // Nothing to choose: Enter is the box's key, and sends the
            // message as typed. Tab chooses, and has nothing to choose.
            Enter::Pass if matches!(action, Action::NavSubmit) => {
                close_mention_keeping_text(state);
                submit_chat_input(state);
            }
            Enter::Pass => {}
        },
        Action::NavEsc => close_mention_keeping_text(state),
        _ => return false,
    }
    true
}

/// `/files [folder]`: browse the workspace (SPEC R24.16).
fn handle_files_nav_command(cmd: &str, state: &mut crate::state::AppState) -> bool {
    let folder = match cmd.strip_prefix("/files") {
        Some("") => "",
        Some(rest) if rest.starts_with(char::is_whitespace) => rest,
        _ => return false,
    };
    if let Some(ask) = open_files_view(state, folder) {
        send_files_ask(state, ask);
    }
    true
}

/// Scroll whichever full-screen detail overlay is open; the max is computed at
/// draw time and published through `detail_max_scroll`, which both overlays
/// share (only one can be open at a time).
fn scroll_detail_overlay(action: &crate::keymap::Action, state: &mut crate::state::AppState) {
    use crate::keymap::Action;
    use crate::state::ModalState;
    let max = state.detail_max_scroll.get();
    let scroll = match &mut state.modal {
        ModalState::OperationDetail(d) => &mut d.scroll,
        ModalState::LogLineDetail(d) => &mut d.scroll,
        _ => return,
    };
    match action {
        Action::Up => *scroll = scroll.saturating_sub(1),
        Action::Down => *scroll = (*scroll + 1).min(max),
        Action::Top => *scroll = 0,
        Action::Bottom => *scroll = max,
        _ => {}
    }
}

fn scroll_focus_up(state: &mut crate::state::AppState) {
    use crate::state::Focus;

    match state.focus {
        Focus::Work => {
            state.ops_selected = state.ops_selected.saturating_sub(1);
            // A keyboard move should pull the view to the cursor; a wheel
            // scroll should not (see `scroll_work`).
            state.work_follow_selection.set(true);
        }
        Focus::Log => {
            state.detach_log_follow();
            state.log_scroll = state.log_scroll.saturating_sub(1);
            state.sync_log_scroll_to_animation();
        }
        Focus::Chat => {
            let max = state.chat_max_scroll.get();
            state.chat_scroll = (state.chat_scroll + 1).min(max);
            state.sync_chat_scroll_to_animation();
        }
    }
}

fn scroll_focus_down(state: &mut crate::state::AppState) {
    use crate::state::Focus;

    match state.focus {
        Focus::Work if state.ops_row_count() > 0 => {
            state.ops_selected = (state.ops_selected + 1).min(state.ops_row_count() - 1);
            state.work_follow_selection.set(true);
        }
        // While following we are already pinned to the bottom — nothing to do
        // (falls through to the no-op arm below).
        Focus::Log if !state.log_follow => {
            let max = state.log_max_scroll.get();
            state.log_scroll = (state.log_scroll + 1).min(max);
            state.sync_log_scroll_to_animation();
            state.maybe_reengage_log_follow();
        }
        Focus::Chat => {
            // Clamp against max too: a resize can shrink the content, leaving a
            // stale chat_scroll above the new max that a lone decrement wouldn't fix.
            let max = state.chat_max_scroll.get();
            state.chat_scroll = state.chat_scroll.min(max).saturating_sub(1);
            state.sync_chat_scroll_to_animation();
        }
        _ => {}
    }
}

fn move_focus_to_top(state: &mut crate::state::AppState) {
    use crate::state::Focus;

    match state.focus {
        Focus::Work => state.ops_selected = 0,
        Focus::Log => {
            state.log_follow = false;
            state.log_scroll = 0;
            state.sync_log_scroll_to_animation();
        }
        Focus::Chat => {
            state.chat_scroll = state.chat_max_scroll.get();
            state.sync_chat_scroll_to_animation();
        }
    }
}

fn move_focus_to_bottom(state: &mut crate::state::AppState) {
    use crate::state::Focus;

    match state.focus {
        Focus::Work => state.ops_selected = state.ops_row_count().saturating_sub(1),
        Focus::Log => {
            // Jump to the newest line and resume tracking new output.
            state.log_follow = true;
            state.log_scroll = state.log_max_scroll.get();
            state.sync_log_scroll_to_animation();
        }
        Focus::Chat => {
            state.chat_scroll = 0;
            state.sync_chat_scroll_to_animation();
        }
    }
}

fn handle_approval_action(
    action: &crate::keymap::Action,
    state: &mut crate::state::AppState,
) -> bool {
    use crate::keymap::Action;

    let answer = match action {
        Action::Approve => crate::controller::ToolAnswer::Once,
        Action::ApproveAlways => crate::controller::ToolAnswer::Always,
        Action::Reject => crate::controller::ToolAnswer::Reject,
        _ => return false,
    };
    // The rules for taking an answer are the controller's, shared with every
    // other surface (SPEC R24.10.4). A key it did not take is still consumed.
    if let Some(op_id) = state.approval.as_ref().map(|g| g.op_id.clone()) {
        let _ = crate::controller::answer_tool_approval(state, &op_id, answer);
    }
    true
}

/// "Always allow": persist a grant for this tool+workspace (so it is never
/// re-prompted), then approve this call. The grant is keyed by the workspace
/// the asking agent checks ([`crate::state::ApprovalGate::workspace`]), and
/// lives outside the sandbox in `~/.ahma/settings.toml` — see
/// [`ahma_core::approvals`].
pub(crate) fn resolve_approval_always(state: &mut crate::state::AppState) {
    use crate::state::{LogEntry, LogLevel};

    if let Some(gate) = state.approval.as_ref() {
        let tool = gate.tool.clone();
        let workspace = if gate.workspace.is_empty() {
            std::path::PathBuf::from(&state.workspace)
        } else {
            std::path::PathBuf::from(&gate.workspace)
        };
        // Recorded under the surface the answer was given on (SPEC R-GUI.7).
        let surface = ahma_common::approver::ApproverSurface::from(state.surface);
        match ahma_core::approvals::remember_tool_approval_from(&workspace, &tool, &surface) {
            Ok(()) => state.push_log(LogEntry {
                timestamp: ahma_common::timestamp::local_now(),
                level: LogLevel::Info,
                message: format!("Always allowing tool '{tool}' in this workspace"),
            }),
            Err(e) => state.push_log(LogEntry {
                timestamp: ahma_common::timestamp::local_now(),
                level: LogLevel::Warn,
                message: format!("Could not persist always-allow for '{tool}': {e}"),
            }),
        }
    }

    refresh_tool_marks(state);
    resolve_approval(state, true);
}

/// Ask again for the access a denied operation needed (SPEC R-PERM.7.1),
/// naming the operation rather than relying on what is selected. This is the
/// escape hatch a denial never had: the row that records the refusal is the
/// place you answer it from.
///
/// The question is re-raised *through the instance's own broker* rather than
/// faked locally, so the modal the user answers is the same one the automatic
/// flow raises, resolves through the same coordinator, and persists through the
/// same preview-and-approve path.
pub(crate) fn reraise_grant(
    state: &mut crate::state::AppState,
    key: &crate::state::OpKey,
) -> Result<(), crate::controller::Refused> {
    let Some(op) = state.find_op(key).cloned() else {
        return Err(crate::controller::Refused::Stale);
    };
    if op.denial.is_none() || op.status != crate::state::OpStatus::Denied {
        return Err(crate::controller::Refused::Nothing);
    }
    reraise_grant_for(state, op);
    Ok(())
}

fn reraise_grant_for(state: &mut crate::state::AppState, op: crate::state::Operation) {
    use crate::state::{LogEntry, LogLevel, OpStatus};
    let Some((path, access)) = op.denial.clone().filter(|_| op.status == OpStatus::Denied) else {
        state.push_log(LogEntry {
            timestamp: ahma_common::timestamp::local_now(),
            level: LogLevel::Info,
            message: "/access asks for sandbox access again: select a denied operation first."
                .to_string(),
        });
        return;
    };

    send_incoming(ahma_common::hub::ClientMsg::ReRaiseScopeGrant {
        path: path.clone(),
        access,
        target_instance_id: op.instance_id.clone(),
    });
    state.push_log(LogEntry {
        timestamp: ahma_common::timestamp::local_now(),
        level: LogLevel::Info,
        message: format!("Asking again for {} access to {path}…", access.short()),
    });
}

fn send_incoming(msg: ahma_common::hub::ClientMsg) {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(async move {
            if let Ok(mut stream) = ahma_common::hub::connect_to_hub().await {
                let _ = ahma_common::hub::send_msg(&mut stream, &msg).await;
            }
        });
    } else {
        tracing::debug!(
            "send_incoming: no active tokio runtime, skipping message: {:?}",
            msg
        );
    }
}

pub(crate) fn resolve_approval(state: &mut crate::state::AppState, approved: bool) {
    use crate::state::{LogEntry, LogLevel};

    let Some(gate) = state.approval.take() else {
        return;
    };
    if let Some(turn) = state.turn.as_mut() {
        turn.enter(if approved {
            crate::state::TurnPhase::Tool {
                name: gate.tool.clone(),
            }
        } else {
            crate::state::TurnPhase::Reading
        });
    }

    if let Some(tx) = state.approval_tx.take() {
        let _ = tx.send(approved);
    }

    send_incoming(ahma_common::hub::ClientMsg::SubmitApproval {
        id: Some(gate.op_id.clone()),
        approved,
        target_instance_id: None,
    });

    let (level, verb) = if approved {
        (LogLevel::Info, "Approved")
    } else {
        (LogLevel::Warn, "Rejected")
    };

    state.push_log(LogEntry {
        timestamp: ahma_common::timestamp::local_now(),
        level,
        message: format!("{verb} gate: {}", gate.op_id),
    });
}

fn handle_operation_action(
    action: &crate::keymap::Action,
    state: &mut crate::state::AppState,
) -> bool {
    use crate::keymap::Action;

    match action {
        Action::CancelOp => request_cancel_selected_op(state),
        _ => return false,
    }

    true
}

fn request_cancel_selected_op(state: &mut crate::state::AppState) {
    // Inside the detail overlay `c` cancels the operation being viewed, not
    // whatever the tree selection happens to be behind it.
    let key = match state.detail_op_key() {
        Some(key) => key,
        None => match state.selected_op() {
            Some(op) => crate::state::OpKey::of(op),
            None => return,
        },
    };
    cancel_op(state, key);
}

/// Cancel one operation where it lives. An operation from another client is
/// cancelled on that client's instance through the hub; the TUI's own MCP
/// session cannot see it, so the `cancel` tool there would miss. Without a
/// known instance the TUI's own session is the only place to ask.
pub(crate) fn cancel_op(state: &mut crate::state::AppState, key: crate::state::OpKey) {
    use crate::state::{LogEntry, LogLevel};
    state.push_log(LogEntry {
        timestamp: ahma_common::timestamp::local_now(),
        level: LogLevel::Info,
        message: format!("Cancel requested: {}", key.id),
    });
    match key.instance_id {
        Some(instance) => send_incoming(ahma_common::hub::ClientMsg::CancelOperation {
            op_id: key.id,
            target_instance_id: Some(instance),
        }),
        None => {
            if let Some(tx) = &state.bridge_tx {
                let mcp_config = mcp_chat_config(state);
                crate::llm_bridge::spawn_tool_call_task(
                    "cancel".to_string(),
                    serde_json::json!({ "id": key.id }),
                    mcp_config,
                    tx.clone(),
                );
            }
        }
    }
}

fn handle_chat_action(action: &crate::keymap::Action, state: &mut crate::state::AppState) -> bool {
    use crate::keymap::Action;

    match action {
        Action::InputChar(c) => insert_chat_character(*c, state),
        Action::InputBackspace => backspace_chat_input(state),
        Action::InputNewline => {
            state.chat_input.insert_str("\n");
        }
        Action::InputClear => state.clear_chat_input(),
        Action::InputSubmit => submit_chat_input(state),
        _ => return false,
    }

    true
}

fn insert_chat_character(c: char, state: &mut crate::state::AppState) {
    if c == '/' && state.chat_input_is_empty() {
        open_navigator(state);
    } else if c == '@' && mention_opens_here(state) {
        let ask = open_mention_picker(state);
        send_mention_ask(state, ask);
    } else {
        state.chat_input.insert_char(c);
    }
}

fn backspace_chat_input(state: &mut crate::state::AppState) {
    state.chat_input.input(tui_textarea::Input {
        key: tui_textarea::Key::Backspace,
        ctrl: false,
        alt: false,
        shift: false,
    });
}

fn maybe_decompose_goal(
    text: &str,
    base_url: &str,
    model: &str,
    state: &mut crate::state::AppState,
) -> bool {
    use crate::llm_bridge::spawn_decompose_task;
    use crate::state::{LogEntry, LogLevel};

    if let Some(stripped_goal) = text.strip_prefix('#') {
        let goal = stripped_goal.trim().to_string();
        if goal.is_empty() {
            return true;
        }
        if base_url.is_empty() {
            push_assistant_message(
                state,
                "No LLM configured. /connect connects one step by step (or /provider picks a known one).",
            );
            return true;
        }
        state.push_log(LogEntry {
            timestamp: ahma_common::timestamp::local_now(),
            level: LogLevel::Info,
            message: format!("Decomposing goal: {}", goal),
        });
        let client = crate::llm_bridge::build_configured_client(base_url, model);
        if let Some(tx) = &state.bridge_tx {
            spawn_decompose_task(client, goal, tx.clone());
        }
        true
    } else {
        false
    }
}

fn maybe_run_cli_command(text: &str, state: &mut crate::state::AppState) -> bool {
    // `!` — UNSANDBOXED command. Runs the command locally at the user's full
    // privilege with NO sandbox, like a shell `!` escape. This is permitted ONLY
    // because a human explicitly typed `!` into the message box of a surface
    // that is their own: a terminal, or ahma's own window (SPEC R24.14,
    // R-DESK.4). LLM/agent turns submit work via `SubmitPrompt` and never
    // write to this input box, so there is no automated path to this branch —
    // every invocation is a deliberate human-in-the-loop action.
    if let Some(stripped) = text.strip_prefix('!') {
        if !state.caps.host_commands {
            push_assistant_message(
                state,
                "`!` runs a command outside the sandbox, which a browser session may not do. \
                 Run it in `ahma tui` or `ahma desktop`.",
            );
            return true;
        }
        let cmd_str = stripped.trim().to_string();
        if !cmd_str.is_empty() {
            // A terminal draws the command's window in the conversation. A
            // page has no such pane: say what was started and where it is.
            if state.surface != ahma_common::hub::Surface::Tui {
                push_assistant_message(
                    state,
                    format!(
                        "Running `{cmd_str}` in your shell, outside the sandbox. Its output \
                         is in the work list, under this window's own work."
                    ),
                );
            }
            run_unsandboxed_command(cmd_str, state);
        }
        return true;
    }
    false
}

/// Run a command OUTSIDE the sandbox, locally, at full user privilege.
///
/// SECURITY: reachable only via the human-typed `!` prefix (see
/// [`maybe_run_cli_command`]). Never call this from automated/agent code paths —
/// it deliberately bypasses the kernel sandbox and is gated on explicit human
/// intervention for every single command.
fn run_unsandboxed_command(cmd_str: String, state: &mut crate::state::AppState) {
    use crate::llm_bridge::spawn_window_cli_task;
    use crate::state::{LogEntry, LogLevel, TuiWindow};

    state.push_log(LogEntry {
        timestamp: ahma_common::timestamp::local_now(),
        level: LogLevel::Warn,
        message: format!("UNSANDBOXED command (human-authorized via !): {cmd_str}"),
    });

    let win_id = state.next_window_id;
    state.next_window_id = (state.next_window_id + 1) % 100;

    let working_dir = state.workspace.clone();
    let label = format!(
        "UNSANDBOXED: {} in {}",
        cmd_str,
        crate::ui::shorten_path(&working_dir, 20)
    );

    // The command is about to run outside the sandbox; say so to the hub
    // before it starts, so the row exists in every view for as long as the
    // command does (SPEC R-HUB.9).
    let report = state.bang_report();
    if let Some(r) = &report {
        r.reporter.report(crate::tui_reporter::bang_started(
            &r.op_id,
            &cmd_str,
            &working_dir,
        ));
    }

    let (abort_tx, abort_rx) = tokio::sync::oneshot::channel::<()>();
    let w = TuiWindow {
        id: win_id,
        label,
        status: crate::state::WindowStatus::Running,
        content: vec![],
        collapsed: false,
        finished_at: None,
        duration_ms: None,
        last_output_at: None,
        runner: crate::state::WindowRunner::Host,
        command: cmd_str.clone(),
        working_dir: working_dir.clone(),
        llm_model: None,
        visible: true,
        abort_tx: std::sync::Arc::new(tokio::sync::Mutex::new(Some(abort_tx))),
        op_id: report.as_ref().map(|r| r.op_id.clone()),
    };

    state.windows.push(w);
    if state.windows.len() > 100 {
        state.windows.remove(0);
    }

    if let Some(tx) = &state.bridge_tx {
        spawn_window_cli_task(win_id, cmd_str, working_dir, abort_rx, tx.clone(), report);
    }
}

fn submit_chat_input(state: &mut crate::state::AppState) {
    let text = state.chat_input_text().trim().to_string();
    if text.is_empty() {
        // The box's title offers this when there is no model.
        if state.llm_selection.is_none() {
            start_llm_setup_wizard(state);
        }
        return;
    }
    state.clear_chat_input();
    state.remember_input(&text);
    submit_text(state, text);
}

/// What a human sent from this session's input — the terminal's widget or a
/// browser's request — whose meaning is the controller's, not the surface's:
/// a `/` command, a `#` goal, a `!` host command, or a chat turn.
pub(crate) fn submit_text(state: &mut crate::state::AppState, text: String) {
    let before = state.chat.end_id();
    submit_text_unshown(state, text);
    show_what_was_said(state, before);
}

fn submit_text_unshown(state: &mut crate::state::AppState, text: String) {
    use crate::state::ChatEntry;

    if text.starts_with('/') {
        dispatch_nav_command(&text, state);
        return;
    }

    let (base_url, model) = parse_llm_selection(state);

    if maybe_decompose_goal(&text, &base_url, &model, state) {
        return;
    }

    if maybe_run_cli_command(&text, state) {
        return;
    }

    if base_url.is_empty() {
        push_assistant_message(
            state,
            "No LLM configured. /connect connects one step by step (or /provider picks a known one).",
        );
        return;
    }

    state.turn_retries = 0;
    state.chat.push(ChatEntry::User {
        text,
        payload: None,
        started_at: Some(std::time::Instant::now()),
        duration_ms: None,
    });
    state.chat.push(ChatEntry::Assistant {
        content: String::new(),
        streaming: true,
    });
    state.chat_scroll = 0;

    send_chat_turn(state, base_url, model);
}

/// Collect the current conversation and submit it to the hub LLM loop.
fn send_chat_turn(state: &mut crate::state::AppState, base_url: String, model: String) {
    let messages = collect_chat_history(state)
        .into_iter()
        .map(|msg| {
            let role = match msg.role {
                ahma_llm_monitor::ChatRole::System => "system",
                ahma_llm_monitor::ChatRole::User => "user",
                ahma_llm_monitor::ChatRole::Assistant => "assistant",
                ahma_llm_monitor::ChatRole::Tool => "tool",
            }
            .to_string();
            ahma_common::hub::HubChatMessage {
                role,
                content: msg.content,
            }
        })
        .collect();

    let system_prompt = Some(build_system_prompt(state));

    let ChatRoute {
        target_instance_id,
        origin_session_id,
    } = chat_route(state);

    // Another session may have saved or forgotten an answer since.
    refresh_tool_marks(state);
    let turn = crate::state::ChatTurn::new(target_instance_id.clone());
    let turn_id = Some(turn.id.clone());
    state.turn = Some(turn);
    send_turn_msg(
        state,
        ahma_common::hub::ClientMsg::SubmitPrompt {
            messages,
            system_prompt,
            provider: Some(base_url),
            model: Some(model),
            target_instance_id,
            origin_session_id,
            turn_id,
        },
    );
}

/// Where a chat turn goes: the window the user chose, else — through
/// `origin_session_id` — the worker serving this surface's own MCP session,
/// which is scoped to the directory the surface was launched in (SPEC R-HUB.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChatRoute {
    pub target_instance_id: Option<String>,
    pub origin_session_id: Option<String>,
}

pub(crate) fn chat_route(state: &crate::state::AppState) -> ChatRoute {
    ChatRoute {
        target_instance_id: state
            .active_target_instance
            .as_ref()
            .filter(|key| state.active_instances.iter().any(|i| &i.id == *key))
            .cloned(),
        origin_session_id: state.session_id.clone(),
    }
}

/// Send a message a chat turn depends on. Unlike [`send_incoming`], a
/// failure is not swallowed: the turn is ended with the reason, because a
/// prompt that never reached the hub otherwise spins forever.
fn send_turn_msg(state: &crate::state::AppState, msg: ahma_common::hub::ClientMsg) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        tracing::debug!("send_turn_msg: no active tokio runtime, skipping message: {msg:?}");
        return;
    };
    let failed_tx = state.bridge_tx.clone();
    handle.spawn(async move {
        let sent = match ahma_common::hub::connect_to_hub().await {
            Ok(mut stream) => ahma_common::hub::send_msg(&mut stream, &msg).await,
            Err(e) => Err(e),
        };
        if let Err(e) = sent
            && let Some(tx) = failed_tx
        {
            let _ = tx
                .send(crate::llm_bridge::BridgeEvent::TurnSendFailed(format!(
                    "Couldn't reach the ahma hub.\n\
                     It normally starts on its own; try again, or run `ahma doctor`.\n\
                     Details: {e:#}"
                )))
                .await;
        }
    });
}

/// The turn finished normally: stop every live indicator.
fn end_turn(state: &mut crate::state::AppState) {
    state.turn = None;
    state.reset_liveness();
    state.chat.finish_stream();
    state.chat.finish_user_timing();
    absorb_setup_answer(state);
}

/// End the running turn with `error`, a message that already leads with a
/// plain summary (SPEC R-HTTP.3). `transient` is the sender's typed verdict on
/// whether the connection, not the request, failed (SPEC R-HTTP.2).
fn end_turn_with_error(state: &mut crate::state::AppState, error: &str, transient: bool) {
    // Retry by ourselves only when it is safe to: the failure is the
    // connection's, not the request's, and no answer text has arrived yet (a
    // half-written reply would otherwise be sent back to the model as if it
    // had said it). Once per message — a second failure is reported.
    let retry = transient
        && state.turn_retries == 0
        && state.turn.as_ref().is_some_and(|t| t.streamed_chars == 0);
    let setup_asked = state.setup_asked;
    end_turn(state);
    state.chat_scroll = 0;
    if retry {
        // The retried turn is still the answer to the same `/setup` question.
        state.setup_asked = setup_asked;
        let (base_url, model) = parse_llm_selection(state);
        if !base_url.is_empty() {
            state.turn_retries += 1;
            state.chat.push(crate::state::ChatEntry::Notice {
                text: format!("{} Trying again now…", first_line(error)),
            });
            state.chat.push(crate::state::ChatEntry::Assistant {
                content: String::new(),
                streaming: true,
            });
            send_chat_turn(state, base_url, model);
            return;
        }
    }
    push_assistant_message(state, error.to_string());
    if transient {
        state.chat.push(crate::state::ChatEntry::Notice {
            text: "Your message is still here: send it again when ready, or /model to pick \
                   another."
                .to_string(),
        });
    }
}

/// A dim one-line account of a slow turn — how long, how much the model read,
/// how fast it wrote — so choosing a different model or a smaller context is
/// an informed decision. Quick turns get none: the numbers only matter when
/// the wait did.
fn turn_summary(state: &crate::state::AppState) -> Option<String> {
    let turn = state.turn.as_ref()?;
    let now = std::time::Instant::now();
    let took = now.duration_since(turn.started);
    if took < std::time::Duration::from_secs(10) {
        return None;
    }
    let label = state.llm_label();
    let mut parts = vec![
        crate::ui::shorten_llm_label(&label),
        format!("took {}", crate::ui::format_elapsed_short(took)),
    ];
    let read = state
        .window_usage
        .get(&crate::state::AppState::usage_key(
            turn.target_instance.as_deref(),
        ))
        .map_or(0, |u| u.last_prompt_tokens);
    if read > 0 {
        let rate = state
            .read_rates
            .get(&label)
            .map(|r| format!(" at {} tok/s", r.round()))
            .unwrap_or_default();
        parts.push(format!("read {}k tokens{rate}", read.div_ceil(1000)));
    }
    if let Some(rate) = turn.tokens_per_sec(now) {
        parts.push(format!("wrote {rate} tok/s"));
    }
    Some(parts.join(" · "))
}

/// The first line of a (possibly multi-line) error, for a one-line notice.
fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or(text).trim()
}

/// Stop the running turn, if any. The turn ends here at once rather than on
/// the instance's reply, so Esc works even when the hub is gone; the
/// instance's own "cancelled" error then finds no turn and is ignored.
pub(crate) fn cancel_turn(state: &mut crate::state::AppState) -> bool {
    let Some(turn) = state.turn.take() else {
        return false;
    };
    send_incoming(ahma_common::hub::ClientMsg::CancelPrompt {
        target_instance_id: turn.target_instance,
        origin_session_id: state.session_id.clone(),
        turn_id: Some(turn.id),
    });
    end_turn(state);
    push_assistant_message(state, "Cancelled.");
    state.chat_scroll = 0;
    true
}

/// Operations and `!` windows still running in this TUI's view.
fn running_work_count(state: &crate::state::AppState) -> usize {
    use crate::state::{OpStatus, WindowStatus};
    let ops = state
        .operations
        .iter()
        .filter(|op| matches!(op.status, OpStatus::Running | OpStatus::Pending))
        .count();
    let windows = state
        .windows
        .iter()
        .filter(|w| matches!(w.status, WindowStatus::Running | WindowStatus::Pending))
        .count();
    ops + windows
}

fn set_footer_hint(state: &mut crate::state::AppState, hint: impl Into<String>) {
    state.footer_hint = Some((hint.into(), std::time::Instant::now()));
}

fn quit_is_armed(state: &crate::state::AppState) -> bool {
    state
        .quit_armed_at
        .is_some_and(|t| t.elapsed() < crate::state::CTRL_C_QUIT_WINDOW)
}

/// `q` / `/quit`: quit at once when nothing is running, otherwise warn and
/// quit on a second request inside [`crate::state::CTRL_C_QUIT_WINDOW`].
fn request_quit(state: &mut crate::state::AppState) {
    let busy = running_work_count(state) + usize::from(state.turn.is_some());
    if busy == 0 || quit_is_armed(state) {
        state.should_quit = true;
        return;
    }
    state.quit_armed_at = Some(std::time::Instant::now());
    set_footer_hint(state, format!("{busy} still running — press again to quit"));
}

/// Ctrl-C: the first press cancels a running turn; otherwise, or pressed
/// again, it quits (asking first while work is running, like `q`).
fn interrupt(state: &mut crate::state::AppState) {
    if cancel_turn(state) {
        state.quit_armed_at = Some(std::time::Instant::now());
        set_footer_hint(state, "Turn cancelled — Ctrl-C again to quit");
        return;
    }
    request_quit(state);
}

fn format_recent_ops(operations: &[crate::state::Operation]) -> String {
    use crate::state::OpStatus;
    let mut ctx = String::new();
    let recent_ops: Vec<&crate::state::Operation> = operations.iter().rev().take(5).collect();

    if !recent_ops.is_empty() {
        ctx.push_str("\nRecent operations:\n");
        for op in &recent_ops {
            let status_label = match &op.status {
                OpStatus::Running => "running",
                OpStatus::Pending => "pending",
                OpStatus::Succeeded => "ok",
                OpStatus::Failed => "FAILED",
                OpStatus::Cancelled => "cancelled",
                OpStatus::Waiting => "waiting",
                OpStatus::Denied => "DENIED (sandbox)",
                OpStatus::Interrupted => "interrupted (outcome unknown)",
            };
            let name = op.display_name();
            let elapsed = op.elapsed_display();
            let summary = op
                .result_summary
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(|s| format!(" — {}", s.lines().next().unwrap_or(s)))
                .unwrap_or_default();
            ctx.push_str(&format!("  [{status_label}] {name} ({elapsed}){summary}\n"));
        }
    }
    ctx
}

fn format_recent_failures(operations: &[crate::state::Operation]) -> String {
    use crate::state::OpStatus;
    let mut ctx = String::new();
    let failures: Vec<&crate::state::Operation> = operations
        .iter()
        .rev()
        .filter(|o| o.status == OpStatus::Failed)
        .take(2)
        .collect();

    if !failures.is_empty() {
        ctx.push_str("\nRecent failures (tail output):\n");
        for op in &failures {
            ctx.push_str(&format!(
                "  {} ({}):\n",
                op.display_name(),
                op.elapsed_display()
            ));
            let tail: Vec<&str> = op
                .stdout_tail
                .iter()
                .rev()
                .take(8)
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            for line in tail {
                ctx.push_str(&format!("    {line}\n"));
            }
        }
    }
    ctx
}

/// Build the system prompt sent with every LLM request.
///
/// Combines (in priority order):
/// 1. The active agent profile's `system_prompt` (if any).
/// 2. A concise snapshot of live workspace context: scope, sandbox status,
///    recent operations with their status, and recent failures.
///
/// The context block is intentionally short (<500 tokens) so it does not eat
/// into the user's context window.
/// Summary of discovered skills for system prompt awareness.
fn format_skills_summary(workspace: &str) -> String {
    if workspace.is_empty() {
        return String::new();
    }
    let set = ahma_common::skills::discover_skills(std::path::Path::new(workspace));
    let user_invocable: Vec<_> = set.skills.iter().filter(|s| s.user_invocable).collect();
    if user_invocable.is_empty() {
        return String::new();
    }
    let mut out = String::from("Available Agent Skills (invoke with /<name> [args]):\n");
    for s in user_invocable {
        out.push_str(&format!("  - /{}: {}\n", s.name, s.description));
    }
    out
}

/// Active Agent Skills context in effect for multi-turn sessions (SPEC R-SK8.4).
fn format_active_skills(skills: &[ahma_common::skills::Skill]) -> String {
    if skills.is_empty() {
        return String::new();
    }
    let mut out = String::from("\nActive Agent Skills in effect:\n");
    for s in skills {
        out.push_str(&format!(
            "<active_skill name=\"{}\" path=\"{}\" directory=\"{}\">\n{}\n</active_skill>\n",
            s.name,
            s.path.display(),
            s.root_dir().display(),
            s.body.trim()
        ));
    }
    out
}

/// The pieces of a system prompt, assembled by a [`PromptComposer`]. Keeping
/// them separate lets a composer decide which to include for token economy.
struct PromptParts {
    /// Optional per-profile prompt override.
    profile_prompt: String,
    /// The agentic base (user-editable agent prompt, or the concise fallback).
    base: String,
    /// `"Workspace: …\n"` or empty.
    workspace_line: String,
    /// `"Sandbox: …\n"` or empty.
    sandbox_line: String,
    /// Discovered Agent Skills summary.
    skills_summary: String,
    /// Active Agent Skills in effect across turns (SPEC R-SK8.4).
    active_skills: String,
    /// Recent operations block (token-heavy).
    recent_ops: String,
    /// Recent failures block incl. stdout tails (token-heavy).
    recent_failures: String,
}

/// Strategy for assembling the agent system prompt. Swap implementations to
/// trade prompt richness for token economy — the seam behind `/minimize`.
trait PromptComposer {
    fn compose(&self, parts: &PromptParts) -> String;
}

/// Join `profile` + `base` + the live-context `ctx` in the canonical layout.
fn assemble_prompt(profile: &str, base: &str, ctx: &str) -> String {
    match (profile.is_empty(), ctx.is_empty()) {
        (true, true) => base.to_string(),
        (true, false) => format!("{base}\n\n--- Live context ---\n{ctx}"),
        (false, true) => format!("{profile}\n\n{base}"),
        (false, false) => format!("{profile}\n\n{base}\n\n--- Live context ---\n{ctx}"),
    }
}

/// The default composer: agentic base + profile + the full live-context block.
struct FullComposer;

impl PromptComposer for FullComposer {
    fn compose(&self, p: &PromptParts) -> String {
        let ctx = format!(
            "{}{}{}{}{}{}",
            p.workspace_line,
            p.sandbox_line,
            p.skills_summary,
            p.active_skills,
            p.recent_ops,
            p.recent_failures
        );
        assemble_prompt(&p.profile_prompt, &p.base, &ctx)
    }
}

/// The lean composer used under `/minimize`: drops the token-heavy recent-ops
/// and recent-failures blocks, keeping the base, profile, workspace, sandbox, and skills.
struct MinimalComposer;

impl PromptComposer for MinimalComposer {
    fn compose(&self, p: &PromptParts) -> String {
        let ctx = format!(
            "{}{}{}{}",
            p.workspace_line, p.sandbox_line, p.skills_summary, p.active_skills
        );
        assemble_prompt(&p.profile_prompt, &p.base, &ctx)
    }
}

fn build_system_prompt(state: &crate::state::AppState) -> String {
    let parts = PromptParts {
        profile_prompt: profile_field(state, |p| p.system_prompt, String::new()),
        base: if state.mcp_enabled {
            // The project's prompts are the workspace's (SPEC R-UI.11).
            match state.workspace_dir() {
                Some(dir) => ahma_common::prompts::AhmaPrompts::load_from_dir(&dir),
                None => ahma_common::prompts::AhmaPrompts::load(),
            }
            .agent_system_prompt()
        } else {
            "Provide concise, accurate answers.".to_string()
        },
        workspace_line: if state.workspace.is_empty() {
            String::new()
        } else {
            format!("Workspace: {}\n", state.workspace)
        },
        sandbox_line: if state.sandbox_status.is_known() {
            format!("Sandbox: {}\n", state.sandbox_status.label())
        } else {
            String::new()
        },
        skills_summary: format_skills_summary(&state.workspace),
        active_skills: format_active_skills(&state.active_skills),
        recent_ops: format_recent_ops(&state.operations),
        recent_failures: format_recent_failures(&state.operations),
    };

    // Under token minimization, drop the token-heavy live-context blocks.
    let composer: &dyn PromptComposer = if state.minimize_tokens {
        &MinimalComposer
    } else {
        &FullComposer
    };
    composer.compose(&parts)
}

fn collect_chat_history(state: &crate::state::AppState) -> Vec<ahma_llm_monitor::ChatMessage> {
    use crate::state::ChatEntry;
    use ahma_llm_monitor::ChatMessage;

    state
        .chat
        .entries()
        .iter()
        .filter_map(|entry| match entry {
            // A `/skill` invocation displays the typed command but sends the
            // full skill instructions (SPEC R-SK8): prefer the payload.
            ChatEntry::User { text, payload, .. } => Some(ChatMessage::user(
                payload.clone().unwrap_or_else(|| text.clone()),
            )),
            ChatEntry::Assistant {
                content,
                streaming: false,
            } => Some(ChatMessage::assistant(content.clone())),
            _ => None,
        })
        .collect()
}

/// Look up a single field from the active agent profile.
/// Returns `default` when there is no active profile or the profile cannot be loaded.
fn profile_field<T, F>(state: &crate::state::AppState, extract: F, default: T) -> T
where
    F: FnOnce(crate::agent_config::AgentProfile) -> T,
{
    let Some(profile_name) = &state.active_profile else {
        return default;
    };
    // The session's workspace, not the current directory (SPEC R-UI.11).
    let Some(dir) = state.workspace_dir() else {
        return default;
    };
    crate::agent_config::get_profile(&dir, profile_name)
        .map(extract)
        .unwrap_or(default)
}

/// Resolve token/context preferences: CLI flag > settings.
/// Returns `(minimize_tokens, small_model_harness, context_length)`.
///
/// `AHMA_MINIMIZE_TOKENS` and `AHMA_SMALL_MODEL_HARNESS` are **retired** (R-CFG1.2)
/// and are warn-and-ignored, not read. `ahma_mcp`'s CLI already warned-and-ignored
/// them while this function still honored them, so the same variable meant two
/// different things in two binaries of the same product: setting it changed the TUI's
/// behaviour but not the server's. One variable, one verdict — the replacements are
/// `--minimize-tokens` / `--small-model-harness` (both already reflected in
/// `state.token_prefs`) and the matching `[tools]` settings keys.
pub(crate) fn resolve_token_prefs(state: &crate::state::AppState) -> (bool, bool, Option<u32>) {
    let settings = ahma_common::config::AhmaSettings::load();

    ahma_mcp::warn_retired_env("AHMA_MINIMIZE_TOKENS");
    ahma_mcp::warn_retired_env("AHMA_SMALL_MODEL_HARNESS");

    let minimize_tokens = state
        .token_prefs
        .minimize_tokens
        .unwrap_or(settings.tools.minimize_tokens);
    let small_model_harness = state
        .token_prefs
        .small_model_harness
        .unwrap_or(settings.tools.small_model_harness);
    // Explicit --context-length wins; then settings.tools.context_length;
    // then the selected provider's declared window (`num_ctx` in ~/.ahma/config.toml);
    // then for Ollama/local endpoints a sensible default (16_384 tokens) so
    // proactive compaction has a denominator without any flag (issue #484).
    let context_length = state
        .token_prefs
        .context_length
        .or(settings.tools.context_length)
        .or_else(|| {
            let (base_url, _model) = parse_llm_selection(state);
            if base_url.is_empty() {
                None
            } else {
                provider_num_ctx(&base_url)
                    .or_else(|| {
                        // What the provider's own server reported (agent `context` status).
                        state
                            .server_context
                            .as_ref()
                            .filter(|(url, _)| *url == base_url)
                            .map(|&(_, n)| n)
                    })
                    .or_else(|| {
                        if ahma_common::config::endpoint_supports_num_ctx(
                            &base_url,
                            ahma_common::config::ProviderKind::OpenAi,
                        ) || ahma_llm_monitor::client::is_loopback_url(&base_url)
                        {
                            Some(ahma_common::config::DEFAULT_OLLAMA_NUM_CTX)
                        } else {
                            None
                        }
                    })
            }
        });
    (minimize_tokens, small_model_harness, context_length)
}

/// The configured context window (`num_ctx`) of the provider whose base URL
/// matches `base_url`, from `~/.ahma/config.toml`.
fn provider_num_ctx(base_url: &str) -> Option<u32> {
    ahma_common::config::AhmaConfig::load().num_ctx_for_base_url(base_url)
}

fn mcp_chat_config(state: &crate::state::AppState) -> crate::llm_bridge::McpChatConfig {
    let external_http_servers = state
        .mcp_connections
        .servers
        .iter()
        .filter_map(|s| match &s.kind {
            crate::mcp_connections::McpServerKind::Http { url } if s.enabled => {
                Some((s.name.clone(), url.clone()))
            }
            _ => None,
        })
        .collect();

    // Fall back to the configured global default when no profile pins a value.
    let settings_max_turns = ahma_common::config::AhmaSettings::load().tools.max_turns;
    let max_turns = profile_field(state, |p| p.max_turns, settings_max_turns);
    let tool_approval = profile_field(state, |p| p.tool_approval, false);

    let (minimize_tokens, small_model_harness, context_length) = resolve_token_prefs(state);

    crate::llm_bridge::McpChatConfig {
        base_url: state.mcp_http_base_url.clone(),
        workspace_root: std::path::PathBuf::from(&state.workspace),
        session_id: state.session_id.clone(),
        external_http_servers,
        max_turns,
        tool_approval,
        mcp_connections: state.mcp_connections.clone(),
        minimize_tokens,
        small_model_harness,
        context_length,
        // The TUI connects to the bridge over HTTP with no in-process
        // AhmaMcpService, so it cannot resolve a remote custom tool's MTDF
        // `mutates` field — only the static builtin classification is known
        // here. An unrecognized configured tool therefore falls back to the
        // fail-closed default (mutating) exactly as intended, not a bug.
        non_mutating_tool_names: std::sync::Arc::new(
            ahma_core::agent::builtin_non_mutating_tool_names(),
        ),
        tool_menu: None,
    }
}

fn handle_navigator_action(
    action: &crate::keymap::Action,
    state: &mut crate::state::AppState,
) -> bool {
    use crate::keymap::Action;

    if matches!(state.modal, crate::state::ModalState::Mention(_)) {
        return handle_mention_action(action, state);
    }
    match action {
        Action::NavEsc => {
            if state.navigator().is_some() {
                state.close_modal();
            }
        }
        Action::NavSubmit => submit_navigator_command(state),
        Action::NavChar(c) => mutate_navigator(state, |nav| nav.input.push(*c), true),
        Action::NavBackspace => mutate_navigator(
            state,
            |nav| {
                nav.input.pop();
            },
            true,
        ),
        Action::NavComplete => mutate_navigator(state, |nav| nav.tab_complete(), false),
        Action::NavUp => mutate_navigator(state, |nav| nav.select_prev(), false),
        Action::NavDown => mutate_navigator(state, |nav| nav.select_next(), false),
        _ => return false,
    }

    true
}

fn mutate_navigator(
    state: &mut crate::state::AppState,
    f: impl FnOnce(&mut crate::state::CommandNavigator),
    refresh_completions: bool,
) {
    if let Some(nav) = state.navigator_mut() {
        f(nav);
    }
    if refresh_completions {
        refresh_navigator_completions(state);
    }
}

fn open_navigator(state: &mut crate::state::AppState) {
    let tools: Vec<String> = state.tools_list.iter().map(|t| t.name.clone()).collect();
    let skills = skill_nav_commands(state);
    state.modal =
        crate::state::ModalState::Navigator(crate::state::CommandNavigator::opened(&tools, skills));
}

fn refresh_navigator_completions(state: &mut crate::state::AppState) {
    let tools: Vec<String> = state.tools_list.iter().map(|t| t.name.clone()).collect();
    if let Some(nav) = state.navigator_mut() {
        nav.refresh_completions(&tools);
    }
}

fn submit_navigator_command(state: &mut crate::state::AppState) {
    use crate::state::NavEnter;
    let Some(entered) = state.navigator_mut().map(|n| n.enter()) else {
        return;
    };
    match entered {
        NavEnter::Run(cmd) => {
            state.close_modal();
            dispatch_nav_command(&cmd, state);
        }
        // The command's name is now in the input; show what matches it.
        NavEnter::NeedsArgument => refresh_navigator_completions(state),
    }
}

fn handle_settings_key(
    key: crossterm::event::KeyEvent,
    state: &mut crate::state::AppState,
) -> bool {
    use crossterm::event::KeyCode;

    if !state.settings_editor.open {
        return false;
    }

    // Ctrl-C quits from everywhere, including here. This handler runs first in
    // the dispatch chain and used to return `true` for every key, so the
    // keymap's "Ctrl-C always quits" was false while the panel was open.
    if key.code == KeyCode::Char('c')
        && key
            .modifiers
            .contains(crossterm::event::KeyModifiers::CONTROL)
    {
        interrupt(state);
        return true;
    }

    // Who changes a setting or an Access row here: this session's surface
    // (SPEC R-GUI.7), not the terminal whatever the session runs on.
    let surface = ahma_common::approver::ApproverSurface::from(state.surface);
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => state.settings_editor.close(),
        KeyCode::Up | KeyCode::Char('k') => state.settings_editor.item_up(),
        KeyCode::Down | KeyCode::Char('j') => state.settings_editor.item_down(),
        KeyCode::Left | KeyCode::Char('h') => state.settings_editor.category_up(),
        KeyCode::Right | KeyCode::Char('l') => state.settings_editor.category_down(),
        KeyCode::Char(' ') | KeyCode::Enter => state.settings_editor.toggle_current(&surface),
        KeyCode::Char('r') => state.settings_editor.reset_current(),
        KeyCode::Char('s') => state.settings_editor.save(&surface),
        KeyCode::Tab => state.settings_editor.category_down(),
        KeyCode::BackTab => state.settings_editor.category_up(),
        KeyCode::Char('1') => state.settings_editor.select_category(0),
        KeyCode::Char('2') => state.settings_editor.select_category(1),
        KeyCode::Char('3') => state.settings_editor.select_category(2),
        KeyCode::Char('4') => state.settings_editor.select_category(3),
        KeyCode::Char('5') => state.settings_editor.select_category(4),
        KeyCode::Char('6') => state.settings_editor.select_category(5),
        KeyCode::Char('7') => state.settings_editor.select_category(6),
        KeyCode::Char('8') => state.settings_editor.select_category(7),
        KeyCode::Char('S') => {
            state
                .settings_editor
                .select_category_variant(crate::settings_editor::SettingsCategory::Sandbox);
        }
        KeyCode::Char('T') | KeyCode::Char('t') => {
            state
                .settings_editor
                .select_category_variant(crate::settings_editor::SettingsCategory::Tools);
        }
        KeyCode::Char('P') | KeyCode::Char('p') => {
            state
                .settings_editor
                .select_category_variant(crate::settings_editor::SettingsCategory::Access);
        }
        KeyCode::Char('M') | KeyCode::Char('m') => {
            state
                .settings_editor
                .select_category_variant(crate::settings_editor::SettingsCategory::Model);
        }
        KeyCode::Char('L') => {
            state
                .settings_editor
                .select_category_variant(crate::settings_editor::SettingsCategory::Logging);
        }
        KeyCode::Char('H') => {
            state
                .settings_editor
                .select_category_variant(crate::settings_editor::SettingsCategory::Http);
        }
        KeyCode::Char('A') | KeyCode::Char('a') => {
            state
                .settings_editor
                .select_category_variant(crate::settings_editor::SettingsCategory::Auth);
        }
        KeyCode::Char('I') | KeyCode::Char('i') => {
            state
                .settings_editor
                .select_category_variant(crate::settings_editor::SettingsCategory::Instance);
        }
        _ => {}
    }
    // The panel can trust this folder, stop trusting it, and forget its saved
    // answers; each is confirmed with one of these keys.
    if matches!(key.code, KeyCode::Char(' ') | KeyCode::Enter) {
        refresh_tool_marks(state);
    }

    true
}

fn open_intro(state: &mut crate::state::AppState) {
    state.modal = crate::state::ModalState::Intro {
        selected: 0,
        expanded: false,
    };
}

/// Show the tour by itself once, on the very first run (a marker in `~/.ahma`
/// remembers it was shown). A missing home just skips it.
pub(crate) fn maybe_show_intro_on_first_run(state: &mut crate::state::AppState) {
    let Some(marker) =
        ahma_common::config::ahma_home_dir().map(|h| h.join(".ahma").join("intro-shown"))
    else {
        return;
    };
    if marker.exists() {
        return;
    }
    open_intro(state);
    if let Some(dir) = marker.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&marker, "The /intro tour was shown on first run.\n");
}

/// Keys for the `/intro` tour.
fn handle_intro_key(key: crossterm::event::KeyEvent, state: &mut crate::state::AppState) -> bool {
    use crossterm::event::{KeyCode, KeyModifiers};
    let crate::state::ModalState::Intro { selected, expanded } = &mut state.modal else {
        return false;
    };
    let last = crate::intro::TOPICS.len().saturating_sub(1);
    match (key.code, key.modifiers) {
        (KeyCode::Char('c'), m) if m.contains(KeyModifiers::CONTROL) => {
            interrupt(state);
        }
        (KeyCode::Esc, _) | (KeyCode::Char('q'), _) => state.close_modal(),
        (KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab, _) => {
            *selected = (*selected + 1).min(last);
            *expanded = false;
        }
        (KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab, _) => {
            *selected = selected.saturating_sub(1);
            *expanded = false;
        }
        (KeyCode::Enter | KeyCode::Right | KeyCode::Char(' '), _) => *expanded = !*expanded,
        (KeyCode::Left, _) => *expanded = false,
        _ => {}
    }
    true
}

/// Offer `key` to every overlay that takes keys, topmost first, in the order
/// `ui::draw` stacks them (`state::OVERLAYS_TOP_FIRST`), so the overlay a key
/// reaches is the one on screen: grant questions over help and settings (SPEC
/// R-PERM.3.10), so Esc denies a grant instead of closing help beneath it.
/// Then the inline tool approval, then the chat input.
fn handle_overlay_key(key: crossterm::event::KeyEvent, state: &mut crate::state::AppState) -> bool {
    use crate::state::{OVERLAYS_TOP_FIRST, Overlay};
    OVERLAYS_TOP_FIRST.into_iter().any(|overlay| match overlay {
        Overlay::DoctorConfirm => handle_doctor_confirm_key(key, state),
        Overlay::Trust => handle_trust_key(key, state),
        Overlay::ScopeGrant => handle_scope_grant_key(key, state),
        Overlay::WebApproval => handle_web_approval_key(key, state),
        Overlay::LinkAsk => handle_link_ask_key(key, state),
        Overlay::LogLink => handle_log_link_key(key, state),
        Overlay::Setup => handle_setup_key(key, state),
        Overlay::Settings => handle_settings_key(key, state),
        Overlay::Modal => {
            handle_help_key(key, state)
                || handle_picker_key(key, state)
                || handle_intro_key(key, state)
        }
    }) || handle_approval_key(key, state)
        || handle_chat_input_key(key, state)
}

fn handle_help_key(key: crossterm::event::KeyEvent, state: &mut crate::state::AppState) -> bool {
    use crossterm::event::KeyCode;

    if !state.is_help_open() {
        return false;
    }

    match (key.code, key.modifiers) {
        // Ctrl-C quits from the help overlay too — it swallowed every key,
        // which made the documented "Ctrl-C always quits" untrue exactly where
        // a stuck user is most likely to try it.
        (KeyCode::Char('c'), m) if m.contains(crossterm::event::KeyModifiers::CONTROL) => {
            interrupt(state);
            true
        }
        // `q` closes help, matching every other overlay in the app.
        (KeyCode::Esc, _) | (KeyCode::Char('?'), _) | (KeyCode::Char('q'), _) => {
            state.help_scroll = 0;
            state.close_modal();
            true
        }
        // The overlay is taller than the screen it is capped to, so it scrolls.
        (KeyCode::Down, _) | (KeyCode::Char('j'), _) => {
            state.help_scroll = state.help_scroll.saturating_add(1);
            true
        }
        (KeyCode::Up, _) | (KeyCode::Char('k'), _) => {
            state.help_scroll = state.help_scroll.saturating_sub(1);
            true
        }
        (KeyCode::PageDown, _) | (KeyCode::Char(' '), _) => {
            state.help_scroll = state.help_scroll.saturating_add(10);
            true
        }
        (KeyCode::PageUp, _) => {
            state.help_scroll = state.help_scroll.saturating_sub(10);
            true
        }
        (KeyCode::Home, _) | (KeyCode::Char('g'), _) => {
            state.help_scroll = 0;
            true
        }
        _ => true,
    }
}

fn handle_picker_key(key: crossterm::event::KeyEvent, state: &mut crate::state::AppState) -> bool {
    use crossterm::event::{KeyCode, KeyModifiers};

    let Some(picker) = active_picker_mut(state) else {
        return false;
    };

    // The filter is typed in (SPEC R24.15.10). Without this a character typed
    // with AltGr is refused here and typed into the box behind the picker.
    let key = crate::keymap::as_typed(key);
    match (key.code, key.modifiers) {
        (KeyCode::Up, _) => {
            picker.select_prev();
            true
        }
        (KeyCode::Down, _) => {
            picker.select_next();
            true
        }
        (KeyCode::Enter, _) => {
            handle_action(crate::keymap::Action::Enter, state);
            true
        }
        (KeyCode::Esc, _) => {
            handle_action(crate::keymap::Action::NavEsc, state);
            true
        }
        (KeyCode::Backspace, _) => {
            picker.filter_pop();
            true
        }
        (KeyCode::Char(c), KeyModifiers::NONE) | (KeyCode::Char(c), KeyModifiers::SHIFT) => {
            picker.filter_push(c);
            true
        }
        _ => false,
    }
}

fn active_picker_mut(state: &mut crate::state::AppState) -> Option<&mut crate::state::PickerState> {
    match &mut state.modal {
        crate::state::ModalState::ProviderPicker(p)
        | crate::state::ModalState::ModelPicker(p)
        | crate::state::ModalState::LlmSetupProvider(p)
        | crate::state::ModalState::LlmSetupModel { picker: p, .. } => Some(p),
        _ => None,
    }
}

/// When an approval is pending, a bare `y` / `n` resolves it immediately — no
/// matter which panel has focus. Without this, the chat input box swallows the
/// keystroke as typed text (the bug where pressing "y" just sent "y" as a
/// message), forcing the user to Tab away before the global keymap saw it.
///
/// We deliberately bail when a text-entry overlay is active (navigator,
/// pickers) so the user can still type a `y`/`n` there.
fn handle_approval_key(
    key: crossterm::event::KeyEvent,
    state: &mut crate::state::AppState,
) -> bool {
    use crossterm::event::{KeyCode, KeyModifiers};

    if state.approval.is_none() {
        return false;
    }
    if state.text_entry_modal_open() || state.typing_in_chat() {
        // The key is text, not an answer, and not the second press of one.
        state.withdraw_always_offer();
        return false;
    }

    match (key.code, key.modifiers) {
        (KeyCode::Char('y'), KeyModifiers::NONE) => {
            handle_action(crate::keymap::Action::Approve, state);
            true
        }
        (KeyCode::Char('a'), KeyModifiers::NONE) => {
            handle_action(crate::keymap::Action::ApproveAlways, state);
            true
        }
        (KeyCode::Char('n'), KeyModifiers::NONE) => {
            handle_action(crate::keymap::Action::Reject, state);
            true
        }
        _ => {
            // Any other key takes back the offer a first `a` made: the `a`
            // was the start of a word, and its next letter is typed.
            state.withdraw_always_offer();
            false
        }
    }
}

/// What a session is asked and shown when it starts: whether to trust a new
/// folder, and the tour on the very first run. Both write to the user's
/// files and both are drawn only by the terminal, so only a surface that
/// may save answers (SPEC R-GUI.9) and draws these (SPEC R-UI.4) gets them.
pub(crate) fn greet_a_new_session(state: &mut crate::state::AppState) {
    if state.caps.asks_in_terminal_views() {
        offer_folder_trust(state);
        maybe_show_intro_on_first_run(state);
    }
}

/// Raise the one-time "trust this folder?" question (SPEC R-PERM.1.3) when the
/// workspace is new to ahma. Not offered for a folder that is already trusted,
/// or for one too broad ever to trust (home, a root — see
/// [`ahma_core::approvals::trust_allowed`]); there the per-tool questions stay.
pub(crate) fn offer_folder_trust(state: &mut crate::state::AppState) {
    let workspace = std::path::Path::new(&state.workspace);
    if state.workspace.is_empty()
        || ahma_core::approvals::is_workspace_trusted(workspace)
        || !ahma_core::approvals::trust_allowed(
            workspace,
            ahma_common::config::ahma_home_dir().as_deref(),
        )
    {
        return;
    }
    state.trust_prompt = Some(state.workspace.clone());
}

/// Keys for the trust question. **Enter-safe** like every gate: only `y`
/// trusts; `n`, Enter and Esc keep asking per tool.
fn handle_trust_key(key: crossterm::event::KeyEvent, state: &mut crate::state::AppState) -> bool {
    use crate::state::{LogEntry, LogLevel};
    use crossterm::event::{KeyCode, KeyModifiers};

    if state.trust_prompt.is_none() || state.text_entry_modal_open() || state.typing_in_chat() {
        return false;
    }
    let trust = match (key.code, key.modifiers) {
        (KeyCode::Char('y'), KeyModifiers::NONE) => true,
        (KeyCode::Char('n'), KeyModifiers::NONE) | (KeyCode::Esc, _) | (KeyCode::Enter, _) => false,
        _ => return false,
    };
    let Some(folder) = state.trust_prompt.take() else {
        return false;
    };
    let (level, message) = if !trust {
        (
            LogLevel::Info,
            format!("Not trusting {folder}: ahma will ask before each tool that changes things"),
        )
    } else {
        let surface = ahma_common::approver::ApproverSurface::from(state.surface);
        match ahma_core::approvals::trust_workspace_from(std::path::Path::new(&folder), &surface) {
            Ok(()) => (
                LogLevel::Info,
                format!(
                    "Trusted {folder}: tools run here without asking. Anything outside it, \
                     network access and settings changes still ask. \
                     Undo: ahma permissions revoke tool '*' --workspace {folder}"
                ),
            ),
            Err(e) => (LogLevel::Warn, format!("Could not trust {folder}: {e}")),
        }
    };
    refresh_tool_marks(state);
    set_footer_hint(state, message.clone());
    state.push_log(LogEntry {
        timestamp: ahma_common::timestamp::local_now(),
        level,
        message,
    });
    true
}

/// Keys for the scope-grant modal. Three-valued and **Enter-safe**: Enter / Esc /
/// `n` deny (the default), `r` grants read-only, `y` grants read+write. Widening
/// always requires an explicit non-default key (SPEC R5.3.1).
fn handle_scope_grant_key(
    key: crossterm::event::KeyEvent,
    state: &mut crate::state::AppState,
) -> bool {
    use ahma_common::scope_grant::GrantDecision;
    use crossterm::event::{KeyCode, KeyModifiers};

    if !is_scope_grant_key_target(state) {
        return false;
    }

    // Scroll keys move the question's body; the answers stay put (SPEC
    // R-PERM.3.10).
    if scroll_grant_body(key, state) {
        return true;
    }
    // The keys are the ones the shared prompt body advertises (SPEC R-PERM.3.4);
    // lower-case is this session, upper-case is always, `o`/`w` once, `l`/`L`
    // 24 hours, `?` detail.
    if let (KeyCode::Char('?'), _) = (key.code, key.modifiers) {
        toggle_scope_grant_detail(state);
        return true;
    }
    match (key.code, key.modifiers) {
        (KeyCode::Char('n'), KeyModifiers::NONE) | (KeyCode::Esc, _) | (KeyCode::Enter, _) => {
            resolve_scope_grant(state, GrantDecision::Deny);
            true
        }
        (KeyCode::Char(c), m) if m == KeyModifiers::NONE || m == KeyModifiers::SHIFT => {
            try_select_scope_grant_option(c, state)
        }
        _ => false,
    }
}

fn is_scope_grant_key_target(state: &crate::state::AppState) -> bool {
    state.scope_grant.is_some() && !state.text_entry_modal_open() && !state.typing_in_chat()
}

pub(crate) fn toggle_scope_grant_detail(state: &mut crate::state::AppState) {
    if let Some(gate) = state.scope_grant.as_mut() {
        gate.show_detail = !gate.show_detail;
        gate.scroll = 0;
        gate.reveal_save_line = false;
        // The settings section goes back to what every surface shows: a
        // saving key pressed before this starts over.
        gate.save_line_for = None;
        // A different body: nothing on it has been seen yet.
        gate.view.set(crate::state::GateView::default());
    }
}

fn try_select_scope_grant_option(c: char, state: &mut crate::state::AppState) -> bool {
    // `s` stays an alias of `y` (read-write, this session) for the
    // fingers that learned it.
    let key = if c == 's' { 'y' } else { c };
    // Only the keys this question offers: the `--tmp` question has no
    // `always` or 24-hour answer (GrantReason::offers_saved_tiers).
    let Some((id, reason)) = state
        .scope_grant
        .as_ref()
        .map(|g| (g.decision_id.clone(), g.request.reason))
    else {
        return false;
    };
    let Some(option) = ahma_common::grant_prompt::options_for(reason)
        .into_iter()
        .find(|o| o.key == key)
    else {
        return false;
    };
    // The rules for taking an answer are the controller's, shared with every
    // other surface (SPEC R-GUI.6). Whatever it decided, the key was consumed:
    // typed ahead, or the first press of a saving key, is not text for
    // anything else.
    let _ = crate::controller::answer_scope_grant(state, &id, option.value);
    true
}

/// Bring the settings row the saving answer `decision` writes into view (SPEC
/// R-PERM.3.5). The section shows that answer's own row from here on, so a
/// second press saves what was read, and only a second press of the same
/// answer does.
pub(crate) fn reveal_scope_grant_save_line(
    state: &mut crate::state::AppState,
    decision: ahma_common::scope_grant::GrantDecision,
) {
    let already_shown = state.scope_grant.as_mut().is_some_and(|gate| {
        let same = gate.save_line_for == Some(decision);
        let shown = same && gate.show_detail && gate.reveal_save_line;
        if !same {
            gate.save_line_for = Some(decision);
            // The section now holds another answer's row: whatever a frame
            // showed before was not this one.
            let view = gate.view.get();
            gate.view.set(crate::state::GateView {
                save_line_visible: false,
                ..view
            });
        }
        gate.show_detail = true;
        gate.reveal_save_line = true;
        shown
    });
    if already_shown {
        set_footer_hint(
            state,
            "The settings line this answer writes does not fit on screen: \
             enlarge the terminal to save it, or answer for this session",
        );
    }
}

/// Scroll the open grant question's body if `key` is a scroll key (SPEC
/// R-PERM.3.10): the scope question first, as its answer keys are, then the web
/// one. `false` for any other key.
fn scroll_grant_body(key: crossterm::event::KeyEvent, state: &mut crate::state::AppState) -> bool {
    if let Some(gate) = state.scope_grant.as_mut() {
        let moved = scroll_gate(key, &mut gate.scroll, &gate.view);
        if moved {
            gate.reveal_save_line = false;
        }
        return moved;
    }
    if let Some(gate) = state.web_approval.as_mut() {
        return scroll_gate(key, &mut gate.scroll, &gate.view);
    }
    if let Some(gate) = state.link_ask.as_mut() {
        return scroll_gate(key, &mut gate.scroll, &gate.view);
    }
    false
}

/// Move a grant question's body for a scroll key, from what the last frame
/// showed. None of these keys answers a question: the answers are
/// `n o w r y s l L R Y ?` (scope), `n o s a` (web) and `n s a r *` (link),
/// and these are the
/// work view's own scroll keys (`↑↓ j k`, `PgUp PgDn`, `g G`, Home, End).
fn scroll_gate(
    key: crossterm::event::KeyEvent,
    scroll: &mut usize,
    view: &std::cell::Cell<crate::state::GateView>,
) -> bool {
    use crossterm::event::{KeyCode, KeyModifiers};
    let v = view.get();
    let plain = key.modifiers == KeyModifiers::NONE;
    let page = v.page.max(1);
    let to = match key.code {
        KeyCode::Up => v.scroll.saturating_sub(1),
        KeyCode::Char('k') if plain => v.scroll.saturating_sub(1),
        KeyCode::Down => v.scroll + 1,
        KeyCode::Char('j') if plain => v.scroll + 1,
        KeyCode::PageUp => v.scroll.saturating_sub(page),
        KeyCode::PageDown => v.scroll + page,
        KeyCode::Home => 0,
        KeyCode::Char('g') if plain => 0,
        KeyCode::End | KeyCode::Char('G') => v.max_scroll,
        _ => return false,
    }
    .min(v.max_scroll);
    *scroll = to;
    // What is on screen changes: nothing on it counts as seen until drawn.
    view.set(crate::state::GateView {
        scroll: to,
        save_line_visible: false,
        ..v
    });
    true
}

/// The next waiting question, if any, takes the screen (SPEC R-PERM.3.5). It is unread from
/// this moment however long it waited, so its arming delay starts now: a key
/// typed for the question that just left must not answer this one.
fn show_next_scope_grant(state: &mut crate::state::AppState) {
    let wait = state.caps.wait_for_presentation;
    state.scope_grant = state.scope_grant_queue.pop_front().map(|mut gate| {
        gate.restart_arming(wait);
        gate
    });
    state.approval_uncovered();
}

/// Bring the terminal-hook questions in the grant queue in line with the
/// records (SPEC R-PERM.10(e)): a new one waits its turn like any other grant
/// question (R-PERM.3.5), and one no longer waiting — asked in the harness
/// dialog, covered by a grant, answered in another TUI, or its harness gone —
/// is withdrawn wherever it is, as the hub withdraws a question (R5.3.3).
pub(crate) fn sync_harness_asks(
    state: &mut crate::state::AppState,
    pending: Vec<crate::harness_asks::HarnessAsk>,
) {
    let ids: std::collections::HashSet<String> = pending
        .iter()
        .map(crate::harness_asks::HarnessAsk::decision_id)
        .collect();
    let withdrawn =
        |g: &crate::state::ScopeGrantGate| g.harness.is_some() && !ids.contains(&g.decision_id);
    state.scope_grant_queue.retain(|g| !withdrawn(g));
    if state.scope_grant.as_ref().is_some_and(withdrawn) {
        show_next_scope_grant(state);
    }
    for ask in pending {
        let id = ask.decision_id();
        let known = state
            .scope_grant
            .iter()
            .chain(state.scope_grant_queue.iter())
            .any(|g| g.decision_id == id);
        if known {
            continue;
        }
        let mut gate = crate::state::ScopeGrantGate::from_harness_ask(ask);
        gate.restart_arming(state.caps.wait_for_presentation);
        let request = gate.request.clone();
        if state.scope_grant.is_none() {
            state.scope_grant = Some(gate);
        } else {
            state.scope_grant_queue.push_back(gate);
        }
        spawn_grant_advisor(state, request);
    }
}

/// Bring the link questions in line with the records (SPEC R-LINK.6), as
/// [`sync_harness_asks`] does for folders: a new one waits its turn, and one no
/// longer waiting — asked in the harness dialog, covered by a grant, answered
/// in another TUI, or its harness gone — is withdrawn wherever it is.
pub(crate) fn sync_harness_link_asks(
    state: &mut crate::state::AppState,
    pending: Vec<crate::harness_asks::HarnessLinkAsk>,
) {
    let ids: std::collections::HashSet<String> = pending
        .iter()
        .map(crate::harness_asks::HarnessLinkAsk::decision_id)
        .collect();
    state
        .link_ask_queue
        .retain(|g| ids.contains(&g.decision_id));
    if state
        .link_ask
        .as_ref()
        .is_some_and(|g| !ids.contains(&g.decision_id))
    {
        show_next_link_ask(state);
    }
    for ask in pending {
        let id = ask.decision_id();
        let known = state
            .link_ask
            .iter()
            .chain(state.link_ask_queue.iter())
            .any(|g| g.decision_id == id);
        if known {
            continue;
        }
        let mut gate = crate::state::LinkAskGate::from_ask(ask);
        gate.restart_arming(state.caps.wait_for_presentation);
        if state.link_ask.is_none() {
            state.link_ask = Some(gate);
        } else {
            state.link_ask_queue.push_back(gate);
        }
    }
}

/// The next waiting link question, if any, takes the screen, unread from this
/// moment (SPEC R-PERM.3.5).
fn show_next_link_ask(state: &mut crate::state::AppState) {
    let wait = state.caps.wait_for_presentation;
    state.link_ask = state.link_ask_queue.pop_front().map(|mut gate| {
        gate.restart_arming(wait);
        gate
    });
    state.approval_uncovered();
}

/// Apply `choice` to the open link question and log what it did: nothing
/// waits on a hooked command, so the TUI writes the answer itself and settles
/// the refusal so the harness dialog does not ask it too (SPEC R-LINK.6,
/// R-PERM.3.8). The next one takes the screen.
pub(crate) fn resolve_link_ask(
    state: &mut crate::state::AppState,
    choice: ahma_mcp::links::policy::LinkChoice,
) {
    use crate::state::{LogEntry, LogLevel};
    let Some(gate) = state.link_ask.take() else {
        return;
    };
    show_next_link_ask(state);
    let surface = ahma_common::approver::ApproverSurface::from(state.surface);
    let (level, message) = match crate::harness_asks::answer_link(&gate.ask, choice, &surface) {
        Ok(line) if choice == ahma_mcp::links::policy::LinkChoice::Deny => (LogLevel::Warn, line),
        Ok(line) => (LogLevel::Info, line),
        Err(e) => (
            LogLevel::Warn,
            format!(
                "Could not apply the answer for {}: {e:#}",
                gate.ask.refusal.host
            ),
        ),
    };
    state.push_log(LogEntry {
        timestamp: ahma_common::timestamp::local_now(),
        level,
        message,
    });
}

/// Keys for the open link question (SPEC R-LINK.6), from
/// [`crate::state::LINK_ASK_KEYS`]: `n`, Enter and Esc deny; `s` this site for
/// this session; `r` always for this site in this repo only, `a` in all repos,
/// `d` this site's domain and its subdomains in this repo only, `*` any site in
/// this repo only — each only where the question offers it.
/// The rules for taking an answer are the controller's.
fn handle_link_ask_key(
    key: crossterm::event::KeyEvent,
    state: &mut crate::state::AppState,
) -> bool {
    use ahma_mcp::links::policy::LinkChoice;
    use crossterm::event::{KeyCode, KeyModifiers};

    if state.link_ask.is_none() || state.text_entry_modal_open() || state.typing_in_chat() {
        return false;
    }
    if scroll_grant_body(key, state) {
        return true;
    }
    let Some(id) = state.link_ask.as_ref().map(|g| g.decision_id.clone()) else {
        return false;
    };
    // `*` is typed with Shift on most layouts.
    let plain = matches!(key.modifiers, KeyModifiers::NONE | KeyModifiers::SHIFT);
    let choice = match key.code {
        KeyCode::Esc | KeyCode::Enter => LinkChoice::Deny,
        KeyCode::Char(c) if plain => {
            match crate::state::LINK_ASK_KEYS.iter().find(|(k, _)| *k == c) {
                Some((_, choice)) => *choice,
                None => return false,
            }
        }
        _ => return false,
    };
    let _ = crate::controller::answer_link_ask(state, &id, choice);
    true
}

/// Take out of the grant questions every copy that `decision`, given to
/// `answered`, also settles (SPEC R-PERM.3.8), and return their ids so the
/// same answer is sent for each. The hub settles them too once the owning
/// instance reports its answer; sending them from here as well means an
/// instance too old to report it does not leave copies waiting. A
/// terminal-hook question stays: the TUI applies its answer itself.
fn take_settled_copies(
    state: &mut crate::state::AppState,
    answered: &ahma_common::scope_grant::ScopeGrantRequest,
    decision: ahma_common::scope_grant::GrantDecision,
) -> Vec<String> {
    let settles = |g: &crate::state::ScopeGrantGate| {
        g.harness.is_none()
            && ahma_common::scope_grant::answer_settles(answered, decision, &g.request)
    };
    let mut settled = Vec::new();
    if state.scope_grant.as_ref().is_some_and(settles) {
        settled.extend(state.scope_grant.take().map(|g| g.decision_id));
    }
    state.scope_grant_queue.retain(|g| {
        if settles(g) {
            settled.push(g.decision_id.clone());
            false
        } else {
            true
        }
    });
    if state.scope_grant.is_none() {
        show_next_scope_grant(state);
    }
    settled
}

/// Resolve the pending scope-grant prompt: send the decision to the hub, where
/// the owning instance applies it to its live session (and writes it at the
/// `always` tier, bound to that session's workspace), and log it.
pub(crate) fn resolve_scope_grant(
    state: &mut crate::state::AppState,
    decision: ahma_common::scope_grant::GrantDecision,
) {
    use crate::state::{LogEntry, LogLevel};
    use ahma_common::scope_grant::GrantDecision;

    let Some(gate) = state.scope_grant.take() else {
        return;
    };
    show_next_scope_grant(state);

    // A question read from the terminal-hook records has no instance behind
    // it: the TUI applies the answer itself (SPEC R-PERM.10(e)).
    if let Some(ask) = &gate.harness {
        let surface = ahma_common::approver::ApproverSurface::from(state.surface);
        let (level, message) = match crate::harness_asks::answer(ask, decision, &surface) {
            Ok(line) => (
                if decision.within_offer(gate.reason) == GrantDecision::Deny {
                    LogLevel::Warn
                } else {
                    LogLevel::Info
                },
                line,
            ),
            Err(e) => (
                LogLevel::Warn,
                format!("Could not apply the answer for {}: {e:#}", gate.path),
            ),
        };
        state.push_log(LogEntry {
            timestamp: ahma_common::timestamp::local_now(),
            level,
            message,
        });
        return;
    }

    let advice_line = gate.advice.as_ref().map(|a| a.line());
    let advice_followed = gate.advice.as_ref().map(|a| a.matches(decision));
    for copy in take_settled_copies(state, &gate.request, decision) {
        send_incoming(ahma_common::hub::ClientMsg::SubmitScopeGrant {
            decision_id: copy,
            decision,
            target_instance_id: None,
            advice: None,
            advice_followed: None,
            surface: state.surface.on_wire(),
        });
    }
    send_incoming(ahma_common::hub::ClientMsg::SubmitScopeGrant {
        decision_id: gate.decision_id,
        decision,
        target_instance_id: None,
        advice: advice_line,
        advice_followed,
        surface: state.surface.on_wire(),
    });

    let (level, message) = match decision {
        GrantDecision::Deny => (
            LogLevel::Warn,
            format!("Denied sandbox access to {}", gate.path),
        ),
        GrantDecision::GrantRo => (
            LogLevel::Info,
            format!(
                "Granted read-only access to {} for this workspace — applied now and saved \
                 to ~/.ahma/settings.toml",
                gate.path
            ),
        ),
        GrantDecision::GrantRw => (
            LogLevel::Info,
            format!(
                "Granted read+write access to {} for this workspace — applied now and saved \
                 to ~/.ahma/settings.toml",
                gate.path
            ),
        ),
        GrantDecision::GrantRoSession => (
            LogLevel::Info,
            format!(
                "Granted read-only access to {} for this session only (not saved)",
                gate.path
            ),
        ),
        GrantDecision::GrantRwSession => (
            LogLevel::Info,
            format!(
                "Granted read+write access to {} for this session only (not saved)",
                gate.path
            ),
        ),
        GrantDecision::GrantRoLease => (
            LogLevel::Info,
            format!(
                "Granted read-only access to {} for 24 hours — applied now, saved, and ends on \
                 its own (`ahma sandbox renew` extends it)",
                gate.path
            ),
        ),
        GrantDecision::GrantRwLease => (
            LogLevel::Info,
            format!(
                "Granted read+write access to {} for 24 hours — applied now, saved, and ends on \
                 its own (`ahma sandbox renew` extends it)",
                gate.path
            ),
        ),
        GrantDecision::GrantRoOnce => (
            LogLevel::Info,
            format!(
                "Granted read-only access to {} for the next command only",
                gate.path
            ),
        ),
        GrantDecision::GrantRwOnce => (
            LogLevel::Info,
            format!(
                "Granted read+write access to {} for the next command only",
                gate.path
            ),
        ),
    };
    state.push_log(LogEntry {
        timestamp: ahma_common::timestamp::local_now(),
        level,
        message,
    });
}

fn handle_web_approval_key(
    key: crossterm::event::KeyEvent,
    state: &mut crate::state::AppState,
) -> bool {
    use crossterm::event::{KeyCode, KeyModifiers};

    if state.web_approval.is_none() || state.text_entry_modal_open() || state.typing_in_chat() {
        return false;
    }

    if scroll_grant_body(key, state) {
        return true;
    }
    // The rules for taking an answer — read first (SPEC R-PERM.3.5), `always`
    // saved only on a second step, what this session may do — are the
    // controller's, shared with every other surface. A key it did not take is
    // still consumed, so it lands nowhere else.
    let Some(id) = state.web_approval.as_ref().map(|g| g.decision_id.clone()) else {
        return false;
    };
    // SPEC R-WEB.5 defines three tiers: `AllowOnce` once existed in the decision
    // enum with no key to produce it, so "I'm not sure yet" had no answer short
    // of allowing the whole session.
    let answer = match (key.code, key.modifiers) {
        (KeyCode::Char('a'), KeyModifiers::NONE) => crate::controller::WebAnswer::Always,
        (KeyCode::Char('s'), KeyModifiers::NONE) => crate::controller::WebAnswer::Session,
        (KeyCode::Char('o'), KeyModifiers::NONE) => crate::controller::WebAnswer::Once,
        (KeyCode::Char('n'), KeyModifiers::NONE) | (KeyCode::Esc, _) | (KeyCode::Enter, _) => {
            crate::controller::WebAnswer::Deny
        }
        _ => return false,
    };
    let _ = crate::controller::answer_web_approval(state, &id, answer);
    true
}

/// Resolve the pending web-approval prompt: send the decision to the hub (which
/// applies it to the live session and, for `always`, persists it) and log it. The
/// request that raised the prompt was already denied, so the user retries it.
/// The next waiting web-egress question takes the screen, unread from this
/// moment (SPEC R-PERM.3.5).
fn show_next_web_approval(state: &mut crate::state::AppState) {
    let wait = state.caps.wait_for_presentation;
    state.web_approval = state.web_approval_queue.pop_front().map(|mut gate| {
        gate.restart_arming(wait);
        gate
    });
    state.approval_uncovered();
}

pub(crate) fn resolve_web_approval(
    state: &mut crate::state::AppState,
    decision: ahma_common::web_approval::WebApprovalDecision,
) {
    use crate::state::{LogEntry, LogLevel};
    use ahma_common::web_approval::WebApprovalDecision;

    let Some(gate) = state.web_approval.take() else {
        return;
    };
    show_next_web_approval(state);

    send_incoming(ahma_common::hub::ClientMsg::SubmitWebApproval {
        decision_id: gate.decision_id,
        decision,
        target_instance_id: None,
        surface: state.surface.on_wire(),
    });

    let (level, message) = match decision {
        WebApprovalDecision::Deny => (
            LogLevel::Warn,
            format!("Denied web access to {}", gate.domain),
        ),
        WebApprovalDecision::AllowOnce => (
            LogLevel::Info,
            format!("Allowed web access to {} for this request", gate.domain),
        ),
        WebApprovalDecision::AllowSession => (
            LogLevel::Info,
            format!(
                "Allowed web access to {} for this session — retry the request",
                gate.domain
            ),
        ),
        WebApprovalDecision::AllowAlways => (
            LogLevel::Info,
            format!(
                "Allowed web access to {} and saved it to ~/.ahma/settings.toml — retry the request",
                gate.domain
            ),
        ),
    };
    state.push_log(LogEntry {
        timestamp: ahma_common::timestamp::local_now(),
        level,
        message,
    });
}

fn handle_chat_input_key(
    key: crossterm::event::KeyEvent,
    state: &mut crate::state::AppState,
) -> bool {
    use crate::state::Focus;
    use crossterm::event::{KeyCode, KeyModifiers};

    if state.focus != Focus::Chat || state.text_entry_modal_open() || state.full_screen_view_open()
    {
        return false;
    }

    // The box takes text (SPEC R24.15.10): a character typed with AltGr
    // reaches the arms below, and the text widget, as that character.
    let key = crate::keymap::as_typed(key);
    match (key.code, key.modifiers) {
        (KeyCode::Char('t'), KeyModifiers::CONTROL) => {
            if state.chat_input_is_empty() {
                state.chat_input.insert_str("/run ");
                let tools: Vec<String> = state.tools_list.iter().map(|t| t.name.clone()).collect();
                let skills = skill_nav_commands(state);
                let mut nav = crate::state::CommandNavigator::opened(&tools, skills);
                nav.input = "run ".to_string();
                nav.refresh_completions(&tools);
                state.modal = crate::state::ModalState::Navigator(nav);
            }
            true
        }
        // Recall earlier input from the first line, later from the last;
        // anywhere else the arrows move the cursor.
        (KeyCode::Up, KeyModifiers::NONE)
            if state.chat_input.cursor().0 == 0 && state.recall_previous_input() =>
        {
            true
        }
        (KeyCode::Down, KeyModifiers::NONE)
            if state.chat_input.cursor().0 + 1 >= state.chat_input.lines().len()
                && state.recall_next_input() =>
        {
            true
        }
        (KeyCode::Tab, KeyModifiers::NONE) => {
            handle_action(crate::keymap::Action::Tab, state);
            true
        }
        (KeyCode::BackTab, _) => {
            handle_action(crate::keymap::Action::BackTab, state);
            true
        }
        (KeyCode::Enter, KeyModifiers::NONE) => {
            handle_action(crate::keymap::Action::InputSubmit, state);
            true
        }
        // Shift+Enter inserts a newline instead of submitting (requires the
        // terminal's keyboard-enhancement support enabled at startup).
        (KeyCode::Enter, KeyModifiers::SHIFT) => {
            state.chat_input.insert_newline();
            true
        }
        (KeyCode::Esc, _) => {
            if !state.chat_input_is_empty() {
                state.clear_chat_input();
            } else if !cancel_turn(state) {
                state.focus = crate::state::Focus::Work;
            }
            true
        }
        // `?` on an empty input opens help, the same way `/` opens the
        // navigator. Without this the help overlay was unreachable from the
        // default screen state: both sub-windows default closed, so focus is
        // Chat and the global `?` binding never fires — pressing `?` just
        // typed a literal question mark while the help overlay's own first
        // line claimed "? Toggle this help".
        (KeyCode::Char('?'), KeyModifiers::NONE | KeyModifiers::SHIFT)
            if state.chat_input_is_empty() =>
        {
            state.modal = crate::state::ModalState::Help;
            true
        }
        (KeyCode::Char('/'), KeyModifiers::NONE) if state.chat_input_is_empty() => {
            open_navigator(state);
            true
        }
        // `@` where a word starts names a file (SPEC R24.17.2). Anywhere
        // else, as in `bob@example.com`, it is a character.
        (KeyCode::Char('@'), KeyModifiers::NONE | KeyModifiers::SHIFT)
            if mention_opens_here(state) =>
        {
            let ask = open_mention_picker(state);
            send_mention_ask(state, ask);
            true
        }
        _ => state.chat_input.input(textarea_input_from_key_event(key)),
    }
}

fn textarea_input_from_key_event(key: crossterm::event::KeyEvent) -> tui_textarea::Input {
    use crossterm::event::{KeyCode, KeyModifiers};

    let mapped_key = match key.code {
        KeyCode::Backspace => tui_textarea::Key::Backspace,
        KeyCode::Enter => tui_textarea::Key::Enter,
        KeyCode::Left => tui_textarea::Key::Left,
        KeyCode::Right => tui_textarea::Key::Right,
        KeyCode::Up => tui_textarea::Key::Up,
        KeyCode::Down => tui_textarea::Key::Down,
        KeyCode::Tab => tui_textarea::Key::Tab,
        KeyCode::Delete => tui_textarea::Key::Delete,
        KeyCode::Home => tui_textarea::Key::Home,
        KeyCode::End => tui_textarea::Key::End,
        KeyCode::PageUp => tui_textarea::Key::PageUp,
        KeyCode::PageDown => tui_textarea::Key::PageDown,
        KeyCode::Esc => tui_textarea::Key::Esc,
        KeyCode::F(value) => tui_textarea::Key::F(value),
        KeyCode::Char(c) => tui_textarea::Key::Char(c),
        _ => tui_textarea::Key::Null,
    };

    tui_textarea::Input {
        key: mapped_key,
        ctrl: key.modifiers.contains(KeyModifiers::CONTROL),
        alt: key.modifiers.contains(KeyModifiers::ALT),
        shift: key.modifiers.contains(KeyModifiers::SHIFT),
    }
}

fn handle_window_nav_commands(cmd: &str, state: &mut crate::state::AppState) -> bool {
    if cmd == "/exit" || cmd == "/quit" || cmd == "/q" {
        request_quit(state);
        return true;
    }
    if let Some(num_str) = cmd.strip_prefix("/x")
        && let Ok(id) = num_str.parse::<usize>()
    {
        close_window_by_id(id, state);
        return true;
    }
    if let Some(num_str) = cmd.strip_prefix('/')
        && let Ok(id) = num_str.parse::<usize>()
        && let Some(w) = state.windows.iter_mut().find(|w| w.id == id)
    {
        w.visible = true;
        w.collapsed = false;
        return true;
    }
    false
}

/// What to say about a command this session does not run (SPEC R-GUI.9). It is
/// called only after `allows_command` refused, and decides nothing: a command
/// with a reason written for it gets that reason, a skill (on a surface that
/// runs none) is called a skill, and anything else is a command ahma does not
/// know. Telling a
/// typo or a read-only command that it "changes ahma itself" was false, and
/// taught the human nothing about what to do next.
fn refused_command_message(cmd: &str, state: &crate::state::AppState) -> String {
    let (head, rest) = split_first_token(cmd);
    let (first_arg, _) = split_first_token(rest);
    if let Some(refusal) = state.caps.refusal(cmd) {
        let named = if refusal.first_args.is_empty() {
            head.to_string()
        } else {
            format!("{head} {first_arg}")
        };
        return format!("`{named}` is not available here: {}", refusal.why);
    }
    // A command this session runs in another form (`/doctor`, not `/doctor
    // fix`), with no words written for this one.
    if state.caps.allows_command(head) {
        return format!(
            "`{head} {first_arg}` is not available here. Run it in `ahma tui`; `{head}` \
             without it runs here."
        );
    }
    // A skill's name reaches here only where skills do not run: where they
    // do, the bare name has already run it.
    let name = head.trim_start_matches('/');
    if !state.caps.runs_bare_skill_names() {
        return if find_user_skill(state, name).is_some() {
            format!(
                "`/{name}` is an Agent Skill, and this surface does not run skills. Run it \
                 in `ahma tui`."
            )
        } else {
            format!("Unknown command `{head}`. Use /help for the built-in commands.")
        };
    }
    format!(
        "Unknown command `{head}`. Use /help for the built-in commands or /skills for the \
         Agent Skills you can run with `/<name>`."
    )
}

/// Dispatch a `/command` string from the navigator.
pub(crate) fn dispatch_nav_command(cmd: &str, state: &mut crate::state::AppState) {
    let before = state.chat.end_id();
    run_nav_command(cmd, state);
    show_what_was_said(state, before);
}

fn run_nav_command(cmd: &str, state: &mut crate::state::AppState) {
    let cmd = cmd.trim();
    if !state.caps.allows_command(cmd) {
        // What a restricted session has not decided is not a command there.
        // It may be an Agent Skill, which runs by its bare name wherever
        // `/skill <name>` runs (SPEC R-GUI.9). Only the skill runner is
        // reached, never a handler below: the allow-list decides commands.
        let (head, rest) = split_first_token(cmd);
        if !state.caps.decides(head)
            && state.caps.runs_bare_skill_names()
            && handle_implicit_skill_command(head.trim_start_matches('/'), rest, cmd, state)
        {
            return;
        }
        let said = refused_command_message(cmd, state);
        push_assistant_message(state, said);
        return;
    }
    if handle_window_nav_commands(cmd, state)
        || handle_basic_nav_command(cmd, state)
        || handle_mcp_nav_command(cmd, state)
        || handle_minimize_nav_command(cmd, state)
        || handle_agent_nav_command(cmd, state)
        || handle_export_nav_command(cmd, state)
        || handle_settings_nav_command(cmd, state)
        || handle_doctor_nav_command(cmd, state)
        || handle_setup_nav_command(cmd, state)
        || handle_tools_nav_command(cmd, state)
        || handle_approval_nav_command(cmd, state)
        || handle_provider_admin_command(cmd, state)
        || handle_picker_nav_command(cmd, state)
        || handle_run_nav_command(cmd, state)
        || handle_log_view_nav_command(cmd, state)
        || handle_log_file_nav_command(cmd, state)
        || handle_files_nav_command(cmd, state)
        || handle_work_nav_command(cmd, state)
        || handle_analyze_nav_command(cmd, state)
        || handle_skills_nav_command(cmd, state)
    {
        return;
    }

    push_assistant_message(
        state,
        format!(
            "Unknown command `{cmd}`. Use /help for the built-in commands or /skills for the Agent Skills you can invoke with /<name>."
        ),
    );
}

/// `/skills` (and bare `/skill`) lists discovered Agent Skills; `/skill <name>
/// [args]` or plain `/<name> [args]` invokes one (SPEC R-SK8). Runs after
/// every built-in handler so built-in commands always shadow same-named
/// skills.
fn handle_skills_nav_command(cmd: &str, state: &mut crate::state::AppState) -> bool {
    let (head, rest) = split_first_token(cmd.trim_start_matches('/'));

    match head {
        "skills" => {
            list_skills(state);
            true
        }
        "skill" => {
            handle_explicit_skill_command(rest, cmd, state);
            true
        }
        name => handle_implicit_skill_command(name, rest, cmd, state),
    }
}

/// `/skill [name] [args]`: a missing skill is reported, not treated as an
/// unknown command. Split out of `handle_skills_nav_command` so that arm
/// reads as one call.
fn handle_explicit_skill_command(rest: &str, cmd: &str, state: &mut crate::state::AppState) {
    let (name, args) = split_first_token(rest);
    if name.is_empty() {
        list_skills(state);
    } else if let Some(skill) = find_user_skill(state, name) {
        invoke_skill(state, &skill, args, cmd);
    } else {
        push_assistant_message(
            state,
            format!("No Agent Skill named `{name}`. Use /skills to list what is available."),
        );
    }
}

/// Implicit form `/<name> [args]`: only names that are valid per the Agent
/// Skills spec and actually resolve to a skill are consumed; everything else
/// falls through to the unknown-command message (`false`). Split out of
/// `handle_skills_nav_command` so that arm reads as one call.
fn handle_implicit_skill_command(
    name: &str,
    rest: &str,
    cmd: &str,
    state: &mut crate::state::AppState,
) -> bool {
    if ahma_common::skills::validate_name(name).is_err() {
        return false;
    }
    let workspace = std::path::Path::new(&state.workspace);
    let set = ahma_common::skills::discover_skills(workspace);
    if let Some(err) = set.invalid.iter().find(|e| {
        e.path
            .parent()
            .and_then(|p| p.file_name())
            .is_some_and(|n| n == name)
    }) {
        push_assistant_message(
            state,
            format!("Skill `{name}` could not be loaded: {}", err.reason),
        );
        return true;
    }
    let Some(skill) = find_user_skill(state, name) else {
        return false;
    };
    invoke_skill(state, &skill, rest, cmd);
    true
}

/// Split `s` into its first whitespace-delimited token and the trimmed rest.
fn split_first_token(s: &str) -> (&str, &str) {
    let s = s.trim();
    match s.split_once(char::is_whitespace) {
        Some((head, rest)) => (head, rest.trim()),
        None => (s, ""),
    }
}

/// Look up a user-invocable skill by name from the standard discovery roots.
fn find_user_skill(
    state: &crate::state::AppState,
    name: &str,
) -> Option<ahma_common::skills::Skill> {
    ahma_common::skills::discover_skills(std::path::Path::new(&state.workspace))
        .get(name)
        .filter(|s| s.user_invocable)
        .cloned()
}

/// Read what the saved answers and team policy say about each tool the session
/// has, for this folder: what a surface marks without reading the ledger
/// itself (SPEC R-GUI.13).
///
/// A blocking read of the settings file, like "Trust this folder?". Called
/// when the session starts, when it learns its tools, when it sends a message
/// (another session may have saved an answer since), and when an answer is
/// saved or forgotten here. The marks are a picture: a call is decided when
/// it is made, by the rule these are read with.
pub(crate) fn refresh_tool_marks(state: &mut crate::state::AppState) {
    use crate::state::ToolMark;
    use ahma_common::policy::Decision;
    use ahma_core::agent::{SAVED_TOOL_APPROVAL, standing_tool_decision};

    state.tool_marks.clear();
    if state.workspace.is_empty() {
        return;
    }
    let workspace = std::path::PathBuf::from(&state.workspace);
    let grants = ahma_core::approvals::WorkspaceGrants::read(&workspace);
    for tool in &state.tools_list {
        let permitted = grants.allows(&tool.name).then_some(SAVED_TOOL_APPROVAL);
        let mark = match standing_tool_decision(&tool.name, &workspace, permitted) {
            Decision::Allow { .. } => ToolMark::AlwaysAllowed,
            Decision::Deny { .. } => ToolMark::Forbidden,
            Decision::Ask => continue,
        };
        state.tool_marks.insert(tool.name.clone(), mark);
    }
}

/// Read the user-invocable Agent Skills from disk into the session's list:
/// what a surface shows without reading the disk itself (SPEC R-GUI.13).
/// Called when the session starts and wherever it lists skills.
pub(crate) fn refresh_agent_skills(state: &mut crate::state::AppState) {
    if state.workspace.is_empty() {
        state.agent_skills.clear();
        return;
    }
    let set = ahma_common::skills::discover_skills(std::path::Path::new(&state.workspace));
    remember_agent_skills(state, &set.skills);
}

fn remember_agent_skills(
    state: &mut crate::state::AppState,
    skills: &[ahma_common::skills::Skill],
) {
    state.agent_skills = skills
        .iter()
        .filter(|s| s.user_invocable)
        .map(|s| crate::state::AgentSkill {
            name: s.name.clone(),
            description: s.description.clone(),
        })
        .collect();
}

/// Post the `/skills` listing into the chat, disclosing skipped skill
/// directories rather than hiding them.
fn list_skills(state: &mut crate::state::AppState) {
    let set = ahma_common::skills::discover_skills(std::path::Path::new(&state.workspace));
    // The same read is what every surface's list of skills now shows.
    remember_agent_skills(state, &set.skills);
    let workspace = std::path::Path::new(&state.workspace);

    let mut msg = if set.skills.is_empty() {
        format_searched_roots(workspace)
    } else {
        format_discovered_skills(&set.skills, state.caps.runs_bare_skill_names())
    };
    for e in &set.invalid {
        msg.push_str(&format!("\n⚠ Skipped {}: {}", e.path.display(), e.reason));
    }

    push_assistant_message(state, msg.trim_end().to_string());
}

/// The "nothing found" body: name every directory that was searched, so an
/// empty listing is diagnosable rather than mysterious.
fn format_searched_roots(workspace: &std::path::Path) -> String {
    let mut msg = String::from("No Agent Skills found. Searched:\n");
    for root in ahma_common::skills::skill_roots(workspace) {
        msg.push_str(&format!("- {}\n", root.display()));
    }
    msg
}

/// `bare_names`: whether `/<name>` runs a skill in this session. Where it does
/// not, the listing advertises `/skill <name>`, the form that does: a listing
/// that names a line the session then refuses is worse than no listing.
fn format_discovered_skills(skills: &[ahma_common::skills::Skill], bare_names: bool) -> String {
    let (how, prefix) = if bare_names {
        ("/<name> [args]", "/")
    } else {
        ("/skill <name> [args]", "/skill ")
    };
    let mut msg = format!("Available Agent Skills — invoke with `{how}`:\n");
    for s in skills {
        let note = if s.user_invocable {
            ""
        } else {
            " (not user-invocable)"
        };
        msg.push_str(&format!(
            "- **{prefix}{}**{note} — {}\n",
            s.name, s.description
        ));
    }
    msg
}

/// Inject the skill's SKILL.md instructions as the LLM payload for this turn
/// while the pane displays the typed command (SPEC R-SK8).
fn invoke_skill(
    state: &mut crate::state::AppState,
    skill: &ahma_common::skills::Skill,
    args: &str,
    typed: &str,
) {
    let (base_url, model) = parse_llm_selection(state);
    if base_url.is_empty() {
        push_assistant_message(
            state,
            "No LLM configured. /connect connects one step by step (or /provider picks a known one).",
        );
        return;
    }

    if !state.active_skills.iter().any(|s| s.name == skill.name) {
        state.active_skills.push(skill.clone());
    }

    state.push_log(crate::state::LogEntry {
        timestamp: ahma_common::timestamp::local_now(),
        level: crate::state::LogLevel::Info,
        message: format!(
            "Skill '{}' loaded from {} ({} lines)",
            skill.name,
            skill.path.display(),
            skill.body.lines().count()
        ),
    });

    state.chat.push(crate::state::ChatEntry::User {
        text: typed.to_string(),
        payload: Some(compose_skill_prompt(skill, args)),
        started_at: Some(std::time::Instant::now()),
        duration_ms: None,
    });
    state.chat.push(crate::state::ChatEntry::Assistant {
        content: String::new(),
        streaming: true,
    });
    state.chat_scroll = 0;

    send_chat_turn(state, base_url, model);
}

/// The message the LLM receives for a skill invocation: the full SKILL.md
/// instruction body plus file path metadata and the user's arguments.
fn compose_skill_prompt(skill: &ahma_common::skills::Skill, args: &str) -> String {
    let name = &skill.name;
    let body = skill.body.trim();
    let path = skill.path.display();
    let dir = skill.root_dir().display();
    let mut prompt = format!(
        "<skill name=\"{name}\" path=\"{path}\" directory=\"{dir}\">\n{body}\n</skill>\n\nThe user invoked the \"{name}\" Agent Skill"
    );
    if args.is_empty() {
        prompt.push_str(". Follow the skill instructions above.");
    } else {
        prompt.push_str(&format!(
            " with arguments: {args}\nFollow the skill instructions above, applying them to these arguments."
        ));
    }
    prompt
}

/// `/name` navigator entries for the user-invocable Agent Skills discovered
/// from the standard roots. Opening the navigator is a moment the session
/// lists skills, so its own list is refreshed by the same read.
fn skill_nav_commands(state: &mut crate::state::AppState) -> Vec<crate::state::NavCommand> {
    refresh_agent_skills(state);
    state
        .agent_skills
        .iter()
        .map(|s| crate::state::NavCommand {
            command: format!("/{}", s.name),
            description: format!("Agent Skill — {}", s.description),
            group: crate::state::NAV_GROUP_SKILLS,
        })
        .collect()
}

/// `/minimize [on|off]` — toggle the conciseness rule appended to the system
/// prompt. With no argument it reports the current state.
/// The choice is applied live and persisted to `settings.tools.minimize_tokens`
/// so the hub agent loop (which reads settings) and the next session both
/// honour it. Default is off.
fn handle_minimize_nav_command(cmd: &str, state: &mut crate::state::AppState) -> bool {
    let Some(rest) = cmd.strip_prefix("/minimize") else {
        return false;
    };
    let arg = rest.trim();

    let desired = match arg {
        "" => {
            let status = if state.minimize_tokens { "on" } else { "off" };
            push_assistant_message(
                state,
                format!(
                    "Token minimization is **{status}**. Use `/minimize on` or `/minimize off` to change it."
                ),
            );
            return true;
        }
        "on" | "true" | "1" => true,
        "off" | "false" | "0" => false,
        other => {
            push_assistant_message(state, format!("Usage: /minimize [on|off] (got `{other}`)"));
            return true;
        }
    };

    set_minimize_tokens(state, desired);
    true
}

/// Apply and persist the token-minimization preference. Updates the live session
/// (`token_prefs` + the cached display flag) and writes `settings.toml`.
fn set_minimize_tokens(state: &mut crate::state::AppState, desired: bool) {
    state.minimize_tokens = desired;
    state.token_prefs.minimize_tokens = Some(desired);

    let saved = ahma_common::config::AhmaSettings::update_audited(
        &ahma_common::approver::ApproverSurface::from(state.surface),
        &ahma_common::timestamp::rfc3339_local_now(),
        |s| s.tools.minimize_tokens = desired,
    );
    let status = if desired { "on" } else { "off" };
    match saved {
        Ok(_) => {
            state.settings_editor.note_minimize_tokens(desired);
            push_assistant_message(
                state,
                format!("Token minimization turned **{status}** (saved to settings)."),
            )
        }
        Err(e) => push_assistant_message(
            state,
            format!(
                "Token minimization turned **{status}** for this session, but saving to settings failed: {e}"
            ),
        ),
    }
}

/// Switch `tools.execution_mode` and persist it to `~/.ahma/settings.toml`
/// (re-read first, so an edit made elsewhere is not clobbered).
///
/// A running ahma worker read its mode when it started, so the message says
/// plainly which sessions the change reaches rather than implying it applied
/// everywhere at once.
fn set_execution_mode(
    state: &mut crate::state::AppState,
    mode: ahma_common::config::ExecutionPolicy,
) {
    match ahma_common::config::AhmaSettings::update_audited(
        &ahma_common::approver::ApproverSurface::from(state.surface),
        &ahma_common::timestamp::rfc3339_local_now(),
        |s| s.tools.execution_mode = mode,
    ) {
        Ok(_) => {
            state.settings_editor.note_execution_mode(mode);
            let what = match mode {
                ahma_common::config::ExecutionPolicy::Sync => "calls wait for their result",
                ahma_common::config::ExecutionPolicy::Async => {
                    "calls return an operation id; results are collected with `await`"
                }
            };
            push_assistant_message(
                state,
                format!(
                    "Execution mode is now **{mode}** ({what}), saved to ~/.ahma/settings.toml. \
                     New ahma sessions use it; sessions already running keep their mode \
                     until restarted (ask the agent to run the `restart` tool)."
                ),
            );
        }
        Err(e) => push_assistant_message(
            state,
            format!("Could not save execution mode **{mode}** to settings: {e}"),
        ),
    }
}

fn handle_basic_nav_command(cmd: &str, state: &mut crate::state::AppState) -> bool {
    match cmd {
        "/help" | "/?" => state.modal = crate::state::ModalState::Help,
        "/intro" | "/getting-started" => open_intro(state),
        // The guided setup was reachable only by selecting a window with no
        // LLM configured — i.e. never, once anything was picked.
        // The LLM wizard. `/setup` is the guided settings view now
        // (`handle_setup_nav_command`); `/setup llm` still reaches this.
        "/connect" => start_llm_setup_wizard(state),
        "/resume" => {
            if let Some(home) = ahma_common::config::ahma_home_dir() {
                resume_transcript(state, &home);
            }
        }
        "/sync" => set_execution_mode(state, ahma_common::config::ExecutionPolicy::Sync),
        "/async" => set_execution_mode(state, ahma_common::config::ExecutionPolicy::Async),
        "/clear" => state.clear_screen(),
        "/compact" => {
            const KEEP_TURNS: usize = 4;
            let dropped = state.chat.compact(KEEP_TURNS);
            let msg = if dropped == 0 {
                format!("Nothing to compact: {KEEP_TURNS} turns or fewer.")
            } else {
                format!(
                    "Dropped {dropped} older turn(s); the model now sees the last {KEEP_TURNS}."
                )
            };
            // A footer note, not a transcript entry: a transcript entry would
            // itself be sent to the model as an assistant message.
            set_footer_hint(state, msg);
        }
        // The work view is always on screen now, so `/tasks` focuses it. Kept
        // because it is in a lot of muscle memory.
        "/tasks" => state.focus = crate::state::Focus::Work,
        "/chat" => toggle_chat_pane(state),
        "/log" => {
            if !state.log_window_open {
                state.log_window_open = true;
                state.focus = crate::state::Focus::Log;
                ask_about_blocked_log(state, false);
            } else if state.focus == crate::state::Focus::Log {
                state.log_window_open = false;
                state.focus = crate::state::Focus::Chat;
            } else {
                state.focus = crate::state::Focus::Log;
            }
        }
        // Informational sub-window (SPEC R5.4(b): the persistent TUI scope
        // panel); not focusable, so plain toggle without a focus change.
        "/scope" => state.scope_window_open = !state.scope_window_open,
        _ => return false,
    }

    true
}

/// `/setup` (SPEC R-SETUP.4): the guided view of what ahma is set to and what
/// it allows, with a plan of proposed changes you confirm one at a time.
///
/// - `/setup` opens the view;
/// - `/setup set [--project] <key> <value>` and `/setup unset [--project] <key>`
///   add your own change to the plan (it is validated like any other and applied
///   only on your `y`);
/// - `/setup llm` is the "connect a model" wizard (`/connect`);
/// - anything else is a question or a request ("I want to allow the GPU", "deny
///   network except crates.io") for the chat model, briefed with the settings and
///   the plan. The model can only answer and propose; it never applies anything.
fn handle_setup_nav_command(cmd: &str, state: &mut crate::state::AppState) -> bool {
    let rest = match cmd.strip_prefix("/setup") {
        Some(rest) if rest.is_empty() || rest.starts_with(' ') => rest.trim(),
        _ => return false,
    };
    // Picked from the menu: the entry's own placeholder.
    if rest.is_empty() || rest.starts_with('[') || rest.starts_with('<') {
        open_setup_view(state);
        return true;
    }
    if rest == "llm" {
        start_llm_setup_wizard(state);
        return true;
    }
    let (unset, args) = if let Some(a) = rest.strip_prefix("unset ") {
        (true, a.trim())
    } else if let Some(a) = rest.strip_prefix("set ") {
        (false, a.trim())
    } else {
        ask_setup(state, rest, cmd);
        return true;
    };
    let (project, args) = match args.strip_prefix("--project") {
        Some(a) => (true, a.trim_start()),
        None => (false, args),
    };
    let (key, value) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
    let (key, value) = (key.trim(), value.trim());
    if key.is_empty() || (!unset && value.is_empty()) {
        push_assistant_message(
            state,
            "Usage: `/setup set [--project] <table.key> <value>` or `/setup unset [--project] \
             <table.key>`. `ahma settings explain <table.key>` says what a key does.",
        );
        return true;
    }
    let proposal = ahma_mcp::setup_plan::user_proposal(
        unset,
        crate::setup_view::file_for_flag(project),
        key,
        value,
    );
    let fixes = setup_doctor_fixes(state);
    let workspace = std::path::PathBuf::from(&state.workspace);
    state.setup_view.open_for(&workspace, fixes);
    // The change is the proposal on screen; a refusal is on the result screen
    // with its reason.
    state.setup_view.add_proposals(vec![proposal], Vec::new());
    true
}

/// The doctor's fixes for the setup plan, which lists them beside the detectors'.
fn setup_doctor_fixes(state: &crate::state::AppState) -> Vec<ahma_common::doctor::Fix> {
    ahma_common::doctor::fixes(&doctor_findings(state))
}

fn open_setup_view(state: &mut crate::state::AppState) {
    let fixes = setup_doctor_fixes(state);
    let workspace = std::path::PathBuf::from(&state.workspace);
    state.setup_view.advisor_available = setup_advisor_model(state).is_some();
    state.setup_view.open_for(&workspace, fixes);
    ask_setup_advisor(state);
}

/// The model the setup advisor would ask, `(base_url, model, budget)`, or
/// `None` when advice is switched off (`permissions.advisor`, the same switch as
/// the grant advisor), no model is selected, or the model is an MCP agent.
fn setup_advisor_model(
    state: &crate::state::AppState,
) -> Option<(String, String, std::time::Duration)> {
    let settings = ahma_common::config::AhmaSettings::load();
    if !settings.permissions.advisor {
        return None;
    }
    let (base_url, model) = parse_llm_selection(state);
    if base_url.is_empty() || model.is_empty() || base_url.starts_with("mcp://") {
        return None;
    }
    // A card is complete without advice and shows `thinking…` meanwhile, so it
    // can wait longer than a grant prompt, which holds a command back.
    let budget =
        std::time::Duration::from_secs(settings.permissions.advisor_timeout_secs.max(1) * 5);
    Some((base_url, model, budget))
}

/// Ask the advisor about the change on screen, once per change (SPEC
/// R-SETUP.4.9). Its answer arrives as `BridgeEvent::SetupAdvice`.
fn ask_setup_advisor(state: &mut crate::state::AppState) {
    if !state.setup_view.open {
        return;
    }
    let Some((base_url, model, budget)) = setup_advisor_model(state) else {
        return;
    };
    let Some(tx) = state.bridge_tx.clone() else {
        return;
    };
    let Some((identity, messages)) = state.setup_view.advice_request() else {
        return;
    };
    tokio::spawn(async move {
        let client = crate::llm_bridge::build_configured_client(base_url, model);
        let advice = ahma_mcp::setup_advice::advise(&client, &messages, budget).await;
        let _ = tx
            .send(crate::llm_bridge::BridgeEvent::SetupAdvice { identity, advice })
            .await;
    });
}

/// `/setup <words>`: a chat turn whose payload carries the settings, what is
/// granted and the plan, and the closed grammar the model may propose in. The
/// transcript shows only what was typed.
fn ask_setup(state: &mut crate::state::AppState, question: &str, typed: &str) {
    let (base_url, model) = parse_llm_selection(state);
    if base_url.is_empty() {
        open_setup_view(state);
        push_assistant_message(
            state,
            "No model is set up to talk with yet — /connect sets one up. The view needs no model: \
             `/setup set <key> <value>` adds a change of your own to the plan.",
        );
        return;
    }
    let fixes = setup_doctor_fixes(state);
    let workspace = std::path::PathBuf::from(&state.workspace);
    state.setup_view.prepare(&workspace, fixes);
    let payload = ahma_mcp::setup_plan::briefing(
        state.setup_view.snapshot(),
        state.setup_view.plan(),
        &workspace,
        question,
    );
    state.setup_asked = true;
    state.turn_retries = 0;
    state.chat.push(crate::state::ChatEntry::User {
        text: typed.to_string(),
        payload: Some(payload),
        started_at: Some(std::time::Instant::now()),
        duration_ms: None,
    });
    state.chat.push(crate::state::ChatEntry::Assistant {
        content: String::new(),
        streaming: true,
    });
    state.chat_open = true;
    state.chat_scroll = 0;
    send_chat_turn(state, base_url, model);
}

/// The turn that answered a `/setup` question has ended: read the answer's
/// `ahma-proposal` block into the plan. Only that block is read, every change in
/// it is validated like any other, and nothing is applied.
fn absorb_setup_answer(state: &mut crate::state::AppState) {
    if !std::mem::take(&mut state.setup_asked) {
        return;
    }
    // The reply to *this* question: after the latest user message, never an
    // older answer left in the transcript when this turn failed.
    let mut answer = String::new();
    for entry in state.chat.entries().iter().rev() {
        match entry {
            crate::state::ChatEntry::User { .. } => break,
            crate::state::ChatEntry::Assistant { content, .. } if !content.is_empty() => {
                answer = content.clone();
                break;
            }
            _ => {}
        }
    }
    let parsed = ahma_mcp::setup_plan::parse_model_proposals(&answer, &state.llm_label());
    if parsed.proposals.is_empty() && parsed.dropped.is_empty() {
        return;
    }
    let count = parsed.proposals.len();
    state
        .setup_view
        .add_proposals(parsed.proposals, parsed.dropped);
    set_footer_hint(
        state,
        format!(
            "{count} change(s) suggested by the model are waiting: type /setup to answer \
             them. Nothing is applied until every one has your y or n."
        ),
    );
}

/// Keys of the `/setup` view.
fn handle_setup_key(key: crossterm::event::KeyEvent, state: &mut crate::state::AppState) -> bool {
    use crate::setup_view::Action;
    use crossterm::event::{KeyCode, KeyModifiers};

    if !state.setup_view.open {
        return false;
    }
    // Ctrl-C quits from everywhere, as in the settings panel.
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        interrupt(state);
        return true;
    }
    // A yes is applied as answered on this session's surface (SPEC R-GUI.7).
    let surface = ahma_common::approver::ApproverSurface::from(state.surface);
    match state.setup_view.handle_key(key, &surface) {
        Action::Prefill(text) => {
            // Leave the view and let the user finish the sentence in the chat
            // input: they have chosen to stay.
            state.setup_exit_on_close = false;
            state.chat_open = true;
            state.focus = crate::state::Focus::Chat;
            if state.chat_input_is_empty() {
                state.chat_input.insert_str(&text);
            }
        }
        Action::Close => {
            if std::mem::take(&mut state.setup_exit_on_close) {
                state.should_quit = true;
            }
        }
        Action::None => {}
    }
    ask_setup_advisor(state);
    true
}

/// `/doctor` (SPEC R-DOCTOR): the shared health report; `/doctor fix <n>` to
/// apply one of its fixes after a `y`; `/doctor <question>` to ask the chat
/// model about ahma with the report as context. The model can explain and
/// suggest; only the user applies a fix.
fn handle_doctor_nav_command(cmd: &str, state: &mut crate::state::AppState) -> bool {
    let rest = match cmd.strip_prefix("/doctor") {
        Some(rest) if rest.is_empty() || rest.starts_with(' ') => rest.trim(),
        _ => return false,
    };
    // Picked from the menu: the entry's own placeholder.
    if rest.starts_with('[') || rest.starts_with('<') {
        run_doctor_report(state);
        return true;
    }
    if let Some(n) = doctor_fix_argument(rest) {
        match n.parse::<usize>().ok().and_then(|n| n.checked_sub(1)) {
            Some(i) if i < state.doctor_fixes.len() => {
                state.doctor_confirm = Some(state.doctor_fixes[i].clone());
            }
            _ => push_assistant_message(
                state,
                format!(
                    "There is no fix {n:?}. Run /doctor for the current list ({} fix(es)).",
                    state.doctor_fixes.len()
                ),
            ),
        }
        return true;
    }
    if rest.is_empty() {
        run_doctor_report(state);
    } else {
        ask_doctor(state, rest, cmd);
    }
    true
}

/// The argument of `/doctor fix <n>`: `fix` alone, or `fix` and a number.
/// Other words that start with "fix" (`fix my temp access`) are a question.
fn doctor_fix_argument(rest: &str) -> Option<&str> {
    let n = rest.strip_prefix("fix")?;
    let n = n.trim();
    (n.is_empty() || (rest.starts_with("fix ") && n.parse::<usize>().is_ok())).then_some(n)
}

/// The slash command a subcommand opened the TUI with (`ahma setup`'s
/// `/setup`, `ahma doctor <words>`'s `/doctor <words>`), run once the first
/// frame is set up. A doctor question is a chat turn whose answer arrives
/// through the hub, which the session subscribes to only after this, so the
/// report is shown at once and the question waits in
/// [`crate::state::AppState::pending_command`] until the hub is healthy
/// (SPEC R-DOCTOR.12). A fix number needs the report's list first.
pub(crate) fn run_initial_command(command: &str, state: &mut crate::state::AppState) {
    let doctor_rest = command
        .strip_prefix("/doctor")
        .filter(|r| r.is_empty() || r.starts_with(' '))
        .map(str::trim);
    match doctor_rest {
        Some(rest) if doctor_fix_argument(rest).is_some() => {
            run_doctor_report(state);
            dispatch_nav_command(command, state);
        }
        Some(rest) if !rest.is_empty() && !rest.starts_with(['[', '<']) => {
            run_doctor_report(state);
            state.pending_command = Some(command.to_string());
        }
        _ => {
            dispatch_nav_command(command, state);
        }
    }
}

fn doctor_findings(state: &crate::state::AppState) -> Vec<ahma_common::doctor::Finding> {
    let workspace = std::path::PathBuf::from(&state.workspace);
    let mut input = ahma_common::doctor::DoctorInput::for_workspace(&workspace);
    // SPEC R-DOCTOR.7, as `ahma doctor` does: build daemons left running inside
    // a sandbox. Without this the TUI report silently skipped the check.
    input.confined_daemons = ahma_mcp::sandbox::confinement::confined_daemons();
    ahma_common::doctor::run(&input)
}

fn run_doctor_report(state: &mut crate::state::AppState) {
    let findings = doctor_findings(state);
    state.doctor_fixes = ahma_common::doctor::fixes(&findings);
    let mut text = format!(
        "**ahma doctor**\n\n```\n{}```\n",
        ahma_common::doctor::render(&findings)
    );
    if state.doctor_fixes.is_empty() {
        text.push('\n');
        text.push_str(&ahma_common::doctor::no_fix_close(&findings));
    } else {
        text.push_str("\n`/doctor fix <n>` applies a fix — it is shown again and needs your `y`.");
    }
    text.push_str(" Ask about anything with `/doctor <question>`.");
    push_assistant_message(state, text);
    state.chat_open = true;
    state.chat_scroll = 0;
}

/// `/doctor <question>`: a chat turn whose payload carries the report and the
/// rules the model must keep; the transcript shows only what was typed.
fn ask_doctor(state: &mut crate::state::AppState, question: &str, typed: &str) {
    let (base_url, model) = parse_llm_selection(state);
    if base_url.is_empty() {
        run_doctor_report(state);
        push_assistant_message(
            state,
            "No model is set up to answer questions yet — /connect connects one. The report above \
             needs no model.",
        );
        return;
    }
    let findings = doctor_findings(state);
    state.doctor_fixes = ahma_common::doctor::fixes(&findings);
    let payload = format!(
        "You are ahma's doctor: you help the user understand and adjust ahma, the sandboxed \
         local agent and tool server they are running.\n\n\
         Rules you must keep:\n\
         - You cannot change ahma's settings or permissions, and must not try: ~/.ahma is \
           outside every sandbox by design. Say exactly what the user can do instead — a \
           `/settings <words>` row, a `/doctor fix <n>` from the report, or an `ahma` command.\n\
         - Never suggest widening access (trusting a folder, granting a path, allowing a \
           domain, disabling the sandbox) without saying plainly what it would let tools do.\n\
         - Be brief. Lead with the answer.\n\n\
         Current health report (fixes are numbered for `/doctor fix <n>`):\n```\n{}```\n\
         This folder: {}\nChat model: {}\n\n\
         The user asks: {question}",
        ahma_common::doctor::render(&findings),
        state.workspace,
        state.llm_label(),
    );
    state.turn_retries = 0;
    state.chat.push(crate::state::ChatEntry::User {
        text: typed.to_string(),
        payload: Some(payload),
        started_at: Some(std::time::Instant::now()),
        duration_ms: None,
    });
    state.chat.push(crate::state::ChatEntry::Assistant {
        content: String::new(),
        streaming: true,
    });
    state.chat_open = true;
    state.chat_scroll = 0;
    send_chat_turn(state, base_url, model);
}

/// Keys for the doctor's "apply this fix?" question: only `y` applies.
fn handle_doctor_confirm_key(
    key: crossterm::event::KeyEvent,
    state: &mut crate::state::AppState,
) -> bool {
    use crossterm::event::{KeyCode, KeyModifiers};
    if state.doctor_confirm.is_none() || state.text_entry_modal_open() || state.typing_in_chat() {
        return false;
    }
    let apply = match (key.code, key.modifiers) {
        (KeyCode::Char('y'), KeyModifiers::NONE) => true,
        (KeyCode::Char('n'), KeyModifiers::NONE) | (KeyCode::Esc, _) | (KeyCode::Enter, _) => false,
        _ => return false,
    };
    let Some(fix) = state.doctor_confirm.take() else {
        return false;
    };
    let message = if apply {
        match fix.apply(&ahma_common::timestamp::rfc3339_local_now()) {
            Ok(done) => format!("{done}."),
            Err(e) => format!("Could not apply the fix: {e:#}"),
        }
    } else {
        "Fix not applied.".to_string()
    };
    state
        .chat
        .push(crate::state::ChatEntry::Notice { text: message });
    // The numbering belonged to that report; make the next fix come from a
    // fresh one.
    state.doctor_fixes.clear();
    true
}

/// `/settings`, or `/settings <words>` to jump to the first matching row
/// (`/settings timeout`, `/settings trust`).
fn handle_settings_nav_command(cmd: &str, state: &mut crate::state::AppState) -> bool {
    let query = match cmd.strip_prefix("/settings") {
        Some("") => "",
        // Picked from the menu, the entry's own `[search]` placeholder arrives.
        Some(rest) if rest.trim().starts_with('[') => "",
        Some(rest) if rest.starts_with(' ') => rest.trim(),
        _ => return false,
    };
    // A surface that draws dialogs from data shows one at a time, a modal
    // before this panel: close what is open, or the panel opens unseen.
    if !state.caps.terminal_views {
        close_llm_setup(state);
    }
    let workspace = std::path::PathBuf::from(&state.workspace);
    state.settings_editor.open_at(&workspace, query);
    true
}

/// Startup "it just works" behavior (SPEC R24.2): if the hub replay reveals
/// live work for this project — an MCP client (Claude Code, Cursor, …) already
/// running operations — switch straight to the monitor task tree so the user
/// sees what is being done on their behalf without pressing anything. Armed
/// only until the first keystroke. It opens the section and leaves the
/// keyboard in the message box (SPEC R24.15.3).
fn maybe_auto_open_task_view(state: &mut crate::state::AppState) {
    use crate::state::OpStatus;

    if !state.auto_view_pending {
        return;
    }
    let project = state.project_root.as_deref();
    let live = state.operations.iter().find(|op| {
        op.instance_id.is_some()
            && matches!(
                op.status,
                OpStatus::Running | OpStatus::Pending | OpStatus::Waiting
            )
            && match (project, op.scope.as_deref()) {
                (Some(root), Some(scope)) => crate::task_tree::scope_matches_project(scope, root),
                _ => true,
            }
    });
    let Some(live) = live else { return };

    // Open the section that work belongs to, rather than merely switching to a
    // view of everything: a user who opens the TUI mid-build wants that build's
    // output, not a list they then have to click into (SPEC R24.2).
    state.auto_view_pending = false;
    let now = crate::ui::wall_ms();
    state.rebuild_work_view(now);
    let live_instance = live.instance_id.clone();
    let key = state
        .work_sections
        .borrow()
        .iter()
        .find(|s| live_instance.as_deref() == Some(s.key.as_str()))
        .map(|s| s.key.clone());
    if let Some(key) = key
        && state.open_section.as_deref() != Some(key.as_str())
    {
        state.toggle_section(&key, now);
    }
}

/// Show or hide the conversation. Showing it goes to the message box, which
/// is what someone who asks for chat wants next; hiding it leaves the keyboard
/// where it is, because the box does not go with it (SPEC R24.15.3).
fn toggle_chat_pane(state: &mut crate::state::AppState) {
    state.chat_open = !state.chat_open;
    if state.chat_open {
        state.focus = crate::state::Focus::Chat;
    }
}

fn handle_mcp_list(state: &mut crate::state::AppState) {
    let servers = state.mcp_connections.list_servers();
    if servers.is_empty() {
        push_assistant_message(state, "No MCP client servers configured.");
    } else {
        let mut msg = String::from("Configured MCP servers:\n");
        for s in servers {
            let kind = match &s.kind {
                crate::mcp_connections::McpServerKind::Http { url } => {
                    format!("http {url}")
                }
                crate::mcp_connections::McpServerKind::Stdio { command, args } => {
                    format!("stdio {} {}", command, args.join(" "))
                }
            };
            msg.push_str(&format!(
                "- {} [{}] {}\n",
                s.name,
                if s.enabled { "on" } else { "off" },
                kind
            ));
        }
        push_assistant_message(state, msg.trim_end());
    }
}

fn handle_mcp_add_http(rest: &str, state: &mut crate::state::AppState) {
    let mut parts = rest.split_whitespace();
    let Some(url) = parts.next() else {
        push_assistant_message(state, "Usage: /mcp add http <url> [name]");
        return;
    };
    let name = parts.next().unwrap_or("external-http").to_string();
    state
        .mcp_connections
        .add_server(crate::mcp_connections::McpServerConfig {
            name: name.clone(),
            enabled: true,
            kind: crate::mcp_connections::McpServerKind::Http {
                url: url.to_string(),
            },
        });
    let saved = save_mcp_servers(state);
    push_assistant_message(
        state,
        format!("Added HTTP MCP server `{name}` -> {url}{saved}"),
    );
}

/// Write the session's MCP servers back to the folder they were read from,
/// and say what to add to the reply (SPEC R-UI.10): nothing when the file was written, and
/// otherwise that the change holds for this session only, with why. A reply
/// that said "Added" over a file that was never written sent the human
/// looking for a server that was gone the next time ahma started.
fn save_mcp_servers(state: &crate::state::AppState) -> String {
    let root = &state.mcp_connections.workspace_root;
    match state.mcp_connections.save(root) {
        Ok(()) => String::new(),
        Err(e) => format!(
            ". It is in use for this session, but was not saved, so it will be as it was \
             when ahma next starts: {e:#}"
        ),
    }
}

fn handle_mcp_add_stdio(rest: &str, state: &mut crate::state::AppState) {
    let mut parts = rest.split_whitespace().peekable();
    let Some(command) = parts.next() else {
        push_assistant_message(
            state,
            "Usage: /mcp add stdio <command> [args...] [--name <name>]",
        );
        return;
    };
    let mut args: Vec<String> = Vec::new();
    let mut name_override: Option<String> = None;
    while let Some(part) = parts.next() {
        if part == "--name" {
            name_override = parts.next().map(String::from);
        } else {
            args.push(part.to_string());
        }
    }
    let name = name_override.unwrap_or_else(|| {
        std::path::Path::new(command)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(command)
            .to_string()
    });
    state
        .mcp_connections
        .add_server(crate::mcp_connections::McpServerConfig {
            name: name.clone(),
            enabled: true,
            kind: crate::mcp_connections::McpServerKind::Stdio {
                command: command.to_string(),
                args,
            },
        });
    let saved = save_mcp_servers(state);
    push_assistant_message(
        state,
        format!("Added stdio MCP server `{name}` ({command}){saved}"),
    );
}

fn handle_mcp_nav_command(cmd: &str, state: &mut crate::state::AppState) -> bool {
    if cmd == "/mcp on" {
        set_mcp_enabled(state, true);
        return true;
    }
    if cmd == "/mcp off" {
        set_mcp_enabled(state, false);
        return true;
    }

    if cmd == "/mcp list" {
        handle_mcp_list(state);
        return true;
    }

    if cmd == "/mcp refresh" {
        handle_mcp_refresh(state);
        return true;
    }

    if let Some(rest) = cmd.strip_prefix("/mcp remove ") {
        handle_mcp_remove(rest, state);
        return true;
    }

    if let Some(rest) = cmd.strip_prefix("/mcp add http ") {
        handle_mcp_add_http(rest, state);
        return true;
    }

    if let Some(rest) = cmd.strip_prefix("/mcp add stdio ") {
        handle_mcp_add_stdio(rest, state);
        return true;
    }

    false
}

fn handle_mcp_refresh(state: &mut crate::state::AppState) {
    if let Some(tx) = &state.bridge_tx {
        crate::llm_bridge::spawn_external_tools_refresh(state.mcp_connections.clone(), tx.clone());
        push_assistant_message(state, "Refreshing external MCP tools in the background...");
    } else {
        push_assistant_message(
            state,
            "Bridge is not available; cannot refresh external tools.",
        );
    }
}

fn handle_mcp_remove(rest: &str, state: &mut crate::state::AppState) {
    let name = rest.trim();
    if name.is_empty() {
        push_assistant_message(state, "Usage: /mcp remove <name>");
        return;
    }
    if !state.mcp_connections.servers.iter().any(|s| s.name == name) {
        let names: Vec<&str> = state
            .mcp_connections
            .servers
            .iter()
            .map(|s| s.name.as_str())
            .collect();
        let there_are = if names.is_empty() {
            "None is configured.".to_string()
        } else {
            format!("The servers are: {}.", names.join(", "))
        };
        push_assistant_message(
            state,
            format!("No MCP server is named `{name}`. {there_are}"),
        );
        return;
    }
    state.mcp_connections.remove_server(name);
    let saved = save_mcp_servers(state);
    // A server an editor's own MCP configuration names is merged in again
    // each time the list is loaded, so removing it here does not last.
    let theirs = crate::mcp_connections::discover_ide_servers()
        .iter()
        .any(|s| s.name == name);
    let message = if !saved.is_empty() {
        format!("Removed MCP server `{name}`{saved}")
    } else if theirs {
        format!(
            "Removed MCP server `{name}` for this session. An editor's MCP configuration \
             names it, so ahma will find it again when it next starts; remove it there to \
             remove it for good."
        )
    } else {
        format!("Removed MCP server `{name}`.")
    };
    push_assistant_message(state, message);
}

fn set_mcp_enabled(state: &mut crate::state::AppState, enabled: bool) {
    state.mcp_enabled = enabled;
    let message = if enabled {
        "ahma MCP bridge enabled. The LLM can now call ahma tools."
    } else {
        "ahma MCP bridge disabled."
    };
    push_assistant_message(state, message);
    save_session(state);
}

fn handle_tools_nav_command(cmd: &str, state: &mut crate::state::AppState) -> bool {
    if cmd != "/tools" {
        return false;
    }

    // Another session, or `ahma permissions`, may have saved or taken back an
    // answer since the marks were read (SPEC R-GUI.13).
    refresh_tool_marks(state);
    let message = format_tools_list_message(&state.tools_list, &state.tool_marks);
    push_assistant_message(state, message);
    true
}

fn handle_agent_list(cwd: &std::path::Path, state: &mut crate::state::AppState) {
    match crate::agent_config::load_profiles(cwd) {
        Ok(file) => {
            if file.profiles.is_empty() {
                push_assistant_message(state, "No saved agent profiles.");
            } else {
                let mut msg = String::from("Saved agent profiles:\n");
                for name in file.profiles.keys() {
                    msg.push_str(&format!("- {name}\n"));
                }
                push_assistant_message(state, msg.trim_end());
            }
        }
        Err(e) => push_assistant_message(state, format!("Failed to load profiles: {e}")),
    }
}

fn handle_agent_save(cwd: &std::path::Path, name: &str, state: &mut crate::state::AppState) {
    let name = name.trim();
    if name.is_empty() {
        push_assistant_message(state, "Usage: /agent save <name>");
        return;
    }
    let profile = crate::agent_config::AgentProfile {
        name: name.to_string(),
        model: state.selected_model(),
        provider_url: state.current_provider_url.clone().unwrap_or_default(),
        system_prompt: "Use tools when needed, prefer concise reasoning.".to_string(),
        tool_approval: false,
        max_turns: 8,
        mcp_servers: state
            .mcp_connections
            .servers
            .iter()
            .map(|s| s.name.clone())
            .collect(),
    };
    match crate::agent_config::upsert_profile(cwd, profile) {
        Ok(()) => {
            state.active_profile = Some(name.to_string());
            push_assistant_message(state, format!("Saved profile `{name}`."));
        }
        Err(e) => push_assistant_message(state, format!("Failed to save profile: {e}")),
    }
}

fn handle_agent_load(cwd: &std::path::Path, name: &str, state: &mut crate::state::AppState) {
    let name = name.trim();
    if name.is_empty() {
        push_assistant_message(state, "Usage: /agent load <name>");
        return;
    }
    match crate::agent_config::get_profile(cwd, name) {
        Ok(profile) => {
            state.active_profile = Some(profile.name.clone());
            state.current_provider_url = Some(profile.provider_url);
            state.llm_selection = Some(crate::state::LlmSelection::profile(name, profile.model));
            push_assistant_message(state, format!("Loaded profile `{name}`."));
        }
        Err(e) => push_assistant_message(state, format!("Failed to load profile: {e}")),
    }
}

fn handle_agent_delete(cwd: &std::path::Path, name: &str, state: &mut crate::state::AppState) {
    let name = name.trim();
    if name.is_empty() {
        push_assistant_message(state, "Usage: /agent delete <name>");
        return;
    }
    match crate::agent_config::delete_profile(cwd, name) {
        Ok(true) => push_assistant_message(state, format!("Deleted profile `{name}`.")),
        Ok(false) => push_assistant_message(state, format!("Profile `{name}` not found.")),
        Err(e) => push_assistant_message(state, format!("Failed to delete profile: {e}")),
    }
}

fn handle_agent_nav_command(cmd: &str, state: &mut crate::state::AppState) -> bool {
    // Whose command it is first, then the folder: asking for the folder first
    // answered every command handled after this one when there was none.
    let is_agent = cmd == "/agent list"
        || ["/agent save ", "/agent load ", "/agent delete "]
            .iter()
            .any(|prefix| cmd.starts_with(prefix));
    if !is_agent {
        return false;
    }
    let Some(dir) = workspace_or_say(state, "there is nowhere to keep agent profiles") else {
        return true;
    };

    if cmd == "/agent list" {
        handle_agent_list(&dir, state);
    } else if let Some(name) = cmd.strip_prefix("/agent save ") {
        handle_agent_save(&dir, name, state);
    } else if let Some(name) = cmd.strip_prefix("/agent load ") {
        handle_agent_load(&dir, name, state);
    } else if let Some(name) = cmd.strip_prefix("/agent delete ") {
        handle_agent_delete(&dir, name, state);
    }
    true
}

/// The session's workspace, or a reply that it has none (SPEC R-UI.11).
fn workspace_or_say(state: &mut crate::state::AppState, so: &str) -> Option<std::path::PathBuf> {
    let dir = state.workspace_dir();
    if dir.is_none() {
        push_assistant_message(
            state,
            format!("This session has no workspace folder, so {so}."),
        );
    }
    dir
}

/// Append one chat entry's markdown rendering to `md`.
fn push_entry_markdown(md: &mut String, entry: &crate::state::ChatEntry) {
    match entry {
        crate::state::ChatEntry::User { text, .. } => {
            md.push_str("## User\n\n");
            md.push_str(text);
            md.push_str("\n\n");
        }
        crate::state::ChatEntry::Thinking { content, .. } => {
            md.push_str("## Thinking\n\n");
            for line in content.lines() {
                md.push_str("> ");
                md.push_str(line);
                md.push('\n');
            }
            md.push('\n');
        }
        crate::state::ChatEntry::Assistant { content, .. } => {
            md.push_str("## Assistant\n\n");
            md.push_str(content);
            md.push_str("\n\n");
        }
        crate::state::ChatEntry::ToolCall {
            name, args, result, ..
        } => {
            md.push_str(&format!("## Tool `{name}`\n\n"));
            md.push_str(&format!("Args: `{args}`\n\n"));
            if let Some(result) = result {
                md.push_str(&format!("Result:\n\n```\n{}\n```\n\n", result));
            }
        }
        crate::state::ChatEntry::Notice { text } => {
            md.push_str(&format!("_{text}_\n\n"));
        }
    }
}

/// Render the whole transcript as a markdown document.
fn chat_to_markdown(chat: &crate::state::ChatHistory) -> String {
    let mut md = String::from("# ahma chat export\n\n");
    for entry in chat.entries() {
        push_entry_markdown(&mut md, entry);
    }
    md
}

fn handle_export_nav_command(cmd: &str, state: &mut crate::state::AppState) -> bool {
    if cmd != "/export markdown" {
        return false;
    }

    let Some(dir) = workspace_or_say(state, "there is nowhere to write the export") else {
        return true;
    };

    let out_dir = dir.join(".ahma").join("exports");
    let file = out_dir.join(format!(
        "chat-{}.md",
        ahma_common::timestamp::local_now().strftime("%Y%m%d-%H%M%S")
    ));

    let md = chat_to_markdown(&state.chat);
    // A whole conversation, inside the project: only the user may read it, and
    // git ignores it (root SPEC R-LOG.13).
    let written = ahma_common::fs_private::create_dir(&out_dir).and_then(|()| {
        crate::agent_config::ignore_self(&out_dir);
        ahma_common::fs_private::write(&file, md)
    });
    match written {
        Ok(()) => push_assistant_message(state, format!("Exported chat to `{}`", file.display())),
        Err(e) => push_assistant_message(state, format!("Export failed: {e}")),
    }
    true
}

/// The answer to `/tools`: each tool, what the saved answers say about it
/// when they say anything (SPEC R-GUI.13), and what it does.
fn format_tools_list_message(
    tools: &[crate::mcp_connections::ToolInfo],
    marks: &std::collections::HashMap<String, crate::state::ToolMark>,
) -> String {
    if tools.is_empty() {
        return "No tools discovered yet.".to_string();
    }
    let mut content = format!("{} tool(s) available:\n", tools.len());
    for tool in tools {
        let mark = marks
            .get(&tool.name)
            .map(|m| format!(" ({})", m.label()))
            .unwrap_or_default();
        if let Some(desc) = &tool.description {
            content.push_str(&format!("- **{}**{mark}: {}\n", tool.name, desc));
        } else {
            content.push_str(&format!("- {}{mark}\n", tool.name));
        }
    }
    content.trim_end().to_string()
}

fn handle_approval_nav_command(cmd: &str, state: &mut crate::state::AppState) -> bool {
    match cmd {
        "/approve" => resolve_approval(state, true),
        "/reject" => resolve_approval(state, false),
        _ => return false,
    }

    true
}

fn handle_picker_nav_command(cmd: &str, state: &mut crate::state::AppState) -> bool {
    match cmd {
        "/provider" => open_provider_picker(state),
        "/model" => open_model_picker(state),
        _ => return false,
    }

    true
}

/// Provider administration commands that persist to `~/.ahma/config.toml`:
///
/// - `/provider add <name> <base_url> <model> [num_ctx] [api_key]`
/// - `/provider numctx <tokens|off>` — set the context window for the *current*
///   provider (Ollama only; refused for providers that pin context).
///
/// Each is matched as whole words. A session that may not change settings is
/// refused these by their first argument, read as a word
/// ([`Capabilities::allows_command`](crate::state::Capabilities::allows_command),
/// SPEC R-GUI.9), so a bare prefix match here would run `/provider addx …` as
/// `add`, a line that policy had passed.
fn handle_provider_admin_command(cmd: &str, state: &mut crate::state::AppState) -> bool {
    if let Some(args) = arguments_of(cmd, "/provider add") {
        provider_add_command(args, state);
        return true;
    }
    if let Some(args) = arguments_of(cmd, "/provider numctx") {
        provider_numctx_command(args, state);
        return true;
    }
    false
}

/// What follows `form` in `cmd`, when `cmd` is that form: the form alone, or
/// the form, whitespace, and its arguments. `None` when `cmd` only begins
/// with the same letters.
fn arguments_of<'a>(cmd: &'a str, form: &str) -> Option<&'a str> {
    let rest = cmd.strip_prefix(form)?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

fn provider_add_command(args: &str, state: &mut crate::state::AppState) {
    let parts: Vec<&str> = args.split_whitespace().collect();
    if parts.len() < 3 {
        push_assistant_message(
            state,
            "Usage: /provider add <name> <base_url> <model> [num_ctx] [api_key]\n\
             Example: /provider add together https://api.together.xyz/v1 moonshotai/Kimi-K2 - ${TOGETHER_API_KEY}\n\
             (num_ctx is honored only for Ollama endpoints; use `-` to skip it.)",
        );
        return;
    }
    let (name, base_url, model) = (parts[0], parts[1], parts[2]);
    // 4th token: num_ctx (or `-`/`off` to skip). 5th: api_key.
    let supports_ctx = ahma_common::config::endpoint_supports_num_ctx(
        base_url,
        ahma_common::config::ProviderKind::OpenAi,
    );
    let mut num_ctx = None;
    if let Some(tok) = parts.get(3)
        && !matches!(*tok, "-" | "off" | "_")
    {
        match tok.parse::<u32>() {
            Ok(n) if supports_ctx => num_ctx = Some(n),
            Ok(_) => push_assistant_message(
                state,
                format!(
                    "Note: '{base_url}' does not support num_ctx (not an Ollama endpoint); ignoring it."
                ),
            ),
            // The word is not repeated: a key typed one place early lands
            // here, and a reply is in the conversation.
            Err(_) => {
                push_assistant_message(
                    state,
                    "The fourth word must be a number of tokens (num_ctx), or `-` to skip it. \
                     Nothing was added.\n\
                     Usage: /provider add <name> <base_url> <model> [num_ctx] [api_key]",
                );
                return;
            }
        }
    }
    let api_key = parts.get(4).map(|s| s.to_string());

    let entry = ahma_common::config::ProviderEntry {
        name: name.to_string(),
        kind: ahma_common::config::ProviderKind::OpenAi,
        base_url: base_url.to_string(),
        default_model: model.to_string(),
        api_key,
        num_ctx,
    };
    match ahma_common::config::AhmaConfig::add_provider(entry) {
        Ok(()) => {
            rebuild_available_providers(state);
            let ctx_note = match (supports_ctx, num_ctx) {
                (_, Some(n)) => format!(" (num_ctx={n})"),
                (true, None) => " (supports num_ctx; set with /provider numctx <n>)".to_string(),
                (false, None) => String::new(),
            };
            push_assistant_message(
                state,
                format!(
                    "Added provider '{name}' → {base_url}{ctx_note}. Select it with /provider."
                ),
            );
        }
        Err(e) => push_assistant_message(state, format!("Could not add provider: {e}")),
    }
}

fn provider_numctx_command(arg: &str, state: &mut crate::state::AppState) {
    let Some(name) = current_provider_name(state) else {
        push_assistant_message(
            state,
            "No current provider selected. Pick one with /provider first.",
        );
        return;
    };
    if arg.is_empty() {
        push_assistant_message(state, "Usage: /provider numctx <tokens|off>");
        return;
    }
    let num_ctx = if matches!(arg, "off" | "0" | "-") {
        None
    } else {
        match arg.parse::<u32>() {
            Ok(n) => Some(n),
            Err(_) => {
                push_assistant_message(
                    state,
                    format!("Invalid num_ctx '{arg}' (expected a number or 'off')."),
                );
                return;
            }
        }
    };
    // A provider the TUI discovered has no config entry yet; its URL and the
    // selected model are what get recorded with the size.
    let base_url = state
        .available_providers
        .iter()
        .find(|p| p.name == name)
        .map(|p| p.base_url.clone())
        .or_else(|| state.current_provider_url.clone())
        .unwrap_or_default();
    let model = state
        .llm_selection
        .as_ref()
        .map(|s| s.model.clone())
        .unwrap_or_default();
    match ahma_common::config::AhmaConfig::set_num_ctx_for_endpoint(
        &name, &base_url, &model, num_ctx,
    ) {
        Ok(()) => {
            rebuild_available_providers(state);
            *state.ctx_window_cache.borrow_mut() = None;
            let msg = match num_ctx {
                Some(n) => format!(
                    "Set num_ctx={n} for provider '{name}'. It takes effect on the next prompt."
                ),
                None => format!(
                    "Cleared num_ctx for provider '{name}': the size now comes from the server."
                ),
            };
            push_assistant_message(state, msg);
        }
        Err(e) => push_assistant_message(
            state,
            format!(
                "Could not set num_ctx: {e}. Only Ollama takes a context size per request; other servers set it when they load the model."
            ),
        ),
    }
}

/// The name of the currently-selected provider, derived from the `llm_label`
/// (`"Provider / Model"`); `None` if nothing is selected yet.
fn current_provider_name(state: &crate::state::AppState) -> Option<String> {
    // `provider_name()` is `None` for a profile, so a profile alias can never
    // reach a caller that wants a registry provider.
    state
        .llm_selection
        .as_ref()
        .and_then(|s| s.provider_name())
        .filter(|n| !n.is_empty())
        .map(str::to_string)
}

/// The context part of a provider row: the configured size; else the size its
/// server reported; and, for Ollama (the one server that takes a size per
/// request), how to set one by hand. Hosted clouds fix the size themselves and
/// say nothing until a size is known.
fn provider_context_label(
    settable: bool,
    configured: Option<u32>,
    reported: Option<u32>,
) -> String {
    let set_hint = " · /provider numctx to set";
    match (configured, reported) {
        (Some(n), _) => format!("  · num_ctx {n}"),
        (None, Some(n)) if settable => format!("  · context {n} (server){set_hint}"),
        (None, Some(n)) => format!("  · context {n} (server)"),
        (None, None) if settable => format!("  · context auto{set_hint}"),
        (None, None) => String::new(),
    }
}

fn open_provider_picker(state: &mut crate::state::AppState) {
    use crate::state::PickerState;

    // Annotate each row with where its context size comes from.
    let cfg = ahma_common::config::AhmaConfig::load();
    let items: Vec<String> = state
        .available_providers
        .iter()
        .map(|p| {
            let supports = ahma_common::config::endpoint_supports_num_ctx(
                &p.base_url,
                ahma_common::config::ProviderKind::OpenAi,
            );
            let configured = cfg
                .providers
                .iter()
                .find(|c| c.name == p.name || c.base_url == p.base_url)
                .and_then(|c| c.num_ctx);
            let reported = state
                .server_context
                .as_ref()
                .filter(|(url, _)| *url == p.base_url)
                .map(|&(_, n)| n);
            format!(
                "{}  {}{}",
                p.name,
                p.base_url,
                provider_context_label(supports, configured, reported)
            )
        })
        .collect();

    if items.is_empty() {
        push_assistant_message(
            state,
            "No providers discovered yet. Install Ollama, add one with `/provider add`, or use `ahma llm add`.",
        );
        return;
    }

    let mut picker = PickerState::new("Select provider", items);
    if let Some(row) = current_provider_row(state) {
        picker.select_prefix(&row);
    }
    state.modal = crate::state::ModalState::ProviderPicker(picker);
}

/// How the provider picker's row for the provider in use begins. Rows carry a
/// trailing ` · num_ctx …` annotation, so a row is matched by this stable
/// `name  base_url` start.
fn current_provider_row(state: &crate::state::AppState) -> Option<String> {
    let url = state.current_provider_url.as_ref()?;
    let provider = state
        .available_providers
        .iter()
        .find(|p| p.base_url == *url)?;
    Some(format!("{}  {}", provider.name, provider.base_url))
}

/// The model picker's `provider / model` row for the model in use.
fn current_model_row(state: &crate::state::AppState) -> Option<String> {
    let model = state.selected_model();
    let provider = selected_provider_label(state);
    (!model.is_empty() && !provider.is_empty()).then(|| format!("{provider} / {model}"))
}

/// Kick off an async model-list refresh and let the user know it's in
/// flight. Split out of `open_model_picker` so the empty-items branch reads
/// as one call instead of a nested `if let`.
fn request_model_refresh(state: &mut crate::state::AppState) {
    let (base_url, _) = parse_llm_selection(state);
    if !base_url.is_empty()
        && let Some(tx) = &state.bridge_tx
    {
        crate::llm_bridge::spawn_model_refresh(base_url, tx.clone());
        state.model_picker_requested = true;
    }
    push_assistant_message(state, "Fetching model list…");
}

/// The `provider / model` prefix used to pre-select the current choice in
/// the model picker.
fn selected_provider_label(state: &crate::state::AppState) -> String {
    state
        .llm_selection
        .as_ref()
        .map(|s| match &s.provider {
            crate::state::ProviderRef::Named(n) => n.clone(),
            crate::state::ProviderRef::Profile(a) => format!("profile:{a}"),
        })
        .unwrap_or_default()
}

fn open_model_picker(state: &mut crate::state::AppState) {
    use crate::state::PickerState;

    let mut items = Vec::new();
    for provider in &state.available_providers {
        for model in &provider.models {
            let item = format!("{} / {}", provider.name, model);
            if !items.contains(&item) {
                items.push(item);
            }
        }
    }

    // The current provider may not be a discovered one (configured by hand or
    // by the setup wizard): its refreshed models live only in
    // `available_models`. Without this the refresh result opened an empty
    // picker, which asked for another refresh, forever.
    // Bare names: submitting one keeps the current provider and swaps only
    // the model (a `provider / model` row needs a discovered provider).
    if items.is_empty() {
        items = state.available_models.clone();
    }

    if items.is_empty() {
        request_model_refresh(state);
        return;
    }

    let mut picker = PickerState::new("Select model", items);
    if let Some(row) = current_model_row(state) {
        picker.select_exact(&row);
    }
    state.modal = crate::state::ModalState::ModelPicker(picker);
}

fn handle_run_nav_command(cmd: &str, state: &mut crate::state::AppState) -> bool {
    // `/run` alone is the command without its argument, answered with its
    // usage; `/runner` is some other word.
    let Some(rest) = cmd.strip_prefix("/run") else {
        return false;
    };
    if !(rest.is_empty() || rest.starts_with(char::is_whitespace)) {
        return false;
    }

    run_nav_tool(rest.trim(), state);
    true
}

fn run_nav_tool(rest: &str, state: &mut crate::state::AppState) {
    let (tool, arguments) = match parse_run_command(rest) {
        Ok(parsed) => parsed,
        Err(message) => {
            push_assistant_message(state, message);
            return;
        }
    };

    if let Err(message) = validate_nav_tool_run(tool, state) {
        push_assistant_message(state, message);
        return;
    }

    let Some(tx) = &state.bridge_tx else {
        return;
    };

    if tool.contains("::") {
        let tool_name = tool.to_string();
        let args_clone = arguments.clone();
        let tx_clone = tx.clone();
        let manager = state.mcp_connections.clone();
        tokio::spawn(async move {
            let id = format!("call_{}", ahma_common::keepalive::current_timestamp_ms());
            let _ = tx_clone
                .send(crate::llm_bridge::BridgeEvent::ToolCallStarted {
                    id: id.clone(),
                    name: tool_name.clone(),
                    args: serde_json::to_string(&args_clone).unwrap_or_default(),
                })
                .await;

            let outcome = manager.call_tool(&tool_name, args_clone).await;
            match outcome {
                Ok((result, failed)) => {
                    let _ = tx_clone
                        .send(crate::llm_bridge::BridgeEvent::ToolCallFinished {
                            id,
                            result,
                            failed,
                        })
                        .await;
                }
                Err(e) => {
                    let _ = tx_clone
                        .send(crate::llm_bridge::BridgeEvent::ToolCallFinished {
                            id,
                            result: format!("Error: {e}"),
                            failed: true,
                        })
                        .await;
                }
            }
        });
        return;
    }

    crate::llm_bridge::spawn_tool_call_task(
        tool.to_string(),
        arguments,
        mcp_chat_config(state),
        tx.clone(),
    );
}

fn validate_nav_tool_run(tool: &str, state: &crate::state::AppState) -> Result<(), String> {
    if state.mcp_http_base_url.is_empty() {
        return Err("Cannot run tools because the ahma MCP bridge URL is unavailable.".to_string());
    }
    if !state.tools_list.is_empty() && !state.tools_list.iter().any(|known| known.name == tool) {
        return Err(format!(
            "Unknown tool `{tool}`. Use /tools to inspect the current tool list."
        ));
    }
    // Team policy forbids a call whoever makes it (SPEC R-POLICY.2): the
    // model's call is refused by this function and the Tools panel's mark is
    // read with it, so what is marked *not allowed by policy* does not run
    // from `/run` either. An external server's tool is called from here, with
    // no worker in between to refuse it.
    if let ahma_common::policy::Decision::Deny { reason, .. } =
        ahma_core::agent::standing_tool_decision(tool, std::path::Path::new(&state.workspace), None)
    {
        return Err(format!(
            "`{tool}` is not allowed by policy here ({reason}). Nothing was run."
        ));
    }
    Ok(())
}

/// Read the user's persistent scope grants so the `/scope` panel can show
/// which roots exist because the user granted them. Read-only: the write path
/// stays with `ahma sandbox grant/revoke`, which gates every write behind the
/// preview-and-approve exchange and the catastrophic-path denylist (SPEC
/// R5.4.5) — machinery the TUI must not duplicate half-way.
pub(crate) fn load_granted_scopes(state: &mut crate::state::AppState) {
    let settings = ahma_common::config::AhmaSettings::load();
    state.granted_scopes = settings
        .sandbox
        .persistent_scopes
        .iter()
        .map(|s| {
            (
                s.path.display().to_string(),
                match s.access {
                    ahma_common::config::ScopeAccess::Ro => "ro".to_string(),
                    ahma_common::config::ScopeAccess::Rw => "rw".to_string(),
                },
            )
        })
        .collect();
}

/// Move the pre-UI startup notices onto the screen: all of them into the log
/// pane, and the warnings additionally into the conversation, which opens to
/// show them. A warning the user has to run `/log` to discover is not much
/// better than one in a file.
pub(crate) fn drain_startup_notices(state: &mut crate::state::AppState) {
    let before = state.chat.end_id();
    drain_startup_notices_unshown(state);
    // A warning is written to the conversation to be read.
    show_what_was_said(state, before);
}

fn drain_startup_notices_unshown(state: &mut crate::state::AppState) {
    use crate::startup_notices::Level;

    for notice in crate::startup_notices::drain() {
        state.push_log(crate::state::LogEntry {
            timestamp: ahma_common::timestamp::local_now(),
            level: match notice.level {
                Level::Info => crate::state::LogLevel::Info,
                Level::Warn => crate::state::LogLevel::Warn,
            },
            message: notice.message.clone(),
        });
        if notice.level == Level::Warn {
            push_assistant_message(state, format!("Note: {}", notice.message));
        }
    }
}

fn push_assistant_message(state: &mut crate::state::AppState, content: impl Into<String>) {
    state.chat.push(crate::state::ChatEntry::Assistant {
        content: content.into(),
        streaming: false,
    });
}

fn parse_run_command(rest: &str) -> Result<(&str, serde_json::Value), String> {
    let rest = rest.trim();
    if rest.is_empty() {
        return Err("Usage: /run <tool> {json}\nExample: /run status {}".to_string());
    }

    let split_at = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let tool = rest[..split_at].trim();
    let args_raw = rest[split_at..].trim();

    if tool.is_empty() {
        return Err("Usage: /run <tool> {json}".to_string());
    }

    if args_raw.is_empty() {
        return Ok((tool, serde_json::json!({})));
    }

    let value = serde_json::from_str::<serde_json::Value>(args_raw).map_err(|error| {
        format!(
            "Invalid JSON arguments for /run: {error}\nUsage: /run <tool> {{\"key\":\"value\"}}"
        )
    })?;

    if !value.is_object() {
        return Err(
            "/run expects a JSON object for arguments, for example: /run status {}".to_string(),
        );
    }

    Ok((tool, value))
}

fn parse_llm_selection(state: &crate::state::AppState) -> (String, String) {
    let Some(selection) = state.llm_selection.as_ref() else {
        return (String::new(), String::new());
    };

    let model = selection.model.clone();
    if let Some(base_url) = &state.current_provider_url {
        return (base_url.clone(), model);
    }

    // No URL and no registry name (a profile always carries a URL, so this is
    // the named case) — fall back to the provider's default endpoint.
    let provider_name = selection.provider_name().unwrap_or_default().to_string();
    let base_url = if provider_name.starts_with("http") {
        provider_name
    } else {
        default_provider_base_url(&provider_name)
    };
    (base_url, model)
}

fn default_provider_base_url(provider_name: &str) -> String {
    let lower = provider_name.to_lowercase();
    if lower.contains("ollama") {
        "http://localhost:11434/v1".to_string()
    } else if lower.contains("llama") {
        "http://localhost:8080/v1".to_string()
    } else {
        provider_name.to_string()
    }
}

/// Write the session file to the session's workspace (SPEC R-UI.11).
/// Best-effort, as before: the choice holds for this session either way.
fn write_session_file(
    state: &crate::state::AppState,
    cfg: &crate::session_config::TuiSessionConfig,
) {
    let Some(dir) = state.workspace_dir() else {
        debug!("No workspace folder: session config not saved");
        return;
    };
    if let Err(e) = cfg.save(&dir) {
        debug!("Failed to save session config: {e}");
    }
}

/// Persist the current session config to the workspace's `.ahma/session.toml`.
fn save_session(state: &mut crate::state::AppState) {
    use crate::session_config::{TuiSessionConfig, WindowLlmConfig, push_recent};

    // Straight off the typed selection. Splitting the *display* label here is
    // what wrote `provider = "no LLM"` and `provider = "profile:<alias>"` into
    // the user's global settings.
    let (provider, model) = match state.llm_selection.as_ref() {
        Some(sel) => (sel.persistable_provider().to_string(), sel.model.clone()),
        None => (String::new(), String::new()),
    };
    push_recent(
        &mut state.recent_llms,
        WindowLlmConfig {
            provider: provider.clone(),
            model: model.clone(),
            provider_url: state.current_provider_url.clone(),
        },
    );
    if cfg!(test) {
        return;
    }

    let cfg = TuiSessionConfig {
        provider: provider.clone(),
        model: model.clone(),
        provider_url: state.current_provider_url.clone(),
        mcp_enabled: state.mcp_enabled,
        active_profile: state.active_profile.clone(),
        window_llms: state.window_llms.clone(),
        recent: state.recent_llms.clone(),
    };

    write_session_file(state, &cfg);

    // Also record the selection globally so the MCP sub-agent (and the next
    // session, in any directory) can reuse the model the user last chose.
    if model_choice_is_saved_to_settings(&state.caps) {
        persist_selected_model_to_settings(&provider, &model, &state.current_provider_url);
    }
}

/// Whether choosing a model also writes it to `~/.ahma/settings.toml`. Only
/// for a session that may give answers which outlive it: a browser session
/// changes no setting (SPEC R-GUI.9), so a model chosen there is used in this
/// workspace and the user's settings stay as they were.
fn model_choice_is_saved_to_settings(caps: &crate::state::Capabilities) -> bool {
    caps.persistent_answers
}

/// Persist the most-recently-selected provider/model to `~/.ahma/settings.toml`
/// (the `[agent]` section). Empty values clear the field. Best-effort: a save
/// failure is logged, never surfaced — the per-project session save is primary.
fn persist_selected_model_to_settings(provider: &str, model: &str, provider_url: &Option<String>) {
    let current = ahma_common::config::AhmaSettings::load();
    let to_opt = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_string());
    let next_provider = to_opt(provider);
    let next_model = to_opt(model);

    // Avoid a needless disk write when nothing changed.
    if current.agent.provider == next_provider
        && current.agent.model == next_model
        && &current.agent.provider_url == provider_url
    {
        return;
    }
    let saved = ahma_common::config::AhmaSettings::update(|s| {
        s.agent.provider = next_provider;
        s.agent.model = next_model;
        s.agent.provider_url = provider_url.clone();
    });
    if let Err(e) = saved {
        debug!("Failed to persist selected model to settings: {e}");
    }
}

// ─── Bridge event handler ─────────────────────────────────────────────────────

/// An `mcp://` provider for a window whose MCP client can answer prompts with
/// its own model (MCP sampling).
///
/// Only a client that declared the `sampling` capability gets one. This used to
/// return a provider for *every* instance — hooks and this TUI included — with
/// invented model names ("Claude 3.5 Sonnet (IDE subscription)"): entries that
/// could never answer, and because one always existed, an LLM was auto-selected
/// and the setup wizard never ran. With sampling the client picks the model;
/// ahma can only state a preference, so the entry says so instead of naming
/// models it cannot promise.
fn virtual_provider_for_instance(
    inst: &ahma_common::hub::InstanceInfo,
) -> Option<ahma_llm_monitor::LocalProvider> {
    if !inst.sampling || inst.kind() != ahma_common::hub::InstanceMode::Worker {
        return None;
    }
    let who = inst.client.as_deref().unwrap_or(&inst.label);
    Some(ahma_llm_monitor::LocalProvider {
        name: format!("{who} (its own model)"),
        base_url: format!("mcp://{}", inst.label),
        models: vec!["client's choice".to_string()],
    })
}

fn rebuild_available_providers(state: &mut crate::state::AppState) {
    let mut combined = state.discovered_providers.clone();
    for inst in &state.active_instances {
        if let Some(virtual_provider) = virtual_provider_for_instance(inst)
            && !combined.iter().any(|p| p.name == virtual_provider.name)
        {
            combined.push(virtual_provider);
        }
    }
    // Merge user-configured providers from ~/.ahma/config.toml so manually-added
    // endpoints (e.g. an OpenAI-protocol cloud added via `/provider add`) are
    // selectable, not just auto-discovered local servers.
    let cfg = ahma_common::config::AhmaConfig::load();
    for p in &cfg.providers {
        if combined
            .iter()
            .any(|c| c.base_url == p.base_url || c.name == p.name)
        {
            continue;
        }
        combined.push(ahma_llm_monitor::LocalProvider {
            name: p.name.clone(),
            base_url: p.base_url.clone(),
            models: vec![p.default_model.clone()],
        });
    }
    state.available_providers = combined;
}

fn handle_instances_updated(
    instances: Vec<ahma_common::hub::InstanceInfo>,
    state: &mut crate::state::AppState,
) {
    state.active_instances = instances;
    rebuild_available_providers(state);
    follow_client_model_availability(state);
}

/// Keep chat on a model that exists (see [`crate::session_config::pick_fallback`]).
///
/// An MCP client's own model is only there while that client is connected.
/// When it goes, chat moves to the most recent model ahma runs itself and says
/// so; when the same client comes back and the user has not picked anything
/// else meanwhile, chat moves back — also said. Nothing here ever happens
/// silently: a model change the user did not make is always announced.
fn follow_client_model_availability(state: &mut crate::state::AppState) {
    use crate::session_config::is_client_model_url;
    let available = |state: &crate::state::AppState, url: &str| {
        state.available_providers.iter().any(|p| p.base_url == url)
    };

    // The displaced client model is back, and we are still on our stand-in.
    if let Some((displaced_sel, displaced_url, stand_in)) = state.displaced_client_model.clone()
        && available(state, &displaced_url)
    {
        if state.llm_selection.as_ref() == Some(&stand_in) {
            let back_to = crate::ui::shorten_llm_label(&displaced_sel.display_label());
            state.llm_selection = Some(displaced_sel);
            state.current_provider_url = Some(displaced_url);
            state.chat.push(crate::state::ChatEntry::Notice {
                text: format!("{back_to} is back — chat switched back to it"),
            });
            save_session(state);
        }
        state.displaced_client_model = None;
        return;
    }

    let Some(url) = state.current_provider_url.clone() else {
        return;
    };
    if !is_client_model_url(&url) || available(state, &url) {
        return;
    }
    let gone = state.llm_label();
    let fallback =
        crate::session_config::pick_fallback(&state.recent_llms, &state.available_providers)
            .cloned();
    let text = match fallback {
        Some(next) => {
            let previous = state.llm_selection.clone();
            let stand_in =
                crate::state::LlmSelection::named(next.provider.clone(), next.model.clone());
            state.llm_selection = Some(stand_in.clone());
            state.current_provider_url = next.provider_url.clone();
            if let Some(previous) = previous {
                state.displaced_client_model = Some((previous, url, stand_in));
            }
            save_session(state);
            format!(
                "{} disconnected — chat switched to {}",
                crate::ui::shorten_llm_label(&gone),
                crate::ui::shorten_llm_label(&state.llm_label())
            )
        }
        None => {
            state.llm_selection = None;
            state.current_provider_url = None;
            format!(
                "{} disconnected and no other model is set up — /connect connects one",
                crate::ui::shorten_llm_label(&gone)
            )
        }
    };
    state.chat.push(crate::state::ChatEntry::Notice { text });
}

/// How often the idle TUI looks for local model servers again.
pub(crate) const PROVIDER_REDISCOVERY_EVERY: std::time::Duration =
    std::time::Duration::from_secs(30);

fn handle_providers_discovered(
    providers: Vec<ahma_llm_monitor::LocalProvider>,
    state: &mut crate::state::AppState,
) {
    // Periodic re-discovery reports the same servers most of the time; only a
    // real change is worth a rebuild (which re-reads config.toml).
    if providers == state.discovered_providers && !state.available_providers.is_empty() {
        return;
    }
    state.discovered_providers = providers.clone();
    rebuild_available_providers(state);
    follow_client_model_availability(state);

    if state.llm_selection.is_none() {
        if let Some(provider) = state.available_providers.first().cloned() {
            auto_select_first_provider(state, &provider);
        }
        return;
    }

    if let Some(current_url) = state.current_provider_url.clone() {
        refresh_current_provider_models(state, &current_url);
    }
}

fn auto_select_first_provider(
    state: &mut crate::state::AppState,
    provider: &ahma_llm_monitor::LocalProvider,
) {
    let model = provider.models.first().cloned().unwrap_or_default();
    state.available_models = provider.models.clone();
    state.current_provider_url = Some(provider.base_url.clone());
    state.llm_selection = Some(crate::state::LlmSelection::named(
        provider.name.clone(),
        model,
    ));
    save_session(state);
}

fn refresh_current_provider_models(state: &mut crate::state::AppState, current_url: &str) {
    let Some(provider) = state
        .available_providers
        .iter()
        .find(|p| p.base_url == current_url)
        .cloned()
    else {
        return;
    };
    state.available_models = provider.models;
    let model = state.selected_model();
    if !model.is_empty() {
        state.llm_selection = Some(crate::state::LlmSelection::named(
            provider.name.clone(),
            model,
        ));
    }
}

fn handle_model_refreshed(
    base_url: String,
    models: Vec<String>,
    state: &mut crate::state::AppState,
) {
    if state
        .setup_pending
        .as_ref()
        .is_some_and(|p| !p.connected && p.base_url == base_url)
    {
        handle_setup_models(models, state);
        return;
    }
    if let Some(provider) = state
        .available_providers
        .iter_mut()
        .find(|p| p.base_url == base_url)
    {
        provider.models = models.clone();
    }

    if state.current_provider_url.as_deref() == Some(base_url.as_str()) && !models.is_empty() {
        state.available_models = models.clone();
        // Only a refresh the user asked for (picking a provider, opening an
        // empty model list) opens the picker; a background one must not
        // steal focus from whatever they are doing now.
        if std::mem::take(&mut state.model_picker_requested) {
            open_model_picker(state);
        }
    }
}

/// Build the pending window that will execute one decomposed step. A step is
/// either a shell command or an LLM call, and that single flag decides the
/// label, the payload and whether a model is recorded.
fn window_from_step(
    win_id: usize,
    step: &crate::llm_bridge::ParsedStep,
    state: &crate::state::AppState,
) -> crate::state::TuiWindow {
    use crate::state::WindowRunner;
    // A shell step is a model-written command: it runs in the sandbox like
    // every other agent command, never in the host shell (SPEC R24.14).
    let runner = if step.r#type.as_str() == "shell_command" {
        WindowRunner::Sandboxed
    } else {
        WindowRunner::Llm
    };

    let (label, command, llm_model) = if runner == WindowRunner::Sandboxed {
        (
            format!(
                "Command: {} in {}",
                step.command.as_deref().unwrap_or(&step.task),
                crate::ui::shorten_path(&state.workspace, 20)
            ),
            step.command.clone().unwrap_or_else(|| step.task.clone()),
            None,
        )
    } else {
        (
            format!("LLM Call (model: {})", state.selected_model()),
            step.instructions
                .clone()
                .unwrap_or_else(|| step.task.clone()),
            Some(state.selected_model()),
        )
    };

    crate::state::TuiWindow {
        id: win_id,
        label,
        status: crate::state::WindowStatus::Pending,
        content: vec![crate::state::WindowLine::start(format!(
            "Task: {}",
            step.task
        ))],
        collapsed: false,
        finished_at: None,
        duration_ms: None,
        last_output_at: None,
        runner,
        command,
        working_dir: state.workspace.clone(),
        llm_model,
        visible: true,
        abort_tx: std::sync::Arc::new(tokio::sync::Mutex::new(None)),
        op_id: None,
    }
}

fn handle_decomposed_event(
    steps: Vec<crate::llm_bridge::ParsedStep>,
    state: &mut crate::state::AppState,
) {
    for step in steps {
        let win_id = state.next_window_id;
        state.next_window_id = (state.next_window_id + 1) % 100;

        let w = window_from_step(win_id, &step, state);
        state.windows.push(w);
        if state.windows.len() > 100 {
            state.windows.remove(0);
        }
    }

    run_next_pending_window(state);
}

fn handle_window_output_event(window_id: usize, line: String, state: &mut crate::state::AppState) {
    if let Some(w) = state.windows.iter_mut().find(|w| w.id == window_id) {
        if w.is_cli() {
            w.content.push(crate::state::WindowLine::output(line));
        } else {
            append_multiline_window_output(&mut w.content, &line);
        }
    }
}

/// Appends `line` to `content`, splitting on embedded newlines so that each
/// resulting segment becomes its own entry (continuing the last existing
/// entry rather than starting a fresh one for the first segment).
fn append_multiline_window_output(content: &mut Vec<crate::state::WindowLine>, line: &str) {
    use crate::state::LineKind;
    // Continue the previous line only when it is actually output; appending a
    // stdout fragment onto the "Starting …" header would corrupt both.
    if !matches!(content.last().map(|l| &l.kind), Some(LineKind::Output)) {
        content.push(crate::state::WindowLine::output(String::new()));
    }
    let parts: Vec<&str> = line.split('\n').collect();
    if let Some(last) = content.last_mut() {
        last.text.push_str(parts[0]);
    }
    for part in parts.iter().skip(1) {
        content.push(crate::state::WindowLine::output(*part));
    }
}

fn handle_window_finished_event(
    window_id: usize,
    success: bool,
    summary: String,
    state: &mut crate::state::AppState,
) {
    let Some(w) = state.windows.iter_mut().find(|w| w.id == window_id) else {
        return;
    };
    // A sandboxed step is finished by its operation (`settle_bound_steps`),
    // and the tool's reply can arrive after that: the same end, which must not
    // move the plan on a second time.
    if w.runner == crate::state::WindowRunner::Sandboxed
        && !matches!(
            w.status,
            crate::state::WindowStatus::Running | crate::state::WindowStatus::Pending
        )
    {
        return;
    }
    w.status = if success {
        crate::state::WindowStatus::Finished
    } else {
        crate::state::WindowStatus::Error
    };
    w.content
        .push(crate::state::WindowLine::end(w.status, summary));
    w.finished_at = Some(std::time::Instant::now());
    // Only a plan step moves the plan on; a `!` command finishing is not the
    // end of a step.
    if w.runner.is_step() {
        advance_steps(success, state);
    }
}

/// After a `#goal` step ends: start the next one, or, when it failed, cancel
/// the rest of the plan.
fn advance_steps(success: bool, state: &mut crate::state::AppState) {
    if success {
        run_next_pending_window(state);
    } else {
        cancel_pending_windows(state);
    }
}

/// Bind `op` to the sandboxed step that started it, if one is running and
/// not yet bound: the same command, where it ran, and started by this
/// session's own agent tool client. The hub reports an operation before the
/// tool's reply names it, and one that ends inside the inline window is never
/// named, so without this the step and the operation would be two cards.
fn claim_for_running_step(
    op: &crate::state::Operation,
    windows: &mut [crate::state::TuiWindow],
) -> bool {
    use crate::state::{WindowRunner, WindowStatus};
    let ours = matches!(
        op.origin.as_deref(),
        Some(ahma_core::agent::AGENT_TOOL_CLIENT) | Some("ahma-tui")
    );
    let (Some(command), Some(cwd)) = (op.command.as_deref(), op.cwd.as_deref()) else {
        return false;
    };
    if !ours {
        return false;
    }
    let Some(step) = windows.iter_mut().find(|w| {
        w.runner == WindowRunner::Sandboxed
            && w.status == WindowStatus::Running
            && w.op_id.is_none()
            && w.working_dir == cwd
            && reports_the_command(command, &w.command)
    }) else {
        return false;
    };
    step.op_id = Some(op.id.clone());
    true
}

/// Whether `reported`, the command the hub names an operation by, is the
/// command a step wrote as `written`. A server reports a command with its
/// secrets removed (root SPEC R-LOG.8), so the step's own line is compared in
/// that form; a server that predates the rule reports the line as written.
fn reports_the_command(reported: &str, written: &str) -> bool {
    let (reported, written) = (reported.trim(), written.trim());
    reported == written || reported == ahma_mcp::operation_monitor::recorded_command(written)
}

/// A `#goal` step that has not started yet. A bound step already has its
/// operation; a mirror's `Pending` is an agent's queued operation, which only
/// its own server may start (SPEC R24.14).
fn is_unstarted_step(w: &crate::state::TuiWindow) -> bool {
    w.status == crate::state::WindowStatus::Pending && w.runner.is_step() && w.op_id.is_none()
}

/// Marks every step that has not started as `Cancelled`, used to cascade a
/// failure to the rest of the plan.
fn cancel_pending_windows(state: &mut crate::state::AppState) {
    for w in &mut state.windows {
        if is_unstarted_step(w) {
            w.status = crate::state::WindowStatus::Cancelled;
            w.finished_at = Some(std::time::Instant::now());
        }
    }
}

/// Merge freshly discovered external MCP tools into the active tools list,
/// deduping by name and re-sorting, then notify the user in chat.
fn handle_external_tools_refreshed(
    manager: crate::mcp_connections::McpConnectionManager,
    state: &mut crate::state::AppState,
) {
    state.mcp_connections = manager;
    let mut merged = state.tools_list.clone();
    for tool in state.mcp_connections.aggregate_tools() {
        if !merged.iter().any(|existing| existing.name == tool.name) {
            merged.push(tool);
        }
    }
    merged.sort_by(|a, b| a.name.cmp(&b.name));
    state.tools_list = merged;
    refresh_tool_marks(state);
    push_assistant_message(state, "External MCP tools refreshed.");
}

/// Build an `ApprovalGate` for a requested tool call and hand it to
/// `AppState::request_approval`. Shared by the hub (`SourceEvent`)
/// and in-process (`BridgeEvent`) approval-request paths, which differ only
/// in whether a responder channel is present.
fn request_tool_approval(
    state: &mut crate::state::AppState,
    id: String,
    tool: String,
    args: String,
    workspace: Option<String>,
    responder: Option<tokio::sync::oneshot::Sender<bool>>,
) {
    // Both of these ask the shared approvals mechanism. The preview used to be
    // decided here by a substring guess on the tool name, which could not work
    // for tools ahma does not define (MTDF custom tools) and defaulted to
    // hiding the arguments — the unsafe direction for a prompt whose whole job
    // is to let the operator see what they are authorising.
    let diff = ahma_core::approvals::argument_preview(&tool, &args);
    if let Some(turn) = state.turn.as_mut() {
        turn.enter(crate::state::TurnPhase::AwaitingYou);
    }
    // Grants are keyed by the workspace the *agent* checks; fall back to ours
    // only for a peer too old to say which that is.
    let workspace = workspace.unwrap_or_else(|| state.workspace.clone());
    let note = ahma_core::approvals::reask_note(std::path::Path::new(&workspace), &tool);
    state.request_approval(
        crate::state::ApprovalGate::new(id, tool.clone(), format!("Execute tool {tool}"))
            .with_workspace(workspace)
            .with_note(note)
            .with_diff(diff),
        responder,
    );
}

/// Ask the selected model for a recommendation on a pending grant prompt
/// (SPEC R-PERM.8). Evidence only, time-boxed, fail-quiet: the modal is
/// complete without it, and the answer is shown as advice beside the keys.
/// Skipped when the setting is off, no model is selected, or the model is a
/// client's own (`mcp://`), which would route through the asking agent.
fn spawn_grant_advisor(
    state: &crate::state::AppState,
    request: ahma_common::scope_grant::ScopeGrantRequest,
) {
    let settings = ahma_common::config::AhmaSettings::load();
    if !settings.permissions.advisor {
        return;
    }
    let (base_url, model) = parse_llm_selection(state);
    if base_url.is_empty() || model.is_empty() || base_url.starts_with("mcp://") {
        return;
    }
    let Some(tx) = state.bridge_tx.clone() else {
        return;
    };
    let budget = std::time::Duration::from_secs(settings.permissions.advisor_timeout_secs.max(1));
    tokio::spawn(async move {
        let client = crate::llm_bridge::build_configured_client(base_url, model);
        let advice = ahma_core::advisor::advise(&client, &request, budget).await;
        let _ = tx
            .send(crate::llm_bridge::BridgeEvent::GrantAdvice {
                decision_id: request.decision_id,
                advice,
            })
            .await;
    });
}

pub(crate) fn handle_bridge_event(
    event: crate::llm_bridge::BridgeEvent,
    state: &mut crate::state::AppState,
) {
    use crate::llm_bridge::BridgeEvent;
    use crate::state::ChatEntry;

    // Any server signal that the turn is alive and more is coming advances the
    // liveness panel in front of the `ahma` response line; the panel's motion
    // direction follows the turn state (thinking shimmers, streaming rains,
    // tool dispatch scrolls right). Done/Error clear it back to blanks below.
    match &event {
        BridgeEvent::ToolCallStarted { .. } => {
            state.mark_stream_activity(crate::state::LivenessState::ToolWait)
        }
        BridgeEvent::ToolCallFinished { .. } => {
            // The result is back; the model resumes processing it.
            state.mark_stream_activity(crate::state::LivenessState::Thinking)
        }
        _ => {}
    }

    match event {
        BridgeEvent::Error(msg) => {
            state.chat.push(ChatEntry::Assistant {
                content: format!("Error: {msg}"),
                streaming: false,
            });
            state.chat_scroll = 0;
        }
        BridgeEvent::TurnSendFailed(msg) => end_turn_with_error(state, &msg, true),
        BridgeEvent::GrantAdvice {
            decision_id,
            advice,
        } => {
            if let Some(gate) = state
                .scope_grant
                .iter_mut()
                .chain(state.scope_grant_queue.iter_mut())
                .find(|g| g.decision_id == decision_id)
            {
                gate.advice = advice;
            }
        }
        BridgeEvent::SetupAdvice { identity, advice } => {
            state.setup_view.set_advice(&identity, advice);
        }
        BridgeEvent::Decomposed { steps } => {
            handle_decomposed_event(steps, state);
        }
        BridgeEvent::WindowOutput { window_id, line } => {
            handle_window_output_event(window_id, line, state);
        }
        BridgeEvent::WindowFinished {
            window_id,
            success,
            summary,
        } => {
            handle_window_finished_event(window_id, success, summary, state);
        }
        BridgeEvent::WindowOperation { window_id, op_id } => {
            bind_step_to_operation(window_id, op_id, state);
        }
        BridgeEvent::ToolCallStarted { id, name, args } => {
            // Name the chat line the same way the monitor names its rows: by what
            // was actually run (SPEC R24.7). A column of identical
            // `run_terminal_command` lines tells the user nothing about their own
            // session — `cargo nextest run -p ahma_core` tells them everything.
            let title = serde_json::from_str::<serde_json::Value>(&args)
                .ok()
                .map(|v| ahma_common::op_identity::title_for_value(&name, Some(&v)))
                .unwrap_or_else(|| name.clone());
            state.chat.start_tool_call(id, title, args);
            state.chat_scroll = 0;
        }
        BridgeEvent::ToolCallFinished { id, result, failed } => {
            state.chat.finish_tool_call(&id, result, failed);
            state.chat_scroll = 0;
        }
        BridgeEvent::ProvidersDiscovered(providers) => {
            handle_providers_discovered(providers, state);
        }
        BridgeEvent::ModelsRefreshed { base_url, models } => {
            handle_model_refreshed(base_url, models, state);
        }
        BridgeEvent::ExternalToolsRefreshed { manager } => {
            handle_external_tools_refreshed(manager, state);
        }
        BridgeEvent::SessionEstablished { session_id } => {
            state.session_id = Some(session_id);
        }
        BridgeEvent::FilesAnswered { id, result } => {
            // A view closed since it asked has no use for the answer. Ids
            // are the process's, so the Files view and the `@` picker cannot
            // take each other's.
            match &mut state.modal {
                crate::state::ModalState::Files(files) => files.answer(id, result),
                crate::state::ModalState::Mention(_) => answer_mention(state, id, result),
                _ => {}
            }
        }
    }
}

fn clean_up_summary(summary: &str) -> String {
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(summary) {
        if let Some(msg) = val.get("message").and_then(|v| v.as_str()) {
            return msg.to_string();
        }
        if let Some(err) = val.get("error").and_then(|v| v.as_str()) {
            return err.to_string();
        }
    }
    if summary.starts_with('"') && summary.ends_with('"') && summary.len() >= 2 {
        return summary[1..summary.len() - 1].to_string();
    }
    summary.to_string()
}

fn extract_args_summary(tool_name: &str, description: &str) -> Option<String> {
    let start_idx = description.find('{')?;
    let end_idx = description.rfind('}')?;
    if start_idx >= end_idx {
        return None;
    }
    let val = serde_json::from_str::<serde_json::Value>(&description[start_idx..=end_idx]).ok()?;
    let obj = val.as_object()?;
    if tool_name == "run_terminal_command" {
        obj.get("command")
            .and_then(|v| v.as_str())
            .map(|cmd| format!("command: {cmd}"))
    } else {
        format_generic_args_summary(obj)
    }
}

/// Render every argument except the plumbing-only ones (`working_directory`,
/// `working_dir`, `synchronous`) as `key=value`, joined by `, `. Split out of
/// `extract_args_summary` so its non-`run_terminal_command` branch reads as
/// one call.
fn format_generic_args_summary(obj: &serde_json::Map<String, serde_json::Value>) -> Option<String> {
    let parts: Vec<String> = obj
        .iter()
        .filter(|(k, _)| *k != "working_directory" && *k != "working_dir" && *k != "synchronous")
        .map(|(k, v)| {
            let val_str = match v {
                serde_json::Value::String(s) => s.clone(),
                _ => v.to_string(),
            };
            format!("{k}={val_str}")
        })
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(", "))
    }
}

fn format_friendly_start(op: &crate::state::Operation) -> String {
    let time_str = op.started_time.strftime("%H:%M:%S").to_string();
    // When the wire carried the real command it is already shown in the
    // window's `$` header — a bare timestamp is enough here. The parsed args
    // summary is only a fallback for pre-R24.7 servers.
    if op.command.is_some() {
        return format!("Started at {time_str}");
    }
    let display = op.display_name();
    // A display name other than the raw tool name already carries the parsed
    // command — repeating it as an args summary would print it twice.
    let args_summary = if display == op.tool_name {
        extract_args_summary(&op.tool_name, &op.description).unwrap_or_default()
    } else {
        String::new()
    };
    if args_summary.is_empty() {
        format!("Starting {display} at {time_str}")
    } else {
        format!("Starting {display} ({args_summary}) at {time_str}")
    }
}

fn format_friendly_end(op: &crate::state::Operation) -> String {
    // Via the shared identity mechanism (SPEC R24.7) rather than a local match:
    // the local one had a `_` arm that swallowed `Denied` and announced a
    // refused write as "Finished".
    let status_str = op.identity().outcome.friendly_phrase();

    let duration_str = if let Some(ms) = op.duration_ms {
        if ms < 1000 {
            format!("{ms}ms")
        } else {
            format!("{:.2}s", ms as f64 / 1000.0)
        }
    } else {
        op.elapsed_display()
    };

    let mut end_text = format!("{status_str} in {duration_str}");

    if let Some(summary) = &op.result_summary {
        let clean_summary = clean_up_summary(summary);
        if !clean_summary.is_empty() {
            end_text.push_str(&format!(": {clean_summary}"));
        }
    }

    end_text
}

/// Build the full window content for an operation: friendly start line,
/// live output tail (streamed as the command runs), and — once terminal —
/// a separator plus a friendly result line.
fn window_content_for(
    op: &crate::state::Operation,
    unicode: bool,
) -> Vec<crate::state::WindowLine> {
    // The complement of `is_terminal`, not a third list of variants: an eighth
    // OpStatus would otherwise have to be added here, in ui.rs, and in
    // `is_terminal`, with nothing catching a disagreement.
    let is_live = !op.status.is_terminal();

    let mut content = Vec::with_capacity(op.stdout_tail.len() + 3);
    content.push(crate::state::WindowLine::start(format_friendly_start(op)));

    // Live output tail — the command's stdout/stderr as it streams in.
    content.extend(op.stdout_tail.iter().map(crate::state::WindowLine::output));

    if is_live {
        content.push(crate::state::WindowLine::live_edge());
    } else {
        let sep = if unicode {
            "────────────────────────────────────────"
        } else {
            "----------------------------------------"
        };
        content.push(crate::state::WindowLine::separator(sep));
        content.push(crate::state::WindowLine::end(
            window_status_for(op),
            format_friendly_end(op),
        ));
    }
    content
}

fn window_status_for(op: &crate::state::Operation) -> crate::state::WindowStatus {
    use crate::state::{OpStatus, WindowStatus};
    match op.status {
        OpStatus::Running => WindowStatus::Running,
        OpStatus::Pending | OpStatus::Waiting => WindowStatus::Pending,
        OpStatus::Succeeded => WindowStatus::Finished,
        OpStatus::Failed | OpStatus::Denied => WindowStatus::Error,
        // Cancelled, not Error: an interrupted operation was not observed to
        // fail, and colouring it red would assert something we do not know.
        OpStatus::Cancelled | OpStatus::Interrupted => WindowStatus::Cancelled,
    }
}

/// Whether cards from several distinct instances currently interleave. With a
/// single active instance the per-card instance suffix is pure repetition.
fn has_multiple_instances(ops: &[crate::state::Operation]) -> bool {
    let distinct: std::collections::HashSet<&str> = ops
        .iter()
        .map(|o| o.instance_label.as_deref().unwrap_or("local"))
        .collect();
    distinct.len() > 1
}

/// The window label: the operation's human title (`display_name`, SPEC R24.7).
/// The owning instance is appended only when more than one instance is active —
/// in a single-instance session the suffix would repeat on every card.
fn window_label_for(op: &crate::state::Operation, multi_instance: bool) -> String {
    let name = op.display_name();
    match (&op.instance_label, multi_instance) {
        (Some(instance), true) => format!("{name} ({instance})"),
        _ => name,
    }
}

fn update_existing_window(
    w: &mut crate::state::TuiWindow,
    op: &crate::state::Operation,
    unicode: bool,
    multi_instance: bool,
) {
    w.status = window_status_for(op);

    if op.status != crate::state::OpStatus::Running
        && op.status != crate::state::OpStatus::Pending
        && op.status != crate::state::OpStatus::Waiting
        && w.finished_at.is_none()
    {
        w.finished_at = Some(std::time::Instant::now());
    }

    // The server-computed title/command can arrive on a later upsert than the
    // one that materialised the window — refresh identity, not just content.
    w.label = window_label_for(op, multi_instance);
    w.command = op.command.clone().unwrap_or_else(|| op.display_name());
    w.duration_ms = op.duration_ms;
    w.last_output_at = op.last_output_at;
    w.content = window_content_for(op, unicode);
}

fn build_new_window(
    op: &crate::state::Operation,
    state: &mut crate::state::AppState,
    multi_instance: bool,
) -> crate::state::TuiWindow {
    let win_id = state.next_window_id;
    state.next_window_id = (state.next_window_id + 1) % 100;

    let label = window_label_for(op, multi_instance);

    let status = window_status_for(op);
    let content = window_content_for(op, state.unicode);

    let (abort_tx, abort_rx) = tokio::sync::oneshot::channel::<()>();
    let op_id = op.id.clone();
    let bridge_tx = state.bridge_tx.clone();
    let mcp_config = mcp_chat_config(state);

    tokio::spawn(async move {
        if let Ok(()) = abort_rx.await
            && let Some(tx) = bridge_tx
        {
            crate::llm_bridge::spawn_tool_call_task(
                "cancel".to_string(),
                serde_json::json!({ "id": op_id }),
                mcp_config,
                tx,
            );
        }
    });

    crate::state::TuiWindow {
        id: win_id,
        label,
        status,
        content,
        collapsed: false,
        finished_at: if op.status != crate::state::OpStatus::Running
            && op.status != crate::state::OpStatus::Pending
            && op.status != crate::state::OpStatus::Waiting
        {
            Some(std::time::Instant::now())
        } else {
            None
        },
        duration_ms: op.duration_ms,
        last_output_at: op.last_output_at,
        runner: crate::state::WindowRunner::Mirror,
        command: op.command.clone().unwrap_or_else(|| op.display_name()),
        working_dir: op.cwd.clone().unwrap_or_else(|| state.workspace.clone()),
        llm_model: None,
        visible: true,
        abort_tx: std::sync::Arc::new(tokio::sync::Mutex::new(Some(abort_tx))),
        op_id: Some(op.id.clone()),
    }
}

fn sync_operations_to_windows(state: &mut crate::state::AppState) {
    let mut to_add = Vec::new();
    // Moved out and put back rather than cloned: this runs on every operation
    // state change, and each `Operation` carries a stdout tail of up to
    // STDOUT_TAIL_CAP lines. None of the helpers below read `state.operations`,
    // so the borrow split costs nothing.
    let ops = std::mem::take(&mut state.operations);

    let multi_instance = has_multiple_instances(&ops);

    for op in &ops {
        if let Some(w) = state
            .windows
            .iter_mut()
            .find(|w| w.op_id.as_deref() == Some(&op.id))
        {
            // A bound step is brought up to date by `settle_bound_steps`,
            // which also moves the plan on when it ends.
            if w.runner != crate::state::WindowRunner::Sandboxed {
                update_existing_window(w, op, state.unicode, multi_instance);
            }
        } else if claim_for_running_step(op, &mut state.windows) {
            // The step's own card follows this operation from now on.
        } else if !state.window_suppressed_by_clear(op) {
            let w = build_new_window(op, state, multi_instance);
            to_add.push(w);
        }
    }

    state.operations = ops;

    for w in to_add {
        state.windows.push(w);
        if state.windows.len() > 100 {
            state.windows.remove(0);
        }
    }
    settle_bound_steps(state);
}

// ─── Source event handler ────────────────────────────────────────────────────

fn handle_event_tools_list_updated(
    tools: Vec<crate::mcp_connections::ToolInfo>,
    state: &mut crate::state::AppState,
) {
    let mut merged = tools;
    for t in state.mcp_connections.aggregate_tools() {
        if !merged.iter().any(|existing| existing.name == t.name) {
            merged.push(t);
        }
    }
    merged.sort_by(|a, b| a.name.cmp(&b.name));
    state.tools_list = merged;
    refresh_tool_marks(state);
}

fn handle_event_log_files_updated(
    files: Vec<crate::state::LogFileInfo>,
    state: &mut crate::state::AppState,
) {
    state.log_files = files;
    // A question about a log that is gone, or whose link now points somewhere
    // else, is about nothing: take it back.
    if let Some(ask) = &state.log_link_ask
        && !state
            .log_files
            .iter()
            .any(|f| ask.is_about(f) && !f.is_approved)
    {
        state.log_link_ask = None;
    }
    if state.active_log_file.is_none() && !state.log_files.is_empty() {
        // Default to first file
        let first = state.log_files[0].name.clone();
        state.active_log_file = Some(first.clone());
        if let Some(ref tx) = state.mcp_source_tx {
            let _ = tx.try_send(crate::mcp_source::McpSourceCommand::SetActiveFile(Some(
                first,
            )));
        }
    }
}

fn handle_event_log_lines_updated(
    file: String,
    content: String,
    append: bool,
    state: &mut crate::state::AppState,
) {
    if Some(&file) != state.active_log_file.as_ref() {
        return;
    }

    // The cumulative counter drives the log title's rain panel: each
    // arriving line advances the animation one frame, so pour rate shows
    // arrival rate.
    state.log_lines_total = state
        .log_lines_total
        .wrapping_add(content.lines().count() as u64);
    if append {
        append_active_log_lines(&mut state.active_log_lines, &content);
    } else {
        state.active_log_lines = content.lines().map(String::from).collect();
    }
}

/// Append `content`'s lines to the active log tail, then drop the oldest
/// lines past the 2000-line cap. Split out of `handle_event_log_lines_updated`
/// so its `append` branch reads as one call instead of a nested loop-plus-if.
fn append_active_log_lines(active_log_lines: &mut Vec<String>, content: &str) {
    for line in content.lines() {
        active_log_lines.push(line.to_string());
    }
    if active_log_lines.len() > 2000 {
        let drain_len = active_log_lines.len() - 2000;
        active_log_lines.drain(0..drain_len);
    }
}

pub(crate) fn handle_source_event(
    event: crate::mcp_source::SourceEvent,
    state: &mut crate::state::AppState,
) {
    use crate::mcp_source::SourceEvent;
    match event {
        SourceEvent::HealthChanged { healthy } => state.set_server_healthy(healthy),
        SourceEvent::HubHealthChanged { healthy } => {
            state.set_hub_healthy(healthy);
            if let Some(ref tx) = state.mcp_source_tx {
                let _ = tx.try_send(crate::mcp_source::McpSourceCommand::SetHubHealthy(healthy));
            }
            // The hub can carry an answer now: ask what the TUI was opened
            // with (SPEC R-DOCTOR.12).
            if healthy && let Some(command) = state.pending_command.take() {
                dispatch_nav_command(&command, state);
            }
        }
        SourceEvent::OperationsUpdated { ops } => {
            for op in ops {
                state.upsert_operation(op);
            }
            sync_operations_to_windows(state);
            maybe_auto_open_task_view(state);
        }
        SourceEvent::OperationOutput {
            instance_id,
            op_id,
            line,
            is_stderr: _,
        } => {
            handle_operation_output(state, instance_id, &op_id, line);
        }
        SourceEvent::AiActivity(entry) => state.push_activity(entry),
        SourceEvent::LogLine(entry) => state.push_log(entry),
        SourceEvent::ToolsListUpdated { tools } => {
            handle_event_tools_list_updated(tools, state);
        }
        SourceEvent::SessionId { id } => {
            state.session_id = if id.is_empty() { None } else { Some(id) };
        }
        SourceEvent::LogFilesUpdated { files } => {
            handle_event_log_files_updated(files, state);
        }
        SourceEvent::LogLinesUpdated {
            file,
            content,
            append,
        } => {
            handle_event_log_lines_updated(file, content, append, state);
        }
        SourceEvent::InstancesUpdated { instances } => {
            handle_instances_updated(instances, state);
        }
        SourceEvent::SandboxStatus { .. }
        | SourceEvent::SandboxScope { .. }
        | SourceEvent::SandboxFailed { .. } => {
            handle_source_sandbox_event(event, state);
        }
        SourceEvent::ApprovalRequested { .. }
        | SourceEvent::ScopeGrantRequested { .. }
        | SourceEvent::ScopeGrantDismiss { .. }
        | SourceEvent::WebApprovalRequested { .. }
        | SourceEvent::WebApprovalDismiss { .. } => {
            handle_source_gate_event(event, state);
        }
        SourceEvent::ChatToken { .. }
        | SourceEvent::ChatThinking { .. }
        | SourceEvent::AgentDone
        | SourceEvent::AgentError { .. }
        | SourceEvent::Usage { .. }
        | SourceEvent::ToolCallStarted { .. }
        | SourceEvent::ToolCallFinished { .. }
        | SourceEvent::Truncated { .. }
        | SourceEvent::ChatStatus { .. } => {
            handle_source_chat_event(event, state);
        }
        // Marked with the turn it belongs to. It is this session's only
        // while its own turn has that id: otherwise it is another surface's
        // reply, or the late end of a turn cancelled here (SPEC R-HUB.15).
        SourceEvent::ForTurn { turn_id, event } => {
            if state.turn.as_ref().is_some_and(|turn| turn.id == turn_id) {
                handle_source_event(*event, state);
            } else {
                tracing::debug!("event for another chat turn, ignored: {event:?}");
            }
        }
    }
}

fn handle_source_sandbox_event(
    event: crate::mcp_source::SourceEvent,
    state: &mut crate::state::AppState,
) {
    use crate::mcp_source::SourceEvent;
    match event {
        SourceEvent::SandboxStatus { status } => state.sandbox_status = status,
        SourceEvent::SandboxScope { scope } => {
            state.sandbox_failed_reason = None;
            state.sandbox_scope = Some(scope);
        }
        SourceEvent::SandboxFailed { error } => {
            state.sandbox_status = crate::state::SandboxAuthority::Failed;
            state.sandbox_failed_reason = Some(error.clone());
            state.push_log(crate::state::LogEntry {
                timestamp: ahma_common::timestamp::local_now(),
                level: crate::state::LogLevel::Error,
                message: format!(
                    "Sandbox configuration FAILED: {error} — tool calls are refused until a \
                     scope locks. See /scope for details; fix the scope source (open a \
                     workspace folder, pass --sandbox-scope, or configure [sandbox] \
                     container_root) and restart."
                ),
            });
        }
        _ => {}
    }
}

fn handle_source_gate_event(
    event: crate::mcp_source::SourceEvent,
    state: &mut crate::state::AppState,
) {
    use crate::mcp_source::SourceEvent;
    match event {
        SourceEvent::ApprovalRequested {
            id,
            tool,
            args,
            workspace,
        } => request_tool_approval(state, id, tool, args, workspace, None),
        SourceEvent::ScopeGrantRequested { request } => enqueue_scope_grant(state, request),
        SourceEvent::ScopeGrantDismiss { decision_id } => dismiss_scope_grant(state, &decision_id),
        SourceEvent::WebApprovalRequested { request } => enqueue_web_approval(state, request),
        SourceEvent::WebApprovalDismiss { decision_id } => {
            dismiss_web_approval(state, &decision_id)
        }
        _ => {}
    }
}

fn enqueue_scope_grant(
    state: &mut crate::state::AppState,
    request: ahma_common::scope_grant::ScopeGrantRequest,
) {
    let known = state
        .scope_grant
        .iter()
        .chain(state.scope_grant_queue.iter())
        .any(|g| g.decision_id == request.decision_id);
    if known {
        return;
    }
    let mut gate = crate::state::ScopeGrantGate::from_request(request.clone());
    gate.restart_arming(state.caps.wait_for_presentation);
    if state.scope_grant.is_none() {
        state.scope_grant = Some(gate);
    } else {
        state.scope_grant_queue.push_back(gate);
    }
    spawn_grant_advisor(state, request);
}

fn dismiss_scope_grant(state: &mut crate::state::AppState, decision_id: &str) {
    if state
        .scope_grant
        .as_ref()
        .is_some_and(|g| g.decision_id == decision_id)
    {
        show_next_scope_grant(state);
    } else {
        state
            .scope_grant_queue
            .retain(|g| g.decision_id != decision_id);
    }
}

fn enqueue_web_approval(
    state: &mut crate::state::AppState,
    request: ahma_common::web_approval::WebApprovalRequest,
) {
    // Same queue rule as scope grants: a repeat is ignored, and a new
    // question waits behind the open one instead of replacing it.
    let known = state
        .web_approval
        .iter()
        .chain(state.web_approval_queue.iter())
        .any(|g| g.decision_id == request.decision_id);
    if known {
        return;
    }
    let mut gate = crate::state::WebApprovalGate::from_request(request);
    gate.restart_arming(state.caps.wait_for_presentation);
    if state.web_approval.is_none() {
        state.web_approval = Some(gate);
    } else {
        state.web_approval_queue.push_back(gate);
    }
}

fn dismiss_web_approval(state: &mut crate::state::AppState, decision_id: &str) {
    if state
        .web_approval
        .as_ref()
        .is_some_and(|g| g.decision_id == decision_id)
    {
        show_next_web_approval(state);
    } else {
        state
            .web_approval_queue
            .retain(|g| g.decision_id != decision_id);
    }
}

/// Where this window's transcript is saved: keyed by the window's durable
/// identity (client and workspace), not the per-session instance id, so the
/// next session of the same client in the same workspace finds it.
fn transcript_path(state: &crate::state::AppState, home: &std::path::Path) -> std::path::PathBuf {
    // This terminal's own chat is per workspace, like every other window.
    let key = if state.chat_key.is_empty() {
        format!("ahma-tui@{}", state.workspace)
    } else {
        state.window_llm_key(&state.chat_key)
    };
    crate::transcripts::path_for(&crate::transcripts::dir_for(home), &key)
}

/// Save the current window's transcript after a finished turn. Best-effort,
/// on the blocking pool.
fn save_transcript(state: &crate::state::AppState) {
    if cfg!(test) {
        return;
    }
    let Some(home) = ahma_common::config::ahma_home_dir() else {
        return;
    };
    let path = transcript_path(state, &home);
    let entries = crate::transcripts::to_saved(&state.chat);
    if entries.is_empty() {
        return;
    }
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn_blocking(move || {
            if let Err(e) = crate::transcripts::save(&path, &entries) {
                debug!("Failed to save transcript {}: {e}", path.display());
            }
        });
    }
}

/// `/resume`: bring back this window's saved conversation.
fn resume_transcript(state: &mut crate::state::AppState, home: &std::path::Path) {
    if state.turn.is_some() {
        set_footer_hint(state, "A reply is still coming — Esc cancels it first");
        return;
    }
    let path = transcript_path(state, home);
    match crate::transcripts::load(&path) {
        Ok(Some(entries)) => {
            let n = entries.len();
            state.chat = crate::transcripts::from_saved(entries);
            *state.chat_rows_cache.borrow_mut() = crate::state::ChatRowsCache::default();
            state.chat_scroll = 0;
            state.chat_open = true;
            set_footer_hint(
                state,
                format!("Resumed {n} messages from {}", path.display()),
            );
        }
        Ok(None) => push_assistant_message(
            state,
            format!(
                "No saved conversation for this window yet ({}).",
                path.display()
            ),
        ),
        Err(e) => push_assistant_message(state, format!("Could not read {}: {e}", path.display())),
    }
}

/// Append one line per finished turn to the active agent profile's transcript
/// log, when a profile is active. Best-effort, on the blocking pool (no
/// blocking I/O on the event loop).
fn append_profile_transcript(state: &crate::state::AppState) {
    // Under the session's workspace, not the current directory (SPEC R-UI.11).
    if let Some(profile) = &state.active_profile
        && let Some(dir) = state.workspace_dir()
    {
        let payload = serde_json::json!({
            "timestamp": ahma_common::timestamp::rfc3339_local_now(),
            "chat_entries": state.chat.entries().len(),
            "model": state.selected_model(),
        });
        // Blocking file append must not run on the async event loop
        // (repo rule: no blocking I/O in async context) — hand it to
        // the blocking pool; best-effort, as before.
        let profile = profile.clone();
        tokio::task::spawn_blocking(move || {
            let _ = crate::agent_config::append_transcript_entry(&dir, &profile, &payload);
        });
    }
}

fn handle_source_chat_event(
    event: crate::mcp_source::SourceEvent,
    state: &mut crate::state::AppState,
) {
    use crate::mcp_source::SourceEvent;
    // Stream events belong to the turn this TUI started. With none in flight
    // they are another TUI's turn (the hub broadcasts to every subscriber) or
    // late output from a turn just cancelled here. One marked with another
    // turn's id never gets this far (`SourceEvent::ForTurn`); what arrives
    // unmarked is from a worker that predates the mark, and is taken as it
    // always was.
    let Some(turn) = state.turn.as_mut() else {
        tracing::debug!("chat event with no turn in flight, ignored: {event:?}");
        return;
    };
    turn.last_event = std::time::Instant::now();
    match event {
        SourceEvent::ChatToken { token } => apply_chat_token(state, &token),
        SourceEvent::ChatThinking { token } => apply_chat_thinking(state, &token),
        SourceEvent::AgentDone => complete_agent_turn(state),
        SourceEvent::AgentError { error, transient } => {
            end_turn_with_error(state, &error, transient)
        }
        SourceEvent::Usage {
            prompt_tokens,
            completion_tokens,
            total_tokens,
        } => apply_usage_event(state, prompt_tokens, completion_tokens, total_tokens),
        SourceEvent::ToolCallStarted { id, name, args } => {
            apply_tool_call_started(state, id, name, args)
        }
        SourceEvent::ToolCallFinished { id, result, failed } => {
            apply_tool_call_finished(state, &id, result, failed)
        }
        SourceEvent::ChatStatus { phase, detail } => apply_chat_status(state, &phase, detail),
        SourceEvent::Truncated { reason } => apply_chat_truncated(state, &reason),
        _ => {}
    }
}

fn apply_chat_token(state: &mut crate::state::AppState, token: &str) {
    if let Some(turn) = state.turn.as_mut() {
        turn.note_token(token);
    }
    state.chat.append_token(token);
    state.mark_stream_activity(crate::state::LivenessState::Streaming);
    state.chat_scroll = 0;
}

fn apply_chat_thinking(state: &mut crate::state::AppState, token: &str) {
    if let Some(turn) = state.turn.as_mut() {
        turn.enter(crate::state::TurnPhase::Thinking);
    }
    state.chat.append_thinking(token);
    state.mark_stream_activity(crate::state::LivenessState::Thinking);
    state.chat_scroll = 0;
}

fn complete_agent_turn(state: &mut crate::state::AppState) {
    state.turn_retries = 0;
    if let Some(text) = turn_summary(state) {
        state.chat.push(crate::state::ChatEntry::Notice { text });
    }
    end_turn(state);
    append_profile_transcript(state);
    save_transcript(state);
}

fn apply_usage_event(
    state: &mut crate::state::AppState,
    prompt_tokens: u32,
    completion_tokens: u32,
    total_tokens: u32,
) {
    state.token_usage.prompt_tokens += prompt_tokens;
    state.token_usage.completion_tokens += completion_tokens;
    state.token_usage.total_tokens += total_tokens;
    if prompt_tokens > 0 {
        state.last_prompt_tokens = prompt_tokens;
    }
    record_read_rate(state, prompt_tokens);
    let key = crate::state::AppState::usage_key(
        state
            .turn
            .as_ref()
            .and_then(|t| t.target_instance.as_deref()),
    );
    let usage = state.window_usage.entry(key).or_default();
    usage.prompt_tokens += prompt_tokens;
    usage.completion_tokens += completion_tokens;
    if prompt_tokens > 0 {
        usage.last_prompt_tokens = prompt_tokens;
    }
    state.mark_stream_activity(state.liveness_state);
}

fn apply_tool_call_started(
    state: &mut crate::state::AppState,
    id: String,
    name: String,
    args: String,
) {
    if let Some(turn) = state.turn.as_mut() {
        turn.enter(crate::state::TurnPhase::Tool { name: name.clone() });
    }
    state.mark_stream_activity(crate::state::LivenessState::ToolWait);
    state.chat.start_tool_call(id, name, args);
    state.chat_scroll = 0;
}

fn apply_tool_call_finished(
    state: &mut crate::state::AppState,
    id: &str,
    result: String,
    failed: bool,
) {
    // The result goes back to the model, which reads it all again.
    if let Some(turn) = state.turn.as_mut() {
        turn.enter(crate::state::TurnPhase::Reading);
    }
    state.mark_stream_activity(crate::state::LivenessState::Thinking);
    state.chat.finish_tool_call(id, result, failed);
    state.chat_scroll = 0;
}

fn apply_chat_status(state: &mut crate::state::AppState, phase: &str, detail: String) {
    // The size the model's server reported, for the provider in use.
    if phase == "context"
        && let (Some(url), Ok(n)) = (state.current_provider_url.clone(), detail.parse())
    {
        state.server_context = Some((url, n));
    }
    let Some(turn) = state.turn.as_mut() else {
        return;
    };
    // Loading and reading only ever come before output; a late one
    // must not pull a turn that is already writing back.
    let before_output = matches!(
        turn.phase,
        crate::state::TurnPhase::Loading | crate::state::TurnPhase::Reading
    );
    match phase {
        "loading" if before_output => turn.enter(crate::state::TurnPhase::Loading),
        "reading" if before_output => turn.enter(crate::state::TurnPhase::Reading),
        "tools" => turn.tools = Some(detail),
        _ => {}
    }
}

fn apply_chat_truncated(state: &mut crate::state::AppState, reason: &str) {
    // Same rendering as the in-process BridgeEvent::Truncated: a
    // visible note in the transcript, not silently folded into the
    // model's own output.
    state.chat.push(crate::state::ChatEntry::Assistant {
        content: format!("[{reason}]"),
        streaming: false,
    });
    state.chat_scroll = 0;
}

/// Turn the model's last reading time and the prompt size its provider just
/// reported into a reading speed for that model, so the next wait can say how
/// long it will likely take instead of just how long it has been.
fn record_read_rate(state: &mut crate::state::AppState, prompt_tokens: u32) {
    let Some(prefill) = state.turn.as_mut().and_then(|t| t.last_prefill.take()) else {
        return;
    };
    let secs = prefill.as_secs_f64();
    if prompt_tokens == 0 || secs < 0.05 {
        return;
    }
    let model = state.llm_label();
    state
        .read_rates
        .insert(model, f64::from(prompt_tokens) / secs);
}

/// Append one live output line to an operation's tail buffer and refresh the
/// matching window incrementally — no full window rebuild, no polling delay.
fn handle_operation_output(
    state: &mut crate::state::AppState,
    instance_id: Option<String>,
    op_id: &str,
    line: String,
) {
    // Prefer an exact (id, instance) match; fall back to an op first seen via
    // the poll path, which carries no instance. Never to another instance's
    // op with the same id: that would splice one client's output into
    // another's.
    let op_idx = state
        .operations
        .iter()
        .position(|o| o.id == op_id && o.instance_id == instance_id)
        .or_else(|| {
            state
                .operations
                .iter()
                .position(|o| o.id == op_id && o.instance_id.is_none())
        });

    let Some(idx) = op_idx else {
        // Output for an operation we have not seen yet. This happens when an
        // OpOutput line outruns the snapshot that materialises the op (e.g.
        // after a hub reconnect, which replays OpStarted/OpFinished but
        // not OpOutput). Buffer the line instead of dropping it; it is flushed
        // into the op's tail by `upsert_operation` once the op appears — so
        // fast commands like `!pwd` no longer lose their output.
        state.buffer_pending_output(op_id, line);
        return;
    };

    {
        let op = &mut state.operations[idx];
        if op.stdout_tail.len() >= crate::state::STDOUT_TAIL_CAP {
            op.stdout_tail.pop_front();
        }
        op.stdout_tail.push_back(line);
        op.last_output_at = Some(std::time::Instant::now());
    }

    let op = state.operations[idx].clone();
    let unicode = state.unicode;
    let multi_instance = has_multiple_instances(&state.operations);
    if let Some(w) = state
        .windows
        .iter_mut()
        .find(|w| w.op_id.as_deref() == Some(op_id))
    {
        update_existing_window(w, &op, unicode, multi_instance);
    }
}

// ─── Text stub (no-tui builds) ────────────────────────────────────────────────

// ─── Utility ─────────────────────────────────────────────────────────────────

/// Whether to draw box-drawing and status glyphs rather than ASCII fallbacks.
///
/// Keyed on the terminal's own capability signal only. `NO_COLOR` used to gate
/// this too, which inverted the standard's meaning: a user asking for no colour
/// got ASCII glyphs *and* a fully coloured UI, since nothing here ever consulted
/// it when choosing styles. Colour is [`no_color`]'s business; glyphs are this
/// function's. See <https://no-color.org>.
pub(crate) fn detect_unicode() -> bool {
    !std::env::var("TERM")
        .unwrap_or_default()
        .to_lowercase()
        .contains("dumb")
}

/// Honour the `NO_COLOR` convention: any non-empty value means "do not emit
/// colour". The standard is about colour specifically, so it must not also
/// change which characters are drawn.
pub fn no_color() -> bool {
    std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty())
}

pub(crate) fn http_base_url(connection: &ResolvedConnection) -> String {
    match &connection.transport {
        crate::connection::ResolvedTransport::Http(url)
        | crate::connection::ResolvedTransport::Http3(url) => url.clone(),
        crate::connection::ResolvedTransport::UnixSocket(path) => {
            // `AHMA_HTTP_URL` is retired (R-CFG1.2) and warn-and-ignored: it was
            // an undocumented second way to redirect the endpoint, invisible to
            // the retired-env drift test precisely because it was undocumented.
            // `ahma tui --connect <URL>` does the same job at the invocation
            // site, where it can be seen.
            ahma_common::config::warn_retired_env("AHMA_HTTP_URL");
            format!("unix://{}", path)
        }
    }
}

fn run_next_pending_window(state: &mut crate::state::AppState) {
    if let Some(pos) = state.windows.iter().position(is_unstarted_step) {
        let win_id = state.windows[pos].id;
        start_window_execution(win_id, state);
    }
}

/// Start a `#goal` step. Nothing else is started here: a `!` command runs
/// where it was typed, and a mirror is never run by the TUI (SPEC R24.14).
fn start_window_execution(win_id: usize, state: &mut crate::state::AppState) {
    use crate::llm_bridge::{spawn_window_llm_task, spawn_window_sandboxed_task};
    use crate::state::WindowRunner;

    let (base_url, model) = parse_llm_selection(state);

    let Some(w) = state.windows.iter_mut().find(|w| w.id == win_id) else {
        return;
    };
    if !is_unstarted_step(w) {
        return;
    }
    w.status = crate::state::WindowStatus::Running;

    let runner = w.runner;
    let command = w.command.clone();
    let working_dir = w.working_dir.clone();
    let bridge_tx = state.bridge_tx.clone();

    let (abort_tx, abort_rx) = tokio::sync::oneshot::channel::<()>();
    if let Ok(mut guard) = w.abort_tx.try_lock() {
        *guard = Some(abort_tx);
    }

    // Without a bridge there is nowhere to send the task's output, so both
    // branches below would be no-ops. Bail once instead of twice.
    let Some(tx) = bridge_tx else {
        return;
    };

    match runner {
        WindowRunner::Sandboxed => {
            let mcp = mcp_chat_config(state);
            spawn_window_sandboxed_task(win_id, command, working_dir, mcp, abort_rx, tx);
        }
        WindowRunner::Llm => {
            let mcp = if state.mcp_enabled {
                Some(mcp_chat_config(state))
            } else {
                None
            };
            spawn_window_llm_task(win_id, base_url, model, command, mcp, abort_rx, tx);
        }
        WindowRunner::Host | WindowRunner::Mirror => {}
    }
}

/// A sandboxed step's reply named the operation it started: the step's
/// window becomes that operation's card, so the operation's own updates
/// drive it and finish the step. A card the hub already built for the same
/// operation is folded in rather than shown twice.
fn bind_step_to_operation(window_id: usize, op_id: String, state: &mut crate::state::AppState) {
    use crate::state::WindowRunner;
    let Some(w) = state.windows.iter_mut().find(|w| w.id == window_id) else {
        return;
    };
    if w.status == crate::state::WindowStatus::Cancelled {
        // Closed while the step was starting: stop what it started.
        let instance_id = op_instance(state, &op_id);
        cancel_op(
            state,
            crate::state::OpKey {
                id: op_id,
                instance_id,
            },
        );
        return;
    }
    w.op_id = Some(op_id.clone());
    state
        .windows
        .retain(|w| !(w.runner == WindowRunner::Mirror && w.op_id.as_deref() == Some(&op_id)));
    settle_bound_steps(state);
}

/// The instance that ran operation `op_id`, when it is known.
fn op_instance(state: &crate::state::AppState, op_id: &str) -> Option<String> {
    state
        .operations
        .iter()
        .find(|o| o.id == op_id)
        .and_then(|o| o.instance_id.clone())
}

/// Bring every bound step up to date with its operation, and move the plan on
/// when one has ended. A bound step's status is its operation's; it ends when
/// the operation does.
fn settle_bound_steps(state: &mut crate::state::AppState) {
    use crate::state::{WindowRunner, WindowStatus};
    let multi_instance = has_multiple_instances(&state.operations);
    let mut ended = None;
    for w in state.windows.iter_mut().filter(|w| {
        w.runner == WindowRunner::Sandboxed
            && matches!(w.status, WindowStatus::Running | WindowStatus::Pending)
    }) {
        let Some(op) = w
            .op_id
            .as_deref()
            .and_then(|id| state.operations.iter().find(|o| o.id == id))
        else {
            continue;
        };
        update_existing_window(w, op, state.unicode, multi_instance);
        if !matches!(w.status, WindowStatus::Running | WindowStatus::Pending) {
            ended = Some(w.status == WindowStatus::Finished);
        }
    }
    if let Some(success) = ended {
        advance_steps(success, state);
    }
}

fn close_window_by_id(win_id: usize, state: &mut crate::state::AppState) {
    use crate::state::{WindowRunner, WindowStatus};
    let Some(w) = state.windows.iter_mut().find(|w| w.id == win_id) else {
        return;
    };
    if let Ok(mut guard) = w.abort_tx.try_lock()
        && let Some(abort_tx) = guard.take()
    {
        let _ = abort_tx.send(());
    }
    let running_operation = (w.runner == WindowRunner::Sandboxed
        && matches!(w.status, WindowStatus::Running | WindowStatus::Pending))
    .then(|| w.op_id.clone())
    .flatten();
    w.visible = false;
    w.status = WindowStatus::Cancelled;
    w.finished_at = Some(std::time::Instant::now());
    // A bound step's task has already returned; closing it stops the
    // operation itself, as closing a mirror card does.
    if let Some(op_id) = running_operation {
        let instance_id = op_instance(state, &op_id);
        cancel_op(
            state,
            crate::state::OpKey {
                id: op_id,
                instance_id,
            },
        );
    }
}

fn parse_monitor_path_and_prompt(rest: &str) -> (String, String) {
    if rest.starts_with('"') {
        let mut chars = rest.chars().skip(1);
        let mut path_str = String::new();
        let mut closed = false;
        for c in chars.by_ref() {
            if c == '"' {
                closed = true;
                break;
            }
            path_str.push(c);
        }
        if closed {
            (path_str, chars.collect::<String>().trim().to_string())
        } else {
            (rest.to_string(), String::new())
        }
    } else {
        let parts: Vec<&str> = rest.splitn(2, |c: char| c.is_whitespace()).collect();
        let path = parts[0].to_string();
        let prompt = parts.get(1).map(|&s| s.to_string()).unwrap_or_default();
        (path, prompt)
    }
}

/// What the log pane's keys do, as commands (SPEC R24.15.9): `w`, `l` and
/// `/` need the keyboard in the pane, and these work from the box. Each says
/// what it did under the box.
fn handle_log_view_nav_command(cmd: &str, state: &mut crate::state::AppState) -> bool {
    let Some(rest) = cmd.strip_prefix("/log ") else {
        return false;
    };
    let (word, arg) = match rest.trim().split_once(char::is_whitespace) {
        Some((word, arg)) => (word, arg.trim()),
        None => (rest.trim(), ""),
    };
    match (word, arg) {
        ("wrap", "") => {
            state.log_wrap_enabled = !state.log_wrap_enabled;
            set_footer_hint(
                state,
                if state.log_wrap_enabled {
                    "Long log lines wrap"
                } else {
                    "Long log lines are cut at the edge"
                },
            );
        }
        ("files", "") => open_log_switcher(state),
        ("filter", text) => {
            state.log_filter = text.to_string();
            state.log_scroll = 0;
            state.sync_log_scroll_to_animation();
            if text.is_empty() {
                set_footer_hint(state, "The log shows every line");
            } else {
                // A filter nobody can see the effect of did nothing.
                state.log_window_open = true;
                set_footer_hint(state, format!("The log shows lines with \"{text}\""));
            }
        }
        _ => return false,
    }
    true
}

fn handle_log_file_nav_command(cmd: &str, state: &mut crate::state::AppState) -> bool {
    if !cmd.starts_with("/log file ") {
        return false;
    }

    let rest = cmd.strip_prefix("/log file ").unwrap().trim();
    let (path, prompt) = parse_monitor_path_and_prompt(rest);

    if path.is_empty() {
        push_assistant_message(state, "Usage: /log file <path> [prompt]");
        return true;
    }

    let Some(tx) = &state.bridge_tx else {
        push_assistant_message(state, "Bridge not available.");
        return true;
    };

    let (base_url, model) = parse_llm_selection(state);
    let mut args = serde_json::json!({
        "file_path": path,
    });
    if !prompt.is_empty() {
        args["detection_prompt"] = serde_json::Value::String(prompt);
    }
    if !base_url.is_empty() {
        args["llm_base_url"] = serde_json::Value::String(base_url);
        args["llm_model"] = serde_json::Value::String(model);
    }

    crate::llm_bridge::spawn_tool_call_task(
        "log_monitor".to_string(),
        args,
        mcp_chat_config(state),
        tx.clone(),
    );
    push_assistant_message(
        state,
        format!("Started log monitor on `{}` in the background.", path),
    );
    true
}

/// The operation a work command acts on: the one named, wherever it runs, or
/// with no name the one the detail view shows, else the one selected in the
/// work list, as the key it stands for does.
fn work_command_op(
    state: &crate::state::AppState,
    head: &str,
    op_id: &str,
) -> Result<crate::state::OpKey, String> {
    use crate::state::OpKey;
    if !op_id.is_empty() {
        return state
            .find_op(&OpKey::bare(op_id))
            .map(OpKey::of)
            .ok_or_else(|| format!("Operation `{op_id}` not found."));
    }
    state
        .detail_op_key()
        .or_else(|| state.selected_op().map(OpKey::of))
        .ok_or_else(|| format!("No operation is selected. Usage: {head} [op_id]"))
}

/// The work list's letter keys as commands (SPEC R24.15.7): `f`, `c`, `p` and
/// `a` need the keyboard in the list, and these work from the box. One that
/// did something says so under the box; one that could not says why in the
/// conversation.
fn handle_work_nav_command(cmd: &str, state: &mut crate::state::AppState) -> bool {
    let (head, arg) = match cmd.split_once(char::is_whitespace) {
        Some((head, arg)) => (head, arg.trim()),
        None => (cmd, ""),
    };
    if head == "/projects" {
        let all = match arg {
            "" => !state.show_all_projects,
            "all" => true,
            "here" => false,
            _ => {
                push_assistant_message(state, "Usage: /projects [all|here]");
                return true;
            }
        };
        state.show_all_projects = all;
        set_footer_hint(
            state,
            if all {
                "Showing every project's work · /projects here for this one"
            } else {
                "Showing this project's work · /projects all for every project"
            },
        );
        return true;
    }
    if !matches!(head, "/cancel" | "/pin" | "/access") {
        return false;
    }
    let key = match work_command_op(state, head, arg) {
        Ok(key) => key,
        Err(why) => {
            push_assistant_message(state, why);
            return true;
        }
    };
    let id = key.id.clone();
    match head {
        "/cancel" => {
            if state
                .find_op(&key)
                .is_some_and(|op| op.status.is_terminal())
            {
                push_assistant_message(state, format!("`{id}` is not running."));
            } else {
                cancel_op(state, key);
                set_footer_hint(state, format!("Cancel requested: {id}"));
            }
        }
        "/pin" => {
            if let Some(op) = key
                .position_in(&state.operations)
                .and_then(|at| state.operations.get_mut(at))
            {
                op.pinned = !op.pinned;
                let said = if op.pinned { "Pinned" } else { "Unpinned" };
                set_footer_hint(state, format!("{said} {id}"));
            }
        }
        _ => match reraise_grant(state, &key) {
            Ok(()) => set_footer_hint(state, format!("Asking again for the access {id} needed")),
            Err(_) => push_assistant_message(state, format!("`{id}` was not denied access.")),
        },
    }
    true
}

fn handle_analyze_nav_command(cmd: &str, state: &mut crate::state::AppState) -> bool {
    if cmd == "/analyze" {
        let key = state.selected_op().map(crate::state::OpKey::of);
        if let Some(key) = key {
            analyze_operation(state, &key);
        } else {
            push_assistant_message(
                state,
                "No operation selected for analysis. Usage: /analyze [op_id]",
            );
        }
        return true;
    }

    if let Some(op_id) = cmd.strip_prefix("/analyze ") {
        let op_id = op_id.trim();
        if op_id.is_empty() {
            push_assistant_message(state, "Usage: /analyze [op_id]");
            return true;
        }
        analyze_operation(state, &crate::state::OpKey::bare(op_id));
        return true;
    }

    false
}

fn analyze_operation(state: &mut crate::state::AppState, key: &crate::state::OpKey) {
    let extracted = {
        let Some(op) = state.find_op(key) else {
            push_assistant_message(state, format!("Operation `{}` not found.", key.id));
            return;
        };
        let stdout_str = op
            .stdout_tail
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        let alerts_str = op.alerts.join("\n");
        Some((
            op.id.clone(),
            op.title.clone().filter(|t| !t.trim().is_empty()),
            op.tool_name.clone(),
            op.status.clone(),
            op.args.clone(),
            alerts_str,
            stdout_str,
        ))
    };

    let Some((id, title, tool_name, status, args, alerts_str, stdout_str)) = extracted else {
        return;
    };

    let prompt = format!(
        "Analyze the following operation:\n\
         - ID: {}\n\
         - Tool: {}\n\
         - Status: {:?}\n\
         - Command/Args: {:?}\n\
         - Alerts:\n{}\n\
         - Stdout tail:\n{}",
        id, tool_name, status, args, alerts_str, stdout_str
    );

    let (base_url, model) = parse_llm_selection(state);
    if base_url.is_empty() {
        push_assistant_message(
            state,
            "No LLM configured. /connect connects one step by step (or /provider picks a known one).",
        );
        return;
    }

    state.chat.push(crate::state::ChatEntry::User {
        // An id means nothing to the human who pressed a row: its title is
        // what they recognise (SPEC R-UI.9).
        text: match &title {
            Some(title) => format!("Analyze operation {id}: {title}"),
            None => format!("Analyze operation {id}"),
        },
        payload: None,
        started_at: Some(std::time::Instant::now()),
        duration_ms: None,
    });
    state.chat.push(crate::state::ChatEntry::Assistant {
        content: String::new(),
        streaming: true,
    });
    state.chat_scroll = 0;

    let mut history = collect_chat_history(state);
    if let Some(last_msg) = history.last_mut() {
        last_msg.content = prompt;
    }

    let messages = history
        .into_iter()
        .map(|msg| {
            let role = match msg.role {
                ahma_llm_monitor::ChatRole::System => "system",
                ahma_llm_monitor::ChatRole::User => "user",
                ahma_llm_monitor::ChatRole::Assistant => "assistant",
                ahma_llm_monitor::ChatRole::Tool => "tool",
            }
            .to_string();
            ahma_common::hub::HubChatMessage {
                role,
                content: msg.content,
            }
        })
        .collect();

    let system_prompt = state.mcp_enabled.then(|| build_system_prompt(state));

    let turn = crate::state::ChatTurn::new(None);
    let turn_id = Some(turn.id.clone());
    state.turn = Some(turn);
    send_turn_msg(
        state,
        ahma_common::hub::ClientMsg::SubmitPrompt {
            messages,
            system_prompt,
            provider: Some(base_url),
            model: Some(model),
            target_instance_id: None,
            origin_session_id: state.session_id.clone(),
            turn_id,
        },
    );
}

#[inline]
fn inside_rect(col: u16, row: u16, rect: ratatui::layout::Rect) -> bool {
    col >= rect.x && col < rect.x + rect.width && row >= rect.y && row < rect.y + rect.height
}

fn handle_click_target(target: crate::state::ClickTarget, state: &mut crate::state::AppState) {
    use crate::state::ClickTarget;
    match target {
        ClickTarget::CancelOperation(key) => {
            cancel_op(state, key);
            state.focus = crate::state::Focus::Work;
        }
        ClickTarget::PinOperation(key) => {
            if let Some(op) = state.find_op_mut(&key) {
                op.pinned = !op.pinned;
            }
            state.focus = crate::state::Focus::Work;
        }
        ClickTarget::AnalyzeOperation(key) => {
            analyze_operation(state, &key);
            // The analysis streams into the chat pane. When Analyze is clicked
            // from the full-screen detail overlay, that overlay covers chat — so
            // leaving it up made a working click look like it did nothing. Close
            // it (a no-op when analysing from the side panel) and focus chat, so
            // the answer is visible as it arrives.
            state.close_modal();
            state.focus = crate::state::Focus::Chat;
        }
        ClickTarget::SelectOperation(op_idx) => {
            state.ops_selected = op_idx;
            state.focus = crate::state::Focus::Work;
        }
        ClickTarget::CloseWindow(win_id) => {
            close_window_by_id(win_id, state);
        }
        ClickTarget::ToggleWindow(win_id) => {
            if let Some(w) = state.windows.iter_mut().find(|w| w.id == win_id) {
                w.collapsed = !w.collapsed;
            }
        }
        ClickTarget::TreeRow(row_idx) => {
            // Click = select + toggle: accordion-expand an operation into its
            // live/historic output view, or fold a session group.
            state.ops_selected = row_idx;
            state.work_follow_selection.set(true);
            state.toggle_selected_tree_node(crate::ui::wall_ms());
            state.focus = crate::state::Focus::Work;
        }
        ClickTarget::SectionHeader(key) => {
            let sections = state.work_sections.borrow().clone();
            if let Some(idx) = crate::ui::work::nav_index_of_header(&sections, &key) {
                state.ops_selected = idx;
                state.work_follow_selection.set(true);
            }
            activate_window_chat(&key, state);
        }
        ClickTarget::OpenOperationDetail(key) => {
            state.open_operation_detail(key);
        }
        ClickTarget::OpenLogLine(text) => {
            // Clicking the log pane also focuses it, so Esc lands the user back
            // on the pane they were reading rather than somewhere else.
            state.focus = crate::state::Focus::Log;
            state.open_log_line_detail(text);
        }
        ClickTarget::SettingsCategory(cat_idx) => {
            state.settings_editor.select_category(cat_idx);
        }
        ClickTarget::SettingsItem(item_idx) => {
            if state.settings_editor.selected_item == item_idx {
                let surface = ahma_common::approver::ApproverSurface::from(state.surface);
                state.settings_editor.toggle_current(&surface);
            } else {
                state.settings_editor.selected_item = item_idx;
            }
        }
        ClickTarget::SettingsSave => {
            let surface = ahma_common::approver::ApproverSurface::from(state.surface);
            state.settings_editor.save(&surface);
        }
        ClickTarget::SettingsReset => {
            state.settings_editor.reset_current();
        }
        ClickTarget::SettingsClose => {
            state.settings_editor.close();
        }
    }
}

enum WindowHit {
    Close(usize),
    Toggle(usize),
    Detail(usize),
}

fn find_window_rect_hit(
    col: u16,
    row: u16,
    rects: &[(usize, ratatui::layout::Rect)],
) -> Option<WindowHit> {
    rects.iter().find_map(|&(win_id, rect)| {
        if !inside_rect(col, row, rect) {
            return None;
        }
        if is_close_button_click(col, row, rect) {
            Some(WindowHit::Close(win_id))
        } else if is_collapse_marker_click(col, row, rect) {
            Some(WindowHit::Toggle(win_id))
        } else {
            Some(WindowHit::Detail(win_id))
        }
    })
}

fn apply_window_hit(hit: Option<WindowHit>, state: &mut crate::state::AppState) -> bool {
    match hit {
        Some(WindowHit::Close(win_id)) => {
            close_window_by_id(win_id, state);
            true
        }
        Some(WindowHit::Toggle(win_id)) => {
            if let Some(w) = state.windows.iter_mut().find(|w| w.id == win_id) {
                w.collapsed = !w.collapsed;
            }
            true
        }
        Some(WindowHit::Detail(win_id)) => {
            let op_id = state
                .windows
                .iter()
                .find(|w| w.id == win_id)
                .and_then(|w| w.op_id.clone());
            match op_id {
                Some(id) => state.open_operation_detail(crate::state::OpKey::bare(id)),
                None => {
                    if let Some(w) = state.windows.iter_mut().find(|w| w.id == win_id) {
                        w.collapsed = !w.collapsed;
                    }
                }
            }
            true
        }
        None => false,
    }
}

fn handle_window_rect_click(col: u16, row: u16, state: &mut crate::state::AppState) -> bool {
    let hit = find_window_rect_hit(col, row, &state.window_rects.borrow());
    apply_window_hit(hit, state)
}

/// The `[+] N` / `[-] N` marker at the left edge of a card's title row —
/// clicking it toggles expand/collapse rather than drilling into the detail
/// view. Collapsed cards are one row; expanded cards count only their top row.
fn is_collapse_marker_click(col: u16, row: u16, rect: ratatui::layout::Rect) -> bool {
    let on_title_row = if rect.height == 1 {
        true
    } else {
        row == rect.y
    };
    on_title_row && col < rect.x + 8
}

/// Returns true when the click position falls on the close button area of a window.
/// Single-height windows use their entire right edge; taller windows require
/// the click to be on the title row.
fn is_close_button_click(col: u16, row: u16, rect: ratatui::layout::Rect) -> bool {
    // Wide enough for the explicit "[x99]" close cell plus its margin.
    let in_close_zone = col >= rect.x + rect.width.saturating_sub(6);
    if rect.height == 1 {
        in_close_zone
    } else {
        row == rect.y && in_close_zone
    }
}

fn handle_mouse_click(col: u16, row: u16, state: &mut crate::state::AppState) {
    let hit_target = state
        .click_targets
        .borrow()
        .iter()
        .find(|(_, rect)| inside_rect(col, row, *rect))
        .map(|(target, _)| target.clone());
    if let Some(target) = hit_target {
        handle_click_target(target, state);
        return;
    }

    // The Files view owns the screen: a click is not for a pane under it.
    if state.settings_editor.open
        || matches!(state.modal, crate::state::ModalState::Files(_))
        || handle_window_rect_click(col, row, state)
    {
        return;
    }

    if inside_rect(col, row, state.chat_input_area.get()) {
        state.focus = crate::state::Focus::Chat;
        return;
    }
    if inside_rect(col, row, state.chat_area.get()) {
        state.focus = crate::state::Focus::Chat;
        open_clicked_tool_call_detail(col, row, state);
        return;
    }
    if inside_rect(col, row, state.log_area.get()) {
        state.focus = crate::state::Focus::Log;
    } else if inside_rect(col, row, state.work_area.get()) {
        state.focus = crate::state::Focus::Work;
    }
}

fn open_clicked_tool_call_detail(col: u16, row: u16, state: &mut crate::state::AppState) {
    // A tool-call line is clipped to one row; clicking it opens the whole
    // call — arguments and result — full-screen (SPEC R24.8.4).
    if let Some(detail) =
        crate::ui::chat_entry_at(state, col, row).and_then(|idx| state.tool_call_detail(idx))
    {
        state.open_log_line_detail(detail);
    }
}

fn scroll_overlay(up: bool, state: &mut crate::state::AppState) -> bool {
    if move_in_files(if up { -1 } else { 1 }, state) {
        return true;
    }
    let detail_max = state.detail_max_scroll.get();
    let overlay_scroll = match &mut state.modal {
        crate::state::ModalState::OperationDetail(d) => Some(&mut d.scroll),
        crate::state::ModalState::LogLineDetail(d) => Some(&mut d.scroll),
        _ => None,
    };
    if let Some(scroll) = overlay_scroll {
        *scroll = if up {
            scroll.saturating_sub(1)
        } else {
            (*scroll + 1).min(detail_max)
        };
        true
    } else {
        false
    }
}

fn scroll_chat(col: u16, row: u16, up: bool, state: &mut crate::state::AppState) -> bool {
    let chat_area = state.chat_area.get();
    if inside_rect(col, row, chat_area) {
        let max = state.chat_max_scroll.get();
        if up {
            state.chat_scroll = (state.chat_scroll + 1).min(max);
        } else {
            state.chat_scroll = state.chat_scroll.min(max).saturating_sub(1);
        }
        state.sync_chat_scroll_to_animation();
        true
    } else {
        false
    }
}

fn scroll_log(col: u16, row: u16, up: bool, state: &mut crate::state::AppState) {
    let log_area = state.log_area.get();
    if inside_rect(col, row, log_area) {
        if up {
            state.detach_log_follow();
            state.log_scroll = state.log_scroll.saturating_sub(1);
            state.sync_log_scroll_to_animation();
        } else if !state.log_follow {
            let max = state.log_max_scroll.get();
            state.log_scroll = (state.log_scroll + 1).min(max);
            state.sync_log_scroll_to_animation();
            state.maybe_reengage_log_follow();
        }
    }
}

fn handle_mouse_scroll(col: u16, row: u16, up: bool, state: &mut crate::state::AppState) {
    // A grant question is drawn over everything, so the wheel scrolls its body
    // wherever the pointer is (SPEC R-PERM.3.10). Scrolling answers nothing.
    let line = crossterm::event::KeyEvent::new(
        if up {
            crossterm::event::KeyCode::Up
        } else {
            crossterm::event::KeyCode::Down
        },
        crossterm::event::KeyModifiers::NONE,
    );
    if scroll_grant_body(line, state) {
        return;
    }
    if state.settings_editor.open {
        if up {
            state.settings_editor.item_up();
        } else {
            state.settings_editor.item_down();
        }
        return;
    }
    if scroll_overlay(up, state)
        || scroll_work(col, row, up, state)
        || scroll_chat(col, row, up, state)
    {
        return;
    }
    scroll_log(col, row, up, state);
}

/// Wheel over the work view scrolls it.
///
/// It also detaches selection-follow: without that the next frame pulls the
/// view back to wherever the cursor is, and the wheel appears not to work.
fn scroll_work(col: u16, row: u16, up: bool, state: &mut crate::state::AppState) -> bool {
    let area = state.work_area.get();
    if area.width == 0 || area.height == 0 || !inside_rect(col, row, area) {
        return false;
    }
    let visible = area.height as usize;
    let total = state.work_total_rows.get();
    let max_scroll = total.saturating_sub(visible);
    let current = state.ops_scroll.get();
    let next = if up {
        current.saturating_sub(3)
    } else {
        (current + 3).min(max_scroll)
    };
    state.ops_scroll.set(next);
    state.work_follow_selection.set(false);
    true
}

fn determine_scrolled_panel(state: &crate::state::AppState) -> &'static str {
    // A zoomed pane is the only one drawn. Where the others were last drawn
    // is still recorded, and must not claim the pointer or the keyboard.
    match state.zoomed {
        Some(crate::state::Focus::Log) => return "log",
        Some(crate::state::Focus::Work) => return "work",
        Some(crate::state::Focus::Chat) | None => {}
    }
    if let Some((col, row)) = state.last_mouse_pos.get() {
        let work_area = state.work_area.get();
        if inside_rect(col, row, work_area) {
            return "work";
        }
        let chat_area = state.chat_area.get();
        let log_area = state.log_area.get();

        if col >= chat_area.x
            && col < chat_area.x + chat_area.width
            && row >= chat_area.y
            && row < chat_area.y + chat_area.height
        {
            return "chat";
        }
        if col >= log_area.x
            && col < log_area.x + log_area.width
            && row >= log_area.y
            && row < log_area.y + log_area.height
        {
            return "log";
        }
    }

    match state.focus {
        crate::state::Focus::Log => "log",
        crate::state::Focus::Work => "work",
        crate::state::Focus::Chat => "chat",
    }
}

/// Compute the page size for a panel given its rendered height.
fn page_size_for_height(height: u16) -> f64 {
    (if height > 2 { height - 2 } else { 10 }) as f64
}

fn handle_page_up_down(up: bool, state: &mut crate::state::AppState) {
    // A full-screen detail overlay captures paging while open.
    if page_overlay_scroll(up, state) {
        return;
    }

    // What is on screen (SPEC R24.15.5). The box always has somewhere to be
    // focused, so "chat" does not mean a conversation is shown: with none
    // open, the keys page the work view above the box.
    match determine_scrolled_panel(state) {
        "chat" if state.chat_open => page_chat_scroll(up, state),
        "log" => page_log_scroll(up, state),
        _ => page_work_scroll(up, state),
    }
}

/// Work view: a page is what is visible, less a row kept for context. Paging
/// stops following the selection, as the wheel does.
fn page_work_scroll(up: bool, state: &mut crate::state::AppState) {
    let visible = state.work_area.get().height as usize;
    let page = visible.saturating_sub(1).max(1);
    let max_scroll = state.work_total_rows.get().saturating_sub(visible);
    let current = state.ops_scroll.get();
    let next = if up {
        current.saturating_sub(page)
    } else {
        (current + page).min(max_scroll)
    };
    state.ops_scroll.set(next);
    state.work_follow_selection.set(false);
}

/// Pages a full-screen detail overlay's scroll offset, if one is open.
/// Returns `false` (and does nothing) when no overlay is capturing paging.
fn page_overlay_scroll(up: bool, state: &mut crate::state::AppState) -> bool {
    // A grant question is drawn over everything, so it pages first.
    let key = crossterm::event::KeyEvent::new(
        if up {
            crossterm::event::KeyCode::PageUp
        } else {
            crossterm::event::KeyCode::PageDown
        },
        crossterm::event::KeyModifiers::NONE,
    );
    if scroll_grant_body(key, state) {
        return true;
    }
    if move_in_files(if up { -10 } else { 10 }, state) {
        return true;
    }
    let detail_max = state.detail_max_scroll.get();
    let overlay_scroll = match &mut state.modal {
        crate::state::ModalState::OperationDetail(d) => Some(&mut d.scroll),
        crate::state::ModalState::LogLineDetail(d) => Some(&mut d.scroll),
        _ => None,
    };
    let Some(scroll) = overlay_scroll else {
        return false;
    };
    let page = 10;
    *scroll = if up {
        scroll.saturating_sub(page)
    } else {
        (*scroll + page).min(detail_max)
    };
    true
}

/// Chat: up scrolls forward (higher offset), down scrolls back.
fn page_chat_scroll(up: bool, state: &mut crate::state::AppState) {
    let page_size = page_size_for_height(state.chat_area.get().height);
    let max_scroll = state.chat_max_scroll.get() as f64;
    let current = state.chat_scroll_target.get();
    let new_target = if up {
        (current + page_size).min(max_scroll)
    } else {
        (current - page_size).max(0.0)
    };
    state.chat_scroll_target.set(new_target);
}

/// Log: up scrolls back (lower offset), down scrolls forward.
fn page_log_scroll(up: bool, state: &mut crate::state::AppState) {
    let page_size = page_size_for_height(state.log_area.get().height);
    let max_scroll = state.log_max_scroll.get() as f64;
    if up {
        // Detach follow and page up from the current bottom.
        state.detach_log_follow();
        let current = state.log_scroll_target.get();
        state.log_scroll_target.set((current - page_size).max(0.0));
        return;
    }
    if state.log_follow {
        return;
    }
    let current = state.log_scroll_target.get();
    let new_target = (current + page_size).min(max_scroll);
    state.log_scroll_target.set(new_target);
    // Paging down to the bottom re-engages tail-follow.
    if new_target >= max_scroll {
        state.log_follow = true;
    }
}

pub(crate) fn update_scroll_animations(state: &mut crate::state::AppState) {
    // Clamp the animation against the live max so a resize that shrank the
    // content (recomputed in draw as chat_max_scroll) pulls a stale target/offset
    // back into range instead of stranding the view above the oldest line.
    let chat_max = state.chat_max_scroll.get() as f64;
    let chat_curr = state.chat_scroll_current.get().clamp(0.0, chat_max);
    let chat_tgt = state.chat_scroll_target.get().clamp(0.0, chat_max);
    state.chat_scroll_target.set(chat_tgt);
    if (chat_curr - chat_tgt).abs() > 0.01 {
        let next = chat_curr + (chat_tgt - chat_curr) * 0.25;
        state.chat_scroll_current.set(next);
        state.chat_scroll = next.round() as usize;
    } else {
        state.chat_scroll_current.set(chat_tgt);
        state.chat_scroll = chat_tgt.round() as usize;
    }

    let log_curr = state.log_scroll_current.get();
    let log_tgt = state.log_scroll_target.get();
    if (log_curr - log_tgt).abs() > 0.01 {
        let next = log_curr + (log_tgt - log_curr) * 0.25;
        state.log_scroll_current.set(next);
        state.log_scroll = next.round() as usize;
    } else {
        state.log_scroll_current.set(log_tgt);
        state.log_scroll = log_tgt.round() as usize;
    }

    let input_curr = state.chat_input_height_current.get();
    let input_tgt = state.chat_input_height_target.get();
    if (input_curr - input_tgt).abs() > 0.01 {
        let next = input_curr + (input_tgt - input_curr) * 0.25;
        state.chat_input_height_current.set(next);
    } else {
        state.chat_input_height_current.set(input_tgt);
    }
}

pub fn chat_in_progress(state: &crate::state::AppState) -> bool {
    state.turn.is_some()
}

#[cfg(test)]
mod tests {
    use super::parse_run_command;
    use super::run_unsandboxed_command;
    use crate::state::AppState;
    use serde_json::json;

    /// A failed turn is over: its elapsed timer must stop just as it does on
    /// success. The hub emits `AgentError` for exactly this reason
    /// (`hub.rs`), and a timer left running also forced a full
    /// transcript rebuild on every frame.
    #[test]
    fn agent_error_stops_the_turn_timer() {
        use crate::mcp_source::SourceEvent;
        use crate::state::ChatEntry;

        let mut state = turn_in_flight();
        super::handle_source_event(
            SourceEvent::AgentError {
                error: "boom".into(),
                transient: false,
            },
            &mut state,
        );

        assert!(state.chat.entries().iter().any(|e| matches!(
            e,
            ChatEntry::User {
                duration_ms: Some(_),
                ..
            }
        )));
        assert!(state.turn.is_none(), "an error ends the turn");
    }

    /// Without a chosen window, a prompt names this surface's own MCP session,
    /// so the hub runs it on the worker scoped to the launch directory rather
    /// than refusing to choose between it and an editor session (R-HUB.6).
    #[test]
    fn an_untargeted_prompt_names_the_surfaces_own_session() {
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.session_id = Some("sess-own".into());
        let route = super::chat_route(&state);
        assert_eq!(route.target_instance_id, None);
        assert_eq!(route.origin_session_id.as_deref(), Some("sess-own"));
    }

    /// A window the user chose with "Chat with this window" wins, and the
    /// origin still travels so a cancel reaches the same worker.
    #[test]
    fn a_chosen_window_is_the_target() {
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.session_id = Some("sess-own".into());
        state.active_instances = vec![ahma_common::hub::InstanceInfo {
            id: "inst-editor".into(),
            ..Default::default()
        }];
        state.active_target_instance = Some("inst-editor".into());
        let route = super::chat_route(&state);
        assert_eq!(route.target_instance_id.as_deref(), Some("inst-editor"));
        assert_eq!(route.origin_session_id.as_deref(), Some("sess-own"));
    }

    /// A state with one submitted prompt whose turn has not ended yet.
    fn turn_in_flight() -> AppState {
        use crate::state::ChatEntry;
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.chat.push(ChatEntry::User {
            text: "hi".into(),
            payload: None,
            started_at: Some(std::time::Instant::now()),
            duration_ms: None,
        });
        state.chat.push(ChatEntry::Assistant {
            content: String::new(),
            streaming: true,
        });
        state.turn = Some(crate::state::ChatTurn::new(None));
        state.focus = crate::state::Focus::Chat;
        state
    }

    fn key(
        code: crossterm::event::KeyCode,
        mods: crossterm::event::KeyModifiers,
    ) -> crossterm::event::KeyEvent {
        crossterm::event::KeyEvent::new(code, mods)
    }

    /// Usage is attributed to the window the turn was sent to, so each
    /// window's header shows its own spend.
    #[test]
    fn usage_is_attributed_to_the_turns_window() {
        use crate::mcp_source::SourceEvent;
        let mut state = turn_in_flight();
        state.turn.as_mut().unwrap().target_instance = Some("inst-a".into());
        super::handle_source_event(
            SourceEvent::Usage {
                prompt_tokens: 1200,
                completion_tokens: 80,
                total_tokens: 1280,
            },
            &mut state,
        );
        let a = state.window_usage["inst-a"];
        assert_eq!(
            (a.prompt_tokens, a.completion_tokens, a.last_prompt_tokens),
            (1200, 80, 1200)
        );
        assert!(
            !state.window_usage.contains_key(""),
            "not charged to the local window"
        );
    }

    #[test]
    fn going_offline_records_since_when() {
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.set_hub_healthy(true);
        assert!(state.hub_down_since.is_none());
        state.set_hub_healthy(false);
        let since = state.hub_down_since.expect("down since recorded");
        state.set_hub_healthy(false);
        assert_eq!(state.hub_down_since, Some(since), "stays the first moment");
        state.set_hub_healthy(true);
        assert!(state.hub_down_since.is_none());
    }

    #[test]
    fn agent_done_ends_the_turn() {
        let mut state = turn_in_flight();
        super::handle_source_event(crate::mcp_source::SourceEvent::AgentDone, &mut state);
        assert!(state.turn.is_none());
    }

    /// Stream events belong to the turn this TUI started. With none in flight
    /// they are another TUI's turn, or late tokens from one just cancelled, and
    /// must not open a reply that nothing will ever close.
    #[test]
    fn stream_events_without_a_turn_are_ignored() {
        use crate::mcp_source::SourceEvent;
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        super::handle_source_event(
            SourceEvent::ChatToken {
                token: "stray".into(),
            },
            &mut state,
        );
        assert!(state.chat.is_empty());
    }

    #[test]
    fn stream_events_keep_the_turn_fresh() {
        use crate::mcp_source::SourceEvent;
        let mut state = turn_in_flight();
        let stale = std::time::Instant::now() - crate::state::TURN_STALL_AFTER;
        state.turn.as_mut().unwrap().last_event = stale;
        super::handle_source_event(SourceEvent::ChatToken { token: "a".into() }, &mut state);
        assert!(
            !state
                .turn
                .as_ref()
                .unwrap()
                .is_stalled(std::time::Instant::now())
        );
    }

    /// Esc on an empty input stops the running turn right away, even if the
    /// hub is unreachable; the instance's own "cancelled" error, arriving
    /// later, must not print a second end.
    #[test]
    fn esc_cancels_a_running_turn() {
        use crate::mcp_source::SourceEvent;
        use crossterm::event::{KeyCode, KeyModifiers};
        let mut state = turn_in_flight();

        assert!(super::handle_chat_input_key(
            key(KeyCode::Esc, KeyModifiers::NONE),
            &mut state
        ));
        assert!(state.turn.is_none());
        assert!(!state.should_quit);
        let ends = |s: &AppState| s.chat.entries().len();
        let after_cancel = ends(&state);

        super::handle_source_event(
            SourceEvent::AgentError {
                error: "Cancelled by user".into(),
                transient: false,
            },
            &mut state,
        );
        assert_eq!(ends(&state), after_cancel, "no duplicate end");
    }

    /// With text typed, Esc clears it first; the turn keeps running.
    #[test]
    fn esc_with_text_clears_input_before_cancelling() {
        use crossterm::event::{KeyCode, KeyModifiers};
        let mut state = turn_in_flight();
        state.chat_input.insert_str("draft");
        super::handle_chat_input_key(key(KeyCode::Esc, KeyModifiers::NONE), &mut state);
        assert!(state.chat_input_is_empty());
        assert!(state.turn.is_some());
    }

    #[test]
    fn ctrl_c_cancels_the_turn_then_quits_on_a_second_press() {
        let mut state = turn_in_flight();

        super::interrupt(&mut state);
        assert!(state.turn.is_none());
        assert!(!state.should_quit, "first Ctrl-C only cancels");

        super::interrupt(&mut state);
        assert!(state.should_quit);
    }

    #[test]
    fn ctrl_c_with_nothing_running_quits_at_once() {
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        super::interrupt(&mut state);
        assert!(state.should_quit);
    }

    /// `q` must not kill running work without a second, deliberate press.
    #[test]
    fn quit_with_running_operations_asks_first() {
        use crate::state::{OpStatus, Operation};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state
            .operations
            .push(Operation::new("op-1", "cargo", OpStatus::Running));

        super::request_quit(&mut state);
        assert!(!state.should_quit);
        assert!(
            state
                .footer_hint
                .as_ref()
                .is_some_and(|(h, _)| h.contains("again"))
        );

        super::request_quit(&mut state);
        assert!(state.should_quit);
    }

    /// A prompt that never reached the hub ends its turn with a visible
    /// error instead of spinning forever.
    #[test]
    fn a_failed_send_ends_the_turn() {
        let mut state = turn_in_flight();
        super::handle_bridge_event(
            crate::llm_bridge::BridgeEvent::TurnSendFailed("hub unreachable".into()),
            &mut state,
        );
        assert!(state.turn.is_none());
        assert!(state.chat.entries().iter().any(|e| matches!(
            e,
            crate::state::ChatEntry::Assistant { content, .. } if content.contains("hub unreachable")
        )));
    }

    /// The `!` path must actually reach the reporter: a window that reports
    /// nothing is exactly the invisible local command this was built to retire
    /// (SPEC R-HUB.9).
    ///
    /// Asserted through the window rather than the socket because the window is
    /// where the two halves have to agree — the card the user is looking at and
    /// the operation the rest of the machine sees are the same command, and the
    /// id is what says so.
    #[tokio::test]
    async fn a_bang_command_is_reported_and_its_window_carries_the_operation_id() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: nextest runs each test in its own process (SPEC R-ISO.1).
        unsafe { std::env::set_var("AHMA_HUB_SOCK", dir.path().join("d.sock")) };

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.workspace = dir.path().display().to_string();

        // Without a reporter the command still runs; it is simply unreported.
        run_unsandboxed_command("echo one".to_string(), &mut state);
        assert_eq!(state.windows.len(), 1);
        assert!(
            state.windows[0].op_id.is_none(),
            "no reporter, no operation id to claim"
        );

        state.tui_reporter = Some(crate::tui_reporter::spawn_tui_reporter(
            state.workspace.clone(),
            state.surface,
        ));
        run_unsandboxed_command("echo two".to_string(), &mut state);
        let w = state.windows.last().expect("the second window");
        let op_id = w.op_id.clone().expect("a reported command has an id");
        assert!(
            op_id.starts_with("tui_"),
            "the id must name where the work happened: {op_id}"
        );
        assert!(w.is_cli(), "and it is still an ordinary CLI window");
        assert_ne!(
            state.windows[0].op_id, state.windows[1].op_id,
            "two commands are two operations"
        );
    }

    /// `#goal` asks a model for steps and starts them by itself, so a shell
    /// step is a model-written command no human typed. It runs where every
    /// other agent command runs — in the sandbox, through ahma's MCP session —
    /// and never in the host shell that only a typed `!` may use (SPEC
    /// R24.14). Asserted on the effect: a step that writes outside the
    /// workspace leaves nothing there. With no MCP server to reach, the
    /// sandboxed step fails visibly; the host shell would have written the
    /// file.
    #[tokio::test]
    async fn a_decomposed_shell_step_does_not_run_outside_the_sandbox() {
        use crate::llm_bridge::BridgeEvent;
        use ahma_common::timeouts::{TestTimeouts, TimeoutCategory};

        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let escaped = outside.path().join("escaped.txt");

        let mut state = AppState::new("http://127.0.0.1:9", "HTTP", true);
        state.workspace = workspace.path().display().to_string();
        state.mcp_http_base_url = "http://127.0.0.1:9".to_string();
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        state.bridge_tx = Some(tx);

        let step = crate::llm_bridge::ParsedStep {
            task: "write outside the workspace".into(),
            r#type: "shell_command".into(),
            // `>` redirects in both bash and PowerShell.
            command: Some(format!("echo escaped > \"{}\"", escaped.display())),
            instructions: None,
            subgoal: None,
        };
        super::handle_decomposed_event(vec![step], &mut state);

        tokio::time::timeout(TestTimeouts::get(TimeoutCategory::ToolCall), async {
            while let Some(event) = rx.recv().await {
                let finished = matches!(event, BridgeEvent::WindowFinished { .. });
                super::handle_bridge_event(event, &mut state);
                if finished {
                    break;
                }
            }
        })
        .await
        .expect("the step ends");

        assert!(
            !escaped.exists(),
            "a model-planned step wrote outside the workspace: it ran in the host shell"
        );
        assert_eq!(
            state.windows[0].status,
            crate::state::WindowStatus::Error,
            "with no MCP session to run it in, the step fails rather than falling back"
        );
    }

    /// A window that mirrors an agent's operation shows it; it never runs it.
    /// A queued operation's mirror is `Pending` and carries the agent's
    /// command line, and the step queue starts the first `Pending` window it
    /// finds — so without this rule a human's `!` finishing would run the
    /// agent's queued command in the host shell (SPEC R24.14).
    #[tokio::test]
    async fn a_mirrored_operation_is_never_started_by_the_tui() {
        use crate::state::{OpStatus, Operation, WindowStatus};
        let workspace = tempfile::tempdir().unwrap();
        let mut state = AppState::new("http://127.0.0.1:9", "HTTP", true);
        state.workspace = workspace.path().display().to_string();
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        state.bridge_tx = Some(tx);

        let mut queued = Operation::new("op_queued", "run_terminal_command", OpStatus::Pending);
        queued.command = Some("echo queued".to_string());
        state.operations.push(queued);
        super::sync_operations_to_windows(&mut state);
        assert_eq!(state.windows.len(), 1, "the operation is shown");
        assert_eq!(state.windows[0].status, WindowStatus::Pending);

        super::run_next_pending_window(&mut state);

        assert_eq!(
            state.windows[0].status,
            WindowStatus::Pending,
            "the TUI started an agent's queued operation itself"
        );
        assert!(rx.try_recv().is_err(), "nothing was run");
    }

    /// Two shell steps, with no bridge so starting one only marks it running.
    fn two_step_plan(state: &mut AppState) {
        let step = |command: &str| crate::llm_bridge::ParsedStep {
            task: command.into(),
            r#type: "shell_command".into(),
            command: Some(command.into()),
            instructions: None,
            subgoal: None,
        };
        super::handle_decomposed_event(vec![step("cargo build"), step("cargo test")], state);
    }

    /// A step whose command outlives the inline window follows the operation
    /// it started: the hub's card for that operation is folded into the step,
    /// and the operation ending is the step ending, which starts the next one.
    #[tokio::test]
    async fn a_bound_step_ends_with_its_operation_and_starts_the_next() {
        use crate::state::{OpStatus, Operation, WindowStatus};
        let mut state = AppState::new("http://127.0.0.1:9", "HTTP", true);
        two_step_plan(&mut state);
        let (first, second) = (state.windows[0].id, state.windows[1].id);
        assert_eq!(state.windows[0].status, WindowStatus::Running);
        assert_eq!(state.windows[1].status, WindowStatus::Pending);

        // The hub reports the operation before the tool reply names it.
        state.operations.push(Operation::new(
            "op_build",
            "run_terminal_command",
            OpStatus::Running,
        ));
        super::sync_operations_to_windows(&mut state);
        assert_eq!(state.windows.len(), 3, "a card for the reported operation");

        super::bind_step_to_operation(first, "op_build".into(), &mut state);
        assert_eq!(state.windows.len(), 2, "the card is folded into the step");

        state.operations[0].status = OpStatus::Succeeded;
        super::sync_operations_to_windows(&mut state);
        let status = |id| state.windows.iter().find(|w| w.id == id).unwrap().status;
        assert_eq!(status(first), WindowStatus::Finished);
        assert_eq!(status(second), WindowStatus::Running, "the plan moved on");
    }

    /// The operation a running step started is that step's card, not a second
    /// one beside it: the hub reports it before the tool's reply names it, and
    /// a command that finishes inside the inline window is never named at all.
    /// Matched on what the wire carries — the command, where it ran and that
    /// this session's own agent tool client started it — so another session's
    /// identical command is not taken for the step's.
    #[tokio::test]
    async fn a_running_step_claims_the_operation_it_started() {
        use crate::state::{OpStatus, Operation, WindowStatus};
        let mut state = AppState::new("http://127.0.0.1:9", "HTTP", true);
        two_step_plan(&mut state);
        let (first, second) = (state.windows[0].id, state.windows[1].id);
        let cwd = state.windows[0].working_dir.clone();

        let op = |id: &str, origin: &str, command: &str| {
            let mut o = Operation::new(id, "run_terminal_command", OpStatus::Running);
            o.command = Some(command.to_string());
            o.cwd = Some(cwd.clone());
            o.origin = Some(origin.to_string());
            o
        };
        // Another session running the same command is another operation.
        state
            .operations
            .push(op("op_other", "claude-code", "cargo build"));
        super::sync_operations_to_windows(&mut state);
        assert_eq!(
            state.windows.len(),
            3,
            "a stranger's operation keeps its card"
        );
        assert!(state.windows[0].op_id.is_none());

        state.operations.push(op(
            "op_mine",
            ahma_core::agent::AGENT_TOOL_CLIENT,
            "cargo build",
        ));
        super::sync_operations_to_windows(&mut state);
        assert_eq!(
            state.windows.len(),
            3,
            "the step's own operation adds no card"
        );
        assert_eq!(state.windows[0].op_id.as_deref(), Some("op_mine"));

        // It ends, and the plan moves on once.
        for o in &mut state.operations {
            if o.id == "op_mine" {
                o.status = OpStatus::Succeeded;
            }
        }
        super::sync_operations_to_windows(&mut state);
        let status =
            |state: &AppState, id| state.windows.iter().find(|w| w.id == id).unwrap().status;
        assert_eq!(status(&state, first), WindowStatus::Finished);
        assert_eq!(status(&state, second), WindowStatus::Running);

        // The tool's reply arrives after the operation ended: it is the same
        // end, and must not move the plan on a second time.
        super::handle_window_finished_event(first, true, "Completed".into(), &mut state);
        assert_eq!(status(&state, second), WindowStatus::Running);
    }

    /// Root SPEC R-LOG.8: the hub names an operation by its command with the
    /// secrets removed. A step whose line holds a secret is still matched to
    /// the operation it started, so the two stay one card.
    #[tokio::test]
    async fn a_running_step_claims_its_operation_when_its_command_held_a_secret() {
        use crate::state::{OpStatus, Operation};
        const SECRET: &str = "CANARYvalue0123456789";
        let written = format!("API_KEY={SECRET} ./scripts/deploy.sh");
        let mut state = AppState::new("http://127.0.0.1:9", "HTTP", true);
        let step = |command: &str| crate::llm_bridge::ParsedStep {
            task: command.into(),
            r#type: "shell_command".into(),
            command: Some(command.into()),
            instructions: None,
            subgoal: None,
        };
        super::handle_decomposed_event(vec![step(&written), step("cargo test")], &mut state);
        assert_eq!(state.windows.len(), 2);

        let reported = ahma_mcp::operation_monitor::recorded_command(&written);
        assert!(!reported.contains(SECRET), "the hub is sent a secret");
        let mut op = Operation::new("op_mine", "run_terminal_command", OpStatus::Running);
        op.command = Some(reported);
        op.cwd = Some(state.windows[0].working_dir.clone());
        op.origin = Some(ahma_core::agent::AGENT_TOOL_CLIENT.to_string());
        state.operations.push(op);
        super::sync_operations_to_windows(&mut state);

        assert_eq!(
            state.windows.len(),
            2,
            "the step's own operation adds no card"
        );
        assert_eq!(state.windows[0].op_id.as_deref(), Some("op_mine"));
    }

    #[test]
    fn a_bound_step_that_fails_cancels_the_rest_of_the_plan() {
        use crate::state::{OpStatus, Operation, WindowStatus};
        let mut state = AppState::new("http://127.0.0.1:9", "HTTP", true);
        two_step_plan(&mut state);
        let (first, second) = (state.windows[0].id, state.windows[1].id);
        state.operations.push(Operation::new(
            "op_build",
            "run_terminal_command",
            OpStatus::Running,
        ));
        super::bind_step_to_operation(first, "op_build".into(), &mut state);

        state.operations[0].status = OpStatus::Failed;
        super::sync_operations_to_windows(&mut state);
        let status = |id| state.windows.iter().find(|w| w.id == id).unwrap().status;
        assert_eq!(status(first), WindowStatus::Error);
        assert_eq!(status(second), WindowStatus::Cancelled);
    }

    /// SPEC R-GUI.9: a browser session changes no setting, and choosing a
    /// model is no exception.
    #[test]
    fn only_a_session_that_may_save_answers_writes_a_model_choice_to_settings() {
        assert!(super::model_choice_is_saved_to_settings(
            &crate::state::Capabilities::terminal()
        ));
        assert!(!super::model_choice_is_saved_to_settings(
            &restricted_state().caps
        ));
    }

    fn restricted_state() -> AppState {
        const RULES: &[crate::state::CommandRule] = &[
            crate::state::CommandRule {
                head: "/help",
                refuse_first_arg: &[],
                only_first_arg: &[],
            },
            crate::state::CommandRule {
                head: "/doctor",
                refuse_first_arg: &["fix"],
                only_first_arg: &[],
            },
            crate::state::CommandRule {
                head: "/skills",
                refuse_first_arg: &[],
                only_first_arg: &[],
            },
            crate::state::CommandRule {
                head: "/skill",
                refuse_first_arg: &[],
                only_first_arg: &[],
            },
        ];
        const REFUSED: &[crate::state::CommandRefusal] = &[
            crate::state::CommandRefusal {
                head: "/setup",
                first_args: &[],
                why: "it changes settings. Run it in `ahma tui`.",
            },
            crate::state::CommandRefusal {
                head: "/doctor",
                first_args: &["fix"],
                why: "it applies a change to your files. Run it in `ahma tui`.",
            },
            crate::state::CommandRefusal {
                head: "/mcp",
                first_args: &["list"],
                why: "it only reads, but this surface does not show it. Run it in `ahma tui`.",
            },
            crate::state::CommandRefusal {
                head: "/mcp",
                first_args: &[],
                why: "it changes which MCP servers ahma uses. Run it in `ahma tui`.",
            },
        ];
        let mut state = AppState::new("http://127.0.0.1:9", "HTTP", true);
        state.surface = ahma_common::hub::Surface::Web;
        state.caps = crate::state::Capabilities {
            host_commands: false,
            persistent_answers: false,
            wait_for_presentation: true,
            terminal_views: false,
            commands: crate::state::CommandPolicy::Only {
                allow: RULES,
                refused: REFUSED,
            },
        };
        state
    }

    /// A workspace holding one Agent Skill, `tui-test`.
    fn workspace_with_a_skill() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(".agents").join("skills").join("tui-test");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            "---\nname: tui-test\ndescription: Exercise the skill runner.\n---\nAnswer in haiku.\n",
        )
        .unwrap();
        tmp
    }

    /// A session whose MCP servers are the ones saved under `dir`, in a home
    /// that configures only what `editor_servers` names.
    fn mcp_session(dir: &std::path::Path, home: &std::path::Path) -> AppState {
        // SAFETY: debug-only test seam; nextest isolates each test in its own process.
        unsafe { std::env::set_var("AHMA_TEST_HOME", home) };
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.mcp_connections = crate::mcp_connections::McpConnectionManager::load(dir).unwrap();
        state
    }

    fn saved_mcp_servers(dir: &std::path::Path) -> String {
        std::fs::read_to_string(dir.join(".ahma").join("mcp-clients.toml")).unwrap_or_default()
    }

    /// `/mcp add` says "Added" for a server that is in the file. One that
    /// could not be written is in use for the session only, and the reply
    /// says so with why: it used to say "Added" either way.
    #[test]
    fn an_mcp_server_that_could_not_be_saved_is_not_reported_as_saved() {
        let (home, good, bad) = (
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        );
        let _home = crate::HOME_SEAM_GUARD.lock();

        let mut state = mcp_session(good.path(), home.path());
        super::dispatch_nav_command("/mcp add http http://127.0.0.1:9/mcp one", &mut state);
        assert!(last_notice(&state).starts_with("Added HTTP MCP server `one`"));
        assert!(!last_notice(&state).contains("not saved"));
        assert!(saved_mcp_servers(good.path()).contains("one"));
        super::dispatch_nav_command("/mcp add stdio node server.js --name two", &mut state);
        assert!(last_notice(&state).starts_with("Added stdio MCP server `two`"));
        assert!(saved_mcp_servers(good.path()).contains("two"));

        // Where `.ahma` is a file, nothing can be written under it.
        std::fs::write(bad.path().join(".ahma"), "in the way").unwrap();
        let mut state = mcp_session(bad.path(), home.path());
        for (cmd, name) in [
            ("/mcp add http http://127.0.0.1:9/mcp one", "one"),
            ("/mcp add stdio node server.js --name two", "two"),
        ] {
            super::dispatch_nav_command(cmd, &mut state);
            let said = last_notice(&state);
            assert!(said.contains("not saved"), "{cmd}: {said}");
            assert!(said.contains("this session"), "{cmd}: {said}");
            assert!(
                state.mcp_connections.servers.iter().any(|s| s.name == name),
                "{name} is in use until the session ends"
            );
        }
        super::dispatch_nav_command("/mcp remove one", &mut state);
        let said = last_notice(&state);
        assert!(
            said.contains("Removed") && said.contains("not saved"),
            "{said}"
        );

        unsafe { std::env::remove_var("AHMA_TEST_HOME") };
    }

    /// `/mcp remove` of a name that is no server says so, and writes nothing.
    /// It used to answer "Removed" whatever was typed.
    #[test]
    fn removing_an_mcp_server_that_is_not_there_says_so() {
        let (home, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let _home = crate::HOME_SEAM_GUARD.lock();
        let mut state = mcp_session(dir.path(), home.path());
        super::dispatch_nav_command("/mcp add http http://127.0.0.1:9/mcp one", &mut state);
        let before = saved_mcp_servers(dir.path());

        super::dispatch_nav_command("/mcp remove won", &mut state);
        let said = last_notice(&state);
        assert!(said.contains("No MCP server is named `won`"), "{said}");
        assert!(said.contains("one"), "it names the ones there are: {said}");
        assert_eq!(saved_mcp_servers(dir.path()), before);

        super::dispatch_nav_command("/mcp remove one", &mut state);
        assert_eq!(last_notice(&state), "Removed MCP server `one`.");
        assert!(!saved_mcp_servers(dir.path()).contains("one"));

        unsafe { std::env::remove_var("AHMA_TEST_HOME") };
    }

    /// A server an editor's own MCP configuration names is found again every
    /// time ahma starts, so removing it lasts only for the session. The reply
    /// says that, and where to remove it for good.
    #[test]
    fn removing_a_server_an_editor_configures_says_it_will_be_back() {
        let (home, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let cursor = home.path().join(".cursor");
        std::fs::create_dir_all(&cursor).unwrap();
        std::fs::write(
            cursor.join("mcp.json"),
            serde_json::json!({ "mcpServers": { "theirs": { "url": "http://127.0.0.1:9" } } })
                .to_string(),
        )
        .unwrap();
        let _home = crate::HOME_SEAM_GUARD.lock();
        let mut state = mcp_session(dir.path(), home.path());
        assert!(
            state
                .mcp_connections
                .servers
                .iter()
                .any(|s| s.name == "theirs")
        );

        super::dispatch_nav_command("/mcp remove theirs", &mut state);
        let said = last_notice(&state);
        assert!(said.starts_with("Removed MCP server `theirs`"), "{said}");
        assert!(said.contains("for this session"), "{said}");
        assert!(said.contains("editor"), "{said}");

        unsafe { std::env::remove_var("AHMA_TEST_HOME") };
    }

    /// A session for `ws`, a folder that is not the directory the tests run in.
    fn session_for(ws: &std::path::Path) -> AppState {
        let here = std::env::current_dir().unwrap();
        assert_ne!(
            dunce::canonicalize(ws).unwrap(),
            dunce::canonicalize(&here).unwrap(),
            "the test needs a workspace that is not the current directory"
        );
        let mut state = AppState::new("http://127.0.0.1:9", "HTTP", true);
        state.workspace = ws.display().to_string();
        state
    }

    fn dev_profile() -> crate::agent_config::AgentProfile {
        crate::agent_config::AgentProfile {
            name: "dev".into(),
            model: "model-of-the-dev-profile".into(),
            provider_url: "http://127.0.0.1:9/v1".into(),
            system_prompt: "Answer as the other workspace's profile.".into(),
            tool_approval: true,
            max_turns: 42,
            mcp_servers: Vec::new(),
        }
    }

    /// `/agent list` and `/agent load` read the profiles of the session's
    /// workspace (SPEC R-UI.11). They used to read the current directory's.
    #[test]
    fn agent_profiles_are_listed_and_loaded_from_the_sessions_workspace() {
        let ws = tempfile::tempdir().unwrap();
        crate::agent_config::upsert_profile(ws.path(), dev_profile()).unwrap();
        let mut state = session_for(ws.path());

        super::dispatch_nav_command("/agent list", &mut state);
        assert!(
            last_notice(&state).contains("- dev"),
            "{}",
            last_notice(&state)
        );

        super::dispatch_nav_command("/agent load dev", &mut state);
        assert_eq!(last_notice(&state), "Loaded profile `dev`.");
        assert_eq!(state.active_profile.as_deref(), Some("dev"));
        assert_eq!(state.selected_model(), "model-of-the-dev-profile");
    }

    /// A turn takes its active profile's limits and prompt from the session's
    /// workspace (SPEC R-UI.11).
    #[test]
    fn a_turn_reads_its_active_profile_from_the_sessions_workspace() {
        let ws = tempfile::tempdir().unwrap();
        crate::agent_config::upsert_profile(ws.path(), dev_profile()).unwrap();
        let mut state = session_for(ws.path());
        state.active_profile = Some("dev".into());

        let cfg = super::mcp_chat_config(&state);
        assert_eq!(cfg.max_turns, 42);
        let prompt = super::build_system_prompt(&state);
        assert!(
            prompt.contains("Answer as the other workspace's profile."),
            "{prompt}"
        );
    }

    /// The project's own prompts are the session's workspace's (SPEC R-UI.11).
    #[test]
    fn the_projects_prompts_are_read_from_the_sessions_workspace() {
        let ws = tempfile::tempdir().unwrap();
        let dir = ws.path().join(".ahma");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("prompts.toml"),
            "[agent]\nsystem = \"PROMPT-OF-THE-OTHER-WORKSPACE\"\n",
        )
        .unwrap();
        let mut state = session_for(ws.path());
        state.mcp_enabled = true;

        let prompt = super::build_system_prompt(&state);
        assert!(prompt.contains("PROMPT-OF-THE-OTHER-WORKSPACE"), "{prompt}");
    }

    /// `/agent save` and `/agent delete` write the session's workspace (SPEC
    /// R-UI.11).
    #[test]
    fn agent_profiles_are_saved_to_and_deleted_from_the_sessions_workspace() {
        let ws = tempfile::tempdir().unwrap();
        let mut state = session_for(ws.path());
        let saved = |ws: &std::path::Path| {
            crate::agent_config::load_profiles(ws)
                .unwrap()
                .profiles
                .contains_key("dev")
        };

        super::dispatch_nav_command("/agent save dev", &mut state);
        assert_eq!(last_notice(&state), "Saved profile `dev`.");
        assert!(saved(ws.path()));

        super::dispatch_nav_command("/agent delete dev", &mut state);
        assert_eq!(last_notice(&state), "Deleted profile `dev`.");
        assert!(!saved(ws.path()));
    }

    /// `/export markdown` writes under the session's workspace, as its row in
    /// the command table says (SPEC R-UI.11).
    #[test]
    fn an_export_is_written_under_the_sessions_workspace() {
        let ws = tempfile::tempdir().unwrap();
        let mut state = session_for(ws.path());

        super::dispatch_nav_command("/export markdown", &mut state);
        let exports = ws.path().join(".ahma").join("exports");
        let written = std::fs::read_dir(&exports)
            .unwrap_or_else(|e| panic!("{}: {e}", exports.display()))
            .filter(|e| e.as_ref().unwrap().file_name() != ".gitignore")
            .count();
        assert_eq!(written, 1);
        let said = last_notice(&state);
        assert!(said.contains(&exports.display().to_string()), "{said}");
    }

    /// An export holds a whole conversation: only the user may read it, and it
    /// is not committed by accident (root SPEC R-LOG.13). A directory an earlier
    /// version made gets both; the workspace's `.ahma/`, which holds committed
    /// files, keeps its permissions.
    #[test]
    fn an_export_is_private_and_ignored_by_git() {
        let ws = tempfile::tempdir().unwrap();
        let exports = ws.path().join(".ahma").join("exports");
        std::fs::create_dir_all(&exports).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            for dir in [ws.path().join(".ahma"), exports.clone()] {
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }

        super::dispatch_nav_command("/export markdown", &mut session_for(ws.path()));
        let ignored = std::fs::read_to_string(exports.join(".gitignore")).unwrap();
        assert!(ignored.lines().any(|l| l == "*"), "{ignored}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode =
                |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            let export = std::fs::read_dir(&exports)
                .unwrap()
                .map(|e| e.unwrap().path())
                .find(|p| p.extension().is_some_and(|x| x == "md"))
                .expect("an export");
            assert_eq!((mode(&exports), mode(&export)), (0o700, 0o600));
            assert_eq!(mode(&ws.path().join(".ahma")), 0o755);
        }
    }

    /// The session file is written to the session's workspace, and the next
    /// session for that folder starts on it (SPEC R-UI.11).
    #[test]
    fn the_session_file_is_written_to_the_sessions_workspace() {
        let ws = tempfile::tempdir().unwrap();
        let state = session_for(ws.path());
        let cfg = crate::session_config::TuiSessionConfig {
            provider: "Ollama".into(),
            model: "chosen-here".into(),
            provider_url: Some("http://127.0.0.1:9/v1".into()),
            mcp_enabled: true,
            active_profile: None,
            window_llms: Default::default(),
            recent: Vec::new(),
        };

        super::write_session_file(&state, &cfg);
        let saved = crate::session_config::TuiSessionConfig::load(ws.path())
            .unwrap()
            .expect("written under the workspace");
        assert_eq!(saved.model, "chosen-here");

        let next = AppState::in_workspace("http://127.0.0.1:9", "HTTP", true, Some(ws.path()));
        assert_eq!(next.selected_model(), "chosen-here");
    }

    /// A session with no workspace has nowhere to keep these files: it says
    /// so and writes nothing, and above all not into the current directory. A
    /// command that is not `/agent` is still answered as itself.
    #[test]
    fn a_session_with_no_workspace_says_so_and_writes_nothing() {
        let mut state = AppState::new("http://127.0.0.1:9", "HTTP", true);
        state.workspace.clear();
        let here = std::env::current_dir().unwrap().join(".ahma");

        for cmd in ["/agent list", "/agent save dev", "/export markdown"] {
            super::dispatch_nav_command(cmd, &mut state);
            let said = last_notice(&state);
            assert!(said.contains("no workspace folder"), "{cmd}: {said}");
        }
        assert!(!here.join("agent-profiles.toml").exists());
        assert!(!here.join("exports").exists());

        super::dispatch_nav_command("/tools", &mut state);
        assert_eq!(last_notice(&state), "No tools discovered yet.");
    }

    /// An active profile's turn log goes under the session's workspace (SPEC
    /// R-UI.11).
    #[tokio::test]
    async fn a_profiles_turn_log_is_appended_under_the_sessions_workspace() {
        use ahma_common::timeouts::{TestTimeouts, TimeoutCategory};
        let ws = tempfile::tempdir().unwrap();
        let mut state = session_for(ws.path());
        state.active_profile = Some("dev".into());

        super::append_profile_transcript(&state);
        let log_dir = ws.path().join(".ahma").join("conversations").join("dev");
        let appended = ahma_mcp::test_utils::concurrency::wait_for_condition(
            TestTimeouts::get(TimeoutCategory::Quick),
            TestTimeouts::poll_interval(),
            || async { log_dir.is_dir() },
        )
        .await;
        assert!(appended, "nothing under {}", log_dir.display());
    }

    fn last_notice(state: &AppState) -> String {
        state
            .chat
            .entries()
            .iter()
            .rev()
            .find_map(|e| match e {
                crate::state::ChatEntry::Assistant { content, .. } => Some(content.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    /// `!` runs in the host shell, outside the sandbox, and only what a human
    /// types in a terminal or in ahma's own window may start it (SPEC R24.14,
    /// R-DESK.4, R-GUI.9). Text sent from a browser reaches the same parser,
    /// so the refusal is here, not in the page: no window opens and nothing
    /// is spawned.
    #[tokio::test]
    async fn bang_is_refused_without_the_capability() {
        let mut state = restricted_state();
        state.workspace = tempfile::tempdir().unwrap().path().display().to_string();
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        state.bridge_tx = Some(tx);

        super::submit_text(&mut state, "!echo escaped".to_string());

        assert!(state.windows.is_empty(), "no window was opened");
        assert!(rx.try_recv().is_err(), "nothing ran");
        assert!(last_notice(&state).contains("outside the sandbox"));
        assert!(
            last_notice(&state).contains("`ahma tui` or `ahma desktop`"),
            "it says where"
        );

        // The terminal still has it, and says nothing in the conversation:
        // the command's own window is drawn there.
        let mut terminal = AppState::new("http://127.0.0.1:9", "HTTP", true);
        terminal.workspace = state.workspace.clone();
        super::submit_text(&mut terminal, "!echo ok".to_string());
        assert_eq!(terminal.windows.len(), 1);
        assert!(
            !terminal.chat.entries().iter().any(|e| matches!(
                e,
                crate::state::ChatEntry::Assistant { content, .. } if content.contains("work list")
            )),
            "no notice a terminal does not need"
        );
    }

    /// Anything not named is refused, so a command added later is closed to a
    /// restricted session until someone opens it.
    #[test]
    fn a_restricted_session_runs_only_the_commands_it_names() {
        let mut state = restricted_state();
        let before = format!("{:?}", state.modal);
        for refused in [
            "/setup set tools.timeout_secs 9",
            "/sync",
            "/mcp add stdio rm -rf /",
            "/connect",
            "/provider add x http://y",
            "/doctor fix 1",
            "/agent save a",
            "/quit",
            "/exit",
            "/some-skill do things",
        ] {
            state.chat.clear();
            super::dispatch_nav_command(refused, &mut state);
            let said = last_notice(&state);
            assert!(
                said.contains("is not available here") || said.contains("Unknown command"),
                "{refused} must be refused, got: {said}"
            );
            assert_eq!(state.chat.entries().len(), 1, "{refused} ran: {said}");
        }
        assert!(!state.should_quit, "/quit must not end the session");
        assert_eq!(
            before,
            format!("{:?}", state.modal),
            "a refused command must open nothing"
        );
        for allowed in ["/help", "/doctor", "/doctor how is my setup"] {
            state.chat.clear();
            super::dispatch_nav_command(allowed, &mut state);
            let said = last_notice(&state);
            assert!(
                !said.contains("is not available here") && !said.contains("Unknown command"),
                "{allowed} must run, got: {said}"
            );
        }
        // The terminal's policy is unchanged.
        assert!(crate::state::Capabilities::terminal().allows_command("/setup set x y"));
    }

    /// A refusal says why this command is not run here and where it is, in the
    /// words written for that command (SPEC R-GUI.9), and names the form that
    /// was refused when only one form is.
    #[test]
    fn a_refused_command_says_why_and_where() {
        let mut state = restricted_state();
        for (typed, named, why) in [
            ("/setup set x 9", "`/setup`", "it changes settings"),
            ("/doctor fix 1", "`/doctor fix`", "applies a change"),
            ("/mcp add stdio rm -rf /", "`/mcp`", "changes which MCP"),
            ("/mcp list", "`/mcp list`", "it only reads"),
        ] {
            state.chat.clear();
            super::dispatch_nav_command(typed, &mut state);
            let said = last_notice(&state);
            assert!(
                said.starts_with(&format!("{named} is not available here: ")),
                "{typed}: {said}"
            );
            assert!(said.contains(why), "{typed}: {said}");
            assert!(said.contains("`ahma tui`"), "{typed}: {said}");
        }
    }

    /// `/run` with nothing after it is a real command missing its argument, not
    /// one ahma does not know: it is what a menu sends for "Run a tool" when it
    /// has nowhere to put the name for the human to finish.
    #[test]
    fn a_bare_run_is_answered_with_its_usage() {
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        for typed in ["/run", "/run "] {
            state.chat.clear();
            super::dispatch_nav_command(typed, &mut state);
            let said = last_notice(&state);
            assert!(
                said.starts_with("Usage: /run <tool> {json}"),
                "{typed:?}: {said}"
            );
        }
        // Not a prefix: a longer word is some other command, or a skill of
        // that name on this machine. Either way it is not `/run`.
        state.chat.clear();
        super::dispatch_nav_command("/runner", &mut state);
        let said = last_notice(&state);
        assert!(!said.starts_with("Usage: /run"), "{said}");
    }

    /// A read-only command is not told it "changes ahma itself", and a typo is
    /// not told it is forbidden: each is a different fact about the command.
    #[test]
    fn a_command_ahma_does_not_know_is_called_unknown_not_refused() {
        let mut state = restricted_state();
        for typed in ["/stup", "/some-skill do things", "/3", "/x3"] {
            state.chat.clear();
            super::dispatch_nav_command(typed, &mut state);
            let said = last_notice(&state);
            assert!(said.starts_with("Unknown command `"), "{typed}: {said}");
            assert!(!said.contains("not available here"), "{typed}: {said}");
            assert!(
                said.contains("`/<name>`"),
                "the hint names the form that runs here: {said}"
            );
            assert!(!said.contains("do things"), "arguments are not echoed");
        }
        // A known command with a refused form and no words written for it still
        // gets a refusal, never "unknown".
        state.chat.clear();
        state.caps.commands = crate::state::CommandPolicy::Only {
            allow: &[crate::state::CommandRule {
                head: "/doctor",
                refuse_first_arg: &["fix"],
                only_first_arg: &[],
            }],
            refused: &[],
        };
        super::dispatch_nav_command("/doctor fix 1", &mut state);
        let said = last_notice(&state);
        assert!(
            said.starts_with("`/doctor fix` is not available here"),
            "{said}"
        );
    }

    /// A skill typed as `/<name>` runs wherever `/skill <name>` runs it
    /// (SPEC R-GUI.9, R-SK8): a restricted session does with the bare name
    /// exactly what it does with the long form.
    #[test]
    fn a_skill_typed_bare_runs_where_skills_run() {
        let tmp = workspace_with_a_skill();
        let mut state = restricted_state();
        state.workspace = tmp.path().to_string_lossy().into_owned();

        let what_happened = |state: &AppState| format!("{:?}", state.chat.entries());
        super::dispatch_nav_command("/skill tui-test write a poem", &mut state);
        let by_its_long_form = what_happened(&state);
        assert!(
            state.active_skills.iter().any(|s| s.name == "tui-test")
                || by_its_long_form.contains("No LLM configured"),
            "the long form reaches the skill runner: {by_its_long_form}"
        );

        state.chat.clear();
        state.active_skills.clear();
        super::dispatch_nav_command("/tui-test write a poem", &mut state);
        let bare = what_happened(&state);
        assert!(!bare.contains("Unknown command"), "{bare}");
        assert!(!bare.contains("is an Agent Skill"), "{bare}");
        assert_eq!(
            bare.replace("/tui-test write a poem", "/skill tui-test write a poem"),
            by_its_long_form,
            "the bare name does what the long form does"
        );

        // And the listing says so.
        state.chat.clear();
        super::dispatch_nav_command("/skills", &mut state);
        let said = last_notice(&state);
        assert!(said.contains("`/<name> [args]`"), "{said}");
    }

    /// The bare name reaches the skill runner and nothing else. A command the
    /// session refuses is still refused when a skill has its name, and a
    /// built-in command the session was never given is not run by typing it:
    /// the allow-list decides commands, whatever skills exist.
    #[test]
    fn a_bare_skill_name_is_not_a_way_to_a_command() {
        let tmp = workspace_with_a_skill();
        // A skill named like a command the session refuses with a reason, and
        // one named like a built-in the session has not decided at all.
        for name in ["setup", "quit"] {
            let dir = tmp.path().join(".agents").join("skills").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: Not the command.\n---\nBody.\n"),
            )
            .unwrap();
        }
        let mut state = restricted_state();
        state.workspace = tmp.path().to_string_lossy().into_owned();

        super::dispatch_nav_command("/setup set tools.timeout_secs 9", &mut state);
        let said = last_notice(&state);
        assert!(said.starts_with("`/setup` is not available here"), "{said}");
        assert!(
            state.active_skills.is_empty(),
            "the skill did not run either"
        );

        // `/quit` is a built-in this session names nowhere. Typed here it is
        // the skill of that name, as `/skill quit` is, and never the command.
        state.chat.clear();
        super::dispatch_nav_command("/quit", &mut state);
        assert!(!state.should_quit, "the built-in did not run");
        let said = format!("{:?}", state.chat.entries());
        assert!(
            state.active_skills.iter().any(|s| s.name == "quit")
                || said.contains("No LLM configured"),
            "the skill of that name did: {said}"
        );

        // A session that does not run `/skill` does not run a bare name.
        state.chat.clear();
        state.active_skills.clear();
        state.caps.commands = crate::state::CommandPolicy::Only {
            allow: &[crate::state::CommandRule {
                head: "/help",
                refuse_first_arg: &[],
                only_first_arg: &[],
            }],
            refused: &[],
        };
        super::dispatch_nav_command("/tui-test write a poem", &mut state);
        let said = last_notice(&state);
        assert!(said.contains("does not run skills"), "{said}");
        assert!(state.active_skills.is_empty());
        assert_eq!(state.chat.entries().len(), 1, "{said}");
    }

    /// A rule can name the only forms of a command that run (`/mcp refresh`):
    /// the command alone and every other form stay refused, so a form added
    /// later is closed until someone opens it.
    #[test]
    fn a_rule_can_open_one_form_of_a_command() {
        const ALLOW: &[crate::state::CommandRule] = &[crate::state::CommandRule {
            head: "/mcp",
            refuse_first_arg: &[],
            only_first_arg: &["refresh"],
        }];
        const REFUSED: &[crate::state::CommandRefusal] = &[crate::state::CommandRefusal {
            head: "/mcp",
            first_args: &[],
            why: "it changes which MCP servers ahma uses. Run it in `ahma tui`.",
        }];
        let mut caps = crate::state::Capabilities::terminal();
        caps.commands = crate::state::CommandPolicy::Only {
            allow: ALLOW,
            refused: REFUSED,
        };
        assert!(caps.allows_command("/mcp refresh"));
        assert!(caps.refusal("/mcp refresh").is_none());
        for closed in [
            "/mcp",
            "/mcp add stdio rm -rf /",
            "/mcp remove x",
            "/mcp on",
            "/mcp refreshx",
        ] {
            assert!(!caps.allows_command(closed), "{closed}");
            assert!(caps.refusal(closed).is_some(), "{closed} says why");
        }
    }

    /// Before the sandbox locks, `sandbox_status` holds the initial `"UNKNOWN"`.
    /// The guard meant to suppress that from the model's system prompt compared
    /// against lowercase `"unknown"`, which no producer ever emits — so the
    /// guard was dead and every pre-lock turn told the model
    /// `Sandbox: UNKNOWN`, which is noise at best and misleading at worst.
    #[test]
    fn system_prompt_omits_the_sandbox_line_until_the_state_is_known() {
        let state = crate::state::AppState::new("http://localhost:0", "test", true);
        let prompt = super::build_system_prompt(&state);
        assert!(
            !prompt.contains("Sandbox: UNKNOWN"),
            "an unknown sandbox state must not be announced to the model: {prompt}"
        );
    }

    /// A sandbox denial is a first-class outcome, not a flavour of success
    /// (SPEC R24.7, R-PERM.7). `format_friendly_end` matched three statuses and
    /// sent everything else to `_ => "Finished"`, so a denied operation's card
    /// read "Finished in 12ms" — the single worst thing it could say about a
    /// refused write. The refused path must appear too, or the row does not tell
    /// the user what to do about it.
    #[test]
    fn friendly_end_line_names_a_denial_instead_of_calling_it_finished() {
        use crate::state::{OpStatus, Operation};
        let mut op = Operation::new("op-1", "run_terminal_command", OpStatus::Denied);
        op.duration_ms = Some(12);
        op.denial = Some((
            "/etc/hosts".to_string(),
            ahma_common::config::ScopeAccess::Rw,
        ));

        let line = super::format_friendly_end(&op);

        assert!(
            !line.contains("Finished"),
            "a denial must not be reported as a finish: {line}"
        );
        assert!(
            line.to_lowercase().contains("denied"),
            "the line must say it was denied: {line}"
        );
        assert!(
            line.contains("/etc/hosts"),
            "the line must name the refused path: {line}"
        );
    }

    /// Regression for issue #484: the provider's declared `num_ctx` must be
    /// discoverable from its base URL so `resolve_token_prefs` can populate
    /// `context_length` without an explicit `--context-length` flag.
    #[test]
    fn provider_num_ctx_matches_base_url_ignoring_trailing_slash() {
        use ahma_common::config::{AhmaConfig, ProviderEntry, ProviderKind};
        let cfg = AhmaConfig {
            providers: vec![
                ProviderEntry {
                    name: "ollama-local".to_string(),
                    kind: ProviderKind::OpenAi,
                    base_url: "http://localhost:11434/v1/".to_string(),
                    default_model: "m".to_string(),
                    api_key: None,
                    num_ctx: Some(16_384),
                },
                ProviderEntry {
                    name: "no-ctx".to_string(),
                    kind: ProviderKind::OpenAi,
                    base_url: "http://localhost:9999/v1".to_string(),
                    default_model: "m".to_string(),
                    api_key: None,
                    num_ctx: None,
                },
            ],
        };
        assert_eq!(
            cfg.num_ctx_for_base_url("http://localhost:11434/v1"),
            Some(16_384),
            "trailing-slash difference must not hide the provider"
        );
        assert_eq!(cfg.num_ctx_for_base_url("http://localhost:9999/v1"), None);
        assert_eq!(cfg.num_ctx_for_base_url("http://elsewhere/v1"), None);
    }

    #[test]
    fn resolve_token_prefs_defaults_ollama_endpoints_to_default_num_ctx() {
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.llm_selection = Some(crate::state::LlmSelection::named(
            "http://localhost:11434/v1",
            "qwen3.8:27b-mlx",
        ));
        let (_min, _small, context_length) = super::resolve_token_prefs(&state);
        assert_eq!(
            context_length,
            Some(ahma_common::config::DEFAULT_OLLAMA_NUM_CTX)
        );
    }

    /// Team policy forbids a call to a tool whoever makes it (root SPEC
    /// R-POLICY.2, R-POLICY.3). The model's call was refused and the Tools
    /// panel marked the tool *not allowed by policy*, while `/run` typed by a
    /// person sent the same call: to an external server at once, outside
    /// ahma's sandbox, and for ahma's own tool to a worker whose gate does not
    /// know the workspace. Nothing is started and the reply says why.
    #[tokio::test]
    async fn run_refuses_a_tool_team_policy_forbids() {
        use ahma_common::policy::{Action, PolicyOverlay, Request, Resource};

        // Names no other test uses: the overlay is the process's.
        const FORBIDDEN: [&str; 2] = ["policy-test-server::wipe", "policy_test_wipe"];
        struct ForbidTheseTools;
        impl PolicyOverlay for ForbidTheseTools {
            fn forbids(&self, request: &Request<'_>) -> Option<String> {
                match request.resource {
                    Resource::Tool(tool)
                        if request.action == Action::CallTool && FORBIDDEN.contains(&tool) =>
                    {
                        Some("team policy `no-wipe`".to_string())
                    }
                    _ => None,
                }
            }
        }
        let _ = ahma_common::policy::install_overlay(std::sync::Arc::new(ForbidTheseTools));

        let folder = tempfile::tempdir().unwrap();
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.workspace = folder.path().display().to_string();
        // A session that could make the call: it has its worker's address.
        state.mcp_http_base_url = "http://127.0.0.1:9".to_string();
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        state.bridge_tx = Some(tx);

        for tool in FORBIDDEN {
            state.chat.clear();
            super::dispatch_nav_command(&format!("/run {tool} {{}}"), &mut state);
            let said = last_notice(&state);
            assert!(said.contains("not allowed by policy"), "{tool}: {said}");
            assert!(
                said.contains("no-wipe"),
                "{tool}: the reason is given: {said}"
            );
        }
        tokio::task::yield_now().await;
        assert!(rx.try_recv().is_err(), "and no call was started");
    }

    #[test]
    fn parse_run_command_defaults_to_empty_object() {
        let (tool, args) = parse_run_command("status").unwrap();
        assert_eq!(tool, "status");
        assert_eq!(args, json!({}));
    }

    #[test]
    fn parse_run_command_accepts_json_object() {
        let (tool, args) = parse_run_command("await {\"id\":\"op_123\"}").unwrap();
        assert_eq!(tool, "await");
        assert_eq!(args, json!({"id": "op_123"}));
    }

    #[test]
    fn parse_run_command_rejects_invalid_json() {
        let error = parse_run_command("status {not-json}").unwrap_err();
        assert!(error.contains("Invalid JSON arguments"));
    }

    #[test]
    fn parse_run_command_rejects_non_object_json() {
        let error = parse_run_command("status []").unwrap_err();
        assert!(error.contains("expects a JSON object"));
    }

    #[test]
    fn minimize_command_toggles_persists_and_reports() {
        use crate::state::AppState;
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: debug-only test seam; nextest isolates each test in its own process.
        let _home = crate::HOME_SEAM_GUARD.lock();
        unsafe {
            std::env::set_var("AHMA_TEST_HOME", dir.path());
        }

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        assert!(!state.minimize_tokens, "default off");

        // An unrecognised argument is still claimed (returns true) but changes nothing.
        assert!(super::handle_minimize_nav_command(
            "/minimize bogus",
            &mut state
        ));
        assert!(!state.minimize_tokens);

        // Turn on: live display flag, session override, and persisted setting.
        assert!(super::handle_minimize_nav_command(
            "/minimize on",
            &mut state
        ));
        assert!(state.minimize_tokens);
        assert_eq!(state.token_prefs.minimize_tokens, Some(true));
        assert!(
            ahma_common::config::AhmaSettings::load()
                .tools
                .minimize_tokens
        );

        // Turn off again, persisted.
        assert!(super::handle_minimize_nav_command(
            "/minimize off",
            &mut state
        ));
        assert!(!state.minimize_tokens);
        assert!(
            !ahma_common::config::AhmaSettings::load()
                .tools
                .minimize_tokens
        );

        // A non-minimize command is not claimed by this handler.
        assert!(!super::handle_minimize_nav_command("/help", &mut state));

        unsafe {
            std::env::remove_var("AHMA_TEST_HOME");
        }
    }

    #[test]
    fn persist_selected_model_writes_and_clears_agent_settings() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: debug-only test seam; nextest isolates each test in its own process.
        let _home = crate::HOME_SEAM_GUARD.lock();
        unsafe {
            std::env::set_var("AHMA_TEST_HOME", dir.path());
        }

        super::persist_selected_model_to_settings(
            "Ollama",
            "gemma3:27b",
            &Some("http://localhost:11434".to_string()),
        );
        let s = ahma_common::config::AhmaSettings::load();
        assert_eq!(s.agent.provider.as_deref(), Some("Ollama"));
        assert_eq!(s.agent.model.as_deref(), Some("gemma3:27b"));
        assert_eq!(
            s.agent.provider_url.as_deref(),
            Some("http://localhost:11434")
        );

        // Empty values clear the fields.
        super::persist_selected_model_to_settings("", "", &None);
        let s2 = ahma_common::config::AhmaSettings::load();
        assert_eq!(s2.agent.provider, None);
        assert_eq!(s2.agent.model, None);
        assert_eq!(s2.agent.provider_url, None);

        unsafe {
            std::env::remove_var("AHMA_TEST_HOME");
        }
    }

    #[test]
    fn minimal_composer_drops_heavy_live_context() {
        use super::{FullComposer, MinimalComposer, PromptComposer, PromptParts};
        let parts = PromptParts {
            profile_prompt: String::new(),
            base: "BASE".to_string(),
            workspace_line: "Workspace: /w\n".to_string(),
            sandbox_line: "Sandbox: on\n".to_string(),
            skills_summary: "Skills: /demo\n".to_string(),
            active_skills: "<active_skill name=\"demo\">".to_string(),
            recent_ops: "OPS-HEAVY\n".to_string(),
            recent_failures: "FAILS-HEAVY\n".to_string(),
        };

        // The default composer includes the full live context.
        let full = FullComposer.compose(&parts);
        assert!(full.contains("OPS-HEAVY") && full.contains("FAILS-HEAVY"));
        assert!(full.contains("Workspace: /w") && full.contains("BASE"));
        assert!(full.contains("Skills: /demo") && full.contains("<active_skill name=\"demo\">"));

        // The minimal composer drops the token-heavy ops/failures, but keeps the
        // cheap workspace/sandbox lines, skills, and the agentic base.
        let minimal = MinimalComposer.compose(&parts);
        assert!(!minimal.contains("OPS-HEAVY") && !minimal.contains("FAILS-HEAVY"));
        assert!(minimal.contains("Workspace: /w") && minimal.contains("Sandbox: on"));
        assert!(
            minimal.contains("Skills: /demo") && minimal.contains("<active_skill name=\"demo\">")
        );
        assert!(minimal.contains("BASE"));
    }

    #[test]
    fn test_handle_window_nav_commands() {
        use crate::state::{AppState, TuiWindow};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);

        let w = TuiWindow {
            id: 3,
            label: "Test Window".to_string(),
            status: crate::state::WindowStatus::Running,
            content: vec![],
            collapsed: true,
            finished_at: None,
            duration_ms: None,
            last_output_at: None,
            runner: crate::state::WindowRunner::Host,
            command: "echo test".to_string(),
            working_dir: state.workspace.clone(),
            llm_model: None,
            visible: false,
            abort_tx: std::sync::Arc::new(tokio::sync::Mutex::new(None)),
            op_id: None,
        };
        state.windows.push(w);

        // Test /3 to restore and expand
        let handled = super::handle_window_nav_commands("/3", &mut state);
        assert!(handled);
        assert!(state.windows[0].visible);
        assert!(!state.windows[0].collapsed);

        // Test /x3 to close
        let handled_close = super::handle_window_nav_commands("/x3", &mut state);
        assert!(handled_close);
        assert!(!state.windows[0].visible);
        assert_eq!(
            state.windows[0].status,
            crate::state::WindowStatus::Cancelled
        );

        // Test /quit (primary advertised command) to quit
        let mut state_quit = AppState::new("http://localhost:3000", "HTTP", true);
        let handled_quit = super::handle_window_nav_commands("/quit", &mut state_quit);
        assert!(handled_quit);
        assert!(state_quit.should_quit);

        // Test /exit and /q (unadvertised aliases) also quit
        let handled_exit = super::handle_window_nav_commands("/exit", &mut state);
        assert!(handled_exit);
        assert!(state.should_quit);

        let mut state_q = AppState::new("http://localhost:3000", "HTTP", true);
        let handled_q = super::handle_window_nav_commands("/q", &mut state_q);
        assert!(handled_q);
        assert!(state_q.should_quit);
    }

    #[test]
    fn test_needs_approval_filtering() {
        use ahma_core::agent::{builtin_non_mutating_tool_names, needs_approval};
        let non_mutating = builtin_non_mutating_tool_names();

        // Gating write_file and replace_in_file by default
        assert!(needs_approval("write_file", false, &non_mutating));
        assert!(needs_approval("replace_in_file", false, &non_mutating));
        assert!(needs_approval("srv::write_file", false, &non_mutating));
        assert!(needs_approval("srv::replace_in_file", false, &non_mutating));
        // Not gating ahma's own read_file by default. Another server's tool
        // of that name is not ahma's, and is asked about (SPEC R-PERM.1.4).
        assert!(!needs_approval("read_file", false, &non_mutating));
        assert!(needs_approval("srv::read_file", false, &non_mutating));
        // Not gating the tools that raise their own grant question: a tool
        // prompt first would ask the human twice for one decision.
        assert!(!needs_approval("sandbox_grant", false, &non_mutating));
        assert!(!needs_approval("logs_approve", false, &non_mutating));

        // When tool_approval is enabled, all tools need approval
        assert!(needs_approval("read_file", true, &non_mutating));
        assert!(needs_approval("srv::list_dir", true, &non_mutating));
    }

    /// Two clients each ran an `op-1`. Pinning or opening one must touch
    /// that one, and live output for one must not land in the other.
    #[test]
    fn same_op_id_on_two_instances_stays_separate() {
        use crate::state::{ClickTarget, OpKey, OpStatus, Operation};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        let mut a = Operation::new("op-1", "cargo", OpStatus::Running);
        a.instance_id = Some("A".into());
        let mut b = Operation::new("op-1", "cargo", OpStatus::Running);
        b.instance_id = Some("B".into());
        state.operations.push(a);
        state.operations.push(b);

        let key_b = OpKey::of(&state.operations[1]);
        super::handle_click_target(ClickTarget::PinOperation(key_b.clone()), &mut state);
        assert!(!state.operations[0].pinned);
        assert!(state.operations[1].pinned);

        super::handle_click_target(ClickTarget::OpenOperationDetail(key_b.clone()), &mut state);
        assert_eq!(state.detail_op_key(), Some(key_b));

        super::handle_operation_output(&mut state, Some("B".into()), "op-1", "from B".into());
        assert!(
            state.operations[0]
                .stdout_tail
                .iter()
                .all(|l| l != "from B")
        );
        assert!(
            state.operations[1]
                .stdout_tail
                .iter()
                .any(|l| l == "from B")
        );

        // Output from a third instance whose op is not materialised yet must
        // not be spliced into A's or B's op.
        super::handle_operation_output(&mut state, Some("C".into()), "op-1", "from C".into());
        assert!(
            state
                .operations
                .iter()
                .all(|o| o.stdout_tail.iter().all(|l| l != "from C"))
        );
    }

    /// `/async` and `/sync` are the discoverable way to switch the mode, and
    /// they persist it to `~/.ahma/settings.toml` like the settings panel does.
    #[test]
    fn slash_async_and_sync_persist_the_execution_mode() {
        use ahma_common::config::{AhmaSettings, ExecutionPolicy};
        let dir = tempfile::tempdir().unwrap();
        let _home = crate::HOME_SEAM_GUARD.lock();
        // SAFETY: debug-only test seam; nextest isolates each test in its own process.
        unsafe { std::env::set_var("AHMA_TEST_HOME", dir.path()) };

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        assert!(super::handle_basic_nav_command("/async", &mut state));
        assert_eq!(
            AhmaSettings::load().tools.execution_mode,
            ExecutionPolicy::Async
        );
        assert_eq!(
            state.settings_editor.settings().tools.execution_mode,
            ExecutionPolicy::Async,
            "the settings panel shows the new mode"
        );

        assert!(super::handle_basic_nav_command("/sync", &mut state));
        assert_eq!(
            AhmaSettings::load().tools.execution_mode,
            ExecutionPolicy::Sync
        );

        unsafe { std::env::remove_var("AHMA_TEST_HOME") };
    }

    /// A setting changed from ahma's own window is recorded as changed there
    /// (SPEC R-GUI.7), not as changed in a terminal.
    #[test]
    fn a_setting_changed_in_the_window_is_audited_as_the_windows() {
        let dir = tempfile::tempdir().unwrap();
        let _home = crate::HOME_SEAM_GUARD.lock();
        // SAFETY: debug-only test seam; nextest isolates each test in its own process.
        unsafe { std::env::set_var("AHMA_TEST_HOME", dir.path()) };

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.surface = ahma_common::hub::Surface::Desktop;
        // The mode a fresh home does not have, so there is a change to record.
        assert!(super::handle_basic_nav_command("/sync", &mut state));
        assert!(super::handle_minimize_nav_command(
            "/minimize on",
            &mut state
        ));

        let log = ahma_common::permissions::audit_path().expect("a home");
        let entries = ahma_common::permissions::read_audit_entries(&log);
        let surfaces: Vec<(&str, &str)> = entries
            .iter()
            .map(|e| (e.subject.as_str(), e.surface.as_deref().unwrap_or("none")))
            .collect();
        assert_eq!(
            surfaces,
            [
                ("tools.execution_mode", "desktop"),
                ("tools.minimize_tokens", "desktop"),
            ]
        );

        unsafe { std::env::remove_var("AHMA_TEST_HOME") };
    }

    /// The surface of each audit record about `subject`, oldest first.
    fn audited_surfaces(subject: &str) -> Vec<String> {
        let log = ahma_common::permissions::audit_path().expect("a home");
        ahma_common::permissions::read_audit_entries(&log)
            .into_iter()
            .filter(|e| e.subject == subject)
            .map(|e| e.surface.unwrap_or_else(|| "none".to_string()))
            .collect()
    }

    /// The settings panel records a save, and a change to an Access row, under
    /// the surface of the session it is open in (SPEC R-GUI.7), whether a key
    /// or a click made it. It wrote `tui` whatever the session was; a terminal
    /// session's is still `tui`.
    #[test]
    fn the_settings_panel_records_the_sessions_surface() {
        use crate::state::ClickTarget;
        use ahma_common::hub::Surface;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let home = tempfile::tempdir().unwrap();
        let _home = crate::HOME_SEAM_GUARD.lock();
        // SAFETY: debug-only test seam; nextest isolates each test in its own process.
        unsafe { std::env::set_var("AHMA_TEST_HOME", home.path()) };
        let project = home.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        let panel_key = |state: &mut AppState, code: KeyCode| {
            let key = KeyEvent::new(code, KeyModifiers::NONE);
            assert!(super::handle_settings_key(key, state));
        };

        for surface in [Surface::Desktop, Surface::Tui] {
            let mut state = AppState::new("http://localhost:3000", "HTTP", true);
            state.surface = surface;
            state.workspace = project.to_string_lossy().into_owned();

            // Tools → execution mode: changed and saved by key, then by click.
            state.settings_editor.open_at(&project, "");
            for code in [KeyCode::Down, KeyCode::Char(' '), KeyCode::Char('s')] {
                panel_key(&mut state, code);
            }
            super::handle_click_target(ClickTarget::SettingsItem(1), &mut state);
            super::handle_click_target(ClickTarget::SettingsSave, &mut state);

            // Access → trust this folder: on by key and off by click, each on
            // its second press.
            state.settings_editor.open_at(&project, "trust this folder");
            panel_key(&mut state, KeyCode::Char(' '));
            panel_key(&mut state, KeyCode::Char(' '));
            assert!(ahma_core::approvals::is_workspace_trusted(&project));
            super::handle_click_target(ClickTarget::SettingsItem(0), &mut state);
            super::handle_click_target(ClickTarget::SettingsItem(0), &mut state);
            assert!(!ahma_core::approvals::is_workspace_trusted(&project));
        }

        assert_eq!(
            audited_surfaces("tools.execution_mode"),
            ["desktop", "desktop", "tui", "tui"]
        );
        assert_eq!(
            audited_surfaces(ahma_common::permissions::TRUSTED_WORKSPACE_TOOL),
            ["desktop", "desktop", "tui", "tui"]
        );
        unsafe { std::env::remove_var("AHMA_TEST_HOME") };
    }

    /// Answer `/setup` in a session on `surface`, yes to the GPU and no to the
    /// rest, and return the surface the GPU's audit records name.
    fn surfaces_of_a_setup_yes(surface: ahma_common::hub::Surface) -> Vec<String> {
        use crate::setup_view::Mode;
        use crossterm::event::KeyCode;
        let (mut f, _g) = setup_fixture();
        f.state.surface = surface;
        super::dispatch_nav_command("/setup", &mut f.state);
        assert!(f.state.setup_view.open);
        while f.state.setup_view.mode() == Mode::Review {
            let key = if setup_card_title(&f.state).contains("GPU") {
                'y'
            } else {
                'n'
            };
            setup_press(&mut f.state, KeyCode::Char(key));
        }
        assert!(gpu_on(), "the yes was applied");
        audited_surfaces("sandbox.allow_gpu")
    }

    /// A `/setup` yes is applied as answered on the session's surface (SPEC
    /// R-GUI.7). The view recorded it as the terminal's whatever the session
    /// was.
    #[test]
    fn a_setup_answer_is_audited_under_the_sessions_surface() {
        assert_eq!(
            surfaces_of_a_setup_yes(ahma_common::hub::Surface::Desktop),
            ["desktop"]
        );
    }

    /// And in a terminal session it is recorded as `tui`, as it always was.
    #[test]
    fn a_setup_answer_in_a_terminal_is_still_audited_as_the_terminals() {
        assert_eq!(
            surfaces_of_a_setup_yes(ahma_common::hub::Surface::Tui),
            ["tui"]
        );
    }

    fn press(state: &mut AppState, code: crossterm::event::KeyCode) {
        super::handle_chat_input_key(
            crossterm::event::KeyEvent::new(code, crossterm::event::KeyModifiers::NONE),
            state,
        );
    }

    /// ↑ on the first line recalls earlier input, ↓ walks back and restores
    /// what was being typed — the shell behaviour everyone expects.
    #[test]
    fn up_and_down_recall_earlier_input() {
        use crossterm::event::KeyCode;
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.focus = crate::state::Focus::Chat;
        for msg in ["first", "second"] {
            state.chat_input.insert_str(msg);
            super::submit_chat_input(&mut state);
        }
        state.chat_input.insert_str("draft");

        press(&mut state, KeyCode::Up);
        assert_eq!(state.chat_input_text(), "second");
        press(&mut state, KeyCode::Up);
        assert_eq!(state.chat_input_text(), "first");
        press(&mut state, KeyCode::Up);
        assert_eq!(state.chat_input_text(), "first", "stops at the oldest");
        press(&mut state, KeyCode::Down);
        assert_eq!(state.chat_input_text(), "second");
        press(&mut state, KeyCode::Down);
        assert_eq!(
            state.chat_input_text(),
            "draft",
            "back to what was being typed"
        );
    }

    /// A message that happens to look like `x5` is a message; closing window
    /// 5 is `/x5`. The bare form silently swallowed what the user typed.
    #[test]
    fn a_message_like_x5_is_not_swallowed_as_a_window_command() {
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.focus = crate::state::Focus::Chat;
        state.chat_input.insert_str("x5");
        let before = state.chat.len();
        super::submit_chat_input(&mut state);
        assert!(
            state.chat.len() > before,
            "the input was answered, not dropped"
        );
    }

    /// Every chat-input key in the help table is actually handled there.
    #[test]
    fn every_documented_chat_key_is_handled() {
        use crate::keymap::{KeyScope, key_docs};
        for doc in key_docs(KeyScope::Chat) {
            for &(code, mods) in doc.keys {
                let mut state = AppState::new("http://localhost:3000", "HTTP", true);
                state.focus = crate::state::Focus::Chat;
                // ↑/↓ recall needs something to recall (and ↓ a place in it);
                // without history they fall through to cursor movement.
                state.remember_input("earlier");
                if code == crossterm::event::KeyCode::Down {
                    state.recall_previous_input();
                }
                let key = crossterm::event::KeyEvent::new(code, mods);
                assert!(
                    super::handle_chat_input_key(key, &mut state),
                    "`{}` ({}) is documented for the chat input but not handled",
                    doc.label,
                    doc.action
                );
            }
        }
    }

    fn say(state: &mut AppState, text: &str) {
        state.chat.push(crate::state::ChatEntry::User {
            text: text.into(),
            payload: None,
            started_at: None,
            duration_ms: Some(1),
        });
    }

    /// Each window keeps its own conversation: switching windows used to
    /// carry one transcript over and send it to another instance and model.
    #[test]
    fn each_window_keeps_its_own_transcript() {
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.llm_selection = Some(crate::state::LlmSelection::named("p", "m"));
        super::activate_window_chat("win-a", &mut state);
        say(&mut state, "for A");

        super::activate_window_chat("win-b", &mut state);
        assert!(
            state.chat.is_empty(),
            "B starts with its own, empty transcript"
        );
        say(&mut state, "for B");

        super::activate_window_chat("win-a", &mut state);
        let texts: Vec<_> = state
            .chat
            .entries()
            .iter()
            .filter_map(|e| match e {
                crate::state::ChatEntry::User { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, vec!["for A"]);
    }

    /// A running turn streams into the current transcript, so the target
    /// window cannot change under it.
    /// `/resume` brings back the window's saved conversation.
    #[test]
    fn resume_restores_the_windows_saved_conversation() {
        let workspace = tempfile::tempdir().unwrap();
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        say(&mut state, "earlier question");
        let path = super::transcript_path(&state, workspace.path());
        crate::transcripts::save(&path, &crate::transcripts::to_saved(&state.chat)).unwrap();

        state.chat.clear();
        super::resume_transcript(&mut state, workspace.path());
        assert!(state.chat.entries().iter().any(|e| matches!(
            e,
            crate::state::ChatEntry::User { text, .. } if text == "earlier question"
        )));

        // A window with nothing saved says so rather than failing silently.
        let empty = tempfile::tempdir().unwrap();
        state.chat.clear();
        super::resume_transcript(&mut state, empty.path());
        assert!(state.chat.entries().iter().any(|e| matches!(
            e,
            crate::state::ChatEntry::Assistant { content, .. } if content.contains("No saved conversation")
        )));
    }

    #[test]
    fn switching_windows_waits_for_the_running_turn() {
        let mut state = turn_in_flight();
        state.llm_selection = Some(crate::state::LlmSelection::named("p", "m"));
        state.active_target_instance = None;
        super::activate_window_chat("win-b", &mut state);
        assert_eq!(state.active_target_instance, None, "stayed put");
        assert!(
            !state.chat.is_empty(),
            "the running conversation is still shown"
        );
        assert!(
            state
                .footer_hint
                .as_ref()
                .is_some_and(|(h, _)| h.contains("Esc"))
        );
    }

    #[test]
    fn an_unrequested_model_refresh_does_not_open_the_picker() {
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        // A provider that is not in the discovered list: its models only
        // arrive through the refresh.
        state.current_provider_url = Some("http://p/v1".into());
        super::handle_model_refreshed("http://p/v1".into(), vec!["m1".into()], &mut state);
        assert_eq!(state.available_models, vec!["m1".to_string()]);
        assert!(matches!(state.modal, crate::state::ModalState::None));

        state.model_picker_requested = true;
        super::handle_model_refreshed("http://p/v1".into(), vec!["m1".into()], &mut state);
        let crate::state::ModalState::ModelPicker(picker) = &state.modal else {
            panic!("a requested refresh opens the picker");
        };
        assert_eq!(picker.selected_item(), Some("m1"));
        assert!(!state.model_picker_requested);
    }

    /// Typing a word that starts with `a` must not persist "always allow":
    /// while the chat input holds text, gate keys are text.
    #[test]
    fn approval_keys_are_text_while_typing() {
        use crate::state::{AppState, ApprovalGate, Focus};
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.focus = Focus::Chat;
        state.request_approval(ApprovalGate::new("op_1", "write_file", "w"), None);
        state.chat_input.insert_str("h");

        let a = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE);
        assert!(!super::handle_approval_key(a, &mut state));
        assert!(state.approval.is_some(), "still pending");

        // With the input empty the user is not typing: the key answers.
        state.clear_chat_input();
        let n = KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE);
        assert!(super::handle_approval_key(n, &mut state));
        assert!(state.approval.is_none());
    }

    /// The box has the keyboard and is empty when a message is about to be
    /// typed (SPEC R24.15), so a message that starts with `a` must not save
    /// "always allow": the first `a` only says what a second would save, and
    /// the next letter of the word takes that offer back and is typed.
    #[test]
    fn a_message_that_starts_with_a_never_saves_always_allow() {
        use crate::state::{AppState, ApprovalGate};
        let workspace = tempfile::tempdir().expect("a workspace");
        let saved = || {
            ahma_core::approvals::grant_status(workspace.path(), "write_file")
                == ahma_core::approvals::GrantStatus::ApprovedHere
        };
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.workspace = workspace.path().display().to_string();
        let mut gate = ApprovalGate::new("op_1", "write_file", "write a file");
        gate.shown_at = std::time::Instant::now() - crate::state::GRANT_ARMING_DELAY * 2;
        state.request_approval(gate, None);
        state.approval.as_mut().unwrap().shown_at =
            std::time::Instant::now() - crate::state::GRANT_ARMING_DELAY * 2;

        type_keys(&mut state, "add a test");
        assert!(state.approval.is_some(), "the question is still asked");
        assert!(!saved(), "and nothing was saved");
        assert!(
            !state.approval.as_ref().unwrap().confirm_always,
            "the next letter took the offer back"
        );
        assert_eq!(
            state.chat_input_text(),
            "dd a test",
            "the rest is the message"
        );

        // On purpose: an empty box, `a`, and `a` again.
        state.clear_chat_input();
        type_keys(&mut state, "a");
        assert!(state.approval.as_ref().is_some_and(|g| g.confirm_always));
        assert!(!saved());
        type_keys(&mut state, "a");
        assert!(state.approval.is_none());
        assert!(saved(), "the second press saved it");
    }

    /// An "always allow" is recorded under the surface it was given on (root
    /// SPEC R-GUI.7). The session knows its surface; the saved entry said
    /// `tui` whatever it was.
    #[test]
    fn an_always_allow_is_recorded_under_the_sessions_surface() {
        use crate::state::{AppState, ApprovalGate};
        let home = tempfile::tempdir().expect("a home");
        let _home = crate::HOME_SEAM_GUARD.lock();
        // SAFETY: nextest runs this test in its own process; set before any read.
        unsafe { std::env::set_var("AHMA_TEST_HOME", home.path()) };
        let project = home.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        let project = dunce::canonicalize(&project).unwrap();

        // A surface that may save and is not the terminal: ahma's own window,
        // once it may.
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.surface = ahma_common::hub::Surface::Desktop;
        state.workspace = project.to_string_lossy().into_owned();
        state.request_approval(
            ApprovalGate::new("op_1", "write_file", "write a file"),
            None,
        );
        super::resolve_approval_always(&mut state);

        let settings = ahma_common::config::AhmaSettings::load_from_result(
            &home.path().join(".ahma").join("settings.toml"),
        )
        .expect("settings parse");
        let saved: Vec<Option<&str>> = settings
            .permissions
            .tool_approvals
            .iter()
            .map(|entry| entry.surface.as_deref())
            .collect();
        assert_eq!(saved, vec![Some("desktop")]);

        // SAFETY: as above.
        unsafe { std::env::remove_var("AHMA_TEST_HOME") };
    }

    /// The marks a surface shows on its tools are the session's picture of the
    /// saved answers (SPEC R-GUI.13): nothing until something is saved, the
    /// tool as soon as "always allow" is saved here, what a trusted folder
    /// covers and no more, and never another folder's answers.
    #[test]
    fn saving_always_allow_marks_the_tool_in_this_folder_only() {
        use crate::state::{AppState, ApprovalGate, ToolMark};
        let home = tempfile::tempdir().expect("a home");
        let _home = crate::HOME_SEAM_GUARD.lock();
        // SAFETY: nextest runs this test in its own process; set before any read.
        unsafe { std::env::set_var("AHMA_TEST_HOME", home.path()) };
        let folder = |name: &str| {
            let dir = home.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            dunce::canonicalize(&dir).unwrap()
        };
        let (project, other) = (folder("proj"), folder("other"));
        let tool = |name: &str| crate::mcp_connections::ToolInfo {
            name: name.to_string(),
            description: None,
            input_schema: serde_json::json!({}),
        };

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.workspace = project.to_string_lossy().into_owned();
        state.tools_list = vec![tool("write_file"), tool("cargo"), tool("search::find")];
        super::refresh_tool_marks(&mut state);
        assert!(state.tool_marks.is_empty(), "nothing is saved yet");

        // "Always allow", pressed twice, on a question about write_file.
        state.request_approval(
            ApprovalGate::new("op_1", "write_file", "write a file"),
            None,
        );
        state.approval.as_mut().unwrap().shown_at =
            std::time::Instant::now() - crate::state::GRANT_ARMING_DELAY * 2;
        type_keys(&mut state, "aa");
        assert!(state.approval.is_none(), "answered");
        assert_eq!(
            state.tool_marks.get("write_file"),
            Some(&ToolMark::AlwaysAllowed),
            "the mark follows the answer without a restart"
        );
        assert_eq!(state.tool_marks.len(), 1, "and only that tool");

        // A trusted folder covers what runs inside it, not a server's tool.
        ahma_core::approvals::trust_workspace(&project).expect("trust");
        super::refresh_tool_marks(&mut state);
        assert_eq!(
            state.tool_marks.get("cargo"),
            Some(&ToolMark::AlwaysAllowed)
        );
        assert!(!state.tool_marks.contains_key("search::find"));

        // Another folder has none of this.
        state.workspace = other.to_string_lossy().into_owned();
        super::refresh_tool_marks(&mut state);
        assert!(state.tool_marks.is_empty(), "answers are per folder");
    }

    /// `/tools` says what the page's Tools panel says (SPEC R-GUI.13), on
    /// every surface: each tool, and the mark the saved answers give it. It
    /// reads them again first, so an answer saved by another session shows.
    #[test]
    fn slash_tools_lists_each_tool_with_what_the_saved_answers_say() {
        use crate::state::{AppState, ChatEntry, ToolMark};
        let home = tempfile::tempdir().expect("a home");
        let _home = crate::HOME_SEAM_GUARD.lock();
        // SAFETY: nextest runs this test in its own process; set before any read.
        unsafe { std::env::set_var("AHMA_TEST_HOME", home.path()) };
        let project = home.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        let project = dunce::canonicalize(&project).unwrap();
        let tool = |name: &str, about: Option<&str>| crate::mcp_connections::ToolInfo {
            name: name.to_string(),
            description: about.map(str::to_string),
            input_schema: serde_json::json!({}),
        };
        let said = |state: &AppState| {
            state
                .chat
                .entries()
                .iter()
                .rev()
                .find_map(|e| match e {
                    ChatEntry::Assistant { content, .. } => Some(content.clone()),
                    _ => None,
                })
                .unwrap_or_default()
        };

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.workspace = project.to_string_lossy().into_owned();
        state.tools_list = vec![
            tool("cargo", None),
            tool("write_file", Some("Write a file.")),
        ];
        assert!(super::handle_tools_nav_command("/tools", &mut state));
        assert_eq!(
            said(&state),
            "2 tool(s) available:\n- cargo\n- **write_file**: Write a file.",
            "nothing is saved, so nothing is marked"
        );

        // Saved by someone else: another session, or `ahma permissions`.
        ahma_core::approvals::remember_tool_approval(&project, "write_file").expect("saved");
        ahma_core::approvals::remember_tool_approval(&project, "cargo").expect("saved");
        assert!(state.tool_marks.is_empty(), "not read yet");
        assert!(super::handle_tools_nav_command("/tools", &mut state));
        assert_eq!(
            said(&state),
            "2 tool(s) available:\n\
             - cargo (always allowed here)\n\
             - **write_file** (always allowed here): Write a file."
        );
        assert_eq!(
            state.tool_marks.get("cargo"),
            Some(&ToolMark::AlwaysAllowed),
            "and the page's panel has the same marks"
        );
    }

    /// "Any other key takes that offer back" (SPEC R24.10.4) is every key and
    /// a paste, not only the ones the approval is asked about: `a`, PgDn, `a`
    /// saved always-allow, and so did `a`, a paste, Esc, `a`.
    #[test]
    fn paging_and_pasting_take_back_the_always_offer() {
        use crate::state::{AppState, ApprovalGate};
        use crossterm::event::KeyCode;
        let offered = |state: &AppState| state.approval.as_ref().is_some_and(|g| g.confirm_always);
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.request_approval(
            ApprovalGate::new("op_1", "write_file", "write a file"),
            None,
        );
        state.approval.as_mut().unwrap().shown_at =
            std::time::Instant::now() - crate::state::GRANT_ARMING_DELAY * 2;

        type_keys(&mut state, "a");
        assert!(offered(&state));
        tap(&mut state, KeyCode::PageDown);
        assert!(!offered(&state), "PgDn took it back");

        type_keys(&mut state, "a");
        assert!(offered(&state));
        super::paste(&mut state, "pasted");
        assert!(!offered(&state), "a paste took it back");
        assert_eq!(state.chat_input_text(), "pasted");

        // An `a` typed into a message is text, and takes it back as well.
        state.clear_chat_input();
        type_keys(&mut state, "a");
        assert!(offered(&state));
        state.handle_paste("x");
        type_keys(&mut state, "a");
        assert!(!offered(&state), "an `a` typed into a message is text");
        assert!(state.approval.is_some(), "and nothing was approved");
    }

    /// A tool approval that waited under another question is unread from the
    /// moment that question leaves (root R-PERM.3.5): the second `y` of a
    /// double press meant for the question on top must not approve the call
    /// beneath it.
    #[test]
    fn a_tool_approval_uncovered_by_another_question_is_unread() {
        use crate::state::{AppState, ApprovalGate, ScopeGrantGate};
        let long_ago = || std::time::Instant::now() - crate::state::GRANT_ARMING_DELAY * 2;
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.request_approval(
            ApprovalGate::new("op_1", "write_file", "write a file"),
            None,
        );
        state.approval.as_mut().unwrap().shown_at = long_ago();
        let mut gate = ScopeGrantGate::from_request(ahma_common::scope_grant::ScopeGrantRequest {
            decision_id: "q".into(),
            path: std::path::PathBuf::from("/opt/cache"),
            access: ahma_common::config::ScopeAccess::Rw,
            reason: ahma_common::scope_grant::GrantReason::StderrHeuristic,
            tool: Some("cargo".into()),
            context: Default::default(),
        });
        gate.shown_at = long_ago();
        state.scope_grant = Some(gate);

        assert_eq!(
            crate::controller::answer_scope_grant(&mut state, "q", "deny"),
            Ok(())
        );
        assert!(state.scope_grant.is_none());
        assert!(
            !state.approval.as_ref().unwrap().armed(),
            "the approval is on screen from now, not from when it was raised"
        );
        type_keys(&mut state, "y");
        assert!(state.approval.is_some(), "not approved");
    }

    /// A `y` typed as a tool approval appears was the start of a message, not
    /// an answer: it approves nothing.
    #[test]
    fn a_key_typed_as_a_tool_approval_appears_approves_nothing() {
        use crate::state::{AppState, ApprovalGate};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.request_approval(
            ApprovalGate::new("op_1", "write_file", "write a file"),
            None,
        );
        type_keys(&mut state, "y");
        assert!(state.approval.is_some(), "not approved");
        assert!(
            state.chat_input_is_empty(),
            "and the key is not typed either"
        );
        type_keys(&mut state, "n");
        assert!(state.approval.is_none(), "rejecting is always taken");
    }

    /// Enter while typing sends the message; it must not deny a scope grant.
    #[test]
    fn enter_while_typing_does_not_answer_a_scope_grant() {
        use crate::state::{AppState, Focus};
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.focus = Focus::Chat;
        state.scope_grant = Some(crate::state::ScopeGrantGate::from_request(
            ahma_common::scope_grant::ScopeGrantRequest {
                decision_id: "d1".into(),
                path: std::path::PathBuf::from("x"),
                access: ahma_common::config::ScopeAccess::Rw,
                reason: ahma_common::scope_grant::GrantReason::PreExecViolation,
                tool: Some("write_file".into()),
                context: Default::default(),
            },
        ));
        state.chat_input.insert_str("hello");
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        assert!(!super::handle_scope_grant_key(enter, &mut state));
        assert!(state.scope_grant.is_some());
    }

    #[test]
    fn test_resolve_approval_signaling() {
        use crate::state::AppState;
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);

        let (tx, rx) = tokio::sync::oneshot::channel();
        state.request_approval(
            crate::state::ApprovalGate::new("op_test", "list_dir", "test"),
            Some(tx),
        );

        super::resolve_approval(&mut state, true);
        assert!(state.approval.is_none());
        assert!(state.approval_tx.is_none());

        let approved = rx.blocking_recv().unwrap();
        assert!(approved);
    }

    /// Regression: raising a second approval while one is pending must
    /// auto-reject (not silently drop) the first, so its waiter never hangs.
    #[test]
    fn test_superseded_approval_is_auto_rejected() {
        use crate::state::{AppState, ApprovalGate};

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        let gate = |op: &str| ApprovalGate::new(op, "list_dir", "test");

        let (tx1, rx1) = tokio::sync::oneshot::channel();
        state.request_approval(gate("op_1"), Some(tx1));

        // A second gate supersedes the first.
        let (tx2, _rx2) = tokio::sync::oneshot::channel();
        state.request_approval(gate("op_2"), Some(tx2));

        // The first waiter is resolved with a rejection, never dropped.
        assert_eq!(rx1.blocking_recv().ok(), Some(false));
        assert_eq!(
            state.approval.as_ref().map(|g| g.op_id.as_str()),
            Some("op_2")
        );
    }

    /// Regression: a bare `y` while an approval is pending must resolve the
    /// approval even when the chat input box has focus, instead of being typed
    /// into the message as text.
    #[test]
    fn test_approval_key_resolves_while_chat_focused() {
        use crate::state::{AppState, Focus};
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.focus = Focus::Chat;

        let (tx, rx) = tokio::sync::oneshot::channel();
        state.request_approval(
            crate::state::ApprovalGate::new("op_test", "list_dir", "list_dir"),
            Some(tx),
        );
        // On screen long enough to have been read (SPEC R24.10.4).
        state.approval.as_mut().unwrap().shown_at =
            std::time::Instant::now() - crate::state::GRANT_ARMING_DELAY * 2;

        let handled = super::handle_approval_key(
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
            &mut state,
        );

        assert!(handled, "y must be consumed by the approval banner");
        assert!(state.approval.is_none(), "approval should be cleared");
        assert!(
            state.chat_input_is_empty(),
            "y must not land in the input box"
        );
        assert!(
            rx.blocking_recv().unwrap(),
            "decision sent should be approve"
        );
    }

    /// Build a pending scope-grant gate for the key-handler tests.
    #[cfg(test)]
    fn test_scope_grant_gate() -> crate::state::ScopeGrantGate {
        let mut gate = fresh_scope_grant_gate();
        // On screen long enough to be read, so a key can answer it.
        gate.shown_at = std::time::Instant::now() - crate::state::GRANT_ARMING_DELAY * 2;
        gate
    }

    /// A question that has only just appeared.
    fn fresh_scope_grant_gate() -> crate::state::ScopeGrantGate {
        use ahma_common::scope_grant::{GrantReason, ScopeGrantRequest};
        crate::state::ScopeGrantGate::from_request(ScopeGrantRequest {
            decision_id: "dec_test".to_string(),
            path: std::path::PathBuf::from("/some/external/dir"),
            access: ahma_common::config::ScopeAccess::Rw,
            reason: GrantReason::PreExecViolation,
            tool: Some("run_terminal_command".to_string()),
            context: Default::default(),
        })
    }

    fn gate_with_id(id: &str) -> crate::state::ScopeGrantGate {
        let mut request = test_scope_grant_gate().request;
        request.decision_id = id.to_string();
        crate::state::ScopeGrantGate::from_request(request)
    }

    /// SPEC R-PERM.3.8: answering one question settles its copies waiting in
    /// the queue (the same folder from another session of the same
    /// workspace): they leave the queue at once, and their ids are returned so
    /// the same answer is sent for each. A copy from another workspace, and a
    /// terminal-hook question the TUI applies itself, stay.
    #[test]
    fn an_answer_takes_its_waiting_copies_with_it() {
        use ahma_common::scope_grant::{GrantContext, GrantDecision, GrantRequester};
        let in_ws = |id: &str, ws: &str| {
            let mut g = gate_with_id(id);
            g.request.context = GrantContext {
                requester: Some(GrantRequester {
                    workspace: Some(std::path::PathBuf::from(ws)),
                    ..GrantRequester::default()
                }),
                ..GrantContext::default()
            };
            g
        };
        let mut state = crate::state::AppState::new("http://localhost:3000", "HTTP", true);
        let answered = in_ws("a", "/w/app").request;
        state.scope_grant = Some(in_ws("b", "/w/app"));
        state
            .scope_grant_queue
            .push_back(in_ws("other", "/w/other"));
        state.scope_grant_queue.push_back(in_ws("c", "/w/app"));
        let mut hook = in_ws("hook", "/w/app");
        hook.harness = Some(crate::harness_asks::HarnessAsk {
            workspace: std::path::PathBuf::from("/w/app"),
            question: ahma_common::harness_asks::Question {
                dir: hook.request.path.clone(),
                access: hook.request.access,
                covers: Vec::new(),
                programs: Vec::new(),
            },
            harness_pid: 1,
        });
        state.scope_grant_queue.push_back(hook);

        let settled =
            super::take_settled_copies(&mut state, &answered, GrantDecision::GrantRwSession);

        assert_eq!(settled, vec!["b".to_string(), "c".to_string()]);
        assert_eq!(
            state.scope_grant.as_ref().map(|g| g.decision_id.as_str()),
            Some("other"),
            "the next question that is not a copy comes up"
        );
        let left: Vec<_> = state
            .scope_grant_queue
            .iter()
            .map(|g| g.decision_id.as_str())
            .collect();
        assert_eq!(left, vec!["hook"]);
    }

    /// A second question waits behind the open one instead of replacing it;
    /// answering the first brings up the second; a dismissed waiting question
    /// leaves the queue.
    #[test]
    fn grant_questions_queue_instead_of_replacing_each_other() {
        use crate::state::AppState;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.scope_grant = Some(gate_with_id("first"));
        state.scope_grant_queue.push_back(gate_with_id("second"));
        state.scope_grant_queue.push_back(gate_with_id("third"));

        super::handle_scope_grant_key(
            KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
            &mut state,
        );
        assert_eq!(
            state.scope_grant.as_ref().map(|g| g.decision_id.as_str()),
            Some("second"),
            "answering the open question shows the next one"
        );
        assert_eq!(state.scope_grant_queue.len(), 1);
    }

    /// Requests arriving through the source queue behind the open one, a
    /// repeated request is not queued twice, and a dismissal of a waiting
    /// question removes it.
    #[test]
    fn source_events_queue_and_dismiss_grant_questions() {
        use crate::mcp_source::SourceEvent;
        use crate::state::AppState;
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        let req = |id: &str| gate_with_id(id).request;
        for id in ["a", "b", "b", "c"] {
            super::handle_source_gate_event(
                SourceEvent::ScopeGrantRequested { request: req(id) },
                &mut state,
            );
        }
        assert_eq!(state.scope_grant.as_ref().unwrap().decision_id, "a");
        assert_eq!(state.scope_grant_queue.len(), 2, "b once, then c");
        super::handle_source_gate_event(
            SourceEvent::ScopeGrantDismiss {
                decision_id: "b".into(),
            },
            &mut state,
        );
        assert_eq!(state.scope_grant_queue.len(), 1);
        super::handle_source_gate_event(
            SourceEvent::ScopeGrantDismiss {
                decision_id: "a".into(),
            },
            &mut state,
        );
        assert_eq!(state.scope_grant.as_ref().unwrap().decision_id, "c");
        assert!(state.scope_grant_queue.is_empty());
    }

    /// A question that waited behind another is unread when it takes the
    /// screen, however long it waited: a granting key pressed at once is
    /// swallowed, whether the open one was answered or withdrawn.
    #[test]
    fn a_waiting_question_is_rearmed_when_it_takes_the_screen() {
        use crate::mcp_source::SourceEvent;
        use crate::state::AppState;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let waited = |id: &str| {
            let mut gate = gate_with_id(id);
            gate.shown_at = std::time::Instant::now() - crate::state::GRANT_ARMING_DELAY * 4;
            gate
        };
        let y = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.scope_grant = Some(waited("first"));
        state.scope_grant_queue.push_back(waited("second"));
        super::handle_scope_grant_key(y, &mut state);
        assert_eq!(state.scope_grant.as_ref().unwrap().decision_id, "second");
        super::handle_scope_grant_key(y, &mut state);
        assert_eq!(
            state.scope_grant.as_ref().map(|g| g.decision_id.as_str()),
            Some("second"),
            "the y meant for the first question must not answer the second"
        );

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.scope_grant = Some(waited("first"));
        state.scope_grant_queue.push_back(waited("second"));
        super::handle_source_gate_event(
            SourceEvent::ScopeGrantDismiss {
                decision_id: "first".into(),
            },
            &mut state,
        );
        super::handle_scope_grant_key(y, &mut state);
        assert!(
            state.scope_grant.is_some(),
            "a question that replaced a withdrawn one is unread too"
        );
    }

    /// A granting key typed before the question could be read does nothing;
    /// a deny works at once.
    #[test]
    fn a_grant_key_typed_ahead_of_the_question_is_swallowed() {
        use crate::state::AppState;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.scope_grant = Some(fresh_scope_grant_gate());
        assert!(super::handle_scope_grant_key(
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
            &mut state,
        ));
        assert!(state.scope_grant.is_some(), "an early y grants nothing");
        assert!(super::handle_scope_grant_key(
            KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
            &mut state,
        ));
        assert!(state.scope_grant.is_none(), "deny never waits");
    }

    /// A grant saved to settings is never given from the compact view: the
    /// first press shows the exact line it writes, the second saves.
    #[test]
    fn saving_a_grant_shows_its_settings_line_first() {
        use crate::state::AppState;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.scope_grant = Some(test_scope_grant_gate());
        let press = |state: &mut AppState| {
            super::handle_scope_grant_key(
                KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::SHIFT),
                state,
            )
        };
        assert!(press(&mut state));
        let gate = state.scope_grant.as_ref().expect("not answered yet");
        assert!(gate.show_detail && gate.reveal_save_line);
        draw_frame(&state, 80, 24);
        assert!(
            state
                .scope_grant
                .as_ref()
                .unwrap()
                .view
                .get()
                .save_line_visible,
            "the exact settings line is now on screen"
        );
        assert!(press(&mut state));
        assert!(state.scope_grant.is_none(), "the second press saves");
    }

    /// SPEC R-PERM.3.4, R-PERM.3.5: what a saving key puts on screen is the
    /// row that answer writes, and only a second press of the same key saves.
    /// No write was refused here, so the minimum is read-only: the screen used
    /// to show `access = "ro"` for `Y`, which writes `rw`, and no expiry for
    /// `L`, which writes one.
    #[test]
    fn a_saving_key_puts_its_own_settings_row_on_screen() {
        use crate::state::AppState;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.scope_grant = Some(test_scope_grant_gate());
        let press = |state: &mut AppState, key: char| {
            super::handle_scope_grant_key(
                KeyEvent::new(KeyCode::Char(key), KeyModifiers::SHIFT),
                state,
            )
        };

        // Read-write, always.
        assert!(press(&mut state, 'Y'));
        let screen = draw_frame(&state, 80, 24);
        assert!(screen.contains("access = \"rw\""), "{screen}");
        assert!(!screen.contains("access = \"ro\""), "{screen}");
        assert!(!screen.contains("expires_at"), "{screen}");

        // Read-only, always, is another answer: its row replaces the first,
        // and nothing is saved on the strength of the row shown for `Y`.
        assert!(press(&mut state, 'R'));
        assert!(
            state.scope_grant.is_some(),
            "a different key is not a second press"
        );
        let screen = draw_frame(&state, 80, 24);
        assert!(screen.contains("access = \"ro\""), "{screen}");
        assert!(!screen.contains("access = \"rw\""), "{screen}");

        // Read-write for 24 hours: the row says it expires.
        assert!(press(&mut state, 'L'));
        assert!(state.scope_grant.is_some());
        let screen = draw_frame(&state, 80, 24);
        assert!(screen.contains("access = \"rw\""), "{screen}");
        assert!(screen.contains("expires_at = "), "{screen}");
        assert!(
            state
                .scope_grant
                .as_ref()
                .unwrap()
                .view
                .get()
                .save_line_visible,
            "the lease's row, one line longer, is on screen whole:\n{screen}"
        );

        // The same key again, its row shown whole: saved, as that answer.
        assert!(press(&mut state, 'L'));
        assert!(
            state.scope_grant.is_none(),
            "the second press of the same key saves"
        );
        let saved = &state.log.back().expect("the answer is logged").message;
        assert!(
            saved.contains("read+write") && saved.contains("24 hours"),
            "{saved}"
        );
    }

    /// Draw one frame of the whole TUI, as the event loop does after every
    /// key, and return what is on screen, one row per line.
    fn draw_frame(state: &crate::state::AppState, w: u16, h: u16) -> String {
        let theme = crate::theme::Theme::new(true);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
        terminal
            .draw(|f| crate::ui::draw(f, state, &theme))
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| buf.cell((x, y)).unwrap().symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The second press of a saving key saves only once a frame has shown
    /// the settings line whole (SPEC R-PERM.3.5, R-PERM.3.10): not before
    /// anything is drawn, and not on a terminal too short to show it.
    #[test]
    fn a_saving_answer_waits_until_its_settings_line_was_drawn() {
        use crate::state::AppState;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let press = |state: &mut AppState| {
            super::handle_scope_grant_key(
                KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::SHIFT),
                state,
            )
        };

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.scope_grant = Some(test_scope_grant_gate());
        assert!(press(&mut state));
        assert!(press(&mut state), "no frame yet: consumed, not saved");
        assert!(state.scope_grant.is_some());

        // 60×16, the smallest supported size: the pinned answers leave the
        // body three rows, and the seven-row section cannot fit.
        draw_frame(&state, 60, 16);
        assert!(
            !state
                .scope_grant
                .as_ref()
                .unwrap()
                .view
                .get()
                .save_line_visible
        );
        assert!(press(&mut state));
        assert!(state.scope_grant.is_some(), "never saved unseen");
        assert!(
            state
                .footer_hint
                .as_ref()
                .is_some_and(|(h, _)| h.contains("does not fit")),
            "and the human is told why"
        );

        draw_frame(&state, 80, 24);
        assert!(press(&mut state));
        assert!(state.scope_grant.is_none(), "seen whole, so saved");
    }

    /// Scroll keys move the body and answer nothing; they work before the
    /// arming delay (they grant nothing) and a scroll forgets the reveal.
    #[test]
    fn scroll_keys_move_the_grant_body_and_answer_nothing() {
        use crate::state::AppState;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        let mut gate = fresh_scope_grant_gate();
        gate.show_detail = true;
        state.scope_grant = Some(gate);
        draw_frame(&state, 80, 24);
        let max = state.scope_grant.as_ref().unwrap().view.get().max_scroll;
        assert!(max > 0, "the detail view must overflow 80x24 for this test");

        for code in [KeyCode::Down, KeyCode::Char('j'), KeyCode::PageDown] {
            assert!(super::handle_scope_grant_key(key(code), &mut state));
            draw_frame(&state, 80, 24);
        }
        let gate = state
            .scope_grant
            .as_ref()
            .expect("scrolling answers nothing");
        assert!(gate.scroll > 2 && gate.scroll <= max);

        assert!(super::handle_scope_grant_key(
            key(KeyCode::Char('G')),
            &mut state
        ));
        assert_eq!(state.scope_grant.as_ref().unwrap().scroll, max);
        assert!(super::handle_scope_grant_key(
            key(KeyCode::Char('g')),
            &mut state
        ));
        assert_eq!(state.scope_grant.as_ref().unwrap().scroll, 0);

        // PgUp/PgDn are taken before the gate handlers; the gate pages first.
        super::handle_page_up_down(false, &mut state);
        assert!(state.scope_grant.as_ref().unwrap().scroll > 0);
        assert!(state.scope_grant.is_some());
    }

    /// A grant question is drawn over help and settings, so it takes the keys
    /// first (SPEC R-PERM.3.10): Esc denies it rather than closing what lies
    /// underneath, and the overlay below is still there afterwards.
    #[test]
    fn a_grant_question_over_help_or_settings_takes_the_keys() {
        use crate::state::{AppState, ModalState};
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.modal = ModalState::Help;
        state.scope_grant = Some(test_scope_grant_gate());
        assert!(super::handle_overlay_key(esc, &mut state));
        assert!(state.scope_grant.is_none(), "Esc denied the grant on top");
        assert!(state.is_help_open(), "help, underneath, is untouched");

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.settings_editor.open = true;
        state.web_approval = Some(test_web_approval_gate());
        assert!(super::handle_overlay_key(esc, &mut state));
        assert!(state.web_approval.is_none(), "Esc denied the web question");
        assert!(state.settings_editor.open);
    }

    /// With the trust question and a doctor fix both open, the key answers the
    /// one drawn on top. The doctor's question was drawn over the trust one
    /// while the trust one took the keys first, so a `y` meant for the visible
    /// fix trusted the folder underneath. Drawing and key order now read one
    /// list (`state::OVERLAYS_TOP_FIRST`).
    #[test]
    fn the_question_on_top_is_the_one_a_key_answers() {
        use crate::state::{AppState, Overlay};
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.trust_prompt = Some("/work/repo".to_string());
        state.doctor_confirm = Some(ahma_common::doctor::Fix::RemoveMissingScopes(Vec::new()));
        assert_eq!(state.top_overlay(), Some(Overlay::DoctorConfirm));
        assert!(super::handle_overlay_key(esc, &mut state));
        assert!(
            state.doctor_confirm.is_none(),
            "Esc answered the visible fix"
        );
        assert!(
            state.trust_prompt.is_some(),
            "the trust question underneath is untouched"
        );
        assert_eq!(state.top_overlay(), Some(Overlay::Trust));
    }

    /// The mouse wheel scrolls an open grant question's body, wherever the
    /// pointer is: the question is drawn over everything (SPEC R-PERM.3.10).
    #[test]
    fn the_mouse_wheel_scrolls_the_grant_body() {
        use crate::state::AppState;

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        let mut gate = fresh_scope_grant_gate();
        gate.show_detail = true;
        state.scope_grant = Some(gate);
        draw_frame(&state, 80, 24);
        assert!(state.scope_grant.as_ref().unwrap().view.get().max_scroll > 1);

        for _ in 0..2 {
            super::handle_mouse_scroll(0, 0, false, &mut state);
            draw_frame(&state, 80, 24);
        }
        assert_eq!(state.scope_grant.as_ref().unwrap().scroll, 2);
        super::handle_mouse_scroll(0, 0, true, &mut state);
        assert_eq!(state.scope_grant.as_ref().unwrap().scroll, 1);
        assert!(state.scope_grant.is_some(), "the wheel answers nothing");
    }

    /// The `--tmp` question offers no saved answer (SPEC R5.2.5): its `always`
    /// and 24-hour keys do nothing, and `y` still answers for the session.
    #[test]
    fn the_tmp_question_has_no_saving_keys() {
        use crate::state::AppState;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let tmp_gate = || {
            let mut request = test_scope_grant_gate().request;
            request.reason = ahma_common::scope_grant::GrantReason::StartupFlag;
            let mut gate = crate::state::ScopeGrantGate::from_request(request);
            gate.shown_at = std::time::Instant::now() - crate::state::GRANT_ARMING_DELAY * 2;
            gate
        };
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.scope_grant = Some(tmp_gate());
        for (c, m) in [
            ('Y', KeyModifiers::SHIFT),
            ('R', KeyModifiers::SHIFT),
            ('l', KeyModifiers::NONE),
            ('L', KeyModifiers::SHIFT),
        ] {
            assert!(
                !super::handle_scope_grant_key(KeyEvent::new(KeyCode::Char(c), m), &mut state),
                "{c} is not offered on the --tmp question"
            );
            assert!(state.scope_grant.is_some(), "{c} answered nothing");
        }
        assert!(super::handle_scope_grant_key(
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
            &mut state,
        ));
        assert!(state.scope_grant.is_none(), "y answers it for the session");
    }

    /// A terminal-hook question as the TUI lists it (SPEC R-PERM.10(e)).
    fn harness_ask(root: &std::path::Path, n: u32) -> crate::harness_asks::HarnessAsk {
        crate::harness_asks::HarnessAsk {
            workspace: root.join("ws"),
            question: ahma_common::harness_asks::Question {
                dir: root.join(format!("cache-{n}")),
                access: ahma_common::config::ScopeAccess::Rw,
                covers: vec![root.join(format!("cache-{n}")).join("x.lock")],
                programs: Vec::new(),
            },
            harness_pid: std::process::id(),
        }
    }

    /// SPEC R-PERM.10(e) with R-PERM.3.5: a terminal-hook question waits
    /// behind the open one, is queued once however often it is read, and is
    /// withdrawn wherever it is once it stops waiting; hub questions stay.
    #[test]
    fn harness_questions_join_the_grant_queue_and_leave_when_no_longer_waiting() {
        use crate::state::AppState;
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (harness_ask(root.path(), 1), harness_ask(root.path(), 2));

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.scope_grant = Some(gate_with_id("hub"));
        super::sync_harness_asks(&mut state, vec![a.clone(), b.clone()]);
        super::sync_harness_asks(&mut state, vec![a.clone(), b.clone()]);
        assert_eq!(
            state.scope_grant.as_ref().unwrap().decision_id,
            "hub",
            "never replaces the open question"
        );
        assert_eq!(state.scope_grant_queue.len(), 2, "each once");
        super::sync_harness_asks(&mut state, vec![b.clone()]);
        assert_eq!(state.scope_grant_queue.len(), 1);
        assert_eq!(state.scope_grant_queue[0].decision_id, b.decision_id());
        assert_eq!(state.scope_grant.as_ref().unwrap().decision_id, "hub");

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        super::sync_harness_asks(&mut state, vec![a.clone()]);
        assert_eq!(
            state.scope_grant.as_ref().map(|g| g.decision_id.clone()),
            Some(a.decision_id()),
            "with nothing open it takes the screen"
        );
        let mut waited = gate_with_id("hub");
        waited.shown_at = std::time::Instant::now() - crate::state::GRANT_ARMING_DELAY * 4;
        state.scope_grant_queue.push_back(waited);
        super::sync_harness_asks(&mut state, vec![]);
        let shown = state.scope_grant.as_ref().expect("the next one");
        assert_eq!(shown.decision_id, "hub");
        assert!(
            !shown.armed(),
            "the question that replaced a withdrawn one is unread"
        );
    }

    /// Its keys are the ones it offers — no once — and an answer is applied
    /// by the TUI and recorded, so the harness dialog does not ask it too.
    #[test]
    fn a_harness_question_offers_no_once_key_and_is_answered_here() {
        use crate::state::AppState;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let root = tempfile::tempdir().unwrap();
        let ask = harness_ask(root.path(), 1);
        let mut gate = crate::state::ScopeGrantGate::from_harness_ask(ask.clone());
        gate.shown_at = std::time::Instant::now() - crate::state::GRANT_ARMING_DELAY * 2;
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.scope_grant = Some(gate);
        for c in ['o', 'w'] {
            assert!(
                !super::handle_scope_grant_key(
                    KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
                    &mut state
                ),
                "{c} (once) is not offered"
            );
            assert!(state.scope_grant.is_some(), "{c} answered nothing");
        }
        assert!(super::handle_scope_grant_key(
            KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
            &mut state,
        ));
        assert!(state.scope_grant.is_none());
        let line = &state.log.back().expect("logged").message;
        assert!(line.contains("will not ask about it again"), "{line}");
        let dir = ahma_common::harness_asks::default_dir().expect("a runtime dir under test");
        let recorded = ahma_common::harness_asks::load(
            &dir,
            &ask.workspace,
            ahma_common::session_grants::now_secs(),
        );
        assert_eq!(recorded.answered.len(), 1, "{recorded:?}");
        assert_eq!(recorded.answered[0].dir, ask.question.dir);
    }

    /// The modal shows the shared body for it: who asks is the terminal hook,
    /// and no once choice is drawn.
    #[test]
    fn a_harness_question_renders_the_shared_body() {
        use crate::state::AppState;
        let root = tempfile::tempdir().unwrap();
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.scope_grant = Some(crate::state::ScopeGrantGate::from_harness_ask(harness_ask(
            root.path(),
            1,
        )));
        let theme = crate::theme::Theme::new(true);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 50)).unwrap();
        terminal
            .draw(|f| crate::ui::draw(f, &state, &theme))
            .unwrap();
        let buf = terminal.backend().buffer();
        let screen: String = (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf.cell((x, y)).unwrap().symbol().to_string())
                    .collect::<String>()
                    + "\n"
            })
            .collect();
        assert!(screen.contains("Allow read+write access to"), "{screen}");
        assert!(screen.contains("terminal hook"), "{screen}");
        assert!(!screen.contains("next command only"), "{screen}");
    }

    /// A link a hooked command was refused, as the TUI lists it (SPEC R-LINK.6).
    fn link_ask(root: &std::path::Path, host: &str) -> crate::harness_asks::HarnessLinkAsk {
        crate::harness_asks::HarnessLinkAsk {
            workspace: root.join("ws"),
            refusal: ahma_common::harness_asks::LinkRefusal {
                host: host.into(),
                shown: format!("https://{host}/o/r/pull/12"),
                local: false,
                outside_egress: false,
                at: ahma_common::session_grants::now_secs(),
                harness_pid: Some(std::process::id()),
                command_digest: Some(ahma_common::harness_asks::CommandDigest::of(
                    "gh pr view 12 --web",
                )),
            },
            harness_pid: std::process::id(),
        }
    }

    fn screen_of(state: &crate::state::AppState) -> String {
        let theme = crate::theme::Theme::new(true);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 50)).unwrap();
        terminal
            .draw(|f| crate::ui::draw(f, state, &theme))
            .unwrap();
        let buf = terminal.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf.cell((x, y)).unwrap().symbol().to_string())
                    .collect::<String>()
                    + "\n"
            })
            .collect()
    }

    /// SPEC R-LINK.6 with R-PERM.3.5: a link a hooked command was refused
    /// takes the screen as its own question, waits behind the open one, is
    /// queued once however often it is read, and is withdrawn wherever it is
    /// once it stops waiting; the next one is unread.
    #[test]
    fn link_questions_from_the_records_wait_their_turn_and_leave_when_answered_elsewhere() {
        use crate::state::AppState;
        let root = tempfile::tempdir().unwrap();
        let (a, b) = (
            link_ask(root.path(), "github.com"),
            link_ask(root.path(), "docs.rs"),
        );
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        super::sync_harness_link_asks(&mut state, vec![a.clone(), b.clone()]);
        super::sync_harness_link_asks(&mut state, vec![a.clone(), b.clone()]);
        assert_eq!(state.top_overlay(), Some(crate::state::Overlay::LinkAsk));
        assert_eq!(
            state.link_ask.as_ref().unwrap().decision_id,
            a.decision_id()
        );
        assert_eq!(state.link_ask_queue.len(), 1, "each once");
        super::sync_harness_link_asks(&mut state, vec![b.clone()]);
        let shown = state.link_ask.as_ref().expect("the next one");
        assert_eq!(shown.decision_id, b.decision_id());
        assert!(
            !shown.armed(),
            "the question that replaced a withdrawn one is unread"
        );
        assert!(state.link_ask_queue.is_empty());
        super::sync_harness_link_asks(&mut state, vec![]);
        assert!(state.link_ask.is_none());
    }

    /// SPEC R-LINK.6, R-LINK.7: the question shows the site on its own line,
    /// the address, the guidance and the answers in order — deny, this site
    /// for this session, always for this site in this repo, then all repos,
    /// then its domain and subdomains, then any site in this repo — with no
    /// "this time"; a saving key shows
    /// the exact line it writes before a second press saves it; `n` denies
    /// and records it, so the harness dialog does not ask it too.
    #[test]
    fn a_link_question_shows_the_guidance_and_its_answers_and_is_answered_here() {
        use crate::state::AppState;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let root = tempfile::tempdir().unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("AHMA_TEST_HOME", root.path()) };
        let ask = link_ask(root.path(), "github.com");
        let dir = ahma_common::harness_asks::default_dir().expect("a runtime dir under test");
        ahma_common::harness_asks::record_link_refusal(&dir, &ask.workspace, ask.refusal.clone())
            .unwrap();
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        super::sync_harness_link_asks(&mut state, vec![ask.clone()]);
        state.link_ask.as_mut().unwrap().shown_at =
            std::time::Instant::now() - crate::state::GRANT_ARMING_DELAY * 2;

        let screen = screen_of(&state);
        for must in [
            "Site: github.com",
            "Address: https://github.com/o/r/pull/12",
            "sends its whole address",
            "never files or apps",
            "Undo with `ahma permissions revoke",
        ] {
            assert!(screen.contains(must), "missing {must:?}:\n{screen}");
        }
        let at = |s: &str| {
            screen
                .find(s)
                .unwrap_or_else(|| panic!("missing {s:?}:\n{screen}"))
        };
        let order = [
            "[n] Deny",
            "[s] This site, this session",
            "[r] Always for github.com — this repo only",
            "[a] Always for github.com — all repos",
            "[d] Always for github.com and *.github.com — this repo only",
            "[*] Always for any site — this repo only",
        ];
        assert!(
            order.windows(2).all(|w| at(w[0]) < at(w[1])),
            "answers in order:\n{screen}"
        );
        assert!(!screen.contains("this time"), "{screen}");

        let press = |state: &mut AppState, c: char| {
            super::handle_link_ask_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE), state)
        };
        assert!(press(&mut state, 'a'));
        assert!(state.link_ask.is_some(), "the first press saves nothing");
        let screen = screen_of(&state);
        assert!(
            screen.contains("[a] again adds \"github.com\" to [open_url] allow"),
            "{screen}"
        );
        assert!(!press(&mut state, 'o'), "o (this time) is not offered");
        assert!(press(&mut state, 'n'));
        assert!(state.link_ask.is_none());
        let line = &state.log.back().expect("logged").message;
        assert!(line.contains("will not ask about it again"), "{line}");
        let recorded = ahma_common::harness_asks::load(
            &dir,
            &ask.workspace,
            ahma_common::session_grants::now_secs(),
        );
        assert!(recorded.link_refusals.is_empty(), "{recorded:?}");
        assert!(ahma_common::harness_asks::link_denied_for(
            &recorded,
            Some(std::process::id()),
            "github.com"
        ));
    }

    /// `y` widens to read+write, clears the gate, and is consumed even with chat
    /// focus so it never lands in the input box.
    #[test]
    fn test_scope_grant_key_y_grants_rw() {
        use crate::state::{AppState, Focus};
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.focus = Focus::Chat;
        state.scope_grant = Some(test_scope_grant_gate());

        let handled = super::handle_scope_grant_key(
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
            &mut state,
        );
        assert!(handled, "y must be consumed by the scope-grant modal");
        assert!(state.scope_grant.is_none(), "gate should be cleared");
        assert!(
            state.chat_input_is_empty(),
            "y must not land in the input box"
        );
    }

    // ── /setup (SPEC R-SETUP.4) ─────────────────────────────────────────────

    /// A temp home and a project folder with a local model file and a
    /// definition-of-done script, and a state pointing at it.
    struct SetupFixture {
        _home: tempfile::TempDir,
        ws: tempfile::TempDir,
        state: crate::state::AppState,
    }

    fn setup_fixture() -> (SetupFixture, parking_lot::MutexGuard<'static, ()>) {
        let guard = crate::HOME_SEAM_GUARD.lock();
        let home = tempfile::tempdir().unwrap();
        // SAFETY: nextest runs this test in its own process; set before any read.
        unsafe { std::env::set_var("AHMA_TEST_HOME", home.path()) };
        let ws = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(ws.path().join(".ahma")).unwrap();
        std::fs::create_dir_all(ws.path().join("scripts")).unwrap();
        std::fs::write(ws.path().join("scripts/check.sh"), "#!/bin/sh\n").unwrap();
        std::fs::write(ws.path().join("local.gguf"), "x").unwrap();
        std::fs::write(
            ws.path().join("AGENTS.md"),
            "## Definition of Done\n\nRun `scripts/check.sh`.\n",
        )
        .unwrap();
        let mut state = crate::state::AppState::new("http://localhost:3000", "HTTP", true);
        state.workspace = dunce::canonicalize(ws.path())
            .unwrap()
            .to_string_lossy()
            .into_owned();
        (
            SetupFixture {
                _home: home,
                ws,
                state,
            },
            guard,
        )
    }

    fn setup_press(state: &mut crate::state::AppState, code: crossterm::event::KeyCode) {
        use crossterm::event::{KeyEvent, KeyModifiers};
        assert!(super::handle_setup_key(
            KeyEvent::new(code, KeyModifiers::NONE),
            state
        ));
    }

    fn gpu_on() -> bool {
        ahma_common::config::AhmaSettings::load().sandbox.allow_gpu
    }

    fn readers() -> Vec<String> {
        ahma_common::config::AhmaSettings::load()
            .tools
            .source_readers
    }

    #[test]
    fn setup_opens_the_view_and_connect_is_the_model_wizard() {
        let (mut f, _g) = setup_fixture();
        super::dispatch_nav_command("/setup", &mut f.state);
        assert!(f.state.setup_view.open);
        assert!(
            !matches!(f.state.modal, crate::state::ModalState::LlmSetupProvider(_)),
            "/setup is no longer the model wizard"
        );
        setup_press(&mut f.state, crossterm::event::KeyCode::Esc);
        assert!(!f.state.setup_view.open);

        super::dispatch_nav_command("/connect", &mut f.state);
        assert!(matches!(
            f.state.modal,
            crate::state::ModalState::LlmSetupProvider(_)
        ));
        f.state.close_modal();
        super::dispatch_nav_command("/setup llm", &mut f.state);
        assert!(matches!(
            f.state.modal,
            crate::state::ModalState::LlmSetupProvider(_)
        ));
        assert!(!f.state.setup_view.open);
    }

    /// The title of the proposal on screen.
    fn setup_card_title(state: &crate::state::AppState) -> String {
        state
            .setup_view
            .card()
            .expect("a proposal is on screen")
            .title
    }

    #[test]
    fn each_proposed_change_is_one_key_and_nothing_is_applied_before_the_last() {
        use crate::setup_view::Mode;
        use crossterm::event::KeyCode;
        let (mut f, _g) = setup_fixture();
        super::dispatch_nav_command("/setup", &mut f.state);
        assert_eq!(f.state.setup_view.mode(), Mode::Review);
        let titles: Vec<String> = f
            .state
            .setup_view
            .plan()
            .items
            .iter()
            .map(|v| v.proposal.title.clone())
            .collect();
        assert!(
            titles.iter().any(|t| t.contains("GPU"))
                && titles.iter().any(|t| t.contains("scripts/check.sh")),
            "{titles:?}"
        );

        // Keys that are not an answer change nothing.
        for code in [
            KeyCode::Enter,
            KeyCode::Char(' '),
            KeyCode::Down,
            KeyCode::Up,
        ] {
            setup_press(&mut f.state, code);
        }
        assert!(!gpu_on() && readers().is_empty());
        assert_eq!(f.state.setup_view.mode(), Mode::Review);

        // Yes to the GPU, no to the script; only the last answer applies.
        let mut answered = 0;
        while f.state.setup_view.mode() == Mode::Review {
            assert!(!gpu_on(), "nothing is written before the last answer");
            let key = if setup_card_title(&f.state).contains("GPU") {
                'y'
            } else {
                'n'
            };
            setup_press(&mut f.state, KeyCode::Char(key));
            answered += 1;
        }
        assert_eq!(answered, titles.len());
        assert_eq!(f.state.setup_view.mode(), Mode::Done);
        assert!(gpu_on() && readers().is_empty());
        assert!(
            f.state
                .setup_view
                .done_rows()
                .iter()
                .any(|r| r.text.starts_with('✓')),
            "the result screen lists what was applied"
        );
    }

    #[test]
    fn closing_the_view_ends_ahma_setup_but_not_a_typed_setup() {
        use crossterm::event::KeyCode;
        let (mut f, _g) = setup_fixture();
        // Typed inside a running TUI: Esc just closes the view.
        super::dispatch_nav_command("/setup", &mut f.state);
        setup_press(&mut f.state, KeyCode::Esc);
        assert!(!f.state.should_quit);

        // `ahma setup` opened it: leaving the view leaves the program.
        super::dispatch_nav_command("/setup", &mut f.state);
        f.state.setup_exit_on_close = true;
        setup_press(&mut f.state, KeyCode::Esc);
        assert!(f.state.should_quit);

        // But `t` means "let me type": the user chose to stay.
        f.state.should_quit = false;
        super::dispatch_nav_command("/setup", &mut f.state);
        f.state.setup_exit_on_close = true;
        setup_press(&mut f.state, KeyCode::Char('t'));
        assert!(!f.state.should_quit && !f.state.setup_exit_on_close);
    }

    #[test]
    fn a_high_risk_grant_needs_a_second_y_on_the_same_item() {
        use crate::setup_view::Mode;
        use crossterm::event::KeyCode;
        let (mut f, _g) = setup_fixture();
        super::dispatch_nav_command("/setup", &mut f.state);
        // A folder that does not exist yet is a high-risk grant (a warning the
        // human must read), not a refusal.
        let missing = f.ws.path().join("not-yet-there");
        let mut p = ahma_mcp::setup_plan::Proposal::new(
            ahma_mcp::setup_plan::Change::GrantPath {
                path: missing.clone(),
                read_only: true,
            },
            "w",
            ahma_mcp::setup_plan::Source::User,
        );
        p.title = "Grant a folder".into();
        f.state.setup_view.add_proposals(vec![p], Vec::new());
        assert_eq!(
            setup_card_title(&f.state),
            "Grant a folder",
            "it is on screen"
        );
        let grants = || {
            ahma_common::config::AhmaSettings::load()
                .sandbox
                .persistent_scopes
                .len()
        };

        setup_press(&mut f.state, KeyCode::Char('y'));
        assert!(
            f.state
                .setup_view
                .status
                .as_deref()
                .unwrap()
                .contains("press y again")
        );
        assert_eq!(setup_card_title(&f.state), "Grant a folder", "still on it");
        // Moving off the item cancels the confirmation.
        setup_press(&mut f.state, KeyCode::Up);
        setup_press(&mut f.state, KeyCode::Down);
        setup_press(&mut f.state, KeyCode::Char('y'));
        assert_eq!(
            setup_card_title(&f.state),
            "Grant a folder",
            "a first y again"
        );
        setup_press(&mut f.state, KeyCode::Char('y'));

        // Answered, but nothing applies until the others are answered too.
        assert_eq!(grants(), 0);
        while f.state.setup_view.mode() == Mode::Review {
            setup_press(&mut f.state, KeyCode::Char('n'));
        }
        assert_eq!(grants(), 1);
    }

    #[test]
    fn a_setup_set_request_is_the_change_on_screen_and_is_validated_like_any_other() {
        use crate::setup_view::Mode;
        use crossterm::event::KeyCode;
        let (mut f, _g) = setup_fixture();
        super::dispatch_nav_command("/setup set tools.timeout_secs 90", &mut f.state);
        assert!(f.state.setup_view.open);
        assert_eq!(
            setup_card_title(&f.state),
            "Change the setting `tools.timeout_secs` to 90?",
            "your own change is the one in front of you"
        );

        // A security key aimed at the repository file is refused, with the reason.
        super::dispatch_nav_command("/setup set --project sandbox.allow_gpu true", &mut f.state);
        let refused: Vec<String> = f
            .state
            .setup_view
            .plan()
            .refused
            .iter()
            .map(|(p, r)| format!("{}: {r}", p.title))
            .collect();
        assert!(
            refused.iter().any(|r| r.contains("security setting")),
            "{refused:?}"
        );
        assert!(!gpu_on());

        // Yes to the timeout, no to the rest.
        while f.state.setup_view.mode() == Mode::Review {
            let key = if setup_card_title(&f.state).contains("`tools.timeout_secs` to 90") {
                'y'
            } else {
                'n'
            };
            setup_press(&mut f.state, KeyCode::Char(key));
        }
        assert_eq!(
            ahma_common::config::AhmaSettings::load().tools.timeout_secs,
            90
        );
        assert!(!gpu_on() && readers().is_empty());
        // The refusal and its reason are on the result screen.
        let shown: Vec<String> = f
            .state
            .setup_view
            .done_rows()
            .into_iter()
            .map(|r| r.text)
            .collect();
        assert!(
            shown.iter().any(|t| t.starts_with("not offered")),
            "{shown:?}"
        );

        // A usage line, not a crash, for an incomplete request.
        super::dispatch_nav_command("/setup set tools.timeout_secs", &mut f.state);
    }

    #[test]
    fn a_models_answer_adds_suggestions_to_the_plan_and_applies_none() {
        let (mut f, _g) = setup_fixture();
        let workspace = std::path::PathBuf::from(&f.state.workspace);
        f.state.setup_view.prepare(&workspace, Vec::new());
        let before = f.state.setup_view.plan().items.len();

        f.state.chat.push(crate::state::ChatEntry::User {
            text: "/setup allow crates and deny the keychain".into(),
            payload: None,
            started_at: None,
            duration_ms: None,
        });
        f.state.chat.push(crate::state::ChatEntry::Assistant {
            content: "Sure.\n```ahma-proposal\n{\"changes\":[\
                {\"op\":\"network_allow\",\"host\":\"crates.io\",\"why\":\"cargo needs it\"},\
                {\"op\":\"disable_sandbox\"}]}\n```"
                .into(),
            streaming: false,
        });
        f.state.setup_asked = true;
        super::absorb_setup_answer(&mut f.state);

        assert!(!f.state.setup_asked, "the flag is consumed");
        let plan = f.state.setup_view.plan();
        assert_eq!(plan.items.len(), before + 1);
        let item = plan
            .items
            .iter()
            .find(|v| v.proposal.title.contains("crates.io"))
            .unwrap();
        assert!(item.proposal.source.label().starts_with("suggested by"));
        assert_eq!(
            f.state.setup_view.notes.len(),
            1,
            "the unusable entry is reported"
        );
        assert!(
            ahma_common::config::AhmaSettings::load()
                .network
                .allow
                .is_empty(),
            "a suggestion is never applied"
        );
        assert!(f.state.footer_hint.is_some());
    }

    #[test]
    fn only_the_answer_to_this_question_is_read_and_prose_is_ignored() {
        let (mut f, _g) = setup_fixture();
        let workspace = std::path::PathBuf::from(&f.state.workspace);
        f.state.setup_view.prepare(&workspace, Vec::new());
        let before = f.state.setup_view.plan().items.len();
        let block = "```ahma-proposal\n{\"changes\":[{\"op\":\"set\",\"key\":\"tools.timeout_secs\",\"value\":5}]}\n```";

        // An older answer, then a new question whose turn failed (no reply).
        f.state.chat.push(crate::state::ChatEntry::Assistant {
            content: block.into(),
            streaming: false,
        });
        f.state.chat.push(crate::state::ChatEntry::User {
            text: "/setup again".into(),
            payload: None,
            started_at: None,
            duration_ms: None,
        });
        f.state.setup_asked = true;
        super::absorb_setup_answer(&mut f.state);
        assert_eq!(
            f.state.setup_view.plan().items.len(),
            before,
            "the old answer is not re-read"
        );

        // A reply that only describes a command is prose.
        f.state.chat.push(crate::state::ChatEntry::Assistant {
            content: "Run `ahma settings set sandbox.allow_gpu true` yourself.".into(),
            streaming: false,
        });
        f.state.setup_asked = true;
        super::absorb_setup_answer(&mut f.state);
        assert_eq!(f.state.setup_view.plan().items.len(), before);
        assert!(!gpu_on());

        // And with the flag off, a block is ignored.
        f.state.chat.push(crate::state::ChatEntry::Assistant {
            content: block.into(),
            streaming: false,
        });
        super::absorb_setup_answer(&mut f.state);
        assert_eq!(f.state.setup_view.plan().items.len(), before);
    }

    #[test]
    fn asking_without_a_model_opens_the_view_and_says_how_to_connect_one() {
        let (mut f, _g) = setup_fixture();
        super::dispatch_nav_command("/setup deny cargo publish", &mut f.state);
        assert!(f.state.setup_view.open);
        assert!(!f.state.setup_asked, "no turn was started");
        let said = format!("{:?}", f.state.chat.entries());
        assert!(said.contains("/connect"), "{said}");
    }

    /// Without a model there is no advisor: no row on the card, and the intro
    /// says how to get one (SPEC R-SETUP.4.9).
    #[test]
    fn no_setup_advisor_without_a_model() {
        let (mut f, _g) = setup_fixture();
        super::dispatch_nav_command("/setup", &mut f.state);
        let card = f.state.setup_view.card().expect("a card");
        assert!(card.advice.is_none());
        assert!(card.intro.unwrap().contains("/connect"));
    }

    /// With a model, the change on screen is asked about once; the answer (here:
    /// none, the model is unreachable) reaches the card and answers nothing.
    #[test]
    fn the_setup_advisor_asks_once_and_its_answer_never_answers_the_card() {
        use ahma_common::timeouts::{TestTimeouts, TimeoutCategory};
        // A runtime of its own, so the home-seam guard is held by a plain
        // function rather than across an `.await`.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (mut f, _g) = setup_fixture();
        let _enter = rt.enter();
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        f.state.bridge_tx = Some(tx);
        f.state.llm_selection = Some(crate::state::LlmSelection::named("local", "m"));
        f.state.current_provider_url = Some("http://127.0.0.1:9".into());
        super::dispatch_nav_command("/setup", &mut f.state);
        let card = f.state.setup_view.card().expect("a card");
        assert_eq!(card.advice.as_deref(), Some("thinking…"));
        assert!(!card.intro.unwrap().contains("/connect"));
        // A key that does not move asks nothing more.
        setup_press(&mut f.state, crossterm::event::KeyCode::Char(' '));
        let event = rt
            .block_on(tokio::time::timeout(
                TestTimeouts::get(TimeoutCategory::HttpRequest),
                rx.recv(),
            ))
            .expect("the advisor gives up in time")
            .expect("an event");
        let crate::llm_bridge::BridgeEvent::SetupAdvice { advice, .. } = &event else {
            panic!("expected the setup advisor's answer");
        };
        assert!(advice.is_none(), "an unreachable model gives no advice");
        assert!(rx.try_recv().is_err(), "asked once");
        super::handle_bridge_event(event, &mut f.state);
        let card = f.state.setup_view.card().unwrap();
        assert!(card.advice.is_none(), "no answer, no row");
        assert_eq!(card.answer, None);
    }

    #[test]
    fn tell_ahma_finishes_the_sentence_in_the_chat_input() {
        use crossterm::event::KeyCode;
        let (mut f, _g) = setup_fixture();
        super::dispatch_nav_command("/setup", &mut f.state);
        // The proposals come first; `d` is the way to the reference.
        setup_press(&mut f.state, KeyCode::Char('d'));
        setup_press(&mut f.state, KeyCode::Char('2'));
        assert_eq!(
            f.state.setup_view.section(),
            crate::setup_view::Section::Settings
        );
        // Everything is at its default, so no row yet; `a` shows them all.
        setup_press(&mut f.state, KeyCode::Char('e'));
        assert!(f.state.setup_view.open, "no row to change yet");
        setup_press(&mut f.state, KeyCode::Char('a'));
        setup_press(&mut f.state, KeyCode::Char('e'));
        assert!(!f.state.setup_view.open, "the view steps aside");
        let typed: String = f.state.chat_input.lines().join("\n");
        assert!(typed.starts_with("/setup set "), "{typed:?}");
    }

    /// SPEC R-DOCTOR.12: `ahma doctor <words>` opens on the report at once,
    /// and asks the words when the hub can carry the answer back: a turn sent
    /// before the session subscribes would lose its reply. `ahma setup`'s
    /// `/setup` needs no hub and runs at once.
    #[test]
    fn a_doctor_question_at_startup_waits_for_the_hub() {
        use crate::state::AppState;
        let home = tempfile::tempdir().unwrap();
        let _home = crate::HOME_SEAM_GUARD.lock();
        // SAFETY: nextest runs this test in its own process; set before any read.
        unsafe { std::env::set_var("AHMA_TEST_HOME", home.path()) };
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.workspace = home.path().to_string_lossy().into_owned();

        super::run_initial_command("/doctor turn temp off", &mut state);
        assert_eq!(
            state.pending_command.as_deref(),
            Some("/doctor turn temp off")
        );
        assert!(
            format!("{:?}", state.chat).contains("ahma doctor"),
            "the report is shown at once"
        );

        super::handle_source_event(
            crate::mcp_source::SourceEvent::HubHealthChanged { healthy: true },
            &mut state,
        );
        assert_eq!(state.pending_command, None, "asked once the hub is up");

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        super::run_initial_command("/doctor fix 1", &mut state);
        assert_eq!(state.pending_command, None, "a fix needs no model");
        assert_eq!(super::doctor_fix_argument("fix 2"), Some("2"));
        assert_eq!(super::doctor_fix_argument("fix"), Some(""));
        assert_eq!(
            super::doctor_fix_argument("fix my temp access"),
            None,
            "words are a question"
        );
    }

    /// `/doctor` reports; `/doctor fix 1` shows the exact change; only `y`
    /// makes it (SPEC R-DOCTOR.2).
    #[test]
    fn doctor_fixes_only_what_the_user_confirmed() {
        use crate::state::AppState;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let home = tempfile::tempdir().unwrap();
        let _home = crate::HOME_SEAM_GUARD.lock();
        // SAFETY: nextest runs this test in its own process; set before any read.
        unsafe { std::env::set_var("AHMA_TEST_HOME", home.path()) };
        let gone = std::path::PathBuf::from("/opt/doctor-test-gone");
        ahma_common::config::AhmaSettings::update(|s| {
            s.sandbox
                .persistent_scopes
                .push(ahma_common::config::PersistentScope {
                    path: gone.clone(),
                    access: ahma_common::config::ScopeAccess::Rw,
                    workspace: None,
                    granted_by: Some("cargo_build".into()),
                    granted_at: None,
                    note: None,
                    expires_at: None,
                });
        })
        .unwrap();
        let scopes = || {
            ahma_common::config::AhmaSettings::load()
                .sandbox
                .persistent_scopes
                .len()
        };

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.workspace = home.path().to_string_lossy().into_owned();
        super::dispatch_nav_command("/doctor", &mut state);
        assert_eq!(state.doctor_fixes.len(), 1);

        super::dispatch_nav_command("/doctor fix 1", &mut state);
        assert!(state.doctor_confirm.is_some(), "shown, not applied");
        assert_eq!(scopes(), 1);
        let key = |c| KeyEvent::new(c, KeyModifiers::NONE);
        assert!(super::handle_doctor_confirm_key(
            key(KeyCode::Enter),
            &mut state
        ));
        assert_eq!(scopes(), 1, "Enter leaves it");

        super::dispatch_nav_command("/doctor", &mut state);
        super::dispatch_nav_command("/doctor fix 1", &mut state);
        assert!(super::handle_doctor_confirm_key(
            key(KeyCode::Char('y')),
            &mut state
        ));
        assert_eq!(scopes(), 0, "y applies it");

        super::dispatch_nav_command("/doctor fix 7", &mut state);
        assert!(
            state.doctor_confirm.is_none(),
            "no such fix, nothing to confirm"
        );
    }

    /// `/intro`: arrows choose a topic, Enter opens its second level, moving
    /// on closes it again, Esc leaves.
    #[test]
    fn intro_opens_topics_one_level_deeper_on_enter() {
        use crate::state::{AppState, ModalState};
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let key = |c| KeyEvent::new(c, KeyModifiers::NONE);
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        super::dispatch_nav_command("/intro", &mut state);
        assert!(matches!(
            state.modal,
            ModalState::Intro {
                selected: 0,
                expanded: false
            }
        ));

        super::handle_intro_key(key(KeyCode::Down), &mut state);
        super::handle_intro_key(key(KeyCode::Enter), &mut state);
        assert!(matches!(
            state.modal,
            ModalState::Intro {
                selected: 1,
                expanded: true
            }
        ));
        super::handle_intro_key(key(KeyCode::Down), &mut state);
        assert!(matches!(
            state.modal,
            ModalState::Intro {
                selected: 2,
                expanded: false
            }
        ));

        assert!(super::handle_intro_key(key(KeyCode::Esc), &mut state));
        assert!(matches!(state.modal, ModalState::None));
        assert!(
            !super::handle_intro_key(key(KeyCode::Esc), &mut state),
            "closed: not ours"
        );
    }

    /// Each provider row says where its context size comes from: the
    /// configured one, the one its server reported, or (for Ollama) that it is
    /// automatic and can be set by hand.
    #[test]
    fn provider_rows_say_where_the_context_size_comes_from() {
        use super::provider_context_label as label;
        assert_eq!(label(true, Some(8192), Some(12288)), "  · num_ctx 8192");
        assert_eq!(
            label(true, None, Some(12288)),
            "  · context 12288 (server) · /provider numctx to set"
        );
        assert_eq!(
            label(true, None, None),
            "  · context auto · /provider numctx to set"
        );
        assert_eq!(
            label(false, None, Some(32768)),
            "  · context 32768 (server)"
        );
        assert_eq!(label(false, None, None), "");
    }

    /// Enter in the `/` navigator on a row that needs an argument runs nothing:
    /// the navigator stays open with the command's name typed, ready for it.
    #[test]
    fn enter_in_the_navigator_does_not_run_a_row_that_needs_an_argument() {
        use crate::state::ModalState;
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        super::open_navigator(&mut state);
        let ModalState::Navigator(nav) = &mut state.modal else {
            panic!("the navigator is open");
        };
        nav.selected = nav
            .completions
            .iter()
            .position(|c| c.command == "/run <tool> {json}")
            .expect("the /run row");

        super::submit_navigator_command(&mut state);
        let ModalState::Navigator(nav) = &state.modal else {
            panic!("the navigator stays open: {:?}", state.modal);
        };
        assert_eq!(nav.input, "run ");
        assert!(
            state.chat.entries().is_empty(),
            "nothing ran, so nothing was answered: {:?}",
            state.chat.entries()
        );
    }

    /// `/provider add` and `/provider numctx` write `~/.ahma/config.toml`, and a
    /// session that may not change settings is refused them by their first
    /// argument, read as a whole word (`Capabilities::allows_command`). The
    /// handler must read the same word: matching `/provider add` as a bare
    /// prefix took `/provider addx …` for the `add` form, which the policy had
    /// passed as some other argument, so a browser session could add a
    /// provider (SPEC R-GUI.9). Neither line here has enough arguments to
    /// write anything, whichever way it is read.
    #[test]
    fn a_provider_admin_form_is_its_whole_words_not_a_prefix() {
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        for run_together in [
            "/provider addx",
            "/provider numctxzz",
            "/provider additional",
        ] {
            assert!(
                !super::handle_provider_admin_command(run_together, &mut state),
                "{run_together} is not a provider admin command"
            );
        }
        assert!(
            state.chat.entries().is_empty(),
            "and none of them was answered as one"
        );

        // The real forms still are, with or without arguments.
        assert!(super::handle_provider_admin_command(
            "/provider add",
            &mut state
        ));
        assert!(super::handle_provider_admin_command(
            "/provider numctx",
            &mut state
        ));
        assert_eq!(
            state.chat.entries().len(),
            2,
            "each answered with its usage or what it needs first"
        );
    }

    /// A provider's key is the last word of `/provider add`. Typed one word
    /// early it is read as the context size, and the reply must not repeat
    /// it: a reply is in the conversation, which every surface of the session
    /// shows and an export keeps. The line is refused before anything is
    /// written, so this never touches `~/.ahma/config.toml`.
    #[test]
    fn provider_add_never_repeats_a_word_that_could_be_a_key() {
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        super::dispatch_nav_command(
            "/provider add groq https://api.groq.com/openai/v1 llama sk-SENTINEL-0001",
            &mut state,
        );
        let said = last_notice(&state);
        assert!(said.contains("number of tokens"), "{said}");
        assert!(said.contains("Nothing was added"), "{said}");
        let conversation = format!("{:?}", state.chat.entries());
        assert!(
            !conversation.contains("SENTINEL"),
            "the word is nowhere in the conversation: {conversation}"
        );
    }

    /// The same through dispatch, as a line typed in any session: it is not
    /// answered as a provider admin command. (The policy's shape is not used
    /// here; it passes these lines, which is why the handler must not take
    /// them.)
    #[test]
    fn words_run_together_after_provider_are_not_answered_as_its_admin_forms() {
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        for typed in ["/provider addx", "/provider numctxzz"] {
            let before = state.chat.entries().len();
            super::dispatch_nav_command(typed, &mut state);
            let said: Vec<String> = state
                .chat
                .entries()
                .iter()
                .skip(before)
                .map(|e| format!("{e:?}"))
                .collect();
            assert!(
                !said.iter().any(|m| m.contains("Usage: /provider")
                    || m.contains("num_ctx")
                    || m.contains("No current provider")),
                "{typed} was read as a provider admin command: {said:?}"
            );
        }
    }

    /// `/provider numctx` works for an Ollama the TUI discovered, with no
    /// entry in config.toml yet: the entry is recorded with the size, and
    /// `off` clears it again (the size then comes from the server).
    #[test]
    fn a_context_size_can_be_set_for_a_discovered_ollama() {
        use crate::state::{AppState, LlmSelection};
        let home = tempfile::tempdir().unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("AHMA_TEST_HOME", home.path()) };

        let url = "http://localhost:11434/v1";
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.available_providers = vec![ahma_llm_monitor::LocalProvider {
            name: "Ollama".into(),
            base_url: url.into(),
            models: vec!["qwen3:8b".into()],
        }];
        state.llm_selection = Some(LlmSelection::named("Ollama", "qwen3:8b"));
        state.current_provider_url = Some(url.into());

        super::provider_numctx_command("12288", &mut state);
        let cfg = ahma_common::config::AhmaConfig::load();
        assert_eq!(
            cfg.num_ctx_for_base_url(url),
            Some(12288),
            "{:?}",
            state.chat.entries()
        );
        super::provider_numctx_command("off", &mut state);
        assert_eq!(
            ahma_common::config::AhmaConfig::load().num_ctx_for_base_url(url),
            None
        );
    }

    fn chat_shows(state: &crate::state::AppState, text: &str) -> bool {
        state
            .chat
            .entries()
            .iter()
            .any(|entry| format!("{entry:?}").contains(text))
    }

    fn for_turn(
        turn_id: &str,
        event: crate::mcp_source::SourceEvent,
    ) -> crate::mcp_source::SourceEvent {
        crate::mcp_source::SourceEvent::ForTurn {
            turn_id: turn_id.to_string(),
            event: Box::new(event),
        }
    }

    /// Two surfaces with turns in flight used to read each other's replies,
    /// and one's error ended the other's turn. A reply marked with another
    /// turn's id is not this session's (SPEC R-HUB.15).
    #[test]
    fn a_reply_marked_for_another_turn_is_not_this_sessions() {
        use crate::mcp_source::SourceEvent;
        use crate::state::{AppState, ChatTurn};

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.turn = Some(ChatTurn::new(None));
        let mine = state.turn.as_ref().unwrap().id.clone();

        let theirs = SourceEvent::ChatToken {
            token: "their answer".into(),
        };
        super::handle_source_event(for_turn("another-turn", theirs), &mut state);
        assert!(!chat_shows(&state, "their answer"));
        let their_end = SourceEvent::AgentError {
            error: "their model went away".into(),
            transient: false,
        };
        super::handle_source_event(for_turn("another-turn", their_end), &mut state);
        assert!(state.turn.is_some(), "another turn's end is not this one's");
        assert!(!chat_shows(&state, "their model went away"));

        let own = SourceEvent::ChatToken {
            token: "my answer".into(),
        };
        super::handle_source_event(for_turn(&mine, own), &mut state);
        assert!(chat_shows(&state, "my answer"));
        super::handle_source_event(for_turn(&mine, SourceEvent::AgentDone), &mut state);
        assert!(state.turn.is_none(), "its own end ends it");
    }

    /// Each turn has its own id, so what a turn cancelled here streams late
    /// is not taken for the next one's reply.
    #[test]
    fn a_cancelled_turns_late_reply_is_not_the_next_turns() {
        use crate::mcp_source::SourceEvent;
        use crate::state::{AppState, ChatTurn};

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.turn = Some(ChatTurn::new(None));
        let first = state.turn.as_ref().unwrap().id.clone();
        state.turn = Some(ChatTurn::new(None));
        assert_ne!(state.turn.as_ref().unwrap().id, first);

        let late = SourceEvent::AgentError {
            error: "Cancelled by user".into(),
            transient: false,
        };
        super::handle_source_event(for_turn(&first, late), &mut state);
        assert!(state.turn.is_some(), "the new turn is still running");
    }

    /// A worker that predates the id marks nothing, and its reply is taken as
    /// before: by whichever session has a turn in flight.
    #[test]
    fn an_unmarked_reply_is_taken_as_before() {
        use crate::mcp_source::SourceEvent;
        use crate::state::{AppState, ChatTurn};

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.turn = Some(ChatTurn::new(None));
        super::handle_source_event(
            SourceEvent::ChatToken {
                token: "an answer".into(),
            },
            &mut state,
        );
        assert!(chat_shows(&state, "an answer"));
    }

    /// The id a session gives its turn is the one the worker is handed with
    /// the prompt, and the one a cancel names: the whole way through a hub.
    #[tokio::test]
    async fn a_turns_id_travels_with_its_prompt_and_its_cancel() {
        use ahma_common::hub::{ClientMsg, HubMsg, HubServer, recv_msg, send_msg};
        use ahma_common::timeouts::TestTimeouts;

        let dir = tempfile::tempdir().unwrap();
        // SAFETY: nextest runs each test in its own process (SPEC R-ISO.1).
        unsafe { std::env::set_var("AHMA_HUB_SOCK", dir.path().join("turn.sock")) };
        let hub = HubServer::bind_at(ahma_common::hub::default_socket_path())
            .await
            .expect("this test owns a freshly isolated socket");
        let hub_task = tokio::spawn(async move { hub.serve().await });

        let worker = ahma_common::hub::connect_to_hub().await.unwrap();
        let (wr, mut ww) = tokio::io::split(worker);
        let mut worker_reader = tokio::io::BufReader::new(wr);
        send_msg(
            &mut ww,
            &ClientMsg::Register {
                pid: std::process::id(),
                mode: "stdio".into(),
                scope: dir.path().display().to_string(),
                label: "worker".into(),
                client: None,
                session_id: Some("sess-own".into()),
                client_pid: None,
                sampling: false,
                elicitation: false,
                scopes: vec![],
                read_scopes: vec![],
                grants: vec![],
                enforcement: None,
                native_terminal: None,
            },
        )
        .await
        .unwrap();

        let mut state = crate::state::AppState::new("http://localhost:3000", "HTTP", true);
        state.session_id = Some("sess-own".into());
        state.chat.push(crate::state::ChatEntry::User {
            text: "who are you?".into(),
            payload: None,
            started_at: None,
            duration_ms: None,
        });
        super::send_chat_turn(&mut state, "http://localhost:1/v1".into(), "m".into());
        let turn = state.turn.as_ref().expect("a turn is in flight").id.clone();

        /// The next thing the hub tells the worker about a turn.
        async fn next<R: tokio::io::AsyncRead + Unpin>(
            reader: &mut tokio::io::BufReader<R>,
        ) -> HubMsg {
            loop {
                let msg = tokio::time::timeout(
                    TestTimeouts::scale_secs(15),
                    recv_msg::<_, HubMsg>(reader),
                )
                .await
                .expect("the worker should hear from the hub")
                .expect("the worker's connection is open");
                if matches!(msg, HubMsg::RunPrompt { .. } | HubMsg::CancelPrompt { .. }) {
                    return msg;
                }
            }
        }
        match next(&mut worker_reader).await {
            HubMsg::RunPrompt { turn_id, .. } => assert_eq!(turn_id.as_deref(), Some(&*turn)),
            other => panic!("expected the prompt, got {other:?}"),
        }

        assert!(super::cancel_turn(&mut state));
        match next(&mut worker_reader).await {
            HubMsg::CancelPrompt { turn_id } => assert_eq!(turn_id.as_deref(), Some(&*turn)),
            other => panic!("expected the cancel, got {other:?}"),
        }
        hub_task.abort();
    }

    /// The size the model's server reported fills the context meter, for
    /// that provider only, and a configured size still wins over it.
    #[test]
    fn the_context_size_the_server_reported_fills_the_meter() {
        use crate::mcp_source::SourceEvent;
        use crate::state::{AppState, ChatTurn};

        let url = "http://localhost:11434/v1";
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.current_provider_url = Some(url.into());
        state.turn = Some(ChatTurn::new(None));
        assert_eq!(state.context_window(url), None, "nothing known yet");
        super::handle_source_chat_event(
            SourceEvent::ChatStatus {
                phase: "context".into(),
                detail: "12288".into(),
            },
            &mut state,
        );
        assert_eq!(state.context_window(url), Some(12_288));
        assert_eq!(
            state.context_window("http://localhost:1234/v1"),
            None,
            "another provider's size is not this one's"
        );
        state.token_prefs.context_length = Some(4096);
        assert_eq!(state.context_window(url), Some(4096), "configured wins");
    }

    /// A dropped connection before any answer is retried once, visibly; a
    /// second drop is reported with what to do next, and never loops.
    #[test]
    fn a_dropped_turn_is_retried_once_then_explained() {
        use crate::state::{AppState, ChatEntry, ChatTurn, LlmSelection};

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.llm_selection = Some(LlmSelection::named("Ollama", "qwen3.8:27b"));
        state.current_provider_url = Some("http://localhost:11434/v1".into());
        state.turn = Some(ChatTurn::new(None));

        let notices = |state: &AppState| {
            state
                .chat
                .entries()
                .iter()
                .filter_map(|e| match e {
                    ChatEntry::Notice { text } => Some(text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };

        let dropped = "Your local model server at localhost:11434 dropped the connection.\n\
                       Details: error sending request: connection reset";
        super::end_turn_with_error(&mut state, dropped, true);
        assert!(state.turn.is_some(), "the message is sent again");
        assert_eq!(
            notices(&state)[0],
            "Your local model server at localhost:11434 dropped the connection. Trying again now…",
            "the notice leads with the plain summary, not the technical detail"
        );

        super::end_turn_with_error(&mut state, dropped, true);
        assert!(state.turn.is_none(), "one retry per message");
        assert!(notices(&state)[1].contains("send it again"));

        // The notices are for the user, never context for the model.
        assert!(
            super::collect_chat_history(&state)
                .iter()
                .all(|m| !m.content.contains("Trying again"))
        );
    }

    /// A client's own model goes away with its client: chat moves to the most
    /// recent model ahma runs itself, says so, and moves back when the client
    /// returns — unless the user picked something else in between.
    #[test]
    fn chat_follows_a_client_model_away_and_back() {
        use crate::state::{AppState, ChatEntry, LlmSelection};
        let ollama = ahma_llm_monitor::LocalProvider {
            name: "Ollama".into(),
            base_url: "http://localhost:11434/v1".into(),
            models: vec!["qwen3.8".into()],
        };
        let claude = ahma_llm_monitor::LocalProvider {
            name: "claude-code (its own model)".into(),
            base_url: "mcp://claude-code".into(),
            models: vec!["client's choice".into()],
        };
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.recent_llms = vec![crate::session_config::WindowLlmConfig {
            provider: "Ollama".into(),
            model: "qwen3.8".into(),
            provider_url: Some(ollama.base_url.clone()),
        }];
        let client_sel = LlmSelection::named("claude-code (its own model)", "client's choice");
        state.llm_selection = Some(client_sel.clone());
        state.current_provider_url = Some(claude.base_url.clone());

        // Client disconnects.
        state.available_providers = vec![ollama.clone()];
        super::follow_client_model_availability(&mut state);
        assert_eq!(
            state.current_provider_url.as_deref(),
            Some("http://localhost:11434/v1")
        );
        let last_notice = |s: &AppState| match s.chat.entries().back() {
            Some(ChatEntry::Notice { text }) => text.clone(),
            other => panic!("expected a notice, got {other:?}"),
        };
        assert!(last_notice(&state).contains("switched to"));

        // Client returns: back to it, announced.
        state.available_providers = vec![ollama.clone(), claude.clone()];
        super::follow_client_model_availability(&mut state);
        assert_eq!(state.llm_selection.as_ref(), Some(&client_sel));
        assert!(last_notice(&state).contains("switched back"));

        // Gone again, but this time the user picks a model before it returns.
        state.available_providers = vec![ollama.clone()];
        super::follow_client_model_availability(&mut state);
        state.llm_selection = Some(LlmSelection::named("Ollama", "other-model"));
        state.available_providers = vec![ollama, claude];
        super::follow_client_model_availability(&mut state);
        assert_eq!(state.llm_selection.as_ref().unwrap().model, "other-model");
    }

    /// The retry decision follows the sender's typed flag, never the text: a
    /// request error whose details happen to mention a timeout is not retried
    /// (SPEC R-HTTP.2).
    #[test]
    fn request_errors_are_not_retried_whatever_their_text_says() {
        use crate::state::{AppState, ChatTurn, LlmSelection};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.llm_selection = Some(LlmSelection::named("Ollama", "qwen3.8:27b"));
        state.current_provider_url = Some("http://localhost:11434/v1".into());
        state.turn = Some(ChatTurn::new(None));

        super::end_turn_with_error(
            &mut state,
            "The model provider rejected the request.\nDetails: upstream timed out (HTTP 400)",
            false,
        );
        assert!(state.turn.is_none(), "a request error ends the turn");
        assert_eq!(state.turn_retries, 0);
    }

    /// What a surface can draw is a capability of its own, apart from what
    /// it may save (SPEC R-UI.4). A session that saves answers but draws
    /// none of the terminal's own views is never asked the folder-trust
    /// question and never shown the first-run tour: each would wait behind a
    /// screen that shows nothing. The terminal, which has both, is asked as
    /// before. (The model wizard is not one of these: see the next test.)
    #[test]
    fn a_session_is_never_put_in_a_state_its_surface_cannot_draw() {
        use crate::state::{AppState, Capabilities, ModalState};

        let home = tempfile::tempdir().unwrap();
        let _home = crate::HOME_SEAM_GUARD.lock();
        // SAFETY: nextest runs this test in its own process; set before any read.
        unsafe { std::env::set_var("AHMA_TEST_HOME", home.path()) };
        let project = home.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();
        let in_the_project = |caps: Capabilities| {
            let mut state = AppState::new("http://localhost:3000", "HTTP", true);
            state.workspace = dunce::canonicalize(&project)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            state.caps = caps;
            state
        };

        let mut saves_but_cannot_draw = Capabilities::terminal();
        saves_but_cannot_draw.terminal_views = false;
        assert!(saves_but_cannot_draw.persistent_answers);
        let mut state = in_the_project(saves_but_cannot_draw);
        super::greet_a_new_session(&mut state);
        assert!(state.trust_prompt.is_none(), "no trust question");
        assert!(matches!(state.modal, ModalState::None), "no tour");
        assert!(
            !home.path().join(".ahma").join("intro-shown").exists(),
            "and the tour is not marked as shown"
        );

        // Drawing without saving is not enough either: each of these saves.
        let mut draws_but_cannot_save = Capabilities::terminal();
        draws_but_cannot_save.persistent_answers = false;
        let mut state = in_the_project(draws_but_cannot_save);
        super::greet_a_new_session(&mut state);
        assert!(state.trust_prompt.is_none());
        assert!(matches!(state.modal, ModalState::None));

        // The terminal is asked, and shown the tour once.
        let mut state = in_the_project(Capabilities::terminal());
        super::greet_a_new_session(&mut state);
        assert!(state.trust_prompt.is_some(), "a new folder is asked about");
        assert!(matches!(state.modal, ModalState::Intro { .. }));
        state.llm_selection = None;
        assert!(!super::has_no_model_and_cannot_set_one(&mut state));

        // SAFETY: as above.
        unsafe { std::env::remove_var("AHMA_TEST_HOME") };
    }

    /// The model wizard is a dialog a surface draws from data (SPEC R-UI.4,
    /// R-DESK.4), so what sends a session with no model into it is whether
    /// the session runs `/connect`, not what only a terminal draws. A session
    /// that does not run it opens nothing and is told where it is run, by
    /// both names: a browser tab was told `ahma tui` alone.
    #[test]
    fn a_session_with_no_model_is_sent_to_connect_only_where_connect_runs() {
        use crate::state::{Capabilities, CommandPolicy, CommandRule, ModalState};
        const RUNS_CONNECT: &[CommandRule] = &[CommandRule {
            head: "/connect",
            refuse_first_arg: &[],
            only_first_arg: &[],
        }];

        let mut tab = restricted_state();
        tab.llm_selection = None;
        assert!(!tab.caps.allows_command("/connect"));
        assert!(super::has_no_model_and_cannot_set_one(&mut tab));
        let said = last_notice(&tab);
        assert!(
            said.contains("`ahma tui` or `ahma desktop`") && said.contains("/connect"),
            "{said}"
        );
        assert!(matches!(tab.modal, ModalState::None), "no wizard opened");

        // The window: it draws none of the terminal's own views and saves no
        // answer, and it runs `/connect`.
        let mut window = AppState::new("http://127.0.0.1:9", "HTTP", true);
        window.surface = ahma_common::hub::Surface::Desktop;
        window.caps = Capabilities {
            host_commands: true,
            persistent_answers: false,
            wait_for_presentation: true,
            terminal_views: false,
            commands: CommandPolicy::Only {
                allow: RUNS_CONNECT,
                refused: &[],
            },
        };
        window.llm_selection = None;
        assert!(!super::has_no_model_and_cannot_set_one(&mut window));
        assert!(
            !last_notice(&window).contains("No model is configured"),
            "it is not sent elsewhere: the wizard opens here"
        );
        assert_eq!(super::chat_with(&mut window, "w"), Ok(()));
        assert!(
            matches!(window.modal, ModalState::LlmSetupProvider(_)),
            "chatting with a window opens step 1 there"
        );
    }

    /// The trust question: Enter/Esc/`n` never trust; only `y` does, and it
    /// persists so the next start does not ask again (SPEC R-PERM.1.3).
    #[test]
    fn trust_prompt_only_y_trusts_and_it_persists() {
        use crate::state::AppState;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let home = tempfile::tempdir().unwrap();
        let _home = crate::HOME_SEAM_GUARD.lock();
        // SAFETY: nextest runs this test in its own process; set before any read.
        unsafe { std::env::set_var("AHMA_TEST_HOME", home.path()) };
        let project = home.path().join("proj");
        std::fs::create_dir_all(&project).unwrap();

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.workspace = dunce::canonicalize(&project)
            .unwrap()
            .to_string_lossy()
            .into_owned();

        super::offer_folder_trust(&mut state);
        assert!(state.trust_prompt.is_some(), "a new folder is asked about");
        for code in [KeyCode::Enter, KeyCode::Esc, KeyCode::Char('n')] {
            super::offer_folder_trust(&mut state);
            assert!(super::handle_trust_key(
                KeyEvent::new(code, KeyModifiers::NONE),
                &mut state
            ));
            assert!(state.trust_prompt.is_none());
            assert!(
                !ahma_core::approvals::is_workspace_trusted(&project),
                "{code:?} must not trust"
            );
        }

        super::offer_folder_trust(&mut state);
        assert!(super::handle_trust_key(
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
            &mut state
        ));
        assert!(ahma_core::approvals::is_workspace_trusted(&project));

        super::offer_folder_trust(&mut state);
        assert!(
            state.trust_prompt.is_none(),
            "a trusted folder is not asked again"
        );

        // Home itself is never offered.
        state.workspace = home.path().to_string_lossy().into_owned();
        super::offer_folder_trust(&mut state);
        assert!(state.trust_prompt.is_none(), "home is too broad to trust");
    }

    /// `r` grants read-only and clears the gate.
    #[test]
    fn test_scope_grant_key_r_grants_ro() {
        use crate::state::AppState;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.scope_grant = Some(test_scope_grant_gate());

        let handled = super::handle_scope_grant_key(
            KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE),
            &mut state,
        );
        assert!(handled);
        assert!(state.scope_grant.is_none());
    }

    /// Enter / Esc / `n` all resolve to the safe default Deny — Enter must never
    /// widen the sandbox (SPEC R5.3.1).
    #[test]
    fn test_scope_grant_key_enter_esc_n_deny() {
        use crate::state::AppState;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        for code in [KeyCode::Enter, KeyCode::Esc, KeyCode::Char('n')] {
            let mut state = AppState::new("http://localhost:3000", "HTTP", true);
            state.scope_grant = Some(test_scope_grant_gate());

            let handled =
                super::handle_scope_grant_key(KeyEvent::new(code, KeyModifiers::NONE), &mut state);
            assert!(handled, "{code:?} must be consumed (deny)");
            assert!(state.scope_grant.is_none(), "{code:?} must clear the gate");
        }
    }

    /// With no pending gate the handler is inert so other handlers see the key.
    #[test]
    fn test_scope_grant_key_noop_when_no_gate() {
        use crate::state::AppState;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        let handled = super::handle_scope_grant_key(
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
            &mut state,
        );
        assert!(!handled, "no gate → not handled, key falls through");
    }

    /// Build a pending web-approval gate for the key-handler tests.
    #[cfg(test)]
    fn test_web_approval_gate() -> crate::state::WebApprovalGate {
        use ahma_common::web_approval::WebApprovalRequest;
        let mut gate = crate::state::WebApprovalGate::from_request(WebApprovalRequest {
            decision_id: "web_test".to_string(),
            domain: "api.github.com".to_string(),
            url: "https://api.github.com/repos".to_string(),
            tool: Some("fetch_webpage".to_string()),
        });
        // On screen long enough to be read, so a key can answer it.
        gate.shown_at = std::time::Instant::now() - crate::state::GRANT_ARMING_DELAY * 2;
        gate
    }

    fn web_gate_with_id(id: &str) -> crate::state::WebApprovalGate {
        let mut gate = test_web_approval_gate();
        gate.decision_id = id.to_string();
        gate
    }

    /// The web modal follows the same rules as the scope modal (SPEC
    /// R-PERM.3.5): an early granting key answers nothing, `a` shows the
    /// settings line before saving, and a second question waits its turn
    /// and is unread when it takes the screen.
    #[test]
    fn web_approval_questions_are_read_before_answered_and_wait_their_turn() {
        use crate::mcp_source::SourceEvent;
        use crate::state::AppState;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let key = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        let mut fresh = test_web_approval_gate();
        fresh.shown_at = std::time::Instant::now();
        state.web_approval = Some(fresh);
        assert!(super::handle_web_approval_key(key('s'), &mut state));
        assert!(state.web_approval.is_some(), "an early s grants nothing");

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.web_approval = Some(test_web_approval_gate());
        assert!(super::handle_web_approval_key(key('a'), &mut state));
        assert!(
            state
                .web_approval
                .as_ref()
                .is_some_and(|g| g.confirm_always),
            "the first a shows the settings line"
        );
        assert!(super::handle_web_approval_key(key('a'), &mut state));
        assert!(state.web_approval.is_none(), "the second a saves");

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        let req = |id: &str| ahma_common::web_approval::WebApprovalRequest {
            decision_id: id.to_string(),
            domain: "api.github.com".to_string(),
            url: "https://api.github.com/repos".to_string(),
            tool: None,
        };
        for id in ["a", "b", "b"] {
            super::handle_source_gate_event(
                SourceEvent::WebApprovalRequested { request: req(id) },
                &mut state,
            );
        }
        assert_eq!(state.web_approval.as_ref().unwrap().decision_id, "a");
        assert_eq!(state.web_approval_queue.len(), 1, "b once");
        state.web_approval = Some(web_gate_with_id("a"));
        state.web_approval_queue[0].shown_at =
            std::time::Instant::now() - crate::state::GRANT_ARMING_DELAY * 4;
        assert!(super::handle_web_approval_key(key('n'), &mut state));
        assert_eq!(state.web_approval.as_ref().unwrap().decision_id, "b");
        assert!(super::handle_web_approval_key(key('s'), &mut state));
        assert!(
            state.web_approval.is_some(),
            "the s meant for the first question must not answer the second"
        );
    }

    /// `a`/`s` resolve to allow-always / allow-session, clear the gate, and are
    /// consumed even with chat focus so they never land in the input box.
    #[test]
    fn test_web_approval_key_allow_variants() {
        use crate::state::{AppState, Focus};
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        for code in [KeyCode::Char('s'), KeyCode::Char('o')] {
            let mut state = AppState::new("http://localhost:3000", "HTTP", true);
            state.focus = Focus::Chat;
            state.web_approval = Some(test_web_approval_gate());

            let handled =
                super::handle_web_approval_key(KeyEvent::new(code, KeyModifiers::NONE), &mut state);
            assert!(
                handled,
                "{code:?} must be consumed by the web-approval modal"
            );
            assert!(state.web_approval.is_none(), "{code:?} must clear the gate");
            assert!(
                state.chat_input_is_empty(),
                "{code:?} must not land in the input box"
            );
        }
    }

    /// Enter / Esc / `n` all resolve to the safe default Deny — Enter must never
    /// widen egress (SPEC R-WEB.6, mirrors R5.3.1).
    #[test]
    fn test_web_approval_key_enter_esc_n_deny() {
        use crate::state::AppState;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        for code in [KeyCode::Enter, KeyCode::Esc, KeyCode::Char('n')] {
            let mut state = AppState::new("http://localhost:3000", "HTTP", true);
            state.web_approval = Some(test_web_approval_gate());

            let handled =
                super::handle_web_approval_key(KeyEvent::new(code, KeyModifiers::NONE), &mut state);
            assert!(handled, "{code:?} must be consumed (deny)");
            assert!(state.web_approval.is_none(), "{code:?} must clear the gate");
        }
    }

    /// With no pending gate the handler is inert so other handlers see the key.
    #[test]
    fn test_web_approval_key_noop_when_no_gate() {
        use crate::state::AppState;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        let handled = super::handle_web_approval_key(
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
            &mut state,
        );
        assert!(!handled, "no gate → not handled, key falls through");
    }

    /// Shift+Enter inserts a newline into the chat input instead of submitting,
    /// while plain Enter still submits.
    #[test]
    fn test_shift_enter_inserts_newline() {
        use crate::state::{AppState, Focus};
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.focus = Focus::Chat;
        state.chat_input.insert_str("first");

        let handled = super::handle_chat_input_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT),
            &mut state,
        );
        assert!(handled, "Shift+Enter must be consumed by the chat input");

        state.chat_input.insert_str("second");
        assert_eq!(
            state.chat_input.lines(),
            ["first", "second"],
            "Shift+Enter must add a line without submitting"
        );
        assert_eq!(
            state.chat_input.lines().len(),
            2,
            "buffer should still hold both lines (not submitted)"
        );
    }

    /// `?` on an empty chat input opens the help overlay — the default screen
    /// state has both sub-windows closed, so the global `?` binding is
    /// unreachable and this path is the only working route to help by key.
    #[test]
    fn question_mark_on_empty_input_opens_help() {
        use crate::state::{AppState, Focus, ModalState};
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.focus = Focus::Chat;
        let handled = super::handle_chat_input_key(
            KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE),
            &mut state,
        );
        assert!(handled);
        assert!(matches!(state.modal, ModalState::Help));

        // With text in the input, `?` is ordinary typing, not a shortcut: the
        // editor consumes it and no modal opens.
        state.modal = ModalState::None;
        state.chat_input.insert_str("what");
        super::handle_chat_input_key(
            KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE),
            &mut state,
        );
        assert!(matches!(state.modal, ModalState::None));
        assert_eq!(
            state.chat_input.lines(),
            ["what?"],
            "mid-sentence ? must be typed into the editor"
        );
    }

    /// When no approval is pending, `y` must fall through to normal handling.
    #[test]
    fn test_approval_key_ignored_without_pending_gate() {
        use crate::state::{AppState, Focus};
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.focus = Focus::Chat;

        let handled = super::handle_approval_key(
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
            &mut state,
        );
        assert!(!handled, "y must pass through when no approval is pending");
    }

    #[test]
    fn test_handle_mouse_click_focus_change() {
        use crate::state::{AppState, Focus};
        use ratatui::layout::Rect;

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.chat_input_area.set(Rect::new(10, 10, 20, 5));
        state.chat_area.set(Rect::new(10, 0, 20, 10));
        state.log_area.set(Rect::new(30, 0, 20, 15));

        // Start with Focus::Work
        state.focus = Focus::Work;

        // Click on Chat Input Area -> should change focus to Chat
        super::handle_mouse_click(15, 12, &mut state);
        assert_eq!(state.focus, Focus::Chat);

        // Click on Log Area -> should change focus to Log
        super::handle_mouse_click(35, 5, &mut state);
        assert_eq!(state.focus, Focus::Log);

        // Click on Chat Area -> should change focus to Chat
        super::handle_mouse_click(15, 5, &mut state);
        assert_eq!(state.focus, Focus::Chat);
    }

    /// PgUp and PgDn scroll what is on screen (SPEC R24.15.5). With the
    /// keyboard in the box and no conversation open they scrolled a hidden
    /// transcript, and from the work list they scrolled the log.
    #[test]
    fn paging_keys_scroll_the_work_view_when_no_conversation_is_open() {
        use crate::state::{AppState, Focus};
        use ratatui::layout::Rect;

        for focus in [Focus::Chat, Focus::Work] {
            let mut state = AppState::new("http://localhost:3000", "HTTP", true);
            state.focus = focus;
            state.last_mouse_pos.set(None);
            state.work_area.set(Rect::new(0, 1, 80, 10));
            state.work_total_rows.set(60);
            state.log_max_scroll.set(50);

            super::handle_page_up_down(false, &mut state);
            assert_eq!(state.ops_scroll.get(), 9, "{focus:?}: a page, less a row");
            assert!(!state.work_follow_selection.get(), "{focus:?}");
            super::handle_page_up_down(false, &mut state);
            assert_eq!(state.ops_scroll.get(), 18, "{focus:?}");
            super::handle_page_up_down(true, &mut state);
            super::handle_page_up_down(true, &mut state);
            super::handle_page_up_down(true, &mut state);
            assert_eq!(state.ops_scroll.get(), 0, "{focus:?}: and stops at the top");

            assert!(state.log_follow, "{focus:?}: the log was not touched");
        }

        // It stops at the last page.
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.work_area.set(Rect::new(0, 1, 80, 10));
        state.work_total_rows.set(15);
        super::handle_page_up_down(false, &mut state);
        assert_eq!(state.ops_scroll.get(), 5);
    }

    /// A zoomed log is the only pane on screen, so the keys page it wherever
    /// the pointer was left and whatever has the keyboard (SPEC R24.15.5).
    /// They paged the work view behind it: where that was last drawn still
    /// claimed the pointer.
    #[test]
    fn paging_keys_scroll_the_log_when_it_is_zoomed() {
        use crate::state::{AppState, Focus};
        use ratatui::layout::Rect;

        for (focus, pointer) in [
            (Focus::Work, None),
            (Focus::Chat, None),
            (Focus::Log, Some((5, 3))),
        ] {
            let mut state = AppState::new("http://localhost:3000", "HTTP", true);
            state.zoomed = Some(Focus::Log);
            state.focus = focus;
            state.last_mouse_pos.set(pointer);
            // Where the work view was drawn before the zoom.
            state.work_area.set(Rect::new(0, 1, 80, 10));
            state.work_total_rows.set(60);
            state.log_area.set(Rect::new(0, 1, 80, 20));
            state.log_max_scroll.set(50);

            super::handle_page_up_down(true, &mut state);
            assert!(
                !state.log_follow,
                "{focus:?} {pointer:?}: the log was paged"
            );
            assert_eq!(state.log_scroll_target.get(), 32.0, "{focus:?} {pointer:?}");
            super::handle_page_up_down(false, &mut state);
            assert_eq!(state.ops_scroll.get(), 0, "{focus:?} {pointer:?}");
            assert!(
                state.work_follow_selection.get(),
                "{focus:?} {pointer:?}: the hidden work view was not touched"
            );
        }
    }

    #[test]
    fn test_handle_page_up_down_scrolling() {
        use crate::state::{AppState, Focus};
        use ratatui::layout::Rect;

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.chat_area.set(Rect::new(0, 0, 80, 20)); // height = 20, page_size = 18
        state.log_area.set(Rect::new(0, 20, 80, 10)); // height = 10, page_size = 8

        state.chat_max_scroll.set(100);
        state.log_max_scroll.set(50);

        // Case 1: Mouse not over TUI, focus is Chat, conversation open -> PageUp scrolls Chat
        state.chat_open = true;
        state.focus = Focus::Chat;
        state.last_mouse_pos.set(None);
        super::handle_page_up_down(true, &mut state);
        assert_eq!(state.chat_scroll_target.get(), 18.0);

        // PageDown Chat
        super::handle_page_up_down(false, &mut state);
        assert_eq!(state.chat_scroll_target.get(), 0.0);

        // Case 2: Mouse over Log Area -> Page keys scroll Log even when focused on Chat.
        state.last_mouse_pos.set(Some((10, 25))); // over log area

        // Following by default: PageDown is a no-op (already pinned to the bottom).
        assert!(state.log_follow);
        super::handle_page_up_down(false, &mut state);
        assert_eq!(state.log_scroll_target.get(), 0.0);
        assert!(
            state.log_follow,
            "PageDown while following stays at the bottom"
        );

        // PageUp detaches follow and pages up from the bottom (max=50): 50 - 8 = 42.
        super::handle_page_up_down(true, &mut state);
        assert!(!state.log_follow, "PageUp detaches follow");
        assert_eq!(state.log_scroll_target.get(), 42.0);

        // Paging back down to the bottom re-engages follow.
        super::handle_page_up_down(false, &mut state);
        assert_eq!(state.log_scroll_target.get(), 50.0);
        assert!(
            state.log_follow,
            "paging down to the bottom re-engages tail-follow"
        );
    }

    #[test]
    fn test_log_tail_follow_transitions() {
        use crate::state::{AppState, Focus};

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.focus = Focus::Log;
        state.log_max_scroll.set(50);

        // Opens following by default.
        assert!(state.log_follow);

        // Scrolling up detaches follow and starts from the bottom (50 - 1 = 49).
        super::scroll_focus_up(&mut state);
        assert!(!state.log_follow, "scroll up detaches follow");
        assert_eq!(state.log_scroll, 49);

        // Scrolling back down to the bottom re-engages follow.
        super::scroll_focus_down(&mut state);
        assert_eq!(state.log_scroll, 50);
        assert!(state.log_follow, "scrolling back to the bottom re-follows");

        // While following, scroll down is a no-op (stays pinned).
        super::scroll_focus_down(&mut state);
        assert!(state.log_follow);

        // Home/Top detaches and jumps to the very top.
        super::move_focus_to_top(&mut state);
        assert!(!state.log_follow);
        assert_eq!(state.log_scroll, 0);

        // End/Bottom re-engages follow.
        super::move_focus_to_bottom(&mut state);
        assert!(state.log_follow);
    }

    #[test]
    fn test_submit_chat_input_closes_window() {
        use crate::state::{AppState, TuiWindow};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);

        let w = TuiWindow {
            id: 26,
            label: "Test Window".to_string(),
            status: crate::state::WindowStatus::Running,
            content: vec![],
            collapsed: false,
            finished_at: None,
            duration_ms: None,
            last_output_at: None,
            runner: crate::state::WindowRunner::Host,
            command: "pwd".to_string(),
            working_dir: state.workspace.clone(),
            llm_model: None,
            visible: true,
            abort_tx: std::sync::Arc::new(tokio::sync::Mutex::new(None)),
            op_id: None,
        };
        state.windows.push(w);

        // Closing a window is the `/x26` command; a bare `x26` is a message.
        state.chat_input.insert_str("/x26");
        super::submit_chat_input(&mut state);

        assert!(!state.windows[0].visible);
        assert_eq!(
            state.windows[0].status,
            crate::state::WindowStatus::Cancelled
        );

        // Restore window
        state.windows[0].visible = true;
        state.windows[0].status = crate::state::WindowStatus::Running;

        // A bare "X26" is a message, not a command: the window is untouched.
        state.chat_input.insert_str("X26");
        super::submit_chat_input(&mut state);

        assert!(state.windows[0].visible);
        assert_eq!(state.windows[0].status, crate::state::WindowStatus::Running);
    }

    /// Only the log pane zooms now: the work view *is* the screen, so there is
    /// nothing to zoom it out of (SPEC R24.9).
    #[test]
    fn only_the_log_pane_zooms() {
        use crate::keymap::Action;
        use crate::state::{AppState, Focus};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);

        state.focus = Focus::Work;
        super::handle_action(Action::ToggleZoom, &mut state);
        assert_eq!(state.zoomed, None, "the work view fills the screen already");

        state.focus = Focus::Log;
        super::handle_action(Action::ToggleZoom, &mut state);
        assert_eq!(state.zoomed, Some(Focus::Log));

        // Esc unzooms first, leaving focus where it was.
        super::handle_action(Action::FocusChat, &mut state);
        assert_eq!(state.zoomed, None);
        assert_eq!(state.focus, Focus::Log);
    }

    /// The wheel scrolls the work view, and stops the next frame from pulling
    /// it back to the cursor — without which the wheel appears not to work.
    #[test]
    fn the_wheel_scrolls_the_work_view_and_detaches_selection_follow() {
        use crate::state::AppState;
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state
            .work_area
            .set(ratatui::layout::Rect::new(0, 0, 80, 10));
        state.work_total_rows.set(60);
        assert!(state.work_follow_selection.get());

        super::handle_mouse_scroll(5, 5, false, &mut state);
        assert_eq!(state.ops_scroll.get(), 3, "scrolls down by a wheel notch");
        assert!(
            !state.work_follow_selection.get(),
            "and the next frame must not pull the view back to the cursor"
        );

        super::handle_mouse_scroll(5, 5, true, &mut state);
        assert_eq!(state.ops_scroll.get(), 0, "and back up");

        // A keyboard move in the work list re-engages following.
        state.focus = crate::state::Focus::Work;
        state.operations.push(crate::state::Operation::new(
            "op-1",
            "run_terminal_command",
            crate::state::OpStatus::Running,
        ));
        state.rebuild_work_view(0);
        super::scroll_focus_down(&mut state);
        assert!(
            state.work_follow_selection.get(),
            "moving the cursor should bring the view with it"
        );
    }

    // ── the message box (SPEC R24.15) ────────────────────────────────────────

    fn tap(state: &mut AppState, code: crossterm::event::KeyCode) {
        super::handle_key(key(code, crossterm::event::KeyModifiers::NONE), state);
    }

    fn type_keys(state: &mut AppState, text: &str) {
        for c in text.chars() {
            tap(state, crossterm::event::KeyCode::Char(c));
        }
    }

    /// A draft in the box makes a letter text wherever the keyboard is (SPEC
    /// R24.15.8). With the keyboard in the work list, an open question took
    /// the `n` of "now" as "no"; and a shifted key was handed to the box
    /// without its Shift, so it did there what an unshifted one does.
    #[test]
    fn with_a_draft_in_the_box_a_letter_typed_in_the_list_answers_nothing() {
        use crate::state::{ApprovalGate, Focus, ModalState};
        use crossterm::event::{KeyCode, KeyModifiers};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        type_keys(&mut state, "fix the ");
        state.focus = Focus::Work;
        state.request_approval(
            ApprovalGate::new("op_1", "write_file", "write a file"),
            None,
        );
        state.approval.as_mut().unwrap().shown_at =
            std::time::Instant::now() - crate::state::GRANT_ARMING_DELAY * 2;

        type_keys(&mut state, "now");
        assert!(state.approval.is_some(), "the n of \"now\" is a letter");
        assert_eq!(state.chat_input_text(), "fix the now");

        // With nothing in the box the question's keys answer, from the list too.
        state.clear_chat_input();
        state.focus = Focus::Work;
        type_keys(&mut state, "n");
        assert!(state.approval.is_none(), "answered");
        assert!(state.chat_input_is_empty());

        // A shifted character reaches the box as it was pressed.
        let shifted = |focus| {
            let mut state = AppState::new("http://localhost:3000", "HTTP", true);
            state.focus = focus;
            super::handle_key(key(KeyCode::Char('/'), KeyModifiers::SHIFT), &mut state);
            (
                state.chat_input_text(),
                matches!(state.modal, ModalState::Navigator(_)),
                state.focus,
            )
        };
        assert_eq!(shifted(Focus::Work), shifted(Focus::Chat));
    }

    /// A letter typed in the log pane starts a message, as in the work list
    /// (SPEC R24.15.8). It used to be a command: `q` quit, `i` hid the
    /// conversation, `w` changed how lines wrap, `l` opened the list of log
    /// files and `/` began a filter.
    #[test]
    fn a_letter_typed_in_the_log_pane_starts_a_message() {
        use crate::state::Focus;
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.log_window_open = true;
        state.focus = Focus::Log;
        let chat_was_open = state.chat_open;
        let wrapped = state.log_wrap_enabled;

        type_keys(&mut state, "q");
        assert_eq!(state.focus, Focus::Chat, "the keyboard goes to the box");
        assert_eq!(state.chat_input_text(), "q");
        assert!(!state.should_quit && state.quit_armed_at.is_none());

        // Each of the old keys, typed from the pane: all of it is text.
        for c in "iwlzjkgGyn".chars() {
            state.focus = Focus::Log;
            type_keys(&mut state, &c.to_string());
        }
        assert_eq!(state.chat_input_text(), "qiwlzjkgGyn");
        assert!(!state.should_quit && state.quit_armed_at.is_none());
        assert_eq!(state.chat_open, chat_was_open);
        assert_eq!(state.log_wrap_enabled, wrapped);
        assert!(
            state.log_files_selected().is_none(),
            "no list of files opened"
        );
        assert!(state.zoomed.is_none());
        assert!(state.log_filter.is_empty());
    }

    /// From the log pane a first `/` is the box's: it opens the commands, as
    /// it does typed in the box, and `/log filter` is among them. It no
    /// longer begins a filter typed into the pane.
    #[test]
    fn a_slash_typed_in_the_log_pane_opens_the_commands() {
        use crate::state::{Focus, ModalState};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.log_window_open = true;
        state.focus = Focus::Log;

        type_keys(&mut state, "/");
        assert!(
            matches!(state.modal, ModalState::Navigator(_)),
            "the commands open"
        );
        assert!(state.log_filter.is_empty(), "no filter was begun");

        // And `?` on an empty box is help, as it is in the box.
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.log_window_open = true;
        state.focus = Focus::Log;
        type_keys(&mut state, "?");
        assert!(state.is_help_open());
    }

    /// A letter typed in the work list starts a message (SPEC R24.15.8). It
    /// used to be a command: `c` cancelled the selected command, `q` quit, `i`
    /// hid the conversation.
    #[test]
    fn a_letter_typed_in_the_work_list_starts_a_message() {
        use crate::state::{Focus, ModalState, OpStatus, Operation};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.operations.push(Operation::new(
            "op_1",
            "run_terminal_command",
            OpStatus::Running,
        ));
        state.focus = Focus::Work;
        let chat_was_open = state.chat_open;

        type_keys(&mut state, "c");
        assert_eq!(state.focus, Focus::Chat, "the keyboard goes to the box");
        assert_eq!(state.chat_input_text(), "c");
        assert!(
            !state.log.iter().any(|l| l.message.contains("Cancel")),
            "nothing was cancelled"
        );

        // Each of the old keys, typed from the list: all of it is text.
        for c in "qifpajkg?".chars() {
            state.focus = Focus::Work;
            type_keys(&mut state, &c.to_string());
        }
        assert_eq!(state.chat_input_text(), "cqifpajkg?");
        assert!(!state.should_quit && state.quit_armed_at.is_none());
        assert_eq!(state.chat_open, chat_was_open);
        assert!(!state.show_all_projects);
        assert!(!state.operations[0].pinned);
        assert!(!state.is_help_open());

        // On an empty box `/` is the command menu and `?` is help, from the
        // list as from the box.
        state.clear_chat_input();
        state.focus = Focus::Work;
        type_keys(&mut state, "?");
        assert!(state.is_help_open());
        assert!(state.chat_input_is_empty());
        state.close_modal();
        state.focus = Focus::Work;
        type_keys(&mut state, "/");
        assert_eq!(state.focus, Focus::Chat);
        assert!(matches!(state.modal, ModalState::Navigator(_)));
    }

    /// The key the Windows console reports for a character typed with AltGr
    /// (SPEC R24.15.10).
    fn altgr(c: char) -> crossterm::event::KeyEvent {
        use crossterm::event::{KeyCode, KeyModifiers};
        key(KeyCode::Char(c), KeyModifiers::CONTROL | KeyModifiers::ALT)
    }

    /// A character typed with AltGr is typed, in the box and from the work
    /// list and the log pane (SPEC R24.15.10). The Windows console reports
    /// `@`, `{`, `[`, `\` and `€` of a Nordic or German layout as Ctrl+Alt
    /// with the character. Read as a chord they were typed nowhere, the box
    /// included. Where AltGr is not reported that way, the same key is a
    /// chord and types nothing.
    #[test]
    fn a_character_typed_with_altgr_is_typed() {
        use crate::state::Focus;
        // The `@` is not where a word starts: there it names a file (SPEC
        // R24.17.2, the test below).
        const TEXT: &str = "{@[]}\\|~€";
        for focus in [Focus::Chat, Focus::Work, Focus::Log] {
            let mut state = AppState::new("http://localhost:3000", "HTTP", true);
            state.log_window_open = true;
            for c in TEXT.chars() {
                state.focus = focus;
                super::handle_key(altgr(c), &mut state);
            }
            if crate::keymap::ALTGR_IS_CTRL_ALT {
                assert_eq!(state.chat_input_text(), TEXT, "typed from {focus:?}");
                assert_eq!(state.focus, Focus::Chat, "the keyboard is in the box");
            } else {
                assert!(state.chat_input_is_empty(), "a chord types nothing");
                assert_eq!(state.focus, focus);
            }
            assert!(!state.should_quit && state.quit_armed_at.is_none());
        }
    }

    /// An `@` typed with AltGr where a word starts names a file, as one typed
    /// with Shift does (SPEC R24.17.2, R24.15.10): on a Nordic or German
    /// layout AltGr is the only way to type it. What follows goes to the
    /// picker, not the box.
    #[test]
    fn an_at_typed_with_altgr_opens_the_file_picker() {
        use crate::state::ModalState;
        let root = tempfile::tempdir().unwrap();
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.workspace = root.path().display().to_string();
        super::handle_key(altgr('@'), &mut state);
        if crate::keymap::ALTGR_IS_CTRL_ALT {
            assert!(matches!(state.modal, ModalState::Mention(_)));
            super::handle_key(altgr('{'), &mut state);
            match &state.modal {
                ModalState::Mention(picker) => assert_eq!(picker.query(), "{"),
                other => panic!("the picker stays open, got {other:?}"),
            }
        } else {
            assert!(
                matches!(state.modal, ModalState::None),
                "a chord opens nothing"
            );
        }
        assert!(state.chat_input_is_empty(), "the box is not touched");
    }

    /// The commands and a picker's filter are typed in as the box is (SPEC
    /// R24.15.10): `\` is AltGr on a German layout and is in every Windows
    /// path. A character the picker does not take is never typed into the
    /// box behind it.
    #[test]
    fn a_character_typed_with_altgr_is_typed_into_the_commands_and_a_picker() {
        use crate::state::{ModalState, PickerState};
        let on = crate::keymap::ALTGR_IS_CTRL_ALT;

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        type_keys(&mut state, "/");
        super::handle_key(altgr('\\'), &mut state);
        assert_eq!(
            state.navigator().map(|nav| nav.input.as_str()),
            Some(if on { "\\" } else { "" })
        );

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.modal = ModalState::ProviderPicker(PickerState::new(
            "Select provider",
            vec!["me@host".to_string()],
        ));
        super::handle_key(altgr('@'), &mut state);
        assert_eq!(
            state.provider_picker().map(|p| p.filter.as_str()),
            Some(if on { "@" } else { "" })
        );
        assert!(
            state.chat_input_is_empty(),
            "nothing is typed behind the picker"
        );
    }

    /// A question is answered by a key pressed alone (SPEC R24.10,
    /// R24.15.10). The console reports AltGr with a key the layout gives no
    /// character as that key's letter, so AltGr+Y must not be a yes.
    #[test]
    fn a_character_typed_with_altgr_answers_no_question() {
        use crate::state::{ApprovalGate, Focus};
        for focus in [Focus::Chat, Focus::Work] {
            for c in ['y', 'a', 'n'] {
                let mut state = AppState::new("http://localhost:3000", "HTTP", true);
                state.focus = focus;
                state.request_approval(
                    ApprovalGate::new("op_1", "write_file", "write a file"),
                    None,
                );
                state.approval.as_mut().unwrap().shown_at =
                    std::time::Instant::now() - crate::state::GRANT_ARMING_DELAY * 2;

                super::handle_key(altgr(c), &mut state);
                assert!(
                    state.approval.is_some(),
                    "AltGr {c:?} from {focus:?} answered the question"
                );
            }
        }
    }

    /// Ctrl-C and Ctrl-T are chords with the rule in place: they type
    /// nothing and do what they did.
    #[test]
    fn ctrl_chords_are_not_text() {
        use crate::state::Focus;
        use crossterm::event::{KeyCode, KeyModifiers};
        for focus in [Focus::Chat, Focus::Work, Focus::Log] {
            let mut state = AppState::new("http://localhost:3000", "HTTP", true);
            state.log_window_open = true;
            state.focus = focus;
            super::handle_key(key(KeyCode::Char('c'), KeyModifiers::CONTROL), &mut state);
            assert!(state.chat_input_is_empty(), "{focus:?}");
            assert!(
                state.should_quit || state.quit_armed_at.is_some(),
                "Ctrl-C quits from {focus:?}"
            );
        }

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        super::handle_key(key(KeyCode::Char('t'), KeyModifiers::CONTROL), &mut state);
        assert_eq!(state.chat_input_text(), "/run ");
        assert!(state.navigator().is_some());
    }

    /// One tap is one key (SPEC R24.15.6). A Windows terminal reports the key
    /// coming up as well as going down; taken as a second press, every letter
    /// was typed twice and one `a` on a tool approval saved always-allow.
    #[test]
    fn a_key_coming_up_is_not_a_second_press() {
        use crate::state::ApprovalGate;
        use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
        let event = |c: char, kind| {
            let mut event = KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
            event.kind = kind;
            event
        };
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        super::handle_key(event('x', KeyEventKind::Press), &mut state);
        super::handle_key(event('x', KeyEventKind::Release), &mut state);
        assert_eq!(state.chat_input_text(), "x", "one tap, one letter");
        // Held down, it repeats, and each repeat is a key.
        super::handle_key(event('x', KeyEventKind::Repeat), &mut state);
        assert_eq!(state.chat_input_text(), "xx");

        state.clear_chat_input();
        state.request_approval(
            ApprovalGate::new("op_1", "write_file", "write a file"),
            None,
        );
        state.approval.as_mut().unwrap().shown_at =
            std::time::Instant::now() - crate::state::GRANT_ARMING_DELAY * 2;
        super::handle_key(event('a', KeyEventKind::Press), &mut state);
        super::handle_key(event('a', KeyEventKind::Release), &mut state);
        let gate = state
            .approval
            .as_ref()
            .expect("one tap of `a` saves nothing");
        assert!(gate.confirm_always, "and the offer it made still stands");
    }

    /// The log pane's keys (`w` `l` `/`) have commands that work from the box
    /// (SPEC R24.15.9), each saying what it did.
    #[test]
    fn the_log_panes_keys_have_commands_that_work_from_the_box() {
        use crate::state::{Focus, LogEntry, LogLevel};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        for message in ["build started", "ERROR: no such file", "build finished"] {
            state.push_log(LogEntry {
                timestamp: ahma_common::timestamp::local_now(),
                level: LogLevel::Info,
                message: message.to_string(),
            });
        }
        let run = |state: &mut AppState, cmd: &str| super::submit_text(state, cmd.to_string());
        let hint = |state: &AppState| {
            state
                .footer_hint
                .as_ref()
                .map(|(text, _)| text.clone())
                .unwrap_or_default()
        };
        assert_eq!(state.focus, Focus::Chat);
        assert!(!state.log_window_open);
        let all = state.filtered_log().len();

        // w
        let wrapped = state.log_wrap_enabled;
        run(&mut state, "/log wrap");
        assert_eq!(state.log_wrap_enabled, !wrapped);
        assert!(hint(&state).contains("wrap") || hint(&state).contains("cut"));
        let first = hint(&state);
        run(&mut state, "/log wrap");
        assert_eq!(state.log_wrap_enabled, wrapped);
        assert_ne!(hint(&state), first, "it says which way it went");

        // l
        assert!(state.log_files_selected().is_none());
        run(&mut state, "/log files");
        assert!(state.log_files_selected().is_some(), "the list is open");
        state.close_modal();

        // /
        run(&mut state, "/log filter  No Such ");
        assert_eq!(state.log_filter, "No Such");
        assert!(state.log_window_open, "a filter is shown at work");
        assert_eq!(state.filtered_log().len(), 1, "whatever its case");
        assert!(hint(&state).contains("No Such"), "{}", hint(&state));
        run(&mut state, "/log filter");
        assert!(state.log_filter.is_empty());
        assert_eq!(state.filtered_log().len(), all);
        assert!(hint(&state).contains("every line"), "{}", hint(&state));

        // The keyboard never left the box, and `/log` itself is unchanged.
        assert_eq!(state.focus, Focus::Chat);
        run(&mut state, "/log");
        assert_eq!(state.focus, Focus::Log);
    }

    /// What a work-list key does, a command does (SPEC R24.15.7). The keys
    /// need the keyboard in the list, the box is where it starts, and from
    /// the box `f`, `c`, `p` and `a` are letters.
    #[test]
    fn the_work_lists_keys_have_commands_that_work_from_the_box() {
        use crate::state::{ChatEntry, Focus, OpStatus, Operation};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        assert_eq!(state.focus, Focus::Chat);
        let op = |id: &str, status| Operation::new(id, "run_terminal_command", status);
        state.operations.push(op("op_1", OpStatus::Running));
        state.operations.push(op("op_2", OpStatus::Succeeded));
        let mut denied = op("op_3", OpStatus::Denied);
        denied.denial = Some((
            "/opt/cache".to_string(),
            ahma_common::config::ScopeAccess::Rw,
        ));
        state.operations.push(denied);

        let run = |state: &mut AppState, cmd: &str| super::submit_text(state, cmd.to_string());
        let hint = |state: &AppState| {
            state
                .footer_hint
                .as_ref()
                .map(|(text, _)| text.clone())
                .unwrap_or_default()
        };
        let said = |state: &AppState| {
            state
                .chat
                .entries()
                .iter()
                .rev()
                .find_map(|e| match e {
                    ChatEntry::Assistant { content, .. } => Some(content.clone()),
                    _ => None,
                })
                .unwrap_or_default()
        };
        let logged =
            |state: &AppState, what: &str| state.log.iter().any(|l| l.message.contains(what));

        // f
        run(&mut state, "/projects");
        assert!(state.show_all_projects);
        assert!(hint(&state).contains("every project"), "{}", hint(&state));
        run(&mut state, "/projects here");
        assert!(!state.show_all_projects);
        assert!(hint(&state).contains("this project"), "{}", hint(&state));
        run(&mut state, "/projects all");
        run(&mut state, "/projects all");
        assert!(state.show_all_projects, "naming one is not a toggle");
        run(&mut state, "/projects everything");
        assert!(
            said(&state).contains("/projects [all|here]"),
            "{}",
            said(&state)
        );

        // p
        run(&mut state, "/pin op_1");
        assert!(state.operations[0].pinned);
        assert!(hint(&state).contains("Pinned"), "{}", hint(&state));
        run(&mut state, "/pin op_1");
        assert!(!state.operations[0].pinned);
        run(&mut state, "/pin nope");
        assert!(
            said(&state).contains("`nope` not found"),
            "{}",
            said(&state)
        );

        // c
        run(&mut state, "/cancel op_1");
        assert!(logged(&state, "Cancel requested: op_1"));
        run(&mut state, "/cancel op_2");
        assert!(!logged(&state, "Cancel requested: op_2"));
        assert!(
            said(&state).contains("`op_2` is not running"),
            "{}",
            said(&state)
        );

        // a
        run(&mut state, "/access op_1");
        assert!(
            said(&state).contains("`op_1` was not denied"),
            "{}",
            said(&state)
        );
        run(&mut state, "/access op_3");
        assert!(logged(&state, "Asking again for"));
        assert!(logged(&state, "/opt/cache"));

        // None of it moved the keyboard, and nothing was typed as a message.
        assert_eq!(state.focus, Focus::Chat);
        assert!(state.chat_input_is_empty());
    }

    /// The first screen is somewhere to type (SPEC R24.15.1). It used to be a
    /// list in which every letter was a command: `q` quit, `i` opened chat,
    /// and nothing on screen said where a message would go.
    #[test]
    fn the_keyboard_starts_in_the_message_box() {
        use crate::state::Focus;
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        assert_eq!(state.focus, Focus::Chat);

        type_keys(&mut state, "quit if j fails");
        assert_eq!(state.chat_input_text(), "quit if j fails");
        assert!(!state.should_quit, "q is a letter here");
        assert!(!state.chat_open, "and typing opens nothing");
        assert_eq!(state.focus, Focus::Chat);
    }

    /// What is sent is shown (SPEC R24.15.2): the conversation opens for the
    /// message and its answer, and the keyboard stays where it was.
    #[test]
    fn sending_from_the_box_shows_the_conversation() {
        use crate::state::Focus;
        use crossterm::event::KeyCode;
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        type_keys(&mut state, "hello");
        tap(&mut state, KeyCode::Enter);

        assert!(state.chat_open);
        assert!(!state.chat.is_empty(), "something was said back");
        assert!(state.chat_input_is_empty());
        assert_eq!(state.focus, Focus::Chat);
    }

    /// A command run from the first screen wrote its answer to a pane that
    /// was not on screen: `/mcp list` appeared to do nothing.
    #[test]
    fn a_commands_answer_is_never_written_to_a_hidden_conversation() {
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        super::dispatch_nav_command("/mcp list", &mut state);
        assert!(!state.chat.is_empty());
        assert!(state.chat_open);

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        super::dispatch_nav_command("/no-such-command", &mut state);
        assert!(state.chat_open, "being told it is unknown is an answer");

        // A command that says nothing opens nothing.
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        super::dispatch_nav_command("/tasks", &mut state);
        assert!(state.chat.is_empty());
        assert!(!state.chat_open);
    }

    /// Closing the conversation hides the transcript, not the box, and does
    /// not take the keyboard out of it (SPEC R24.15.3).
    #[test]
    fn closing_the_conversation_leaves_the_keyboard_in_the_box() {
        use crate::state::Focus;
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.chat_open = true;
        super::dispatch_nav_command("/chat", &mut state);
        assert!(!state.chat_open);
        assert_eq!(state.focus, Focus::Chat);

        // With the keyboard in the work list, showing the conversation goes
        // to the box; hiding it again stays where the keyboard is.
        state.focus = Focus::Work;
        super::toggle_chat_pane(&mut state);
        assert!(state.chat_open);
        assert_eq!(state.focus, Focus::Chat);
        state.focus = Focus::Work;
        super::toggle_chat_pane(&mut state);
        assert!(!state.chat_open);
        assert_eq!(state.focus, Focus::Work);
    }

    /// Esc and Tab go between the box and the work list whether or not a
    /// conversation is open, and a letter is a letter in both (SPEC R24.15.3,
    /// R24.15.8).
    #[test]
    fn esc_and_tab_move_between_the_box_and_the_work_list() {
        use crate::state::Focus;
        use crossterm::event::KeyCode;
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        assert!(!state.chat_open);

        tap(&mut state, KeyCode::Esc);
        assert_eq!(state.focus, Focus::Work);
        assert!(state.chat_input_is_empty());

        tap(&mut state, KeyCode::Esc);
        assert_eq!(state.focus, Focus::Chat, "Esc comes back");
        tap(&mut state, KeyCode::Tab);
        assert_eq!(state.focus, Focus::Work);
        tap(&mut state, KeyCode::Tab);
        assert_eq!(state.focus, Focus::Chat, "and so does Tab");

        type_keys(&mut state, "f");
        assert_eq!(state.chat_input_text(), "f", "in the box it is a letter");
    }

    /// The startup auto-open (SPEC R24.2) shows the live work. It took the
    /// keyboard with it, so what a human typed next was read as commands.
    #[test]
    fn the_startup_auto_open_leaves_the_keyboard_in_the_box() {
        use crate::state::{Focus, OpStatus, Operation};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.active_instances = vec![
            serde_json::from_value(serde_json::json!({
                "id": "a", "pid": 7, "mode": "stdio", "scope": "/work/proj",
                "label": "ahma", "client": "claude-code", "session_id": "sess-a",
            }))
            .expect("an instance as the hub sends it"),
        ];
        let mut running = Operation::new("op-1", "run_terminal_command", OpStatus::Running);
        running.instance_id = Some("a".into());
        state.operations = vec![running];
        state.show_all_projects = true;

        super::maybe_auto_open_task_view(&mut state);
        assert_eq!(
            state.open_section.as_deref(),
            Some("a"),
            "the work is shown"
        );
        assert_eq!(state.focus, Focus::Chat);
    }

    /// The box's title offers Enter to connect a model when there is none.
    /// Enter on an empty box did nothing.
    #[test]
    fn enter_on_an_empty_box_with_no_model_starts_the_setup_it_offers() {
        use crate::state::ModalState;
        use crossterm::event::KeyCode;
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.llm_selection = None;
        tap(&mut state, KeyCode::Enter);
        assert!(matches!(state.modal, ModalState::LlmSetupProvider(_)));
        assert!(state.chat.is_empty(), "nothing was sent");

        // With a model there is nothing to offer: an empty Enter is nothing.
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.llm_selection = Some(crate::state::LlmSelection::named("p", "m"));
        tap(&mut state, KeyCode::Enter);
        assert!(matches!(state.modal, ModalState::None));
        assert!(state.chat.is_empty());
    }

    /// The work view is always on screen, so `/tasks` focuses it, and `/chat`
    /// shows or hides the conversation (SPEC R24.9, R24.15.3).
    #[test]
    fn chat_is_the_toggle_and_tasks_focuses_the_work_view() {
        use crate::state::{AppState, Focus};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        assert_eq!(state.focus, Focus::Chat, "the keyboard starts in the box");
        assert!(!state.chat_open, "with no conversation to show yet");

        assert!(super::handle_basic_nav_command("/chat", &mut state));
        assert!(state.chat_open);
        assert_eq!(state.focus, Focus::Chat);

        assert!(super::handle_basic_nav_command("/tasks", &mut state));
        assert_eq!(state.focus, Focus::Work, "/tasks focuses the work view");
        assert!(state.chat_open, "without closing chat");

        assert!(super::handle_basic_nav_command("/chat", &mut state));
        assert!(!state.chat_open);
        assert_eq!(state.focus, Focus::Work, "hiding it moves nothing");
    }

    /// Startup notices reach the screen: everything into the log pane, and
    /// warnings additionally into the chat transcript — the pane that is
    /// actually open by default. Previously these were `tracing::warn!` into a
    /// log file the user was never told about.
    #[test]
    fn startup_notices_surface_in_log_and_chat() {
        use crate::startup_notices::{Level, TEST_GUARD, drain, push};
        use crate::state::AppState;

        let _guard = TEST_GUARD.lock();
        let _ = drain();
        push(Level::Info, "quietly reused the running server");
        push(Level::Warn, "Restarted the running ahma server");

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        super::drain_startup_notices(&mut state);

        assert_eq!(state.log.len(), 2, "both notices reach the log pane");
        let chat: String = format!("{:?}", state.chat.entries());
        assert!(
            chat.contains("Restarted the running ahma server"),
            "a warning must also be visible in chat: {chat}"
        );
        assert!(
            !chat.contains("quietly reused"),
            "info-level notices stay in the log pane"
        );
    }

    /// `/scope` toggles the sandbox-scope window without stealing focus — it is
    /// informational (SPEC R5.4(b): the persistent TUI scope panel).
    #[test]
    fn scope_command_toggles_scope_window() {
        use crate::state::{AppState, Focus};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        assert!(super::handle_basic_nav_command("/scope", &mut state));
        assert!(state.scope_window_open);
        assert_eq!(
            state.focus,
            Focus::Chat,
            "focus stays where it was: in the message box, where it starts"
        );
        assert!(super::handle_basic_nav_command("/scope", &mut state));
        assert!(!state.scope_window_open);
    }

    /// A `sandbox/failed` event keeps its reason on state (for the /scope
    /// window) and pushes an actionable error into the log pane; the next
    /// successful configuration clears it.
    #[test]
    fn sandbox_failed_reason_is_kept_until_configured() {
        use crate::mcp_source::SourceEvent;
        use crate::state::AppState;
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        super::handle_source_event(
            SourceEvent::SandboxFailed {
                error: "no usable roots".into(),
            },
            &mut state,
        );
        assert_eq!(state.sandbox_status, crate::state::SandboxAuthority::Failed);
        assert_eq!(
            state.sandbox_failed_reason.as_deref(),
            Some("no usable roots")
        );
        assert!(
            state
                .log
                .iter()
                .any(|e| e.message.contains("no usable roots")),
            "failure reason must reach the log pane"
        );
        super::handle_source_event(
            SourceEvent::SandboxScope {
                scope: crate::state::SandboxScopeInfo {
                    write: vec!["/w".into()],
                    ..Default::default()
                },
            },
            &mut state,
        );
        assert!(state.sandbox_failed_reason.is_none());
        assert_eq!(state.locked_scope_root(), Some("/w"));
    }

    /// Clicking a log row opens that line full-screen, wrapped, so a line wider
    /// than the pane can actually be read. The click also focuses the log pane,
    /// so Esc returns the user to what they were reading.
    #[tokio::test]
    async fn log_row_click_opens_the_line_overlay() {
        use crate::state::{AppState, ClickTarget, Focus, ModalState};
        use ratatui::layout::Rect;
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.focus = Focus::Chat;

        let text = "pid=79950 role=bridge INFO serve_inner: a very long message";
        state.click_targets.borrow_mut().push((
            ClickTarget::OpenLogLine(text.into()),
            Rect::new(0, 4, 60, 1),
        ));

        super::handle_mouse_click(10, 4, &mut state);
        match &state.modal {
            ModalState::LogLineDetail(d) => {
                assert_eq!(d.text, text);
                assert_eq!(d.scroll, 0);
            }
            other => panic!("expected the log-line overlay, got {other:?}"),
        }
        assert_eq!(state.focus, Focus::Log);
    }

    /// Clicking a registered `SectionHeader` target dispatches all the way
    /// through to `toggle_section`, the same accordion open/close a keyboard
    /// `Enter`/`Space` on the header performs. This is the end-to-end
    /// coverage `clicking_a_header_is_a_registered_target` (ui/work.rs) was
    /// missing: that test only checks the target is *registered*, not that a
    /// simulated click actually opens the section.
    #[tokio::test]
    async fn clicking_a_section_header_opens_it() {
        use crate::state::{AppState, ClickTarget, Focus, LlmSelection};
        use ratatui::layout::Rect;
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.focus = Focus::Log;
        state.llm_selection = Some(LlmSelection::named("Ollama", "qwen2.5-coder:32b"));

        state.click_targets.borrow_mut().push((
            ClickTarget::SectionHeader("i1".into()),
            Rect::new(0, 2, 60, 1),
        ));

        assert_eq!(state.open_section, None);
        super::handle_mouse_click(10, 2, &mut state);
        assert_eq!(state.open_section.as_deref(), Some("i1"));
        assert_eq!(state.focus, Focus::Chat);

        // Clicking the same (now open) header again closes it.
        super::handle_mouse_click(10, 2, &mut state);
        assert_eq!(state.open_section, None);
        assert_eq!(state.focus, Focus::Work);
    }

    /// The overlay scroll keys drive whichever overlay is open — the log-line
    /// one shares `detail_max_scroll` with the operation overlay.
    #[tokio::test]
    async fn log_line_overlay_scrolls_and_clamps() {
        use crate::keymap::Action;
        use crate::state::{AppState, ModalState};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.open_log_line_detail("a long line".into());
        state.detail_max_scroll.set(3);

        let scroll = |s: &crate::state::AppState| match &s.modal {
            ModalState::LogLineDetail(d) => d.scroll,
            other => panic!("expected the log-line overlay, got {other:?}"),
        };

        super::scroll_detail_overlay(&Action::Down, &mut state);
        assert_eq!(scroll(&state), 1);
        super::scroll_detail_overlay(&Action::Bottom, &mut state);
        assert_eq!(scroll(&state), 3);
        super::scroll_detail_overlay(&Action::Down, &mut state);
        assert_eq!(scroll(&state), 3, "must clamp at the last row");
        super::scroll_detail_overlay(&Action::Top, &mut state);
        assert_eq!(scroll(&state), 0);
        super::scroll_detail_overlay(&Action::Up, &mut state);
        assert_eq!(scroll(&state), 0, "must clamp at the first row");
    }

    /// Clicking a card's body drills into the operation detail overlay;
    /// the `[+]` marker zone still toggles collapse; the `[x]` zone closes.
    #[tokio::test]
    async fn card_click_zones_route_detail_toggle_and_close() {
        use crate::state::{AppState, ModalState, OpStatus, Operation};
        use ratatui::layout::Rect;
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);

        let mut op = Operation::new("op_9", "run_terminal_command", OpStatus::Running);
        op.title = Some("cargo build".into());
        state.operations.push(op);
        super::sync_operations_to_windows(&mut state);
        let win_id = state.windows[0].id;

        // Simulate the drawn frame: card occupies a 40x3 rect at origin.
        let rect = Rect::new(0, 0, 40, 3);
        state.window_rects.borrow_mut().push((win_id, rect));

        // Body click (below the title row) → detail overlay.
        assert!(super::handle_window_rect_click(20, 1, &mut state));
        match &state.modal {
            ModalState::OperationDetail(d) => assert_eq!(d.op_id, "op_9"),
            other => panic!("expected detail overlay, got {other:?}"),
        }
        state.modal = ModalState::None;

        // Collapse-marker click (title row, far left) → toggle, no overlay.
        let was_collapsed = state.windows[0].collapsed;
        assert!(super::handle_window_rect_click(2, 0, &mut state));
        assert_eq!(state.windows[0].collapsed, !was_collapsed);
        assert!(matches!(state.modal, ModalState::None));

        // Close-cell click (title row, far right) → hidden.
        assert!(super::handle_window_rect_click(38, 0, &mut state));
        assert!(!state.windows[0].visible);
    }

    /// The chat card must show the server-computed title and the real command
    /// (SPEC R24.7), not the raw tool name — and refresh them when identity
    /// arrives on a later upsert than the one that materialised the window.
    #[tokio::test]
    async fn window_cards_carry_op_title_and_command() {
        use crate::state::{AppState, OpStatus, Operation};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);

        let mut op = Operation::new("op_1", "run_terminal_command", OpStatus::Running);
        op.instance_label = Some("antigravity-client".into());
        state.operations.push(op);
        super::sync_operations_to_windows(&mut state);

        // No title yet, single instance → tool-name fallback, no instance suffix.
        assert_eq!(state.windows[0].label, "run_terminal_command");
        assert_eq!(state.windows[0].command, "run_terminal_command");

        // Title + command arrive later (e.g. post-reconnect snapshot).
        state.operations[0].title = Some("cargo nextest run".into());
        state.operations[0].command = Some("cargo nextest run --workspace".into());
        state.operations[0].status = OpStatus::Succeeded;
        state.operations[0].duration_ms = Some(2140);
        super::sync_operations_to_windows(&mut state);

        assert_eq!(state.windows[0].label, "cargo nextest run");
        assert_eq!(state.windows[0].command, "cargo nextest run --workspace");
        assert_eq!(state.windows[0].duration_ms, Some(2140));
        assert_eq!(
            state.windows[0].status,
            crate::state::WindowStatus::Finished
        );
    }

    /// With operations from several instances, each card names its instance.
    #[tokio::test]
    async fn window_label_names_instance_only_when_multiple() {
        use crate::state::{AppState, OpStatus, Operation};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);

        let mut a = Operation::new("op_a", "run_terminal_command", OpStatus::Running);
        a.title = Some("cargo build".into());
        a.instance_label = Some("cursor".into());
        let mut b = Operation::new("op_b", "run_terminal_command", OpStatus::Running);
        b.title = Some("git status".into());
        b.instance_label = Some("claude-code".into());
        state.operations.push(a);
        state.operations.push(b);
        super::sync_operations_to_windows(&mut state);

        assert_eq!(state.windows[0].label, "cargo build (cursor)");
        assert_eq!(state.windows[1].label, "git status (claude-code)");
    }

    /// With a wire command the start line is a bare timestamp — the `$` header
    /// already shows the command, so repeating it is noise.
    #[test]
    fn friendly_start_is_timestamp_only_when_command_known() {
        use crate::state::{OpStatus, Operation};
        let mut op = Operation::new("op_1", "run_terminal_command", OpStatus::Running);
        op.command = Some("cargo build".into());
        assert!(super::format_friendly_start(&op).starts_with("Started at "));

        op.command = None;
        op.title = Some("cargo build".into());
        op.started_time = jiff::civil::date(2026, 11, 21)
            .at(9, 5, 7, 123_456_789)
            .to_zoned_datetime(jiff::tz::TimeZone::fixed(jiff::tz::offset(2)))
            .unwrap();
        assert_eq!(
            super::format_friendly_start(&op),
            "Starting cargo build at 09:05:07"
        );
    }

    #[test]
    fn test_activate_window_chat_with_saved_llm() {
        use crate::session_config::WindowLlmConfig;
        use crate::state::{AppState, Focus};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.set_window_llm(
            "claude-code",
            WindowLlmConfig {
                provider: "Ollama".to_string(),
                model: "qwen2.5-coder:32b".to_string(),
                provider_url: Some("http://localhost:11434".to_string()),
            },
        );

        super::activate_window_chat("claude-code", &mut state);

        assert_eq!(state.active_target_instance.as_deref(), Some("claude-code"));
        assert!(state.chat_open);
        assert_eq!(state.focus, Focus::Chat);
        let sel = state.llm_selection.as_ref().unwrap();
        assert_eq!(sel.persistable_provider(), "Ollama");
        assert_eq!(sel.model, "qwen2.5-coder:32b");
    }

    #[test]
    fn test_activate_window_chat_triggers_wizard_when_no_llm() {
        use crate::state::{AppState, ModalState};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.llm_selection = None;
        state.window_llms.clear();

        super::activate_window_chat("claude-code", &mut state);

        assert_eq!(state.active_target_instance.as_deref(), Some("claude-code"));
        assert!(matches!(state.modal, ModalState::LlmSetupProvider(_)));
    }

    /// A click on a window's header chats with that window; a second click,
    /// on the window already chatted with, closes it. The keyboard is in the
    /// box from the first frame (SPEC R24.15), so "the box has the keyboard"
    /// no longer means "this window is being chatted with": read that way,
    /// the first click on a section that opened by itself closed it.
    #[test]
    fn a_click_on_an_open_windows_header_chats_with_it_before_it_closes_it() {
        use crate::state::{AppState, Focus};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.llm_selection = Some(crate::state::LlmSelection::named("p", "m"));
        // Live work opened the section; nobody has chosen it.
        state.open_section = Some("win-a".to_string());
        state.focus = Focus::Chat;
        assert_eq!(state.active_target_instance, None);

        super::activate_window_chat("win-a", &mut state);
        assert_eq!(state.active_target_instance.as_deref(), Some("win-a"));
        assert_eq!(state.open_section.as_deref(), Some("win-a"));
        assert!(state.chat_open);
        assert_eq!(state.focus, Focus::Chat);

        // From the work list, Enter on that header goes back to the box.
        state.focus = Focus::Work;
        super::activate_window_chat("win-a", &mut state);
        assert_eq!(state.active_target_instance.as_deref(), Some("win-a"));
        assert_eq!(state.focus, Focus::Chat);

        // A second click closes it.
        super::activate_window_chat("win-a", &mut state);
        assert_eq!(state.active_target_instance, None);
        assert_eq!(state.open_section, None);
        assert!(!state.chat_open);
    }

    fn wizard_pick(state: &mut AppState, prefix: &str) {
        let crate::state::ModalState::LlmSetupProvider(mut picker) =
            std::mem::take(&mut state.modal)
        else {
            panic!("expected the provider step");
        };
        picker.select_prefix(prefix);
        super::submit_llm_setup_provider(picker, state);
    }

    /// Ollama end to end: the model list is the connection test, step 2 offers
    /// what the server actually has, and the saved URL carries `/v1` (without
    /// it every request 404'd).
    #[test]
    fn setup_wizard_connects_then_offers_the_servers_models() {
        use crate::state::{Focus, ModalState};
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.active_target_instance = Some("claude-code".to_string());
        state.llm_selection = None;

        super::start_llm_setup_wizard(&mut state);
        wizard_pick(&mut state, super::SETUP_OLLAMA);
        let pending = state.setup_pending.clone().expect("connecting");
        assert_eq!(pending.base_url, "http://localhost:11434/v1");

        super::handle_model_refreshed(
            pending.base_url.clone(),
            vec!["qwen2.5-coder:32b".into(), "llama3.3".into()],
            &mut state,
        );
        let ModalState::LlmSetupModel {
            mut picker,
            provider_name,
            base_url,
        } = std::mem::take(&mut state.modal)
        else {
            panic!("expected the model step");
        };
        assert_eq!(picker.items, vec!["qwen2.5-coder:32b", "llama3.3"]);
        picker.select_exact("qwen2.5-coder:32b");
        super::submit_llm_setup_model(picker, provider_name, base_url, &mut state);

        assert!(matches!(state.modal, ModalState::None));
        assert!(state.chat_open);
        assert_eq!(state.focus, Focus::Chat);
        let sel = state.llm_selection.as_ref().unwrap();
        assert_eq!(sel.persistable_provider(), "Ollama");
        assert_eq!(sel.model, "qwen2.5-coder:32b");
        assert_eq!(
            state.current_provider_url.as_deref(),
            Some("http://localhost:11434/v1")
        );
        let win_cfg = state.get_window_llm("claude-code").unwrap();
        assert_eq!(win_cfg.model, "qwen2.5-coder:32b");
    }

    /// A server that lists nothing is not silently "connected": the wizard
    /// says what to fix and saves nothing.
    #[test]
    fn setup_wizard_reports_an_unreachable_provider() {
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.llm_selection = None;
        super::start_llm_setup_wizard(&mut state);
        wizard_pick(&mut state, super::SETUP_OLLAMA);
        super::handle_model_refreshed("http://localhost:11434/v1".into(), vec![], &mut state);

        assert!(state.llm_selection.is_none(), "nothing chosen");
        assert!(state.setup_pending.is_none());
        assert!(state.chat.entries().iter().any(|e| matches!(
            e,
            crate::state::ChatEntry::Assistant { content, .. } if content.contains("ollama serve")
        )));
    }

    /// A cloud provider without its key in the environment stops with how to
    /// set it — and never asks for the key itself.
    #[test]
    fn setup_wizard_asks_for_the_key_in_the_environment() {
        // SAFETY: nextest runs each test in its own process (SPEC R-ISO.1).
        unsafe { std::env::remove_var("OPENAI_API_KEY") };
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        super::start_llm_setup_wizard(&mut state);
        wizard_pick(&mut state, super::SETUP_OPENAI);
        assert!(state.setup_pending.is_none());
        assert!(state.chat.entries().iter().any(|e| matches!(
            e,
            crate::state::ChatEntry::Assistant { content, .. } if content.contains("OPENAI_API_KEY")
        )));
    }

    /// The sentence about a missing key names the surface the person is on.
    /// The key is read from that process's environment, so in ahma's own
    /// window "restart `ahma tui`" named a program that was not running, and
    /// following it left the window without the key.
    #[test]
    fn a_missing_key_says_to_restart_the_surface_it_is_missing_from() {
        use ahma_common::hub::Surface;
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::remove_var("OPENAI_API_KEY") };
        for (surface, restart) in [
            (Surface::Tui, "restart `ahma tui` from that shell"),
            (Surface::Desktop, "restart `ahma desktop` from that shell"),
        ] {
            let mut state = AppState::new("http://localhost:3000", "HTTP", true);
            state.surface = surface;
            super::start_llm_setup_wizard(&mut state);
            wizard_pick(&mut state, super::SETUP_OPENAI);
            let said = last_notice(&state);
            assert!(said.contains(restart), "{surface:?}: {said}");
            assert!(said.contains("OPENAI_API_KEY"), "{said}");
            assert!(state.setup_pending.is_none(), "nothing is connecting");
        }
    }

    /// Step 2 of `/connect` says above its rows that choosing a model writes
    /// the provider to `~/.ahma/config.toml`, and says it only when it will:
    /// for a cloud provider whose address no entry there has yet. What it
    /// says is the `${VAR}` reference that is written, never the key. The
    /// file is read when the model list arrives, not each time a surface
    /// draws the step.
    #[test]
    fn connect_says_it_saves_a_provider_only_when_it_will() {
        use ahma_common::config::AhmaConfig;
        const URL: &str = "https://api.anthropic.com/v1";
        const KEY: &str = "not-a-real-key-0123";

        let home = tempfile::tempdir().unwrap();
        let _home = crate::HOME_SEAM_GUARD.lock();
        // SAFETY: nextest runs this test in its own process; set before any read.
        unsafe {
            std::env::set_var("AHMA_TEST_HOME", home.path());
            std::env::set_var("ANTHROPIC_API_KEY", KEY);
        }
        // The wizard at step 2, as a model list arriving leaves it.
        let at_step_two = || {
            let mut state = AppState::new("http://localhost:3000", "HTTP", true);
            super::start_llm_setup_wizard(&mut state);
            assert!(super::picker_note(&state).is_some(), "step 1 has its line");
            wizard_pick(&mut state, super::SETUP_ANTHROPIC);
            let pending = state.setup_pending.clone().expect("connecting");
            assert_eq!(pending.base_url, URL);
            assert_eq!(super::picker_note(&state), None, "nothing is open");
            super::handle_model_refreshed(pending.base_url, vec!["claude-test".into()], &mut state);
            state
        };

        let mut state = at_step_two();
        assert_eq!(
            super::picker_note(&state).as_deref(),
            Some(
                "Choosing a model saves Anthropic to ~/.ahma/config.toml as the provider \
                 \"anthropic\". Its key is written there as ${ANTHROPIC_API_KEY}, never the \
                 key itself."
            )
        );
        assert_eq!(super::choose_in_picker(&mut state, "claude-test"), Ok(()));
        let saved = AhmaConfig::load();
        let entry = saved.provider_for_base_url(URL).expect("registered");
        assert_eq!(entry.name, "anthropic");
        assert_eq!(entry.default_model, "claude-test");
        assert_eq!(entry.api_key.as_deref(), Some("${ANTHROPIC_API_KEY}"));
        let file = home.path().join(".ahma").join("config.toml");
        assert!(
            !std::fs::read_to_string(&file).unwrap().contains(KEY),
            "the key itself is never written"
        );
        assert!(!format!("{:?}", state.chat.entries()).contains(KEY));

        // Registered already: step 2 says nothing about saving, and saves nothing.
        let mut state = at_step_two();
        assert_eq!(super::picker_note(&state), None);
        assert_eq!(super::choose_in_picker(&mut state, "claude-test"), Ok(()));
        assert_eq!(
            AhmaConfig::load()
                .providers
                .iter()
                .filter(|p| p.base_url == URL)
                .count(),
            1,
            "not registered twice"
        );
        assert!(
            !format!("{:?}", state.chat.entries()).contains("Could not register"),
            "and no second write was tried"
        );

        // SAFETY: as above.
        unsafe {
            std::env::remove_var("ANTHROPIC_API_KEY");
            std::env::remove_var("AHMA_TEST_HOME");
        }
    }

    /// Closing `/connect` forgets the provider it was connecting, in the
    /// terminal as on a page (`controller::Intent::CloseDialog`): one rule
    /// for every surface.
    #[test]
    fn esc_on_the_connect_wizard_forgets_the_provider_it_was_connecting() {
        use crate::state::ModalState;
        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        super::start_llm_setup_wizard(&mut state);
        wizard_pick(&mut state, super::SETUP_OLLAMA);
        let pending = state.setup_pending.clone().expect("connecting");
        super::handle_model_refreshed(pending.base_url, vec!["llama3.3".into()], &mut state);
        assert!(matches!(state.modal, ModalState::LlmSetupModel { .. }));
        assert!(state.setup_pending.is_some());

        assert!(super::handle_picker_action(
            &crate::keymap::Action::NavEsc,
            &mut state
        ));
        assert!(matches!(state.modal, ModalState::None));
        assert!(state.setup_pending.is_none());
        assert!(state.llm_selection.is_none(), "and nothing was chosen");
    }

    /// Only clients that declared MCP sampling are offered as a provider; the
    /// old list invented one for every window, so the wizard never ran.
    #[test]
    fn sampling_is_offered_only_for_clients_that_declare_it() {
        let inst = |sampling: bool| ahma_common::hub::InstanceInfo {
            id: "i".into(),
            mode: "stdio".into(),
            label: "ahma".into(),
            client: Some("vscode".into()),
            sampling,
            ..Default::default()
        };
        assert!(super::virtual_provider_for_instance(&inst(false)).is_none());
        let p = super::virtual_provider_for_instance(&inst(true)).expect("declared sampling");
        assert_eq!(p.name, "vscode (its own model)");
        assert!(
            !p.models
                .iter()
                .any(|m| m.contains("Claude") || m.contains("GPT"))
        );
    }

    #[test]
    fn test_esc_in_empty_chat_input_unfocuses_to_work() {
        use crate::state::{AppState, Focus};
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let mut state = AppState::new("http://localhost:3000", "HTTP", true);
        state.chat_open = true;
        state.focus = Focus::Chat;
        state.clear_chat_input();

        let key = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        let handled = super::handle_chat_input_key(key, &mut state);
        assert!(handled);
        assert_eq!(state.focus, Focus::Work);
    }

    /// SPEC R-SK8: `/name [args]` invokes a discovered Agent Skill — the pane
    /// shows the typed command while the LLM payload carries the SKILL.md body.
    mod skills {
        use crate::state::{AppState, ChatEntry};

        /// Workspace with one skill; LLM configured so invocation proceeds.
        fn skill_state(tmp: &tempfile::TempDir) -> AppState {
            let dir = tmp.path().join(".agents").join("skills").join("tui-test");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("SKILL.md"),
                "---\nname: tui-test\ndescription: Exercise the TUI skill runner.\n---\nAlways answer in haiku.\n",
            )
            .unwrap();

            let mut state = AppState::new("http://localhost:3000", "HTTP", true);
            state.workspace = tmp.path().to_string_lossy().into_owned();
            state.llm_selection = Some(crate::state::LlmSelection::named("ollama", "test-model"));
            state.current_provider_url = Some("http://localhost:11434/v1".to_string());
            state
        }

        /// What a surface lists is what the session last read from disk
        /// (SPEC R-GUI.13): at `/skills`, and when the navigator opens.
        #[test]
        fn the_sessions_skill_list_is_refreshed_when_it_lists_them() {
            let tmp = tempfile::tempdir().unwrap();
            let mut state = skill_state(&tmp);
            assert!(state.agent_skills.is_empty(), "nothing read yet");

            // Skills in the home's own roots are found too, so the list is
            // asked about the two this test wrote and nothing else.
            let has =
                |state: &AppState, name: &str| state.agent_skills.iter().any(|s| s.name == name);
            super::super::refresh_agent_skills(&mut state);
            assert!(has(&state, "tui-test"));
            let found = state
                .agent_skills
                .iter()
                .find(|s| s.name == "tui-test")
                .expect("listed");
            assert_eq!(found.description, "Exercise the TUI skill runner.");

            // A skill added since is listed after `/skills`.
            let dir = tmp
                .path()
                .join(".agents")
                .join("skills")
                .join("second-skill");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("SKILL.md"),
                "---\nname: second-skill\ndescription: Another.\n---\nBody.\n",
            )
            .unwrap();
            assert!(!has(&state, "second-skill"), "not before it is asked for");
            super::super::submit_text(&mut state, "/skills".to_string());
            assert!(has(&state, "second-skill") && has(&state, "tui-test"));
        }

        #[test]
        fn slash_name_invokes_skill_with_payload() {
            let tmp = tempfile::tempdir().unwrap();
            let mut state = skill_state(&tmp);

            let handled =
                super::super::handle_skills_nav_command("/tui-test write a poem", &mut state);
            assert!(handled);

            let entries = state.chat.entries();
            let user = entries
                .iter()
                .find_map(|e| match e {
                    ChatEntry::User { text, payload, .. } => Some((text.clone(), payload.clone())),
                    _ => None,
                })
                .expect("skill invocation must push a User entry");
            assert_eq!(
                user.0, "/tui-test write a poem",
                "pane shows the typed command"
            );
            let payload = user.1.expect("skill invocation must carry an LLM payload");
            assert!(payload.contains("Always answer in haiku."), "{payload}");
            assert!(payload.contains("write a poem"), "{payload}");
            assert!(
                matches!(
                    entries.back(),
                    Some(ChatEntry::Assistant {
                        streaming: true,
                        ..
                    })
                ),
                "a streaming assistant entry must be open"
            );
        }

        #[test]
        fn explicit_skill_form_and_missing_skill_report() {
            let tmp = tempfile::tempdir().unwrap();
            let mut state = skill_state(&tmp);

            assert!(super::super::handle_skills_nav_command(
                "/skill tui-test",
                &mut state
            ));
            let has_payload = state.chat.entries().iter().any(|e| {
                matches!(
                    e,
                    ChatEntry::User {
                        payload: Some(_),
                        ..
                    }
                )
            });
            assert!(has_payload, "/skill <name> must invoke like /<name>");

            assert!(super::super::handle_skills_nav_command(
                "/skill no-such-skill-xyzzy",
                &mut state
            ));
            let last = state.chat.entries().back().cloned();
            let Some(ChatEntry::Assistant { content, .. }) = last else {
                panic!("missing-skill report must be an assistant message");
            };
            assert!(content.contains("no-such-skill-xyzzy"), "{content}");
        }

        #[test]
        fn unknown_or_invalid_names_fall_through() {
            let tmp = tempfile::tempdir().unwrap();
            let mut state = skill_state(&tmp);
            assert!(!super::super::handle_skills_nav_command(
                "/no-such-skill-xyzzy",
                &mut state
            ));
            // Uppercase is invalid per the Agent Skills spec — never a skill.
            assert!(!super::super::handle_skills_nav_command(
                "/Bogus", &mut state
            ));
        }

        #[test]
        fn skills_listing_names_workspace_skill() {
            let tmp = tempfile::tempdir().unwrap();
            let mut state = skill_state(&tmp);
            assert!(super::super::handle_skills_nav_command(
                "/skills", &mut state
            ));
            let Some(ChatEntry::Assistant { content, .. }) = state.chat.entries().back() else {
                panic!("listing must be an assistant message");
            };
            assert!(content.contains("/tui-test"), "{content}");
            assert!(
                content.contains("Exercise the TUI skill runner."),
                "{content}"
            );
        }

        #[test]
        fn non_user_invocable_skill_is_listed_but_not_invocable() {
            let tmp = tempfile::tempdir().unwrap();
            let mut state = skill_state(&tmp);
            let dir = tmp.path().join(".agents").join("skills").join("model-only");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("SKILL.md"),
                "---\nname: model-only\ndescription: Not for slash use.\nuser-invocable: false\n---\nBody.\n",
            )
            .unwrap();

            assert!(
                !super::super::handle_skills_nav_command("/model-only", &mut state),
                "user-invocable: false must not be /name-invocable"
            );
            let nav = super::super::skill_nav_commands(&mut state);
            assert!(nav.iter().any(|c| c.command == "/tui-test"));
            assert!(!nav.iter().any(|c| c.command == "/model-only"));

            assert!(super::super::handle_skills_nav_command(
                "/skills", &mut state
            ));
            let Some(ChatEntry::Assistant { content, .. }) = state.chat.entries().back() else {
                panic!("listing must be an assistant message");
            };
            assert!(content.contains("not user-invocable"), "{content}");
        }

        #[test]
        fn collect_chat_history_prefers_payload() {
            let tmp = tempfile::tempdir().unwrap();
            let mut state = skill_state(&tmp);
            state.chat.push(ChatEntry::User {
                text: "/tui-test".into(),
                payload: Some("full instructions".into()),
                started_at: None,
                duration_ms: None,
            });
            let history = super::super::collect_chat_history(&state);
            assert_eq!(history.last().unwrap().content, "full instructions");
        }
    }

    #[test]
    fn test_handle_settings_key_navigation() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let mut state = crate::state::AppState::new("http://localhost:3000", "HTTP", true);
        state.settings_editor.open = true;

        // Press '2' -> Sandbox (index 1)
        let key_2 = KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE);
        assert!(super::handle_settings_key(key_2, &mut state));
        assert_eq!(state.settings_editor.selected_category, 1);

        // Press '1' -> Tools (index 0)
        let key_1 = KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE);
        assert!(super::handle_settings_key(key_1, &mut state));
        assert_eq!(state.settings_editor.selected_category, 0);

        // Press 'S' -> Sandbox
        let key_s_upper = KeyEvent::new(KeyCode::Char('S'), KeyModifiers::SHIFT);
        assert!(super::handle_settings_key(key_s_upper, &mut state));
        assert_eq!(state.settings_editor.selected_category, 1);

        // Tab -> next category
        let key_tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
        assert!(super::handle_settings_key(key_tab, &mut state));
        assert_eq!(state.settings_editor.selected_category, 2);
    }

    #[test]
    fn test_settings_click_targets() {
        use crate::state::ClickTarget;

        let mut state = crate::state::AppState::new("http://localhost:3000", "HTTP", true);
        state.settings_editor.open = true;

        // Click on category 1 (Sandbox)
        super::handle_click_target(ClickTarget::SettingsCategory(1), &mut state);
        assert_eq!(state.settings_editor.selected_category, 1);

        // Click on item 2
        super::handle_click_target(ClickTarget::SettingsItem(2), &mut state);
        assert_eq!(state.settings_editor.selected_item, 2);
    }

    /// A workspace whose `.ahma/logs/app.log` is a link to a file outside it,
    /// with that log on screen: the state, the home holding settings, the
    /// workspace, the link and what it points at.
    #[cfg(unix)]
    struct BlockedLog {
        state: AppState,
        home: std::path::PathBuf,
        workspace: std::path::PathBuf,
        link: std::path::PathBuf,
        target: std::path::PathBuf,
        _dir: tempfile::TempDir,
    }

    #[cfg(unix)]
    impl BlockedLog {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("home");
            let workspace = dir.path().join("ws");
            let logs = workspace.join(".ahma").join("logs");
            let outside = dir.path().join("outside");
            for d in [&home, &logs, &outside] {
                std::fs::create_dir_all(d).unwrap();
            }
            let target = outside.join("app.log");
            std::fs::write(&target, "line").unwrap();
            let link = logs.join("app.log");
            std::os::unix::fs::symlink(&target, &link).unwrap();

            let mut state = AppState::new("http://localhost:3000", "HTTP", true);
            state.workspace = dunce::canonicalize(&workspace)
                .unwrap()
                .display()
                .to_string();
            state.log_files = vec![crate::state::LogFileInfo {
                name: "app.log".into(),
                path: link.display().to_string(),
                size_bytes: 4,
                modified: None,
                is_symlink: true,
                symlink_target: Some(target.display().to_string()),
                is_approved: false,
            }];
            state.active_log_file = Some("app.log".into());
            Self {
                state,
                home,
                workspace,
                link,
                target,
                _dir: dir,
            }
        }

        /// Press `code` with the settings home pointed at this fixture's.
        fn press(&mut self, code: crossterm::event::KeyCode) -> bool {
            // SAFETY: debug-only test seam; nextest isolates each test in its own process.
            unsafe { std::env::set_var("AHMA_TEST_HOME", &self.home) };
            let taken = super::handle_overlay_key(
                crossterm::event::KeyEvent::new(code, crossterm::event::KeyModifiers::NONE),
                &mut self.state,
            );
            unsafe { std::env::remove_var("AHMA_TEST_HOME") };
            taken
        }

        /// Make the question on screen old enough for `y` to answer it.
        fn let_the_question_be_read(&mut self) {
            self.state.log_link_ask.as_mut().unwrap().shown_at =
                std::time::Instant::now() - crate::state::GRANT_ARMING_DELAY * 2;
        }

        fn saved_targets(&self) -> Vec<std::path::PathBuf> {
            let settings = ahma_common::config::AhmaSettings::load_from(
                &self.home.join(".ahma").join("settings.toml"),
            );
            let key = ahma_common::permissions::workspace_key(&self.workspace);
            settings.log_targets.approved_targets(&key)
        }
    }

    /// A blocked log is a question, answered with `y` like any other (SPEC
    /// R9.2, R24.15.9): `y` is the human's decision at the TUI, so it records
    /// the file the question named as a `log-target` grant straight away, with
    /// the TUI as its surface, not through `logs_approve`, which only asks.
    /// A `y` in the question's first moment was typed for something else.
    #[cfg(unix)]
    #[test]
    fn a_blocked_log_is_a_question_and_y_saves_the_humans_yes() {
        use crossterm::event::KeyCode;
        let _home = crate::HOME_SEAM_GUARD.lock();
        let mut log = BlockedLog::new();

        super::ask_about_blocked_log(&mut log.state, true);
        let ask = log.state.log_link_ask.clone().expect("it is asked");
        assert_eq!(ask.file, "app.log");
        assert_eq!(
            ask.target.as_deref(),
            Some(log.target.display().to_string().as_str())
        );
        assert_eq!(
            log.state.top_overlay(),
            Some(crate::state::Overlay::LogLink)
        );

        assert!(log.press(KeyCode::Char('y')), "the key is the question's");
        assert!(
            log.state.log_link_ask.is_some() && !log.state.log_files[0].is_approved,
            "a yes before the question could be read answers nothing"
        );
        assert!(log.saved_targets().is_empty());

        log.let_the_question_be_read();
        assert!(log.press(KeyCode::Char('y')));
        assert!(log.state.log_link_ask.is_none());
        assert!(log.state.log_files[0].is_approved);
        assert_eq!(
            log.saved_targets(),
            vec![dunce::canonicalize(&log.target).unwrap()]
        );
        let settings = ahma_common::config::AhmaSettings::load_from(
            &log.home.join(".ahma").join("settings.toml"),
        );
        assert_eq!(
            settings.log_targets.approvals[0].surface.as_deref(),
            Some("tui")
        );
    }

    /// `n`, Enter and Esc leave it blocked, at once. A no is remembered: the
    /// log is not asked about again until the human chooses it again.
    #[cfg(unix)]
    #[test]
    fn no_leaves_a_blocked_log_blocked_until_it_is_chosen_again() {
        use crossterm::event::KeyCode;
        let _home = crate::HOME_SEAM_GUARD.lock();
        let mut log = BlockedLog::new();

        for code in [KeyCode::Enter, KeyCode::Esc, KeyCode::Char('n')] {
            super::ask_about_blocked_log(&mut log.state, true);
            assert!(
                log.state.log_link_ask.is_some(),
                "{code:?}: chosen, so asked"
            );
            assert!(log.press(code), "{code:?}");
            assert!(log.state.log_link_ask.is_none(), "{code:?} answers");
            assert!(
                !log.state.log_files[0].is_approved,
                "{code:?} must not read"
            );
            assert!(log.saved_targets().is_empty(), "{code:?} saves nothing");

            super::ask_about_blocked_log(&mut log.state, false);
            assert!(
                log.state.log_link_ask.is_none(),
                "{code:?}: a no is not asked again unprompted"
            );
        }
    }

    /// While a message is being written, `y` is its next letter (R24.10.4).
    #[cfg(unix)]
    #[test]
    fn a_draft_in_the_box_is_not_an_answer_to_the_log_question() {
        use crossterm::event::KeyCode;
        let _home = crate::HOME_SEAM_GUARD.lock();
        let mut log = BlockedLog::new();
        super::ask_about_blocked_log(&mut log.state, true);
        log.let_the_question_be_read();
        log.state.focus = crate::state::Focus::Chat;
        log.state.chat_input.insert_str("wh");

        log.press(KeyCode::Char('y'));
        assert!(log.state.log_link_ask.is_some(), "still asked");
        assert!(!log.state.log_files[0].is_approved);
        assert!(log.saved_targets().is_empty());
        assert_eq!(log.state.chat_input_text(), "why");
    }

    /// A yes is for the file the question named. A link pointed somewhere else
    /// after the question was raised is not read, and nothing is saved.
    #[cfg(unix)]
    #[test]
    fn a_yes_is_for_the_file_the_log_question_named() {
        use crossterm::event::KeyCode;
        let _home = crate::HOME_SEAM_GUARD.lock();
        let mut log = BlockedLog::new();
        super::ask_about_blocked_log(&mut log.state, true);
        log.let_the_question_be_read();

        let other = log.target.with_file_name("secret.txt");
        std::fs::write(&other, "secret").unwrap();
        std::fs::remove_file(&log.link).unwrap();
        std::os::unix::fs::symlink(&other, &log.link).unwrap();

        assert!(log.press(KeyCode::Char('y')));
        assert!(log.state.log_link_ask.is_none(), "the question is answered");
        assert!(!log.state.log_files[0].is_approved);
        assert!(log.saved_targets().is_empty());
    }

    /// A list of logs that no longer has the file as it was asked about takes
    /// the question back: there is nothing left that a yes would be about.
    #[cfg(unix)]
    #[test]
    fn a_log_question_is_withdrawn_when_what_it_asked_about_changes() {
        let _home = crate::HOME_SEAM_GUARD.lock();
        let mut log = BlockedLog::new();
        super::ask_about_blocked_log(&mut log.state, true);

        let same = log.state.log_files.clone();
        super::handle_event_log_files_updated(same, &mut log.state);
        assert!(
            log.state.log_link_ask.is_some(),
            "an unchanged list keeps it"
        );

        let mut moved = log.state.log_files.clone();
        moved[0].symlink_target = Some("/somewhere/else.log".into());
        super::handle_event_log_files_updated(moved, &mut log.state);
        assert!(
            log.state.log_link_ask.is_none(),
            "a moved link withdraws it"
        );

        super::ask_about_blocked_log(&mut log.state, true);
        super::handle_event_log_files_updated(Vec::new(), &mut log.state);
        assert!(log.state.log_link_ask.is_none(), "a file that is gone too");
    }

    /// The question is raised by what the human does: choosing a blocked log in
    /// the list, or opening the log pane on one. Never by the list arriving.
    #[cfg(unix)]
    #[test]
    fn a_blocked_log_is_asked_about_when_the_human_shows_it() {
        let _home = crate::HOME_SEAM_GUARD.lock();
        let mut log = BlockedLog::new();

        let files = log.state.log_files.clone();
        log.state.active_log_file = None;
        super::handle_event_log_files_updated(files, &mut log.state);
        assert_eq!(log.state.active_log_file.as_deref(), Some("app.log"));
        assert!(
            log.state.log_link_ask.is_none(),
            "the first log is shown by itself, and that asks nothing"
        );

        super::run_nav_command("/log", &mut log.state);
        assert!(log.state.log_window_open);
        assert!(log.state.log_link_ask.is_some(), "opening the pane asks");

        log.state.log_link_ask = None;
        log.state.open_log_files_modal(1);
        super::submit_log_switcher(&mut log.state);
        assert!(log.state.log_link_ask.is_some(), "choosing it asks");
    }

    /// A yes here is saved to settings, so a session that may not save an
    /// answer (a browser tab) is never asked.
    #[cfg(unix)]
    #[test]
    fn a_session_that_saves_no_answers_is_not_asked_about_a_log() {
        let _home = crate::HOME_SEAM_GUARD.lock();
        let mut log = BlockedLog::new();
        log.state.caps.persistent_answers = false;
        super::ask_about_blocked_log(&mut log.state, true);
        assert!(log.state.log_link_ask.is_none());
    }

    /// Nor is a session that may save but cannot draw the question (SPEC
    /// R-UI.4): it would wait unanswered behind a screen that does not show
    /// it.
    #[cfg(unix)]
    #[test]
    fn a_session_that_cannot_draw_the_question_is_not_asked_about_a_log() {
        let _home = crate::HOME_SEAM_GUARD.lock();
        let mut log = BlockedLog::new();
        log.state.caps.terminal_views = false;
        assert!(log.state.caps.persistent_answers);
        super::ask_about_blocked_log(&mut log.state, true);
        assert!(log.state.log_link_ask.is_none());
    }
}

#[cfg(test)]
mod files_view_tests {
    use crate::files::{Body, FilesState, Want};
    use crate::llm_bridge::BridgeEvent;
    use crate::state::{AppState, ModalState};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn state_in(dir: &std::path::Path) -> AppState {
        let mut state = AppState::new("http://127.0.0.1:9", "HTTP", true);
        state.workspace = dir.display().to_string();
        state
    }

    fn files(state: &AppState) -> &FilesState {
        match &state.modal {
            ModalState::Files(files) => files,
            other => panic!("the Files view is not open: {other:?}"),
        }
    }

    fn listing(entries: &[(&str, bool)]) -> String {
        serde_json::json!({
            "path": "unused",
            "entries": entries
                .iter()
                .map(|(name, is_dir)| serde_json::json!({
                    "name": name, "is_dir": is_dir, "size_bytes": 4200
                }))
                .collect::<Vec<_>>(),
            "truncated": false,
        })
        .to_string()
    }

    fn answer(state: &mut AppState, id: u64, result: Result<String, String>) {
        super::handle_bridge_event(BridgeEvent::FilesAnswered { id, result }, state);
    }

    fn press(state: &mut AppState, code: KeyCode) {
        super::handle_key(KeyEvent::new(code, KeyModifiers::NONE), state);
    }

    /// The view open on the workspace, with its first folder answered.
    fn opened(state: &mut AppState, entries: &[(&str, bool)]) {
        let ask = super::open_files_view(state, "").expect("the workspace opens");
        answer(state, ask.id, Ok(listing(entries)));
    }

    /// `/files` opens the view on the workspace and asks the session's worker
    /// for it (SPEC R24.16). Nothing is read by the terminal itself: a
    /// session with no way to its worker shows that, not the folder, though
    /// the folder is right there on disk.
    #[test]
    fn files_asks_the_worker_and_reads_nothing_itself() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("on-disk.md"), "# here").unwrap();
        let mut state = state_in(dir.path());

        super::run_nav_command("/files", &mut state);

        assert_eq!(files(&state).title(), ".");
        assert!(
            matches!(&files(&state).listing, Body::Failed(why) if why.contains("cannot reach its worker")),
            "{:?}",
            files(&state).listing
        );

        // What it would have asked: the tool that lists for a person, with
        // the workspace as the root it may not leave.
        let ask = super::open_files_view(&mut state, "").unwrap();
        assert_eq!(ask.want, Want::Folder);
        let (tool, args) = ask.tool_call();
        assert_eq!(tool, "files_list");
        assert_eq!(args["root"], dir.path().display().to_string());
        assert_eq!(args["path"], dir.path().display().to_string());
    }

    /// `/files <folder>` opens on a folder below the workspace. A path that
    /// is not below it opens nothing and says why.
    #[test]
    fn files_opens_only_below_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path());

        super::run_nav_command("/files docs", &mut state);
        assert_eq!(files(&state).title(), "docs");
        state.close_modal();

        let above = std::path::Path::new("..").join("elsewhere");
        for outside in [
            above.display().to_string(),
            dir.path().display().to_string(),
        ] {
            super::run_nav_command(&format!("/files {outside}"), &mut state);
            assert!(!state.modal_open(), "{outside} opened the view");
            let said = match state.chat.entries().iter().next_back() {
                Some(crate::state::ChatEntry::Assistant { content, .. }) => content.clone(),
                other => panic!("no reply: {other:?}"),
            };
            assert!(
                said.contains("not a folder inside this workspace"),
                "{said}"
            );
            assert!(said.contains(&outside), "{said}");
        }

        // Another word that starts the same is not this command.
        super::run_nav_command("/filesystem", &mut state);
        assert!(!state.modal_open());
    }

    /// Enter reads the highlighted document, Esc returns to its folder, and
    /// Esc again closes the view. Nothing typed meanwhile reaches the
    /// message box.
    #[test]
    fn a_document_opens_over_its_folder_and_esc_steps_back_out() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path());
        opened(&mut state, &[("docs", true), ("notes.md", false)]);

        press(&mut state, KeyCode::Down);
        assert_eq!(files(&state).selected, 1);
        let ask = super::files_enter(&mut state).expect("notes.md is read");
        assert_eq!(ask.tool_call().0, "files_read");
        assert_eq!(ask.path, dir.path().join("notes.md"));
        answer(&mut state, ask.id, Ok("# Notes\n\nbody".to_string()));
        let doc = files(&state).document.as_ref().expect("a document is open");
        assert_eq!(doc.body, Body::Ready("# Notes\n\nbody".to_string()));
        assert!(doc.is_markdown());

        for c in ['x', '/', '?', 'q'] {
            press(&mut state, KeyCode::Char(c));
        }
        assert_eq!(state.chat_input_text(), "", "the view's keys are not text");
        assert!(files(&state).document.is_some());

        press(&mut state, KeyCode::Esc);
        assert!(files(&state).document.is_none(), "Esc left the document");
        assert_eq!(files(&state).selected, 1, "and the folder is as it was");
        press(&mut state, KeyCode::Esc);
        assert!(!state.modal_open(), "Esc on a folder closes the view");
    }

    /// Left and Backspace go up a folder and stop at the workspace: the view
    /// stays open there and asks for nothing above it.
    #[test]
    fn going_up_stops_at_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path());
        opened(&mut state, &[("docs", true), ("src", true)]);

        press(&mut state, KeyCode::Down);
        let ask = super::files_enter(&mut state).expect("src is listed");
        assert_eq!(
            (ask.want.clone(), ask.path.clone()),
            (Want::Folder, dir.path().join("src"))
        );
        answer(&mut state, ask.id, Ok(listing(&[("lib.rs", false)])));
        assert_eq!(files(&state).title(), "src");

        let ask = super::files_back(&mut state).expect("the workspace is asked for again");
        assert_eq!(ask.path, dir.path());
        answer(
            &mut state,
            ask.id,
            Ok(listing(&[("docs", true), ("src", true)])),
        );
        assert_eq!(
            files(&state).selected,
            1,
            "src, the folder come from, is highlighted"
        );

        for key in [KeyCode::Left, KeyCode::Backspace] {
            press(&mut state, key);
            assert!(files(&state).at_root());
            assert!(
                matches!(files(&state).listing, Body::Ready(_)),
                "nothing was asked for above the workspace"
            );
        }
    }

    /// Enter, Right, Left and Backspace are the view's when it is open,
    /// whichever pane had the keyboard: each asks the worker, which this
    /// session cannot reach, so each shows that where the folder would be.
    #[test]
    fn enter_and_left_are_the_views_keys() {
        let dir = tempfile::tempdir().unwrap();
        for focus in [crate::state::Focus::Chat, crate::state::Focus::Work] {
            for (into, out) in [
                (KeyCode::Enter, KeyCode::Left),
                (KeyCode::Right, KeyCode::Backspace),
            ] {
                let mut state = state_in(dir.path());
                state.focus = focus;
                opened(&mut state, &[("docs", true)]);

                press(&mut state, into);
                assert_eq!(files(&state).title(), "docs", "{into:?} in {focus:?}");
                assert!(
                    matches!(&files(&state).listing, Body::Failed(why) if why.contains("worker"))
                );

                press(&mut state, out);
                assert_eq!(files(&state).title(), ".", "{out:?} in {focus:?}");
                assert_eq!(state.focus, focus, "the keyboard is where it was");
                assert_eq!(state.chat_input_text(), "");
            }
        }
    }

    /// The arrow keys, the page keys and the wheel move the highlight in a
    /// folder and scroll the text of a document, within what was drawn.
    #[test]
    fn the_same_keys_move_in_a_folder_and_scroll_a_document() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path());
        let names: Vec<String> = (0..30).map(|n| format!("f{n:02}.md")).collect();
        let entries: Vec<(&str, bool)> = names.iter().map(|n| (n.as_str(), false)).collect();
        opened(&mut state, &entries);

        press(&mut state, KeyCode::PageDown);
        assert_eq!(files(&state).selected, 10);
        press(&mut state, KeyCode::End);
        assert_eq!(files(&state).selected, 29);
        press(&mut state, KeyCode::Down);
        assert_eq!(files(&state).selected, 29);
        press(&mut state, KeyCode::PageUp);
        assert_eq!(files(&state).selected, 19);
        press(&mut state, KeyCode::Home);
        assert_eq!(files(&state).selected, 0);
        assert!(
            super::scroll_overlay(false, &mut state),
            "the wheel is the view's"
        );
        assert_eq!(files(&state).selected, 1);

        let ask = super::files_enter(&mut state).expect("f01.md is read");
        answer(&mut state, ask.id, Ok("text".to_string()));
        // What drawing found: the text is 25 rows longer than the view.
        state.detail_max_scroll.set(25);
        let scroll = |state: &AppState| files(state).document.as_ref().unwrap().scroll;

        press(&mut state, KeyCode::Down);
        press(&mut state, KeyCode::Down);
        assert_eq!(scroll(&state), 2);
        press(&mut state, KeyCode::PageDown);
        assert_eq!(scroll(&state), 12);
        press(&mut state, KeyCode::PageDown);
        press(&mut state, KeyCode::PageDown);
        assert_eq!(scroll(&state), 25, "not past the end");
        press(&mut state, KeyCode::Up);
        assert_eq!(scroll(&state), 24);
        press(&mut state, KeyCode::Home);
        assert_eq!(scroll(&state), 0);
        press(&mut state, KeyCode::End);
        assert_eq!(scroll(&state), 25);
        assert!(super::scroll_overlay(true, &mut state));
        assert_eq!(scroll(&state), 24);
        assert_eq!(
            files(&state).selected,
            1,
            "the folder's highlight did not move"
        );
    }

    /// An answer that arrives after the view was closed, or for a view that
    /// has since gone elsewhere, changes nothing.
    #[test]
    fn an_answer_for_a_view_no_longer_open_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path());
        let ask = super::open_files_view(&mut state, "").unwrap();
        state.close_modal();

        answer(&mut state, ask.id, Ok(listing(&[("late", false)])));
        assert!(!state.modal_open());

        let again = super::open_files_view(&mut state, "").unwrap();
        answer(&mut state, ask.id, Ok(listing(&[("late", false)])));
        assert_eq!(
            files(&state).listing,
            Body::Loading,
            "the old view's answer is not this one's"
        );
        answer(&mut state, again.id, Err("docs is not shown.".to_string()));
        assert_eq!(
            files(&state).listing,
            Body::Failed("docs is not shown.".to_string())
        );
    }

    /// A surface that shows files itself asks through the session and gets
    /// the answer on its own channel. A session with no way to its worker
    /// says so; a path that is not names below the workspace is refused
    /// before anything is asked; and the session is as it was.
    #[tokio::test]
    async fn a_surface_asking_for_files_is_answered_on_its_own_channel() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("on-disk.md"), "# here").unwrap();
        let state = state_in(dir.path());
        let ask = |want: Want, names: &[&str]| {
            let (reply, answer) = tokio::sync::oneshot::channel();
            let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
            super::ask_worker_for_files(&state, want, &names, reply);
            answer
        };

        let said = ask(Want::Folder, &[])
            .await
            .expect("an answer")
            .unwrap_err();
        assert!(said.contains("cannot reach its worker"), "{said}");
        let said = ask(Want::Document, &["on-disk.md"])
            .await
            .expect("an answer")
            .unwrap_err();
        assert!(
            said.contains("cannot reach its worker"),
            "nothing is read from the disk: {said}"
        );

        for outside in [&[".."][..], &["docs", ".."], &["a/b"]] {
            let said = ask(Want::Folder, outside)
                .await
                .expect("an answer")
                .unwrap_err();
            assert!(
                said.contains("not inside this workspace"),
                "{outside:?}: {said}"
            );
        }
        let said = ask(Want::Document, &[])
            .await
            .expect("an answer")
            .unwrap_err();
        assert!(said.contains("not inside this workspace"), "{said}");

        assert!(!state.modal_open(), "no view was opened");
        assert!(
            state.chat.entries().is_empty(),
            "nothing was said in the conversation"
        );
    }

    /// A click while the view is open is not for a pane under it.
    #[test]
    fn a_click_does_not_reach_what_is_under_the_view() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path());
        opened(&mut state, &[("docs", true)]);
        state.focus = crate::state::Focus::Work;
        state
            .chat_area
            .set(ratatui::layout::Rect::new(0, 0, 40, 10));

        super::handle_mouse_click(5, 5, &mut state);

        assert_eq!(state.focus, crate::state::Focus::Work);
        assert!(matches!(state.modal, ModalState::Files(_)));
    }
}

#[cfg(test)]
mod mention_tests {
    use crate::llm_bridge::BridgeEvent;
    use crate::mention::{MentionPicker, Shown};
    use crate::state::{AppState, Focus, ModalState};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn state_in(dir: &std::path::Path) -> AppState {
        let mut state = AppState::new("http://127.0.0.1:9", "HTTP", true);
        state.workspace = dir.display().to_string();
        state.focus = Focus::Chat;
        state
    }

    fn picker(state: &AppState) -> &MentionPicker {
        match &state.modal {
            ModalState::Mention(picker) => picker,
            other => panic!("the file picker is not open: {other:?}"),
        }
    }

    fn type_text(state: &mut AppState, text: &str) {
        for c in text.chars() {
            let mods = if c == '@' || c.is_uppercase() {
                KeyModifiers::SHIFT
            } else {
                KeyModifiers::NONE
            };
            super::handle_key(KeyEvent::new(KeyCode::Char(c), mods), state);
        }
    }

    fn press(state: &mut AppState, code: KeyCode) {
        super::handle_key(KeyEvent::new(code, KeyModifiers::NONE), state);
    }

    fn found(names: &[&str]) -> String {
        serde_json::json!({
            "path": "unused",
            "entries": names
                .iter()
                .map(|name| serde_json::json!({
                    "name": name, "is_dir": false, "size_bytes": 4200
                }))
                .collect::<Vec<_>>(),
            "truncated": false,
        })
        .to_string()
    }

    fn answer(state: &mut AppState, id: u64, result: Result<String, String>) {
        super::handle_bridge_event(BridgeEvent::FilesAnswered { id, result }, state);
    }

    /// `@` opens the picker where a word starts and is a character anywhere
    /// else (SPEC R24.17.2). Typed in the work list, it starts a message and
    /// opens the picker there.
    #[test]
    fn an_at_opens_the_picker_only_where_a_word_starts() {
        let dir = tempfile::tempdir().unwrap();

        let mut state = state_in(dir.path());
        type_text(&mut state, "see @");
        assert_eq!(picker(&state).typed_text(), "@");
        assert_eq!(
            state.chat_input_text(),
            "see ",
            "the box waits for the choice"
        );

        let mut state = state_in(dir.path());
        type_text(&mut state, "bob@example.com");
        assert!(!state.modal_open(), "an address is text");
        assert_eq!(state.chat_input_text(), "bob@example.com");

        let mut state = state_in(dir.path());
        state.focus = Focus::Work;
        type_text(&mut state, "@");
        assert_eq!(state.focus, Focus::Chat);
        assert!(matches!(state.modal, ModalState::Mention(_)));

        // A session with no workspace has no files to name.
        let mut state = AppState::new("http://127.0.0.1:9", "HTTP", true);
        state.workspace.clear();
        state.focus = Focus::Chat;
        type_text(&mut state, "@");
        assert!(!state.modal_open());
        assert_eq!(state.chat_input_text(), "@");
    }

    /// A paste is not typing: it never opens the picker, and one made while
    /// the picker is open closes it and keeps what was typed.
    #[test]
    fn a_paste_never_opens_the_picker_and_closes_an_open_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path());
        super::paste(&mut state, "mail @home and @work");
        assert!(!state.modal_open());
        assert_eq!(state.chat_input_text(), "mail @home and @work");

        let mut state = state_in(dir.path());
        type_text(&mut state, "@pl");
        super::paste(&mut state, "an.md is it");
        assert!(!state.modal_open());
        assert_eq!(state.chat_input_text(), "@plan.md is it");
    }

    /// The terminal reads nothing itself (SPEC R24.16.1): a session with no
    /// way to its worker says so in the list, though the file is on disk.
    #[test]
    fn the_picker_asks_the_worker_and_reads_nothing_itself() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("on-disk.md"), "# here").unwrap();
        let mut state = state_in(dir.path());
        type_text(&mut state, "@on");
        assert!(
            matches!(picker(&state).shown(), Shown::Failed(why) if why.contains("cannot reach its worker")),
            "{:?}",
            picker(&state).shown()
        );

        // What it asks: the tool that lists for a person, with a query.
        let mut state = state_in(dir.path());
        let ask = super::open_mention_picker(&mut state);
        let (tool, args) = ask.tool_call();
        assert_eq!(tool, "files_list");
        assert_eq!(args["query"], "");
        assert_eq!(args["root"], dir.path().display().to_string());
    }

    /// Choosing puts the path where the `@` was typed, with a space after
    /// it, and sends nothing (SPEC R24.17.3).
    #[test]
    fn choosing_puts_the_path_in_the_message_and_sends_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path());
        type_text(&mut state, "see ");
        let said = state.chat.len();
        let ask = super::open_mention_picker(&mut state);
        answer(
            &mut state,
            ask.id,
            Ok(found(&["docs/plan.md", "src/plan.rs"])),
        );
        press(&mut state, KeyCode::Down);
        press(&mut state, KeyCode::Enter);
        assert!(!state.modal_open());
        assert_eq!(state.chat_input_text(), "see src/plan.rs ");
        assert_eq!(state.chat.len(), said, "nothing was sent");

        // Tab chooses as Enter does.
        let ask = super::open_mention_picker(&mut state);
        answer(&mut state, ask.id, Ok(found(&["a b.md"])));
        press(&mut state, KeyCode::Tab);
        assert_eq!(state.chat_input_text(), "see src/plan.rs `a b.md` ");
    }

    /// Nothing typed is lost (SPEC R24.17.4): Esc and a space leave `@` and
    /// what followed it in the message, and Backspace over the `@` leaves
    /// the box as it was.
    #[test]
    fn closing_without_choosing_keeps_what_was_typed() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path());
        type_text(&mut state, "ask @bo");
        press(&mut state, KeyCode::Esc);
        assert!(!state.modal_open());
        assert_eq!(state.chat_input_text(), "ask @bo");
        // After Esc the name is text: more letters do not open it again.
        type_text(&mut state, "b");
        assert!(!state.modal_open());

        let mut state = state_in(dir.path());
        type_text(&mut state, "ask @bob now");
        assert!(!state.modal_open(), "the space ended the name");
        assert_eq!(state.chat_input_text(), "ask @bob now");

        let mut state = state_in(dir.path());
        type_text(&mut state, "ask @b");
        press(&mut state, KeyCode::Backspace);
        assert!(matches!(state.modal, ModalState::Mention(_)));
        press(&mut state, KeyCode::Backspace);
        assert!(!state.modal_open());
        assert_eq!(state.chat_input_text(), "ask ");
    }

    /// Enter never sends half a name: while the search is on its way it
    /// waits. With nothing to choose it sends the message as typed.
    #[test]
    fn enter_waits_for_a_search_and_sends_when_there_is_nothing_to_choose() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path());
        type_text(&mut state, "hello ");
        let said = state.chat.len();
        let ask = super::open_mention_picker(&mut state);
        press(&mut state, KeyCode::Enter);
        assert!(
            matches!(state.modal, ModalState::Mention(_)),
            "still searching"
        );
        assert_eq!(state.chat.len(), said);

        answer(&mut state, ask.id, Ok(found(&[])));
        press(&mut state, KeyCode::Enter);
        assert!(!state.modal_open());
        assert!(state.chat_input_is_empty(), "the message was taken");
        assert!(state.chat.len() > said, "and answered");
    }

    /// An answer for a picker that has closed is nobody's, and one for the
    /// Files view is not the picker's.
    #[test]
    fn an_answer_after_closing_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_in(dir.path());
        let ask = super::open_mention_picker(&mut state);
        press(&mut state, KeyCode::Esc);
        answer(&mut state, ask.id, Ok(found(&["late.md"])));
        assert!(!state.modal_open());
        assert_eq!(state.chat_input_text(), "@");
    }
}
