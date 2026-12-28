//! random_pick, make_password.
use std::sync::{Arc, OnceLock};

use alfred_core::time::TimerSlot;
use alfred_core::tool::{Args, Tool, ToolCtx, boolean, integer, string, strings};
use alfred_core::{Registry, Res, bail};
use rand::seq::{IndexedRandom, SliceRandom};
use rand::{Rng, TryRngCore, rngs::OsRng};

pub fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "random_pick",
            "Real chance, never make a result up: 'flip a coin', 'roll two dice', 'pick one of \
             these', 'who goes first', 'split us into two teams'.",
            |a: &Args, _: &ToolCtx| random_pick(a, &mut OsRng.unwrap_err()),
        )
        .param("kind", string("coin | dice | number | choose | order | teams"))
        .param("options", strings("choose, order, teams: the names or options."))
        .param("count", integer("How many coins, dice, picks or teams. Default 1."))
        .param("low", integer("number: the lowest. Default 1."))
        .param("high", integer("number: the highest (default 100). dice: the sides (default 6)."))
        .required(&["kind"]),
    );
    // one timer: a newer password replaces the pending clear
    let timer: Arc<OnceLock<TimerSlot>> = Arc::default();
    reg.add(
        Tool::new(
            "make_password",
            "Makes a strong random password and puts it on the clipboard without showing it. \
             Never invent one yourself.",
            move |a: &Args, ctx: &ToolCtx| make_password(a, ctx, &timer),
        )
        .param("length", integer("12 to 32. Default 20."))
        .param("symbols", boolean("False if the site does not allow symbols.")),
    );
}

fn random_pick(a: &Args, rng: &mut impl Rng) -> Res<String> {
    let kind = a.str("kind").to_lowercase();
    if !["coin", "dice", "number", "choose", "order", "teams"].contains(&kind.as_str()) {
        bail!("Unknown kind. Use coin, dice, number, choose, order or teams.");
    }
    let mut options = a.list("options");
    let count = a.int("count", if kind == "teams" { 2 } else { 1 })?;
    let (mut low, mut high) = (a.int("low", 1)?, a.int("high", if kind == "dice" { 6 } else { 100 })?);
    let count = match usize::try_from(count) {
        Ok(n @ 1..=100) => n,
        _ => bail!("Between 1 and 100 at a time."),
    };
    if kind == "coin" {
        let flips: Vec<_> =
            (0..count).map(|_| if rng.random_bool(0.5) { "heads" } else { "tails" }).collect();
        return Ok(flips.join(", ") + ".");
    }
    if kind == "dice" || kind == "number" {
        if kind == "dice" {
            low = 1;
        }
        (low, high) = (low.min(high), low.max(high));
        let rolls: Vec<i64> = (0..count).map(|_| rng.random_range(low..=high)).collect();
        let said = rolls.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
        if kind == "dice" && count > 1 {
            let total: i128 = rolls.iter().map(|&r| i128::from(r)).sum();
            return Ok(format!("{said}. Total {total}."));
        }
        return Ok(said + ".");
    }
    if options.len() < 2 {
        bail!("Between which options?");
    }
    if kind == "choose" && count == 1 {
        return Ok(options.choose(rng).cloned().unwrap_or_default() + ".");
    }
    options.shuffle(rng);
    if kind == "order" {
        return Ok(options.join(", ") + ".");
    }
    if count > options.len() {
        bail!("There are only {} to pick from.", options.len());
    }
    if kind == "teams" {
        let teams: Vec<String> = (0..count)
            .map(|i| {
                let members: Vec<&str> = options.iter().skip(i).step_by(count).map(String::as_str).collect();
                format!("Team {}: {}", i + 1, members.join(", "))
            })
            .collect();
        return Ok(teams.join("\n"));
    }
    Ok(options[..count].join(", ") + ".")
}

const CLEAR_AFTER_S: u32 = 90;
const SYMBOLS: &str = "!#$%&*+-=?@_";

