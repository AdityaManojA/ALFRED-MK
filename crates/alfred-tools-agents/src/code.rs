//! code_helper, dev_agent.
use std::path::{Path, PathBuf};

use alfred_core::proc::{Cmd, Proc};
use alfred_core::services::{Ask, llm_failed};
use alfred_core::store::atomic_write;
use alfred_core::tool::{boolean, integer, string};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, bail};

use crate::claude::{TIMEOUT_S, run_claude};

const BUILD_TOOLS: [&str; 5] = ["Read", "Glob", "Grep", "Write", "Edit"]; // no Bash: nothing runs
const MAX_EDIT_CHARS: usize = 60_000;
const BOM: char = '\u{feff}';

fn interpreter(suffix: &str, windows: bool, proc: &dyn Proc) -> Option<&'static [&'static str]> {
    Some(match suffix {
        // python.org installs py and python, the Microsoft Store may install only python
        "py" if windows => {
            let all: [&[&str]; 3] = [&["py"], &["python"], &["python3"]];
            all.into_iter().find(|p| proc.which(p[0]).is_some()).unwrap_or(all[0])
        }
        // Windows refuses scripts by default; the user has said Yes to this one
        "ps1" if windows => &["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File"],
        "py" => &["python3"],
        "js" => &["node"],
        "ts" => &["ts-node"],
        "sh" => &["bash"],
        "ps1" => &["powershell", "-File"],
        "rb" => &["ruby"],
        "php" => &["php"],
        _ => return None,
    })
}

fn extension(language: &str) -> &'static str {
    match language {
        "python" => ".py",
        "javascript" => ".js",
        "typescript" => ".ts",
        "bash" | "shell" => ".sh",
        "ruby" => ".rb",
        "php" => ".php",
        "html" => ".html",
        "css" => ".css",
        "go" => ".go",
        "rust" => ".rs",
        "java" => ".java",
        "c" => ".c",
        "c++" => ".cpp",
        "swift" => ".swift",
        "sql" => ".sql",
        "powershell" => ".ps1",
        _ => ".txt",
    }
}

/// Words as a POSIX shell would split them, with no shell (Python's shlex.split). None for an
/// open quote or a trailing backslash. On Windows a backslash belongs to the path it is in.
fn split_args(line: &str, windows: bool) -> Option<Vec<String>> {
    let (mut words, mut word) = (vec![], None::<String>);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c.is_whitespace() {
            words.extend(word.take());
            continue;
        }
        let out = word.get_or_insert_default();
        match c {
            '\\' if !windows => out.push(chars.next()?),
            '\'' => loop {
                match chars.next()? {
                    '\'' => break,
                    c => out.push(c),
                }
            },
            '"' => loop {
                match chars.next()? {
                    '"' => break,
                    '\\' => {
                        let next = chars.next()?;
                        if next != '"' && (windows || next != '\\') {
                            out.push('\\');
                        }
                        out.push(next);
                    }
                    c => out.push(c),
                }
            },
            c => out.push(c),
        }
    }
    words.extend(word);
    Some(words)
}

fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// The reply without the markdown fence around all of it. Fences inside belong to the file.
fn unfence(text: &str) -> &str {
    let text = text.trim();
    let fence = &text[..text.len() - text.trim_start_matches('`').len()];
    if fence.len() < 3 {
        return text;
    }
    let Some((_, rest)) = text.split_once('\n') else { return text };
    let (body, last) = rest.rsplit_once('\n').unwrap_or(("", rest));
    if last.trim() == fence { body.trim_end() } else { text }
}

/// Code from the model, without the markdown fence it likes to add.
fn generate(ctx: &ToolCtx, prompt: String) -> Res<String> {
    let llm = ctx.services.llm.need()?;
    let text = llm.text(&Ask::smart(prompt).timeout(60.0)).unwrap_or_default();
    if ctx.cancel.is_set() {
        bail!("Stopped."); // before anything is saved or asked
    }
    let code = unfence(&text);
    if code.is_empty() {
        return Err(llm_failed(&*llm, "I could not generate that code right now."));
    }
    Ok(format!("{code}\n"))
}

