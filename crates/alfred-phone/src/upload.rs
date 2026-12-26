//! Files sent by the phone, saved under ~/.alfred/uploads without ever overwriting one.
use std::io::Write;
use std::path::{Path, PathBuf};

pub(crate) const MAX_UPLOAD: usize = 20 * 1024 * 1024;

fn percent_decode(raw: &str) -> String {
    let mut out = Vec::with_capacity(raw.len());
    let mut rest = raw.as_bytes();
    while let Some((&b, tail)) = rest.split_first() {
        let hex = tail
            .get(..2)
            .filter(|h| b == b'%' && h.iter().all(u8::is_ascii_hexdigit))
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(b));
        rest = if hex.is_some() { tail.get(2..).unwrap_or_default() } else { tail };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A bare file name: no folders, no odd characters, never empty, never hidden.
pub(crate) fn safe_name(raw: &str) -> String {
    let path = percent_decode(raw).replace('\\', "/");
    let last = path.split('/').rfind(|p| !p.is_empty() && *p != ".").unwrap_or("");
    let clean: String =
        last.chars().map(|c| if c.is_alphanumeric() || "_. -".contains(c) { c } else { '_' }).collect();
    let mut name = clean.trim_matches([' ', '.']);
    // 100 characters as in Python, and few enough bytes for the file system.
    while name.chars().count() > 100 || name.len() > 200 {
        let mut rest = name.chars();
        rest.next();
        name = rest.as_str();
    }
    if name.is_empty() { "upload".into() } else { name.into() }
}

/// Writes to `name`, or `stem-1.ext` and so on when taken.
pub(crate) fn save(folder: &Path, name: &str, data: &[u8]) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    };
    let mut dest = folder.join(name);
    let mut n = 0;
    let mut file = loop {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&dest) {
            Ok(file) => break file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && n < 10_000 => {
                n += 1;
                dest = folder.join(format!("{stem}-{n}{ext}"));
            }
            Err(e) => return Err(e),
        }
    };
    if let Err(e) = file.write_all(data) {
        let _ = std::fs::remove_file(&dest);
        return Err(e);
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_leave_the_folder() {
        for (raw, want) in [
            ("C%3A%5CUsers%5Cme%5C.env", "env"),
            ("..%2F..%2Fnotes%20a.txt", "notes a.txt"),
            ("", "upload"),
            ("..", "upload"),
            ("%2e%2e%2f", "upload"),
            ("a/b/<img>.png", "_img_.png"),
            ("a%00b%zz", "a_b_zz"),
        ] {
            assert_eq!(safe_name(raw), want, "{raw}");
        }
        assert!(safe_name(&"é".repeat(300)).len() <= 200);
    }
}