fn new_password(length: usize, symbols: bool) -> String {
    let mut groups = vec!["abcdefghijklmnopqrstuvwxyz", "ABCDEFGHIJKLMNOPQRSTUVWXYZ", "0123456789"];
    if symbols {
        groups.push(SYMBOLS);
    }
    let letters: Vec<char> = groups.concat().chars().collect();
    let mut rng = OsRng.unwrap_err();
    loop {
        let pw: String = (0..length).filter_map(|_| letters.choose(&mut rng)).collect();
        if groups.iter().all(|g| pw.contains(|c| g.contains(c))) {
            return pw;
        }
    }
}

fn make_password(a: &Args, ctx: &ToolCtx, timer: &OnceLock<TimerSlot>) -> Res<String> {
    let length = a.int("length", 20)?.clamp(12, 32) as usize;
    let pw = new_password(length, a.bool("symbols", true));
    // the backend's own error text could quote what was being copied
    let linux = ctx.platform.name() == "linux";
    let unlisted = match ctx.platform.clipboard_set_secret(&pw) {
        Ok(unlisted) => unlisted,
        Err(_) if linux => {
            bail!("I could not reach the clipboard. Installing the package wl-clipboard may help.")
        }
        Err(_) => bail!("I could not reach the clipboard."),
    };
    let (core, platform) = (ctx.core.clone(), ctx.platform.clone());
    timer.get_or_init(|| TimerSlot::new(ctx.core.timers.clone())).arm(f64::from(CLEAR_AFTER_S), move || {
        core.workers.spawn(
            "clear-clipboard",
            Box::new(move || {
                // only if it still holds the password: never wipe a later copy
                let _ = platform.clipboard_clear(&pw);
            }),
        );
    });
    Ok(format!(
        "A new password of {length} characters is on the clipboard. I have not kept it: paste it \
         and save it in the password manager now. The clipboard is cleared in {CLEAR_AFTER_S} \
         seconds.{}",
        if linux && !unlisted {
            " The desktop's clipboard history may keep a copy: delete it there."
        } else {
            ""
        }
    ))
}

#[cfg(test)]
mod tests {
    use alfred_core::AlfredError;
    use alfred_core::testkit::TestBed;
    use serde_json::{Value, json};

    fn pick(args: Value) -> String {
        TestBed::with(super::register).call("random_pick", args)
    }

    #[test]
    fn every_kind() {
        let out = pick(json!({"kind": "coin", "count": 100}));
        let flips: Vec<_> = out.trim_end_matches('.').split(", ").collect();
        let heads = flips.iter().filter(|f| **f == "heads").count();
        assert!(flips.len() == 100 && heads > 20 && heads < 80);
        assert!(flips.iter().all(|f| *f == "heads" || *f == "tails"));
        let dice = pick(json!({"kind": "dice", "count": 100}));
        let (rolls, total) = dice.split_once(". Total ").unwrap();
        let rolls: Vec<u32> = rolls.split(", ").map(|r| r.parse().unwrap()).collect();
        assert!(rolls.iter().all(|r| (1..=6).contains(r)));
        assert_eq!(total, format!("{}.", rolls.iter().sum::<u32>()));
        let numbers = pick(json!({"kind": "number", "low": 0, "high": 1, "count": 50}));
        assert!(numbers.trim_end_matches('.').split(", ").all(|n| n == "0" || n == "1"));
        assert!(numbers.contains('0'));
        assert_eq!(pick(json!({"kind": "number", "low": 9, "high": 9})), "9.");
        let names = ["Ann", "Bo", "Cy", "Di"];
        let one = pick(json!({"kind": "choose", "options": names}));
        assert!(names.contains(&one.trim_end_matches('.')));
        let order = pick(json!({"kind": "order", "options": "Ann, Bo, Cy, Di"}));
        let mut order: Vec<_> = order.trim_end_matches('.').split(", ").collect();
        order.sort_unstable();
        assert_eq!(order, names);
        let teams = pick(json!({"kind": "teams", "options": names}));
        let lines: Vec<_> = teams.lines().map(|l| l.split_once(": ").unwrap()).collect();
        assert_eq!(lines.iter().map(|l| l.0).collect::<Vec<_>>(), ["Team 1", "Team 2"]);
        let mut all: Vec<_> = lines.iter().flat_map(|l| l.1.split(", ")).collect();
        all.sort_unstable();
        assert_eq!(all, names);
    }

