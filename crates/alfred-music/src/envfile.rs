//! Read-only reader for the legacy encrypted file ~/.alfred/secrets.env, so Spotify keeps
//! working for a user whose credentials are still in the old store. Nothing here writes: the
//! legacy writer erased every line it could not decrypt. Values are never logged.
use std::collections::BTreeMap;

use alfred_core::Core;

/// Every value that can be decrypted, by legacy name ("spotify.client_id"). Empty when the
/// file is missing.
// shortcut: macOS only (CommonCrypto), add the other systems if a legacy store turns up there.
pub fn read(core: &Core) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    #[cfg(target_os = "macos")]
    if let Ok(text) = std::fs::read_to_string(core.paths.secrets_file()) {
        let mut keys = None;
        for line in text.lines().map(str::trim).filter(|l| !l.starts_with('#')) {
            let Some((name, value)) = line.split_once('=') else { continue };
            let value = value.trim().trim_matches('\'').trim_matches('"');
            if value.is_empty() {
                continue;
            }
            match mac::decrypt(core, value, &mut keys) {
                Some(plain) if !plain.is_empty() => {
                    out.insert(name.trim().to_owned(), plain);
                }
                _ => log::debug!("a stored credential could not be read"),
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = core;
    out
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;

    use alfred_core::Core;
    use alfred_core::proc::Cmd;
    use base64::Engine;
    use base64::engine::general_purpose::{STANDARD, URL_SAFE};
    use sha2::{Digest, Sha256};

    const SALT: &[u8] = b"ALFRED_MK_V_SECRETS_SALT_2026";

    // CommonCrypto, part of libSystem.
    unsafe extern "C" {
        fn CCCrypt(
            op: u32,
            alg: u32,
            options: u32,
            key: *const c_void,
            key_len: usize,
            iv: *const c_void,
            input: *const c_void,
            input_len: usize,
            out: *mut c_void,
            out_len: usize,
            moved: *mut usize,
        ) -> i32;
        fn CCHmac(
            alg: u32,
            key: *const c_void,
            key_len: usize,
            data: *const c_void,
            len: usize,
            mac: *mut c_void,
        );
        fn CCKeyDerivationPBKDF(
            alg: u32,
            password: *const u8,
            password_len: usize,
            salt: *const u8,
            salt_len: usize,
            prf: u32,
            rounds: u32,
            key: *mut u8,
            key_len: usize,
        ) -> i32;
    }

    /// The legacy machine seed. Field order and separator must never change.
    pub fn seed(host: &str, machine: &str, processor: &str, home: &str) -> [u8; 32] {
        Sha256::digest(format!("{host}|{machine}|{host}|{processor}|{home}")).into()
    }

    pub fn this_machine(core: &Core) -> [u8; 32] {
        // SAFETY: utsname is plain bytes, so all zeros is a valid value for uname to fill.
        let mut u: libc::utsname = unsafe { std::mem::zeroed() };
        // SAFETY: u is a valid, writable utsname.
        unsafe { libc::uname(&mut u) };
        let text = |f: &[libc::c_char]| {
            let bytes: Vec<u8> = f.iter().map(|c| *c as u8).take_while(|b| *b != 0).collect();
            String::from_utf8_lossy(&bytes).into_owned()
        };
        let machine = text(&u.machine);
        // what Python's platform.processor() answers on a Mac
        let processor = if machine == "x86_64" { "i386" } else { "arm" };
        seed(&text(&u.nodename), &machine, processor, &core.paths.user_home().to_string_lossy())
    }

    pub fn derive(seed: &[u8]) -> Option<[u8; 32]> {
        let mut key = [0u8; 32];
        // SAFETY: every pointer comes from a live slice and goes with its own length.
        let status = unsafe {
            CCKeyDerivationPBKDF(
                2,
                seed.as_ptr(),
                seed.len(),
                SALT.as_ptr(),
                SALT.len(),
                3,
                100_000,
                key.as_mut_ptr(),
                key.len(),
            )
        };
        (status == 0).then_some(key)
    }

    /// Fernet: 0x80, time, iv, AES-128-CBC text, HMAC-SHA256 over all before it.
    pub fn fernet(key: &[u8; 32], token: &str) -> Option<Vec<u8>> {
        let data = URL_SAFE.decode(token).ok()?;
        if data.len() < 1 + 8 + 16 + 16 + 32 || data.first() != Some(&0x80) {
            return None;
        }
        let (signed, tag) = data.split_at(data.len() - 32);
        let (sign, secret) = key.split_at(16);
        let mut mac = [0u8; 32];
        // SAFETY: mac holds the 32 bytes of SHA-256; the other pointers carry their lengths.
        unsafe {
            CCHmac(
                2,
                sign.as_ptr().cast(),
                sign.len(),
                signed.as_ptr().cast(),
                signed.len(),
                mac.as_mut_ptr().cast(),
            )
        };
        if mac.iter().zip(tag).fold(0, |d, (a, b)| d | (a ^ b)) != 0 {
            return None;
        }
        let (iv, body) = (signed.get(9..25)?, signed.get(25..)?);
        let (mut out, mut moved) = (vec![0u8; body.len()], 0);
        // SAFETY: out is as long as the input, which bounds the padded plaintext.
        let status = unsafe {
            CCCrypt(
                1,
                0,
                1,
                secret.as_ptr().cast(),
                secret.len(),
                iv.as_ptr().cast(),
                body.as_ptr().cast(),
                body.len(),
                out.as_mut_ptr().cast(),
                out.len(),
                &mut moved,
            )
        };
        (status == 0).then(|| {
            out.truncate(moved);
            out
        })
    }

    /// Keychain entry first (the Python app could store a master key there), then the derived one.
    fn master_keys(core: &Core, seed: &[u8]) -> Vec<[u8; 32]> {
        let ask = ["security", "find-generic-password", "-s", "alfred-ai", "-a", "alfred-master-key", "-w"];
        let found = core.proc.run(&Cmd::new(ask));
        let stored = (found.code == 0)
            .then(|| URL_SAFE.decode(found.out.trim_ascii()).ok())
            .flatten()
            .and_then(|k| <[u8; 32]>::try_from(k).ok());
        stored.into_iter().chain(derive(seed)).collect()
    }

    /// `keys` caches the slow derivation across the lines of one read.
    pub fn decrypt(core: &Core, value: &str, keys: &mut Option<Vec<[u8; 32]>>) -> Option<String> {
        let plain = if let Some(raw) = value.strip_prefix("RAW:") {
            let seed = this_machine(core);
            STANDARD.decode(raw).ok()?.iter().zip(seed.iter().cycle()).map(|(a, b)| a ^ b).collect()
        } else {
            let keys = keys.get_or_insert_with(|| master_keys(core, &this_machine(core)));
            keys.iter().find_map(|k| fernet(k, value))?
        };
        String::from_utf8(plain).ok()
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use alfred_core::testkit::TestBed;
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE;

    // the published vector of the Fernet spec
    const KEY: &str = "cw_0x689RpI-jtRR7oE8h_eQsKImvJapLeSbXpwF4e4=";
    const TOKEN: &str = "gAAAAAAdwJ6wAAECAwQFBgcICQoLDA0ODy021cpGVWKZ_eEwCGM4BLLF_5CV9dOPmrhuVUPgJobwOz7JcbmrR64jVmpU4IwqDA==";

    #[test]
    fn fernet_matches_the_published_vector_and_refuses_tampering() {
        let key: [u8; 32] = URL_SAFE.decode(KEY).unwrap().try_into().unwrap();
        assert_eq!(mac::fernet(&key, TOKEN).as_deref(), Some(&b"hello"[..]));
        assert_eq!(mac::fernet(&[0; 32], TOKEN), None);
        assert_eq!(mac::fernet(&key, &TOKEN.replace("LLF_", "LLG_")), None);
        assert_eq!(mac::fernet(&key, "gAAA"), None);
    }

    #[test]
    fn reads_the_legacy_file_with_the_keychain_key_and_never_writes() {
        let bed = TestBed::new();
        assert!(read(&bed.core).is_empty());
        let path = bed.core.paths.secrets_file();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text =
            format!("# Alfred\n\nspotify.client_id='{TOKEN}'\nbroken line\nempty.value=\nother.key=junk\n");
        std::fs::write(&path, &text).unwrap();
        bed.proc.on(&["security", "find-generic-password"], &format!("{KEY}\n"));
        assert_eq!(read(&bed.core), BTreeMap::from([("spotify.client_id".into(), "hello".into())]));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        assert_eq!(bed.proc.argvs().len(), 1);
    }

    #[test]
    fn seed_and_derived_key_match_python() {
        let seed = mac::seed("host", "arm64", "arm", "/Users/x");
        assert_eq!(seed.to_vec(), hex("8b9ba1f56f40ec2a74a645bab049195aabe3444aa7f7fbdee97e55952a99f132"));
        assert_eq!(
            mac::derive(&seed).unwrap().to_vec(),
            hex("ff381d9aec5c3e644698b5e54186137c9fa93bd195f014a030b7ff06771ae799")
        );
    }

    #[test]
    fn a_raw_line_is_unmasked_with_the_machine_seed() {
        let bed = TestBed::new();
        let seed = mac::this_machine(&bed.core);
        let masked: Vec<u8> = b"made-up-client".iter().zip(seed.iter().cycle()).map(|(a, b)| a ^ b).collect();
        let line =
            format!("spotify.client_id=RAW:{}\n", base64::engine::general_purpose::STANDARD.encode(masked));
        let path = bed.core.paths.secrets_file();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, line).unwrap();
        assert_eq!(read(&bed.core), BTreeMap::from([("spotify.client_id".into(), "made-up-client".into())]));
        assert!(bed.proc.argvs().is_empty()); // no keychain question for a RAW line
    }

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }
}
