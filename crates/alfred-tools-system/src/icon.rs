//! update_app_icon.
use alfred_core::tool::{Scheduling, string};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx};

/// Keyword in the spoken name -> file under Icons/ (the legacy spellings are the real names).
const ICONS: &[(&str, &str)] = &[
    ("arkham", "baticon_Arlham_Asylum.png"),
    ("asylum", "baticon_Arlham_Asylum.png"),
    ("beyond", "baticon_Beyond.png"),
    ("white", "baticon_White.png"),
    ("stealth", "Trasparent.png"),
    ("transparent", "Trasparent.png"),
    ("classic", "baticon_Default.png"),
    ("default", "baticon_Default.png"),
    ("wayne", "baticon_Default.png"),
];

fn update_app_icon(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let spoken = args.str("icon_name");
    let lower = spoken.to_lowercase();
    let Some((_, file)) = ICONS.iter().find(|(key, _)| lower.contains(key)) else {
        return Ok(format!(
            "I do not have an icon called {spoken}. Choose Arkham Asylum, Batman Beyond, Classic \
             Bat, White Bat or Stealth."
        ));
    };
    let path = ctx.core.paths.icon(file);
    if !path.is_file() {
        return Ok(format!("The icon file {file} is missing."));
    }
    ctx.core.config.set("app_icon", (*file).into())?;
    Ok(if ctx.platform.set_app_icon(&path.to_string_lossy()) {
        format!("The app icon is now {spoken}.")
    } else {
        format!("Saved {spoken} as the app icon. It will show after a restart.")
    })
}

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "update_app_icon",
            "Switches the application icon. Use when the user asks to change the app icon. Names: \
             Arkham Asylum, Batman Beyond, Classic Bat, White Bat, Stealth.",
            update_app_icon,
        )
        .param(
            "icon_name",
            string("Arkham Asylum | Batman Beyond | Classic Bat | White Bat | Stealth | Wayne Crest"),
        )
        .required(&["icon_name"])
        .scheduling(Scheduling::WhenIdle)
        .declare_behavior(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::testkit::TestBed;
    use alfred_core::{AlfredError, json};

    #[test]
    fn names_map_to_shipped_files() {
        let bed = TestBed::with(register);
        for (spoken, file) in [
            ("Arkham Asylum", "baticon_Arlham_Asylum.png"),
            ("Batman Beyond", "baticon_Beyond.png"),
            ("Classic Bat", "baticon_Default.png"),
            ("White Knight Bat", "baticon_White.png"),
            ("Stealth / Transparent", "Trasparent.png"),
            ("Wayne Crest", "baticon_Default.png"),
        ] {
            let out = bed.call("update_app_icon", json!({"icon_name": spoken}));
            assert_eq!(out, format!("The app icon is now {spoken}."));
            assert_eq!(bed.core.config.str("app_icon"), file);
        }
        let called = bed.platform.called();
        assert!(std::path::Path::new(&called[0]).ends_with("Icons/baticon_Arlham_Asylum.png"));
    }

    #[test]
    fn unknown_and_unsupported() {
        let bed = TestBed::with(register);
        let out = bed.call("update_app_icon", json!({"icon_name": "Joker"}));
        assert!(out.starts_with("I do not have an icon called Joker."));
        assert!(bed.platform.called().is_empty());
        *bed.platform.fail.lock() = Some(AlfredError::unsupported());
        assert!(bed.call("update_app_icon", json!({"icon_name": "beyond"})).contains("after a restart"));
    }
}
