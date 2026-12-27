//! skills: list, load and save the how-to notes of alfred_core::skills. It only hands over text; the
//! model follows it with the other tools, which ask on screen as always.
use alfred_core::skills::{MAX_STEPS, find, list, named, save};
use alfred_core::tool::{number, string};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx, bail, logging};

pub(crate) fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "skills",
            "How-to notes the user keeps. load: before a job that one of them fits, read it and follow it \
             with your other tools. list: which there are. save: for 'learn this' or 'remember how to do \
             this', write down the job you just did as numbered steps, with the tools and names that \
             worked and what to avoid. Saving asks on screen first.",
            skills,
        )
        .param("action", string("load | list | save"))
        .param("name", string("Short name, such as 'weekly report'. For load and save."))
        .param("description", string("Save: when to use it, in one sentence."))
        .param("steps", string("Save: the numbered steps. No keys or passwords."))
        .param("part", number("Load: the part of a long note, from 1."))
        .required(&["action"]),
    );
}

fn skills(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let paths = &ctx.core.paths;
    let name = args.str("name");
    match args.choice("action", &["load", "list", "save"], "list")?.as_str() {
        "load" => {
            let Some(skill) = find(paths, &name) else { bail!("There is no skill called '{name}'.") };
            let text: Vec<char> = skill.steps.chars().collect();
            let (part, parts) = (args.int("part", 1)?, text.len().div_ceil(MAX_STEPS).max(1));
            if part < 1 || part as usize > parts {
                bail!("The notes for '{}' have {parts} part(s).", skill.name);
            }
            let steps: String = text.iter().skip((part as usize - 1) * MAX_STEPS).take(MAX_STEPS).collect();
            let more = match part as usize {
                n if n < parts => {
                    format!("\n(Part {n} of {parts}. Load part {} before you start.)", n + 1)
                }
                _ => String::new(),
            };
            Ok(format!("The user's notes for '{}':\n{steps}{more}", skill.name))
        }
        "save" => {
            let (about, steps) = (args.str("description"), args.str("steps"));
            if name.is_empty() || about.is_empty() || steps.is_empty() {
                bail!("A skill needs a name, a description and its steps.");
            }
            if steps.chars().count() > MAX_STEPS {
                bail!("That is too long for a skill. Keep it under {MAX_STEPS} characters.");
            }
            let text = format!("{name}\n{about}\n\n{steps}");
            let private = text.lines().any(logging::looks_private);
            if private || logging::redact(&text, &ctx.core.config.secret_values()) != text {
                bail!("That holds a key or a password, so I did not save it.");
            }
            let verb = if named(paths, &name).is_some() { "Replace" } else { "Save" };
            let core = ctx.core.clone();
            // Always confirmed: later requests follow this text.
            Ok(ctx.confirm(
                &format!("skill:{name}"),
                &format!("{verb} the skill: {name}"),
                &text,
                move || {
                    save(&core.paths, &name, &about, &steps)?;
                    Ok(format!("Saved the skill '{name}'."))
                },
            ))
        }
        _ => {
            let all = list(paths);
            if all.is_empty() {
                return Ok("There are no skills yet.".into());
            }
            let lines: Vec<String> = all.iter().map(|s| format!("{}: {}", s.name, s.about)).collect();
            Ok(lines.join("\n"))
        }
    }
}

#[cfg(test)]
mod tests {
    use alfred_core::json;
    use alfred_core::skills::{MAX_STEPS, find, folder};
    use alfred_core::testkit::TestBed;

    #[test]
    fn learned_after_yes_then_loaded() {
        let bed = TestBed::with(crate::register);
        assert_eq!(bed.call("skills", json!({"action": "list"})), "There are no skills yet.");
        let learn =
            json!({"action": "save", "name": "Tea", "description": "Making tea", "steps": "1. Boil."});
        let out = bed.call("skills", learn);
        assert!(out.starts_with("[CONFIRMATION_PENDING]"), "{out}");
        assert!(!folder(&bed.core.paths).exists(), "nothing before the Yes");
        bed.answer(true);
        assert_eq!(bed.call("skills", json!({"action": "list"})), "Tea: Making tea");
        assert_eq!(
            bed.call("skills", json!({"action": "load", "name": "tea"})),
            "The user's notes for 'Tea':\n1. Boil."
        );
        assert_eq!(
            bed.call("skills", json!({"action": "load", "name": "x"})),
            "There is no skill called 'x'."
        );
    }

    #[test]
    fn a_long_note_is_loaded_in_parts() {
        let bed = TestBed::with(crate::register);
        let dir = folder(&bed.core.paths).join("report");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), format!("{}\nNever send it.", "é".repeat(MAX_STEPS))).unwrap();
        let load = |part: i32| bed.call("skills", json!({"action": "load", "name": "report", "part": part}));
        let first = bed.call("skills", json!({"action": "load", "name": "report"}));
        assert!(first.ends_with("é\n(Part 1 of 2. Load part 2 before you start.)"), "{first}");
        assert_eq!(load(2), "The user's notes for 'report':\n\nNever send it.");
        let none = "The notes for 'report' have 2 part(s).";
        assert_eq!((&*load(0), &*load(3)), (none, none));
    }

    #[test]
    fn a_password_in_any_field_is_never_saved() {
        let bed = TestBed::with(crate::register);
        let secret = "2. Log in, the password is Tiger-42";
        for field in ["name", "description", "steps"] {
            let mut args = json!({"action": "save", "name": "k", "description": "d", "steps": "1. Open it."});
            args[field] = secret.into();
            assert!(bed.call("skills", args).contains("did not save"), "{field}");
        }
    }

    #[test]
    fn a_key_is_never_saved() {
        let bed = TestBed::with(crate::register);
        bed.core.config.set("gemini_api_key", "AIzaSyFAKE-key-000000000".into()).unwrap();
        let steps = "1. Paste AIzaSyFAKE-key-000000000";
        let args = json!({"action": "save", "name": "k", "description": "d", "steps": steps});
        assert!(bed.call("skills", args).contains("did not save"));
        assert!(find(&bed.core.paths, "k").is_none());
    }
}
