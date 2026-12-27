//! Why a connection ended, and when to try again. Pure.
use std::collections::VecDeque;
use std::sync::LazyLock;

use alfred_core::Tunables;
use alfred_core::link::LinkClosed;
use regex::Regex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    Voluntary,
    ServerRefresh,
    ResumeRejected,
    ConfigRejected,
    Policy,
    Quota,
    Auth,
    Network,
    Unknown,
}
const MAX_TIER: u8 = 2;

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a constant pattern")
}
/// A close code in text counts only where a socket error puts it ("received 1011 (internal
/// error)", "1008 None. ..."), never a bare number ("timed out after 1000 ms").
static CODE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?:received|sent|code|closed?)[ :=]*(1\d{3})\b|^\s*(1\d{3})\b"));
static AUTH: LazyLock<Regex> = LazyLock::new(|| re(r"api[ _-]?key|unauthenticated|permission[ _]denied"));
static HANDLE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"resum|session[ _]?handle|session (was |is |has )?(not found|expired)|\bhandle\b.*\b(invalid|expired|not found|unknown)|\b(invalid|expired|unknown)\b.*\bhandle\b",
    )
});
static CONFIG: LazyLock<Regex> =
    LazyLock::new(|| re(r"invalid[ _]argument|unknown name|invalid json payload|unsupported"));
static QUOTA: LazyLock<Regex> = LazyLock::new(|| re(r"resource[_ ]exhausted|\bquota\b|\b429\b"));
static DELAY: LazyLock<Regex> = LazyLock::new(|| re(r"retry in (\d+(?:\.\d+)?) ?s"));
static NETWORK: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"connection (reset|aborted|refused|closed)|broken pipe|timed out|timeout|name resolution|getaddrinfo|nodename|lookup address|\bdns\b|\btls\b|\bssl\b|certificate|handshake|no close frame|unreachable",
    )
});

