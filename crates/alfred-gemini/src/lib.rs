//! Gemini: the live link, one-shot calls, the prompt, memory and session tools.
mod learn;
mod limits;
mod link;
mod llm;
mod memory;
mod prompt;
mod sample;
mod tools;
mod wire;

use std::sync::Arc;
use std::time::Duration;

use alfred_core::bus::{Event, EventKind};
use alfred_core::services::Prompt;
use alfred_core::{Boot, Registry, Res};
use parking_lot::Mutex;

/// Adds this crate's tools; called by install() and by the schema test.
pub fn register(reg: &mut Registry) {
    tools::register(reg);
}

/// Adds the facts of an older Alfred's memory/long_term.json that this one lacks: (what was added, how
/// many looked too private to take over).
pub fn import_memory(core: &Arc<alfred_core::Core>, from: &std::path::Path) -> Res<(Vec<String>, usize)> {
    memory::LongTermMemory::new(core.clone()).import(from)
}

pub fn install(boot: &mut Boot) -> Res<()> {
    let (core, services) = (&boot.core, &boot.services);
    let memory = Arc::new(memory::LongTermMemory::new(core.clone()));
    let limit = Duration::from_secs_f64(core.tunables.connect_timeout_s);
    services.link.set(Arc::new(link::GeminiLink::new(boot.rt.clone(), limit)));
    services.llm.set(Arc::new(llm::Gemini::new(core)));
    services.prompt.set(Arc::new(prompt::SystemPrompt::new(core.clone(), memory.clone())));
    services.memory.set(memory);
    register(&mut boot.registry);
    sample::listen(boot);
    offer_lite(boot);
    Ok(())
}

/// He may be busy, or fall asleep, before he can say it.
const OFFER_S: f64 = 3600.0;

/// When the quota is used up while he can say so, one spoken line, at most once a day (a restart begins
/// anew). A Yes comes back as computer_settings lite_mode.
fn offer_lite(boot: &Boot) {
    let (core, services, last) = (boot.core.clone(), Arc::downgrade(&boot.services), Mutex::new(None));
    let offer = move |_: &Event| {
        let today = Some(core.clock.now().date());
        let Some(session) = services.upgrade().and_then(|s| s.session.get()) else { return };
        // the learning pass runs while he sleeps: its failure must not use up the offer of the day
        let heard = session.is_awake() && !session.is_offline();
        if !heard || core.config.lite() || std::mem::replace(&mut *last.lock(), today) == today {
            return;
        }
        let text = "The Gemini quota is used up for now. Shall I turn on lite mode? It makes fewer and lighter calls.";
        session.say(Prompt::announce(text).key("lite").needs_awake().ttl(OFFER_S));
    };
    boot.core.bus.subscribe(&[EventKind::QuotaUsedUp], Arc::new(offer)).forever();
}

#[cfg(test)]
mod tests {
    use alfred_core::testkit::{TestBed, assert_matches_legacy, rt};

    #[test]
    fn lite_mode_is_offered_once_a_day_and_not_while_it_is_on() {
        let mut bed = TestBed::new();
        bed.install(rt(), super::install).unwrap();
        let offers = |bed: &TestBed| {
            bed.core.bus.publish(super::Event::QuotaUsedUp);
            bed.session.said.lock().len()
        };
        *bed.session.awake.lock() = false;
        assert_eq!(offers(&bed), 0);
        *bed.session.awake.lock() = true;
        *bed.session.now.lock() = alfred_core::bus::State::Offline;
        assert_eq!(offers(&bed), 0, "it would only be a toast");
        *bed.session.now.lock() = alfred_core::bus::State::Listening;
        assert_eq!((offers(&bed), offers(&bed)), (1, 1));
        assert!(bed.session.said.lock()[0].text.contains("lite mode?"));
        bed.time.advance(86_400.0);
        assert_eq!(offers(&bed), 2);
        bed.core.config.set("lite_mode", true.into()).unwrap();
        bed.time.advance(86_400.0);
        assert_eq!(offers(&bed), 2);
    }

    #[test]
    fn install_fills_the_slots_and_registers_every_tool_with_its_legacy_schema() {
        let mut bed = TestBed::new();
        bed.services = Default::default(); // the bed's own llm would hide a missing one
        bed.install(rt(), super::install).unwrap();
        for slot in ["link", "llm", "memory", "prompt"] {
            assert!(bed.services.loaded().contains(&(slot, true)), "{slot}");
        }
        assert_eq!(
            bed.registry.names(),
            [
                "clear_chat",
                "go_to_sleep",
                "queue_background_task",
                "recall_memory",
                "save_memory",
                "shutdown_alfred",
                "undo",
                "update_daily_briefing"
            ]
        );
        assert_matches_legacy(&bed.registry, &bed.registry.names());
        for name in ["go_to_sleep", "shutdown_alfred", "clear_chat"] {
            assert!(bed.registry.get(name).unwrap().once_per_request);
        }
    }
}
