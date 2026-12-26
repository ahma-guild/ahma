//! The `@` file picker's model (SPEC R24.17): what is typed after `@`, the
//! files the worker found for it, and which answer still counts.
//!
//! Nothing here touches the filesystem or the message box. The files are
//! asked of the session's worker (`files_list` with a query, root SPEC
//! R26.7), one request at a time, and the box is given one piece of text when
//! the picker closes: the chosen path, or `@` and what was typed.

use std::path::{Path, PathBuf};

use crate::files::{Ask, Entry, Listing, one_line, printable};

/// Whether an `@` typed after `before` starts a file's name. `before` is the
/// cursor's line up to the cursor: it must be empty or end in white space, so
/// the `@` of `bob@example.com` is a character and nothing more.
pub fn opens_after(before: &str) -> bool {
    before.chars().next_back().is_none_or(char::is_whitespace)
}

/// How a file's path is written in a message: as the worker gave it (`/`
/// between its parts on every OS), between backticks when it holds white
/// space. `None` for a path that cannot be shown as it is, which is not
/// offered: what goes in the box must be what the row showed (SPEC R24.16.4).
pub fn written(path: &str) -> Option<String> {
    if path.is_empty() || one_line(path) != path {
        return None;
    }
    Some(if path.contains(char::is_whitespace) {
        format!("`{path}`")
    } else {
        path.to_string()
    })
}

/// What the picker draws.
#[derive(Debug, PartialEq, Eq)]
pub enum Shown<'a> {
    Files(Vec<&'a Entry>),
    /// Asked, nothing to list yet.
    Searching,
    /// The worker's own words for why not.
    Failed(&'a str),
    NoMatch,
}

/// What Enter does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Enter {
    /// Put this in the message.
    Insert(String),
    /// A search is on its way and nothing is listed: do nothing.
    Wait,
    /// There is nothing to choose: the key is the box's.
    Pass,
}

