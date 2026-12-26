//! What `/help` and `/intro` say on the page, in a browser tab or in ahma's
//! own window.
//!
//! The terminal's own help and tour name its keys (`i`, `c`, Tab) and commands
//! a browser session does not run, so showing them here would describe a
//! surface the reader is not using. These are the page's.
//!
//! Keep them short and true. The tests below hold every command named here to
//! one that runs in a browser session, or to a sentence that says where it is
//! run instead, so the text cannot drift into promising what is refused. The
//! window runs more than a tab does (SPEC R-DESK.4), so the text gives no
//! reason that is only a tab's: it says where, and the command list says why.

/// Where a browser session sends the human for what it does not do.
pub const TERMINAL: &str = "ahma tui";

/// The page's own controls, as `(what you press or see, what it does)`.
pub const HELP: &[(&str, &str)] = &[
    (
        "/",
        "Lists every command. The ones that do not run here say why.",
    ),
    (
        "@",
        "Lists this workspace's files as you type a name. Enter puts the highlighted file's \
         path in the message.",
    ),
    ("Enter", "Sends the message. Shift+Enter starts a new line."),
    ("Stop", "Ends the reply in progress."),
    (
        "Esc",
        "Closes this dialog, the command list or the file list.",
    ),
];

/// What the help says after the commands that run here.
pub const HELP_REST: &str =
    "The other commands are run in ahma tui. Type / to see each one, with why.";

/// One more control, where the session may run the host shell: ahma's own
/// window (SPEC R-DESK.4).
pub const HELP_HOST_SHELL: (&str, &str) = (
    "!",
    "Runs what follows in your shell, outside the sandbox. Its output is in the work list.",
);

/// One part of the tour: a line for someone in a hurry, and the detail.
pub struct Topic {
    pub title: &'static str,
    pub summary: &'static str,
    pub detail: &'static str,
}

