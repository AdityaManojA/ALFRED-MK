//! Start and stop order, and the second-quit rule.
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Duration;

use alfred_core::bus::{Level, Outcome};
use alfred_core::confirm::Confirm;
use alfred_core::platform::Platform;
use alfred_core::proc::{Cmd, Proc};
use alfred_core::tool::Cancel;
use alfred_core::{Boot, Core, Event, EventKind, Lifecycle, Services};
use alfred_session::Session;
use alfred_ui_kit::Overlay;
use parking_lot::Mutex;
use tokio::sync::Notify;

/// A second quit request stops waiting for the goodbye.
const FORCE_EXIT_S: f64 = 2.0;
/// On top of the goodbye's own limits before the session is stopped anyway.
const SPARE_S: f64 = 2.0;

#[derive(Default)]
struct Progress {
    quits: u32,
    started: bool,
    down: bool,
}

pub struct App {
    core: Arc<Core>,
    services: Arc<Services>,
    platform: Arc<dyn Platform>,
    confirm: Arc<Confirm>,
    lifecycles: Vec<Arc<dyn Lifecycle>>,
    session: Option<Arc<Session>>,
    rt: tokio::runtime::Handle,
    exit: Box<dyn Fn(i32) + Send + Sync>,
    progress: Mutex<Progress>,
    stop: Notify,
    done: Cancel,
}

/// One broken step must not keep the ones after it from running.
fn guarded(what: &str, f: impl FnOnce()) {
    if catch_unwind(AssertUnwindSafe(f)).is_err() {
        log::error!("{what} panicked");
    }
}

impl App {
    /// Builds the session and listens for QuitRequested. `exit` ends the process at once.
    pub fn new(mut boot: Boot, exit: impl Fn(i32) + Send + Sync + 'static) -> Arc<Self> {
        let lifecycles = std::mem::take(&mut boot.lifecycles);
        let (core, services, platform) = (boot.core.clone(), boot.services.clone(), boot.platform.clone());
        let (confirm, rt) = (boot.confirm.clone(), boot.rt.clone());
        let session = alfred_session::build(boot).map_err(|e| log::error!("no session: {e}")).ok();
        let app = Arc::new(Self {
            core,
            services,
            platform,
            confirm,
            lifecycles,
            session,
            rt,
            exit: Box::new(exit),
            progress: Mutex::default(),
            stop: Notify::new(),
            done: Cancel::default(),
        });
        let me = Arc::downgrade(&app);
        let listen = move |event: &Event| {
            let Some(app) = me.upgrade() else { return };
            match event {
                Event::QuitRequested => app.quit(),
                Event::ConfigChanged { keys } if keys.iter().any(|k| k == "start_at_login") => {
                    app.apply_autostart()
                }
                _ => {}
            }
        };
        let kinds = [EventKind::QuitRequested, EventKind::ConfigChanged];
        app.core.bus.subscribe(&kinds, Arc::new(listen)).forever();
        app
    }

    /// Starts the services and the session. Called when the window listens, so that it misses none
    /// of their events.
    pub fn start(self: &Arc<Self>) {
        {
            let mut p = self.progress.lock();
            if p.started || p.down {
                return; // told to quit before the window came up
            }
            p.started = true;
        }
        if self.session.is_none() {
            self.core.bus.toast("Alfred could not start. The log has the details.", Level::Error);
        }
        // An entry from an earlier version fixes the data folder. One that the user removed stays away.
        if self.platform.name() == "linux"
            && self.core.config.flag("start_at_login")
            && self.platform.autostart_enabled()
        {
            self.apply_autostart();
        }
        self.rt.spawn(self.clone().supervise());
    }

    async fn supervise(self: Arc<Self>) {
        let me = self.clone();
        let started = tokio::task::spawn_blocking(move || {
            for part in &me.lifecycles {
                guarded(part.name(), || part.start());
            }
        });
        match self.session.clone() {
            None => self.stop.notified().await,
            Some(session) => {
                let mut talk = tokio::spawn(session.run());
                let t = &self.core.tunables;
                let limit = Duration::from_secs_f64(t.goodbye_start_s + t.goodbye_finish_s + SPARE_S);
                let overdue = async {
                    self.stop.notified().await;
                    tokio::time::sleep(limit).await;
                };
                tokio::select! {
                    ended = &mut talk => if let Err(e) = ended {
                        log::error!("the session stopped on an error: {e}");
                    },
                    () = overdue => {
                        log::warn!("the session did not end in time");
                        talk.abort();
                    }
                }
            }
        }
        self.say_down(); // also when the session ended by itself
        let _ = started.await; // nothing is stopped while it still starts
        let me = self.clone();
        let _ = tokio::task::spawn_blocking(move || me.teardown()).await;
        self.done.set();
    }

