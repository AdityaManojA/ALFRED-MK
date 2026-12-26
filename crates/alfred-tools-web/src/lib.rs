//! Search, news, flights, the brief and the calendar.
mod brief;
mod calendar;
mod flights;
mod news;
mod search;
mod web;

use std::sync::Arc;

use alfred_core::{Boot, Registry, Res};

/// Adds this crate's tools; called by install() and by the schema test.
pub fn register(reg: &mut Registry) {
    web::register(reg);
    flights::register(reg);
    brief::register(reg);
    calendar::register(reg);
}

pub fn install(boot: &mut Boot) -> Res<()> {
    boot.services.search.set(Arc::new(search::WebSearch::new(boot.core.clone(), &boot.services)));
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
            ["calendar_sync", "daily_brief", "day_review", "flight_finder", "news_brief", "web_search"]
        );
        assert_matches_legacy(&bed.registry, &bed.registry.names());
        assert!(bed.services.search.get().is_some());
        for name in ["news_brief", "daily_brief", "day_review"] {
            assert!(bed.registry.get(name).unwrap().once_per_request, "{name}");
        }
    }
}
