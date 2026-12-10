//! Android over ADB. The phone must be unlocked with USB debugging on and
//! this computer allowed. Trace never roots, unlocks or modifies a phone;
//! with root already present it can read app databases and partitions.

use crate::tools;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use trace_core::hash::Hasher;
use trace_core::{Digests, Progress};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AndroidDevice {
    pub serial: String,
    /// "device", "unauthorized", "offline", "recovery"…
    pub state: String,
    pub model: String,
    pub transport: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub serial: String,
    pub manufacturer: String,
    pub model: String,
    pub android_version: String,
    pub sdk: u32,
    pub security_patch: String,
    /// "file", "block" or "" (unknown / not encrypted).
    pub encryption: String,
    pub rooted: bool,
    /// How root is reached: "su -c", "su 0", "adb root".
    pub root_method: Option<String>,
    pub storage_total: u64,
    pub storage_used: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    /// Shared storage (/sdcard) over `adb pull`: photos, downloads, app
    /// media and the phone's trash.
    Logical,
    /// Every app's private data (/data/data and friends) through root.
    FullFileSystem,
    /// Raw image of the userdata partition through root.
    Partition,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Extraction {
    pub device: DeviceInfo,
    pub method: Method,
    /// Folder holding the extracted files (analyse this).
    pub folder: PathBuf,
    /// Raw partition image (method Partition).
    pub image: Option<PathBuf>,
    pub image_digests: Option<Digests>,
    pub bytes: u64,
    pub notes: Vec<String>,
}

const SHORT: Duration = Duration::from_secs(20);

fn adb(serial: &str, args: &[&str], timeout: Duration) -> io::Result<String> {
    let mut a = vec!["-s", serial];
    a.extend_from_slice(args);
    tools::run("adb", &a, timeout)
}

pub fn devices() -> io::Result<Vec<AndroidDevice>> {
    let out = tools::run("adb", &["devices", "-l"], SHORT)?;
    Ok(out
        .lines()
        .skip_while(|l| !l.starts_with("List of devices"))
        .skip(1)
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let serial = it.next()?.to_string();
            let state = it.next()?.to_string();
            let mut model = String::new();
            let mut transport = String::new();
            for kv in it {
                if let Some(m) = kv.strip_prefix("model:") {
                    model = m.replace('_', " ");
                } else if let Some(t) = kv.strip_prefix("transport_id:") {
                    transport = t.to_string();
                }
            }
            Some(AndroidDevice {
                serial,
                state,
                model,
                transport,
            })
        })
        .collect())
}

fn props(serial: &str) -> io::Result<std::collections::HashMap<String, String>> {
    let out = adb(serial, &["shell", "getprop"], SHORT)?;
    Ok(out
        .lines()
        .filter_map(|l| {
            let (k, v) = l.split_once("]: [")?;
            Some((
                k.trim_start_matches('[').to_string(),
                v.trim_end_matches(']').to_string(),
            ))
        })
        .collect())
}

/// Finds how to run commands as root, if the phone is rooted.
fn root_method(serial: &str) -> Option<String> {
    if adb(serial, &["shell", "id"], SHORT).is_ok_and(|o| o.contains("uid=0")) {
        return Some("adb root".into());
    }
    // `su` may wait for the user to grant access on the phone.
    if adb(serial, &["shell", "su -c id"], Duration::from_secs(30))
        .is_ok_and(|o| o.contains("uid=0"))
    {
        return Some("su -c".into());
    }
    if adb(serial, &["shell", "su 0 id"], Duration::from_secs(30))
        .is_ok_and(|o| o.contains("uid=0"))
    {
        return Some("su 0".into());
    }
    None
}

/// Wraps a shell command so it runs as root with the given method.
fn as_root(method: &str, cmd: &str) -> String {
    let q = cmd.replace('\'', r"'\''");
    match method {
        "adb root" => cmd.to_string(),
        "su 0" => format!("su 0 sh -c '{q}'"),
        _ => format!("su -c '{q}'"),
    }
}

