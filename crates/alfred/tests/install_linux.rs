//! scripts/install.sh as on Linux, with a fake `uname` and a made-up release. Nothing outside the test
//! folder is written.
#![cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use alfred_core::testkit::TestBed;

fn run(program: &str, args: &[&str], home: &Path, path: &str) -> String {
    let release = format!("file://{}/release", home.parent().unwrap().display());
    let out = Command::new(program)
        .args(args)
        .current_dir(home)
        .env("HOME", home)
        .env("PATH", path)
        .env("ALFRED_RELEASE_URL", release)
        .env_remove("XDG_DATA_HOME")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn the_release_gets_a_menu_entry_with_the_app_id_of_the_window() {
    let bed = TestBed::new();
    // A folder with the characters that an Exec line treats in its own way.
    let home = bed.dir.canonicalize().unwrap().join("a $b 100%");
    let repo = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    let packed = home.with_file_name("release").join("alfred");
    for dir in [packed.join("config"), home.join("bin")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(packed.join("alfred"), "").unwrap();
    std::fs::copy(repo.join("packaging/linux/alfred.desktop"), packed.join("alfred.desktop")).unwrap();
    std::fs::copy(repo.join("config/alfred.png"), packed.join("config/alfred.png")).unwrap();
    // From outside the checkout: inside one the script builds from the source.
    std::fs::copy(repo.join("scripts/install.sh"), home.join("install.sh")).unwrap();
    let uname = home.join("bin/uname");
    std::fs::write(&uname, "#!/bin/sh\n[ \"$1\" = -m ] && echo x86_64 || echo Linux\n").unwrap();
    std::fs::set_permissions(&uname, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", home.join("bin").display());
    let pack = "cd ../release && tar -czf alfred-linux-x86_64.tar.gz alfred && \
                { sha256sum alfred-linux-x86_64.tar.gz || shasum -a 256 alfred-linux-x86_64.tar.gz; } > SHA256SUMS";
    run("bash", &["-c", pack], &home, &path);
    let said = run("bash", &["install.sh"], &home, &path);
    assert!(said.contains("Added Alfred to the application menu."), "{said}");

    let share = home.join(".local/share");
    let entry = std::fs::read_to_string(share.join("applications/alfred.desktop")).unwrap();
    let exec: Vec<&str> = entry.lines().filter(|l| l.starts_with("Exec=")).collect();
    let folder = share.to_string_lossy().replace('$', r"\\$").replace('%', "%%");
    assert_eq!(exec, [format!("Exec=\"{folder}/alfred/alfred\"")]);
    assert!(entry.starts_with("[Desktop Entry]\n") && entry.contains("\nIcon=alfred\n"), "{entry}");
    assert!(share.join("icons/hicolor/512x512/apps/alfred.png").is_file());
    let window = std::fs::read_to_string(repo.join("crates/alfred-ui/src/lib.rs")).unwrap();
    assert!(window.contains(".with_app_id(\"alfred\")"));
    assert!(home.join(".local/bin/alfred").is_symlink());
}
