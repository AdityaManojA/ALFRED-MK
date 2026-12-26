//! The one-time code, the bearer tokens and the QR picture.
use std::path::Path;

use alfred_core::store::atomic_write;
use alfred_core::{AlfredError, Res};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use image::{GrayImage, Luma};
use rand::TryRngCore;
use rand::rngs::OsRng;
use sha2::{Digest, Sha256};

pub(crate) const ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789"; // no O, I, L, 0, 1
pub(crate) const CODE_LEN: usize = 6;
pub(crate) const CODE_TTL_S: f64 = 300.0;
/// Wrong guesses before the code is void.
pub(crate) const CODE_TRIES: u32 = 5;
/// Pairing attempts a minute, right or wrong.
pub(crate) const PAIR_PER_MIN: usize = 20;

type Hash = [u8; 32];

fn hash(secret: &str) -> Hash {
    Sha256::digest(secret.as_bytes()).into()
}
/// Looks at every byte whatever the answer.
fn same(a: &Hash, b: &Hash) -> bool {
    std::hint::black_box(a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y))) == 0
}
fn random<const N: usize>() -> Res<[u8; N]> {
    let mut out = [0; N];
    OsRng.try_fill_bytes(&mut out).map_err(|_| AlfredError::internal("no random numbers"))?;
    Ok(out)
}

pub(crate) enum Redeem {
    Token(String),
    Refused,
    TooMany,
}

#[derive(Default)]
pub(crate) struct Auth {
    code: Option<(Hash, f64)>, // hash, expires at
    fails: u32,
    attempts: Vec<f64>,
    tokens: Vec<Hash>,
}
impl Auth {
    /// A new code; the one before is void.
    pub fn new_code(&mut self, now: f64) -> Res<String> {
        let limit = 256 - 256 % ALPHABET.len(); // above this a byte would favour the first letters
        let mut code = String::new();
        while code.len() < CODE_LEN {
            for b in random::<16>()? {
                if usize::from(b) < limit && code.len() < CODE_LEN {
                    code.extend(ALPHABET.get(usize::from(b) % ALPHABET.len()).map(|&c| char::from(c)));
                }
            }
        }
        (self.code, self.fails) = (Some((hash(&code), now + CODE_TTL_S)), 0);
        Ok(code)
    }
    pub fn redeem(&mut self, code: &str, now: f64) -> Redeem {
        self.attempts.retain(|t| now - t < 60.0);
        if self.attempts.len() >= PAIR_PER_MIN {
            return Redeem::TooMany;
        }
        self.attempts.push(now);
        let Some((want, until)) = self.code else { return Redeem::Refused };
        if now > until {
            self.code = None;
            return Redeem::Refused;
        }
        if !same(&hash(code), &want) {
            self.fails += 1;
            if self.fails >= CODE_TRIES {
                self.code = None;
            }
            return Redeem::Refused;
        }
        self.code = None;
        let Ok(bytes) = random::<32>() else { return Redeem::Refused };
        let token = URL_SAFE_NO_PAD.encode(bytes);
        self.tokens.push(hash(&token));
        Redeem::Token(token)
    }
    pub fn token_ok(&self, token: &str) -> bool {
        let got = hash(token);
        !token.is_empty() && self.tokens.iter().fold(false, |ok, t| ok | same(t, &got))
    }
    /// Voids the code and every token.
    pub fn revoke(&mut self) {
        (self.code, self.tokens) = (None, vec![]);
    }
}

/// A QR PNG as Python's qrcode.make draws it: 10 px modules, a 4 module quiet zone.
pub(crate) fn write_qr(path: &Path, text: &str) -> Res<()> {
    const BOX: u32 = 10;
    const BORDER: u32 = 4;
    let qr = qrcode::QrCode::new(text).map_err(|_| AlfredError::internal("could not make the QR code"))?;
    let (width, cells) = (qr.width() as u32, qr.to_colors());
    let size = (width + 2 * BORDER) * BOX;
    let picture = GrayImage::from_fn(size, size, |x, y| {
        let (x, y) = ((x / BOX).wrapping_sub(BORDER), (y / BOX).wrapping_sub(BORDER));
        let dark =
            x < width && y < width && cells.get((y * width + x) as usize) == Some(&qrcode::Color::Dark);
        Luma([if dark { 0 } else { 255 }])
    });
    let mut png = std::io::Cursor::new(Vec::new());
    picture
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|_| AlfredError::internal("could not write the QR code"))?;
    atomic_write(path, png.get_ref())?;
    crate::cert::private(path, 0o600) // it holds the code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_expire_lock_out_and_are_rate_limited() {
        let mut a = Auth::default();
        let code = a.new_code(0.0).unwrap();
        assert!(code.len() == CODE_LEN && code.bytes().all(|c| ALPHABET.contains(&c)));
        assert!(matches!(a.redeem(&code, CODE_TTL_S + 1.0), Redeem::Refused)); // expired
        let code = a.new_code(1000.0).unwrap();
        let Redeem::Token(token) = a.redeem(&code, 1000.0) else { panic!("refused") };
        assert!(token.len() >= 40 && a.token_ok(&token) && !a.token_ok("") && !a.token_ok("x"));
        assert!(matches!(a.redeem(&code, 1000.0), Redeem::Refused)); // used
        let code = a.new_code(2000.0).unwrap();
        for _ in 0..CODE_TRIES {
            assert!(matches!(a.redeem("AAAAAA", 2000.0), Redeem::Refused));
        }
        assert!(matches!(a.redeem(&code, 2000.0), Redeem::Refused));
        for _ in 0..PAIR_PER_MIN {
            a.redeem("AAAAAA", 3000.0);
        }
        let code = a.new_code(3000.0).unwrap();
        assert!(matches!(a.redeem(&code, 3000.0), Redeem::TooMany));
        assert!(matches!(a.redeem(&code, 3061.0), Redeem::Token(_)));
        a.revoke();
        assert!(!a.token_ok(&token));
    }
}