/// The wait that a refusal for quota asks for.
pub fn quota_delay(reason: &str) -> Option<f64> {
    DELAY.captures(&reason.to_lowercase())?[1].parse::<f64>().ok().map(|s| (s + 1.0).min(3600.0))
}
/// `None`: the stream simply ended, which is a clean close.
pub fn classify(closed: Option<&LinkClosed>, voluntary: bool) -> FailureKind {
    if voluntary {
        return FailureKind::Voluntary;
    }
    let Some(closed) = closed else { return FailureKind::ServerRefresh };
    let text = closed.reason.to_lowercase();
    let code = closed.code.or_else(|| {
        let found = CODE.captures(&text)?;
        found.get(1).or_else(|| found.get(2))?.as_str().parse().ok()
    });
    let is = |codes: &[u16]| code.is_some_and(|c| codes.contains(&c));
    if is(&[401, 403]) || AUTH.is_match(&text) {
        FailureKind::Auth
    } else if is(&[429]) || QUOTA.is_match(&text) {
        FailureKind::Quota
    } else if HANDLE.is_match(&text) {
        FailureKind::ResumeRejected
    } else if is(&[1000, 1001]) || text.contains("go_away") || text.contains("goaway") {
        FailureKind::ServerRefresh
    } else if is(&[1011]) || (is(&[1008]) && text.contains("policy")) || text.contains("internal error") {
        FailureKind::Policy
    } else if is(&[1007, 1008, 400]) || CONFIG.is_match(&text) {
        FailureKind::ConfigRejected
    } else if is(&[1006]) || NETWORK.is_match(&text) {
        FailureKind::Network
    } else {
        FailureKind::Unknown
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Decision {
    pub delay_s: f64,
    pub drop_handle: bool,
    pub needs_setup: bool,
    pub offline_hold: bool,
}

/// Gives 0..1, for the jitter.
pub type Rng = Box<dyn FnMut() -> f64 + Send>;

pub struct ReconnectPolicy {
    t: Tunables,
    /// The feature tier: remembered for the process, never raised again.
    pub tier: u8,
    rng: Rng,
    /// Backoff exponent.
    fails: i32,
    /// The free retry was used.
    resume_rejected: bool,
    connected_at: Option<f64>,
    attempts: VecDeque<f64>,
    hold_s: f64,
}
impl ReconnectPolicy {
    pub fn new(t: Tunables, rng: Rng) -> Self {
        Self {
            tier: 0,
            rng,
            fails: 0,
            resume_rejected: false,
            connected_at: None,
            attempts: VecDeque::new(),
            hold_s: t.storm_hold_s,
            t,
        }
    }
    pub fn on_connect_attempt(&mut self, now: f64) {
        self.attempts.push_back(now);
    }
    pub fn on_connected(&mut self, now: f64) {
        self.connected_at = Some(now);
    }
    /// The connection has lasted: what ended it was not the setup.
    pub fn lived(&self, now: f64) -> bool {
        self.connected_at.is_some_and(|at| now - at >= self.t.lived_reset_s)
    }
    pub fn on_closed(&mut self, kind: FailureKind, now: f64) -> Decision {
        let lived = self.connected_at.take().is_some_and(|at| now - at >= self.t.lived_reset_s);
        if lived {
            // Only a connection that lasted clears the history.
            self.fails = 0;
            self.resume_rejected = false;
            self.hold_s = self.t.storm_hold_s;
        }
        let mut d = Decision::default();
        match kind {
            FailureKind::Auth => return Decision { needs_setup: true, ..d },
            FailureKind::Voluntary | FailureKind::ServerRefresh => {}
            FailureKind::ResumeRejected => {
                d.drop_handle = true;
                if std::mem::replace(&mut self.resume_rejected, true) {
                    d.delay_s = self.backoff();
                }
            }
            FailureKind::ConfigRejected => {
                // A stale resume handle is rejected with the same codes, so it never survives.
                d.drop_handle = true;
                d.delay_s = 4.0 * self.t.backoff_base_s;
                // Only a rejected setup costs a tier: plain 1008 closes on idle sessions must
                // not strip proactive audio for the whole process.
                if !lived {
                    self.tier = (self.tier + 1).min(MAX_TIER);
                }
            }
            FailureKind::Policy => {
                d.drop_handle = true;
                d.delay_s = self.t.policy_delay_s;
            }
            // The setup and the handle were fine.
            FailureKind::Quota => d.delay_s = self.t.policy_delay_s,
            FailureKind::Network | FailureKind::Unknown => d.delay_s = self.backoff(),
        }
        while self.attempts.front().is_some_and(|a| now - a >= self.t.storm_window_s) {
            self.attempts.pop_front();
        }
        if self.attempts.len() >= self.t.storm_connects {
            self.attempts.clear();
            d.delay_s = d.delay_s.max(self.hold_s);
            d.offline_hold = true;
            self.hold_s = (self.hold_s * 2.0).min(self.t.storm_hold_cap_s);
        }
        d
    }
    /// The user asked, so the next connect starts a clean window.
    pub fn retry_now(&mut self) {
        self.attempts.clear();
    }
    fn backoff(&mut self) -> f64 {
        let base = (self.t.backoff_base_s * 2f64.powi(self.fails.min(30))).min(self.t.backoff_cap_s);
        self.fails = self.fails.saturating_add(1);
        base * (1.0 + self.t.backoff_jitter * (2.0 * (self.rng)() - 1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::FailureKind as K;
    use super::*;

    #[test]
    fn classify_table() {
        let table: &[(&str, Option<u16>, K)] = &[
            ("", Some(1000), K::ServerRefresh),
            ("You exceeded your current quota, please check your plan", Some(1011), K::Quota),
            ("RESOURCE_EXHAUSTED", Some(1008), K::Quota),
            ("HTTP error: 429 Too Many Requests", None, K::Quota),
            ("going away", Some(1001), K::ServerRefresh),
            ("go_away", None, K::ServerRefresh),
            ("Invalid session handle", Some(1007), K::ResumeRejected),
            ("session resumption failed: NOT_FOUND", Some(1008), K::ResumeRejected),
            ("BidiGenerateContent session not found", Some(1008), K::ResumeRejected),
            ("unable to handle request", None, K::Unknown), // "handle" the verb
            ("Unknown name 'proactivity' at 'setup'", Some(1007), K::ConfigRejected),
            ("Request contains an invalid argument.", Some(1007), K::ConfigRejected),
            ("model does not support this", Some(1008), K::ConfigRejected),
            ("400 INVALID_ARGUMENT", Some(400), K::ConfigRejected),
            ("received 1007 (invalid frame payload data) Invalid JSON payload", None, K::ConfigRejected),
            ("policy violation", Some(1008), K::Policy),
            ("Internal error encountered.", Some(1011), K::Policy),
            ("received 1011 (internal error); then sent 1011", None, K::Policy),
            ("1008 None. policy violation", None, K::Policy),
            ("API key not valid. Please pass a valid API key.", Some(1007), K::Auth),
            ("API_KEY_INVALID", Some(1008), K::Auth),
            ("403 PERMISSION_DENIED", Some(403), K::Auth),
            ("Missing key inputs argument! Provide an api_key", None, K::Auth),
            ("nodename nor servname provided", None, K::Network),
            ("TLS handshake failure", None, K::Network),
            ("timed out", None, K::Network),
            ("timed out after 1000 ms", None, K::Network), // a number, not a close code
            ("queue of 1008 items overflowed", None, K::Unknown),
            ("Connection reset by peer", None, K::Network),
            ("no close frame received or sent", None, K::Network),
            ("abnormal closure", Some(1006), K::Network),
            ("", None, K::Unknown),
            ("boom", None, K::Unknown),
        ];
        for (reason, code, kind) in table {
            let closed = LinkClosed { code: *code, reason: (*reason).into() };
            assert_eq!(classify(Some(&closed), false), *kind, "{reason} {code:?}");
            assert_eq!(classify(Some(&closed), true), K::Voluntary);
        }
        assert_eq!(classify(None, false), K::ServerRefresh);
    }

    fn policy(t: Tunables, rng: f64) -> ReconnectPolicy {
        ReconnectPolicy::new(t, Box::new(move || rng))
    }
    /// The storm breaker out of the way, a jitter factor of exactly 1.
    fn roomy() -> ReconnectPolicy {
        policy(Tunables { storm_connects: 1_000_000, ..Default::default() }, 0.5)
    }
    /// One attempt at `now` that fails (lived None) or closes after `lived` seconds.
    fn fail(p: &mut ReconnectPolicy, kind: K, now: f64, lived: Option<f64>) -> Decision {
        p.on_connect_attempt(now);
        if lived.is_some() {
            p.on_connected(now);
        }
        p.on_closed(kind, now + lived.unwrap_or(0.0))
    }
    fn wait(delay_s: f64, drop_handle: bool) -> Decision {
        Decision { delay_s, drop_handle, ..Default::default() }
    }

    #[test]
    fn backoff_doubles_and_resets_only_after_a_connection_that_lived() {
        let mut p = roomy();
        let delays: Vec<f64> =
            (0..9).map(|i| fail(&mut p, K::Network, 1000.0 * i as f64, None).delay_s).collect();
        assert_eq!(delays, [0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 30.0, 30.0, 30.0]);
        assert_eq!(fail(&mut p, K::Unknown, 20_000.0, Some(0.1)).delay_s, 30.0);
        assert_eq!(fail(&mut p, K::Network, 21_000.0, Some(29.9)).delay_s, 30.0);
        assert_eq!(fail(&mut p, K::Network, 22_000.0, Some(30.0)).delay_s, 0.5);
        assert_eq!(fail(&mut p, K::Network, 23_000.0, None).delay_s, 1.0);
    }

    #[test]
    fn jitter_is_20_percent() {
        for (rng, want) in [(0.0, 0.4), (1.0, 0.6)] {
            let got = fail(&mut policy(Tunables::default(), rng), K::Network, 0.0, None).delay_s;
            assert!((got - want).abs() < 1e-9);
        }
    }

    #[test]
    fn decisions_per_kind() {
        let mut p = roomy();
        assert_eq!(fail(&mut p, K::Voluntary, 0.0, None), wait(0.0, false));
        assert_eq!(fail(&mut p, K::ServerRefresh, 1.0, None), wait(0.0, false));
        assert_eq!(fail(&mut p, K::Policy, 2.0, None), wait(60.0, true));
        let setup = Decision { needs_setup: true, ..Default::default() };
        assert_eq!(fail(&mut p, K::Auth, 3.0, None), setup);
        // free once, then backed off; a connection that lived restores the free retry
        assert_eq!(fail(&mut p, K::ResumeRejected, 4.0, None), wait(0.0, true));
        assert_eq!(fail(&mut p, K::ResumeRejected, 5.0, None), wait(0.5, true));
        assert_eq!(fail(&mut p, K::ResumeRejected, 6.0, Some(31.0)), wait(0.0, true));
    }

    #[test]
    fn the_tier_steps_down_and_stays() {
        let mut p = roomy();
        assert_eq!((fail(&mut p, K::ConfigRejected, 0.0, None), p.tier), (wait(2.0, true), 1));
        assert_eq!((fail(&mut p, K::ConfigRejected, 1.0, Some(5.0)), p.tier), (wait(2.0, true), 2));
        assert_eq!((fail(&mut p, K::ConfigRejected, 2.0, None), p.tier), (wait(2.0, true), 2));
        fail(&mut p, K::Network, 3.0, Some(100.0));
        assert_eq!(p.tier, 2);
        // a plain 1008 on an idle session that lived: the setup was fine
        let mut p = roomy();
        let kind = classify(Some(&LinkClosed { code: Some(1008), reason: String::new() }), false);
        for i in 0..3 {
            assert_eq!(fail(&mut p, kind, i as f64 * 100.0, Some(61.0)), wait(2.0, true));
        }
        assert_eq!(p.tier, 0);
    }

    #[test]
    fn storm_breaker() {
        let mut p = policy(Tunables::default(), 0.5);
        let first: Vec<Decision> =
            (0..6).map(|i| fail(&mut p, K::ServerRefresh, i as f64, Some(0.5))).collect();
        assert!(first[..5].iter().all(|d| !d.offline_hold));
        assert!(first[5].offline_hold && first[5].delay_s == 60.0);
        let (mut now, mut holds) = (100.0, vec![]);
        for _ in 0..4 {
            let mut last = Decision::default();
            for _ in 0..6 {
                last = fail(&mut p, K::ServerRefresh, now, None);
                now += 1.0;
            }
            assert!(last.offline_hold);
            holds.push(last.delay_s);
            now += last.delay_s;
        }
        assert_eq!(holds, [120.0, 240.0, 300.0, 300.0]);
        for i in 0..5 {
            fail(&mut p, K::Network, now + i as f64, None);
        }
        p.retry_now();
        assert!(!fail(&mut p, K::Network, now + 6.0, None).offline_hold);
        // a connection that lived resets the hold length
        fail(&mut p, K::Network, now + 100.0, Some(30.0));
        let again = (0..6).map(|i| fail(&mut p, K::ServerRefresh, now + 1000.0 + i as f64, None));
        assert_eq!(again.last().map(|d| d.delay_s), Some(60.0));
    }

    #[test]
    fn never_more_than_six_connects_a_minute() {
        let mut p = policy(Tunables::default(), 0.5);
        let (mut now, mut attempts) = (0.0, vec![]);
        while now < 1800.0 {
            attempts.push(now);
            now += fail(&mut p, K::ServerRefresh, now, Some(0.01)).delay_s + 0.01;
        }
        for a in &attempts {
            assert!(attempts.iter().filter(|b| **b >= *a && **b - a < 60.0).count() <= 6);
        }
        // spread out they are no storm
        let mut p = policy(Tunables::default(), 0.5);
        assert!((0..30).all(|i| !fail(&mut p, K::Network, i as f64 * 12.5, None).offline_hold));
    }
}