/// Copy a file that is about to be replaced into the undo folder.
fn copy_aside(ctx: &ToolCtx, path: &Path) -> Res<PathBuf> {
    let dir = ctx.core.paths.cache_dir().join("undo");
    std::fs::create_dir_all(&dir)?;
    let stamp = std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos();
    let backup = dir.join(format!("{stamp}-{}", name_of(path)));
    std::fs::copy(path, &backup)?;
    Ok(backup)
}

/// Windows PowerShell reads a script as UTF-8 only when it starts with a byte order mark.
fn mark(path: &Path, code: String, windows: bool) -> String {
    let script = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ps1"));
    if windows && script && !code.starts_with(BOM) { format!("{BOM}{code}") } else { code }
}

/// Write generated code; an existing file is replaced only after the on-screen Yes, and undo restores it.
fn save(ctx: &ToolCtx, path: PathBuf, code: String) -> Res<String> {
    let exists = path.exists();
    let code = mark(&path, code, cfg!(windows));
    let (name, shown) = (name_of(&path), path.display().to_string());
    let (held, target) = (ctx.clone(), path);
    let write = move || {
        let name = name_of(&target);
        let backup = if target.exists() { Some(copy_aside(&held, &target)?) } else { None };
        atomic_write(&target, code.as_bytes())?;
        if let Some(backup) = backup {
            let (target, said) = (target.clone(), name.clone());
            held.core.store.push_undo(
                &format!("write {name}"),
                Box::new(move || match std::fs::read(&backup).map(|old| atomic_write(&target, &old)) {
                    Ok(Ok(())) => format!("Restored the previous {said}."),
                    _ => format!("I could not restore {said}."),
                }),
            );
        }
        held.show(&name, &code);
        let folder = target.parent().map(name_of).unwrap_or_default();
        Ok(format!("Saved {name} in {folder}."))
    };
    if exists {
        return Ok(ctx.confirm(
            &format!("code_overwrite:{shown}"),
            &format!("Overwrite {name}"),
            &format!("Replace {shown} with newly generated code."),
            write,
        ));
    }
    write()
}

fn existing(args: &Args, ctx: &ToolCtx) -> Res<PathBuf> {
    let raw = args.str("file_path");
    if raw.is_empty() {
        bail!("Which file?");
    }
    let path = ctx.core.guard.check_read(&raw)?;
    if !path.is_file() {
        bail!("I could not find {}.", name_of(&path));
    }
    Ok(path)
}

fn read_text(path: &Path) -> Res<String> {
    let bytes = std::fs::read(path)?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(text.strip_prefix(BOM).unwrap_or(&text).to_owned())
}

fn write_new(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let what = args.str("description");
    if what.is_empty() {
        bail!("What should the code do?");
    }
    let language = args.str_or("language", "python").to_lowercase();
    let mut target = args.str("output_path");
    if target.is_empty() {
        target = format!("alfred_code{}", extension(&language));
    }
    let path = ctx.core.guard.check_write(&target)?; // relative names land on the Desktop
    let prompt = format!("Write a complete {language} file that does this: {what}\nReturn only the code.");
    let code = generate(ctx, prompt)?;
    save(ctx, path, code)
}

fn edit(args: &Args, ctx: &ToolCtx, change: &str) -> Res<String> {
    let found = existing(args, ctx)?;
    let path = ctx.core.guard.check_write(&found.to_string_lossy())?;
    let mut change = change.to_owned();
    for key in ["description", "instruction"] {
        if change.is_empty() {
            change = args.str(key);
        }
    }
    if change.is_empty() {
        bail!("What should I change in it?");
    }
    let old = read_text(&path)?;
    if old.chars().count() > MAX_EDIT_CHARS {
        bail!("That file is too large for me to edit safely."); // never rewrite what was seen in part
    }
    let prompt =
        format!("Change this file as asked: {change}\nReturn the whole new file and only the code.\n\n{old}");
    let code = generate(ctx, prompt)?;
    save(ctx, path, code)
}

