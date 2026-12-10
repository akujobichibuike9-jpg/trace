//! Lists the physical drives attached to this computer.

use serde::{Deserialize, Serialize};
use std::io;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriveInfo {
    /// Path to open: `\\.\PhysicalDrive2` on Windows, `/dev/sdb` on Linux.
    pub path: String,
    pub index: u32,
    pub model: String,
    pub serial: String,
    /// "NVMe", "SATA", "USB", "SD", "SAS", "RAID", "Virtual"…
    pub bus: String,
    pub removable: bool,
    /// Spinning disk? `None` when Windows does not know.
    pub rotational: Option<bool>,
    pub size: u64,
    pub sector_size: u32,
    /// Drive letters (Windows) or mount points (Linux) on this drive.
    pub volumes: Vec<String>,
}

/// Runs a PowerShell snippet and returns its standard output.
#[allow(dead_code)]
pub(crate) fn powershell(script: &str) -> io::Result<String> {
    let mut cmd = std::process::Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        script,
    ]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = cmd.output()?;
    if !out.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Bus names from Windows' STORAGE_BUS_TYPE, which PowerShell may print as
/// a number or a name depending on version.
#[allow(dead_code)]
fn bus_name(v: &serde_json::Value) -> String {
    let s = match v {
        serde_json::Value::Number(n) => match n.as_u64().unwrap_or(0) {
            1 => "SCSI",
            2 => "ATAPI",
            3 => "ATA",
            4 => "1394",
            6 => "Fibre Channel",
            7 => "USB",
            8 => "RAID",
            9 => "iSCSI",
            10 => "SAS",
            11 => "SATA",
            12 => "SD",
            13 => "MMC",
            15 => "Virtual",
            16 => "Storage Spaces",
            17 => "NVMe",
            _ => "Unknown",
        }
        .to_string(),
        serde_json::Value::String(s) => match s.as_str() {
            "1" | "2" | "3" | "4" | "6" | "7" | "8" | "9" | "10" | "11" | "12" | "13" | "15"
            | "16" | "17" => {
                return bus_name(&serde_json::Value::Number(s.parse::<u64>().unwrap().into()))
            }
            "File Backed Virtual" | "FileBackedVirtual" => "Virtual".into(),
            "MMC" => "SD".into(),
            o => o.to_string(),
        },
        _ => "Unknown".into(),
    };
    if s == "MMC" {
        "SD".into()
    } else {
        s
    }
}

