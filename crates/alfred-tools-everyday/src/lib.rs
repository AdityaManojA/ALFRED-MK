//! Small everyday answers.
mod calc;
mod clock;
mod network;
mod qr;
mod random;
mod translate;
mod travel;
mod weather;

use alfred_core::{Boot, Registry, Res};

/// Adds this crate's tools; called by install() and by the schema test.
pub fn register(reg: &mut Registry) {
    calc::register(reg);
    random::register(reg);
    clock::register(reg);
    qr::register(reg);
    weather::register(reg);
    travel::register(reg);
    network::register(reg);
    translate::register(reg);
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
                "air_quality",
                "calculate",
                "make_password",
                "network_tools",
                "qr_code",
                "quick_translate",
                "random_pick",
                "travel_time",
                "weather_report",
                "world_clock",
            ]
        );
        assert_matches_legacy(&bed.registry, &bed.registry.names());
    }

    #[test]
    fn descriptions_keep_the_no_invention_rule() {
        let bed = TestBed::with(super::register);
        let says = |n: &str| bed.registry.get(n).unwrap().description.clone();
        assert!(says("random_pick").contains("never make a result up"));
        assert!(says("make_password").contains("Never invent one yourself"));
    }
}
