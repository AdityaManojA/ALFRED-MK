//! The four areas inside the notes folder, and what each is for.
use serde_json::{Map, Value};

use super::*;

/// The folder Alfred makes for who has none.
pub const NEW_NOTES: &str = "Alfred Notes";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Area {
    Raw,
    Context,
    Research,
    Projects,
}
impl Area {
    pub const ALL: [Area; 4] = [Area::Raw, Area::Context, Area::Research, Area::Projects];
    /// The folder's usual name, and its name in "notes/<name>".
    pub fn name(self) -> &'static str {
        match self {
            Area::Raw => "raw",
            Area::Context => "context",
            Area::Research => "research",
            Area::Projects => "projects",
        }
    }
    /// Holds the path of a folder with another name; empty is the usual one.
    pub fn setting(self) -> &'static str {
        match self {
            Area::Raw => "notes_raw",
            Area::Context => "notes_context",
            Area::Research => "notes_research",
            Area::Projects => "notes_projects",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AreaFolder {
    pub area: Area,
    pub path: PathBuf,
    pub found: bool,
    /// Only the research area, and only once the user created or chose it.
    pub writable: bool,
}
impl AreaFolder {
    /// What the voice model is told about it.
    pub fn purpose(&self) -> &'static str {
        match self.area {
            Area::Raw => "things the user dropped in, read only",
            Area::Context => "facts about the user's work, read only",
            Area::Research if self.writable => "your research results, the only part you may write in",
            Area::Research => "the user's own research, read only",
            Area::Projects => "one folder for each project, read only",
        }
    }
}

impl Guard {
    /// Where each area is; empty without a notes folder. A chosen folder that is gone, or is not inside
    /// the notes (any more), counts as not chosen; but a chosen research folder that is gone stays missing,
    /// because no other folder may become writable without a click.
    pub fn areas(&self) -> Vec<AreaFolder> {
        let config = self.settings();
        let Some(notes) = self.notes_folder(&config.str("notes_folder")) else { return vec![] };
        let folder = |area: Area| {
            let usual = notes.join(area.name());
            let saved = config.str(area.setting());
            let chosen = self.inside_notes(&notes, Path::new(&saved));
            if area == Area::Research && !saved.is_empty() {
                let (found, gone) = (chosen.is_some(), real(Path::new(&saved)));
                let gone = Some(gone).filter(|p| inside(p, &notes) && !same(p, &notes));
                return AreaFolder { area, found, writable: found, path: chosen.or(gone).unwrap_or(usual) };
            }
            let found = chosen.or_else(|| self.inside_notes(&notes, &usual));
            AreaFolder { area, found: found.is_some(), writable: false, path: found.unwrap_or(usual) }
        };
        let mut all = Area::ALL.map(folder);
        let research = all[2].path.clone();
        all[2].writable &= all.iter().all(|a| a.area == Area::Research || !overlap(&a.path, &research));
        all.into()
    }
    /// `picked` when it may be this area: a folder inside the notes that shares nothing with the other
    /// three. The one Alfred writes in must never hold what he may only read.
    pub fn check_area(&self, area: Area, picked: &Path) -> Res<PathBuf> {
        let fits = self.notes().and_then(|notes| self.inside_notes(&notes, picked));
        let apart = |p: &PathBuf| self.areas().iter().all(|a| a.area == area || !overlap(&a.path, p));
        let Some(path) = fits.filter(apart) else {
            bail!("Choose a folder inside your notes folder, apart from the other three.");
        };
        Ok(path)
    }
    /// Makes the folder that areas() shows for it. Only for a click of the user: it writes among the notes.
    /// It is the user's choice once it is saved in the setting.
    pub fn create_area(&self, area: Area) -> Res<PathBuf> {
        let Some(AreaFolder { path, .. }) = self.areas().into_iter().find(|a| a.area == area) else {
            bail!("Choose a notes folder first.")
        };
        std::fs::create_dir_all(&path)?;
        self.check_area(area, &path)
    }
    /// Makes a new notes folder with its four areas in `place`, and gives the settings that choose them. Only
    /// for a click of the user. A folder that is there already is left alone.
    pub fn create_notes(&self, place: &Path) -> Res<Map<String, Value>> {
        let root = self.check_write(&place.join(NEW_NOTES).to_string_lossy())?;
        if root.symlink_metadata().is_ok() {
            bail!("There is a folder {NEW_NOTES} already. Choose it with Use an existing folder.");
        }
        let mut chosen = Map::new();
        for area in Area::ALL {
            let path = root.join(area.name());
            std::fs::create_dir_all(&path)?;
            chosen.insert(area.setting().into(), path.to_string_lossy().into());
        }
        chosen.insert("notes_folder".into(), root.to_string_lossy().into());
        Ok(chosen)
    }
    /// The settings that make `picked` the notes folder. An area chosen in another folder is forgotten, so
    /// that the ones in here are found.
    pub fn choose_notes(&self, picked: &Path) -> Res<Map<String, Value>> {
        let Some(root) = self.notes_folder(&picked.to_string_lossy()) else {
            bail!("Alfred cannot use that folder for notes. Choose one inside Documents, for example.");
        };
        let (config, mut chosen) = (self.settings(), Map::new());
        for key in Area::ALL.map(Area::setting) {
            let saved = config.str(key);
            if !saved.is_empty() && !inside(&real(Path::new(&saved)), &root) {
                chosen.insert(key.into(), "".into());
            }
        }
        chosen.insert("notes_folder".into(), root.to_string_lossy().into());
        Ok(chosen)
    }
    /// The one part of the notes that may be written in. None until the user created or chose it, and while
    /// the folder is not there.
    pub fn research_folder(&self) -> Option<PathBuf> {
        self.areas().into_iter().find(|a| a.writable).map(|a| a.path)
    }
    /// Keeps a finished piece of research as "<date> <title>.md". None while there is no research area.
    pub fn save_research(&self, title: &str, text: &str, day: chrono::NaiveDate) -> Option<Res<PathBuf>> {
        let folder = self.research_folder()?;
        let plain: String =
            title.chars().map(|c| if c.is_alphanumeric() || " -_".contains(c) { c } else { ' ' }).collect();
        let short: String = crate::text::squeeze(&plain).chars().take(60).collect();
        let name = format!("{day} {}", short.trim());
        let free = |n: usize| {
            let tail = if n == 1 { String::new() } else { format!(" {n}") };
            Some(folder.join(format!("{}{tail}.md", name.trim()))).filter(|p| p.symlink_metadata().is_err())
        };
        let Some(path) = (1..100).find_map(free) else {
            return Some(Err(crate::user!("There are too many results with that name.")));
        };
        let saved = self.check_write(&path.to_string_lossy()).and_then(|path| {
            crate::store::atomic_write(&path, format!("# {}\n\n{}\n", title.trim(), text.trim()).as_bytes())?;
            Ok(path)
        });
        Some(saved)
    }

