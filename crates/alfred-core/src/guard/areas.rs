//! The four areas inside the notes folder, and what each is for.
use super::*;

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
    pub fn purpose(self) -> &'static str {
        match self {
            Area::Raw => "things the user dropped in, read only",
            Area::Context => "facts about the user's work, read only",
            Area::Research => "your research results, the only part you may write in",
            Area::Projects => "one folder for each project, read only",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AreaFolder {
    pub area: Area,
    pub path: PathBuf,
    pub found: bool,
}

impl Guard {
    /// Where each area is; empty without a notes folder. A chosen folder that is gone, or is not inside
    /// the notes (any more), counts as not chosen.
    pub fn areas(&self) -> Vec<AreaFolder> {
        let config = self.settings();
        let Some(notes) = self.notes_folder(&config.str("notes_folder")) else { return vec![] };
        let folder = |area: Area| {
            let usual = notes.join(area.name());
            let chosen = self.inside_notes(&notes, Path::new(&config.str(area.setting())));
            let found = chosen.or_else(|| self.inside_notes(&notes, &usual));
            AreaFolder { area, found: found.is_some(), path: found.unwrap_or(usual) }
        };
        Area::ALL.map(folder).into()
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
    /// Makes the area's usual folder. Only for a click of the user: it writes among the notes.
    pub fn create_area(&self, area: Area) -> Res<PathBuf> {
        let Some(notes) = self.notes() else { bail!("Choose a notes folder first.") };
        let path = notes.join(area.name());
        std::fs::create_dir_all(&path)?;
        self.check_area(area, &path)
    }
    /// The one part of the notes that may be written in. None while the folder is not there.
    pub fn research_folder(&self) -> Option<PathBuf> {
        let areas = self.areas();
        let research = areas.iter().find(|a| a.area == Area::Research && a.found)?;
        let apart = areas.iter().all(|a| a.area == Area::Research || !overlap(&a.path, &research.path));
        apart.then(|| research.path.clone())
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
            g.create_area(area).unwrap();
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
        let (_bed, g, vault) = notes();
        let day = chrono::NaiveDate::from_ymd_opt(2026, 3, 10).unwrap();
        assert!(g.save_research("Tea", "Hot.", day).is_none());
        g.create_area(Area::Research).unwrap();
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
