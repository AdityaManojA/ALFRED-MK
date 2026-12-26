//! page.js in a real WebKit page that no window shows (page_dom.js), without any browser.
#![cfg(target_os = "macos")]

#[test]
#[ignore = "takes a minute: cargo test -p alfred-mac-drivers --test page_dom -- --ignored"]
fn every_page_case_passes() {
    let at = |file: &str| format!("{}/{file}", env!("CARGO_MANIFEST_DIR"));
    let out = std::process::Command::new("osascript")
        .args(["-l", "JavaScript", &at("tests/page_dom.js"), &at("src/page.js"), &at("tests/page_cases.js")])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    let cases = include_str!("page_cases.js").matches("\n  async '").count();
    assert_eq!(said.trim(), format!("{cases} ok"), "{}", String::from_utf8_lossy(&out.stderr));
}
