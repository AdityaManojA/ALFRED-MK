//! Reminders, timers and proactive check-ins.
mod proactive;
mod scheduler;
mod tools;
mod when;

use std::sync::Arc;

use alfred_core::{Boot, Registry, Res};

/// Adds this crate's tools; called by install() and by the schema test.
pub fn register(reg: &mut Registry) {
    tools::register(reg);
}

pub fn install(boot: &mut Boot) -> Res<()> {
    let scheduler = scheduler::TaskScheduler::new(boot);
    boot.services.scheduler.set(scheduler.clone());
    boot.lifecycles.push(scheduler);
    boot.lifecycles.push(proactive::Proactive::new(
        boot.core.clone(),
        boot.services.clone(),
        Arc::new(proactive::system_sampler()),
    ));
    register(&mut boot.registry);
    Ok(())
}

#[cfg(test)]
mod tests {
    use alfred_core::testkit::{TestBed, assert_matches_legacy, rt};

    #[test]
    fn install_fills_the_slot_and_registers_the_tools() {
        let mut bed = TestBed::new();
        let life = bed.install(rt(), super::install).unwrap();
        assert_eq!(life.iter().map(|l| l.name()).collect::<Vec<_>>(), ["scheduler", "proactive"]);
        assert!(bed.services.scheduler.get().is_some());
        assert_eq!(bed.registry.names(), ["reminder", "schedule_task", "timer"]);
        assert_matches_legacy(&bed.registry, &bed.registry.names());
        // nothing is planned and every proactive flag is off: no timer after starting
        life.iter().for_each(|l| l.start());
        assert_eq!(bed.time.armed(), 0);
        life.iter().for_each(|l| l.stop());
    }
}
