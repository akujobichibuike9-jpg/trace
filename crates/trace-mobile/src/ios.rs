//! iPhone over USB with libimobiledevice. The phone must be unlocked and
//! must trust this computer. Trace makes a full local backup (the same
//! one Finder or iTunes makes) and analyses it; it never bypasses a
//! passcode.

use crate::tools;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use trace_core::Progress;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IosDevice {
    pub udid: String,
    pub name: String,
    pub product_type: String,
    pub ios_version: String,
    pub serial: String,
    /// The phone trusts this computer.
    pub paired: bool,
    /// The phone encrypts its backups (a backup password is set).
    pub backup_encrypted: bool,
}

const SHORT: Duration = Duration::from_secs(20);

fn info(udid: &str, extra: &[&str]) -> io::Result<HashMap<String, String>> {
    let mut a = vec!["-u", udid];
    a.extend_from_slice(extra);
    let out = tools::run("ideviceinfo", &a, SHORT)?;
    Ok(out
        .lines()
        .filter_map(|l| {
            l.split_once(": ")
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        })
        .collect())
}

pub fn devices() -> io::Result<Vec<IosDevice>> {
    let ids = tools::run("idevice_id", &["-l"], SHORT)?;
    let mut out = vec![];
    for udid in ids.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (map, paired) = match info(udid, &[]) {
            Ok(m) => (m, true),
            Err(_) => (info(udid, &["-s"]).unwrap_or_default(), false),
        };
        let g = |k: &str| map.get(k).cloned().unwrap_or_default();
        let enc = paired
            && tools::run(
                "ideviceinfo",
                &[
                    "-u",
                    udid,
                    "-q",
                    "com.apple.mobile.backup",
                    "-k",
                    "WillEncrypt",
                ],
                SHORT,
            )
            .is_ok_and(|s| s.trim() == "true");
        out.push(IosDevice {
            udid: udid.to_string(),
            name: g("DeviceName"),
            product_type: g("ProductType"),
            ios_version: g("ProductVersion"),
            serial: g("SerialNumber"),
            paired,
            backup_encrypted: enc,
        });
    }
    Ok(out)
}

/// Asks the phone to trust this computer (the user taps Trust on it).
pub fn pair(udid: &str) -> io::Result<()> {
    let out = tools::output(
        "idevicepair",
        &["-u", udid, "pair"],
        Duration::from_secs(60),
    )?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if text.contains("SUCCESS") {
        return Ok(());
    }
    let msg = if text.contains("trust dialog") || text.contains("PAIRING_DIALOG_RESPONSE_PENDING") {
        "Unlock the iPhone and tap Trust, then press the button again".to_string()
    } else if text.contains("passcode") || text.contains("PASSWORD_PROTECTED") {
        "Unlock the iPhone with its passcode first".to_string()
    } else if text.contains("USER_DENIED") {
        "The iPhone refused to trust this computer. Unplug it, plug it back in and tap Trust"
            .to_string()
    } else {
        text.trim().to_string()
    };
    Err(io::Error::other(msg))
}

/// Makes a full backup into `dest`; returns the backup folder (`dest/<udid>`).
pub fn backup(udid: &str, dest: &Path, progress: &dyn Progress) -> io::Result<PathBuf> {
    std::fs::create_dir_all(dest)?;
    let mut c = tools::command("idevicebackup2")?;
    c.args(["-u", udid, "backup", "--full", &dest.display().to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = c.spawn()?;
    progress.set_total(1000);
    progress.message("Backing up the iPhone (keep it unlocked and connected)");
    let mut so = child.stdout.take().unwrap();
    let mut buf = [0u8; 4096];
    let mut line = String::new();
    let mut last_msg = String::new();
    let mut all = String::new();
    loop {
        if progress.cancelled() {
            let _ = child.kill();
            break;
        }
        let n = so.read(&mut buf)?;
        if n == 0 {
            break;
        }
        for ch in String::from_utf8_lossy(&buf[..n]).chars() {
            if ch == '\r' || ch == '\n' {
                let l = std::mem::take(&mut line);
                let t = l.trim();
                if let Some(pct) = percent(t) {
                    progress.set_position((pct * 10.0) as u64);
                } else if !t.is_empty() && t != last_msg && all.len() < 64 << 10 {
                    if t.starts_with("Receiving")
                        || t.starts_with("Backup")
                        || t.contains("password")
                    {
                        progress.message(t);
                    }
                    last_msg = t.to_string();
                    all.push_str(t);
                    all.push('\n');
                }
            } else {
                line.push(ch);
            }
        }
    }
    let status = child.wait()?;
    let mut err = String::new();
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut err);
    }
    if !status.success() && !progress.cancelled() {
        let msg = format!("{}\n{}", all.lines().last().unwrap_or(""), err.trim())
            .trim()
            .to_string();
        return Err(io::Error::other(if msg.is_empty() {
            "iPhone backup failed".to_string()
        } else {
            msg
        }));
    }
    Ok(dest.join(udid))
}

/// "[======     ]  45% Finished" → 45.0
fn percent(s: &str) -> Option<f64> {
    let i = s.find('%')?;
    let num: String = s[..i]
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    num.parse().ok().filter(|v: &f64| (0.0..=100.0).contains(v))
}

#[cfg(test)]
mod tests {
    #[test]
    fn progress_lines() {
        assert_eq!(
            super::percent("[=====          ]  45% Finished"),
            Some(45.0)
        );
        assert_eq!(super::percent("Receiving files"), None);
    }
}