    /// "notes", "notes/<area>/..." and "notes/...", while a notes folder is chosen.
    pub(super) fn among_notes(&self, path: &str) -> Option<PathBuf> {
        let text = path.trim().trim_matches(['"', '\'']).replace('\\', "/");
        let (first, rest) = text.split_once('/').unwrap_or((&text, ""));
        if !first.eq_ignore_ascii_case("notes") {
            return None;
        }
        let notes = self.notes()?;
        let rest = rest.trim_start_matches('/');
        let (name, below) = rest.split_once('/').unwrap_or((rest, ""));
        let area = self.areas().into_iter().find(|a| a.area.name().eq_ignore_ascii_case(name));
        Some(match area {
            Some(a) => real(&a.path.join(below.trim_start_matches('/'))),
            None => real(&notes.join(rest)),
        })
    }
    /// The real path of an existing folder below `notes` that Alfred may read. A link that leads out is none.
    fn inside_notes(&self, notes: &Path, folder: &Path) -> Option<PathBuf> {
        let found = self.notes_folder(&folder.to_string_lossy()).filter(|_| folder.is_absolute())?;
        (inside(&found, notes) && !same(&found, notes)).then_some(found)
    }
}

fn overlap(a: &Path, b: &Path) -> bool {
    inside(a, b) || inside(b, a)
}

#[cfg(all(test, feature = "testkit"))]
mod tests {
    use super::*;
    use crate::testkit::TestBed;

