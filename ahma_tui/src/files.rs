//! The Files view's model (SPEC R24.16): one folder of the session's
//! workspace at a time, and one document open from it.
//!
//! Nothing here touches the filesystem. A folder or a document is asked of
//! the session's worker, which is what decides whether it may be read (the
//! `files_list` and `files_read` tools, SPEC R26.7), and this holds what came
//! back. The view never leaves the workspace because it has no way to name a
//! place outside it: where it is is the folder names walked down from the
//! root, and going up removes the last one.

use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Deserialize;

/// One entry of a folder, as `files_list` sends it.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    #[serde(default)]
    pub size_bytes: u64,
}

/// A folder's entries, as `files_list` sends them: folders first, by name.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct Listing {
    pub entries: Vec<Entry>,
    /// There are more entries than these.
    #[serde(default)]
    pub truncated: bool,
}

impl Listing {
    /// The worker's answer to `files_list`, read. Every surface reads it here,
    /// so they agree on what a listing is.
    pub fn from_worker(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }
}

/// Something asked of the worker, and what came of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body<T> {
    /// Asked, not answered yet.
    Loading,
    Ready(T),
    /// The worker's own words for why not.
    Failed(String),
}

/// A document open over the folder it was chosen in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub name: String,
    /// The request that read it, which names this text among all the view
    /// has shown (a drawing of it can be kept by this).
    pub id: u64,
    /// Its text, made safe to draw ([`printable`]).
    pub body: Body<String>,
    /// Scroll offset in drawn rows; clamped when drawn.
    pub scroll: usize,
}

impl Document {
    /// Whether it is drawn as Markdown, by its name.
    pub fn is_markdown(&self) -> bool {
        is_markdown_name(&self.name)
    }
}

/// Whether a file of this name is shown as Markdown: every surface decides
/// by this, so a document is the same kind in the terminal and on the page.
pub fn is_markdown_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.ends_with(".md") || name.ends_with(".markdown")
}

/// Whether `name` is one file or folder name and nothing else: not empty, not
/// `.` or `..`, and with no separator, root or drive in it. A path made only
/// of such names, joined below a root, cannot name a place outside it.
pub fn is_one_name(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    // One ordinary part, and all of `name` is it: `a/` is one part too, but
    // not one name.
    matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(only)), None) if only == std::ffi::OsStr::new(name)
    )
}

/// What to ask the worker for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Want {
    Folder,
    Document,
    /// The files below a folder whose path has every word of this (root
    /// SPEC R26.7).
    Search(String),
}

/// One request to the session's worker. Its answer is taken only while it is
/// still the one the view is waiting for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub id: u64,
    pub want: Want,
    /// The workspace, which the worker will not list or read outside of.
    pub root: PathBuf,
    pub path: PathBuf,
}

impl Ask {
    /// A request for what `names` lead to below `root`, for a surface that
    /// holds no view here (a page, which shows what it asked for itself).
    /// Each must be one name ([`is_one_name`]). No names at all is `root`
    /// itself, which is a folder and never a document.
    pub fn below(root: &Path, want: Want, names: &[String]) -> Result<Self, NotBelow> {
        let a_document_without_a_name = want == Want::Document && names.is_empty();
        if a_document_without_a_name || !names.iter().all(|name| is_one_name(name)) {
            return Err(NotBelow);
        }
        Ok(Self {
            id: next_id(),
            want,
            root: root.to_path_buf(),
            path: names
                .iter()
                .fold(root.to_path_buf(), |dir, name| dir.join(name)),
        })
    }

    /// The tool that answers it, and its arguments.
    pub fn tool_call(&self) -> (&'static str, serde_json::Value) {
        let mut arguments = serde_json::json!({
            "root": self.root.display().to_string(),
            "path": self.path.display().to_string(),
        });
        let tool = match &self.want {
            Want::Folder => "files_list",
            Want::Document => "files_read",
            Want::Search(query) => {
                arguments["query"] = serde_json::Value::String(query.clone());
                "files_list"
            }
        };
        (tool, arguments)
    }