pub fn device_info(serial: &str) -> io::Result<DeviceInfo> {
    let p = props(serial)?;
    let g = |k: &str| p.get(k).cloned().unwrap_or_default();
    let root = root_method(serial);
    let (mut total, mut used) = (0u64, 0u64);
    if let Ok(df) = adb(serial, &["shell", "df -k /data"], SHORT) {
        if let Some(l) = df.lines().nth(1) {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() >= 3 {
                total = f[1].parse::<u64>().unwrap_or(0) * 1024;
                used = f[2].parse::<u64>().unwrap_or(0) * 1024;
            }
        }
    }
    let crypto = g("ro.crypto.type");
    Ok(DeviceInfo {
        serial: serial.to_string(),
        manufacturer: g("ro.product.manufacturer"),
        model: g("ro.product.model"),
        android_version: g("ro.build.version.release"),
        sdk: g("ro.build.version.sdk").parse().unwrap_or(0),
        security_patch: g("ro.build.version.security_patch"),
        encryption: if g("ro.crypto.state") == "encrypted" || !crypto.is_empty() {
            crypto
        } else {
            String::new()
        },
        rooted: root.is_some(),
        root_method: root,
        storage_total: total,
        storage_used: used,
    })
}

fn dir_size(p: &Path) -> u64 {
    let mut n = 0;
    let mut stack = vec![p.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(e.path()),
                Ok(_) => n += e.metadata().map(|m| m.len()).unwrap_or(0),
                _ => {}
            }
        }
    }
    n
}

/// Streams `adb exec-out <cmd>` into `dest`, hashing it. Returns digests.
fn exec_out_to_file(
    serial: &str,
    cmd: &str,
    dest: &Path,
    total: u64,
    progress: &dyn Progress,
) -> io::Result<Digests> {
    let mut c = tools::command("adb")?;
    c.args(["-s", serial, "exec-out", cmd])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = c.spawn()?;
    let mut so = child.stdout.take().unwrap();
    let mut f = io::BufWriter::with_capacity(4 << 20, fs::File::create(dest)?);
    let mut h = Hasher::new();
    let mut buf = vec![0u8; 1 << 20];
    progress.set_total(total);
    loop {
        if progress.cancelled() {
            let _ = child.kill();
            break;
        }
        let n = so.read(&mut buf)?;
        if n == 0 {
            break;
        }
        f.write_all(&buf[..n])?;
        h.update(&buf[..n]);
        progress.set_position(h.bytes());
    }
    f.flush()?;
    let _ = child.wait();
    Ok(h.finish())
}

