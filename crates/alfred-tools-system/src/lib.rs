//! System tools: health, processes, the app icon, Steam, the clipboard history and routines.
mod clipboard;
mod games;
mod icon;
mod processes;
mod routines;
mod status;

use std::sync::Arc;

use alfred_core::{Boot, Registry, Res};

/// Adds this crate's tools; called by install() and by the schema test.
pub fn register(reg: &mut Registry) {
    register_with(reg, Arc::new(status::sample));
}

fn register_with(reg: &mut Registry, probe: status::Probe) {
    status::register(reg, probe.clone());
    processes::register(reg, probe);
    icon::register(reg);
    games::register(reg);
    clipboard::register(reg);
    routines::register(reg);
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
            [
                "clipboard_history",
                "clipboard_manager",
                "game_updater",
                "process_manager",
                "protocol_engine",
                "system_monitor",
                "system_status",
                "update_app_icon",
            ]
        );
        assert_matches_legacy(&bed.registry, &bed.registry.names());
    }
}
