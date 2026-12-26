//! The one table of slash commands (`ahma_tui/SPEC.md` R-UI.7).
//!
//! The slash-command surface was once three hand-kept lists (dispatch, the `/`
//! navigator, the help overlay) joined by nothing but matching string
//! literals, and they drifted: `/analyze` and `/compact` were dispatched and in
//! the help but missing from the navigator, and `/provider add` was in neither.
//! One list of `(command, description)` fixed that. This table is that list
//! with what a menu and a policy need as well: a title, a category, and the
//! most that running the command can do.
//!
//! What is enforced is still `Capabilities` (R-UI.4). The table describes; a
//! test in each restricted surface holds its allow-list to the classes here.
//!
//! `/exit` is deliberately absent: it is handled but not advertised.

/// The most that running a command can do, least first.
///
/// A class is a ceiling, not a description of every run: `/doctor` usually
/// only reads, and is `Workspace` because with a question it starts a model
/// turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Authority {
    /// Shows something the session already has. Changes nothing a human
    /// could not undo by looking away.
    Shows,
    /// Changes this session only: its conversation, its view, the model it
    /// talks to.
    Session,
    /// Acts inside the session's workspace and sandbox: a tool call, a model
    /// turn, a file written under the workspace.
    Workspace,
    /// Answers an approval question.
    Answers,
    /// Writes the human's settings, configuration or profiles: files outside
    /// the workspace that outlive the session.
    Saves,
    /// Starts a program outside the sandbox.
    Host,
}

/// Where a command sits in a menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Category {
    Conversation,
    Model,
    Tools,
    Work,
    Agents,
    Ahma,
    Help,
}

impl Category {
    /// Every category, in the order a menu shows them.
    pub const ALL: [Category; 7] = [
        Self::Conversation,
        Self::Model,
        Self::Tools,
        Self::Work,
        Self::Agents,
        Self::Ahma,
        Self::Help,
    ];

    /// The heading a menu shows.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Conversation => "Conversation",
            Self::Model => "Model",
            Self::Tools => "Tools",
            Self::Work => "Work",
            Self::Agents => "Agents",
            Self::Ahma => "ahma",
            Self::Help => "Help",
        }
    }
}

/// One slash command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command {
    /// What is typed and what follows it, as a human reads it:
    /// `/mcp add http <url> [name]`. `<…>` must be given; `[…]` and `{…}` may
    /// be left out.
    pub usage: &'static str,
    /// What a menu calls it: `Add an HTTP MCP server`.
    pub title: &'static str,
    /// One line about it, for a list.
    pub about: &'static str,
    pub category: Category,
    pub authority: Authority,
    /// The command this is another spelling of. A menu shows a command once;
    /// a list of what can be typed shows every spelling.
    pub alias_of: Option<&'static str>,
}

impl Command {
    /// The part that is typed as written: `/mcp add http`.
    pub fn name(&self) -> &'static str {
        self.split().0
    }

    /// The arguments as shown, or nothing: `<url> [name]`.
    pub fn arguments(&self) -> &'static str {
        self.split().1
    }

    fn split(&self) -> (&'static str, &'static str) {
        match self.usage.find(['<', '[', '{']) {
            Some(at) => (self.usage[..at].trim_end(), &self.usage[at..]),
            None => (self.usage, ""),
        }
    }
}

const fn row(
    usage: &'static str,
    title: &'static str,
    about: &'static str,
    category: Category,
    authority: Authority,
) -> Command {
    Command {
        usage,
        title,
        about,
        category,
        authority,
        alias_of: None,
    }
}

/// Another spelling of `of`. Its title, category and class are read from the
/// command it names (`get`), so they cannot differ.
const fn alias(usage: &'static str, of: &'static str, about: &'static str) -> Command {
    Command {
        usage,
        title: "",
        about,
        category: Category::Help,
        authority: Authority::Shows,
        alias_of: Some(of),
    }
}

