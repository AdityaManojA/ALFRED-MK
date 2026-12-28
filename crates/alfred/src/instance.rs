//! One Alfred for each user. macOS sees to that itself; on Windows and Linux every click on the menu
//! entry starts a process, also while Alfred is hidden in the tray.
use alfred_core::{Bus, Event};
#[cfg(windows)]
use tokio::net::windows::named_pipe::ServerOptions;
use tokio::task::JoinHandle;

#[cfg(windows)]
const ERROR_PIPE_BUSY: i32 = 231;
#[cfg(windows)]
const ERROR_NO_DATA: i32 = 232; // the other side is gone already

#[cfg(windows)]
pub fn name() -> String {
    format!(r"\\.\pipe\ALFRED_AI_{}", std::env::var("USERNAME").unwrap_or_default())
}

/// A socket in the folder that only this user can open. Without that folder claim() warns and goes on.
#[cfg(unix)]
pub fn name() -> String {
    format!("{}/alfred.sock", std::env::var("XDG_RUNTIME_DIR").unwrap_or_default())
}

/// None when an Alfred holds the pipe `name` already; that one then shows its window. Else this one
/// holds it until the task is aborted. Call it inside the tokio runtime.
#[cfg(windows)]
pub fn claim(name: String, bus: Bus) -> Option<JoinHandle<()>> {
    let mut server = match ServerOptions::new().first_pipe_instance(true).create(&name) {
        Ok(server) => server,
        // Opening it is the whole message. Read only, which works too when the other one is elevated.
        Err(e) => match std::fs::File::open(&name) {
            Ok(_) => return None,
            Err(open) if open.raw_os_error() == Some(ERROR_PIPE_BUSY) => return None,
            Err(_) => {
                log::warn!("a second Alfred would not be noticed: {e}");
                return Some(tokio::spawn(async {}));
            }
        },
    };
    Some(tokio::spawn(async move {
        loop {
            if let Err(e) = server.connect().await
                && e.raw_os_error() != Some(ERROR_NO_DATA)
            {
                return log::warn!("a second Alfred is no longer noticed: {e}");
            }
            // The next one exists before this one is dropped, so the name is never free.
            let next = ServerOptions::new().create(&name);
            bus.publish(Event::ShowWindow);
            server = match next {
                Ok(next) => next,
                Err(e) => return log::warn!("a second Alfred is no longer noticed: {e}"),
            };
        }
    }))
}

/// None when an Alfred listens on the socket `name` already; that one then shows its window. Else this
/// one listens until the task is aborted. Call it inside the tokio runtime.
#[cfg(unix)]
pub fn claim(name: String, bus: Bus) -> Option<JoinHandle<()>> {
    use std::io::ErrorKind::{ConnectionRefused, NotFound};
    // Two starts at once take turns, so that neither removes the socket the other has just made.
    let turn = std::fs::File::create(format!("{name}.lock")).and_then(|f| f.lock().map(|()| f));
    let listener = turn.and_then(|_turn| {
        // Connecting is the whole message.
        match std::os::unix::net::UnixStream::connect(&name) {
            Ok(_) => return Ok(None),
            Err(e) if e.kind() == ConnectionRefused => std::fs::remove_file(&name)?, // its Alfred has ended
            Err(e) if e.kind() == NotFound => {}
            Err(e) => return Err(e),
        }
        tokio::net::UnixListener::bind(&name).map(Some)
    });
    let listener = match listener {
        Ok(listener) => listener?,
        Err(e) => {
            log::warn!("a second Alfred would not be noticed: {e}");
            return Some(tokio::spawn(async {}));
        }
    };
    Some(tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok(_) => bus.publish(Event::ShowWindow),
                Err(e) => return log::warn!("a second Alfred is no longer noticed: {e}"),
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::EventKind;
    use std::time::Duration;

    #[test]
    fn the_second_start_shows_the_window_of_the_first() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let _inside = rt.enter();
        #[cfg(windows)]
        let name = format!(r"\\.\pipe\ALFRED_AI_test_{}", std::process::id());
        #[cfg(unix)]
        let bed = alfred_core::testkit::TestBed::new();
        #[cfg(unix)]
        let name = bed.dir.join("a.sock").to_string_lossy().into_owned();
        let (first, second) = (Bus::new(), Bus::new());
        let (shown, _keep) = first.channel(&[EventKind::ShowWindow]);
        let held = claim(name.clone(), first.clone()).unwrap();
        for _ in 0..2 {
            assert!(claim(name.clone(), second.clone()).is_none());
            assert_eq!(shown.recv_timeout(Duration::from_secs(10)).unwrap(), Event::ShowWindow);
        }
        // Let go of, the name is free for the next start as soon as the system has closed it.
        held.abort();
        assert!((0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            claim(name.clone(), second.clone()).is_some()
        }));
    }
}