    /// A request for the files below the workspace `root` whose path has
    /// every word of `query`: the `@` picker's (SPEC R24.17.1).
    pub fn search(root: &Path, query: &str) -> Self {
        Self {
            id: next_id(),
            want: Want::Search(query.to_string()),
            root: root.to_path_buf(),
            path: root.to_path_buf(),
        }
    }
}

/// Ids are the process's, not a view's: a view opened again must not take an
/// answer meant for the one before it.
fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// The Files view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesState {
    root: PathBuf,
    /// The folder shown, as the names walked down from the root.
    below: Vec<String>,
    pub listing: Body<Listing>,
    pub selected: usize,
    pub document: Option<Document>,
    /// The request whose answer is taken. Any other answer is for something
    /// the human has since moved away from.
    awaiting: Option<u64>,
    /// The folder just come up from, to highlight when its parent arrives,
    /// so the way back down is one key.
    came_from: Option<String>,
}

/// Why `/files <folder>` did not open: the folder is not one below the
/// workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotBelow;

impl FilesState {
    /// Open on `folder`, a path below the workspace `root` as a human types
    /// it (`docs`, `docs/plans`, or nothing for the root itself). A path that
    /// climbs out (`..`) or starts elsewhere (`/etc`, `C:\`) is not opened.
    pub fn open(root: &Path, folder: &str) -> Result<(Self, Ask), NotBelow> {
        let mut below = Vec::new();
        for part in Path::new(folder.trim()).components() {
            match part {
                Component::Normal(name) => below.push(name.to_string_lossy().into_owned()),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(NotBelow);
                }
            }
        }
        let mut state = Self {
            root: root.to_path_buf(),
            below,
            listing: Body::Loading,
            selected: 0,
            document: None,
            awaiting: None,
            came_from: None,
        };
        let ask = state.ask_folder();
        Ok((state, ask))
    }

    fn dir(&self) -> PathBuf {
        self.below
            .iter()
            .fold(self.root.clone(), |dir, name| dir.join(name))
    }

    fn ask(&mut self, want: Want, path: PathBuf) -> Ask {
        let id = next_id();
        self.awaiting = Some(id);
        Ask {
            id,
            want,
            root: self.root.clone(),
            path,
        }
    }

    fn ask_folder(&mut self) -> Ask {
        self.listing = Body::Loading;
        self.selected = 0;
        self.document = None;
        let dir = self.dir();
        self.ask(Want::Folder, dir)
    }

    /// Where the view is, for its title: `.` for the workspace itself, else
    /// the folders below it, and the document's name when one is open.
    pub fn title(&self) -> String {
        let mut parts: Vec<&str> = self.below.iter().map(String::as_str).collect();
        if let Some(doc) = &self.document {
            parts.push(&doc.name);
        }
        if parts.is_empty() {
            ".".to_string()
        } else {
            one_line(&parts.join("/"))
        }
    }

    /// Whether the folder shown is the workspace itself.
    pub fn at_root(&self) -> bool {
        self.below.is_empty()
    }

    fn entries(&self) -> &[Entry] {
        match &self.listing {
            Body::Ready(listing) => &listing.entries,
            _ => &[],
        }
    }

    /// Move the highlight by `by` rows, stopping at either end.
    pub fn move_by(&mut self, by: isize) {
        let last = self.entries().len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(by).min(last);
    }

    pub fn move_to_top(&mut self) {
        self.selected = 0;
    }

    pub fn move_to_bottom(&mut self) {
        self.selected = self.entries().len().saturating_sub(1);
    }

    /// Open the highlighted entry: a folder is listed, a file is read. `None`
    /// when there is nothing highlighted, or a document is already open.
    pub fn enter(&mut self) -> Option<Ask> {
        if self.document.is_some() {
            return None;
        }
        let entry = self.entries().get(self.selected)?.clone();
        if entry.is_dir {
            self.below.push(entry.name);
            return Some(self.ask_folder());
        }
        let ask = self.ask(Want::Document, self.dir().join(&entry.name));
        self.document = Some(Document {
            name: entry.name,
            id: ask.id,
            body: Body::Loading,
            scroll: 0,
        });
        Some(ask)
    }

    /// Go back one step: from a document to its folder, from a folder to the
    /// one above. At the workspace itself there is nowhere to go, and nothing
    /// is asked.
    pub fn back(&mut self) -> Back {
        if self.document.take().is_some() {
            // Whatever was being read is no longer wanted.
            self.awaiting = None;
            return Back::ToFolder;
        }
        let Some(left) = self.below.pop() else {
            return Back::Nowhere;
        };
        let ask = self.ask_folder();
        self.came_from = Some(left);
        Back::Up(ask)
    }

    /// Take the worker's answer to request `id`: the tool's text, or its
    /// words for why not. An answer to anything but the request in flight is
    /// dropped: the human has moved on, and it must not replace what they
    /// are looking at now.
    pub fn answer(&mut self, id: u64, result: Result<String, String>) {
        if self.awaiting != Some(id) {
            return;
        }
        self.awaiting = None;
        match &mut self.document {
            Some(doc) => {
                doc.body = match result {
                    Ok(text) => Body::Ready(printable(&text)),
                    Err(why) => Body::Failed(printable(&why)),
                };
            }
            None => {
                self.listing = match result {
                    Ok(json) => match Listing::from_worker(&json) {
                        Ok(listing) => Body::Ready(listing),
                        Err(e) => {
                            Body::Failed(format!("The folder's listing was not understood: {e}"))
                        }
                    },
                    Err(why) => Body::Failed(printable(&why)),
                };
                let came_from = self.came_from.take();
                self.selected = came_from
                    .and_then(|name| self.entries().iter().position(|e| e.name == name))
                    .unwrap_or(0);
            }
        }
    }
}

