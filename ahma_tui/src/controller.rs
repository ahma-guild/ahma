//! What a surface may ask of a session, and the rules every surface answers to
//! (SPEC R-UI).
//!
//! A surface — the terminal, a browser — decodes its own input into an
//! [`Intent`] and tells the session what it showed in a [`Report`]. Everything
//! that decides whether a human's answer is taken lives here, once: that the
//! question named is the one on screen, that it was shown and read before a
//! granting answer counts (R-PERM.3.5), that a saving answer waited for the
//! exact line it saves (R-PERM.2), and what this session may do at all
//! (R-GUI.9). The terminal's key handlers call these functions after turning a
//! key into an intent; nothing here knows what a key is.
//!
//! An intent names its target — a decision id, an operation — and never a
//! position, so it means the same thing whichever surface sent it and whatever
//! that surface had selected.

use crate::state::{AppState, GateView, OpKey};
use ahma_common::scope_grant::GrantDecision;
use ahma_common::web_approval::WebApprovalDecision;
/// The answer a link question takes ([`Intent::AnswerLinkAsk`]), for a surface
/// that sends one.
pub use ahma_mcp::links::policy::LinkChoice;

/// An answer to a web-egress question. `Always` writes a setting, so it needs a
/// session that may ([`crate::state::Capabilities::persistent_answers`]) and a
/// second step that shows the line it saves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebAnswer {
    Deny,
    Once,
    Session,
    Always,
}

/// An answer to the chat's tool-approval gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolAnswer {
    Reject,
    Once,
    /// Always allow this tool: persisted.
    Always,
}

/// What a human asked a session to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Intent {
    /// A line from the input: a chat turn, a `/` command, a `#` goal or a `!`
    /// host command. What it means, and whether this session may, is decided
    /// here, not by the surface.
    Submit {
        text: String,
    },
    /// End the turn in flight.
    CancelTurn,
    /// Answer the sandbox-scope question `decision_id` with one of the options
    /// it offers, named by its stable value (`read-write-session`).
    AnswerScopeGrant {
        decision_id: String,
        option: String,
    },
    /// Show or hide the evidence and risk detail of the question.
    ToggleScopeGrantDetail {
        decision_id: String,
    },
    AnswerWebApproval {
        decision_id: String,
        answer: WebAnswer,
    },
    /// Answer the question about a link a hooked command was refused (SPEC
    /// R-LINK.6) with one of the answers it offers.
    AnswerLinkAsk {
        decision_id: String,
        choice: LinkChoice,
    },
    AnswerToolApproval {
        op_id: String,
        answer: ToolAnswer,
    },
    /// Cancel an operation, on the instance that ran it.
    CancelOp {
        op: OpKey,
    },
    /// Ask again for the access a denied operation needed.
    ReRaiseGrant {
        op: OpKey,
    },
    /// Ask ahma about an operation: what it did and how it went (R-UI.9).
    AskAbout {
        op: OpKey,
    },
    /// Open the section `key`, or with `None` close the one that is open: one
    /// is open at a time.
    OpenSection {
        key: Option<String>,
    },
    /// Send the next chat turns to the window `key` (R-UI.8). Not a toggle.
    ChatWith {
        key: String,
    },
    /// Send the next chat turns to ahma, not to a window (R-UI.8).
    ChatWithAhma,
    /// Show or hide the tail of an operation's output inline.
    ToggleOpOutput {
        op: OpKey,
    },
    /// This project, or every project.
    ToggleProjectFilter,
    /// Close the dialog a command opened, named as [`open_dialog`] names it,
    /// so a close meant for one that has gone does not close the next.
    CloseDialog {
        id: String,
    },
    /// Choose the row `value` of the picker `id`: a row is named by its text,
    /// not by a position that a refreshed list would have moved.
    ChooseInDialog {
        id: String,
        value: String,
    },
}

/// A dialog a command opens that a surface other than the terminal draws from
/// data. The terminal draws these, and the rest of
/// [`ModalState`](crate::state::ModalState), itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialog {
    /// `/help`.
    Help,
    /// `/intro`.
    Intro,
    /// `/scope`: what the sandbox allows.
    Scope,
    /// `/provider`: where models come from.
    Provider,
    /// `/model`, and what choosing a provider opens next.
    Model,
}

impl Dialog {
    /// The name a surface sends back to close it.
    pub fn id(self) -> &'static str {
        match self {
            Self::Help => "help",
            Self::Intro => "intro",
            Self::Scope => "scope",
            Self::Provider => "provider",
            Self::Model => "model",
        }
    }
}

/// The dialog to show now, or `None`. One at a time: a dialog that takes the
/// screen in the terminal is shown before the `/scope` window, which there
/// sits beside the work.
pub fn open_dialog(state: &AppState) -> Option<Dialog> {
    use crate::state::ModalState;
    match &state.modal {
        ModalState::Help => Some(Dialog::Help),
        ModalState::Intro { .. } => Some(Dialog::Intro),
        ModalState::ProviderPicker(_) => Some(Dialog::Provider),
        ModalState::ModelPicker(_) => Some(Dialog::Model),
        // Overlays only the terminal draws; a session that is not one does
        // not open them, and is not shown one it could not operate.
        _ => state.scope_window_open.then_some(Dialog::Scope),
    }
}

/// The dialog `id` names, if it is the one open.
fn dialog_named(state: &AppState, id: &str) -> Result<Dialog, Refused> {
    open_dialog(state)
        .filter(|dialog| dialog.id() == id)
        .ok_or(Refused::Stale)
}

/// One row of a picker: its text, which is also what names it in
/// [`Intent::ChooseInDialog`], and whether it is the one in use now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerRow {
    pub value: String,
    pub current: bool,
}

/// The picker that is open ([`Dialog::Provider`], [`Dialog::Model`]): its
/// title and every row, unfiltered. `None` for a dialog that only informs.
pub fn open_picker(state: &AppState) -> Option<(String, Vec<PickerRow>)> {
    let (title, rows) = crate::app::picker_rows(state)?;
    let rows = rows
        .into_iter()
        .map(|(value, current)| PickerRow { value, current })
        .collect();
    Some((title, rows))
}

/// What a surface tells the session about what it showed. These are not
/// requests: they are facts the rules above depend on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// The question is on screen, in a window the human can see. Its arming
    /// delay starts now, the first time only (R-GUI.6).
    GatePresented { decision_id: String },
    /// Whether the whole "If you choose always" section is on screen. A saving
    /// answer is taken only while it is (R-PERM.3.5).
    GateSaveLine { decision_id: String, visible: bool },
}

/// Why an intent changed nothing. A surface may say why; it never acts on it
/// beyond that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// The question or operation named is not the one in question any more: it
    /// was answered, withdrawn or replaced.
    Stale,
    /// Typed ahead of the human reading it, or no surface has shown it yet
    /// (R-PERM.3.5, R-GUI.6). Denying never waits.
    NotArmed,
    /// A saving answer: the first press brings the exact line that answer
    /// writes into view; the same answer is taken once that was reported shown
    /// (R-PERM.3.5). A different saving answer starts over with its own line.
    SaveLineNotShown,
    /// `Always` for a web host, or a saving answer to a link question: the
    /// first step shows the line it would write.
    NeedsConfirmation,
    /// The question does not offer that answer.
    NotOffered,
    /// This session may not (R-GUI.9).
    NotAllowed,
    /// There was nothing to act on.
    Nothing,
    /// A reply is coming, and what was asked would move the conversation it
    /// is streaming into (R-UI.8).
    TurnRunning,
}