    /// A guard over a home with a notes folder that is chosen in the settings.
    fn notes() -> (TestBed, Guard, PathBuf) {
        let bed = TestBed::new();
        let vault = bed.core.paths.user_home().join("Documents/Vault");
        std::fs::create_dir_all(&vault).unwrap();
        bed.core.config.set("notes_folder", vault.to_string_lossy().into()).unwrap();
        let guard = bed.core.guard.clone();
        let vault = real(&vault);
        (bed, guard, vault)
    }
    /// As the Create button does it.
    fn create(bed: &TestBed, area: Area) -> PathBuf {
        let made = bed.core.guard.create_area(area).unwrap();
        bed.core.config.set(area.setting(), made.to_string_lossy().into()).unwrap();
        made
    }
    fn found(g: &Guard) -> Vec<bool> {
        g.areas().iter().map(|a| a.found).collect()
    }

    #[test]
    fn an_area_is_found_once_its_folder_is_there() {
        assert!(TestBed::new().core.guard.areas().is_empty(), "no notes folder, no areas");
        let (bed, g, vault) = notes();
        assert_eq!(found(&g), [false; 4]);
        assert_eq!(g.areas()[0].path, vault.join("raw"));
        assert_eq!(g.create_area(Area::Raw).unwrap(), vault.join("raw"));
        assert_eq!(g.create_area(Area::Raw).unwrap(), vault.join("raw"), "again does no harm");
        std::fs::create_dir_all(vault.join("Work/Papers")).unwrap();
        let papers = vault.join("Work/Papers");
        let set = |v: &Path| bed.core.config.set("notes_context", v.to_string_lossy().into()).unwrap();
        set(&papers);
        assert_eq!((found(&g), &g.areas()[1].path), (vec![true, true, false, false], &papers));
        set(&bed.core.paths.user_home().join("Documents"));
        assert_eq!((g.areas()[1].found, &g.areas()[1].path), (false, &vault.join("context")), "outside");
    }

    #[test]
    fn a_new_notes_folder_has_every_area_and_replaces_nothing() {
        let bed = TestBed::new();
        let (g, home) = (&bed.core.guard, bed.core.paths.user_home().to_owned());
        let made = g.create_notes(&home).unwrap();
        bed.core.config.update(made).unwrap();
        let root = real(&home.join(NEW_NOTES));
        assert!(g.areas().iter().all(|a| a.found && a.path == root.join(a.area.name())));
        assert_eq!(g.research_folder(), Some(root.join("research")), "the user had it made");
        assert!(g.create_notes(&home).unwrap_err().say.contains("only read there"));
        bed.core.config.set("notes_folder", "".into()).unwrap();
        assert!(g.create_notes(&home).unwrap_err().say.contains("already"));
        for bad in ["Library", ".alfred", ".ssh"] {
            assert!(g.create_notes(&home.join(bad)).is_err() && !home.join(bad).exists(), "{bad}");
        }
    }

    #[test]
    fn another_notes_folder_forgets_the_areas_of_the_old_one() {
        let (bed, g, vault) = notes();
        create(&bed, Area::Research);
        assert_eq!(g.choose_notes(&vault).unwrap().len(), 1, "the same one again keeps them");
        let other = bed.core.paths.user_home().join("Documents/Other");
        std::fs::create_dir_all(other.join("research")).unwrap();
        bed.core.config.update(g.choose_notes(&other).unwrap()).unwrap();
        assert!(g.areas()[2].found && g.research_folder().is_none(), "found, and not his to write in");
        assert!(g.choose_notes(&bed.core.paths.user_home().join("Documents")).is_err());
    }

    #[test]
    fn only_a_separate_folder_inside_the_notes_can_be_an_area() {
        let (bed, g, vault) = notes();
        let home = bed.core.paths.user_home().to_owned();
        for d in ["raw/sub", "Work/deep"] {
            std::fs::create_dir_all(vault.join(d)).unwrap();
        }
        for bad in ["", "Desktop", "Documents", "Downloads"] {
            let _ = std::fs::create_dir_all(home.join(bad));
            assert!(g.check_area(Area::Research, &home.join(bad)).is_err(), "{bad}");
        }
        for bad in [&vault, &vault.join("raw"), &vault.join("raw/sub"), &vault.join("gone")] {
            assert!(g.check_area(Area::Research, bad).is_err(), "{}", bad.display());
        }
        assert_eq!(g.check_area(Area::Research, &vault.join("Work")).unwrap(), vault.join("Work"));
    }