/// `/intro` on the page.
pub const TOUR: &[Topic] = &[
    Topic {
        title: "What this is",
        summary: "Chat with a model you choose; its tools run in a sandbox locked to this folder.",
        detail: "The sandbox is enforced by the operating system (Seatbelt on macOS, Landlock on \
                 Linux), not by the model's good behaviour: a command simply cannot write outside \
                 the folder. Editors connected to ahma (Claude Code, Cursor, …) show their work \
                 here too, so this page is also where you watch and stop what they are doing.",
    },
    Topic {
        title: "Questions",
        summary: "A tool that needs a folder, a web address or your approval asks at the top of \
                  this page.",
        detail: "You can refuse, or allow it for now. An answer that is saved for next time is \
                 given in ahma tui, so this page never changes what ahma allows tomorrow. \
                 /scope shows what the sandbox allows now.",
    },
    Topic {
        title: "Chat",
        summary: "Type in the message box and press Enter. The line under the conversation says \
                  what the model is doing.",
        detail: "Stop ends a reply. Type @ where a word starts to list this workspace's files; \
                 choosing one puts its path in your message, and the model reads the file itself. \
                 /compact shrinks a long conversation, /resume brings back the saved one, and \
                 /clear empties it.",
    },
    Topic {
        title: "Models",
        summary: "/model switches model; /provider switches where models come from.",
        detail: "Ollama, LM Studio and llama-server on this machine are found by themselves. A \
                 model chosen here is used in this workspace, and your settings are not changed. \
                 Connecting a new provider with /connect is done in ahma tui or in ahma desktop.",
    },
    Topic {
        title: "Work",
        summary: "Everything ahma runs, for you or your editors, in one section per client.",
        detail: "Open a section to see its operations and their output. Cancel stops one. Chat \
                 with this window sends your next messages to that client's conversation.",
    },
    Topic {
        title: "Files",
        summary: "The Files panel lists this workspace's folders and opens a text file to read.",
        detail: "Markdown is drawn with its headings, lists and tables. Reading a file there \
                 shows it to you, not to the model. Hidden files and what .gitignore leaves out \
                 are not listed.",
    },
    Topic {
        title: "Commands",
        summary: "Type / to list every command.",
        detail: "The ones that do not run here are listed too, each with why and where \
                 it is done. /skills lists your Agent Skills; type / and a skill's name to run one.",
    },
    Topic {
        title: "When something is off",
        summary: "/doctor checks ahma and explains what it finds.",
        detail: "The dots in the header say whether the hub and the server answer, and the Log \
                 panel at the bottom is ahma's own log. Applying one of the doctor's fixes with \
                 /doctor fix is done in ahma tui.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    /// The page has the workspace's files in a panel (SPEC R-GUI.15); the
    /// tour says so, and that reading one there does not show it to a model.
    #[test]
    fn the_tour_says_where_the_files_are() {
        let files = TOUR.iter().find(|t| t.title == "Files");
        let files = files.expect("the tour has a Files topic");
        assert!(files.summary.contains("Files panel"), "{}", files.summary);
        assert!(
            files.detail.contains("not to the model"),
            "{}",
            files.detail
        );
    }

    /// The message box's `@` lists the workspace's files (SPEC R-GUI.17). The
    /// help names the key, and the tour says that a path is what goes in the
    /// message and that the model does the reading.
    #[test]
    fn the_help_and_the_tour_say_what_at_does() {
        let at = HELP.iter().find(|(key, _)| *key == "@");
        let (_, at) = at.expect("the help has a row for @");
        assert!(at.contains("files") && at.contains("path"), "{at}");
        let chat = TOUR.iter().find(|t| t.title == "Chat");
        let chat = chat.expect("the tour has a Chat topic");
        assert!(chat.detail.contains("Type @"), "{}", chat.detail);
        assert!(
            chat.detail.contains("reads the file itself"),
            "{}",
            chat.detail
        );
    }

    /// Every sentence the page's help and tour are made of.
    fn sentences() -> Vec<&'static str> {
        HELP.iter()
            .map(|(_, text)| *text)
            .chain([HELP_REST])
            .chain(TOUR.iter().flat_map(|t| [t.summary, t.detail]))
            .flat_map(|text| text.split(". "))
            .collect()
    }

    /// The slash commands a sentence names, each with the word after it, since
    /// a command's first argument can be what is refused (`/doctor fix`).
    fn named(sentence: &str) -> Vec<String> {
        let words: Vec<&str> = sentence
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|w| !w.is_empty())
            .collect();
        let trim = |w: &str| w.trim_end_matches(['.', ';', ':', ')']).to_string();
        words
            .iter()
            .enumerate()
            .filter(|(_, w)| w.starts_with('/') && w.len() > 1)
            .map(|(i, w)| match words.get(i + 1) {
                Some(next) => format!("{} {}", trim(w), trim(next)),
                None => trim(w),
            })
            .collect()
    }

    #[test]
    fn every_command_named_is_a_real_one() {
        let known = |head: &str| {
            ahma_tui::commands::COMMANDS
                .iter()
                .any(|c| c.usage.split(' ').next() == Some(head))
                || crate::policy::COMMANDS.iter().any(|rule| rule.head == head)
        };
        let mut seen = 0;
        for sentence in sentences() {
            for command in named(sentence) {
                let head = command.split(' ').next().unwrap();
                assert!(known(head), "{head} is not a command: {sentence:?}");
                seen += 1;
            }
        }
        assert!(seen > 8, "the scan found the commands ({seen})");
    }

    /// The text is read in a browser session: a command it names runs there,
    /// or the same sentence says it is run in the terminal.
    #[test]
    fn a_command_that_does_not_run_here_is_named_with_where_it_does() {
        let caps = crate::policy::capabilities();
        let mut sent_elsewhere = 0;
        for sentence in sentences() {
            for command in named(sentence) {
                if caps.allows_command(&command) {
                    continue;
                }
                assert!(
                    sentence.contains(TERMINAL),
                    "{command} is refused in a browser session, and this does not say where \
                     it is run: {sentence:?}"
                );
                sent_elsewhere += 1;
            }
        }
        assert!(
            sent_elsewhere >= 2,
            "/connect and /doctor fix are named, and sent to the terminal"
        );
    }

    /// The same text is read in ahma's own window, which runs more than a tab
    /// does (SPEC R-DESK.4). A command the window runs and a tab does not is
    /// named with the window too, so the sentence is not false where the
    /// window's human reads it.
    #[test]
    fn a_command_the_window_runs_is_not_sent_to_the_terminal_alone() {
        let tab = crate::policy::capabilities();
        let window = crate::policy::desktop_capabilities();
        let mut the_windows_too = 0;
        for sentence in sentences() {
            for command in named(sentence) {
                if tab.allows_command(&command) || !window.allows_command(&command) {
                    continue;
                }
                assert!(
                    sentence.contains("ahma desktop"),
                    "{command} runs in ahma's own window, and this sends it to the terminal \
                     alone: {sentence:?}"
                );
                the_windows_too += 1;
            }
        }
        assert!(the_windows_too >= 1, "/connect is one");
    }

    /// The terminal's keys are not the page's.
    #[test]
    fn the_page_is_not_told_the_terminals_keys() {
        for sentence in sentences() {
            for key in ["Press i", "Tab", "Ctrl-C", "!cmd", "Space"] {
                assert!(!sentence.contains(key), "{key}: {sentence:?}");
            }
        }
    }
}