fn explain(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let mut code = args.str("code");
    if code.is_empty() && !args.str("file_path").is_empty() {
        code = read_text(&existing(args, ctx)?)?;
    }
    if code.is_empty() {
        bail!("Give me the code or the file to look at.");
    }
    let mut focus = args.str("description");
    if !focus.is_empty() {
        focus = format!(" Focus on: {focus}.");
    }
    let code: String = code.chars().take(8000).collect();
    let prompt =
        format!("Explain this code in three to six plain spoken sentences, no markdown.{focus}\n\n{code}");
    let llm = ctx.services.llm.need()?;
    let answer = llm.text(&Ask::smart(prompt).timeout(60.0)).unwrap_or_default();
    if answer.trim().is_empty() {
        return Err(llm_failed(&*llm, "I could not explain that right now."));
    }
    Ok(answer.trim().chars().take(600).collect())
}

/// Run a script after the on-screen Yes: it can do anything the user can, past every guard.
fn run(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let path = existing(args, ctx)?;
    let suffix = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let Some(interpreter) = interpreter(&suffix, cfg!(windows), &*ctx.core.proc) else {
        let kind = path.extension().map(|e| format!(".{}", e.to_string_lossy()));
        bail!("I do not know how to run {} files.", kind.as_deref().unwrap_or("that kind of"));
    };
    let Some(extra) = split_args(&args.str("args"), cfg!(windows)) else {
        bail!("I could not read those arguments.")
    };
    let limit = args.int("timeout", 30)?.clamp(1, 120);
    let script = std::fs::read(&path)?;
    let text = String::from_utf8_lossy(&script);
    if text.chars().count() > MAX_EDIT_CHARS {
        bail!("That script is too large to show you before it runs."); // never run what was not shown
    }
    let name = name_of(&path);
    let shown = path.display().to_string();
    let given = extra.iter().map(|a| format!("{a:?}")).collect::<Vec<_>>().join(" ");
    let given = if given.is_empty() { "none" } else { &given };
    let detail = format!("File: {shown}\nArguments: {given}\n\n{text}");
    let title = format!("Run {name}");
    let held = ctx.clone();
    let mut argv: Vec<String> = interpreter.iter().map(|s| (*s).to_owned()).collect();
    if cfg!(windows)
        && let Some(full) = ctx.core.proc.which(&argv[0])
    {
        argv[0] = full; // a bare "ts-node" does not start ts-node.cmd
    }
    argv.push(path.to_string_lossy().into_owned());
    argv.extend(extra);
    let mut cmd = Cmd::new(argv).timeout(limit as f64);
    if cfg!(windows) {
        cmd = cmd.env("PYTHONIOENCODING", "utf-8"); // into a pipe Python writes the ANSI code page
    }
    if let Some(folder) = path.parent() {
        cmd = cmd.cwd(folder);
    }
    Ok(ctx.confirm(&format!("code_run:{shown}"), &title, &detail, move || {
        if std::fs::read(&path)? != script {
            bail!("{name} changed after I showed it to you, so I did not run it.");
        }
        let done = held.core.proc.run(&cmd);
        match done.code {
            127 => {
                bail!("{} is not installed.", if interpreter[0] == "py" { "Python" } else { interpreter[0] })
            }
            124 => bail!("{name} did not finish within {limit} seconds."),
            _ => {}
        }
        let out = done.text();
        let output = if done.ok() || done.err.is_empty() { out.trim() } else { done.err.trim() };
        if !output.is_empty() {
            held.show(&format!("Output of {name}"), &output.chars().take(4000).collect::<String>());
        }
        let skip = output.chars().count().saturating_sub(300);
        let tail =
            output.chars().skip(skip).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
        Ok(match (done.ok(), tail.is_empty()) {
            (true, true) => format!("{name} ran without errors."),
            (true, false) => format!("{name} ran without errors. Output: {tail}"),
            (false, true) => format!("{name} exited with code {}.", done.code),
            (false, false) => format!("{name} exited with code {}. {tail}", done.code),
        })
    }))
}

