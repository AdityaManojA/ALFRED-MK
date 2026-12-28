//! XWayland. A Wayland window can neither hide nor come forward by itself, so on Linux the window runs there.
use std::error::Error;

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ClientMessageEvent, ConnectionExt, EventMask};

/// Whether an X server answers. Plasma starts XWayland when the first program asks for it.
pub(crate) fn reachable() -> bool {
    std::env::var_os("DISPLAY").is_some_and(|d| !d.is_empty())
        && x11rb::connect(None).map_err(|e| log::warn!("no X server: {e}")).is_ok()
}

/// Brings a shown window to the front. winit asks as an ordinary program, which KWin may answer with no more
/// than a mark in the task bar; this asks the way a task bar does.
pub(crate) fn raise(window: u32) -> Result<(), Box<dyn Error>> {
    let (conn, screen) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen].root;
    let active = conn.intern_atom(false, b"_NET_ACTIVE_WINDOW")?.reply()?.atom;
    let message = ClientMessageEvent::new(32, window, active, [2u32, 0, 0, 0, 0]); // 2: from a task bar
    let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
    conn.send_event(false, root, mask, message)?.check()?;
    Ok(())
}