/// Every slash command a surface advertises, in the order a list shows them.
pub const COMMANDS: &[Command] = &[
    row(
        "/help",
        "Keyboard reference",
        "show keyboard reference",
        Category::Help,
        Authority::Shows,
    ),
    alias("/?", "/help", "show keyboard reference (alias)"),
    row(
        "/setup",
        "Set up ahma",
        "see what is set and allowed, and say what to change [what you want]",
        Category::Ahma,
        Authority::Saves,
    ),
    row(
        "/connect",
        "Connect a model",
        "connect an LLM, step by step (also /setup llm)",
        Category::Model,
        Authority::Saves,
    ),
    // A choice is used now. A session that may save answers also remembers it.
    row(
        "/provider",
        "Choose a provider",
        "select LLM provider",
        Category::Model,
        Authority::Session,
    ),
    row(
        "/model",
        "Choose a model",
        "select model for current provider",
        Category::Model,
        Authority::Session,
    ),
    row(
        "/minimize on",
        "Concise replies on",
        "ask the model for concise replies",
        Category::Model,
        Authority::Saves,
    ),
    row(
        "/minimize off",
        "Concise replies off",
        "stop asking for concise replies (default)",
        Category::Model,
        Authority::Saves,
    ),
    row(
        "/mcp on",
        "Give the model ahma's tools",
        "enable ahma as MCP tool server",
        Category::Tools,
        Authority::Saves,
    ),
    row(
        "/mcp off",
        "Take ahma's tools from the model",
        "disable ahma MCP tool server",
        Category::Tools,
        Authority::Saves,
    ),
    row(
        "/mcp list",
        "List MCP servers",
        "list configured MCP client servers",
        Category::Tools,
        Authority::Shows,
    ),
    // Starts each configured stdio server, a program ahma runs outside the sandbox.
    row(
        "/mcp refresh",
        "Refresh MCP tools",
        "refresh tools from configured MCP servers",
        Category::Tools,
        Authority::Host,
    ),
    row(
        "/mcp add http <url> [name]",
        "Add an HTTP MCP server",
        "add an HTTP MCP server",
        Category::Tools,
        Authority::Saves,
    ),
    row(
        "/mcp add stdio <cmd> [args] [--name <n>]",
        "Add a stdio MCP server",
        "add a stdio MCP server",
        Category::Tools,
        Authority::Host,
    ),
    row(
        "/mcp remove <name>",
        "Remove an MCP server",
        "remove a configured MCP server",
        Category::Tools,
        Authority::Saves,
    ),
    // An ahma tool runs in the session's sandbox. `/run <server>::<tool>` calls a
    // configured external MCP server, which is not in it.
    row(
        "/run <tool> {json}",
        "Run a tool",
        "invoke an ahma tool directly with optional JSON args",
        Category::Tools,
        Authority::Workspace,
    ),
    row(
        "/tools",
        "List tools",
        "list available ahma tools",
        Category::Tools,
        Authority::Shows,
    ),
    row(
        "/skills",
        "List skills",
        "list Agent Skills invocable with /<name>",
        Category::Tools,
        Authority::Shows,
    ),
    row(
        "/tasks",
        "Show the work",
        "focus the work view",
        Category::Work,
        Authority::Shows,
    ),
    row(
        "/chat",
        "Show or hide the chat",
        "open or close the chat pane",
        Category::Conversation,
        Authority::Shows,
    ),
    row(
        "/log",
        "Show ahma's log",
        "open log view window",
        Category::Work,
        Authority::Shows,
    ),
    row(
        "/scope",
        "Show the sandbox scope",
        "show the locked sandbox scope and its provenance",
        Category::Work,
        Authority::Shows,
    ),
    // What the log pane's keys do (SPEC R24.15.9).
    row(
        "/log wrap",
        "Wrap the log's lines",
        "wrap long log lines, or cut them at the edge",
        Category::Work,
        Authority::Shows,
    ),
    row(
        "/log files",
        "Switch log file",
        "choose which log file the pane shows",
        Category::Work,
        Authority::Shows,
    ),
    row(
        "/log filter [text]",
        "Filter the log",
        "show only log lines with the text; no text shows every line",
        Category::Work,
        Authority::Shows,
    ),
    // Read through the session's worker, which decides what may be shown.
    row(
        "/files [folder]",
        "Browse files",
        "browse this workspace's folders and read a document",
        Category::Work,
        Authority::Workspace,
    ),
    // A `log_monitor` tool call in the session's own MCP session.
    row(
        "/log file <path> [prompt]",
        "Monitor a log file",
        "start background log monitor on file",
        Category::Work,
        Authority::Workspace,
    ),
    row(
        "/approve",
        "Approve the question",
        "approve pending gate",
        Category::Work,
        Authority::Answers,
    ),
    row(
        "/reject",
        "Reject the question",
        "reject pending gate",
        Category::Work,
        Authority::Answers,
    ),
    row(
        "/clear",
        "Clear the conversation",
        "clear chat & finished windows (logs kept)",
        Category::Conversation,
        Authority::Session,
    ),
    row(
        "/resume",
        "Resume the saved conversation",
        "bring back this window's saved conversation (~/.ahma/transcripts)",
        Category::Conversation,
        Authority::Session,
    ),
    row(
        "/agent list",
        "List agent profiles",
        "list saved agent profiles",
        Category::Agents,
        Authority::Shows,
    ),
    row(
        "/agent save <name>",
        "Save an agent profile",
        "save current setup as an agent profile",
        Category::Agents,
        Authority::Saves,
    ),
    row(
        "/agent load <name>",
        "Load an agent profile",
        "load an agent profile",
        Category::Agents,
        Authority::Saves,
    ),
    row(
        "/agent delete <name>",
        "Delete an agent profile",
        "delete an agent profile",
        Category::Agents,
        Authority::Saves,
    ),
    // Writes `.ahma/exports/` in the workspace.
    row(
        "/export markdown",
        "Export as Markdown",
        "export chat transcript to markdown",
        Category::Conversation,
        Authority::Workspace,
    ),
    row(
        "/intro",
        "Tour of ahma",
        "ahma in one screen — Enter on a line for more",
        Category::Help,
        Authority::Shows,
    ),
    row(
        "/doctor",
        "Check ahma's health",
        "check ahma's health, or ask it anything about ahma; fixes only with your OK",
        Category::Ahma,
        Authority::Workspace,
    ),
    row(
        "/doctor fix <n>",
        "Apply a doctor fix",
        "apply fix n from the last /doctor report (asks first)",
        Category::Ahma,
        Authority::Saves,
    ),
    alias("/getting-started", "/intro", "same as /intro"),
    row(
        "/settings [search]",
        "Settings",
        "every setting: model, trust & access, tools, sandbox — [search] jumps to a row",
        Category::Ahma,
        Authority::Saves,
    ),
    row(
        "/sync",
        "Tool calls wait for results",
        "tool calls wait for their result (default; saved to settings)",
        Category::Ahma,
        Authority::Saves,
    ),
    row(
        "/async",
        "Tool calls return an id",
        "tool calls return an id, collect with await (saved to settings)",
        Category::Ahma,
        Authority::Saves,
    ),
    row(
        "/analyze [op_id]",
        "Analyze an operation",
        "ask the LLM to analyze an operation",
        Category::Work,
        Authority::Workspace,
    ),
    // The work list's letter keys, from the box (SPEC R24.15.7).
    row(
        "/projects [all|here]",
        "This project or all projects",
        "show this project's work, or every project's",
        Category::Work,
        Authority::Session,
    ),
    row(
        "/cancel [op_id]",
        "Cancel a command",
        "cancel the selected running command, or the one named",
        Category::Work,
        Authority::Workspace,
    ),
    row(
        "/pin [op_id]",
        "Pin a command",
        "pin or unpin the selected command, or the one named",
        Category::Work,
        Authority::Session,
    ),
    row(
        "/access [op_id]",
        "Ask again for access",
        "ask again for the access a denied command needed",
        Category::Work,
        Authority::Workspace,
    ),
    row(
        "/compact",
        "Compact the conversation",
        "keep only the last 4 turns (the model sees less)",
        Category::Conversation,
        Authority::Session,
    ),
    row(
        "/provider add",
        "Add a provider",
        "add a provider to the registry",
        Category::Model,
        Authority::Saves,
    ),
    row(
        "/provider numctx",
        "Set the context length",
        "set the context length for the current provider",
        Category::Model,
        Authority::Saves,
    ),
    row(
        "/quit",
        "Quit",
        "quit the application",
        Category::Ahma,
        Authority::Session,
    ),
];