pub fn extract(
    serial: &str,
    method: Method,
    out: &Path,
    progress: &dyn Progress,
) -> io::Result<Extraction> {
    progress.message("Reading phone details");
    let device = device_info(serial)?;
    fs::create_dir_all(out)?;
    let mut ex = Extraction {
        device: device.clone(),
        method,
        folder: out.to_path_buf(),
        image: None,
        image_digests: None,
        bytes: 0,
        notes: vec![],
    };
    let root = device.root_method.clone();
    match method {
        Method::Logical => {
            let dest = out.join("sdcard");
            fs::create_dir_all(&dest)?;
            progress.message("Copying shared storage (/sdcard)");
            let mut c = tools::command("adb")?;
            c.args([
                "-s",
                serial,
                "pull",
                "-a",
                "/sdcard/",
                &dest.display().to_string(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
            let mut child = c.spawn()?;
            progress.set_total(device.storage_used.max(1));
            let mut last = Instant::now();
            loop {
                if let Some(st) = child.try_wait()? {
                    if !st.success() {
                        let mut e = String::new();
                        if let Some(mut s) = child.stderr.take() {
                            let _ = s.read_to_string(&mut e);
                        }
                        // adb pull reports unreadable files but keeps going.
                        for l in e.lines().filter(|l| !l.trim().is_empty()).take(20) {
                            progress.warn(l);
                            ex.notes.push(l.to_string());
                        }
                    }
                    break;
                }
                if progress.cancelled() {
                    let _ = child.kill();
                    break;
                }
                if last.elapsed() > Duration::from_secs(3) {
                    progress.set_position(dir_size(&dest));
                    last = Instant::now();
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            ex.bytes = dir_size(&dest);
        }
        Method::FullFileSystem => {
            let r = root.ok_or_else(|| {
                io::Error::other("full file system extraction needs a rooted phone")
            })?;
            let paths = "/data/data /data/user_de /data/system_ce /data/system_de /data/misc_ce /data/misc_de /data/system/users";
            let tar = out.join("data.tar");
            progress.message("Copying app data as root (tar over ADB)");
            let d = exec_out_to_file(
                serial,
                &as_root(&r, &format!("tar -cf - {paths} 2>/dev/null")),
                &tar,
                device.storage_used / 4,
                progress,
            )?;
            ex.notes.push(format!("data.tar sha256 {}", d.sha256));
            progress.message("Unpacking app data");
            let fsdir = out.join("fs");
            ex.bytes = untar(&tar, &fsdir, progress)?;
            ex.folder = fsdir;
            ex.image = Some(tar);
            ex.image_digests = Some(d);
        }
        Method::Partition => {
            let r =
                root.ok_or_else(|| io::Error::other("partition imaging needs a rooted phone"))?;
            let dev = adb(serial, &["shell", &as_root(&r, "readlink -f /dev/block/by-name/userdata || readlink -f /dev/block/bootdevice/by-name/userdata")], SHORT)?
                .lines()
                .map(str::trim)
                .find(|l| l.starts_with("/dev/"))
                .map(str::to_string)
                .ok_or_else(|| io::Error::other("could not find the userdata partition"))?;
            let size = adb(
                serial,
                &[
                    "shell",
                    &as_root(&r, &format!("blockdev --getsize64 {dev}")),
                ],
                SHORT,
            )?
            .trim()
            .parse::<u64>()
            .unwrap_or(0);
            let img = out.join("userdata.img");
            progress.message(&format!("Imaging {dev}"));
            let d = exec_out_to_file(
                serial,
                &as_root(&r, &format!("dd if={dev} bs=4194304 2>/dev/null")),
                &img,
                size,
                progress,
            )?;
            ex.bytes = d.bytes;
            if size > 0 && d.bytes < size && !progress.cancelled() {
                ex.notes
                    .push(format!("image is {} of {} bytes", d.bytes, size));
            }
            ex.image = Some(img);
            ex.image_digests = Some(d);
        }
    }
    Ok(ex)
}

/// Unpacks a tar file with safe names; returns bytes written.
pub fn untar(tar_path: &Path, dest: &Path, progress: &dyn Progress) -> io::Result<u64> {
    let f = fs::File::open(tar_path)?;
    let mut ar = tar::Archive::new(io::BufReader::new(f));
    let mut bytes = 0u64;
    for e in ar.entries()? {
        if progress.cancelled() {
            break;
        }
        let Ok(mut e) = e else { break };
        if e.header().entry_type() != tar::EntryType::Regular {
            continue;
        }
        let Ok(p) = e.path() else { continue };
        let rel = trace_core::case::sanitize_rel_path(&p.to_string_lossy());
        if rel.is_empty() {
            continue;
        }
        let out = dest.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if let Some(d) = out.parent() {
            fs::create_dir_all(d)?;
        }
        let mut w = fs::File::create(&out)?;
        bytes += io::copy(&mut e, &mut w)?;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn root_wrapping() {
        assert_eq!(
            as_root("su -c", "tar -cf - '/x'"),
            r"su -c 'tar -cf - '\''/x'\'''"
        );
        assert_eq!(as_root("adb root", "id"), "id");
    }
}
