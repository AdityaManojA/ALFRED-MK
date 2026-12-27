//! What is set up and what is not: the one answer for the guide, the Setup page and the line in the window.
use crate::config::Config;
use crate::guard::AreaFolder;
use crate::platform::{Grant, Perm};
use crate::{Core, Res, Value};

/// Config: the names of the steps the user passed by, as `Step::name` gives them.
const SKIPPED: &str = "setup_skipped";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Folders,
    Key,
    Allow(Perm),
}
impl Step {
    pub fn label(self) -> &'static str {
        match self {
            Step::Folders => "Your folders",
            Step::Key => "Your Gemini key",
            Step::Allow(which) => which.label(),
        }
    }
    fn name(self) -> String {
        match self {
            Step::Folders => "folders".into(),
            Step::Key => "key".into(),
            Step::Allow(which) => format!("{which:?}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    Done,
    /// Passed by in the guide, and still not done.
    Skipped,
    ToDo,
    /// Automation of an app that is closed: macOS does not say, so nobody is reminded of it.
    Unknown,
}
impl Progress {
    pub fn is_left(self) -> bool {
        matches!(self, Progress::Skipped | Progress::ToDo)
    }
}

pub type Steps = Vec<(Step, Progress)>;

/// Every step with its state. `grants` is the last answer of `Platform::permissions`. Looks on the disk, so
/// not for the UI thread.
pub fn steps(core: &Core, grants: &[(Perm, Grant)]) -> Steps {
    let skipped = core.config.get(SKIPPED);
    let passed = |step: Step| skipped.as_array().is_some_and(|all| all.contains(&step.name().into()));
    let state = |step: Step, done: bool| match done {
        true => (step, Progress::Done),
        false if passed(step) => (step, Progress::Skipped),
        false => (step, Progress::ToDo),
    };
    let mut all = vec![state(Step::Folders, folders_ready(core)), state(Step::Key, key_ready(core))];
    all.extend(grants.iter().map(|(which, grant)| match grant {
        Grant::Unknown => (Step::Allow(*which), Progress::Unknown),
        grant => state(Step::Allow(*which), *grant == Grant::Granted),
    }));
    all
}

pub fn left(steps: &[(Step, Progress)]) -> usize {
    steps.iter().filter(|s| s.1.is_left()).count()
}

/// The notes folder is there, and so is every area the user created or chose. An area nobody chose may be
/// missing: a folder that was there before need not have all four.
pub fn folders_ready(core: &Core) -> bool {
    let areas = core.guard.areas();
    !areas.is_empty() && areas.iter().all(|a| area_ready(core, a))
}
/// Nobody chose a folder for it, or the chosen one is there. `Guard::areas` shows the folder with the usual
/// name for one that is gone, so `found` does not tell.
pub fn area_ready(core: &Core, area: &AreaFolder) -> bool {
    let saved = core.config.str(area.area.setting());
    saved.is_empty() || core.guard.notes_folder(&saved).as_ref() == Some(&area.path)
}

/// There is a key. Whether Google takes it, only a call can tell.
pub fn key_ready(core: &Core) -> bool {
    !core.config.api_key().is_empty()
}

/// Notes that the user passed these by.
pub fn skip(config: &Config, steps: &[Step]) -> Res<()> {
    let mut all = config.get(SKIPPED).as_array().cloned().unwrap_or_default();
    for name in steps.iter().map(|s| Value::from(s.name())) {
        if !all.contains(&name) {
            all.push(name);
        }
    }
    config.set(SKIPPED, all.into())
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::guard::Area;
    use crate::testkit::TestBed;
    use Progress::*;

    fn states(bed: &TestBed, grants: &[(Perm, Grant)]) -> Vec<Progress> {
        steps(&bed.core, grants).into_iter().map(|s| s.1).collect()
    }
    /// A new notes folder and a key.
    fn ready() -> TestBed {
        let bed = TestBed::new();
        bed.core.config.update(bed.core.guard.create_notes(bed.core.paths.user_home()).unwrap()).unwrap();
        bed.core.config.set("gemini_api_key", "test-key".into()).unwrap();
        bed
    }

    #[test]
    fn nothing_and_everything() {
        let all = |g| Perm::ALL.map(|p| (p, g));
        let bed = TestBed::new();
        assert_eq!(states(&bed, &all(Grant::NotAsked)), [ToDo; 8]);
        assert_eq!(left(&steps(&bed.core, &all(Grant::NotAsked))), 8);
        assert!(!bed.core.config.exists(), "looking writes nothing");
        let bed = ready();
        assert_eq!(states(&bed, &all(Grant::Granted)), [Done; 8]);
        assert_eq!(states(&bed, &[]), [Done; 2], "a system without permissions");
    }

    #[test]
    fn a_missing_key_and_a_refused_permission() {
        let bed = ready();
        bed.core.config.set("gemini_api_key", " ".into()).unwrap();
        let grants = [
            (Perm::Screen, Grant::Denied),
            (Perm::Camera, Grant::NotWorking),
            (Perm::Microphone, Grant::Granted),
            (Perm::Browser, Grant::Unknown),
        ];
        assert_eq!(states(&bed, &grants), [Done, ToDo, ToDo, ToDo, Done, Unknown]);
        assert_eq!(left(&steps(&bed.core, &grants)), 3);
    }

    #[test]
    fn a_folder_that_is_gone() {
        let bed = ready();
        let areas = bed.core.guard.areas();
        std::fs::remove_dir(&areas[Area::Projects as usize].path).unwrap();
        assert_eq!(states(&bed, &[]), [ToDo, Done], "the user had made it");
        bed.core.config.set("notes_projects", "".into()).unwrap();
        assert_eq!(states(&bed, &[]), [Done, Done], "nobody asked for it");

        // another one is chosen, and the one with the usual name would stand in for it
        let root = areas[0].path.parent().unwrap();
        for name in ["projects", "Work"] {
            std::fs::create_dir(root.join(name)).unwrap();
        }
        let work = root.join("Work");
        bed.core.config.set("notes_projects", work.to_string_lossy().into()).unwrap();
        assert_eq!(states(&bed, &[]), [Done, Done]);
        std::fs::remove_dir(&work).unwrap();
        assert!(bed.core.guard.areas()[Area::Projects as usize].found);
        assert_eq!(states(&bed, &[]), [ToDo, Done]);
        std::fs::remove_dir_all(root).unwrap();
        assert_eq!(states(&bed, &[]), [ToDo, Done]);
    }

    #[test]
    fn a_skipped_step_is_left_until_it_is_done() {
        let bed = TestBed::new();
        let camera = [(Perm::Camera, Grant::Denied)];
        skip(&bed.core.config, &[Step::Folders]).unwrap();
        skip(&bed.core.config, &[Step::Folders, Step::Allow(Perm::Camera)]).unwrap();
        assert_eq!(states(&bed, &camera), [Skipped, ToDo, Skipped]);
        assert_eq!(left(&steps(&bed.core, &camera)), 3);
        assert_eq!(bed.core.config.get(SKIPPED), crate::json!(["folders", "Camera"]));
        assert_eq!(states(&bed, &[(Perm::Camera, Grant::Granted)])[2], Done);
    }
}
