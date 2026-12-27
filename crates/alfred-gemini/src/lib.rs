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

use alfred_core::{Boot, Registry, Res};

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
    Ok(())
}

#[cfg(test)]
mod tests {
    use alfred_core::testkit::{TestBed, assert_matches_legacy, rt};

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