/// The command with this usage or name, an alias resolved to the command it
/// names (keeping its own usage and sentence).
pub fn get(usage_or_name: &str) -> Option<Command> {
    let found = COMMANDS
        .iter()
        .find(|c| c.usage == usage_or_name || c.name() == usage_or_name)?;
    let Some(of) = found.alias_of else {
        return Some(*found);
    };
    let target = COMMANDS.iter().find(|c| c.usage == of)?;
    Some(Command {
        usage: found.usage,
        about: found.about,
        alias_of: found.alias_of,
        ..*target
    })
}

/// The commands of one category that a menu shows: no aliases.
pub fn in_category(category: Category) -> impl Iterator<Item = &'static Command> {
    COMMANDS
        .iter()
        .filter(move |c| c.alias_of.is_none() && c.category == category)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_can_be_typed_listed_and_put_in_a_menu() {
        assert!(COMMANDS.len() >= 44, "the table is the whole list");
        for c in COMMANDS {
            assert!(c.usage.starts_with('/'), "{}", c.usage);
            assert!(
                !c.name().contains(['<', '[', '{']) && !c.name().ends_with(' '),
                "{}: {:?} is typed as written",
                c.usage,
                c.name()
            );
            assert_eq!(
                format!("{} {}", c.name(), c.arguments()).trim_end(),
                c.usage,
                "a usage is its name and its arguments"
            );
            assert!(!c.about.is_empty(), "{} says nothing", c.usage);

            let shown = get(c.usage).unwrap_or_else(|| panic!("{} is not found", c.usage));
            let title = shown.title;
            assert!(
                title.chars().next().is_some_and(char::is_uppercase),
                "{}: a title starts with a capital: {title:?}",
                c.usage
            );
            assert!(
                !title.ends_with('.') && title.chars().count() <= 34,
                "{}: a title is a short label, not a sentence: {title:?}",
                c.usage
            );
            assert!(
                !title.contains('/') && !title.contains('<'),
                "{}: a title is words, not what is typed: {title:?}",
                c.usage
            );
        }
    }

    #[test]
    fn a_usage_and_a_menu_title_each_name_one_command() {
        for (i, c) in COMMANDS.iter().enumerate() {
            for other in &COMMANDS[i + 1..] {
                assert_ne!(c.usage, other.usage);
                if c.alias_of.is_none() && other.alias_of.is_none() {
                    assert_ne!(c.title, other.title, "{} and {}", c.usage, other.usage);
                }
            }
        }
    }

    #[test]
    fn an_alias_is_the_command_it_names() {
        let aliases: Vec<&Command> = COMMANDS.iter().filter(|c| c.alias_of.is_some()).collect();
        assert_eq!(
            aliases.iter().map(|c| c.usage).collect::<Vec<_>>(),
            ["/?", "/getting-started"]
        );
        for a in aliases {
            let of = a.alias_of.unwrap();
            let target = COMMANDS
                .iter()
                .find(|c| c.usage == of)
                .unwrap_or_else(|| panic!("{} names {of}, which is not a command", a.usage));
            assert!(target.alias_of.is_none(), "{of} is itself an alias");
            let shown = get(a.usage).unwrap();
            assert_eq!(
                (shown.title, shown.category, shown.authority),
                (target.title, target.category, target.authority)
            );
            assert_eq!((shown.usage, shown.about), (a.usage, a.about));
        }
    }

    #[test]
    fn every_category_has_something_and_a_menu_shows_each_command_once() {
        let mut shown = 0;
        for category in Category::ALL {
            let n = in_category(category).count();
            assert!(n > 0, "{} is an empty menu", category.title());
            shown += n;
        }
        let aliases = COMMANDS.iter().filter(|c| c.alias_of.is_some()).count();
        assert_eq!(shown + aliases, COMMANDS.len());
    }

    /// The class is the most a command can do, so the forms of one command
    /// that write or run something are classed above the forms that only
    /// look.
    #[test]
    fn a_form_that_writes_is_classed_above_the_form_that_looks() {
        let class = |usage: &str| get(usage).unwrap_or_else(|| panic!("{usage}")).authority;
        assert!(class("/mcp list") < class("/mcp remove"));
        assert!(class("/agent list") < class("/agent save"));
        assert!(class("/doctor") < class("/doctor fix"));
        assert!(class("/provider") < class("/provider add"));
        assert!(class("/log") < class("/log file"));
        assert_eq!(class("/mcp add stdio"), Authority::Host);
        assert_eq!(class("/settings"), Authority::Saves);
        assert_eq!(class("/approve"), Authority::Answers);
        assert_eq!(class("/run"), Authority::Workspace);
        assert_eq!(class("/help"), Authority::Shows);
    }

    #[test]
    fn a_command_is_found_by_its_usage_or_by_its_name() {
        let by_usage = get("/mcp add http <url> [name]").unwrap();
        assert_eq!(get("/mcp add http"), Some(by_usage));
        assert_eq!(by_usage.name(), "/mcp add http");
        assert_eq!(by_usage.arguments(), "<url> [name]");
        assert_eq!(get("/quit").unwrap().arguments(), "");
        assert_eq!(get("/exit"), None);
        assert_eq!(get("/mcp"), None, "a head alone is not a command");
    }
}
