//! sentry_focus, focus_protocol.

use std::sync::Arc;

use alfred_core::tool::{Scheduling, boolean, integer, string};
use alfred_core::{Args, Registry, Res, Tool, ToolCtx};

use crate::focus::FocusSessions;
use crate::tools_watch::action;

fn sessions(ctx: &ToolCtx) -> Res<Arc<FocusSessions>> {
    ctx.services.focus.need()?;
    ctx.services.ext::<FocusSessions>()
}

fn sentry_focus(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let act = action(
        args,
        &[
            ("start", &["begin", "focus"]),
            (
                "lock_tab",
                &[
                    "lock_on_this_tab",
                    "lock_this_tab",
                    "this_is_the_tab",
                    "stay_on_this_tab",
                    "keep_me_in_this_tab",
                    "lock_current",
                    "lock_surface",
                ],
            ),
            ("pause", &["freeze"]),
            ("resume", &["unpause"]),
            ("extend", &["add_time", "more_time"]),
            ("stop", &["abort", "cancel", "end"]),
            ("snooze", &["silence"]),
            ("excuse", &["research", "forgive"]),
            ("cadence", &["nag_interval", "interval"]),
            ("drill_sergeant", &["harsh", "be_harsh", "tough"]),
            ("gentle", &["standard", "normal", "polite"]),
            ("status", &["check", "remaining"]),
        ],
    )?;
    let focus = sessions(ctx)?;
    Ok(match act {
        "start" => {
            focus.begin(args.int("duration_minutes", 25)?, &args.str("intent"), args.bool("lock_tab", false))
        }
        "lock_tab" => focus.lock_here(),
        "pause" => focus.pause(),
        "resume" => focus.resume(),
        "extend" => focus.extend(args.int("minutes", 10)?),
        "stop" => focus.end(),
        "snooze" => focus.snooze(args.num("seconds", 0.0)?),
        "excuse" => focus.excuse(&args.str("reason")),
        "cadence" => focus.set_nag(args.num("seconds", 0.0)?),
        "drill_sergeant" | "gentle" => focus.set_tone(act == "drill_sergeant"),
        _ => focus.describe(),
    })
}

fn focus_protocol(args: &Args, ctx: &ToolCtx) -> Res<String> {
    let act = action(
        args,
        &[("start", &["begin"]), ("status", &["check", "remaining"]), ("stop", &["end", "cancel"])],
    )?;
    let focus = sessions(ctx)?;
    Ok(match act {
        "start" => focus.begin(args.int("duration_minutes", 25)?, &args.str("task"), false),
        "stop" => focus.end(),
        _ => focus.describe(),
    })
}

pub(crate) fn register(reg: &mut Registry) {
    reg.add(
        Tool::new(
            "sentry_focus",
            "Focus sessions that nudge the user when they leave the app or tab they locked on: \
             'focus for 25', 'thirty minutes on this', 'lock on this tab', 'keep me in this tab', \
             'this is the tab', 'stay on this tab', 'pause focus', 'resume focus', 'give me ten \
             more', 'snooze', 'excuse', 'be harsh today', 'stop focus'.",
            sentry_focus,
        )
        .param(
            "action",
            string(
                "start | lock_tab | pause | resume | extend | stop | snooze | excuse | cadence | \
                 drill_sergeant | gentle | status",
            ),
        )
        .param("duration_minutes", integer("Session length in minutes. Default 25."))
        .param("intent", string("What the session is for, if the user said."))
        .param("minutes", integer("Minutes to add for extend. Default 10."))
        .param("seconds", integer("Seconds for snooze (default 300) or for cadence, the gap between nudges."))
        .param("reason", string("Why this excursion is excused, e.g. 'research'."))
        .param("lock_app", boolean("True to lock on the frontmost application."))
        .param("lock_tab", boolean("True to lock on the current browser tab."))
        .required(&["action"]),
    );
    reg.add(
        Tool::new(
            "focus_protocol",
            "Plain focus or Pomodoro block, the same session sentry_focus controls: 'start focus \
             mode', 'start a 25-minute focus session', 'deep work mode', 'how much time is left in \
             my focus session', 'end focus mode'.",
            focus_protocol,
        )
        .param("action", string("start | status | stop"))
        .param("duration_minutes", integer("Length in minutes. Default 25."))
        .param("task", string("What the session is for, e.g. 'Writing API docs'."))
        .required(&["action"])
        .declare_behavior()
        .scheduling(Scheduling::WhenIdle),
    );
}
