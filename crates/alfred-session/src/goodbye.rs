//! The last words, and the sound of them that is kept.
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;

use alfred_core::link::ClientMsg;
use alfred_core::services::Prompt;
use alfred_core::store::atomic_write;
use alfred_core::text::{pcm_bytes, pcm_from_bytes};

use crate::outbox::wire_text;
use crate::session::{ByeStage, Task};
use crate::state::SendKind;

const GOODBYE: &str = "Goodbye. You are shutting down now.";

impl Task {
    pub async fn say_goodbye(&mut self, own: bool) {
        self.from_bus |= !own;
        if self.bye.is_some() {
            return;
        }
        if self.ts.awake()
            && !self.server_turn // play() would refuse
            && self.ts.may_send(SendKind::AppPrompt, self.now())
            && let Some(clip) = self.kept_goodbye()
        {
            self.play(&clip);
            return self.begin_shutdown(own, ByeStage::Finish);
        }
        let msg =
            ClientMsg::Text(wire_text(&Prompt::announce(self.lasting_goodbye().unwrap_or(GOODBYE.into()))));
        let said = self.ts.awake() && self.send(SendKind::AppPrompt, [msg]).await;
        if said {
            self.ts.on_prompt_sent(self.now(), false);
        }
        self.begin_shutdown(own, if said { ByeStage::Start } else { ByeStage::Finish });
    }

    /// One that fits every later quit too. None: with no language picked, nobody knows which one that would be.
    fn lasting_goodbye(&self) -> Option<String> {
        let (language, _) = self.core.config.language()?;
        Some(format!(
            "{GOODBYE} Say only a short goodbye in {language}, without the time of day and without anything \
             from this conversation."
        ))
    }
    /// A model turn for one word costs as much as any other, so its sound is kept: one file for each voice,
    /// wording (which names the language) and form of address.
    fn goodbye_file(&self) -> Option<PathBuf> {
        let (config, mut mark) = (&self.core.config, DefaultHasher::new());
        (self.lasting_goodbye()?, config.user_name()).hash(&mut mark);
        let name = format!("goodbye/{}-{:016x}.pcm", config.voice_name(), mark.finish());
        Some(self.core.paths.home_root().join(name))
    }
    /// None when it could not be heard.
    fn kept_goodbye(&self) -> Option<Vec<i16>> {
        let heard = self.services.audio_out.get().is_some() && !self.core.config.flag("text_only");
        let bytes = std::fs::read(self.goodbye_file()?).ok().filter(|b| heard && !b.is_empty())?;
        Some(pcm_from_bytes(&bytes))
    }
    pub fn drop_goodbye(&mut self) {
        if let Some(bye) = &mut self.bye {
            bye.clip = None;
        }
    }
    pub fn keep_goodbye(&mut self) {
        let clip = self.bye.as_mut().and_then(|b| b.clip.take()).unwrap_or_default();
        let secs = clip.len() as f64 / 24_000.0;
        // a longer one would be cut off each time
        if clip.is_empty() || secs >= self.core.tunables.goodbye_finish_s {
            return;
        }
        if let Some(file) = self.goodbye_file()
            && let Err(e) = atomic_write(&file, &pcm_bytes(&clip))
        {
            log::warn!("the goodbye was not kept: {e}");
        }
    }
}