/// Do what a human asked.
pub fn apply(state: &mut AppState, intent: Intent) -> Result<(), Refused> {
    match intent {
        Intent::Submit { text } => {
            crate::app::submit_text(state, text);
            Ok(())
        }
        Intent::CancelTurn => crate::app::cancel_turn(state)
            .then_some(())
            .ok_or(Refused::Nothing),
        Intent::AnswerScopeGrant {
            decision_id,
            option,
        } => answer_scope_grant(state, &decision_id, &option),
        Intent::ToggleScopeGrantDetail { decision_id } => {
            let on_screen = state
                .scope_grant
                .as_ref()
                .is_some_and(|g| g.decision_id == decision_id);
            if !on_screen {
                return Err(Refused::Stale);
            }
            crate::app::toggle_scope_grant_detail(state);
            Ok(())
        }
        Intent::AnswerWebApproval {
            decision_id,
            answer,
        } => answer_web_approval(state, &decision_id, answer),
        Intent::AnswerLinkAsk {
            decision_id,
            choice,
        } => answer_link_ask(state, &decision_id, choice),
        Intent::AnswerToolApproval { op_id, answer } => answer_tool_approval(state, &op_id, answer),
        Intent::CancelOp { op } => {
            if state.find_op(&op).is_none() {
                return Err(Refused::Stale);
            }
            crate::app::cancel_op(state, op);
            Ok(())
        }
        Intent::ReRaiseGrant { op } => crate::app::reraise_grant(state, &op),
        Intent::AskAbout { op } => crate::app::ask_about(state, &op),
        Intent::OpenSection { key } => {
            let now = crate::ui::wall_ms();
            match key {
                Some(key) if state.open_section.as_deref() != Some(key.as_str()) => {
                    state.open_section(&key, now)
                }
                Some(_) | None => {
                    if let Some(open) = state.open_section.clone() {
                        state.toggle_section(&open, now);
                    }
                }
            }
            Ok(())
        }
        Intent::ChatWith { key } => crate::app::chat_with(state, &key),
        Intent::ChatWithAhma => crate::app::chat_with_ahma(state),
        Intent::ToggleOpOutput { op } => {
            if state.find_op(&op).is_none() {
                return Err(Refused::Stale);
            }
            state.expanded_op = match state.expanded_op.as_deref() {
                Some(open) if open == op.id => None,
                _ => Some(op.id),
            };
            Ok(())
        }
        Intent::ToggleProjectFilter => {
            state.show_all_projects = !state.show_all_projects;
            Ok(())
        }
        Intent::CloseDialog { id } => {
            match dialog_named(state, &id)? {
                Dialog::Scope => state.scope_window_open = false,
                Dialog::Help => {
                    state.help_scroll = 0;
                    state.close_modal();
                }
                Dialog::Intro | Dialog::Provider | Dialog::Model => state.close_modal(),
            }
            Ok(())
        }
        Intent::ChooseInDialog { id, value } => {
            dialog_named(state, &id)?;
            crate::app::choose_in_picker(state, &value)
        }
    }
}

/// Record what a surface showed.
pub fn report(state: &mut AppState, report: Report) {
    match report {
        Report::GatePresented { decision_id } => {
            if let Some(gate) = state
                .scope_grant
                .as_mut()
                .filter(|g| g.decision_id == decision_id)
            {
                gate.presented();
            }
            if let Some(gate) = state
                .web_approval
                .as_mut()
                .filter(|g| g.decision_id == decision_id)
            {
                gate.presented();
            }
            if let Some(gate) = state
                .link_ask
                .as_mut()
                .filter(|g| g.decision_id == decision_id)
            {
                gate.presented();
            }
            // A tool approval is known by its operation's id.
            if let Some(gate) = state.approval.as_mut().filter(|g| g.op_id == decision_id) {
                gate.presented();
            }
        }
        Report::GateSaveLine {
            decision_id,
            visible,
        } => {
            // Only for the question on screen: a report about another one
            // unlocks nothing.
            if let Some(gate) = state
                .scope_grant
                .as_ref()
                .filter(|g| g.decision_id == decision_id)
            {
                let view = gate.view.get();
                gate.view.set(GateView {
                    save_line_visible: visible,
                    ..view
                });
            }
        }
    }
}

/// Answer the sandbox-scope question `decision_id` with the option whose value
/// is `option`.
///
/// The one place the rules for taking a grant live (R-PERM.3.5, R-PERM.2,
/// R5.3.1): a granting answer waits until the question was shown and its
/// arming delay has passed; one that is saved to settings is never taken
/// without the exact line it writes on screen. Denying is always taken.
pub fn answer_scope_grant(
    state: &mut AppState,
    decision_id: &str,
    option: &str,
) -> Result<(), Refused> {
    let Some(gate) = state
        .scope_grant
        .as_ref()
        .filter(|g| g.decision_id == decision_id)
    else {
        return Err(Refused::Stale);
    };
    let Some(chosen) = ahma_common::grant_prompt::options_for(gate.request.reason)
        .into_iter()
        .find(|o| o.value == option)
    else {
        return Err(Refused::NotOffered);
    };
    let granting = chosen.decision != GrantDecision::Deny;
    // `Deny.tier()` is the catch-all `Always`, which a deny is not: it saves
    // nothing and never waits.
    let saving = granting && chosen.decision.tier().is_persistent();
    // What this session may do comes first, so it learns nothing about timing
    // from an answer it could not give.
    if saving && !state.caps.persistent_answers {
        return Err(Refused::NotAllowed);
    }
    // Typed ahead, not read: it answers nothing (deny never waits).
    if granting && !gate.armed() {
        return Err(Refused::NotArmed);
    }
    // A grant that is saved to settings is never given without the exact line
    // it writes on screen: the first press shows this answer's own line and
    // scrolls it into view, and a second press of the same answer saves only
    // if it was shown whole. The line on screen may be another answer's (a
    // different access, or a lease's expiry), so that never counts as seen.
    let line_shown = gate.save_line_for == Some(chosen.decision)
        && gate.show_detail
        && gate.view.get().save_line_visible;
    if saving && !line_shown {
        crate::app::reveal_scope_grant_save_line(state, chosen.decision);
        return Err(Refused::SaveLineNotShown);
    }
    crate::app::resolve_scope_grant(state, chosen.decision);
    Ok(())
}

/// Answer the web-egress question `decision_id`.
pub fn answer_web_approval(
    state: &mut AppState,
    decision_id: &str,
    answer: WebAnswer,
) -> Result<(), Refused> {
    let Some(gate) = state
        .web_approval
        .as_ref()
        .filter(|g| g.decision_id == decision_id)
    else {
        return Err(Refused::Stale);
    };
    if answer == WebAnswer::Deny {
        crate::app::resolve_web_approval(state, WebApprovalDecision::Deny);
        return Ok(());
    }
    if answer == WebAnswer::Always && !state.caps.persistent_answers {
        return Err(Refused::NotAllowed);
    }
    if !gate.armed() {
        return Err(Refused::NotArmed);
    }
    match answer {
        WebAnswer::Once => crate::app::resolve_web_approval(state, WebApprovalDecision::AllowOnce),
        WebAnswer::Session => {
            crate::app::resolve_web_approval(state, WebApprovalDecision::AllowSession)
        }
        // Saving to settings shows the exact line first; the second step saves
        // it (R-PERM.3.5).
        WebAnswer::Always if gate.confirm_always => {
            crate::app::resolve_web_approval(state, WebApprovalDecision::AllowAlways)
        }
        WebAnswer::Always => {
            if let Some(gate) = state.web_approval.as_mut() {
                gate.confirm_always = true;
            }
            return Err(Refused::NeedsConfirmation);
        }
        WebAnswer::Deny => unreachable!("handled above"),
    }
    Ok(())
}

