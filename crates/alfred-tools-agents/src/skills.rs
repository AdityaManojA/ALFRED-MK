//! skills: list, load and save the how-to notes of alfred_core::skills. It only hands over text; the
//! model follows it with the other tools, which ask on screen as always.
use alfred_core::skills::{MAX_STEPS, find, list, save};
use alfred_core::text::head;
use alfred_core::tool::string;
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
        .required(&["action"]),
    );
}

fn skills(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let paths = &ctx.core.paths;
    let name = args.str("name");
    match args.choice("action", &["load", "list", "save"], "list")?.as_str() {
        "load" => {
            let Some(skill) = find(paths, &name) else { bail!("There is no skill called '{name}'.") };
            let steps = head(&skill.steps, MAX_STEPS);
            let cut = if steps.len() < skill.steps.len() { "\n(The rest did not fit.)" } else { "" };
            Ok(format!("The user's notes for '{}':\n{steps}{cut}", skill.name))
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
            if logging::redact(&text, &ctx.core.config.secret_values()) != text {
                bail!("That holds a key or a password, so I did not save it.");
            }
            let verb = if find(paths, &name).is_some() { "Replace" } else { "Save" };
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
    use alfred_core::skills::{find, folder};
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
    fn a_key_is_never_saved() {
        let bed = TestBed::with(crate::register);
        bed.core.config.set("gemini_api_key", "AIzaSyFAKE-key-000000000".into()).unwrap();
        let steps = "1. Paste AIzaSyFAKE-key-000000000";
        let args = json!({"action": "save", "name": "k", "description": "d", "steps": steps});
        assert!(bed.call("skills", args).contains("did not save"));
        assert!(find(&bed.core.paths, "k").is_none());
    }
}
