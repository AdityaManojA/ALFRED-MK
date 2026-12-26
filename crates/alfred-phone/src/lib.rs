//! The phone link: a small HTTPS page on the LAN, paired by a one-time code. Nothing is bound or
//! started until start_pairing(). The phone may send text, four fixed actions and a file; it
//! cannot call tools or read the file system.
mod cert;
mod pairing;
mod server;
mod upload;

use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, UdpSocket};
use std::sync::{Arc, Weak};
use std::time::Duration;

use alfred_core::audio::TapFn;
use alfred_core::bus::{Level, Role, Subscription};
use alfred_core::platform::Guarded;
use alfred_core::services::{Phone, Services};
use alfred_core::time::TimerSlot;
use alfred_core::{AlfredError, Boot, Core, Event, EventKind, Lifecycle, Res, State, Value, json};
use axum::extract::ws::Message;
use axum_server::tls_rustls::RustlsConfig;
use parking_lot::Mutex;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::sync::{broadcast, watch};

const PORT: u16 = 8765; // preferred; any free port when it is taken
const IDLE_S: f64 = 1800.0;
const QUEUE: usize = 200; // a slow phone loses the oldest item
const HISTORY: usize = 50;

pub fn install(boot: &mut Boot) -> Res<()> {
    let link = PhoneLink::new(boot.core.clone(), &boot.services, boot.rt.clone(), Net::default());
    boot.services.phone.set(link.clone());
    let weak = Arc::downgrade(&link);
    let workers = boot.core.workers.clone();
    boot.core
        .bus
        .subscribe(
            &[EventKind::PairPhoneRequested],
            // The certificate and the QR are slow: not on the publisher's thread.
            Arc::new(move |_| {
                if let Some(link) = weak.upgrade() {
                    workers.spawn("phone-pair", Box::new(move || link.start_pairing()));
                }
            }),
        )
        .forever();
    boot.lifecycles.push(link);
    Ok(())
}

/// Where to listen; tests use loopback without TLS.
struct Net {
    ip: fn() -> Option<Ipv4Addr>,
    port: u16,
    tls: bool,
}
impl Default for Net {
    fn default() -> Self {
        Self { ip: lan_ip, port: PORT, tls: true }
    }
}

/// The address of the default route's interface.
fn lan_ip() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?; // picks a route only; UDP connect sends nothing
    match socket.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

/// What the open sockets of one server listen to.
#[derive(Clone)]
struct Feeds {
    events: broadcast::Sender<Message>,
    audio: broadcast::Sender<Message>,
    closed: watch::Sender<bool>,
}
impl Feeds {
    fn new() -> Self {
        let chan = || broadcast::channel(QUEUE).0;
        Self { events: chan(), audio: chan(), closed: watch::channel(false).0 }
    }
    fn linked(&self) -> bool {
        self.events.receiver_count() + self.audio.receiver_count() > 0
    }
}

/// One running server and everything that goes away with it.
struct Live {
    url: String,
    feeds: Feeds,
    server: axum_server::Handle<SocketAddr>,
    _subs: Vec<Subscription>,
    _tap: Option<Guarded>,
}

#[derive(Default)]
struct Mirror {
    state: Option<State>,
    muted: bool,
    history: VecDeque<Value>,
}

struct PhoneLink {
    me: Weak<PhoneLink>,
    core: Arc<Core>,
    services: Weak<Services>,
    rt: tokio::runtime::Handle,
    net: Net,
    /// Serialises start and stop.
    switching: Mutex<()>,
    live: Mutex<Option<Live>>,
    auth: Mutex<pairing::Auth>,
    mirror: Mutex<Mirror>,
    idle: TimerSlot,
}

