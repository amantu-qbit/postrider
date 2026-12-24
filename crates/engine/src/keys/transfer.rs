//! Keys from files and pasted text, and into files.

use super::recipients::{described, is_mine};
use super::ring::{self, New, Public, change, save, tell, versions};
use super::{canonical, identities, manage};
use crate::compute::compute;
use crate::session::Session;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use pr_crypto::Import;
use pr_crypto::pgp::{PublicKey, SecretKey};
use pr_crypto::smime::{Certificate, OwnCertificate};
use pr_types::api::{
    AppEvent, CryptoScheme, ExportKeyReq, ExportKeyRes, ImportKeyReq, ImportKeyRes, KeySource,
    KeyTrust,
};
use pr_types::{Error, ErrorKind, Result, Secret};
use secrecy::{ExposeSecret as _, SecretString};
use std::fs;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use zeroize::Zeroizing;

/// Largest file or text that is read. The keys of a thousand people take a few megabytes.
const MOST: u64 = 4 << 20;

/// `keys.import`
pub(super) async fn import(s: &Arc<Session>, req: ImportKeyReq) -> Result<ImportKeyRes> {
    let data = match (req.text, req.path) {
        (Some(text), None) => Zeroizing::new(text.expose().as_bytes().to_vec()),
        (None, Some(path)) => {
            let path = s.paths.check(&path)?;
            blocking(move || read(&path)).await?
        }
        _ => return Err(Error::invalid("Paste a key or choose a file")),
    };
    if data.len() as u64 > MOST {
        return Err(Error::invalid("This is too large to be a key"));
    }
    let password = req.password.map(Secret::into_inner);
    let found = compute(move || pr_crypto::import(&data, password.as_ref())).await??;
    let skipped = found.pgp.skipped.saturating_add(found.smime.skipped);
    let me = s.clone();
    let names = change(s, async move {
        let mut names = Vec::new();
        let result = store(&me, found, &mut names).await;
        if !names.is_empty() {
            tell(&me);
        }
        result.map(|()| names)
    })
    .await?;
    let keys = described(s, &names).await?;
    Ok(ImportKeyRes {
        keys,
        skipped: u32::try_from(skipped).unwrap_or(u32::MAX),
    })
}

/// Fills in the fingerprints of what has been stored, also if it fails halfway.
async fn store(s: &Arc<Session>, found: Import, names: &mut Vec<String>) -> Result<()> {
    let mut mine = Vec::new();
    let Import { pgp, smime } = found;
    let others = pgp.public.into_iter().map(|k| Public::Pgp(Box::new(k)));
    for public in others.chain(
        smime
            .certificates
            .into_iter()
            .map(|c| Public::Smime(Box::new(c))),
    ) {
        let name = public.fingerprint();
        save(
            s,
            New {
                public,
                private: None,
                source: KeySource::Imported,
                arrived: None,
            },
        )
        .await?;
        names.push(name);
    }
    for key in pgp.secret {
        let name = key.fingerprint();
        // A file can lack parts of the private key that are here already.
        let old = s.store.private_key(&name).await?;
        let new = compute(move || {
            let old = old.map(|o| versions(&o)).transpose()?.unwrap_or_default();
            manage::own(&key, &old, KeySource::Imported)
        });
        save(s, new.await??).await?;
        // A file can hold several versions of one key.
        if !mine.contains(&name) {
            mine.push(name);
        }
    }
    for own in smime.own {
        let name = own.fingerprint();
        let public = Public::Smime(Box::new(own.certificate().clone()));
        save(
            s,
            New {
                public,
                private: Some(own.to_bytes()?),
                source: KeySource::Imported,
                arrived: None,
            },
        )
        .await?;
        mine.push(name);
    }
    for name in &mine {
        // Whatever the user thought of it when they did not have the private part.
        let key = s.store.key(name).await?.key;
        if key.trust == KeyTrust::Rejected && is_mine(s, &key).await? {
            s.store.set_key_trust(name, KeyTrust::Unverified).await?;
        }
    }
    names.extend(mine.iter().cloned());
    enter(s, &mine).await
}

/// Enter private keys into the identities they were made for, unless those have one that works.
async fn enter(s: &Arc<Session>, mine: &[String]) -> Result<()> {
    if mine.is_empty() {
        return Ok(());
    }
    let mut stored = Vec::new();
    for name in mine {
        stored.extend(ring::find(s, name).await?);
    }
    let mut new = ring::examine(s, stored).await?;
    new.retain(|k| k.facts.problem.is_none());
    new.sort_by_key(|k| k.stored.key.created);
    let mut changed = false;
    for who in identities(s).await? {
        let email = canonical(&who.email);
        for (scheme, entry) in [
            (CryptoScheme::OpenPgp, who.pgp_key),
            (CryptoScheme::Smime, who.smime_cert),
        ] {
            let fits = new
                .iter()
                .rfind(|k| k.is(scheme) && k.stored.key.emails.contains(&email));
            let Some(key) = fits.map(|k| k.stored.key.fingerprint.clone()) else {
                continue;
            };
            if entry.as_ref() != Some(&key) && !works(s, entry.as_deref()).await? {
                changed |= s
                    .store
                    .set_identity_key(who.id, scheme, entry, Some(key))
                    .await?;
            }
        }
    }
    if changed {
        s.send(AppEvent::AccountsChanged);
    }
    Ok(())
}