/// Answer the question about a refused link `decision_id` (SPEC R-LINK.6).
///
/// The rules every grant question keeps: an answer it does not offer is
/// refused by name; deny is taken at once; anything else waits until the
/// question was shown and read (R-PERM.3.5); a saving answer needs a session
/// that may save (R-GUI.9) and a second press of the same key after the exact
/// line it writes is on screen (R-PERM.3.5).
pub fn answer_link_ask(
    state: &mut AppState,
    decision_id: &str,
    choice: LinkChoice,
) -> Result<(), Refused> {
    let Some(gate) = state
        .link_ask
        .as_ref()
        .filter(|g| g.decision_id == decision_id)
    else {
        return Err(Refused::Stale);
    };
    if !gate.choices.contains(&choice) {
        return Err(Refused::NotOffered);
    }
    if choice == LinkChoice::Deny {
        crate::app::resolve_link_ask(state, choice);
        return Ok(());
    }
    let saving = gate.ask.save_line(choice).is_some();
    if saving && !state.caps.persistent_answers {
        return Err(Refused::NotAllowed);
    }
    if !gate.armed() {
        return Err(Refused::NotArmed);
    }
    if saving && gate.confirm != Some(choice) {
        if let Some(gate) = state.link_ask.as_mut() {
            gate.confirm = Some(choice);
        }
        return Err(Refused::NeedsConfirmation);
    }
    crate::app::resolve_link_ask(state, choice);
    Ok(())
}