    #[test]
    fn only_the_research_area_can_be_written_in() {
        let (bed, g, vault) = notes();
        let write = |p: &str| g.check_write(p);
        assert!(write("notes/research/a.md").is_err(), "not before the user made it");
        for area in Area::ALL {
            create(&bed, area);
        }
        assert_eq!(write("notes/research/a.md").unwrap(), vault.join("research/a.md"));
        assert_eq!(write("Notes/Research/sub/a.md").unwrap(), vault.join("research/sub/a.md"));
        for bad in ["notes/raw/a.md", "notes/context/a.md", "notes/projects/x/a.md", "notes/a.md", "notes"] {
            assert!(write(bad).unwrap_err().say.contains("only read there"), "{bad}");
        }
        assert!(write("notes/research/../raw/a.md").is_err());
        assert!(g.is_protected_root(&vault.join("research")) && g.check_read("notes/raw/a.md").is_ok());
        // a settings file changed by hand opens nothing else
        for bad in [vault.clone(), vault.join("raw"), bed.core.paths.user_home().join("Documents")] {
            bed.core.config.set("notes_research", bad.to_string_lossy().into()).unwrap();
            assert!(write("notes/raw/a.md").is_err() && write("notes/a.md").is_err(), "{}", bad.display());
        }
    }

    #[test]
    fn a_research_folder_of_the_user_is_read_only_until_it_is_chosen() {
        let (bed, g, vault) = notes();
        let choose = |p: &Path| bed.core.config.set("notes_research", p.to_string_lossy().into()).unwrap();
        for d in ["research", "Papers"] {
            std::fs::create_dir_all(vault.join(d)).unwrap();
        }
        let state = || {
            let a = g.areas().remove(2);
            (a.path, a.found, a.writable)
        };
        let closed = |p: &str| g.check_write(p).is_err() && g.research_folder().is_none();
        assert_eq!(state(), (vault.join("research"), true, false), "there, but nobody chose it");
        assert!(closed("notes/research/a.md") && g.check_read("notes/research/a.md").is_ok());
        assert!(g.areas()[2].purpose().ends_with("read only"));

        choose(&vault.join("Papers"));
        assert_eq!(state(), (vault.join("Papers"), true, true));
        std::fs::remove_dir(vault.join("Papers")).unwrap();
        assert_eq!(state(), (vault.join("Papers"), false, false), "gone, and no other one instead");
        let usual = vault.join("research/a.md");
        assert!(closed("notes/research/a.md") && closed(&usual.to_string_lossy()));
        assert_eq!(g.create_area(Area::Research).unwrap(), vault.join("Papers"), "the folder that is shown");
        assert!(g.check_write("notes/research/a.md").is_ok());

        // chosen in another notes folder: Create makes one here, and nothing out there
        let other = bed.core.paths.user_home().join("Documents/Old/research");
        choose(&other);
        assert_eq!(state(), (vault.join("research"), false, false));
        assert!(closed("notes/research/a.md"));
        assert_eq!(g.create_area(Area::Research).unwrap(), vault.join("research"));
        assert!(!other.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_notes_is_no_area() {
        let (bed, g, vault) = notes();
        std::os::unix::fs::symlink(bed.core.paths.user_home().join("Documents"), vault.join("research"))
            .unwrap();
        assert!(!g.areas()[2].found && g.research_folder().is_none());
        assert!(g.create_area(Area::Research).is_err());
    }

    #[test]
    fn research_is_kept_under_a_plain_name() {
        let (bed, g, vault) = notes();
        let day = chrono::NaiveDate::from_ymd_opt(2026, 3, 10).unwrap();
        assert!(g.save_research("Tea", "Hot.", day).is_none());
        create(&bed, Area::Research);
        let save = |title: &str| g.save_research(title, "Hot.", day).unwrap().unwrap();
        assert_eq!(save("../Tea: why?"), vault.join("research/2026-03-10 Tea why.md"));
        assert_eq!(save("Tea why"), vault.join("research/2026-03-10 Tea why 2.md"));
        assert_eq!(std::fs::read_to_string(save("Tea")).unwrap(), "# Tea\n\nHot.\n");
        assert_eq!(save("???"), vault.join("research/2026-03-10.md"));
    }

    #[test]
    fn notes_as_the_saved_folder_does_not_go_in_circles() {
        let (bed, g, _) = notes();
        bed.core.config.set("notes_folder", "notes/raw".into()).unwrap();
        assert!(g.areas().is_empty());
        assert_eq!(g.resolve("notes/a.md"), g.resolve("desktop/notes/a.md"));
    }
}
