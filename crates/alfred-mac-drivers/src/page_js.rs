//! Calls into page.js. Every value inside them is a JSON string, a number or a bool.
use alfred_core::Res;

const LIB: &str = include_str!("page.js");

fn call(expr: &str) -> String {
    format!("(()=>{{{LIB}\nreturn {expr}}})()")
}
fn quote(text: &str) -> Res<String> {
    Ok(serde_json::to_string(text)?)
}

/// The page as JSON; it numbers the controls, so that a step can name one as `[12]`.
pub(crate) fn snapshot() -> String {
    call("send(snapshot())")
}
/// Part `n` (from 1) of the page text; "" past the end.
pub(crate) fn text_part(n: usize) -> String {
    call(&format!("part({n}).replace(/\\p{{Cs}}/gu,'')"))
}
/// Where `target` is on the screen, as JSON, else "err".
pub(crate) fn locate(target: &str) -> Res<String> {
    Ok(call(&format!("send(locate({}))", quote(target)?)))
}
/// All text and controls, as JSON; place() takes their numbers.
pub(crate) fn bits() -> String {
    call("send(bits())")
}
pub(crate) fn place(of: &[usize], words: &str, scroll: bool) -> Res<String> {
    Ok(call(&format!("send(place({of:?},{},{scroll}))", quote(words)?)))
}
/// "wait" until the page has settled after action `id`, then what the action changed, as JSON.
pub(crate) fn check(id: u64) -> String {
    call(&format!("check({id})"))
}

// ---- actions: JSON with "go" when it started, else "err" ----
pub(crate) fn click(target: &str, id: u64) -> Res<String> {
    Ok(call(&format!("send(click({},{id}))", quote(target)?)))
}
pub(crate) fn hover(target: &str, id: u64) -> Res<String> {
    Ok(call(&format!("send(hover({},{id}))", quote(target)?)))
}
/// Types the way a person does, key by key; `add` keeps what the field has.
pub(crate) fn type_text(target: &str, text: &str, submit: bool, add: bool, id: u64) -> Res<String> {
    Ok(call(&format!("send(type({},{},{submit},{add},{id}))", quote(target)?, quote(text)?)))
}
pub(crate) fn scroll(direction: &str, id: u64) -> Res<String> {
    Ok(call(&format!("send(scroll({},{id}))", quote(direction)?)))
}
pub(crate) fn find(text: &str, id: u64) -> Res<String> {
    Ok(call(&format!("send(find({},{id}))", quote(text)?)))
}
pub(crate) fn wait(text: &str, gone: bool, secs: f64, id: u64) -> Res<String> {
    Ok(call(&format!("send(wait({},{gone},{secs},{id}))", quote(text)?)))
}
/// Something outside the page is about to act on it; `then` runs right after this call.
pub(crate) fn mark(ms: u32, moves: bool, then: &str, id: u64) -> String {
    let then = if then.is_empty() { String::new() } else { format!("setTimeout(()=>{{{then}}},0);") };
    call(&format!("(()=>{{const m=send(mark({id},{ms},{moves}));{then}return m}})()"))
}
