//! Alfred. Without arguments: the app.
// A release build on Windows is a window program, not a console one.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
use std::io::Write;
use std::sync::Arc;

use alfred_app::lifecycle::{App, OnFirstPass, watch_signals};
use alfred_app::{check, drill_cli, task_cli, wiring};
use alfred_core::proc::{Proc, RealProc};
use alfred_core::store::{JsonExt, read_json};
use alfred_core::{Boot, Core, Res, Services, json};
use alfred_ui_kit::UiDeps;

const USAGE: &str = "Usage: alfred [--check | --tools | --overlay-demo | --notch-demo | --browser-task GOAL [options] | --point TARGET [options]
              | --delegate GOAL [--plan-only] | --drill [options] | --screen-mode FILE X,Y X,Y ... | --shortcut KEYS | --import-memory FILE]

  (nothing)  run the app
  --check    build everything without a window, microphone or connection, and print what works
  --tools    print the names of the voice tools
  --overlay-demo
             show every on-screen mark, card and card control once, then the orb and a job then what moves and game mode, then molecules and 3D models (85 s; ALFRED_DEMO=models: only those, 8 s; ALFRED_DEMO=orb: only the orb and a job, 20 s; ALFRED_DEMO=motion: only what moves and game mode, 20 s), without a microphone or connection
  --notch-demo
             show the capsule at the notch in each of its states (12 s), without a microphone or connection
  --browser-task GOAL
             run one browser_task without a window, microphone or conversation; the trace goes to
             stderr, the answer to stdout. Options:
               --tab current|NAME   work in a tab that is already open
               --start-url URL      the page to begin on
               --browser NAME       safari, chrome, brave or edge
               --window ID          stay in the only tab of the browser window with this AppleScript id
  --delegate GOAL [--plan-only]
             divide a task into parts and work through them, as delegate_task does, or only print the
             plan. No window is open, so nothing that needs a Yes happens; the trace goes to stderr.
  --point TARGET
             point at TARGET in the app in front, as show_on_screen does, and print as JSON what was
             chosen, where, and what else fits. ALFRED_MARKS_PHOTO=1 lets screenshots see the marks.
             Options:
               --say WORDS          what the user said, word for word
               --style STYLE        ring, frame, underline, ...
               --hold SECONDS       how long the marks stay (2; at most the 8 of the tool)
               --from page          find it the way browser_task does
               --window ID          as above
  --drill    put the test sentences of spec/drill/cases.jsonl to the real voice model, as text, for a
             made-up user. Tools are never run: they get canned answers. Then judge the results with
             spec/drill/judge.py. Options:
               --smoke              only the 25 cases marked for a quick look
               --only ID,ID         only these; a name without its number (screen) takes the group
               --limit N            at most N cases
               --out FILE           where the results go; cases that are in it already are skipped
  --screen-mode FILE X,Y X,Y ...
             screen mode without a human: draw a line through these points of the desktop, take the
             picture of the place into FILE (JPEG), ask a question, close (2 s). No connection.
  --shortcut KEYS
             how a shortcut such as rcmd+down is read, what clashes, and whether macOS takes it
  --import-memory FILE
             add the facts of an older Alfred's memory/long_term.json that this one lacks, and print
             their names. Quit Alfred first. ALFRED_ROOT=FOLDER names the data folder to add them to.
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let code = match args[..] {
        [] => run(),
        ["--check"] => with_boot(real(), |boot, failed| {
            let rows = check::run(boot, &failed);
            say(&check::table(&rows));
            i32::from(rows.iter().any(|r| !r.1))
        }),
        ["--tools"] => with_boot(real(), |boot, _| {
            say(&format!("{}\n", boot.registry.names().join("\n")));
            0
        }),
        ["--overlay-demo"] => report(alfred_ui::overlay_demo(&wiring::core(real()))),
        ["--notch-demo"] => report(alfred_ui::notch_demo(&wiring::core(real()))),
        ["--browser-task", ref job @ ..] => match task_cli::parse(job) {
            Some((job, window)) => with_boot(pinned(window), |boot, _| {
                say(&format!("{}\n", task_cli::run(boot, job)));
                0
            }),
            None => usage(),
        },
        ["--delegate", goal, ref rest @ ..] if matches!(rest, [] | ["--plan-only"]) => {
            with_boot(real(), |boot, _| match task_cli::delegate(boot, goal, !rest.is_empty()) {
                Ok(said) => {
                    say(&format!("{}\n", said.trim_end()));
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            })
        }
        ["--point", ref job @ ..] => match task_cli::parse_point(job) {
            Some(job) => with_boot(pinned(job.window), |boot, _| match task_cli::point(boot, job) {
                Ok(found) => {
                    say(&format!("{found:#}\n"));
                    i32::from(found["chosen"].is_null())
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }),
            None => usage(),
        },
        ["--import-memory", file] => {
            let core = wiring::core(real());
            match alfred_gemini::import_memory(&core, file.as_ref()) {
                Ok((added, private)) => {
                    say(&added.iter().map(|name| format!("{name}\n")).collect::<String>());
                    let into = core.paths.memory_file();
                    say(&format!("{} facts added to {}", added.len(), into.display()));
                    say(&format!(", {private} left out because they look like a password or number.\n"));
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        }
        ["--drill", ref job @ ..] => match drill_cli::parse(job) {
            Some(job) => match drill_cli::core(real()) {
                Ok(core) => with_core(core, |boot, _| match drill_cli::run(boot, &job) {
                    Ok(said) => {
                        say(&said);
                        0
                    }
                    Err(e) => {
                        eprintln!("{e}");
                        1
                    }
                }),
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            },
            None => usage(),
        },
        ["--screen-mode", file, ref line @ ..] => {
            let point =
                |p: &&str| p.split_once(',').and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?)));
            match line.iter().map(point).collect::<Option<Vec<(f32, f32)>>>().filter(|l| l.len() > 1) {
                Some(line) => with_boot(real(), |boot, _| {
                    report(alfred_ui::screen_mode_demo(&boot.core, &line).and_then(|(jpeg, said)| {
                        std::fs::write(file, jpeg)?;
                        Ok(said)
                    }))
                }),
                None => usage(),
            }
        }
        ["--shortcut", combo] => report(alfred_ui::shortcut_report(&wiring::core(real()), combo)),
        // The child process of one camera picture.
        ["--camera-grab", index] => alfred_vision::camera_child(index.parse().unwrap_or(0)),
        _ => usage(),
    };
    std::process::exit(code); // tool threads that are still busy do not hold the exit up
}

