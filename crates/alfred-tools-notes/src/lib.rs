//! Notes and trackers.
mod dates;
mod flashcards;
mod intel;
mod journal;
mod lists;
mod snippets;
mod trackers;

use alfred_core::{Boot, Registry, Res};

/// Adds this crate's tools; called by install() and by the schema test.
pub fn register(reg: &mut Registry) {
    dates::register(reg);
    flashcards::register(reg);
    intel::register(reg);
    journal::register(reg);
    lists::register(reg);
    snippets::register(reg);
    trackers::register(reg);
}

pub fn install(boot: &mut Boot) -> Res<()> {
    register(&mut boot.registry);
    Ok(())
}

#[cfg(test)]
mod tests {
    use alfred_core::testkit::{TestBed, assert_matches_legacy, rt};

    /// The list grows with the crate: every tool named in RUST_ARCHITECTURE.md section 3.
    #[test]
    fn install_registers_every_tool_with_its_legacy_schema() {
        let mut bed = TestBed::new();
        bed.install(rt(), super::install).unwrap();
        assert_eq!(
            bed.registry.names(),
            [
                "flashcards",
                "goals",
                "habits",
                "health_log",
                "important_dates",
                "intel_notes",
                "journal",
                "lists",
                "snippets"
            ]
        );
        assert_matches_legacy(&bed.registry, &bed.registry.names());
        assert_eq!(bed.registry.get("lists").unwrap().repeat, 5);
    }
}