impl PhoneLink {
    fn new(core: Arc<Core>, services: &Arc<Services>, rt: tokio::runtime::Handle, net: Net) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            services: Arc::downgrade(services),
            rt,
            net,
            switching: Mutex::new(()),
            live: Mutex::new(None),
            auth: Mutex::default(),
            mirror: Mutex::default(),
            idle: TimerSlot::new(core.timers.clone()),
            core,
        })
    }

    fn feeds(&self) -> Option<Feeds> {
        self.live.lock().as_ref().map(|l| l.feeds.clone())
    }
    fn url(&self) -> Option<String> {
        self.live.lock().as_ref().map(|l| l.url.clone())
    }

    /// Re-arms the one idle timer; disarms it when there is no server.
    fn touch(&self) {
        if self.live.lock().is_none() {
            return self.idle.clear();
        }
        let weak = self.me.clone();
        self.idle.arm(IDLE_S, move || {
            if let Some(link) = weak.upgrade() {
                if link.is_linked() { link.touch() } else { Phone::stop(&*link) }
            }
        });
    }

    fn pair(&self) -> Res<()> {
        // Published after the lock is gone: a handler may call stop().
        let made = {
            let _one = self.switching.lock();
            self.open_code()?
        };
        let Some((url, code, qr_png)) = made else {
            let text = "I could not find a network address for the phone link.";
            self.core.bus.toast(text, Level::Warn);
            return Ok(());
        };
        self.core.bus.publish(Event::PhonePairing { url, code, qr_png });
        Ok(())
    }

    /// (url, code, QR path), starting the server if needed; None without a network address.
    /// The caller holds `switching`, so stop() cannot come between the server and its code.
    fn open_code(&self) -> Res<Option<(String, String, String)>> {
        let url = match self.url() {
            Some(url) => url,
            None => {
                let Some(ip) = (self.net.ip)() else { return Ok(None) };
                let live = self.serve(ip)?;
                let url = live.url.clone();
                *self.live.lock() = Some(live);
                log::info!("phone link on {url} (allow incoming connections if the firewall asks)");
                url
            }
        };
        self.touch(); // before anything else can fail: a started server must always idle out
        let code = self.auth.lock().new_code(self.core.clock.mono())?;
        let png = self.core.paths.cache_dir().join("phone_qr.png");
        // The code rides in the fragment, which browsers never send to a server.
        pairing::write_qr(&png, &format!("{url}#{code}"))?;
        Ok(Some((url, code, png.to_string_lossy().into_owned())))
    }

    fn serve(&self, ip: Ipv4Addr) -> Res<Live> {
        let tls = if self.net.tls {
            alfred_core::net::init_tls();
            let home = self.core.paths.home_root();
            let (cert, key) = cert::ensure(home, ip, self.core.clock.unix())?;
            Some(tls_config(&cert, &key)?)
        } else {
            None
        };
        let listener = TcpListener::bind((ip, self.net.port)).or_else(|_| TcpListener::bind((ip, 0)))?;
        listener.set_nonblocking(true)?; // tokio refuses a blocking listener
        let port = listener.local_addr()?.port();
        let scheme = if self.net.tls { "https" } else { "http" };
        let url = format!("{scheme}://{ip}:{port}/");
        let (feeds, server) = (Feeds::new(), axum_server::Handle::new());
        let app = server::router(self.me.clone(), feeds.clone(), url.trim_end_matches('/').into())
            .into_make_service();
        let _rt = self.rt.enter();
        let task = match tls {
            Some(tls) => {
                let s = axum_server::from_tcp_rustls(listener, tls)?.handle(server.clone());
                self.rt.spawn(s.serve(app))
            }
            None => {
                let s = axum_server::from_tcp(listener)?.handle(server.clone());
                self.rt.spawn(s.serve(app))
            }
        };
        let (weak, closed) = (self.me.clone(), feeds.closed.subscribe());
        self.rt.spawn(async move {
            let ended = task.await;
            // It ended by itself, not through stop().
            if !*closed.borrow() {
                let why = match ended {
                    Ok(Ok(())) => None,
                    Ok(Err(e)) => Some(e.kind()),
                    Err(_) => Some(std::io::ErrorKind::Other),
                };
                log::warn!("phone server ended: {why:?}");
                if let Some(link) = weak.upgrade() {
                    let _ = tokio::task::spawn_blocking(move || Phone::stop(&*link)).await;
                }
            }
        });
        let (subs, tap) = self.watch(&feeds);
        Ok(Live { url, feeds, server, _subs: subs, _tap: tap })
    }

    /// Mirrors the conversation and Alfred's voice to the sockets.
    fn watch(&self, feeds: &Feeds) -> (Vec<Subscription>, Option<Guarded>) {
        let (weak, out) = (self.me.clone(), feeds.clone());
        let mirror = self.core.bus.subscribe(
            &[EventKind::Transcript, EventKind::StateChanged, EventKind::MicMuted],
            Arc::new(move |e| {
                if let Some(link) = weak.upgrade()
                    && let Some(msg) = link.note(e)
                {
                    let _ = out.events.send(Message::text(msg.to_string())); // Err: nobody listens
                }
            }),
        );
        let audio = feeds.audio.clone();
        let flush = self.core.bus.subscribe(
            &[EventKind::Interrupt],
            Arc::new(move |_| {
                let _ = audio.send(Message::text("flush"));
            }),
        );
        let audio = feeds.audio.clone();
        let tap: TapFn = Arc::new(move |pcm: &[i16]| {
            if audio.receiver_count() > 0 {
                let bytes: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
                let _ = audio.send(Message::binary(bytes));
            }
        });
        let speaker = self.services.upgrade().and_then(|s| s.audio_out.get());
        (vec![mirror, flush], speaker.map(|s| s.add_tap(tap)))
    }

    /// Remembers what a new phone needs; the message for the ones already there.
    fn note(&self, event: &Event) -> Option<Value> {
        let mut m = self.mirror.lock();
        Some(match event {
            Event::Transcript { role, text, is_final } => {
                let role = match role {
                    Role::User => "user",
                    Role::Alfred => "alfred",
                    Role::System => "system",
                };
                let msg = json!({"type": "transcript", "role": role, "text": text, "final": is_final});
                if *is_final {
                    if m.history.len() == HISTORY {
                        m.history.pop_front();
                    }
                    m.history.push_back(msg.clone());
                }
                msg
            }
            Event::StateChanged { state } => {
                m.state = Some(*state);
                json!({"type": "state", "state": state.name()})
            }
            Event::MicMuted { muted } => {
                m.muted = *muted;
                json!({"type": "muted", "muted": muted})
            }
            _ => return None,
        })
    }

    fn snapshot(&self) -> Value {
        let (seen, muted) = {
            let m = self.mirror.lock();
            (m.state, m.muted)
        };
        let session = self.services.upgrade().and_then(|s| s.session.get());
        let state = seen.or_else(|| session.map(|s| s.state())).unwrap_or(State::Offline);
        json!({"state": state.name(), "muted": muted, "linked": self.is_linked(),
               "name": self.core.config.assistant_name()})
    }

    /// Publishes the event for one of the four allowed actions; false for anything else.
    fn act(&self, action: &str) -> bool {
        let event = match action {
            "wake" => {
                let session = self.services.upgrade().and_then(|s| s.session.get());
                if session.is_some_and(|s| s.is_awake()) {
                    return true; // ToggleAwake would put it to sleep
                }
                Event::ToggleAwake
            }
            "interrupt" => Event::Interrupt,
            "mute" => Event::SetMuted { muted: true },
            "unmute" => Event::SetMuted { muted: false },
            _ => return false,
        };
        self.core.bus.publish(event);
        true
    }
}