/// Prints what a test from the shell found.
fn report(found: Res<String>) -> i32 {
    match found {
        Ok(said) => {
            say(&said);
            i32::from(said.contains("FAIL"))
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn usage() -> i32 {
    eprint!("{USAGE}");
    2
}

fn real() -> Arc<dyn Proc> {
    Arc::new(RealProc::new())
}

/// Kept inside one browser window, when one is named.
fn pinned(window: Option<u64>) -> Arc<dyn Proc> {
    match window {
        Some(id) => Arc::new(task_cli::OneWindow { real: RealProc::new(), id }),
        None => real(),
    }
}

/// A closed pipe (`alfred --tools | head`) is not worth a crash.
fn say(text: &str) {
    let _ = std::io::stdout().write_all(text.as_bytes());
}

fn runtime() -> Res<tokio::runtime::Runtime> {
    let mut rt = tokio::runtime::Builder::new_multi_thread();
    Ok(rt.worker_threads(2).thread_stack_size(1 << 20).thread_name("tokio").enable_all().build()?)
}

fn with_boot(proc: Arc<dyn Proc>, f: impl FnOnce(Boot, Vec<&'static str>) -> i32) -> i32 {
    with_core(wiring::core(proc), f)
}
fn with_core(core: Arc<Core>, f: impl FnOnce(Boot, Vec<&'static str>) -> i32) -> i32 {
    let rt = match runtime() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("Alfred could not start: {e}");
            return 1;
        }
    };
    let platform = wiring::platform(&core);
    let (boot, failed) = wiring::build(core, platform, Arc::new(Services::default()), rt.handle().clone());
    let code = f(boot, failed);
    rt.shutdown_background();
    code
}

fn run() -> i32 {
    with_boot(real(), |boot, _| {
        let (core, services, platform, rt) =
            (boot.core.clone(), boot.services.clone(), boot.platform.clone(), boot.rt.clone());
        keep_data_root(&core);
        log::info!(
            "Alfred {} starts, data in {}",
            env!("CARGO_PKG_VERSION"),
            core.paths.data_root().display()
        );
        let app = App::new(boot, |code| std::process::exit(code));
        rt.spawn(watch_signals(core.clone()));

        let mut overlays = alfred_ui_panels::overlays(&core, &services, &platform);
        let starter = app.clone();
        overlays.insert(0, Box::new(OnFirstPass(Some(move || starter.start()))));
        let media = alfred_media::surface(&core);
        let shown = alfred_ui::run(UiDeps { core, platform, media, overlays });
        app.finish();
        match shown {
            Ok(()) => 0,
            Err(e) => {
                log::error!("{e}");
                eprintln!("{e}");
                1
            }
        }
    })
}

/// A sibling checkout that was found by searching is written down, so that the choice stays the
/// same when another one gets a newer file.
fn keep_data_root(core: &Core) {
    let (paths, data) = (&core.paths, core.paths.data_root());
    let sibling = data != paths.code_root() && data.parent() == paths.code_root().parent();
    let given = std::env::var_os("ALFRED_ROOT").is_some() || paths.code_root().join("data_root.txt").exists();
    let saved = read_json(&paths.home_root().join("root.json"), json!({}), false).unwrap_or_default();
    if sibling
        && !given
        && saved.s("root") != data.to_string_lossy()
        && let Err(e) = paths.remember_data_root(&data)
    {
        log::warn!("could not write root.json: {e}");
    }
}
