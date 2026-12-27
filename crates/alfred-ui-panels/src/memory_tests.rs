use super::*;
use crate::stage::Stage;
use alfred_core::bus::State;
use alfred_core::testkit::TestBed;
use alfred_core::{Value, bail};
use egui::Event as Input;
use parking_lot::Mutex;

#[derive(Default)]
struct Facts(Mutex<Vec<Fact>>);
impl Memory for Facts {
    fn get(&self, _: &str, _: &str) -> Option<String> {
        None
    }
    fn save(&self, category: &str, key: &str, value: &str) -> Res<String> {
        self.forget(category, key)?;
        self.0.lock().push((category.into(), key.into(), value.into()));
        Ok(String::new())
    }
    fn forget(&self, category: &str, key: &str) -> Res<bool> {
        if key == "stuck" {
            bail!("The disk is full.");
        }
        self.0.lock().retain(|f| (&*f.0, &*f.1) != (category, key));
        Ok(true)
    }
    fn search(&self, _: &str, _: usize) -> Vec<Fact> {
        self.0.lock().clone()
    }
    fn prompt_block(&self) -> String {
        String::new()
    }
    fn section(&self, _: &str, default: Value) -> Value {
        default
    }
    fn set_section(&self, _: &str, _: Value) -> Res<()> {
        Ok(())
    }
    fn forget_everything(&self) -> Res<()> {
        self.0.lock().clear();
        Ok(())
    }
}
fn stage(facts: &[(&str, &str, &str)]) -> (Stage, Arc<Facts>) {
    let bed = TestBed::new();
    let own = |f: &(&str, &str, &str)| (f.0.to_owned(), f.1.to_owned(), f.2.to_owned());
    let memory = Arc::new(Facts(Mutex::new(facts.iter().map(own).collect())));
    bed.services.memory.set(memory.clone());
    let panel = MemoryPanel::new(&bed.core, &bed.services);
    (Stage::with(bed, vec![Box::new(panel)]), memory)
}
fn publish(s: &mut Stage, event: Event) {
    s.bed.core.bus.publish(event);
    s.settle();
}
const TWO: [(&str, &str, &str); 2] =
    [("preferences", "tea_kind", "green"), ("relationships", "sister", "Mira in Pune")];

#[test]
fn lists_searches_changes_and_deletes() {
    let (mut s, memory) = stage(&TWO);
    publish(&mut s, Event::OpenMemory);
    assert!(s.sees("tea kind") && s.sees("green") && s.sees("Mira in Pune"));
    assert!(s.nodes.iter().filter(|n| n.focusable).all(|n| !n.label.is_empty()), "a nameless control");
    s.press_focus("Search");
    s.frame(vec![Input::Text("PUNE".into())]);
    s.settle();
    assert!(!s.sees("green") && s.sees("Mira in Pune"));
    s.erase();
    s.settle();

    s.press("Edit: tea kind");
    s.press_focus("New text: tea kind");
    s.erase();
    s.settle();
    assert!(!s.sees("green"));
    s.frame(vec![Input::Text("black".into())]);
    s.press("Save: tea kind");
    s.settle();
    assert!(s.sees("Saved.") && s.sees("black"));
    assert!(memory.0.lock().contains(&("preferences".into(), "tea_kind".into(), "black".into())));

    s.press("Edit: sister");
    s.escape(); // ends the change, not the panel
    s.settle();
    assert!(s.overlays[0].visible() && s.sees("Mira in Pune"));
    s.press("Delete: sister");
    s.settle();
    assert!(s.sees("Forgotten: sister. Say undo to bring it back.") && !s.sees("Mira in Pune"));
    assert_eq!(memory.0.lock().len(), 1);
    s.escape();
    assert!(!s.overlays[0].visible() && s.grey);
}

#[test]
fn forget_everything_asks_first() {
    let (mut s, memory) = stage(&TWO);
    publish(&mut s, Event::OpenMemory);
    s.press("Forget everything");
    s.settle();
    assert!(s.sees(WARNING) && memory.0.lock().len() == 2);
    s.press("Keep everything");
    s.settle();
    assert!(!s.sees(WARNING) && memory.0.lock().len() == 2);
    s.press("Forget everything");
    s.settle();
    s.press("Yes, forget everything");
    s.settle();
    assert!(memory.0.lock().is_empty() && s.sees("Everything is forgotten.") && !s.sees(WARNING));
    assert_eq!(*s.bed.session.actions.lock(), ["clear_chat"]);
}

#[test]
fn a_failure_is_shown_and_the_fact_stays() {
    let (mut s, _) = stage(&[("notes", "stuck", "here")]);
    publish(&mut s, Event::OpenMemory);
    s.press("Delete: stuck");
    s.settle();
    assert!(s.sees("The disk is full.") && s.sees("here"));
}

#[test]
fn the_first_conversation_is_offered_to_a_new_user_only() {
    let (mut s, _) = stage(&TWO);
    publish(&mut s, Event::ApiKeySaved);
    assert!(!s.overlays[0].visible());
    let (mut s, _) = stage(&[]);
    publish(&mut s, Event::ApiKeySaved);
    assert!(s.overlays[0].visible() && s.sees("Nothing is remembered yet."));
    let session = s.bed.session.clone();
    *session.now.lock() = State::Offline;
    s.press("Get to know me");
    s.settle();
    assert!(
        session.said.lock().is_empty()
            && s.sees("Alfred is offline right now. Try again when he is connected.")
    );
    *session.now.lock() = State::Sleeping;
    s.press("Get to know me");
    s.settle();
    assert_eq!(session.said.lock()[0].tag, "FIRST_CONVERSATION");
    assert_eq!(*session.actions.lock(), ["wake first conversation"]);
    assert!(!s.overlays[0].visible());
}