fn tls_config(cert: &[u8], key: &[u8]) -> Res<RustlsConfig> {
    let bad = || AlfredError::internal("the phone certificate is damaged");
    let certs = vec![CertificateDer::from_pem_slice(cert).map_err(|_| bad())?];
    let key = PrivateKeyDer::from_pem_slice(key).map_err(|_| bad())?;
    #[allow(deprecated)] // see alfred_core::net::init_tls
    let ring = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = rustls::ServerConfig::builder_with_provider(ring)
        .with_safe_default_protocol_versions()
        .map_err(|_| bad())?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|_| bad())?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(RustlsConfig::from_config(Arc::new(config)))
}

impl Phone for PhoneLink {
    /// Safe from any thread; never fails.
    fn start_pairing(&self) {
        if let Err(e) = self.pair() {
            log::warn!("phone link failed to start: {:?}", e.kind);
            self.core.bus.toast("The phone link could not start.", Level::Error);
        }
    }

    fn stop(&self) {
        {
            let _one = self.switching.lock();
            let live = self.live.lock().take();
            if let Some(live) = live {
                let _ = live.feeds.closed.send_replace(true);
                live.server.graceful_shutdown(Some(Duration::from_millis(500)));
            }
            self.auth.lock().revoke();
            self.idle.clear();
        }
        self.core.bus.publish(Event::PhoneLinked { linked: false });
    }

    fn is_linked(&self) -> bool {
        self.feeds().is_some_and(|f| f.linked())
    }
}

impl Lifecycle for PhoneLink {
    fn name(&self) -> &'static str {
        "phone"
    }
    fn stop(&self) {
        if self.live.lock().is_some() {
            Phone::stop(self);
        }
    }
}

#[cfg(test)]
mod tests;