#[cfg(windows)]
pub fn list_drives() -> io::Result<Vec<DriveInfo>> {
    use serde_json::Value;
    let script = r#"
$ErrorActionPreference='SilentlyContinue'
$d = @(Get-Disk | Select-Object Number,FriendlyName,SerialNumber,@{n='Bus';e={"$($_.BusType)"}},Size,LogicalSectorSize)
$p = @(Get-PhysicalDisk | Select-Object DeviceId,@{n='Media';e={"$($_.MediaType)"}})
$v = @(Get-Partition | Where-Object { $_.DriveLetter } | Select-Object DiskNumber,@{n='Letter';e={"$($_.DriveLetter)"}})
@{disks=$d;phys=$p;parts=$v} | ConvertTo-Json -Depth 4 -Compress
"#;
    let out = powershell(script)?;
    let j: Value = serde_json::from_str(out.trim())
        .map_err(|e| io::Error::other(format!("could not read drive list: {e}")))?;
    let arr = |k: &str| -> Vec<Value> {
        match &j[k] {
            Value::Array(a) => a.clone(),
            Value::Null => vec![],
            v => vec![v.clone()],
        }
    };
    let s = |v: &Value| -> String {
        match v {
            Value::String(s) => s.trim().to_string(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        }
    };
    let n = |v: &Value| -> u64 {
        v.as_u64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            .unwrap_or(0)
    };
    let phys = arr("phys");
    let parts = arr("parts");
    let mut out = vec![];
    for d in arr("disks") {
        let idx = n(&d["Number"]) as u32;
        let media = phys
            .iter()
            .find(|p| n(&p["DeviceId"]) as u32 == idx)
            .map(|p| s(&p["Media"]))
            .unwrap_or_default();
        let rotational = match media.as_str() {
            "HDD" | "3" => Some(true),
            "SSD" | "4" | "SCM" | "5" => Some(false),
            _ => None,
        };
        let bus = bus_name(&d["Bus"]);
        let volumes: Vec<String> = parts
            .iter()
            .filter(|p| n(&p["DiskNumber"]) as u32 == idx)
            .map(|p| format!("{}:", s(&p["Letter"])))
            .collect();
        out.push(DriveInfo {
            path: format!(r"\\.\PhysicalDrive{idx}"),
            index: idx,
            model: s(&d["FriendlyName"]),
            serial: s(&d["SerialNumber"]),
            removable: matches!(bus.as_str(), "USB" | "SD" | "1394"),
            rotational: if bus == "SD" { Some(false) } else { rotational },
            bus,
            size: n(&d["Size"]),
            sector_size: (n(&d["LogicalSectorSize"]) as u32).max(512),
            volumes,
        });
    }
    out.sort_by_key(|d| d.index);
    Ok(out)
}

#[cfg(not(windows))]
pub fn list_drives() -> io::Result<Vec<DriveInfo>> {
    use std::fs;
    let read = |p: String| {
        fs::read_to_string(p)
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };
    let mounts = fs::read_to_string("/proc/mounts").unwrap_or_default();
    let mut out = vec![];
    let mut names: Vec<String> = fs::read_dir("/sys/block")?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    for (i, name) in names.into_iter().enumerate() {
        if ["loop", "ram", "zram", "dm-", "sr", "md", "nbd"]
            .iter()
            .any(|p| name.starts_with(p))
        {
            continue;
        }
        let base = format!("/sys/block/{name}");
        let size = read(format!("{base}/size")).parse::<u64>().unwrap_or(0) * 512;
        if size == 0 {
            continue;
        }
        let link = fs::read_link(format!("{base}/device"))
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let real = fs::canonicalize(&base)
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let bus = if name.starts_with("nvme") {
            "NVMe"
        } else if name.starts_with("mmcblk") {
            "SD"
        } else if real.contains("/usb") || link.contains("usb") {
            "USB"
        } else if name.starts_with("vd") || name.starts_with("xvd") {
            "Virtual"
        } else {
            "SATA"
        };
        let model = format!(
            "{} {}",
            read(format!("{base}/device/vendor")),
            read(format!("{base}/device/model"))
        )
        .trim()
        .to_string();
        let serial = [
            read(format!("{base}/device/serial")),
            read(format!("{base}/serial")),
        ]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or_default();
        let dev = format!("/dev/{name}");
        let volumes = mounts
            .lines()
            .filter_map(|l| {
                let mut it = l.split_whitespace();
                let (d, m) = (it.next()?, it.next()?);
                d.starts_with(&dev).then(|| m.to_string())
            })
            .collect();
        out.push(DriveInfo {
            path: dev,
            index: i as u32,
            model,
            serial,
            bus: bus.into(),
            removable: read(format!("{base}/removable")) == "1" || bus == "USB" || bus == "SD",
            rotational: match read(format!("{base}/queue/rotational")).as_str() {
                "1" => Some(true),
                "0" => Some(false),
                _ => None,
            },
            size,
            sector_size: read(format!("{base}/queue/logical_block_size"))
                .parse()
                .unwrap_or(512),
            volumes,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bus_names() {
        assert_eq!(bus_name(&serde_json::json!(17)), "NVMe");
        assert_eq!(bus_name(&serde_json::json!("7")), "USB");
        assert_eq!(bus_name(&serde_json::json!("SATA")), "SATA");
        assert_eq!(bus_name(&serde_json::json!("MMC")), "SD");
    }
}
