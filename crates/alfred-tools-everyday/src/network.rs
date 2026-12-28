//! network_tools.
use std::net::UdpSocket;
use std::sync::LazyLock;

use alfred_core::net::Req;
use alfred_core::proc::Cmd;
use alfred_core::tool::{Args, Tool, ToolCtx, integer, string};
use alfred_core::{Registry, Res, bail, text};
use regex::Regex;

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "network_tools",
            "Network checks: this computer's local and public IP address, a download speed test, \
             or a ping to a host.",
            network_tools,
        )
        .param("action", string("get_ip | speed_test | ping | connections"))
        .param("host", string("Hostname or IP to ping (default: 8.8.8.8)."))
        .param("count", integer("Number of ping packets to send (default: 4)."))
        .required(&["action"])
        .timeout(45.0),
    );
}

const SPEED_BYTES: usize = 10_000_000;

/// No leading '-', so a host is never read as an option.
fn is_host(text: &str) -> bool {
    let tail = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '-');
    text.len() <= 253 && text.starts_with(|c: char| c.is_ascii_alphanumeric()) && text.chars().all(tail)
}

fn local_ip() -> String {
    // a UDP connect sends nothing; it only picks the route
    let ip = UdpSocket::bind("0.0.0.0:0").and_then(|s| s.connect("8.8.8.8:80").and_then(|()| s.local_addr()));
    ip.map_or_else(|_| "unavailable".into(), |a| a.ip().to_string())
}

fn public_ip(ctx: &ToolCtx) -> String {
    for url in ["https://api.ipify.org", "https://checkip.amazonaws.com"] {
        let Ok(body) = ctx.core.net.text(&Req::get(url).timeout(5.0)) else { continue };
        if is_host(body.trim()) {
            return body.trim().to_owned();
        }
    }
    "unavailable".into()
}

/// The number the first pattern that matches captures.
fn found(patterns: &[&Option<Regex>], out: &str) -> Option<f64> {
    patterns.iter().filter_map(|p| p.as_ref()).find_map(|p| p.captures(out)?.get(1)?.as_str().parse().ok())
}

fn ping(ctx: &ToolCtx, host: &str, count: i64) -> Res<String> {
    // the last "= 11ms": Windows says "Average" in its own language, and some, like Russian, also the unit;
    // that one counts only at the very end, where a failed ping has "= 4 (100% loss),"
    static AVG_WIN: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"(?s).*=\s*(\d+)\s*(?:ms|[^\s\d(),]+\s*$)").ok());
    static AVG: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"min/avg/max.*?=\s*[\d.]+/([\d.]+)/").ok());
    static LOSS: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"([\d.]+)%\s*(?:packet\s*)?loss").ok());
    if !is_host(host) {
        bail!("That is not a host name or address I can ping.");
    }
    let flag = if cfg!(windows) { "-n" } else { "-c" };
    let count = count.clamp(1, 10).to_string();
    let out = ctx.core.proc.run(&Cmd::new(["ping", flag, &count, host]).timeout(20.0));
    if out.code == 127 {
        bail!("The ping program is not installed here.");
    }
    let out = out.text();
    let Some(average) = found(&[&AVG, &AVG_WIN], &out) else {
        return Ok(format!("{host} did not answer the ping."));
    };
    let loss = found(&[&LOSS], &out).map_or_else(|| ".".into(), |l| format!(", {l}% packet loss."));
    Ok(format!("Ping to {host}: average {average} milliseconds{loss}"))
}

fn network_tools(a: &Args, ctx: &ToolCtx) -> Res<String> {
    let action = a.str("action").to_lowercase().replace([' ', '-'], "_");
    match action.as_str() {
        "get_ip" | "ip" | "my_ip" | "whats_my_ip" => {
            Ok(format!("Local IP: {}. Public IP: {}.", local_ip(), public_ip(ctx)))
        }
        "ping" => {
            let host = a.str("host");
            ping(ctx, if host.is_empty() { "8.8.8.8" } else { &host }, a.int("count", 4)?)
        }
        "speed_test" | "speedtest" | "speed" => {
            let started = ctx.core.clock.mono();
            let req = Req::get("https://speed.cloudflare.com/__down")
                .query("bytes", SPEED_BYTES)
                .timeout(20.0)
                .max_bytes(2 * SPEED_BYTES);
            let size = ctx.core.net.bytes(&req)?.len() as f64;
            let seconds = (ctx.core.clock.mono() - started).max(1e-3);
            if size == 0.0 {
                bail!("The speed test server sent nothing.");
            }
            Ok(format!(
                "Download speed is about {} megabits per second, timed on a {:.0} megabyte \
                 download. Upload speed is not measured.",
                text::commas(size * 8.0 / seconds / 1e6, 0),
                size / 1e6
            ))
        }
        "connections" | "active_connections" | "who_is_connected" => {
            Ok("Listing active network connections is not supported on this system.".into())
        }
        _ => bail!("Unknown action. Use get_ip, speed_test, ping or connections."),
    }
}

#[cfg(test)]
mod tests {
    use alfred_core::testkit::TestBed;
    use serde_json::{Value, json};

    const PING: &str = "PING example.com (93.184.216.34): 56 data bytes
--- example.com ping statistics ---
3 packets transmitted, 3 packets received, 0.0% packet loss
round-trip min/avg/max/stddev = 11.2/14.5/19.9/3.1 ms
";

    fn run(bed: &TestBed, args: Value) -> String {
        bed.call("network_tools", args)
    }