/// Pick the action from what was given, without a model call.
fn auto(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let what = args.str("description").to_lowercase();
    if !args.str("file_path").is_empty() {
        if what.is_empty() {
            return explain(args, ctx);
        }
        let first = what.split(|c: char| !(c.is_alphanumeric() || c == '_')).next();
        if matches!(first, Some("run" | "execute" | "start")) {
            return run(args, ctx);
        }
        return edit(args, ctx, "");
    }
    if args.str("code").is_empty() { write_new(args, ctx) } else { explain(args, ctx) }
}

fn code_helper(args: &Args, ctx: &ToolCtx) -> Res<String> {
    const ACTIONS: [&str; 8] =
        ["write", "edit", "explain", "run", "build", "optimize", "screen_debug", "auto"];
    match args.choice("action", &ACTIONS, "auto")?.as_str() {
        "write" | "build" => write_new(args, ctx),
        "edit" => edit(args, ctx, ""),
        "optimize" => edit(args, ctx, "Make it faster and clearer without changing what it does."),
        "explain" | "screen_debug" => explain(args, ctx),
        "run" => run(args, ctx),
        _ => auto(args, ctx),
    }
}

fn dev_agent(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = args.str_or("action", "build").to_lowercase();
    if matches!(action.as_str(), "heal" | "repair" | "fix_error" | "apply_patch" | "approve_patch") {
        bail!("Self-repair is not available. Ask Claude to look at the error.");
    }
    if action != "build" {
        bail!("Unknown action '{action}'. Use: build.");
    }
    let what = args.str("description");
    if what.is_empty() {
        bail!("What should the project do?");
    }
    let wanted = Some(args.str("project_name")).filter(|n| !n.is_empty()).unwrap_or_else(|| what.clone());
    let joined = wanted
        .to_lowercase()
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join("_");
    let cut: String = joined.chars().take(40).collect();
    let name = match cut.trim_matches('_') {
        "" => "project",
        n => n,
    };
    let folder = ctx.core.paths.user_folder("Documents").join("Alfred Projects").join(name);
    let folder = ctx.core.guard.check_write(&folder.to_string_lossy())?;
    std::fs::create_dir_all(&folder)?;
    let language = args.str_or("language", "python");
    let request = format!(
        "Build this project in the current folder, in {language}: {what}\nWrite every file it needs, \
         with a short README that says how to run it. Do not install or run anything."
    );
    let (text, _) = run_claude(ctx, &request, &folder, Some(&BUILD_TOOLS), "")?;
    let text: String = text.chars().take(1000).collect();
    Ok(format!("The project is in Documents, Alfred Projects, {name}. Claude says: {text}"))
}