/// Answer the chat's tool-approval gate for `op_id`.
///
/// The rules every question keeps (SPEC R24.10.4, root R-PERM.3.5): rejecting
/// is taken at once; what this session may do is answered before anything
/// about timing; a granting answer waits until the question could be read;
/// and "always", which is saved to settings, is taken on a second press after
/// the question has said what it saves.
pub fn answer_tool_approval(
    state: &mut AppState,
    op_id: &str,
    answer: ToolAnswer,
) -> Result<(), Refused> {
    let Some(gate) = state.approval.as_ref().filter(|g| g.op_id == op_id) else {
        return Err(Refused::Stale);
    };
    if answer == ToolAnswer::Reject {
        crate::app::resolve_approval(state, false);
        return Ok(());
    }
    if answer == ToolAnswer::Always && !state.caps.persistent_answers {
        return Err(Refused::NotAllowed);
    }
    // Typed ahead, not read: it answers nothing.
    if !gate.armed() {
        return Err(Refused::NotArmed);
    }
    match answer {
        ToolAnswer::Once => crate::app::resolve_approval(state, true),
        ToolAnswer::Always if gate.confirm_always => crate::app::resolve_approval_always(state),
        ToolAnswer::Always => {
            if let Some(gate) = state.approval.as_mut() {
                gate.confirm_always = true;
            }
            return Err(Refused::NeedsConfirmation);
        }
        ToolAnswer::Reject => unreachable!("handled above"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Capabilities, GRANT_ARMING_DELAY, ScopeGrantGate, WebApprovalGate};
    use ahma_common::config::ScopeAccess;
    use ahma_common::grant_prompt::options_for;
    use ahma_common::scope_grant::{GrantReason, ScopeGrantRequest};

    fn gui_caps() -> Capabilities {
        Capabilities {
            host_commands: false,
            persistent_answers: false,
            wait_for_presentation: true,
            terminal_views: false,
            commands: crate::state::CommandPolicy::Only {
                allow: &[],
                refused: &[],
            },
        }
    }

    fn state(caps: Capabilities) -> AppState {
        let mut state = AppState::new("http://127.0.0.1:9", "HTTP", true);
        state.surface = ahma_common::hub::Surface::Web;
        state.caps = caps;
        state
    }

    fn request(id: &str) -> ScopeGrantRequest {
        ScopeGrantRequest {
            decision_id: id.into(),
            path: std::path::PathBuf::from("/opt/cache"),
            access: ScopeAccess::Rw,
            reason: GrantReason::StderrHeuristic,
            tool: Some("cargo".into()),
            context: Default::default(),
        }
    }

    /// A question on screen in `state`, shown to nobody yet when the session
    /// waits for presentation.
    fn ask(state: &mut AppState, id: &str) {
        let mut gate = ScopeGrantGate::from_request(request(id));
        gate.restart_arming(state.caps.wait_for_presentation);
        state.scope_grant = Some(gate);
    }

    /// The value of the first option offered that is `saving` or not.
    fn option(saving: bool) -> String {
        options_for(GrantReason::StderrHeuristic)
            .into_iter()
            .find(|o| {
                o.decision != GrantDecision::Deny && o.decision.tier().is_persistent() == saving
            })
            .expect("the question offers such an answer")
            .value
            .to_string()
    }

    /// Let a question that was shown be read.
    fn read(state: &mut AppState) {
        let gate = state.scope_grant.as_mut().unwrap();
        gate.shown_at = std::time::Instant::now() - GRANT_ARMING_DELAY * 2;
    }

    fn answer(state: &mut AppState, id: &str, option: &str) -> Result<(), Refused> {
        apply(
            state,
            Intent::AnswerScopeGrant {
                decision_id: id.into(),
                option: option.into(),
            },
        )
    }

    /// The question an answer names must be the one on screen: one that was
    /// replaced, answered elsewhere or never existed changes nothing and
    /// leaves the real one waiting.
    #[test]
    fn an_answer_for_a_question_not_on_screen_is_ignored() {
        let mut state = state(Capabilities::terminal());
        ask(&mut state, "real");
        read(&mut state);
        assert_eq!(
            answer(&mut state, "ghost", &option(false)),
            Err(Refused::Stale)
        );
        assert!(state.scope_grant.is_some(), "the real question still waits");
        assert_eq!(
            apply(
                &mut state,
                Intent::ToggleScopeGrantDetail {
                    decision_id: "ghost".into()
                }
            ),
            Err(Refused::Stale)
        );
        assert_eq!(
            answer_web_approval(&mut state, "ghost", WebAnswer::Deny),
            Err(Refused::Stale)
        );
        assert_eq!(
            answer_tool_approval(&mut state, "ghost", ToolAnswer::Once),
            Err(Refused::Stale)
        );
    }

    /// An answer the question does not offer is refused by name, whatever
    /// string a surface sends.
    #[test]
    fn a_decision_the_question_does_not_offer_is_refused() {
        let mut state = state(Capabilities::terminal());
        ask(&mut state, "q");
        state.scope_grant.as_mut().unwrap().awaiting_presentation = false;
        read(&mut state);
        for bogus in ["root", "read-write-forever", "", "n; y"] {
            assert_eq!(answer(&mut state, "q", bogus), Err(Refused::NotOffered));
        }
        assert!(state.scope_grant.is_some());
    }

    /// A granting answer typed before the question could be read answers
    /// nothing; denying is never made to wait (R-PERM.3.5).
    #[test]
    fn a_grant_before_arming_is_swallowed_and_a_deny_is_not() {
        let mut state = state(Capabilities::terminal());
        ask(&mut state, "q");
        assert_eq!(
            answer(&mut state, "q", &option(false)),
            Err(Refused::NotArmed)
        );
        assert!(state.scope_grant.is_some());
        assert_eq!(answer(&mut state, "q", "deny"), Ok(()));
        assert!(state.scope_grant.is_none());
    }

    /// For a surface that reports what it showed, the delay does not start
    /// when the question arrived but when a surface says it is on screen
    /// (R-GUI.6): an unwatched question is never answerable.
    #[test]
    fn a_question_no_surface_has_shown_cannot_be_granted() {
        let mut state = state(gui_caps());
        ask(&mut state, "q");
        // However long it waited.
        state.scope_grant.as_mut().unwrap().shown_at =
            std::time::Instant::now() - GRANT_ARMING_DELAY * 100;
        assert_eq!(
            answer(&mut state, "q", &option(false)),
            Err(Refused::NotArmed)
        );

        // A report about another question starts nothing.
        report(
            &mut state,
            Report::GatePresented {
                decision_id: "other".into(),
            },
        );
        read(&mut state);
        assert_eq!(
            answer(&mut state, "q", &option(false)),
            Err(Refused::NotArmed)
        );

        // Reported shown: the delay starts now, and is still a delay.
        report(
            &mut state,
            Report::GatePresented {
                decision_id: "q".into(),
            },
        );
        assert_eq!(
            answer(&mut state, "q", &option(false)),
            Err(Refused::NotArmed),
            "shown a moment ago is not read yet"
        );
        read(&mut state);
        assert_eq!(answer(&mut state, "q", &option(false)), Ok(()));
    }

    /// Presenting again restarts nothing: a surface that keeps re-reporting
    /// cannot keep a question from becoming answerable, nor make it so sooner.
    #[test]
    fn presentation_counts_the_first_time_only() {
        let mut state = state(gui_caps());
        ask(&mut state, "q");
        let present = |state: &mut AppState| {
            report(
                state,
                Report::GatePresented {
                    decision_id: "q".into(),
                },
            )
        };
        present(&mut state);
        let first = state.scope_grant.as_ref().unwrap().shown_at;
        std::thread::sleep(std::time::Duration::from_millis(5));
        present(&mut state);
        assert_eq!(state.scope_grant.as_ref().unwrap().shown_at, first);
    }

    /// A session that may not save cannot, however the question is asked:
    /// the refusal comes before anything about timing.
    #[test]
    fn a_session_without_persistent_answers_cannot_save_one() {
        let mut state = state(gui_caps());
        ask(&mut state, "q");
        report(
            &mut state,
            Report::GatePresented {
                decision_id: "q".into(),
            },
        );
        read(&mut state);
        let saving = option(true);
        assert_eq!(answer(&mut state, "q", &saving), Err(Refused::NotAllowed));
        assert!(!state.scope_grant.as_ref().unwrap().show_detail);
        // The narrower answers are still its to give.
        assert_eq!(answer(&mut state, "q", &option(false)), Ok(()));
    }

    /// A saving answer shows the exact line it writes first, and is taken only
    /// after a surface reported that line whole on screen (R-PERM.3.5).
    #[test]
    fn a_saving_answer_waits_for_its_line_to_be_shown() {
        let mut state = state(Capabilities::terminal());
        ask(&mut state, "q");
        read(&mut state);
        let saving = option(true);

        // First press: the line is brought into view, nothing is saved.
        assert_eq!(
            answer(&mut state, "q", &saving),
            Err(Refused::SaveLineNotShown)
        );
        assert!(state.scope_grant.as_ref().unwrap().show_detail);
        // Pressing again without it having been shown still saves nothing.
        assert_eq!(
            answer(&mut state, "q", &saving),
            Err(Refused::SaveLineNotShown)
        );
        assert!(state.scope_grant.is_some());

        // A report about another question unlocks nothing.
        report(
            &mut state,
            Report::GateSaveLine {
                decision_id: "other".into(),
                visible: true,
            },
        );
        assert_eq!(
            answer(&mut state, "q", &saving),
            Err(Refused::SaveLineNotShown)
        );

        // Shown whole: the second press saves.
        report(
            &mut state,
            Report::GateSaveLine {
                decision_id: "q".into(),
                visible: true,
            },
        );
        assert_eq!(answer(&mut state, "q", &saving), Ok(()));
        assert!(state.scope_grant.is_none());
    }

    /// Hiding the detail takes the line off screen again: the report that it
    /// was visible is forgotten with it.
    #[test]
    fn the_save_line_report_is_forgotten_when_the_detail_is_toggled_away() {
        let mut state = state(Capabilities::terminal());
        ask(&mut state, "q");
        read(&mut state);
        let saving = option(true);
        let _ = answer(&mut state, "q", &saving);
        report(
            &mut state,
            Report::GateSaveLine {
                decision_id: "q".into(),
                visible: true,
            },
        );
        apply(
            &mut state,
            Intent::ToggleScopeGrantDetail {
                decision_id: "q".into(),
            },
        )
        .unwrap();
        assert_eq!(
            answer(&mut state, "q", &saving),
            Err(Refused::SaveLineNotShown)
        );
    }

    /// The "If you choose always" section of the question on screen, as the
    /// terminal and the page draw it.
    fn settings_section(state: &AppState) -> String {
        state
            .scope_grant
            .as_ref()
            .expect("a question is on screen")
            .prompt_body()
            .sections
            .into_iter()
            .find(|s| s.heading == "If you choose always")
            .expect("every question has the section")
            .body
    }

    /// The surface reports the settings section whole on screen.
    fn line_shown(state: &mut AppState, id: &str) {
        report(
            state,
            Report::GateSaveLine {
                decision_id: id.into(),
                visible: true,
            },
        );
    }

    /// R-PERM.3.4, R-PERM.3.5: the line a saving key shows is that answer's
    /// own. Read+write was asked for and no write was refused, so the minimum
    /// is read-only: the line used to say `access = "ro"` whatever was pressed,
    /// and a read-write answer then wrote `rw`.
    #[test]
    fn a_saving_key_shows_the_line_that_answer_writes() {
        let mut state = state(Capabilities::terminal());
        ask(&mut state, "q");
        read(&mut state);
        assert!(
            settings_section(&state).contains("access = \"ro\"\n"),
            "at rest: the narrowest always answer's row"
        );

        assert_eq!(
            answer(&mut state, "q", "read-write"),
            Err(Refused::SaveLineNotShown)
        );
        let section = settings_section(&state);
        assert!(section.contains("access = \"rw\"\n"), "{section}");
        assert!(!section.contains("access = \"ro\""), "{section}");
        assert!(!section.contains("expires_at"), "always: {section}");

        // A 24-hour answer also shows that it expires.
        assert_eq!(
            answer(&mut state, "q", "read-write-24h"),
            Err(Refused::SaveLineNotShown)
        );
        let section = settings_section(&state);
        assert!(section.contains("access = \"rw\"\n"), "{section}");
        assert!(section.contains("\nexpires_at = "), "{section}");
    }

    /// R-PERM.3.5: the second press must be the same answer. Read-write then
    /// read-write saves. Read-write then read-only saves nothing: it shows the
    /// read-only line, which has not been on screen, and needs its own second
    /// press. Before, the second key saved whatever it was, on the strength of
    /// a line shown for the first.
    #[test]
    fn only_a_second_press_of_the_same_saving_answer_saves() {
        let mut state = state(Capabilities::terminal());
        ask(&mut state, "same");
        read(&mut state);
        assert_eq!(
            answer(&mut state, "same", "read-write"),
            Err(Refused::SaveLineNotShown)
        );
        line_shown(&mut state, "same");
        assert_eq!(answer(&mut state, "same", "read-write"), Ok(()));
        assert!(state.scope_grant.is_none(), "saved by the second press");

        ask(&mut state, "other");
        read(&mut state);
        assert_eq!(
            answer(&mut state, "other", "read-write"),
            Err(Refused::SaveLineNotShown)
        );
        line_shown(&mut state, "other");
        assert_eq!(
            answer(&mut state, "other", "read-only"),
            Err(Refused::SaveLineNotShown),
            "another answer's line was shown, not this one's"
        );
        let gate = state.scope_grant.as_ref().expect("nothing was saved");
        assert_eq!(gate.save_line_for, Some(GrantDecision::GrantRo));
        assert!(
            !gate.view.get().save_line_visible,
            "the read-only line has not been drawn yet"
        );
        let section = settings_section(&state);
        assert!(section.contains("access = \"ro\"\n"), "{section}");
        assert!(!section.contains("access = \"rw\""), "{section}");

        // Going back is another change: read-write needs its line shown again.
        assert_eq!(
            answer(&mut state, "other", "read-write"),
            Err(Refused::SaveLineNotShown)
        );
        line_shown(&mut state, "other");
        assert_eq!(
            answer(&mut state, "other", "read-only"),
            Err(Refused::SaveLineNotShown)
        );

        // Its own line shown, its own second press: saved.
        line_shown(&mut state, "other");
        assert_eq!(answer(&mut state, "other", "read-only"), Ok(()));
        assert!(state.scope_grant.is_none());
    }

    /// `?` puts the section back to what every surface shows, so a saving key
    /// pressed before it starts over.
    #[test]
    fn toggling_the_detail_forgets_which_answers_line_was_shown() {
        let mut state = state(Capabilities::terminal());
        ask(&mut state, "q");
        read(&mut state);
        let _ = answer(&mut state, "q", "read-write");
        assert_eq!(
            state.scope_grant.as_ref().unwrap().save_line_for,
            Some(GrantDecision::GrantRw)
        );
        apply(
            &mut state,
            Intent::ToggleScopeGrantDetail {
                decision_id: "q".into(),
            },
        )
        .unwrap();
        assert_eq!(state.scope_grant.as_ref().unwrap().save_line_for, None);
        assert!(settings_section(&state).contains("access = \"ro\"\n"));
    }

    fn op(id: &str) -> crate::state::Operation {
        crate::state::Operation::new(id, "run_terminal_command", crate::state::OpStatus::Running)
    }

    /// Showing output is a toggle on an operation that exists; one that is gone
    /// is stale, not a no-op that looks like it worked.
    #[test]
    fn an_operations_output_is_shown_and_hidden_by_name() {
        let mut state = state(Capabilities::terminal());
        state.operations.push(op("a"));
        let key = |id: &str| OpKey {
            id: id.into(),
            instance_id: None,
        };
        assert_eq!(
            apply(&mut state, Intent::ToggleOpOutput { op: key("a") }),
            Ok(())
        );
        assert_eq!(state.expanded_op.as_deref(), Some("a"));
        assert_eq!(
            apply(&mut state, Intent::ToggleOpOutput { op: key("a") }),
            Ok(())
        );
        assert_eq!(state.expanded_op, None);
        assert_eq!(
            apply(&mut state, Intent::ToggleOpOutput { op: key("gone") }),
            Err(Refused::Stale)
        );
    }

    #[test]
    fn one_section_is_open_at_a_time_and_none_closes_it() {
        let mut state = state(Capabilities::terminal());
        let open = |state: &mut AppState, key: Option<&str>| {
            apply(
                state,
                Intent::OpenSection {
                    key: key.map(str::to_string),
                },
            )
            .unwrap()
        };
        open(&mut state, Some("s1"));
        assert_eq!(state.open_section.as_deref(), Some("s1"));
        open(&mut state, Some("s2"));
        assert_eq!(state.open_section.as_deref(), Some("s2"), "one at a time");
        open(&mut state, Some("s2"));
        assert_eq!(state.open_section, None, "the open one again closes it");
        open(&mut state, Some("s1"));
        open(&mut state, None);
        assert_eq!(state.open_section, None);
        open(&mut state, None);
        assert_eq!(state.open_section, None, "closing nothing is fine");
    }

    fn close(state: &mut AppState, id: &str) -> Result<(), Refused> {
        apply(state, Intent::CloseDialog { id: id.into() })
    }

    #[test]
    fn a_dialog_is_closed_by_its_name_and_only_while_it_is_the_one_open() {
        use crate::state::ModalState;
        let mut state = state(Capabilities::terminal());
        assert_eq!(open_dialog(&state), None);
        assert_eq!(
            close(&mut state, "help"),
            Err(Refused::Stale),
            "nothing is open"
        );

        state.modal = ModalState::Help;
        state.help_scroll = 7;
        assert_eq!(open_dialog(&state), Some(Dialog::Help));
        assert_eq!(
            close(&mut state, "intro"),
            Err(Refused::Stale),
            "a close meant for another dialog"
        );
        assert!(matches!(state.modal, ModalState::Help), "still open");
        assert_eq!(close(&mut state, "help"), Ok(()));
        assert!(matches!(state.modal, ModalState::None));
        assert_eq!(state.help_scroll, 0, "it opens at the top next time");
        assert_eq!(
            close(&mut state, "help"),
            Err(Refused::Stale),
            "closed once"
        );

        state.modal = ModalState::Intro {
            selected: 2,
            expanded: true,
        };
        assert_eq!(open_dialog(&state), Some(Dialog::Intro));
        assert_eq!(close(&mut state, "intro"), Ok(()));
        assert_eq!(open_dialog(&state), None);
    }

    #[test]
    fn the_scope_window_is_a_dialog_shown_after_one_that_takes_the_screen() {
        use crate::state::ModalState;
        let mut state = state(Capabilities::terminal());
        state.scope_window_open = true;
        assert_eq!(open_dialog(&state), Some(Dialog::Scope));

        state.modal = ModalState::Help;
        assert_eq!(open_dialog(&state), Some(Dialog::Help), "one at a time");
        assert_eq!(close(&mut state, "scope"), Err(Refused::Stale));
        assert_eq!(close(&mut state, "help"), Ok(()));
        assert!(state.scope_window_open, "closing one leaves the other");

        assert_eq!(open_dialog(&state), Some(Dialog::Scope));
        assert_eq!(close(&mut state, "scope"), Ok(()));
        assert!(!state.scope_window_open);
        assert_eq!(open_dialog(&state), None);
    }

    fn choose(state: &mut AppState, id: &str, value: &str) -> Result<(), Refused> {
        apply(
            state,
            Intent::ChooseInDialog {
                id: id.into(),
                value: value.into(),
            },
        )
    }

    fn with_two_providers(mut state: AppState) -> AppState {
        use ahma_llm_monitor::LocalProvider;
        state.available_providers = vec![
            LocalProvider {
                name: "ollama".into(),
                base_url: "http://127.0.0.1:11434".into(),
                models: vec!["llama3".into(), "qwen".into()],
            },
            LocalProvider {
                name: "lmstudio".into(),
                base_url: "http://127.0.0.1:1234".into(),
                models: vec!["phi".into()],
            },
        ];
        state.current_provider_url = Some("http://127.0.0.1:11434".into());
        state.llm_selection = Some(crate::state::LlmSelection::named("ollama", "llama3"));
        state
    }

    #[test]
    fn a_model_is_chosen_by_naming_its_row() {
        use crate::state::ModalState;
        let mut state = with_two_providers(state(Capabilities::terminal()));
        crate::app::submit_text(&mut state, "/model".into());
        assert_eq!(open_dialog(&state), Some(Dialog::Model));
        let (title, rows) = open_picker(&state).expect("a picker");
        assert_eq!(title, "Select model");
        let shown: Vec<_> = rows.iter().map(|r| (r.value.as_str(), r.current)).collect();
        assert_eq!(
            shown,
            [
                ("ollama / llama3", true),
                ("ollama / qwen", false),
                ("lmstudio / phi", false),
            ],
            "every row, and the one in use is marked"
        );

        assert_eq!(
            choose(&mut state, "provider", "lmstudio / phi"),
            Err(Refused::Stale),
            "meant for another dialog"
        );
        assert_eq!(
            choose(&mut state, "model", "lmstudio / gpt-9"),
            Err(Refused::NotOffered),
            "not a row of this list"
        );
        assert!(
            matches!(state.modal, ModalState::ModelPicker(_)),
            "still open"
        );
        assert_eq!(state.selected_model(), "llama3", "and nothing changed");

        assert_eq!(choose(&mut state, "model", "lmstudio / phi"), Ok(()));
        assert_eq!(state.selected_model(), "phi");
        assert_eq!(
            state.current_provider_url.as_deref(),
            Some("http://127.0.0.1:1234")
        );
        assert_eq!(open_dialog(&state), None, "choosing closes it");
        assert_eq!(
            choose(&mut state, "model", "ollama / qwen"),
            Err(Refused::Stale),
            "chosen once"
        );
    }

    #[test]
    fn a_provider_is_chosen_by_naming_its_row_and_a_picker_can_be_closed_instead() {
        let mut state = with_two_providers(state(Capabilities::terminal()));
        crate::app::submit_text(&mut state, "/provider".into());
        assert_eq!(open_dialog(&state), Some(Dialog::Provider));
        let (title, rows) = open_picker(&state).expect("a picker");
        assert_eq!(title, "Select provider");
        assert_eq!(rows.len(), 2);
        assert!(rows[0].value.starts_with("ollama  http://127.0.0.1:11434"));
        assert_eq!(
            rows.iter().map(|r| r.current).collect::<Vec<_>>(),
            [true, false]
        );

        assert_eq!(close(&mut state, "provider"), Ok(()));
        assert_eq!(open_dialog(&state), None);
        assert_eq!(
            state.current_provider_url.as_deref(),
            Some("http://127.0.0.1:11434"),
            "closing chooses nothing"
        );

        crate::app::submit_text(&mut state, "/provider".into());
        let (_, rows) = open_picker(&state).unwrap();
        let lmstudio = rows[1].value.clone();
        assert_eq!(choose(&mut state, "provider", &lmstudio), Ok(()));
        assert_eq!(
            state.current_provider_url.as_deref(),
            Some("http://127.0.0.1:1234")
        );
        assert_eq!(open_dialog(&state), None);
    }

    #[test]
    fn a_dialog_that_only_informs_has_nothing_to_choose() {
        use crate::state::ModalState;
        let mut state = state(Capabilities::terminal());
        state.modal = ModalState::Help;
        assert_eq!(open_picker(&state), None);
        assert_eq!(
            choose(&mut state, "help", "/model"),
            Err(Refused::NotOffered)
        );
        assert!(matches!(state.modal, ModalState::Help));
    }

    /// The terminal has overlays only it draws. A surface that draws dialogs
    /// from data is told of none, and cannot close one by guessing a name.
    #[test]
    fn an_overlay_only_the_terminal_draws_is_not_a_dialog() {
        use crate::state::ModalState;
        let mut state = state(Capabilities::terminal());
        state.modal = ModalState::LogFiles { selected: 0 };
        assert_eq!(open_dialog(&state), None);
        for id in ["help", "intro", "scope", "log-files", ""] {
            assert_eq!(close(&mut state, id), Err(Refused::Stale), "{id:?}");
        }
        assert!(matches!(state.modal, ModalState::LogFiles { .. }));
    }

    #[test]
    fn the_project_filter_toggles() {
        let mut state = state(Capabilities::terminal());
        assert!(!state.show_all_projects);
        apply(&mut state, Intent::ToggleProjectFilter).unwrap();
        assert!(state.show_all_projects);
        apply(&mut state, Intent::ToggleProjectFilter).unwrap();
        assert!(!state.show_all_projects);
    }

    /// A surface that cannot show the terminal's model-setup wizard is not sent
    /// into it: with no model, chatting says what to do, and nothing opens.
    #[test]
    fn chatting_with_a_window_without_a_model_points_at_the_terminal() {
        let mut gui = state(gui_caps());
        assert!(gui.llm_selection.is_none());
        assert_eq!(
            apply(&mut gui, Intent::ChatWith { key: "w".into() }),
            Err(Refused::NotAllowed)
        );
        assert!(!gui.modal.is_open(), "no wizard opened");
        assert!(gui.chat.entries().iter().any(|e| matches!(e,
            crate::state::ChatEntry::Assistant { content, .. } if content.contains("ahma tui"))));
    }

    fn gui_with_a_model() -> AppState {
        let mut gui = state(gui_caps());
        gui.llm_selection = Some(crate::state::LlmSelection::named("p", "m"));
        gui
    }

    fn said(state: &mut AppState, text: &str) {
        state.chat.push(crate::state::ChatEntry::Assistant {
            content: text.to_string(),
            streaming: false,
        });
    }

    fn says(state: &AppState, text: &str) -> bool {
        state.chat.entries().iter().any(
            |e| matches!(e, crate::state::ChatEntry::Assistant { content, .. } if content == text),
        )
    }

    /// Pointing chat at a window is a request that names its target (SPEC
    /// R-UI.3, R-UI.8). A double click sends it twice, and so do two tabs: as
    /// a toggle the second one undid the first and left the human typing to
    /// ahma while the page had just said otherwise.
    #[test]
    fn pointing_chat_at_the_window_already_chosen_changes_nothing() {
        let mut gui = gui_with_a_model();
        apply(&mut gui, Intent::ChatWith { key: "w".into() }).unwrap();
        assert_eq!(gui.active_target_instance.as_deref(), Some("w"));
        said(&mut gui, "from w");

        apply(&mut gui, Intent::ChatWith { key: "w".into() }).unwrap();
        assert_eq!(
            gui.active_target_instance.as_deref(),
            Some("w"),
            "not a toggle"
        );
        assert!(says(&gui, "from w"), "the same conversation is still shown");

        apply(&mut gui, Intent::ChatWith { key: "x".into() }).unwrap();
        assert_eq!(gui.active_target_instance.as_deref(), Some("x"));
        assert!(
            !says(&gui, "from w"),
            "each window has its own conversation"
        );
    }

    /// The way back to ahma is its own request, not "the same window again".
    /// Each conversation is kept for when it is returned to.
    #[test]
    fn chat_goes_back_to_ahma_when_asked_and_keeps_each_conversation() {
        let mut gui = gui_with_a_model();
        said(&mut gui, "from ahma");
        apply(&mut gui, Intent::ChatWith { key: "w".into() }).unwrap();
        said(&mut gui, "from w");

        apply(&mut gui, Intent::ChatWithAhma).unwrap();
        assert_eq!(gui.active_target_instance, None);
        assert!(says(&gui, "from ahma") && !says(&gui, "from w"));
        // Already there: nothing to do, and no error for asking.
        apply(&mut gui, Intent::ChatWithAhma).unwrap();
        assert_eq!(gui.active_target_instance, None);
        assert!(says(&gui, "from ahma"));

        apply(&mut gui, Intent::ChatWith { key: "w".into() }).unwrap();
        assert!(says(&gui, "from w") && !says(&gui, "from ahma"));
    }

    /// A reply streams into the conversation on screen. Moving under it would
    /// pour one window's answer into another's, so the move is refused, with
    /// a reason the surface can say where the human asked (the terminal says
    /// it in its footer, which a page does not have).
    #[test]
    fn who_chat_goes_to_does_not_change_under_a_reply_that_is_coming() {
        let mut gui = gui_with_a_model();
        apply(&mut gui, Intent::ChatWith { key: "w".into() }).unwrap();
        gui.turn = Some(crate::state::ChatTurn::new(Some("w".into())));

        assert_eq!(
            apply(&mut gui, Intent::ChatWith { key: "x".into() }),
            Err(Refused::TurnRunning)
        );
        assert_eq!(
            apply(&mut gui, Intent::ChatWithAhma),
            Err(Refused::TurnRunning)
        );
        assert_eq!(gui.active_target_instance.as_deref(), Some("w"));
        // Asking for where chat already is, is still answered yes.
        apply(&mut gui, Intent::ChatWith { key: "w".into() }).unwrap();

        gui.turn = None;
        apply(&mut gui, Intent::ChatWithAhma).unwrap();
        assert_eq!(gui.active_target_instance, None);
    }

    fn op_of(instance: &str, id: &str, title: &str) -> crate::state::Operation {
        let mut op = crate::state::Operation::new(
            id,
            "run_terminal_command",
            crate::state::OpStatus::Failed,
        );
        op.instance_id = Some(instance.to_string());
        op.title = Some(title.to_string());
        op
    }

    fn key_of(instance: &str, id: &str) -> OpKey {
        OpKey {
            id: id.to_string(),
            instance_id: Some(instance.to_string()),
        }
    }

    fn asked(state: &AppState) -> Vec<String> {
        state
            .chat
            .entries()
            .iter()
            .filter_map(|e| match e {
                crate::state::ChatEntry::User { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    /// "Ask about this" on a row names the row (SPEC R-UI.9). Operation ids
    /// are unique only per instance: by id alone the question was about
    /// whichever window's command came first.
    #[test]
    fn asking_about_an_operation_names_it_and_asks_ahma() {
        let mut gui = gui_with_a_model();
        gui.current_provider_url = Some("http://127.0.0.1:9/v1".into());
        gui.operations = vec![
            op_of("a", "op_1", "cargo build"),
            op_of("b", "op_1", "npm test"),
        ];
        // Chat is with a window: the question still goes to ahma, and the
        // surface is shown that it did.
        apply(&mut gui, Intent::ChatWith { key: "a".into() }).unwrap();

        apply(
            &mut gui,
            Intent::AskAbout {
                op: key_of("b", "op_1"),
            },
        )
        .unwrap();

        assert_eq!(gui.active_target_instance, None, "ahma is asked");
        let asked = asked(&gui);
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert!(
            asked[0].contains("npm test"),
            "the row that was pressed: {asked:?}"
        );
        assert!(asked[0].contains("op_1"), "{asked:?}");
        assert!(gui.turn.is_some(), "a reply is coming");
    }

    #[test]
    fn asking_about_an_operation_waits_for_the_reply_that_is_coming() {
        let mut gui = gui_with_a_model();
        gui.current_provider_url = Some("http://127.0.0.1:9/v1".into());
        gui.operations = vec![op_of("a", "op_1", "cargo build")];
        gui.turn = Some(crate::state::ChatTurn::new(None));

        assert_eq!(
            apply(
                &mut gui,
                Intent::AskAbout {
                    op: key_of("a", "op_1")
                }
            ),
            Err(Refused::TurnRunning)
        );
        assert!(asked(&gui).is_empty(), "nothing is added under the reply");
    }

    #[test]
    fn asking_about_an_operation_that_is_gone_or_with_no_model_says_so() {
        let mut gui = gui_with_a_model();
        gui.current_provider_url = Some("http://127.0.0.1:9/v1".into());
        assert_eq!(
            apply(
                &mut gui,
                Intent::AskAbout {
                    op: key_of("a", "op_1")
                }
            ),
            Err(Refused::Nothing)
        );
        assert!(gui.chat.is_empty());

        let mut gui = state(gui_caps());
        gui.operations = vec![op_of("a", "op_1", "cargo build")];
        assert_eq!(
            apply(
                &mut gui,
                Intent::AskAbout {
                    op: key_of("a", "op_1")
                }
            ),
            Err(Refused::NotAllowed)
        );
        assert!(asked(&gui).is_empty());
        assert!(
            !gui.chat.is_empty(),
            "and the page is told where a model is set"
        );
        assert!(gui.turn.is_none());
    }

    fn web_gate(state: &mut AppState, id: &str) {
        let mut gate =
            WebApprovalGate::from_request(ahma_common::web_approval::WebApprovalRequest {
                decision_id: id.into(),
                domain: "example.com".into(),
                url: "https://example.com/x".into(),
                tool: Some("fetch_webpage".into()),
            });
        gate.restart_arming(state.caps.wait_for_presentation);
        state.web_approval = Some(gate);
    }

    /// Web egress: always needs a session that may save and a second step;
    /// everything but denying waits to be read.
    #[test]
    fn a_web_question_is_taken_only_when_read_and_only_as_far_as_the_session_may() {
        let mut gui = state(gui_caps());
        web_gate(&mut gui, "w");
        assert_eq!(
            answer_web_approval(&mut gui, "w", WebAnswer::Session),
            Err(Refused::NotArmed)
        );
        report(
            &mut gui,
            Report::GatePresented {
                decision_id: "w".into(),
            },
        );
        gui.web_approval.as_mut().unwrap().shown_at =
            std::time::Instant::now() - GRANT_ARMING_DELAY * 2;
        assert_eq!(
            answer_web_approval(&mut gui, "w", WebAnswer::Always),
            Err(Refused::NotAllowed)
        );
        assert!(!gui.web_approval.as_ref().unwrap().confirm_always);
        assert_eq!(
            answer_web_approval(&mut gui, "w", WebAnswer::Session),
            Ok(())
        );

        let mut terminal = state(Capabilities::terminal());
        web_gate(&mut terminal, "w");
        terminal.web_approval.as_mut().unwrap().shown_at =
            std::time::Instant::now() - GRANT_ARMING_DELAY * 2;
        assert_eq!(
            answer_web_approval(&mut terminal, "w", WebAnswer::Always),
            Err(Refused::NeedsConfirmation)
        );
        assert!(
            terminal.web_approval.is_some(),
            "the first step saves nothing"
        );
        assert_eq!(
            answer_web_approval(&mut terminal, "w", WebAnswer::Always),
            Ok(())
        );
    }

    /// Denying a web question never waits.
    #[test]
    fn denying_a_web_question_is_immediate() {
        let mut gui = state(gui_caps());
        web_gate(&mut gui, "w");
        assert_eq!(answer_web_approval(&mut gui, "w", WebAnswer::Deny), Ok(()));
        assert!(gui.web_approval.is_none());
    }

    fn tool_gate(state: &mut AppState, read: bool) {
        let mut gate = crate::state::ApprovalGate::new("op1", "list_dir", "list the folder");
        if read {
            gate.shown_at = std::time::Instant::now() - GRANT_ARMING_DELAY * 2;
        }
        state.approval = Some(gate);
    }

    /// A granting key typed in the moment a tool approval appears was typed
    /// for something else (SPEC R24.10.4): it answers nothing. Rejecting
    /// grants nothing and is taken at once.
    #[test]
    fn a_tool_approval_is_not_granted_before_it_could_be_read() {
        let mut state = state(Capabilities::terminal());
        tool_gate(&mut state, false);
        for answer in [ToolAnswer::Once, ToolAnswer::Always] {
            assert_eq!(
                answer_tool_approval(&mut state, "op1", answer),
                Err(Refused::NotArmed),
                "{answer:?}"
            );
            assert!(state.approval.is_some(), "{answer:?}: still asked");
        }
        assert_eq!(
            answer_tool_approval(&mut state, "op1", ToolAnswer::Reject),
            Ok(())
        );
        assert!(state.approval.is_none());

        tool_gate(&mut state, true);
        assert_eq!(
            answer_tool_approval(&mut state, "op1", ToolAnswer::Once),
            Ok(())
        );
        assert!(state.approval.is_none(), "read, so once is taken");
    }

    /// A surface that reports what it shows holds a tool approval to the
    /// report, as it does every other question (root R-GUI.6): one no surface
    /// has shown cannot be approved however long it waited, and its delay
    /// starts when one says it is on screen.
    #[test]
    fn a_tool_approval_waits_for_a_surface_that_reports_showing_it() {
        let mut caps = Capabilities::terminal();
        caps.wait_for_presentation = true;
        let mut state = state(caps);
        let long_ago = || std::time::Instant::now() - GRANT_ARMING_DELAY * 2;
        state.request_approval(
            crate::state::ApprovalGate::new("op1", "list_dir", "list the folder"),
            None,
        );
        state.approval.as_mut().unwrap().shown_at = long_ago();
        assert_eq!(
            answer_tool_approval(&mut state, "op1", ToolAnswer::Once),
            Err(Refused::NotArmed),
            "raised long ago, shown to nobody"
        );

        report(
            &mut state,
            Report::GatePresented {
                decision_id: "op1".into(),
            },
        );
        assert_eq!(
            answer_tool_approval(&mut state, "op1", ToolAnswer::Once),
            Err(Refused::NotArmed),
            "shown this moment"
        );
        state.approval.as_mut().unwrap().shown_at = long_ago();
        assert_eq!(
            answer_tool_approval(&mut state, "op1", ToolAnswer::Once),
            Ok(())
        );
        assert!(state.approval.is_none());
    }

    /// "Always allow" is saved to settings, so one press never saves it: the
    /// first says what it would save, and the second saves.
    #[test]
    fn always_allow_for_a_tool_is_saved_on_the_second_press() {
        let workspace = tempfile::tempdir().expect("a workspace");
        let mut state = state(Capabilities::terminal());
        state.workspace = workspace.path().display().to_string();
        let saved = |ws: &std::path::Path| {
            ahma_core::approvals::grant_status(ws, "list_dir")
                == ahma_core::approvals::GrantStatus::ApprovedHere
        };
        tool_gate(&mut state, true);

        assert_eq!(
            answer_tool_approval(&mut state, "op1", ToolAnswer::Always),
            Err(Refused::NeedsConfirmation)
        );
        let gate = state.approval.as_ref().expect("still asked");
        assert!(gate.confirm_always, "and it says what a second press saves");
        assert!(!saved(workspace.path()), "nothing was saved");

        assert_eq!(
            answer_tool_approval(&mut state, "op1", ToolAnswer::Always),
            Ok(())
        );
        assert!(state.approval.is_none());
        assert!(saved(workspace.path()), "the second press saved it");
    }

    /// Always-allow for a tool persists, so a session that may not save
    /// cannot give it; once and reject are its to give.
    #[test]
    fn always_allow_for_a_tool_needs_a_session_that_may_save() {
        let mut gui = state(gui_caps());
        // Not yet readable: what the session may do is answered first, so it
        // learns nothing about timing from an answer it could not give.
        tool_gate(&mut gui, false);
        assert_eq!(
            answer_tool_approval(&mut gui, "op1", ToolAnswer::Always),
            Err(Refused::NotAllowed)
        );
        tool_gate(&mut gui, true);
        assert_eq!(
            answer_tool_approval(&mut gui, "op1", ToolAnswer::Always),
            Err(Refused::NotAllowed)
        );
        assert!(gui.approval.is_some());
        assert_eq!(
            answer_tool_approval(&mut gui, "op1", ToolAnswer::Once),
            Ok(())
        );
        assert!(gui.approval.is_none());
    }

    fn link_gate(state: &mut AppState, id_host: &str, local: bool) -> String {
        let ask = crate::harness_asks::HarnessLinkAsk {
            workspace: std::env::temp_dir().join("ws"),
            refusal: ahma_common::harness_asks::LinkRefusal {
                host: id_host.into(),
                shown: format!("https://{id_host}/x"),
                local,
                outside_egress: false,
                at: 1,
                harness_pid: Some(std::process::id()),
                command_digest: None,
            },
            harness_pid: std::process::id(),
        };
        let mut gate = crate::state::LinkAskGate::from_ask(ask);
        gate.restart_arming(state.caps.wait_for_presentation);
        let id = gate.decision_id.clone();
        state.link_ask = Some(gate);
        id
    }

    fn read_link(state: &mut AppState) {
        let gate = state.link_ask.as_mut().unwrap();
        gate.awaiting_presentation = false;
        gate.shown_at = std::time::Instant::now() - GRANT_ARMING_DELAY * 2;
    }

    fn link(state: &mut AppState, id: &str, choice: LinkChoice) -> Result<(), Refused> {
        apply(
            state,
            Intent::AnswerLinkAsk {
                decision_id: id.into(),
                choice,
            },
        )
    }

    /// SPEC R-LINK.6, R-PERM.3.5: a link question takes only an answer it
    /// offers ("this time" is not one, nor "any site" for a local site), only
    /// once read, and a saving one only on a second press of the same answer,
    /// after the exact line it writes is on screen. Deny never waits.
    #[test]
    fn a_link_question_takes_only_what_it_offers_once_read_and_confirmed() {
        let home = tempfile::tempdir().unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("AHMA_TEST_HOME", home.path()) };
        let mut state = state(Capabilities::terminal());
        let id = link_gate(&mut state, "github.com", false);
        assert_eq!(
            link(&mut state, "ghost", LinkChoice::Deny),
            Err(Refused::Stale)
        );
        assert_eq!(
            link(&mut state, &id, LinkChoice::Once),
            Err(Refused::NotOffered)
        );
        assert_eq!(
            link(&mut state, &id, LinkChoice::Session),
            Err(Refused::NotArmed)
        );
        read_link(&mut state);
        assert_eq!(
            link(&mut state, &id, LinkChoice::AlwaysSiteAllRepos),
            Err(Refused::NeedsConfirmation)
        );
        assert_eq!(
            state.link_ask.as_ref().unwrap().confirm,
            Some(LinkChoice::AlwaysSiteAllRepos),
            "the first press shows the line, saves nothing"
        );
        assert_eq!(
            link(&mut state, &id, LinkChoice::AlwaysSiteThisRepo),
            Err(Refused::NeedsConfirmation),
            "another saving answer is its own first press"
        );
        assert_eq!(
            link(&mut state, &id, LinkChoice::AlwaysSiteThisRepo),
            Ok(())
        );
        assert!(state.link_ask.is_none(), "answered");

        let id = link_gate(&mut state, "localhost", true);
        read_link(&mut state);
        assert_eq!(
            link(&mut state, &id, LinkChoice::AlwaysAnyThisRepo),
            Err(Refused::NotOffered),
            "any site never covers a local site"
        );
        assert_eq!(link(&mut state, &id, LinkChoice::Deny), Ok(()));
        assert!(state.link_ask.is_none());
    }

    /// SPEC R-GUI.9: a surface that may not save cannot give a lasting link
    /// answer, however it asks; this site for this session and deny are its.
    #[test]
    fn a_browser_surface_cannot_save_a_link_grant() {
        let home = tempfile::tempdir().unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe { std::env::set_var("AHMA_TEST_HOME", home.path()) };
        let mut gui = state(gui_caps());
        let id = link_gate(&mut gui, "github.com", false);
        report(
            &mut gui,
            Report::GatePresented {
                decision_id: id.clone(),
            },
        );
        gui.link_ask.as_mut().unwrap().shown_at =
            std::time::Instant::now() - GRANT_ARMING_DELAY * 2;
        for saving in [
            LinkChoice::AlwaysSiteThisRepo,
            LinkChoice::AlwaysSiteAllRepos,
            LinkChoice::AlwaysDomainThisRepo,
            LinkChoice::AlwaysAnyThisRepo,
        ] {
            assert_eq!(link(&mut gui, &id, saving), Err(Refused::NotAllowed));
            assert_eq!(link(&mut gui, &id, saving), Err(Refused::NotAllowed));
        }
        assert_eq!(link(&mut gui, &id, LinkChoice::Session), Ok(()));
        assert!(gui.link_ask.is_none());
    }
}