/// Whether an identity has a key that is here, has not expired and was not revoked.
async fn works(s: &Arc<Session>, fingerprint: Option<&str>) -> Result<bool> {
    let Some(fingerprint) = fingerprint else {
        return Ok(false);
    };
    let stored = ring::find(s, fingerprint).await?.into_iter().collect();
    Ok(ring::examine(s, stored)
        .await?
        .iter()
        .any(|k| k.facts.problem.is_none()))
}

/// `keys.export`
pub(super) async fn export(s: &Arc<Session>, req: ExportKeyReq) -> Result<ExportKeyRes> {
    let path = req.path.as_deref().map(|p| s.paths.check(p)).transpose()?;
    let stored = s.store.key(&req.fingerprint).await?;
    let scheme = stored.key.scheme;
    let ending = path
        .as_deref()
        .and_then(Path::extension)
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    let ending = ending.to_ascii_lowercase();
    if !req.private {
        let data = compute(move || public_form(scheme, &stored.public, &ending)).await??;
        return Ok(match path {
            None => ExportKeyRes {
                data: Some(String::from_utf8(data).map_err(|_| unwritable())?),
            },
            Some(path) => {
                blocking(move || write(&path, &data, false)).await?;
                ExportKeyRes { data: None }
            }
        });
    }
    let path = path.ok_or_else(|| Error::invalid("Choose a file for the private key"))?;
    let password = req
        .password
        .map(Secret::into_inner)
        .filter(|p| !p.expose_secret().is_empty());
    let password = password
        .ok_or_else(|| Error::invalid("Choose a password that protects the private key"))?;
    let private = s.store.private_key(&req.fingerprint).await?;
    let private =
        private.ok_or_else(|| Error::invalid("The private part of this key is not here"))?;
    let data = compute(move || private_form(scheme, &private, &password, &ending)).await??;
    blocking(move || write(&path, &data, true)).await?;
    Ok(ExportKeyRes { data: None })
}

/// Text, unless the ending of the file promises something else.
fn public_form(scheme: CryptoScheme, stored: &[u8], ending: &str) -> Result<Vec<u8>> {
    Ok(match scheme {
        CryptoScheme::OpenPgp => {
            let key = PublicKey::from_bytes(stored)?;
            if is_binary(ending) {
                key.to_bytes()
            } else {
                key.to_armored()?.into_bytes()
            }
        }
        CryptoScheme::Smime => {
            let text = Certificate::from_bytes(stored)?.to_pem();
            // There is only room for one certificate in this form.
            let first = text
                .split_inclusive("-----END CERTIFICATE-----")
                .next()
                .unwrap_or_default();
            if matches!(ending, "der" | "cer") {
                unarmored(first)?
            } else {
                text.into_bytes()
            }
        }
    })
}

fn private_form(
    scheme: CryptoScheme,
    stored: &[u8],
    password: &SecretString,
    ending: &str,
) -> Result<Vec<u8>> {
    if scheme == CryptoScheme::Smime {
        return Ok(OwnCertificate::from_bytes(stored)?
            .to_pkcs12(password)?
            .to_vec());
    }
    let mut out = Vec::new();
    // Other programs put together what belongs to one key.
    for key in versions(stored)? {
        let text = SecretKey::to_armored(&key, password)?;
        out.extend(if is_binary(ending) {
            unarmored(&text)?
        } else {
            text.into_bytes()
        });
    }
    Ok(out)
}

fn is_binary(ending: &str) -> bool {
    matches!(ending, "gpg" | "pgp" | "bin")
}

/// What is between the marks at the beginning and the end, without headers and checksum.
fn unarmored(text: &str) -> Result<Vec<u8>> {
    let lines = text
        .lines()
        .skip_while(|l| !l.starts_with("-----BEGIN "))
        .skip(1);
    let lines = lines.take_while(|l| !l.starts_with("-----END "));
    let body: String = lines
        .filter(|l| !l.contains(':') && !l.starts_with('='))
        .map(str::trim)
        .collect();
    STANDARD.decode(body).map_err(|_| unwritable())
}

fn unwritable() -> Error {
    Error::internal("The key cannot be written in this form")
}

/// Work with files, which can take long on a slow disk. Runs to its end.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T> {
    let done = tokio::task::spawn_blocking(work).await;
    done.map_err(|_| Error::cancelled("Postrider is about to end"))?
        .map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => {
                Error::not_found("The file or its folder is not there any more")
            }
            io::ErrorKind::PermissionDenied => {
                Error::permission("You are not allowed to use this file or folder")
            }
            io::ErrorKind::InvalidInput => Error::invalid("This is not a file"),
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => {
                Error::storage("The disk is full")
            }
            _ => Error::new(ErrorKind::Storage, "The file could not be read or written"),
        })
}

/// Reads one byte more than allowed at most.
fn read(path: &Path) -> io::Result<Zeroizing<Vec<u8>>> {
    let file = fs::File::open(path)?;
    let known = file.metadata()?;
    if !known.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // Enough room from the start: growing would leave copies of a private key behind.
    let room = usize::try_from(known.len().min(MOST) + 2).unwrap_or_default();
    let mut data = Zeroizing::new(Vec::with_capacity(room));
    file.take(MOST + 1).read_to_end(&mut data)?;
    Ok(data)
}

/// Writes all of it or nothing, so that no backup is replaced by half of one.
fn write(path: &Path, data: &[u8], private: bool) -> io::Result<()> {
    let temporary: PathBuf =
        path.with_file_name(format!(".postrider-{:016x}.part", rand::random::<u64>()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    let mut file = options.open(&temporary)?;
    let written = file.write_all(data).and_then(|()| file.sync_all());
    drop(file);
    let done = written.and_then(|()| fs::rename(&temporary, path));
    if done.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    done
}