/// What [`FilesState::back`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Back {
    /// Closed the document; its folder is shown again.
    ToFolder,
    /// Asked for the folder above.
    Up(Ask),
    /// Already at the workspace.
    Nowhere,
}

/// `text` as it is safe to draw in a terminal: what a file holds is not
/// ahma's, and a control character in it must not reach the terminal as one.
/// A tab is four spaces, a carriage return is dropped, a line break stays,
/// and any other control character, or one that reorders the text around it
/// (the bidirectional overrides and isolates), is shown as `\u{fffd}`.
pub fn printable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' => out.push('\n'),
            '\t' => out.push_str("    "),
            '\r' => {}
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => out.push('\u{fffd}'),
            c if c.is_control() => out.push('\u{fffd}'),
            c => out.push(c),
        }
    }
    out
}

/// A name as it is safe to draw on one row: [`printable`], and a line break
/// (which a file's name may hold) shown as `\u{fffd}` too.
pub fn one_line(name: &str) -> String {
    printable(name).replace('\n', "\u{fffd}")
}

/// A size as a person reads it: `812 B`, `4.2 kB`, `1.0 MB`.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["kB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 0;
    while value >= 999.95 && unit + 1 < UNITS.len() {
        value /= 1000.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A search by name is the listing tool with a query (root SPEC R26.7),
    /// rooted where a listing is.
    #[test]
    fn a_search_asks_the_listing_tool_with_a_query() {
        let root = tempfile::tempdir().unwrap();
        let ask = Ask::search(root.path(), "plan md");
        assert_eq!(ask.want, Want::Search("plan md".to_string()));
        assert_eq!(
            (ask.root.as_path(), ask.path.as_path()),
            (root.path(), root.path())
        );
        let (tool, args) = ask.tool_call();
        assert_eq!(tool, "files_list");
        assert_eq!(args["query"], "plan md");
        assert_eq!(args["root"], root.path().display().to_string());
        assert_eq!(args["path"], root.path().display().to_string());

        // A folder and a document carry no query.
        let (_, folder) = FilesState::open(root.path(), "").unwrap();
        assert!(folder.tool_call().1.get("query").is_none());

        assert_ne!(
            Ask::search(root.path(), "a").id,
            Ask::search(root.path(), "a").id,
            "two requests never share an id"
        );
    }

    fn listing_json(entries: &[(&str, bool)]) -> String {
        serde_json::json!({
            "path": "ignored",
            "entries": entries
                .iter()
                .map(|(name, is_dir)| serde_json::json!({
                    "name": name, "is_dir": is_dir, "size_bytes": 10
                }))
                .collect::<Vec<_>>(),
            "truncated": false,
        })
        .to_string()
    }

    fn opened(root: &Path) -> FilesState {
        let (mut files, ask) = FilesState::open(root, "").unwrap();
        files.answer(
            ask.id,
            Ok(listing_json(&[
                ("docs", true),
                ("src", true),
                ("README.md", false),
            ])),
        );
        files
    }

    /// Opening asks the worker for the workspace itself, by the tool that
    /// lists for a person, naming the workspace as the root.
    #[test]
    fn opening_asks_the_worker_for_the_workspace() {
        let root = tempfile::tempdir().unwrap();
        let (files, ask) = FilesState::open(root.path(), "").unwrap();
        assert_eq!(files.listing, Body::Loading);
        assert_eq!(files.title(), ".");
        assert_eq!(
            (ask.want.clone(), ask.path.as_path()),
            (Want::Folder, root.path())
        );
        let (tool, args) = ask.tool_call();
        assert_eq!(tool, "files_list");
        assert_eq!(args["root"], root.path().display().to_string());
        assert_eq!(args["path"], root.path().display().to_string());
    }

    /// A folder named when opening is one below the workspace, or it is not
    /// opened: the view has no way to be anywhere else.
    #[test]
    fn a_folder_that_is_not_below_the_workspace_is_not_opened() {
        let root = tempfile::tempdir().unwrap();
        let (files, ask) = FilesState::open(
            root.path(),
            &Path::new("docs").join("plans").display().to_string(),
        )
        .unwrap();
        assert_eq!(files.title(), "docs/plans");
        assert_eq!(ask.path, root.path().join("docs").join("plans"));
        let (here, _) = FilesState::open(root.path(), "./docs/.").unwrap();
        assert_eq!(here.title(), "docs");

        let above = Path::new("..").join("elsewhere").display().to_string();
        let through = Path::new("docs")
            .join("..")
            .join("..")
            .display()
            .to_string();
        let absolute = root.path().display().to_string();
        for outside in [above.as_str(), through.as_str(), absolute.as_str(), ".."] {
            assert_eq!(
                FilesState::open(root.path(), outside).err(),
                Some(NotBelow),
                "{outside}"
            );
        }
    }

    /// Enter on a folder lists it; on a file, reads it. Both ask for a path
    /// made of the root and the names chosen.
    #[test]
    fn enter_opens_the_highlighted_folder_or_document() {
        let root = tempfile::tempdir().unwrap();
        let mut files = opened(root.path());

        files.move_by(1);
        let ask = files.enter().expect("src is a folder");
        assert_eq!(ask.want, Want::Folder);
        assert_eq!(ask.path, root.path().join("src"));
        assert_eq!(
            (files.title(), &files.listing),
            ("src".to_string(), &Body::Loading)
        );
        files.answer(ask.id, Ok(listing_json(&[("lib.rs", false)])));

        let ask = files.enter().expect("lib.rs is a file");
        assert_eq!(ask.tool_call().0, "files_read");
        assert_eq!(ask.path, root.path().join("src").join("lib.rs"));
        assert_eq!(files.title(), "src/lib.rs");
        let doc = files.document.as_ref().unwrap();
        assert_eq!(
            (doc.body.clone(), doc.is_markdown()),
            (Body::Loading, false)
        );
        assert!(files.enter().is_none(), "a document has nothing to enter");

        files.answer(ask.id, Ok("pub fn it() {}\n".to_string()));
        assert_eq!(
            files.document.as_ref().unwrap().body,
            Body::Ready("pub fn it() {}\n".to_string())
        );
    }

    /// Back closes a document, then climbs a folder at a time, and stops at
    /// the workspace: nothing is asked for above it.
    #[test]
    fn back_stops_at_the_workspace() {
        let root = tempfile::tempdir().unwrap();
        let mut files = opened(root.path());
        let ask = files.enter().expect("docs");
        files.answer(ask.id, Ok(listing_json(&[("guide.md", false)])));
        let read = files.enter().expect("guide.md");
        assert!(files.document.as_ref().unwrap().is_markdown());

        assert_eq!(files.back(), Back::ToFolder);
        assert!(files.document.is_none());
        assert_eq!(files.title(), "docs");
        // The document's text arriving now is for nothing on screen.
        files.answer(read.id, Ok("# late".to_string()));
        assert!(files.document.is_none());
        assert!(matches!(files.listing, Body::Ready(_)));

        // The document again, and out of it again.
        let ask = files.enter().expect("guide.md");
        assert_eq!(ask.want, Want::Document);
        assert_eq!(files.back(), Back::ToFolder);
        let Back::Up(ask) = files.back() else {
            panic!("docs has a folder above it");
        };
        assert_eq!(ask.path.as_path(), root.path());
        assert!(files.at_root());
        files.answer(
            ask.id,
            Ok(listing_json(&[("a", true), ("docs", true), ("src", true)])),
        );
        assert_eq!(files.selected, 1, "the folder come from is highlighted");

        assert_eq!(files.back(), Back::Nowhere);
        assert!(files.at_root());
        assert!(
            matches!(files.listing, Body::Ready(_)),
            "and nothing was asked"
        );
    }

    /// Only the answer to the request in flight is taken. A folder that
    /// answers after the human has gone elsewhere must not replace the one
    /// they are looking at.
    #[test]
    fn an_answer_to_a_request_no_longer_waited_for_is_dropped() {
        let root = tempfile::tempdir().unwrap();
        let (mut files, first) = FilesState::open(root.path(), "").unwrap();
        files.answer(first.id, Ok(listing_json(&[("a", true), ("b", true)])));
        let into_a = files.enter().expect("a");
        let Back::Up(back_up) = files.back() else {
            panic!("a has the workspace above it");
        };

        files.answer(into_a.id, Ok(listing_json(&[("inside-a", false)])));
        assert_eq!(
            files.listing,
            Body::Loading,
            "a's listing is not this folder's"
        );

        files.answer(back_up.id, Ok(listing_json(&[("a", true), ("b", true)])));
        assert!(matches!(&files.listing, Body::Ready(l) if l.entries.len() == 2));
        // Answered twice: the second is nobody's.
        files.answer(back_up.id, Err("late".to_string()));
        assert!(matches!(files.listing, Body::Ready(_)));

        // A view opened again does not take the old view's answers.
        let (mut again, ask) = FilesState::open(root.path(), "").unwrap();
        assert_ne!(ask.id, first.id);
        again.answer(first.id, Ok(listing_json(&[("stale", false)])));
        assert_eq!(again.listing, Body::Loading);
    }

    /// What the worker refuses is shown in its words, for a folder and for a
    /// document, and the view stays where it can go back from.
    #[test]
    fn a_refusal_is_shown_as_the_worker_said_it() {
        let root = tempfile::tempdir().unwrap();
        let mut files = opened(root.path());
        files.move_by(2);
        let ask = files.enter().expect("README.md");
        files.answer(
            ask.id,
            Err("README.md is too large to show (2.1 MB).".to_string()),
        );
        assert_eq!(
            files.document.as_ref().unwrap().body,
            Body::Failed("README.md is too large to show (2.1 MB).".to_string())
        );
        assert_eq!(files.back(), Back::ToFolder);

        files.move_to_top();
        let ask = files.enter().expect("docs");
        files.answer(ask.id, Err("docs is not shown.".to_string()));
        assert_eq!(
            files.listing,
            Body::Failed("docs is not shown.".to_string())
        );
        assert!(
            files.enter().is_none(),
            "nothing is highlighted in a folder not shown"
        );
        assert!(matches!(files.back(), Back::Up(_)));

        let (mut files, ask) = FilesState::open(root.path(), "").unwrap();
        files.answer(ask.id, Ok("not json".to_string()));
        assert!(matches!(&files.listing, Body::Failed(why) if why.contains("not understood")));
    }

    /// The highlight stays on a row, and a cut listing says it was cut.
    #[test]
    fn the_highlight_stays_within_the_folder() {
        let root = tempfile::tempdir().unwrap();
        let mut files = opened(root.path());
        files.move_by(-3);
        assert_eq!(files.selected, 0);
        files.move_by(99);
        assert_eq!(files.selected, 2);
        files.move_to_top();
        assert_eq!(files.selected, 0);
        files.move_to_bottom();
        assert_eq!(files.selected, 2);

        let (mut empty, ask) = FilesState::open(root.path(), "").unwrap();
        empty.move_by(1);
        assert_eq!(empty.selected, 0, "nothing to move in while it loads");
        empty.answer(
            ask.id,
            Ok(r#"{"path":"p","entries":[],"truncated":true}"#.to_string()),
        );
        empty.move_to_bottom();
        assert_eq!(empty.selected, 0);
        assert!(matches!(&empty.listing, Body::Ready(l) if l.truncated));
        assert!(empty.enter().is_none());
    }

    /// A page names what it wants as names below the workspace, and each is
    /// one name: nothing in the list can climb out or start elsewhere.
    #[test]
    fn a_request_made_of_names_cannot_name_a_place_outside_the_root() {
        let root = tempfile::tempdir().unwrap();
        let names = |list: &[&str]| list.iter().map(|n| n.to_string()).collect::<Vec<_>>();

        let ask = Ask::below(root.path(), Want::Document, &names(&["docs", "guide.md"])).unwrap();
        assert_eq!(ask.path, root.path().join("docs").join("guide.md"));
        assert_eq!(ask.root, root.path());
        assert_eq!(ask.tool_call().0, "files_read");
        let ask = Ask::below(root.path(), Want::Folder, &names(&["a b", "ünï", ".x"])).unwrap();
        assert_eq!(ask.path, root.path().join("a b").join("ünï").join(".x"));
        assert_eq!(ask.tool_call().0, "files_list");

        // No names is the root: a folder, never a document.
        let ask = Ask::below(root.path(), Want::Folder, &[]).unwrap();
        assert_eq!(ask.path, root.path());
        assert_eq!(
            Ask::below(root.path(), Want::Document, &[]).err(),
            Some(NotBelow)
        );

        let sep = std::path::MAIN_SEPARATOR.to_string();
        let absolute = root.path().display().to_string();
        let joined = format!("a{sep}b");
        for bad in [
            "..",
            ".",
            "",
            "a/b",
            joined.as_str(),
            sep.as_str(),
            absolute.as_str(),
        ] {
            assert!(!is_one_name(bad), "{bad:?}");
            for want in [Want::Folder, Want::Document] {
                assert_eq!(
                    Ask::below(root.path(), want.clone(), &names(&["docs", bad])).err(),
                    Some(NotBelow),
                    "{bad:?}"
                );
                assert_eq!(
                    Ask::below(root.path(), want, &names(&[bad, "x"])).err(),
                    Some(NotBelow),
                    "{bad:?}"
                );
            }
        }
        for good in ["a", "a.b", "...", "..a", "a b", "日本"] {
            assert!(is_one_name(good), "{good:?}");
        }
    }

    #[test]
    fn a_document_is_markdown_by_its_name() {
        for (name, is) in [
            ("README.md", true),
            ("notes.MARKDOWN", true),
            ("md", false),
            ("a.md.txt", false),
            ("lib.rs", false),
        ] {
            assert_eq!(is_markdown_name(name), is, "{name}");
        }
    }

    /// What a file holds reaches the terminal as text and nothing else.
    #[test]
    fn a_documents_control_characters_are_not_the_terminals() {
        assert_eq!(
            printable("a\tb\r\nc\u{1b}[31mred\u{7}\u{202e}txt.exe\u{2066}"),
            "a    b\nc\u{fffd}[31mred\u{fffd}\u{fffd}txt.exe\u{fffd}"
        );
        assert_eq!(printable("plain é 日本"), "plain é 日本");
        assert_eq!(one_line("two\nrows\u{1b}.md"), "two\u{fffd}rows\u{fffd}.md");

        let root = tempfile::tempdir().unwrap();
        let mut files = opened(root.path());
        files.move_by(2);
        let ask = files.enter().expect("README.md");
        files.answer(ask.id, Ok("\u{1b}]0;title\u{7}# Heading".to_string()));
        let doc = files.document.as_ref().unwrap();
        assert_eq!(doc.id, ask.id);
        assert_eq!(
            doc.body,
            Body::Ready("\u{fffd}]0;title\u{fffd}# Heading".to_string())
        );
    }

    /// The view's requests, sent to a real worker in this process, and the
    /// worker's answers taken by the view: what one sends the other
    /// understands, and what the worker will not show is its sentence here.
    #[tokio::test]
    async fn the_view_and_the_worker_understand_each_other() {
        use ahma_mcp::test_utils::in_process::create_in_process_mcp_with_scope;
        use rmcp::model::CallToolRequestParams;

        let temp = tempfile::tempdir().unwrap();
        let top = dunce::canonicalize(temp.path()).unwrap();
        let ws = top.join("ws");
        for dir in [ws.join(".git"), ws.join("docs"), ws.join("target")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(ws.join(".gitignore"), "target/\n").unwrap();
        std::fs::write(ws.join(".env"), "SECRET=1").unwrap();
        std::fs::write(ws.join("README.md"), "# Title\r\n\r\nText.\r\n").unwrap();
        std::fs::write(ws.join("docs").join("guide.md"), "guide").unwrap();
        std::fs::write(ws.join("target").join("built.md"), "built").unwrap();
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

        let (mut files, ask) = FilesState::open(&ws, "").unwrap();
        files.answer(ask.id, send(&ask).await);
        let Body::Ready(listing) = &files.listing else {
            panic!("the workspace was not listed: {:?}", files.listing);
        };
        let shown: Vec<(&str, bool, u64)> = listing
            .entries
            .iter()
            .map(|e| (e.name.as_str(), e.is_dir, e.size_bytes))
            .collect();
        assert_eq!(
            shown,
            [("docs", true, 0), ("README.md", false, 18)],
            "no hidden entry, and nothing .gitignore leaves out"
        );
        assert!(!listing.truncated);

        // Into docs, and its one document.
        let ask = files.enter().expect("docs");
        files.answer(ask.id, send(&ask).await);
        assert!(matches!(&files.listing, Body::Ready(l) if l.entries.len() == 1));
        let ask = files.enter().expect("guide.md");
        files.answer(ask.id, send(&ask).await);
        assert_eq!(
            files.document.as_ref().unwrap().body,
            Body::Ready("guide".to_string())
        );

        // Back at the workspace, the highlight is on the folder come from;
        // the document below it is the README, shown without its carriage
        // returns.
        assert_eq!(files.back(), Back::ToFolder);
        let Back::Up(ask) = files.back() else {
            panic!("docs has the workspace above it");
        };
        files.answer(ask.id, send(&ask).await);
        assert_eq!(files.selected, 0);
        files.move_by(1);
        let ask = files.enter().expect("README.md");
        files.answer(ask.id, send(&ask).await);
        assert_eq!(
            files.document.as_ref().unwrap().body,
            Body::Ready("# Title\n\nText.\n".to_string())
        );

        // What a listing leaves out is not opened by naming it either: the
        // worker says so, and the view shows its words.
        for hidden in ["target", ".git"] {
            let (mut files, ask) = FilesState::open(&ws, hidden).unwrap();
            files.answer(ask.id, send(&ask).await);
            assert!(
                matches!(&files.listing, Body::Failed(why) if why.contains("not shown")),
                "{hidden}: {:?}",
                files.listing
            );
        }

        let _ = mcp.client.cancel().await;
    }

    #[test]
    fn a_size_is_written_as_a_person_reads_it() {
        for (bytes, reads) in [
            (0, "0 B"),
            (999, "999 B"),
            (1000, "1.0 kB"),
            (4_200, "4.2 kB"),
            (999_949, "999.9 kB"),
            (999_950, "1.0 MB"),
            (1_048_576, "1.0 MB"),
            (3_000_000_000, "3.0 GB"),
        ] {
            assert_eq!(human_size(bytes), reads, "{bytes}");
        }
    }
}
