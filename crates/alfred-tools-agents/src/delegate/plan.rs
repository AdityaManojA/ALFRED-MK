//! The plan of a divided task: what is asked of the model, and what of its answer is taken.
use alfred_core::Value;
use alfred_core::tool::plain;

const PARENTS: std::ops::RangeInclusive<usize> = 1..=6;
const CHILDREN: std::ops::RangeInclusive<usize> = 1..=4;
/// The most characters of a goal or a check.
const LONG: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Research,
    Browser,
    App,
    Files,
    Think,
}
impl Kind {
    fn of(name: &str) -> Option<Self> {
        Some(match name {
            "research" => Self::Research,
            "browser" => Self::Browser,
            "app" => Self::App,
            "files" => Self::Files,
            "think" => Self::Think,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Child {
    pub goal: String,
    pub done_when: String,
    pub kind: Kind,
    /// Of an app child: the app.
    pub app: String,
    /// Of a browser child, as in browser_task.
    pub tab: String,
    pub start_url: String,
    /// Of a files child: it changes nothing.
    pub read_only: bool,
}
impl Child {
    /// There is one screen, and what changes files has them to itself: no two of these at a time.
    pub fn alone(&self) -> bool {
        match self.kind {
            Kind::Browser | Kind::App => true,
            Kind::Files => !self.read_only,
            Kind::Research | Kind::Think => false,
        }
    }
}
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Parent {
    pub goal: String,
    pub done_when: String,
    pub children: Vec<Child>,
}

/// The plan in `answer`, or what is wrong with it, for the model.
pub(crate) fn read(answer: &Value) -> Result<Vec<Parent>, String> {
    let list = |v: &Value, what: &str, of: &std::ops::RangeInclusive<usize>| {
        let all = v.as_array().cloned().unwrap_or_default();
        match of.contains(&all.len()) {
            true => Ok(all),
            false => Err(format!("{what} has {} entries, not {} to {}", all.len(), of.start(), of.end())),
        }
    };
    let text = |v: &Value, key: &str, at: &str| {
        let said = plain(&v[key]);
        match said.chars().count() {
            0 => Err(format!("{at} has no {key}")),
            n if n > LONG => Err(format!("the {key} of {at} is too long")),
            _ => Ok(said),
        }
    };
    let title = |goal: String| goal.trim_end_matches('.').to_owned(); // more follows it wherever it is shown
    let mut plan = vec![];
    for (p, parent) in list(&answer["parents"], "parents", &PARENTS)?.iter().enumerate() {
        let at = format!("parent {}", p + 1);
        let mut children = vec![];
        for (c, child) in
            list(&parent["children"], &format!("children of {at}"), &CHILDREN)?.iter().enumerate()
        {
            let at = format!("child {} of {at}", c + 1);
            let worker = text(child, "worker", &at)?.to_lowercase();
            let kind = Kind::of(&worker).ok_or_else(|| format!("{at} has an unknown worker '{worker}'"))?;
            children.push(Child {
                goal: title(text(child, "goal", &at)?),
                done_when: text(child, "done_when", &at)?,
                kind,
                app: if kind == Kind::App { text(child, "app", &at)? } else { String::new() },
                tab: plain(&child["tab"]),
                start_url: plain(&child["start_url"]),
                read_only: child["read_only"] == true,
            });
        }
        plan.push(Parent {
            goal: title(text(parent, "goal", &at)?),
            done_when: text(parent, "done_when", &at)?,
            children,
        });
    }
    Ok(plan)
}

/// `look_only`: the user has that switch on. `no_apps`: nothing here can work in a browser or an app.
pub(crate) fn prompt(goal: &str, today: &str, look_only: bool, no_apps: bool) -> String {
    let mut limit = String::new();
    if look_only {
        limit += "\nThe user has \"Look only\" on: use no browser and no app worker, and change no files.";
    }
    if no_apps {
        limit += "\nThis computer has no browser and no app worker: use only research, files and think.";
    }
    format!(
        r#"Divide a task of the user into parts for helpers. Reply with ONE JSON object:
{{"parents":[{{"goal":"...","done_when":"...","children":[{{"goal":"...","done_when":"...","worker":"research"}}]}}]}}

The task, in the user's words: {goal}
Today is {today}.

parents: 1 to 6 goals; one is enough when no child needs the result of another. They are worked on strictly in
this order, and one begins only when the one before it is met. The last one gives the user what they asked for.
children: 1 to 4 tasks that together meet the goal of their parent. The children of one parent may run at the
same time and do not see each other's results; every child sees the results of all earlier parents. So
whatever needs a result goes into a later parent.
goal: one short sentence that a helper understands without the rest, with the names and numbers of the task.
done_when: a check that can be made on the result, such as "three prices with their shops are listed".
worker, the kind of helper a child needs:
  "research"  searches the web and reads public pages; it never signs in or fills a form
  "browser"   works in the user's own signed-in browser. "tab":"current" when the page is already open, or
              "start_url" when the page to begin on is certain
  "app"       works in a Mac app; "app" names it, e.g. "Notes"
  "files"     finds, reads, writes and moves the user's files. "read_only":true when it only looks
  "think"     only the model: compares, decides, writes text from the earlier results

Use as few parts as the task needs, and research or think rather than browser or app where they do. Add
nothing that was not asked for: no sending, buying, posting or deleting unless the task says so.{limit}"#
    )
}

/// For the shell and the log.
pub(crate) fn text(plan: &[Parent]) -> String {
    let mut out = String::new();
    for (p, parent) in plan.iter().enumerate() {
        out += &format!("{}. {} (done when: {})\n", p + 1, parent.goal, parent.done_when);
        for c in &parent.children {
            let alone = if c.alone() { ", alone" } else { "" };
            let app = if c.app.is_empty() { String::new() } else { format!(" {}", c.app) };
            out += &format!("   - [{:?}{app}{alone}] {} (done when: {})\n", c.kind, c.goal, c.done_when);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alfred_core::json;

    #[test]
    fn a_plan_is_taken_whole_or_not_at_all() {
        let child = json!({"goal": "g", "done_when": "d", "worker": "Research"});
        let with = |change: &dyn Fn(&mut Value)| {
            let parent = json!({"goal": "p", "done_when": "d", "children": [child]});
            let mut plan = json!({"parents": [parent, parent]});
            change(&mut plan);
            read(&plan).map(|p| p.len())
        };
        assert_eq!(with(&|_| {}), Ok(2));
        let worker = "/parents/1/children/0/worker";
        let cases: [(&dyn Fn(&mut Value), &str); 6] = [
            (&|p| p["parents"] = json!("no"), "parents has 0 entries, not 1 to 6"),
            (&|p| p["parents"][0]["goal"] = json!(" "), "parent 1 has no goal"),
            (
                &|p| p["parents"][0]["children"] = json!([1, 2, 3, 4, 5]),
                "children of parent 1 has 5 entries, not 1 to 4",
            ),
            (
                &|p| *p.pointer_mut(worker).unwrap() = json!("delegate_task"),
                "child 1 of parent 2 has an unknown worker 'delegate_task'",
            ),
            (&|p| *p.pointer_mut(worker).unwrap() = json!("app"), "child 1 of parent 2 has no app"),
            (
                &|p| p["parents"][1]["done_when"] = json!("x".repeat(401)),
                "the done_when of parent 2 is too long",
            ),
        ];
        for (change, want) in cases {
            assert_eq!(with(change), Err(want.into()));
        }
    }
}
