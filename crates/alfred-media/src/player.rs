//! One player behind a small trait: AVPlayer on macOS, a fake in tests.
use std::ffi::c_void;

use alfred_core::ui::HostRect;

/// What a player is doing, as poll() sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Signal {
    Loading,
    Playing,
    Paused,
    /// Repeats until play, seek or load.
    Ended,
    Failed,
}

/// Dropping a player stops it and takes its picture away.
pub(crate) trait Player {
    fn load(&mut self, url: &str, headers: &[(String, String)]);
    /// From the start again after the end.
    fn play(&mut self);
    fn pause(&mut self);
    fn seek(&mut self, seconds: f64);
    fn set_volume(&mut self, percent: u8);
    /// The target while a seek is under way.
    fn position(&self) -> f64;
    /// 0 when unknown or live.
    fn duration(&self) -> f64;
    fn poll(&mut self) -> Signal;
    fn place(&mut self, rect: HostRect);
    fn toggle_fullscreen(&mut self);
}

/// Makes players. None: this system has none.
pub(crate) trait Players {
    fn attach(&mut self, _native_view: *mut c_void) {}
    fn make(&mut self, video: bool) -> Option<Box<dyn Player>>;
}

#[cfg(target_os = "macos")]
pub(crate) fn system() -> Box<dyn Players> {
    Box::new(mac::AvPlayers::default())
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn system() -> Box<dyn Players> {
    struct NoPlayers;
    impl Players for NoPlayers {
        fn make(&mut self, _video: bool) -> Option<Box<dyn Player>> {
            None
        }
    }
    Box::new(NoPlayers)
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;
    use std::ptr::NonNull;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use alfred_core::ui::HostRect;
    use block2::{DynBlock, RcBlock};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool, NSObjectProtocol, ProtocolObject};
    use objc2::{MainThreadMarker, MainThreadOnly, msg_send};
    use objc2_app_kit::{NSEvent, NSEventMask, NSScreen, NSView};
    use objc2_av_foundation::{
        AVPlayer, AVPlayerItem, AVPlayerItemDidPlayToEndTimeNotification,
        AVPlayerItemFailedToPlayToEndTimeNotification, AVPlayerItemStatus, AVPlayerTimeControlStatus,
        AVURLAsset,
    };
    use objc2_av_kit::{AVPlayerView, AVPlayerViewControlsStyle};
    use objc2_core_media::CMTime;
    use objc2_foundation::{
        NSDictionary, NSNotification, NSNotificationCenter, NSPoint, NSRect, NSSize, NSString, NSURL,
        ns_string,
    };
    use parking_lot::Mutex;

    use super::{Player, Players, Signal};

    const ESCAPE: u16 = 53;

    #[derive(Default)]
    pub(super) struct AvPlayers {
        host: Option<Retained<NSView>>,
    }
    impl Players for AvPlayers {
        fn attach(&mut self, native_view: *mut c_void) {
            // SAFETY: the window passes its live NSView, or null, on the main thread; retain keeps it.
            self.host = unsafe { Retained::retain(native_view.cast::<NSView>()) };
        }
        fn make(&mut self, video: bool) -> Option<Box<dyn Player>> {
            let mtm = MainThreadMarker::new()?;
            let host = if video { Some(self.host.clone()?) } else { None };
            Some(Box::new(AvPlayer::new(mtm, host)))
        }
    }

    #[derive(Default)]
    struct Seek {
        target: Option<f64>,
        sent: bool,
        number: u64,
    }

    type Observer = Retained<ProtocolObject<dyn NSObjectProtocol>>;

    struct AvPlayer {
        mtm: MainThreadMarker,
        player: Retained<AVPlayer>,
        item: Option<Retained<AVPlayerItem>>,
        picture: Option<(Retained<AVPlayerView>, Retained<NSView>)>,
        seek: Arc<Mutex<Seek>>,
        ended: Arc<AtomicBool>,
        failed: Arc<AtomicBool>,
        observers: Vec<Observer>,
        escape: Option<Retained<AnyObject>>,
    }

    impl AvPlayer {
        fn new(mtm: MainThreadMarker, host: Option<Retained<NSView>>) -> Self {
            // SAFETY: main thread, no item yet.
            let player = unsafe { AVPlayer::playerWithPlayerItem(None, mtm) };
            let picture = host.map(|host| {
                let zero = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
                // SAFETY: the plain NSView initialiser, on the main thread.
                let view = unsafe { AVPlayerView::initWithFrame(AVPlayerView::alloc(mtm), zero) };
                // SAFETY: plain setters on the main thread; the view retains the player.
                unsafe {
                    view.setControlsStyle(AVPlayerViewControlsStyle::None);
                    view.setPlayer(Some(&player));
                }
                host.addSubview(&view);
                (view, host)
            });
            Self {
                mtm,
                player,
                item: None,
                picture,
                seek: Arc::default(),
                ended: Arc::default(),
                failed: Arc::default(),
                observers: vec![],
                escape: None,
            }
        }

        fn unload(&mut self) {
            let center = NSNotificationCenter::defaultCenter();
            for o in self.observers.drain(..) {
                // SAFETY: the token came from this centre and is removed once.
                unsafe { center.removeObserver(o.as_ref()) };
            }
            self.item = None;
            let number = self.seek.lock().number + 1; // a late completion must not count
            *self.seek.lock() = Seek { number, ..Seek::default() };
            // New flags, so that a late notification of the old item reaches nobody.
            self.ended = Arc::default();
            self.failed = Arc::default();
        }

        fn watch(&mut self, item: &AVPlayerItem) {
            let center = NSNotificationCenter::defaultCenter();
            // SAFETY: reading two constants of a linked framework.
            let names = unsafe {
                [
                    (AVPlayerItemDidPlayToEndTimeNotification, self.ended.clone()),
                    (AVPlayerItemFailedToPlayToEndTimeNotification, self.failed.clone()),
                ]
            };
            for (name, flag) in names {
                let block =
                    RcBlock::new(move |_: NonNull<NSNotification>| flag.store(true, Ordering::Relaxed));
                // SAFETY: the block only sets an atomic, so any thread may run it.
                let token = unsafe {
                    center.addObserverForName_object_queue_usingBlock(Some(name), Some(item), None, &block)
                };
                self.observers.push(token);
            }
        }

        /// AVPlayer raises an exception for a seek with a completion handler before the item is
        /// ready, so an early seek waits here for the next poll.
        fn send_seek(&self) {
            let Some(item) = &self.item else { return };
            // SAFETY: a getter on the main thread.
            if unsafe { item.status() } != AVPlayerItemStatus::ReadyToPlay {
                return;
            }
            let (target, number) = {
                let mut s = self.seek.lock();
                let Some(target) = s.target.filter(|_| !s.sent) else { return };
                s.sent = true;
                (target, s.number)
            };
            let state = self.seek.clone();
            let done = RcBlock::new(move |_: Bool| {
                let mut s = state.lock();
                if s.number == number {
                    s.target = None;
                }
            });
            let done: &DynBlock<dyn Fn(Bool)> = &done;
            // SAFETY: the times are finite and the item is ready; the block touches only a mutex.
            // msg_send because the typed method needs a crate feature the workspace leaves off.
            unsafe {
                let near = CMTime::with_seconds(0.5, 600);
                let to = CMTime::with_seconds(target, 600);
                let _: () = msg_send![
                    &*self.player,
                    seekToTime: to,
                    toleranceBefore: near,
                    toleranceAfter: near,
                    completionHandler: done
                ];
            }
        }

        fn leave_fullscreen(&mut self) {
            if let Some((view, _)) = &self.picture
                && view.isInFullScreenMode()
            {
                // SAFETY: main thread, no options.
                unsafe { view.exitFullScreenModeWithOptions(None) };
            }
            if let Some(monitor) = self.escape.take() {
                // SAFETY: the object addLocalMonitor returned, removed once.
                unsafe { NSEvent::removeMonitor(&monitor) };
            }
        }
    }

    impl Player for AvPlayer {
        fn load(&mut self, url: &str, headers: &[(String, String)]) {
            self.unload();
            let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) else {
                self.failed.store(true, Ordering::Relaxed);
                return;
            };
            let names: Vec<_> = headers.iter().map(|(k, _)| NSString::from_str(k)).collect();
            let values: Vec<_> = headers.iter().map(|(_, v)| NSString::from_str(v)).collect();
            let names: Vec<&NSString> = names.iter().map(|k| &**k).collect();
            let fields = NSDictionary::from_retained_objects(&names, &values);
            let fields: &AnyObject = &fields;
            // The key has no public constant; every player that sends headers uses it.
            let options =
                NSDictionary::from_slices(&[ns_string!("AVURLAssetHTTPHeaderFieldsKey")], &[fields]);
            let options = (!headers.is_empty()).then_some(&*options);
            // SAFETY: the option holds a dictionary of strings, as AVURLAsset expects; main thread.
            let item = unsafe {
                let asset = AVURLAsset::URLAssetWithURL_options(&url, options);
                AVPlayerItem::playerItemWithAsset(&asset, self.mtm)
            };
            self.watch(&item);
            // SAFETY: a fresh item that belongs to no other player.
            unsafe { self.player.replaceCurrentItemWithPlayerItem(Some(&item)) };
            self.item = Some(item);
        }
        fn play(&mut self) {
            if self.ended.load(Ordering::Relaxed) {
                self.seek(0.0);
            }
            // SAFETY: main thread.
            unsafe { self.player.play() };
        }
        fn pause(&mut self) {
            // SAFETY: main thread.
            unsafe { self.player.pause() };
        }
        fn seek(&mut self, seconds: f64) {
            self.ended.store(false, Ordering::Relaxed);
            {
                let mut s = self.seek.lock();
                let number = s.number + 1;
                *s = Seek { target: Some(seconds), sent: false, number };
            }
            self.send_seek();
        }
        fn set_volume(&mut self, percent: u8) {
            // SAFETY: main thread, 0 to 1.
            unsafe { self.player.setVolume(f32::from(percent) / 100.0) };
        }
        fn position(&self) -> f64 {
            if let Some(target) = self.seek.lock().target {
                return target;
            }
            // SAFETY: currentTime returns a CMTime by value.
            let at: CMTime = unsafe { msg_send![&*self.player, currentTime] };
            seconds(at)
        }
        fn duration(&self) -> f64 {
            let Some(item) = &self.item else { return 0.0 };
            // SAFETY: duration returns a CMTime by value.
            let total: CMTime = unsafe { msg_send![&**item, duration] };
            seconds(total)
        }
        fn poll(&mut self) -> Signal {
            self.send_seek();
            if self.failed.load(Ordering::Relaxed) {
                return Signal::Failed;
            }
            // SAFETY: getters on the main thread.
            let (status, control) = unsafe {
                let status = self.item.as_ref().map(|i| i.status());
                (status, self.player.timeControlStatus())
            };
            if status == Some(AVPlayerItemStatus::Failed) {
                Signal::Failed
            } else if self.ended.load(Ordering::Relaxed) {
                Signal::Ended
            } else if control == AVPlayerTimeControlStatus::Playing
                // A new item in a running player counts as playing before its length is known.
                && status == Some(AVPlayerItemStatus::ReadyToPlay)
            {
                Signal::Playing
            } else if control == AVPlayerTimeControlStatus::Paused {
                Signal::Paused
            } else {
                Signal::Loading
            }
        }
        fn place(&mut self, rect: HostRect) {
            let Some((view, host)) = &self.picture else { return };
            if view.isInFullScreenMode() {
                return; // the view sits in a window of its own
            }
            let (x, y, w, h) = (rect.x.into(), f64::from(rect.y), rect.w.into(), f64::from(rect.h));
            let y = if host.isFlipped() { y } else { host.bounds().size.height - y - h };
            let frame = NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
            if view.frame() != frame {
                view.setFrame(frame);
            }
        }
        fn toggle_fullscreen(&mut self) {
            let Some((view, host)) = self.picture.clone() else { return };
            let was_full = view.isInFullScreenMode();
            self.leave_fullscreen(); // also drops the monitor of a full screen left with Escape
            if was_full {
                return;
            }
            let screen = host.window().and_then(|w| w.screen()).or_else(|| NSScreen::mainScreen(self.mtm));
            let Some(screen) = screen else { return };
            // SAFETY: main thread, no options.
            if !unsafe { view.enterFullScreenMode_withOptions(&screen, None) } {
                return;
            }
            let key = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
                // SAFETY: AppKit passes a live event, on the main thread.
                if unsafe { event.as_ref() }.keyCode() == ESCAPE && view.isInFullScreenMode() {
                    // SAFETY: main thread, no options.
                    unsafe { view.exitFullScreenModeWithOptions(None) };
                    return std::ptr::null_mut();
                }
                event.as_ptr()
            });
            // SAFETY: the block returns the event it got, or null.
            self.escape =
                unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &key) };
        }
    }

    impl Drop for AvPlayer {
        fn drop(&mut self) {
            self.pause();
            self.leave_fullscreen();
            self.unload();
            // SAFETY: main thread; the player is not Send, so it is dropped where it was made.
            unsafe { self.player.replaceCurrentItemWithPlayerItem(None) };
            if let Some((view, _)) = self.picture.take() {
                view.removeFromSuperview();
            }
        }
    }

    /// Live and unknown times are not numbers: 0.
    fn seconds(time: CMTime) -> f64 {
        // SAFETY: arithmetic on a value.
        let s = unsafe { time.seconds() };
        if s.is_finite() { s.max(0.0) } else { 0.0 }
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// What one fake player was told, and what it answers.
    pub(crate) struct Desk {
        pub video: bool,
        pub calls: Vec<String>,
        pub signal: Signal,
        pub at: f64,
        pub total: f64,
    }
    #[derive(Clone, Default)]
    pub(crate) struct FakePlayers {
        pub made: Rc<RefCell<Vec<Rc<RefCell<Desk>>>>>,
        pub broken: bool,
    }
    impl FakePlayers {
        pub fn count(&self) -> usize {
            self.made.borrow().len()
        }
        pub fn calls(&self, n: usize) -> Vec<String> {
            self.made.borrow()[n].borrow().calls.clone()
        }
        pub fn last(&self, n: usize) -> String {
            self.calls(n).pop().unwrap_or_default()
        }
        pub fn signal(&self, n: usize, s: Signal) {
            self.made.borrow()[n].borrow_mut().signal = s;
        }
    }
    impl Players for FakePlayers {
        fn make(&mut self, video: bool) -> Option<Box<dyn Player>> {
            if self.broken {
                return None;
            }
            let desk = Desk { video, calls: vec![], signal: Signal::Loading, at: 0.0, total: 100.0 };
            let desk = Rc::new(RefCell::new(desk));
            self.made.borrow_mut().push(desk.clone());
            Some(Box::new(FakePlayer(desk)))
        }
    }
    struct FakePlayer(Rc<RefCell<Desk>>);
    impl FakePlayer {
        fn did(&self, what: String) {
            self.0.borrow_mut().calls.push(what);
        }
    }
    impl Player for FakePlayer {
        fn load(&mut self, url: &str, headers: &[(String, String)]) {
            let extra: String = headers.iter().map(|(k, v)| format!(" {k}={v}")).collect();
            self.did(format!("load {url}{extra}"));
        }
        fn play(&mut self) {
            self.did("play".into());
        }
        fn pause(&mut self) {
            self.did("pause".into());
        }
        fn seek(&mut self, seconds: f64) {
            self.did(format!("seek {seconds}"));
            self.0.borrow_mut().at = seconds;
        }
        fn set_volume(&mut self, percent: u8) {
            self.did(format!("volume {percent}"));
        }
        fn position(&self) -> f64 {
            self.0.borrow().at
        }
        fn duration(&self) -> f64 {
            self.0.borrow().total
        }
        fn poll(&mut self) -> Signal {
            self.0.borrow().signal
        }
        fn place(&mut self, r: HostRect) {
            self.did(format!("place {} {} {} {}", r.x, r.y, r.w, r.h));
        }
        fn toggle_fullscreen(&mut self) {
            self.did("fullscreen".into());
        }
    }
    impl Drop for FakePlayer {
        fn drop(&mut self) {
            self.did("release".into());
        }
    }
}
