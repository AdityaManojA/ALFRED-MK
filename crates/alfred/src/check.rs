//! `alfred --check`: builds everything, starts nothing, opens no window, microphone or connection.
use alfred_core::audio::DeviceKind;
use alfred_core::store::read_json;
use alfred_core::{Boot, Core, Registry, Res, Services, Value, json};

const GOLDEN: &str = include_str!("../../../spec/legacy_tools.json");

/// How the registry differs from spec/legacy_tools.json; empty when all tools are as recorded.
pub fn tool_problems(reg: &Registry) -> Vec<String> {
    let golden: Value = match serde_json::from_str(GOLDEN) {
        Ok(golden) => golden,
        Err(e) => return vec![format!("spec/legacy_tools.json: {e}")],
    };
    let mut problems = vec![];
    for (name, want) in golden.as_object().into_iter().flatten() {
        match reg.get(name) {
            None => problems.push(format!("{name} is missing")),
            Some(tool) => problems.extend(tool.differs_from(want).map(|d| format!("{name}: {d}"))),
        }
    }
    let extra = reg.names().into_iter().filter(|n| golden.get(*n).is_none());
    problems.extend(extra.map(|n| format!("{n} is not in the spec")));
    problems
}

/// One line of the table: what, passed, detail. The detail never holds a setting's value.
pub type Row = (String, bool, String);

fn row(what: &str, found: Res<String>) -> Row {
    match found {
        Ok(detail) => (what.into(), true, detail),
        Err(e) => (what.into(), false, e.say),
    }
}

fn settings(core: &Core) -> Res<String> {
    let file = core.paths.config_file();
    let keys = read_json(&file, json!({}), false)?.as_object().map_or(0, |m| m.len());
    let gemini =
        if core.config.api_key().is_empty() { "no Gemini key: setup will ask" } else { "Gemini key set" };
    Ok(format!("{} ({keys} settings, {gemini})", file.display()))
}

fn devices(services: &Services, kind: DeviceKind) -> Res<String> {
    let names = services.devices.need()?.list(kind)?;
    Ok(if names.is_empty() { "none connected".into() } else { names.join(", ") })
}

/// Consumes the finished Boot, because the session does.
pub fn run(boot: Boot, failed: &[&str]) -> Vec<Row> {
    let (core, services, platform) = (boot.core.clone(), boot.services.clone(), boot.platform.clone());
    let paths = &core.paths;
    let names = boot.registry.names();
    let problems = tool_problems(&boot.registry);
    let tools = match problems.is_empty() {
        true => format!("{} registered, all as in the spec", names.len()),
        false => problems.join("; "),
    };
    let mut rows = vec![
        ("code folder".into(), paths.model("alfred.onnx").is_file(), paths.code_root().display().to_string()),
        row("settings", settings(&core)),
        (
            "parts".into(),
            failed.is_empty(),
            if failed.is_empty() { "all built".into() } else { failed.join(", ") },
        ),
        ("tools".into(), problems.is_empty(), tools),
    ];
    let (declared, missing) = boot.registry.live(&core, &services);
    let prompt = services.prompt.need().map(|p| p.build(&missing));
    // the heading is in spec/prompt.txt, not in the few words that stand in for it
    let full = |p: &String| p.contains("[TOOLS]") && missing.iter().all(|m| p.contains(m));
    let whole = !declared.is_empty() && prompt.as_ref().is_ok_and(full);
    let sizes = [
        prompt.map_or(0, |p| p.chars().count()),
        declared.len(),
        declared.iter().map(|d| d.to_string().chars().count()).sum(),
    ];
    let mut detail = format!("{} characters, {} tools declared in {}", sizes[0], sizes[1], sizes[2]);
    if !missing.is_empty() {
        detail += &format!("; not set up: {}", missing.join(", "));
    }
    rows.push(("voice model".into(), whole, detail));
    for (what, file) in [("font", paths.font_file()), ("emblem", paths.emblem_file())] {
        rows.push((what.into(), file.is_file(), file.display().to_string()));
    }
    let models = alfred_wake::check_models(paths).map(|()| "wake word and voice profile models run".into());
    rows.push(row("models", models));
    rows.push(row("microphones", devices(&services, DeviceKind::Input)));
    rows.push(row("speakers", devices(&services, DeviceKind::Output)));
    // For information: they are those of the program that started this one, not of the app.
    let grants = platform.permissions();
    let grants: Vec<String> = grants.iter().map(|(p, g)| format!("{} {g:?}", p.label())).collect();
    rows.push(("permissions".into(), true, grants.join(", ")));
    rows.push(row("session", alfred_session::build(boot).map(|_| "built".into())));
    let empty: Vec<&str> = services.loaded().into_iter().filter(|(_, full)| !full).map(|(n, _)| n).collect();
    let detail =
        if empty.is_empty() { "every slot filled".into() } else { format!("empty: {}", empty.join(", ")) };
    rows.push(("services".into(), empty.is_empty(), detail));
    rows
}

pub fn table(rows: &[Row]) -> String {
    let mut out = String::new();
    for (what, passed, detail) in rows {
        out += &format!("{}  {what:<14} {detail}\n", if *passed { "PASS" } else { "FAIL" });
    }
    let bad = rows.iter().filter(|r| !r.1).count();
    out + &if bad == 0 { "All checks passed.\n".to_owned() } else { format!("{bad} checks failed.\n") }
}
