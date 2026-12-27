//! Computer control tools.
mod actions;
mod control;
mod open_app;
mod settings;
mod windows;

use alfred_core::{Boot, Registry, Res, ToolCtx, bail, confirm};

/// Adds this crate's tools; called by install() and by the schema test.
pub fn register(reg: &mut Registry) {
    settings::register(reg);
    control::register(reg);
    windows::register(reg);
    open_app::register(reg);
}

/// Before every click and key. Refuses while a confirmation is on screen, as one could press its Yes
/// button, and while the user wants Alfred to look only.
pub(crate) fn no_question_open(ctx: &ToolCtx) -> Res<()> {
    ctx.may_act()?;
    if let Some(title) = ctx.gate.pending_title() {
        bail!("{}", confirm::busy(&title));
    }
    Ok(())
}

pub fn install(boot: &mut Boot) -> Res<()> {
    register(&mut boot.registry);
    Ok(())
}

#[cfg(test)]
mod tests {
    use alfred_core::testkit::{TestBed, assert_matches_legacy, rt};

    #[test]
    fn install_registers_every_tool_with_its_legacy_schema() {
        let mut bed = TestBed::new();
        bed.install(rt(), super::install).unwrap();
        assert_eq!(
            bed.registry.names(),
            ["computer_control", "computer_settings", "open_app", "window_manager"]
        );
        assert_matches_legacy(&bed.registry, &bed.registry.names());
    }
}
