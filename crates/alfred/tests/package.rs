//! scripts/make_macos_app.sh, with a fake `security`. Nothing is built, signed or written.
#![cfg(target_os = "macos")]
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use alfred_core::testkit::TestBed;

/// (stdout, stderr) of a dry run on a Mac whose keychain lists `identities`.
fn dry_run(identities: &str) -> (String, String) {
    let bed = TestBed::new();
    let bin = &bed.dir;
    let security = bin.join("security");
    std::fs::write(&security, format!("#!/bin/bash\necho '{identities}'\n")).unwrap();
    std::fs::set_permissions(&security, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = Command::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/make_macos_app.sh"))
        .arg("--dry-run")
        .arg(bin.join("out"))
        .env("PATH", format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", bin.display()))
        .env_remove("ALFRED_SIGN_ID")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(!bin.join("out").exists());
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    (text(out.stdout), text(out.stderr))
}

#[test]
fn a_build_without_an_identity_warns_that_permissions_are_lost() {
    let (steps, warning) = dry_run("     0 identities found");
    assert!(steps.contains("not set, ad hoc"), "{steps}");
    for part in ["WARNING", "every rebuild", "Certificate Assistant", "Name: Alfred Local Signing"] {
        assert!(warning.contains(part), "{part}: {warning}");
    }
    let (steps, warning) = dry_run("  1) 0000 \"Alfred Local Signing\"");
    assert!(steps.contains("(ALFRED_SIGN_ID: Alfred Local Signing)"), "{steps}");
    assert_eq!(warning, "");
}
