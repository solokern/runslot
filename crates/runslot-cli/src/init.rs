//! `runslot init`: the text that makes an agent use runslot. It never edits a file.

#![forbid(unsafe_code)]

/// What all hosts have in common.
pub(crate) const GUIDE: &str = include_str!("../assets/agent-guide.md");

/// The program that reads the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Host {
    Claude,
    Codex,
    Cursor,
    /// Any agent that knows the `SKILL.md` format.
    Skill,
}

impl Host {
    pub(crate) fn parse(name: &str) -> Result<Self, &'static str> {
        match name {
            "claude" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            "cursor" => Ok(Self::Cursor),
            "skill" => Ok(Self::Skill),
            _ => Err("claude, codex, cursor or skill"),
        }
    }
}

const FOR_CLAUDE: &str = "- The Bash tool has a time limit of its own. Set it above `--wait` plus `--timeout`, or run the command in the background and use `runslot wait` on its output file.\n";
const FOR_CODEX: &str = "- `runslot` writes to a small folder of its own, which `runslot config --show` calls `state_dir`. If the sandbox refuses that, ask for the folder to be added to `writable_roots`. Do not use `--state-dir` to put it somewhere else: agents with different folders do not see each other.\n";
const CURSOR_HEAD: &str = "---\ndescription: Run builds, tests and other heavy commands through runslot, so that agents on this computer take turns\nalwaysApply: true\n---\n\n";
const SKILL_HEAD: &str = "---\nname: runslot\ndescription: Shares one computer between several agents. Use it before every build, test suite or other heavy command, to wait for a text in a log file instead of polling, to lease an emulator, an iOS simulator or anything else there is only one of, and when memory is short or a build seems stuck.\n---\n\n";

/// The text, and where it belongs.
pub(crate) fn snippet(host: Option<Host>) -> (String, &'static str) {
    match host {
        None => (GUIDE.to_owned(), "add this to AGENTS.md"),
        Some(Host::Claude) => (format!("{GUIDE}{FOR_CLAUDE}"), "add this to CLAUDE.md"),
        Some(Host::Codex) => (format!("{GUIDE}{FOR_CODEX}"), "add this to AGENTS.md"),
        Some(Host::Cursor) => (
            format!("{CURSOR_HEAD}{GUIDE}"),
            "save this as .cursor/rules/runslot.mdc",
        ),
        Some(Host::Skill) => (
            format!("{SKILL_HEAD}{GUIDE}"),
            "save this as runslot/SKILL.md in the folder where your agent keeps skills",
        ),
    }
}