pub(crate) fn register(reg: &mut Registry) {
    let dev = Tool::new(
        "dev_agent",
        "Build a small software project: Claude Code writes the files into a new folder under \
         Documents, Alfred Projects. Nothing is installed or run. Takes a minute or more: say it \
         has started, then read the result. action: build",
        dev_agent,
    )
    .param("action", string("build (the default)"))
    .param("tool_name", string("Unused."))
    .param("error_trace", string("Unused."))
    .param("script_path", string("Unused."))
    .param("auto_approve", boolean("Unused."))
    .param("description", string("What the project should do."))
    .param("language", string("Programming language (default: python)."))
    .param("project_name", string("Optional project folder name."))
    .param("timeout", integer("Unused."))
    .needs("Claude Code", |core, _| alfred_core::claude::exe(core).is_ok())
    .non_blocking()
    .timeout(TIMEOUT_S.into());
    reg.add(dev);
    let helper = Tool::new(
        "code_helper",
        "Write, edit, explain or run a code file. Files are saved on the Desktop unless \
         output_path says otherwise; replacing an existing file asks on screen first. action: \
         write | edit | explain | run | build | auto",
        code_helper,
    )
    .param("action", string("write | edit | explain | run | build | auto (default: auto)"))
    .param("description", string("What the code should do or what change to make."))
    .param("language", string("Programming language (default: python)."))
    .param("output_path", string("Where to save the file."))
    .param("file_path", string("Path to an existing file for edit, explain or run."))
    .param("code", string("Raw code to explain."))
    .param("args", string("Command-line arguments for run."))
    .param("timeout", integer("Run timeout in seconds (default 30, at most 120)."))
    .required(&["action"])
    .non_blocking()
    .timeout(200.0);
    reg.add(helper);
}

#[cfg(test)]
mod tests {
    use super::{interpreter, mark, read_text, split_args, unfence};
    use alfred_core::testkit::{FakeProc, TestBed};

    #[test]
    fn only_a_fence_around_the_whole_reply_is_removed() {
        let readme = "# App\n```bash\nmake\n```\nThen run it.";
        assert_eq!(unfence(readme), readme);
        assert_eq!(unfence(&format!("```markdown\n{readme}\n```\n")), readme);
        assert_eq!(unfence(&format!("````md\n{readme}\n````")), readme);
        let starts = "```bash\nmake\n```\nThen run it.";
        assert_eq!(unfence(starts), starts);
        assert_eq!(unfence("```py\n    x = 1\n```"), "    x = 1");
        assert_eq!((unfence("```\n```"), unfence("```"), unfence("x")), ("", "```", "x"));
    }

    #[test]
    fn arguments_split_like_a_shell_without_one() {
        let split = |s| split_args(s, false).unwrap();
        assert_eq!(split(r#"--name "two words" -v"#), ["--name", "two words", "-v"]);
        assert_eq!(split(r#"'a b'c\ d "e\"f\n" """#), ["a bc d", r#"e"f\n"#, ""]);
        assert_eq!(split("$(rm) ; x|y"), ["$(rm)", ";", "x|y"]);
        assert!(split("  ").is_empty());
        for bad in ["\"open", "'open", "end\\"] {
            assert_eq!(split_args(bad, false), None, "{bad}");
        }
        let windows =
            split_args(r#"C:\Users\me\a.csv "D:\my files\b.csv" "\\nas\c" "say \"hi\"" end\"#, true);
        let want = [r"C:\Users\me\a.csv", r"D:\my files\b.csv", r"\\nas\c", r#"say "hi""#, r"end\"];
        assert_eq!(windows.unwrap(), want);
    }

    #[test]
    fn a_powershell_script_is_marked_as_utf_8_on_windows_only() {
        let bed = TestBed::new();
        let path = bed.dir.join("a.PS1");
        let marked = mark(&path, "'–'".into(), true);
        assert_eq!(marked, "\u{feff}'–'");
        assert_eq!(mark(&path, marked.clone(), true), marked);
        std::fs::write(&path, &marked).unwrap();
        assert_eq!(read_text(&path).unwrap(), "'–'");
        assert_eq!(mark(&path, "x".into(), false), "x");
        assert_eq!(mark(&bed.dir.join("a.py"), "x".into(), true), "x");
    }

    #[test]
    fn windows_has_its_own_names_for_the_interpreters() {
        let proc = FakeProc::default();
        let first = |suffix, windows| interpreter(suffix, windows, &proc).unwrap();
        assert_eq!((first("py", false), first("py", true)), (&["python3"][..], &["py"][..]));
        assert_eq!((first("ps1", false).len(), first("ps1", true).len()), (2, 5));
        proc.missing.lock().push("py".into());
        assert_eq!(first("py", true), ["python"]);
    }
}