/// What Backspace did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Backspace {
    /// It took the `@` itself: the picker is over, and nothing was typed.
    Closed,
    /// It took a character, and this is what to ask, if anything.
    Edited(Option<Ask>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MentionPicker {
    root: PathBuf,
    /// What was typed after `@`. Never holds white space.
    query: String,
    /// The files last found that can be written in a message.
    found: Vec<Entry>,
    /// More files matched than were sent.
    pub more: bool,
    why: Option<String>,
    /// The one request on its way, and the text it asked for.
    asked: Option<(u64, String)>,
    /// The highlighted row of [`Self::rows`].
    pub selected: usize,
}

impl MentionPicker {
    /// Open on the workspace `root`, asking for its files.
    pub fn open(root: &Path) -> (Self, Ask) {
        let mut picker = Self {
            root: root.to_path_buf(),
            query: String::new(),
            found: Vec::new(),
            more: false,
            why: None,
            asked: None,
            selected: 0,
        };
        let ask = picker.ask();
        (picker, ask)
    }

    fn ask(&mut self) -> Ask {
        let ask = Ask::search(&self.root, &self.query);
        self.asked = Some((ask.id, self.query.clone()));
        ask
    }

    /// One search at a time: what is typed while one is on its way is asked
    /// for when it answers ([`Self::answer`]).
    fn ask_if_idle(&mut self) -> Option<Ask> {
        if self.asked.is_some() {
            return None;
        }
        Some(self.ask())
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    /// What was typed, as it goes back in the box when nothing is chosen.
    pub fn typed_text(&self) -> String {
        format!("@{}", self.query)
    }

    /// A character typed after `@`. White space is not one: it ends the name,
    /// and the caller closes the picker instead.
    pub fn type_char(&mut self, c: char) -> Option<Ask> {
        self.query.push(c);
        self.selected = 0;
        self.ask_if_idle()
    }

    pub fn backspace(&mut self) -> Backspace {
        if self.query.pop().is_none() {
            return Backspace::Closed;
        }
        self.selected = 0;
        Backspace::Edited(self.ask_if_idle())
    }

    /// The files to list: those last found whose path has what is typed now,
    /// whatever the case (the worker's own rule), so a row shown always
    /// matches the text, also while a newer answer is on its way.
    pub fn rows(&self) -> Vec<&Entry> {
        let typed = self.query.to_lowercase();
        self.found
            .iter()
            .filter(|entry| entry.name.to_lowercase().contains(&typed))
            .collect()
    }

    pub fn shown(&self) -> Shown<'_> {
        let rows = self.rows();
        if !rows.is_empty() {
            return Shown::Files(rows);
        }
        if self.asked.is_some() {
            return Shown::Searching;
        }
        match &self.why {
            Some(why) => Shown::Failed(why),
            None => Shown::NoMatch,
        }
    }

    pub fn select_next(&mut self) {
        let len = self.rows().len();
        if len > 0 {
            self.selected = (self.selected + 1) % len;
        }
    }

    pub fn select_prev(&mut self) {
        let len = self.rows().len();
        if len > 0 {
            self.selected = self.selected.checked_sub(1).unwrap_or(len - 1);
        }
    }

    /// Take the worker's answer to request `id`. An answer to anything but
    /// the request on its way is dropped (SPEC R24.16.3). Returns the next
    /// request when what is typed has changed since this one was made.
    pub fn answer(&mut self, id: u64, result: Result<String, String>) -> Option<Ask> {
        let (_, asked_for) = self.asked.take_if(|(waited, _)| *waited == id)?;
        let kept = self.rows().get(self.selected).map(|e| e.name.clone());
        let listing = result.and_then(|json| {
            serde_json::from_str::<Listing>(&json)
                .map_err(|e| format!("The files found were not understood: {e}"))
        });
        match listing {
            Ok(listing) => {
                self.found = listing
                    .entries
                    .into_iter()
                    .filter(|e| !e.is_dir && written(&e.name).is_some())
                    .collect();
                self.more = listing.truncated;
                self.why = None;
            }
            Err(why) => {
                self.found.clear();
                self.more = false;
                self.why = Some(printable(&why));
            }
        }
        // The list changed under the highlight: keep it on the same file.
        self.selected = kept
            .and_then(|name| self.rows().iter().position(|e| e.name == name))
            .unwrap_or(0);
        if asked_for == self.query {
            return None;
        }
        Some(self.ask())
    }

    pub fn enter(&self) -> Enter {
        match self
            .rows()
            .get(self.selected)
            .and_then(|e| written(&e.name))
        {
            Some(path) => Enter::Insert(path),
            None if self.asked.is_some() => Enter::Wait,
            None => Enter::Pass,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::Want;

    fn found(names: &[&str], truncated: bool) -> String {
        serde_json::json!({
            "path": "unused",
            "entries": names
                .iter()
                .map(|name| serde_json::json!({
                    "name": name, "is_dir": false, "size_bytes": 10
                }))
                .collect::<Vec<_>>(),
            "truncated": truncated,
        })
        .to_string()
    }

    fn names(picker: &MentionPicker) -> Vec<&str> {
        picker.rows().iter().map(|e| e.name.as_str()).collect()
    }

    fn query_of(ask: &Ask) -> &str {
        match &ask.want {
            Want::Search(query) => query,
            other => panic!("not a search: {other:?}"),
        }
    }

    /// `@` starts a file's name only where a word starts: `bob@example.com`
    /// is an address, and its `@` is a character.
    #[test]
    fn an_at_starts_a_name_only_where_a_word_starts() {
        for before in ["", "see ", "see\t", "a\u{a0}"] {
            assert!(opens_after(before), "{before:?}");
        }
        for before in ["bob", "see (", "a@", "x."] {
            assert!(!opens_after(before), "{before:?}");
        }
    }

    /// Opening asks the worker for the workspace's files, by the tool that
    /// lists for a person, rooted at the workspace.
    #[test]
    fn opening_asks_the_worker_for_the_workspaces_files() {
        let root = tempfile::tempdir().unwrap();
        let (picker, ask) = MentionPicker::open(root.path());
        assert_eq!(picker.shown(), Shown::Searching);
        assert_eq!(picker.typed_text(), "@");
        let (tool, args) = ask.tool_call();
        assert_eq!(tool, "files_list");
        assert_eq!(args["query"], "");
        assert_eq!(args["root"], root.path().display().to_string());
        assert_eq!(args["path"], root.path().display().to_string());
    }

    /// One search is on its way at a time. What is typed meanwhile is asked
    /// for when it answers, once, as it is then.
    #[test]
    fn one_search_at_a_time_and_the_newest_text_next() {
        let root = tempfile::tempdir().unwrap();
        let (mut picker, first) = MentionPicker::open(root.path());
        assert!(picker.type_char('p').is_none(), "one is on its way");
        assert!(picker.type_char('l').is_none());
        assert_eq!(picker.typed_text(), "@pl");

        let second = picker
            .answer(first.id, Ok(found(&["README.md", "docs/plan.md"], false)))
            .expect("what is typed has changed since");
        assert_eq!(query_of(&second), "pl");
        assert_eq!(
            names(&picker),
            ["docs/plan.md"],
            "what came is narrowed by what is typed now"
        );

        assert!(
            picker
                .answer(second.id, Ok(found(&["docs/plan.md"], false)))
                .is_none()
        );
        assert_eq!(names(&picker), ["docs/plan.md"]);

        // Idle again: the next character asks at once.
        let third = picker.type_char('a').expect("nothing is on its way");
        assert_eq!(query_of(&third), "pla");
    }

    /// A row shown always matches what is typed, whatever its case, also
    /// while the answer for the newest text is on its way.
    #[test]
    fn a_row_shown_always_matches_what_is_typed() {
        let root = tempfile::tempdir().unwrap();
        let (mut picker, ask) = MentionPicker::open(root.path());
        picker.answer(
            ask.id,
            Ok(found(&["README.md", "docs/Plan.md", "src/lib.rs"], false)),
        );
        let _asked = picker.type_char('P');
        assert_eq!(names(&picker), ["docs/Plan.md"]);
        let _ = picker.type_char('z');
        assert_eq!(
            picker.shown(),
            Shown::Searching,
            "nothing matches yet, and one is asked"
        );
        assert!(matches!(picker.backspace(), Backspace::Edited(None)));
        assert_eq!(names(&picker), ["docs/Plan.md"]);
    }

    /// Only the answer to the search on its way is taken (SPEC R24.16.3).
    #[test]
    fn an_answer_nobody_waits_for_is_dropped() {
        let root = tempfile::tempdir().unwrap();
        let (mut picker, ask) = MentionPicker::open(root.path());
        assert!(
            picker
                .answer(ask.id + 1000, Ok(found(&["stale.md"], false)))
                .is_none()
        );
        assert_eq!(picker.shown(), Shown::Searching);
        picker.answer(ask.id, Ok(found(&["a.md"], false)));
        // Answered twice: the second is nobody's.
        assert!(picker.answer(ask.id, Err("late".to_string())).is_none());
        assert_eq!(names(&picker), ["a.md"]);

        // A picker opened again does not take the old one's answer.
        let (mut again, new_ask) = MentionPicker::open(root.path());
        assert_ne!(new_ask.id, ask.id);
        again.answer(ask.id, Ok(found(&["stale.md"], false)));
        assert_eq!(again.shown(), Shown::Searching);
    }

    /// Enter puts the highlighted path in the message; waits while a search
    /// is on its way and nothing is listed; and is the box's own key when
    /// there is nothing to choose.
    #[test]
    fn enter_inserts_waits_or_passes() {
        let root = tempfile::tempdir().unwrap();
        let (mut picker, ask) = MentionPicker::open(root.path());
        assert_eq!(picker.enter(), Enter::Wait);

        picker.answer(
            ask.id,
            Ok(found(&["docs/plan.md", "my notes/to do.md"], true)),
        );
        assert!(picker.more);
        assert_eq!(picker.enter(), Enter::Insert("docs/plan.md".to_string()));
        picker.select_next();
        assert_eq!(
            picker.enter(),
            Enter::Insert("`my notes/to do.md`".to_string())
        );

        let ask = picker.type_char('z').expect("idle");
        assert_eq!(
            picker.enter(),
            Enter::Wait,
            "zero rows, one search on its way"
        );
        picker.answer(ask.id, Ok(found(&[], false)));
        assert_eq!(picker.shown(), Shown::NoMatch);
        assert_eq!(picker.enter(), Enter::Pass);
    }

    /// A path is written as the worker sent it: `/` between its parts on
    /// every OS, between backticks when it holds white space.
    #[test]
    fn a_path_is_written_as_the_worker_sent_it() {
        assert_eq!(
            written("docs/plans/a.md").as_deref(),
            Some("docs/plans/a.md")
        );
        assert_eq!(written("a b/c.md").as_deref(), Some("`a b/c.md`"));
        assert_eq!(written("ünï/日本.md").as_deref(), Some("ünï/日本.md"));
        assert_eq!(written(""), None);
    }

    /// A name that cannot be shown as it is is not offered: what goes in the
    /// box is what the row showed (SPEC R24.16.4). Nor is a folder.
    #[test]
    fn a_name_that_cannot_be_shown_as_it_is_is_not_offered() {
        for bad in [
            "evil\u{202e}txt.exe",
            "two\nrows.md",
            "bell\u{7}.md",
            "tab\there.md",
        ] {
            assert_eq!(written(bad), None, "{bad:?}");
        }
        let root = tempfile::tempdir().unwrap();
        let (mut picker, ask) = MentionPicker::open(root.path());
        let listing = serde_json::json!({
            "path": "unused",
            "entries": [
                {"name": "evil\u{202e}txt.exe", "is_dir": false, "size_bytes": 1},
                {"name": "docs", "is_dir": true, "size_bytes": 0},
                {"name": "ok.md", "is_dir": false, "size_bytes": 1},
            ],
            "truncated": false,
        })
        .to_string();
        picker.answer(ask.id, Ok(listing));
        assert_eq!(names(&picker), ["ok.md"]);
    }

    /// Backspace takes what was typed a character at a time, and over the
    /// `@` itself closes the picker.
    #[test]
    fn backspace_over_the_at_closes_the_picker() {
        let root = tempfile::tempdir().unwrap();
        let (mut picker, ask) = MentionPicker::open(root.path());
        picker.answer(ask.id, Ok(found(&["a.md"], false)));
        let _ = picker.type_char('a');
        assert!(matches!(picker.backspace(), Backspace::Edited(_)));
        assert_eq!(picker.typed_text(), "@");
        assert_eq!(picker.backspace(), Backspace::Closed);
    }

    /// What the worker refuses is shown in its words, made safe to draw, and
    /// an answer that is not a listing says so.
    #[test]
    fn a_refusal_is_the_workers_sentence() {
        let root = tempfile::tempdir().unwrap();
        let (mut picker, ask) = MentionPicker::open(root.path());
        picker.answer(ask.id, Err("nothing can be read\u{1b}[31m".to_string()));
        assert_eq!(
            picker.shown(),
            Shown::Failed("nothing can be read\u{fffd}[31m")
        );
        assert_eq!(picker.enter(), Enter::Pass);

        let (mut picker, ask) = MentionPicker::open(root.path());
        picker.answer(ask.id, Ok("not json".to_string()));
        assert!(matches!(picker.shown(), Shown::Failed(why) if why.contains("not understood")));
    }

    /// The highlight wraps at either end, goes back to the first row when
    /// the text changes, and stays on the same file when a new answer
    /// replaces the list under it.
    #[test]
    fn the_highlight_wraps_and_stays_on_its_file() {
        let root = tempfile::tempdir().unwrap();
        let (mut picker, ask) = MentionPicker::open(root.path());
        picker.select_next();
        assert_eq!(picker.selected, 0, "nothing to move in while it searches");
        picker.answer(ask.id, Ok(found(&["a.md", "b.md", "c.md"], false)));
        picker.select_prev();
        assert_eq!(picker.selected, 2);
        picker.select_next();
        assert_eq!(picker.selected, 0);
        picker.select_next();
        assert_eq!(names(&picker)[picker.selected], "b.md");

        // `.md` is typed while idle; its answer lists b.md in another place.
        let mut last = None;
        for c in ".md".chars() {
            last = picker.type_char(c).or(last);
        }
        assert_eq!(picker.selected, 0, "new text: the first row");
        picker.select_next();
        assert_eq!(names(&picker)[picker.selected], "b.md");
        let mut ask = last.expect("the first character asked");
        while let Some(next) = picker.answer(ask.id, Ok(found(&["z.md", "y.md", "b.md"], false))) {
            ask = next;
        }
        assert_eq!(names(&picker)[picker.selected], "b.md");
    }

    /// The picker's requests, sent to a real worker in this process: a file
    /// is found by part of its name, its path has `/` between its parts, and
    /// what is hidden or left out by `.gitignore` is not found.
    #[tokio::test]
    async fn the_picker_and_the_worker_understand_each_other() {
        use ahma_mcp::test_utils::in_process::create_in_process_mcp_with_scope;
        use rmcp::model::CallToolRequestParams;

        let temp = tempfile::tempdir().unwrap();
        let top = dunce::canonicalize(temp.path()).unwrap();
        let ws = top.join("ws");
        for dir in [
            ws.join(".git"),
            ws.join("docs").join("plans"),
            ws.join("target"),
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(ws.join(".gitignore"), "target/\n").unwrap();
        std::fs::write(ws.join(".plan.md"), "hidden").unwrap();
        std::fs::write(ws.join("docs").join("plans").join("Plan A.md"), "a").unwrap();
        std::fs::write(ws.join("docs").join("plan.md"), "p").unwrap();
        std::fs::write(ws.join("target").join("plan.md"), "built").unwrap();
        let tools = top.join(".ahma");
        std::fs::create_dir_all(&tools).unwrap();
        let mcp = create_in_process_mcp_with_scope(&tools, vec![top])
            .await
            .unwrap();
        // What `spawn_files_task` does with an `Ask`, without the session.
        let send = async |ask: &Ask| -> Result<String, String> {
            let (tool, args) = ask.tool_call();
            let params = CallToolRequestParams::new(tool)
                .with_arguments(args.as_object().cloned().unwrap_or_default());
            let result = mcp
                .client
                .call_tool(params)
                .await
                .map_err(|e| e.to_string())?;
            let text: String = result
                .content
                .iter()
                .filter_map(|c| c.as_text().map(|t| t.text.clone()))
                .collect();
            if result.is_error == Some(true) {
                Err(text)
            } else {
                Ok(text)
            }
        };

        let (mut picker, mut ask) = MentionPicker::open(&ws);
        for c in "plan".chars() {
            let _ = picker.type_char(c);
        }
        while let Some(next) = picker.answer(ask.id, send(&ask).await) {
            ask = next;
        }
        assert_eq!(
            names(&picker),
            ["docs/plan.md", "docs/plans/Plan A.md"],
            "the shorter path first; nothing hidden, nothing .gitignore leaves out"
        );
        picker.select_next();
        assert_eq!(
            picker.enter(),
            Enter::Insert("`docs/plans/Plan A.md`".to_string())
        );

        let _ = mcp.client.cancel().await;
    }
}
