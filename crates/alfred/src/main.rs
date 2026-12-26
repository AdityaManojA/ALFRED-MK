//! Alfred. Without arguments: the app.
// A release build on Windows is a window program, not a console one.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
use std::io::Write;
use std::sync::Arc;

use alfred_app::lifecycle::{App, OnFirstPass, watch_signals};
use alfred_app::{check, wiring};
use alfred_core::store::{JsonExt, read_json};
use alfred_core::{Boot, Core, Res, Services, json};
use alfred_ui_kit::UiDeps;

const USAGE: &str = "Usage: alfred [--check | --tools]

  (nothing)  run the app
  --check    build everything without a window, microphone or connection, and print what works
  --tools    print the names of the voice tools
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let code = match args[..] {
        [] => run(),
        ["--check"] => with_boot(|boot, failed| {
            let rows = check::run(boot, &failed);
            say(&check::table(&rows));
            i32::from(rows.iter().any(|r| !r.1))
        }),
        ["--tools"] => with_boot(|boot, _| {
            say(&format!("{}\n", boot.registry.names().join("\n")));
            0
        }),
        // The child process of one camera picture.
        ["--camera-grab", index] => alfred_vision::camera_child(index.parse().unwrap_or(0)),
        _ => {
            eprint!("{USAGE}");
            2
        }
    };
    std::process::exit(code); // tool threads that are still busy do not hold the exit up
}

/// A closed pipe (`alfred --tools | head`) is not worth a crash.
fn say(text: &str) {
    let _ = std::io::stdout().write_all(text.as_bytes());
}

fn runtime() -> Res<tokio::runtime::Runtime> {
    let mut rt = tokio::runtime::Builder::new_multi_thread();
    Ok(rt.worker_threads(2).thread_stack_size(1 << 20).thread_name("tokio").enable_all().build()?)
}

fn with_boot(f: impl FnOnce(Boot, Vec<&'static str>) -> i32) -> i32 {
    let rt = match runtime() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("Alfred could not start: {e}");
            return 1;
        }
    };
    let core = wiring::core();
    let platform = wiring::platform(&core);
    let (boot, failed) = wiring::build(core, platform, Arc::new(Services::default()), rt.handle().clone());
    let code = f(boot, failed);
    rt.shutdown_background();
    code
}

fn run() -> i32 {
    with_boot(|boot, _| {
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