    fn teardown(&self) {
        for part in self.lifecycles.iter().rev() {
            guarded(part.name(), || part.stop());
        }
        guarded("confirm", || self.confirm.cancel_all(Outcome::Expired));
        let s = &self.services;
        guarded("wake", || s.wake.get().into_iter().for_each(|w| w.stop()));
        guarded("microphone", || s.audio_in.get().into_iter().for_each(|m| m.close()));
        guarded("speaker", || s.audio_out.get().into_iter().for_each(|o| o.close()));
        log::info!("stopped");
    }

    /// One quit request (window, tray, tool, signal). The second one forces the exit.
    fn quit(self: &Arc<Self>) {
        let n = {
            let mut p = self.progress.lock();
            p.quits += 1;
            p.quits
        };
        match n {
            1 => self.shutdown(),
            2 => {
                log::warn!("second quit request: forcing the exit");
                let me = self.clone();
                self.core.timers.after(FORCE_EXIT_S, Box::new(move || (me.exit)(1)));
            }
            _ => {}
        }
    }

    /// The polite shutdown. Idempotent, any thread.
    fn shutdown(&self) {
        self.say_down();
        self.stop.notify_one();
    }

    fn say_down(&self) {
        if !std::mem::replace(&mut self.progress.lock().down, true) {
            self.core.bus.publish(Event::ShuttingDown);
        }
    }

    /// The window is gone: waits until the goodbye was spoken and everything has stopped.
    pub fn finish(&self) {
        self.shutdown();
        if self.progress.lock().started {
            let t = &self.core.tunables;
            self.done.wait(t.goodbye_start_s + t.goodbye_finish_s + 2.0 * SPARE_S);
        }
    }

    /// Writes the login item, so not on the publisher's thread.
    fn apply_autostart(&self) {
        let (platform, core) = (self.platform.clone(), self.core.clone());
        let job = move || {
            if let Err(e) = platform.set_autostart(core.config.flag("start_at_login")) {
                core.bus.toast(e.say, Level::Error);
            }
        };
        self.core.workers.spawn("autostart", Box::new(job));
    }
}

/// Ctrl-C and SIGTERM end the app like the tray's Quit does.
pub async fn watch_signals(core: Arc<Core>) {
    #[cfg(unix)]
    let mut term = {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(term) => term,
            Err(e) => return log::warn!("signals are not handled: {e}"),
        }
    };
    loop {
        #[cfg(unix)]
        let came = tokio::select! {
            r = tokio::signal::ctrl_c() => r.is_ok(),
            r = term.recv() => r.is_some(),
        };
        #[cfg(not(unix))]
        let came = tokio::signal::ctrl_c().await.is_ok();
        if !came {
            return;
        }
        log::info!("quit: a signal from outside (Ctrl+C or terminate)");
        core.bus.publish(Event::QuitRequested);
    }
}

/// Linux: started from the menu or at login there is no terminal, so a window of the desktop says why
/// nothing appears. Does not wait: Alfred ends, the message stays.
pub fn show_failure(proc: &dyn Proc, text: &str) {
    let argv = if proc.which("kdialog").is_some() {
        ["kdialog", "--title", "Alfred", "--error", text]
    } else {
        ["notify-send", "--app-name=Alfred", "--urgency=critical", "Alfred could not start", text]
    };
    proc.spawn(&Cmd::new(argv));
}

/// An overlay that draws nothing: its first pass is the sign that the window is up.
pub struct OnFirstPass<F: FnOnce()>(pub Option<F>);
impl<F: FnOnce()> Overlay for OnFirstPass<F> {
    fn logic(&mut self, _ctx: &egui::Context) {
        if let Some(f) = self.0.take() {
            f()
        }
    }
    fn visible(&self) -> bool {
        false
    }
    fn show(&mut self, _ui: &mut egui::Ui, _area: egui::Rect) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::testkit::FakeProc;

    #[test]
    fn a_failed_start_is_said_without_kdialog_too() {
        let proc = FakeProc::default();
        show_failure(&proc, "No OpenGL.");
        proc.missing.lock().push("kdialog".into());
        show_failure(&proc, "No OpenGL.");
        let said = proc.spawned.lock().iter().map(|c| c.argv.clone()).collect::<Vec<_>>();
        assert_eq!(said[0], ["kdialog", "--title", "Alfred", "--error", "No OpenGL."]);
        assert_eq!((said[1][0].as_str(), said[1][4].as_str()), ("notify-send", "No OpenGL."));
    }
}
