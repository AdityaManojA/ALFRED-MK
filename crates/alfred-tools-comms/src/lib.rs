//! Mail, messages and meetings.
mod gmail;
mod imap;
mod meeting;
mod message;
mod smtp;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use alfred_core::{Boot, Registry, Res};

/// Adds this crate's tools; called by install() and by the schema test.
pub fn register(reg: &mut Registry) {
    gmail::register(reg);
    message::register(reg);
    meeting::register(reg);
}

pub fn install(boot: &mut Boot) -> Res<()> {
    let mail = Arc::new(gmail::Gmail::new(boot.core.config.clone(), Arc::new(gmail::Google)));
    boot.services.mail.set(mail.clone());
    boot.services.put_ext(mail);
    let recorder = Arc::new(meeting::Recorder::new());
    boot.services.put_ext(recorder.clone());
    boot.lifecycles.push(recorder);
    register(&mut boot.registry);
    Ok(())
}
