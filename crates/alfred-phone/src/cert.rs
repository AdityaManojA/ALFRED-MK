//! The self-signed certificate under ~/.alfred/phone_cert/, in the files the Python remake wrote.
use std::net::Ipv4Addr;
use std::path::Path;
use std::time::UNIX_EPOCH;

use alfred_core::store::atomic_write;
use alfred_core::{AlfredError, Res};
use chrono::{DateTime, Datelike};

const CERT_DAYS: f64 = 825.0;
/// Older than this it is made again, well before it expires.
const RENEW_DAYS: f64 = 700.0;
const DAY: f64 = 86400.0;

/// (certificate PEM, key PEM) for this address, made when missing or old.
pub(crate) fn ensure(home: &Path, ip: Ipv4Addr, now: f64) -> Res<(Vec<u8>, Vec<u8>)> {
    let folder = home.join("phone_cert");
    let (crt, key) = (folder.join(format!("{ip}.crt")), folder.join(format!("{ip}.key")));
    let made_at = std::fs::metadata(&crt)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok());
    if key.exists() && made_at.is_some_and(|t| now - t.as_secs_f64() < RENEW_DAYS * DAY) {
        private(&key, 0o600)?;
        return Ok((std::fs::read(&crt)?, std::fs::read(&key)?));
    }
    std::fs::create_dir_all(&folder)?;
    private(&folder, 0o700)?; // closed before the key is written into it
    let fail = |_| AlfredError::internal("could not make a certificate");
    let pair = rcgen::KeyPair::generate().map_err(fail)?; // ECDSA P-256
    let mut params = rcgen::CertificateParams::new(vec![ip.to_string()]).map_err(fail)?;
    let mut name = rcgen::DistinguishedName::new();
    name.push(rcgen::DnType::CommonName, "Alfred phone link");
    params.distinguished_name = name;
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let date = |unix: f64| {
        let d = DateTime::from_timestamp(unix as i64, 0).unwrap_or_default();
        rcgen::date_time_ymd(d.year(), d.month() as u8, d.day() as u8)
    };
    params.not_before = date(now - DAY);
    params.not_after = date(now + CERT_DAYS * DAY);
    let cert = params.self_signed(&pair).map_err(fail)?;
    let (cert, secret) = (cert.pem().into_bytes(), pair.serialize_pem().into_bytes());
    // An interrupted renewal must not leave the old certificate beside the new key.
    if crt.exists() {
        std::fs::remove_file(&crt)?;
    }
    // atomic_write keeps an existing mode, so an empty 0600 file first means the key is never open.
    if !key.exists() {
        atomic_write(&key, b"")?;
    }
    private(&key, 0o600)?;
    atomic_write(&key, &secret)?;
    atomic_write(&crt, &cert)?;
    Ok((cert, secret))
}

/// Owner-only on unix; Windows keeps the profile folder's own rights.
pub(crate) fn private(path: &Path, mode: u32) -> Res<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn certificate_is_private_reused_and_renewed() {
        use std::os::unix::fs::PermissionsExt;
        let home = std::env::temp_dir().join(format!("alfred-phone-cert-{}", std::process::id()));
        let ip = Ipv4Addr::new(192, 168, 7, 20);
        let now = UNIX_EPOCH.elapsed().map_or(0.0, |d| d.as_secs_f64());
        let first = ensure(&home, ip, now).unwrap();
        let mode = |p: &str| std::fs::metadata(home.join(p)).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode("phone_cert"), mode("phone_cert/192.168.7.20.key")), (0o700, 0o600));
        assert_eq!(ensure(&home, ip, now).unwrap(), first);
        let renewed = ensure(&home, ip, now + 701.0 * DAY).unwrap();
        assert_ne!(renewed, first);
        assert_eq!(mode("phone_cert/192.168.7.20.key"), 0o600);
        std::fs::remove_dir_all(home).unwrap();
    }
}
