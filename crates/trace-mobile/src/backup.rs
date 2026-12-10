//! iPhone backups (iTunes, Finder, Apple Devices app, or made by Trace),
//! including encrypted backups when the backup password is given.
//!
//! Layout: `Info.plist`, `Manifest.plist`, `Manifest.db` (file list), and
//! every file stored as `<first two hex>/<fileID>`. In an encrypted backup
//! each file has its own AES key, wrapped with a class key from the
//! keybag in `Manifest.plist`; the class keys are wrapped with a key
//! derived from the backup password (PBKDF2, ~10 million rounds).

use crate::crypto::{aes_unwrap, cbc_decrypt};
use chrono::{DateTime, Utc};
use plist::Value as P;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use trace_core::Progress;

#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("not an iPhone backup folder (no Manifest.plist): {0}")]
    NotBackup(String),
    #[error("this backup is encrypted: enter its backup password")]
    PasswordNeeded,
    #[error("wrong backup password")]
    WrongPassword,
    #[error("backups from iOS 9 and earlier (Manifest.mbdb) are not supported")]
    TooOld,
    #[error("damaged backup: {0}")]
    Corrupt(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupInfo {
    pub path: String,
    pub device_name: String,
    pub product_type: String,
    pub ios_version: String,
    pub last_backup: Option<DateTime<Utc>>,
    pub encrypted: bool,
}

fn plist_file(p: &Path) -> Option<P> {
    P::from_file(p).ok()
}

fn dict_str(d: &P, k: &str) -> String {
    d.as_dictionary()
        .and_then(|d| d.get(k))
        .and_then(|v| v.as_string())
        .unwrap_or("")
        .to_string()
}

/// Reads the summary of one backup folder.
pub fn backup_info(dir: &Path) -> Option<BackupInfo> {
    let manifest = plist_file(&dir.join("Manifest.plist"));
    let info = plist_file(&dir.join("Info.plist"));
    if manifest.is_none() && info.is_none() {
        return None;
    }
    let lockdown = manifest
        .as_ref()
        .and_then(|m| m.as_dictionary())
        .and_then(|d| d.get("Lockdown"))
        .cloned();
    let pick = |info_key: &str, lock_key: &str| -> String {
        let a = info
            .as_ref()
            .map(|i| dict_str(i, info_key))
            .unwrap_or_default();
        if !a.is_empty() {
            return a;
        }
        lockdown
            .as_ref()
            .map(|l| dict_str(l, lock_key))
            .unwrap_or_default()
    };
    let last = info
        .as_ref()
        .and_then(|i| i.as_dictionary())
        .and_then(|d| d.get("Last Backup Date"))
        .and_then(|v| v.as_date())
        .map(|d| DateTime::<Utc>::from(std::time::SystemTime::from(d)))
        .or_else(|| {
            manifest
                .as_ref()
                .and_then(|m| m.as_dictionary())
                .and_then(|d| d.get("Date"))
                .and_then(|v| v.as_date())
                .map(|d| DateTime::<Utc>::from(std::time::SystemTime::from(d)))
        });
    Some(BackupInfo {
        path: dir.display().to_string(),
        device_name: pick("Device Name", "DeviceName"),
        product_type: pick("Product Type", "ProductType"),
        ios_version: pick("Product Version", "ProductVersion"),
        last_backup: last,
        encrypted: manifest
            .as_ref()
            .and_then(|m| m.as_dictionary())
            .and_then(|d| d.get("IsEncrypted"))
            .and_then(|v| v.as_boolean())
            .unwrap_or(false),
    })
}

/// Default backup locations on this computer.
pub fn default_dirs() -> Vec<PathBuf> {
    let mut v = vec![];
    if let Ok(a) = std::env::var("APPDATA") {
        v.push(
            PathBuf::from(a)
                .join("Apple Computer")
                .join("MobileSync")
                .join("Backup"),
        );
    }
    if let Ok(u) = std::env::var("USERPROFILE") {
        v.push(
            PathBuf::from(&u)
                .join("Apple")
                .join("MobileSync")
                .join("Backup"),
        );
    }
    if let Ok(h) = std::env::var("HOME") {
        v.push(PathBuf::from(&h).join("Library/Application Support/MobileSync/Backup"));
    }
    v
}

/// Backups found in the default locations plus `extra` folders.
pub fn list_backups(extra: &[PathBuf]) -> Vec<BackupInfo> {
    let mut out: Vec<BackupInfo> = vec![];
    for root in default_dirs().iter().chain(extra) {
        if let Some(b) = backup_info(root) {
            out.push(b);
            continue;
        }
        let Ok(rd) = fs::read_dir(root) else { continue };
        for e in rd.flatten() {
            if e.path().is_dir() {
                if let Some(b) = backup_info(&e.path()) {
                    out.push(b);
                }
            }
        }
    }
    out.sort_by(|a, b| b.last_backup.cmp(&a.last_backup));
    out.dedup_by(|a, b| a.path == b.path);
    out
}

// ------------------------------------------------------------------ keybag

struct Keybag {
    salt: Vec<u8>,
    iter: u32,
    dpsl: Option<Vec<u8>>,
    dpic: u32,
    /// class → (wrap flags, wrapped key)
    classes: HashMap<u32, (u32, Vec<u8>)>,
}

fn parse_keybag(b: &[u8]) -> Keybag {
    let mut kb = Keybag {
        salt: vec![],
        iter: 0,
        dpsl: None,
        dpic: 0,
        classes: HashMap::new(),
    };
    let mut p = 0;
    let mut uuid_seen = 0;
    let mut cur: (Option<u32>, u32, Vec<u8>) = (None, 0, vec![]);
    let int = |v: &[u8]| v.iter().fold(0u32, |a, &x| (a << 8) | x as u32);
    while p + 8 <= b.len() {
        let tag = &b[p..p + 4];
        let len = u32::from_be_bytes(b[p + 4..p + 8].try_into().unwrap()) as usize;
        let v = &b[p + 8..(p + 8 + len).min(b.len())];
        p += 8 + len;
        match tag {
            b"UUID" => {
                uuid_seen += 1;
                if uuid_seen > 1 {
                    if let (Some(c), w, k) = std::mem::take(&mut cur) {
                        kb.classes.insert(c, (w, k));
                    }
                }
            }
            b"CLAS" if uuid_seen > 1 => cur.0 = Some(int(v)),
            b"WRAP" if uuid_seen > 1 => cur.1 = int(v),
            b"WPKY" if uuid_seen > 1 => cur.2 = v.to_vec(),
            b"SALT" => kb.salt = v.to_vec(),
            b"ITER" => kb.iter = int(v),
            b"DPSL" => kb.dpsl = Some(v.to_vec()),
            b"DPIC" => kb.dpic = int(v),
            _ => {}
        }
    }
    if let (Some(c), w, k) = cur {
        kb.classes.insert(c, (w, k));
    }
    kb
}

/// An opened (and, if needed, unlocked) backup.
pub struct Backup {
    pub dir: PathBuf,
    pub info: BackupInfo,
    class_keys: HashMap<u32, Vec<u8>>,
    manifest_db: PathBuf,
    _tmp: Option<tempfile::TempDir>,
}

#[derive(Debug, Clone)]
pub struct BackupFile {
    pub file_id: String,
    pub domain: String,
    pub relative_path: String,
    pub size: u64,
    pub modified: Option<DateTime<Utc>>,
    protection: u32,
    key: Option<Vec<u8>>,
}

impl Backup {
    pub fn open(
        dir: &Path,
        password: Option<&str>,
        progress: &dyn Progress,
    ) -> Result<Backup, BackupError> {
        if dir.join("Manifest.mbdb").exists() && !dir.join("Manifest.db").exists() {
            return Err(BackupError::TooOld);
        }
        let info =
            backup_info(dir).ok_or_else(|| BackupError::NotBackup(dir.display().to_string()))?;
        let manifest = plist_file(&dir.join("Manifest.plist"))
            .ok_or_else(|| BackupError::NotBackup(dir.display().to_string()))?;
        let md = manifest
            .as_dictionary()
            .ok_or_else(|| BackupError::Corrupt("Manifest.plist".into()))?;
        if !info.encrypted {
            return Ok(Backup {
                dir: dir.into(),
                info,
                class_keys: HashMap::new(),
                manifest_db: dir.join("Manifest.db"),
                _tmp: None,
            });
        }
        let pw = password
            .filter(|p| !p.is_empty())
            .ok_or(BackupError::PasswordNeeded)?;
        let kb = parse_keybag(
            md.get("BackupKeyBag")
                .and_then(|v| v.as_data())
                .ok_or_else(|| BackupError::Corrupt("no keybag".into()))?,
        );
        progress.message("Deriving the backup key from the password (this can take a minute)");
        let mut key = [0u8; 32];
        match &kb.dpsl {
            Some(dpsl) => {
                let mut tmp = [0u8; 32];
                pbkdf2::pbkdf2_hmac::<sha2::Sha256>(pw.as_bytes(), dpsl, kb.dpic.max(1), &mut tmp);
                pbkdf2::pbkdf2_hmac::<sha1::Sha1>(&tmp, &kb.salt, kb.iter.max(1), &mut key);
            }
            None => {
                pbkdf2::pbkdf2_hmac::<sha1::Sha1>(pw.as_bytes(), &kb.salt, kb.iter.max(1), &mut key)
            }
        }
        let mut class_keys = HashMap::new();
        for (c, (wrap, wpky)) in &kb.classes {
            if wrap & 2 != 0 {
                match aes_unwrap(&key, wpky) {
                    Some(k) => {
                        class_keys.insert(*c, k);
                    }
                    None => return Err(BackupError::WrongPassword),
                }
            }
        }
        if class_keys.is_empty() {
            return Err(BackupError::WrongPassword);
        }
        // Manifest.db is itself encrypted with the manifest key.
        let mk = md
            .get("ManifestKey")
            .and_then(|v| v.as_data())
            .ok_or_else(|| BackupError::Corrupt("no ManifestKey".into()))?;
        if mk.len() < 8 {
            return Err(BackupError::Corrupt("ManifestKey".into()));
        }
        let class = u32::from_le_bytes(mk[..4].try_into().unwrap());
        let ck = class_keys.get(&class).ok_or(BackupError::WrongPassword)?;
        let mkey = aes_unwrap(ck, &mk[4..]).ok_or(BackupError::WrongPassword)?;
        let enc = fs::read(dir.join("Manifest.db"))?;
        let plain = cbc_decrypt(&mkey, &enc, true)
            .ok_or_else(|| BackupError::Corrupt("Manifest.db".into()))?;
        if !plain.starts_with(b"SQLite format 3\0") {
            return Err(BackupError::WrongPassword);
        }
        let tmp = tempfile::tempdir()?;
        let p = tmp.path().join("Manifest.db");
        fs::write(&p, plain)?;
        Ok(Backup {
            dir: dir.into(),
            info,
            class_keys,
            manifest_db: p,
            _tmp: Some(tmp),
        })
    }

    /// Every file in the backup (folders and links are left out).
    pub fn files(&self) -> Result<Vec<BackupFile>, BackupError> {
        let c = rusqlite::Connection::open_with_flags(
            &self.manifest_db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .map_err(|e| BackupError::Corrupt(e.to_string()))?;
        let mut st = c
            .prepare("SELECT fileID, domain, relativePath, flags, file FROM Files")
            .map_err(|e| BackupError::Corrupt(e.to_string()))?;
        let rows = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, Option<Vec<u8>>>(4)?,
                ))
            })
            .map_err(|e| BackupError::Corrupt(e.to_string()))?;
        let mut out = vec![];
        for r in rows.flatten() {
            if r.3 != 1 {
                continue;
            }
            let (size, modified, protection, key) =
                r.4.as_deref()
                    .map(parse_mbfile)
                    .unwrap_or((0, None, 0, None));
            out.push(BackupFile {
                file_id: r.0,
                domain: r.1,
                relative_path: r.2,
                size,
                modified,
                protection,
                key,
            });
        }
        Ok(out)
    }

    /// Reads (and decrypts) one file.
    pub fn read(&self, f: &BackupFile) -> Result<Vec<u8>, BackupError> {
        let p = self
            .dir
            .join(f.file_id.get(..2).unwrap_or(""))
            .join(&f.file_id);
        let p = if p.exists() {
            p
        } else {
            self.dir.join(&f.file_id)
        };
        let data = fs::read(&p)?;
        if !self.info.encrypted {
            return Ok(data);
        }
        let Some(wk) = &f.key else { return Ok(data) };
        if wk.len() < 8 {
            return Err(BackupError::Corrupt(format!("key of {}", f.relative_path)));
        }
        let class = u32::from_le_bytes(wk[..4].try_into().unwrap());
        let ck = self
            .class_keys
            .get(&class)
            .or_else(|| self.class_keys.get(&f.protection))
            .ok_or_else(|| BackupError::Corrupt(format!("no class {class} key")))?;
        let k = aes_unwrap(ck, &wk[4..])
            .ok_or_else(|| BackupError::Corrupt(format!("key of {}", f.relative_path)))?;
        let mut plain = cbc_decrypt(&k, &data, false)
            .ok_or_else(|| BackupError::Corrupt(f.relative_path.clone()))?;
        if f.size > 0 && (f.size as usize) <= plain.len() {
            plain.truncate(f.size as usize);
        }
        Ok(plain)
    }

    /// Writes every file to `out/<domain>/<relativePath>`. Returns
    /// (files written, bytes, errors).
    pub fn unpack(
        &self,
        out: &Path,
        progress: &dyn Progress,
    ) -> Result<(u64, u64, Vec<String>), BackupError> {
        let files = self.files()?;
        progress.set_total(files.len() as u64);
        progress.message(&format!("Unpacking {} files from the backup", files.len()));
        let (mut n, mut bytes, mut errs) = (0u64, 0u64, vec![]);
        for (i, f) in files.iter().enumerate() {
            if progress.cancelled() {
                break;
            }
            let rel = format!(
                "{}/{}",
                trace_core::case::sanitize_name(&f.domain),
                trace_core::case::sanitize_rel_path(&f.relative_path)
            );
            let dest = out.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
            match self.read(f) {
                Ok(d) => {
                    if let Some(parent) = dest.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::write(&dest, &d)?;
                    n += 1;
                    bytes += d.len() as u64;
                }
                Err(BackupError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    if errs.len() < 50 {
                        progress.warn(&format!("{}: {e}", f.relative_path));
                    }
                    errs.push(format!("{}: {e}", f.relative_path));
                }
            }
            progress.set_position(i as u64 + 1);
        }
        Ok((n, bytes, errs))
    }
}