    #[test]
    fn guards() {
        assert_eq!(pick(json!({"kind": "choose", "options": ["one"]})), "Between which options?");
        assert_eq!(
            pick(json!({"kind": "choose", "options": ["a", "b"], "count": 3})),
            "There are only 2 to pick from."
        );
        for count in [500, 0, -1] {
            assert_eq!(pick(json!({"kind": "coin", "count": count})), "Between 1 and 100 at a time.");
        }
        assert!(pick(json!({"kind": "tarot"})).starts_with("Unknown kind"));
    }

    #[test]
    fn password_goes_only_to_the_clipboard_and_is_cleared() {
        let bed = TestBed::with(super::register);
        let out = bed.call("make_password", json!({"length": 16}));
        let pw = bed.platform.clipboard.lock().clone();
        assert!(pw.chars().count() == 16 && out.contains("16 characters") && !out.contains(&pw));
        for has in [
            |c: char| c.is_ascii_lowercase(),
            |c: char| c.is_ascii_uppercase(),
            |c: char| c.is_ascii_digit(),
            |c: char| super::SYMBOLS.contains(c),
        ] {
            assert!(pw.chars().any(has));
        }
        assert!(!format!("{:?}{:?}", bed.events.lock(), bed.platform.called()).contains(&pw));
        bed.time.advance(89.0);
        assert_eq!(*bed.platform.clipboard.lock(), pw);
        bed.time.advance(1.0);
        assert_eq!(*bed.platform.clipboard.lock(), "");
    }

    #[test]
    fn password_options_one_timer_and_a_later_copy_stays() {
        let bed = TestBed::with(super::register);
        bed.call("make_password", json!({"length": 99, "symbols": false}));
        let first = bed.platform.clipboard.lock().clone();
        assert!(first.len() == 32 && first.chars().all(|c| c.is_ascii_alphanumeric()));
        bed.call("make_password", json!({"length": 3}));
        assert_eq!(bed.platform.clipboard.lock().len(), 12);
        assert_eq!(bed.time.armed(), 1);
        *bed.platform.clipboard.lock() = "something the user copied later".into();
        bed.time.advance(90.0);
        assert_eq!(*bed.platform.clipboard.lock(), "something the user copied later");
    }

    #[test]
    fn linux_hears_about_the_history_and_what_to_install() {
        struct Linux(Option<bool>);
        impl alfred_core::platform::Platform for Linux {
            fn name(&self) -> &'static str {
                "linux"
            }
            fn clipboard_set_secret(&self, _: &str) -> alfred_core::Res<bool> {
                self.0.ok_or_else(AlfredError::unsupported)
            }
        }
        for (unlisted, want) in
            [(Some(false), "history may keep a copy"), (Some(true), "90 seconds."), (None, "wl-clipboard")]
        {
            let bed = TestBed::with(super::register);
            let mut ctx = bed.ctx();
            ctx.platform = std::sync::Arc::new(Linux(unlisted));
            let said = bed.registry.call("make_password", json!({}), &ctx, 4_000).text;
            assert!(said.contains(want) && said.contains("history") == (unlisted == Some(false)), "{said}");
        }
    }

    #[test]
    fn clipboard_failure_is_a_sentence() {
        let bed = TestBed::with(super::register);
        *bed.platform.fail.lock() = Some(AlfredError::user("cannot copy hunter2"));
        assert_eq!(bed.call("make_password", json!({})), "I could not reach the clipboard.");
        assert_eq!(bed.time.armed(), 0);
    }
}