    #[test]
    fn ping_uses_a_fixed_argv() {
        let bed = TestBed::with(super::register);
        let flag = if cfg!(windows) { "-n" } else { "-c" };
        bed.proc.on(&["ping"], PING);
        let out = run(&bed, json!({"action": "ping", "host": "example.com", "count": 3}));
        assert_eq!(out, "Ping to example.com: average 14.5 milliseconds, 0% packet loss.");
        assert_eq!(bed.proc.argvs(), [["ping", flag, "3", "example.com"]]);
        bed.proc.on(&["ping"], "Minimum = 9ms, Maximum = 14ms, Average = 11ms\n(0% loss)");
        let out = run(&bed, json!({"action": "ping", "count": 5000}));
        assert_eq!(out, "Ping to 8.8.8.8: average 11 milliseconds, 0% packet loss.");
        assert_eq!(bed.proc.argvs()[1], ["ping", flag, "10", "8.8.8.8"]);
        let german = "Antwort von 8.8.8.8: Bytes=32 Zeit=9ms TTL=117\n    Minimum = 9ms, Maximum = 14ms, Mittelwert = 11ms\n";
        bed.proc.on(&["ping"], german);
        assert_eq!(run(&bed, json!({"action": "ping"})), "Ping to 8.8.8.8: average 11 milliseconds.");
        let russian = "(0% \u{fffd}\u{fffd})\r\n    \u{fffd} = 9 \u{fffd}\u{fffd}, \u{fffd} = 11 \u{fffd}\u{fffd}\u{fffd}\u{fffd}\r\n";
        bed.proc.on(&["ping"], russian);
        assert_eq!(run(&bed, json!({"action": "ping"})), "Ping to 8.8.8.8: average 11 milliseconds.");
        let linux = "64 bytes from 8.8.8.8: icmp_seq=1 ttl=117 time=105 ms\nrtt min/avg/max/mdev = 90.1/97.5/105.0/7.4 ms";
        bed.proc.on(&["ping"], linux);
        assert_eq!(run(&bed, json!({"action": "ping"})), "Ping to 8.8.8.8: average 97.5 milliseconds.");
    }

    #[test]
    fn hostile_hosts_never_reach_a_process() {
        let bed = TestBed::with(super::register);
        let long = "x".repeat(300);
        for host in [
            "example.com; rm -rf ~",
            "$(reboot)",
            "-f",
            "--flood",
            "a b",
            "a|b",
            "`id`",
            "host&",
            "a\nb",
            "a\0b",
            "héllo.com",
            "../etc",
            &long,
        ] {
            let out = run(&bed, json!({"action": "ping", "host": host}));
            assert_eq!(out, "That is not a host name or address I can ping.", "{host}");
        }
        assert!(bed.proc.argvs().is_empty());
    }

    #[test]
    fn ping_failures_are_sentences() {
        let bed = TestBed::with(super::register);
        bed.proc.on_result(&["ping"], 2, "3 packets transmitted, 0 packets received, 100.0% packet loss", "");
        let out = run(&bed, json!({"action": "ping", "host": "10.0.0.9"}));
        assert_eq!(out, "10.0.0.9 did not answer the ping.");
        let lost = "Request timed out.\r\n\r\nPing statistics for 10.0.0.9:\r\n    Packets: Sent = 4, Received = 0, Lost = 4 (100% loss),\r\n";
        bed.proc.on_result(&["ping"], 1, lost, "");
        assert_eq!(
            run(&bed, json!({"action": "ping", "host": "10.0.0.9"})),
            "10.0.0.9 did not answer the ping."
        );
        bed.proc.on_result(&["ping"], 127, "", "not found");
        assert_eq!(run(&bed, json!({"action": "ping"})), "The ping program is not installed here.");
    }

    #[test]
    fn public_ip_and_fallback() {
        let bed = TestBed::with(super::register);
        bed.net.on_error("api.ipify.org", "I could not reach api.ipify.org.");
        bed.net.on_text("checkip.amazonaws.com", "203.0.113.7\n");
        let out = run(&bed, json!({"action": "whats my ip"}));
        assert!(out.starts_with("Local IP: ") && out.ends_with(". Public IP: 203.0.113.7."), "{out}");
        bed.net.on_text("checkip.amazonaws.com", "<html>captive portal</html>");
        assert!(run(&bed, json!({"action": "get_ip"})).ends_with("Public IP: unavailable."));
    }

    #[test]
    fn speed_test_is_a_timed_download() {
        let bed = TestBed::with(super::register);
        bed.net.on_bytes("speed.cloudflare.com/__down", 200, &vec![b'x'; 10_000_000]);
        // the fake answers at once, so the time is the 1 ms floor
        assert_eq!(
            run(&bed, json!({"action": "speed_test"})),
            "Download speed is about 80,000 megabits per second, timed on a 10 megabyte download. \
             Upload speed is not measured."
        );
        assert_eq!(bed.net.sent.lock()[0].query, [("bytes".to_owned(), "10000000".to_owned())]);
        bed.net.on_error("speed.cloudflare.com", "I could not reach speed.cloudflare.com.");
        assert_eq!(run(&bed, json!({"action": "speedtest"})), "I could not reach speed.cloudflare.com.");
    }

    #[test]
    fn connections_and_unknown_action() {
        let bed = TestBed::with(super::register);
        assert!(run(&bed, json!({"action": "connections"})).contains("not supported"));
        assert!(run(&bed, json!({"action": "traceroute"})).starts_with("Unknown action."));
        assert!(bed.proc.argvs().is_empty() && bed.net.sent.lock().is_empty());
    }
}