/// Size, modification time, protection class and wrapped key from the
/// NSKeyedArchiver `MBFile` blob in Manifest.db.
fn parse_mbfile(blob: &[u8]) -> (u64, Option<DateTime<Utc>>, u32, Option<Vec<u8>>) {
    let Ok(v) = P::from_reader(std::io::Cursor::new(blob)) else {
        return (0, None, 0, None);
    };
    let objs = v
        .as_dictionary()
        .and_then(|d| d.get("$objects"))
        .and_then(|o| o.as_array())
        .cloned()
        .unwrap_or_default();
    let resolve = |x: &P| -> Option<P> {
        match x {
            P::Uid(u) => objs.get(u.get() as usize).cloned(),
            o => Some(o.clone()),
        }
    };
    let Some(root) = v
        .as_dictionary()
        .and_then(|d| d.get("$top"))
        .and_then(|t| t.as_dictionary())
        .and_then(|t| t.get("root"))
        .and_then(resolve)
        .or_else(|| objs.get(1).cloned())
    else {
        return (0, None, 0, None);
    };
    let Some(d) = root.as_dictionary() else {
        return (0, None, 0, None);
    };
    let int = |k: &str| {
        d.get(k)
            .and_then(|x| {
                x.as_unsigned_integer()
                    .or_else(|| x.as_signed_integer().map(|i| i as u64))
            })
            .unwrap_or(0)
    };
    let key = d.get("EncryptionKey").and_then(resolve).and_then(|k| {
        k.as_dictionary()
            .and_then(|kd| kd.get("NS.data"))
            .and_then(|x| x.as_data())
            .map(|x| x.to_vec())
            .or_else(|| k.as_data().map(|x| x.to_vec()))
    });
    let modified = trace_core::time::from_unix(int("LastModified") as i64);
    (int("Size"), modified, int("ProtectionClass") as u32, key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::{aes_wrap, cbc_encrypt};
    use trace_core::NoProgress;

    fn tlv(tag: &[u8], v: &[u8]) -> Vec<u8> {
        let mut o = tag.to_vec();
        o.extend((v.len() as u32).to_be_bytes());
        o.extend(v);
        o
    }

    /// Builds a complete encrypted backup with one file and opens it.
    #[test]
    fn decrypts_an_encrypted_backup() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let pw = "hunter2";
        let (salt, dpsl) = (vec![1u8; 20], vec![2u8; 20]);
        let (iter, dpic) = (10u32, 10u32);
        let mut tmp = [0u8; 32];
        pbkdf2::pbkdf2_hmac::<sha2::Sha256>(pw.as_bytes(), &dpsl, dpic, &mut tmp);
        let mut pk = [0u8; 32];
        pbkdf2::pbkdf2_hmac::<sha1::Sha1>(&tmp, &salt, iter, &mut pk);
        let class_key = [9u8; 32];
        let mut kb = vec![];
        for (t, v) in [
            (&b"VERS"[..], vec![0, 0, 0, 4]),
            (b"TYPE", vec![0, 0, 0, 1]),
            (b"UUID", vec![0; 16]),
            (b"WRAP", vec![0, 0, 0, 0]),
            (b"SALT", salt.clone()),
            (b"ITER", iter.to_be_bytes().to_vec()),
            (b"DPWT", vec![0, 0, 0, 1]),
            (b"DPIC", dpic.to_be_bytes().to_vec()),
            (b"DPSL", dpsl.clone()),
        ] {
            kb.extend(tlv(t, &v));
        }
        kb.extend(tlv(b"UUID", &[1; 16]));
        kb.extend(tlv(b"CLAS", &3u32.to_be_bytes()));
        kb.extend(tlv(b"WRAP", &3u32.to_be_bytes()));
        kb.extend(tlv(b"KTYP", &0u32.to_be_bytes()));
        kb.extend(tlv(b"WPKY", &aes_wrap(&pk, &class_key)));

        // Manifest.db with one encrypted file.
        let file_key = [5u8; 32];
        let content = b"SQLite format 3\0 pretend this is sms.db".to_vec();
        let file_id = "3d0d7e5fb2ce288813306e4d4636395e047a3d28";
        let mut mbfile = plist::Dictionary::new();
        mbfile.insert("Size".into(), P::Integer((content.len() as u64).into()));
        mbfile.insert("ProtectionClass".into(), P::Integer(3u64.into()));
        mbfile.insert("EncryptionKey".into(), P::Uid(plist::Uid::new(2)));
        let mut ek = 3u32.to_le_bytes().to_vec();
        ek.extend(aes_wrap(&class_key, &file_key));
        let mut nsdata = plist::Dictionary::new();
        nsdata.insert("NS.data".into(), P::Data(ek));
        let mut top = plist::Dictionary::new();
        top.insert("root".into(), P::Uid(plist::Uid::new(1)));
        let mut arch = plist::Dictionary::new();
        arch.insert(
            "$objects".into(),
            P::Array(vec![
                P::String("$null".into()),
                P::Dictionary(mbfile),
                P::Dictionary(nsdata),
            ]),
        );
        arch.insert("$top".into(), P::Dictionary(top));
        let mut blob = vec![];
        P::Dictionary(arch).to_writer_binary(&mut blob).unwrap();
        let mdb = d.join("plain.db");
        let c = rusqlite::Connection::open(&mdb).unwrap();
        c.execute_batch("CREATE TABLE Files (fileID TEXT PRIMARY KEY, domain TEXT, relativePath TEXT, flags INTEGER, file BLOB);").unwrap();
        c.execute(
            "INSERT INTO Files VALUES (?1, 'HomeDomain', 'Library/SMS/sms.db', 1, ?2)",
            rusqlite::params![file_id, blob],
        )
        .unwrap();
        drop(c);
        let manifest_key = [4u8; 32];
        fs::write(
            d.join("Manifest.db"),
            cbc_encrypt(&manifest_key, &fs::read(&mdb).unwrap()),
        )
        .unwrap();
        fs::remove_file(&mdb).unwrap();
        fs::create_dir(d.join("3d")).unwrap();
        fs::write(d.join("3d").join(file_id), cbc_encrypt(&file_key, &content)).unwrap();

        let mut mk = 3u32.to_le_bytes().to_vec();
        mk.extend(aes_wrap(&class_key, &manifest_key));
        let mut m = plist::Dictionary::new();
        m.insert("IsEncrypted".into(), P::Boolean(true));
        m.insert("BackupKeyBag".into(), P::Data(kb));
        m.insert("ManifestKey".into(), P::Data(mk));
        let mut lock = plist::Dictionary::new();
        lock.insert("DeviceName".into(), P::String("Test iPhone".into()));
        m.insert("Lockdown".into(), P::Dictionary(lock));
        P::Dictionary(m)
            .to_file_binary(d.join("Manifest.plist"))
            .unwrap();

        assert!(matches!(
            Backup::open(d, None, &NoProgress),
            Err(BackupError::PasswordNeeded)
        ));
        assert!(matches!(
            Backup::open(d, Some("wrong"), &NoProgress),
            Err(BackupError::WrongPassword)
        ));
        let b = Backup::open(d, Some(pw), &NoProgress).unwrap();
        assert_eq!(b.info.device_name, "Test iPhone");
        let files = b.files().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(b.read(&files[0]).unwrap(), content);
        let out = tempfile::tempdir().unwrap();
        let (n, _, errs) = b.unpack(out.path(), &NoProgress).unwrap();
        assert_eq!((n, errs.len()), (1, 0));
        assert_eq!(
            fs::read(out.path().join("HomeDomain/Library/SMS/sms.db")).unwrap(),
            content
        );
    }
}
