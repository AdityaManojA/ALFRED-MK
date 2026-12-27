//! Claude Code on this computer: where the command is, and the apps connected to it.
use std::path::PathBuf;

use crate::proc::{Cmd, ProcResult};
use crate::{Core, Res, bail, user};

/// The CLI. An app started at sign-in gets a bare PATH, so the install places are tried
/// (which() already covers Homebrew and /usr/local).
pub fn exe(core: &Core) -> Res<String> {
    if let Some(found) = core.proc.which("claude") {
        return Ok(found);
    }
    let name = format!("claude{}", std::env::consts::EXE_SUFFIX);
    let home = core.paths.user_home();
    [".local/bin", ".claude/local"]
        .iter()
        .map(|d| home.join(d).join(&name))
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
        .ok_or_else(|| user!("Claude Code is not installed on this PC."))
}

/// Every child gets this: no API key, so the subscription is used.
pub fn cmd(argv: Vec<String>, timeout_s: f64) -> Cmd {
    Cmd::new(argv).timeout(timeout_s).env_remove("ANTHROPIC_API_KEY").env_remove("ANTHROPIC_AUTH_TOKEN")
}

/// Where its requests run: claude_workdir, else the user's home.
pub fn workdir(core: &Core) -> PathBuf {
    let home = core.paths.user_home();
    let own = core.config.str("claude_workdir");
    match own.strip_prefix('~') {
        _ if own.is_empty() => home.to_owned(),
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => own.into(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Link {
    Connected,
    SignIn,
    Failed,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Connection {
    pub name: String,
    pub link: Link,
}

/// What ask_claude can reach, as "claude mcp list" tells it. It tests each one, which takes seconds.
pub fn connections(core: &Core) -> Res<Vec<Connection>> {
    let argv = [&exe(core)?, "mcp", "list"].map(str::to_owned).into();
    let done = core.proc.run(&cmd(argv, 45.0).cwd(workdir(core)));
    match done {
        ProcResult { code: 127, .. } => bail!("Claude Code is not installed on this PC."),
        ProcResult { code: 124, .. } => bail!("Claude took too long to answer. Try again."),
        // its own words may hold an address or a command with a key in it
        _ if !done.ok() => bail!("Claude could not list its connections. Try again."),
        _ => Ok(parse(&done.text())),
    }
}

/// Lines of "<name>: <address or command> - <mark> <state>". The middle part can hold a key, so it is
/// dropped here and never leaves this function.
fn parse(text: &str) -> Vec<Connection> {
    let line = |l: &str| {
        let (name, rest) = l.trim().split_once(": ")?;
        let state = rest.rsplit_once(" - ")?.1.to_lowercase();
        let link = match () {
            _ if state.contains("authenticat") => Link::SignIn,
            _ if state.contains("connected")
                && !state.contains("disconnected")
                && !state.contains("not ") =>
            {
                Link::Connected
            }
            _ => Link::Failed,
        };
        let name = name.trim().trim_start_matches("claude.ai ");
        // "plugin:<plugin>:<server>"
        let name = if name.starts_with("plugin:") { name.rsplit(':').next()? } else { name };
        (!name.is_empty()).then(|| Connection { name: name.to_owned(), link })
    };
    let mut all: Vec<_> = text.lines().filter_map(line).collect();
    all.sort_by_key(|c| (c.link, c.name.to_lowercase()));
    all
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::proc::Proc;
    use crate::testkit::TestBed;

    const LIST: &str = "Checking MCP server health…\n\n\
        claude.ai Slack: https://mcp.slack.test/mcp - ! Needs authentication\n\
        claude.ai Gmail: https://gmail.test/mcp/v1 - ✔ Connected\n\
        plugin:maps:atlas: npx -y atlas --token=SECRET - x - ✔ Connected\n\
        notes: /opt/notes serve - ✘ Failed to connect\n\
        api: https://api.test/?key=SECRET (HTTP) - ✘ Not connected\n";

    #[test]
    fn the_list_gives_names_and_states_and_no_addresses() {
        let all = parse(LIST);
        let short: Vec<_> = all.iter().map(|c| (c.name.as_str(), c.link)).collect();
        assert_eq!(
            short,
            [
                ("atlas", Link::Connected),
                ("Gmail", Link::Connected),
                ("Slack", Link::SignIn),
                ("api", Link::Failed),
                ("notes", Link::Failed),
            ]
        );
        assert!(!format!("{all:?}").contains("SECRET"));
        assert!(parse("No MCP servers configured. Use `claude mcp add` to add a server.\n").is_empty());
    }

    #[test]
    #[ignore = "asks the claude command of this computer"]
    fn the_real_list_is_understood() {
        let done =
            crate::proc::RealProc::new().run(&cmd(["claude", "mcp", "list"].map(str::to_owned).into(), 45.0));
        let (text, all) = (done.text(), parse(&done.text()));
        assert!(done.ok() && all.len() == text.lines().filter(|l| l.contains(" - ")).count());
        assert!(all.iter().all(|c| !c.name.contains("://")));
        let of = |link| all.iter().filter(|c| c.link == link).count();
        eprintln!(
            "{} connected, {} to sign in, {} failed",
            of(Link::Connected),
            of(Link::SignIn),
            of(Link::Failed)
        );
    }

    #[test]
    fn a_missing_slow_or_failing_command_is_a_sentence() {
        let bed = TestBed::new();
        for (code, err, said) in [
            (124, "timeout", "Claude took too long to answer. Try again."),
            (127, "not found", "Claude Code is not installed on this PC."),
            (1, "bad token SECRET", "Claude could not list its connections. Try again."),
        ] {
            bed.proc.on_result(&["claude", "mcp", "list"], code, "", err);
            assert_eq!(connections(&bed.core).unwrap_err().say, said);
        }
        let ran = bed.proc.ran.lock()[0].clone();
        assert!(ran.timeout_s <= 60.0 && ran.env_remove.iter().any(|k| k == "ANTHROPIC_API_KEY"));
        bed.proc.missing.lock().push("claude".into());
        assert_eq!(connections(&bed.core).unwrap_err().say, "Claude Code is not installed on this PC.");
    }
}
