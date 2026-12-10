//! Drive health.
//!
//! * S.M.A.R.T. for SATA, NVMe and most USB drives, read with the bundled
//!   `smartctl` (smartmontools) in JSON mode;
//! * a health score with plain-language reasons;
//! * a read-only surface scan that times every block (heat map);
//! * a small temperature history kept between runs.

pub mod surface;
pub mod templog;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("smartctl not found (it ships in Trace's tools folder)")]
    NoSmartctl,
    #[error("smartctl: {0}")]
    Smartctl(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// A device as `smartctl --scan-open` reports it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartDevice {
    /// "/dev/sda", "/dev/nvme0" (smartctl's names, also on Windows).
    pub name: String,
    /// "ata", "sat", "nvme", "scsi", "usbjmicron"…
    pub dev_type: String,
    pub info: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attribute {
    pub id: u32,
    pub name: String,
    pub value: u32,
    pub worst: u32,
    pub threshold: u32,
    pub raw: u64,
    pub raw_string: String,
    pub failing_now: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NvmeHealth {
    pub percentage_used: u32,
    pub available_spare: u32,
    pub media_errors: u64,
    pub unsafe_shutdowns: u64,
    pub data_units_written: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriveHealth {
    pub device: String,
    pub model: String,
    pub serial: String,
    pub firmware: String,
    /// "ATA", "NVMe", "SCSI".
    pub protocol: String,
    pub capacity: u64,
    /// RPM; 0 = SSD; None = not reported.
    pub rotation_rate: Option<u32>,
    pub smart_passed: Option<bool>,
    pub temperature: Option<i64>,
    pub power_on_hours: Option<u64>,
    pub power_cycles: Option<u64>,
    pub attributes: Vec<Attribute>,
    pub nvme: Option<NvmeHealth>,
    pub bytes_written: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Good,
    Watch,
    Critical,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Assessment {
    /// 0..=100.
    pub health: u32,
    pub level: Level,
    pub verdict: String,
    pub reasons: Vec<String>,
    pub temperature_warning: bool,
}

/// Path to `smartctl` (bundled tools folder, next to the program, or PATH).
pub fn smartctl() -> Option<PathBuf> {
    let exe = if cfg!(windows) {
        "smartctl.exe"
    } else {
        "smartctl"
    };
    let mut dirs: Vec<PathBuf> = vec![];
    if let Ok(t) = std::env::var("TRACE_TOOLS") {
        dirs.push(t.into());
    }
    if let Ok(me) = std::env::current_exe() {
        if let Some(d) = me.parent() {
            dirs.push(d.join("tools"));
            dirs.push(d.to_path_buf());
        }
    }
    if let Some(p) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&p));
    }
    if cfg!(not(windows)) {
        dirs.extend(["/usr/sbin", "/usr/local/sbin", "/sbin"].map(PathBuf::from));
    }
    dirs.into_iter().map(|d| d.join(exe)).find(|p| p.is_file())
}

fn run_smartctl(args: &[&str]) -> Result<Value, Error> {
    let bin = smartctl().ok_or(Error::NoSmartctl)?;
    let mut cmd = Command::new(bin);
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output()?;
    // smartctl's exit code is a bit mask of drive conditions, so a
    // non-zero code is normal; the JSON says what happened.
    let v: Value = serde_json::from_slice(&out.stdout)
        .map_err(|_| Error::Smartctl(String::from_utf8_lossy(&out.stderr).trim().to_string()))?;
    let code = out.status.code().unwrap_or(0);
    if code & 0b11 != 0 {
        let msg = v["smartctl"]["messages"]
            .as_array()
            .and_then(|m| {
                m.iter()
                    .filter_map(|x| x["string"].as_str())
                    .next()
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "could not open device (run as administrator)".into());
        return Err(Error::Smartctl(msg));
    }
    Ok(v)
}

/// Drives smartctl can talk to.
pub fn scan_devices() -> Result<Vec<SmartDevice>, Error> {
    let v = run_smartctl(&["--scan-open", "-j"])?;
    Ok(v["devices"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|d| SmartDevice {
                    name: d["name"].as_str().unwrap_or("").to_string(),
                    dev_type: d["type"].as_str().unwrap_or("").to_string(),
                    info: d["info_name"].as_str().unwrap_or("").to_string(),
                })
                .filter(|d| !d.name.is_empty())
                .collect()
        })
        .unwrap_or_default())
}

pub fn read_smart(dev: &SmartDevice) -> Result<DriveHealth, Error> {
    let mut args = vec!["-a", "-j"];
    if !dev.dev_type.is_empty() {
        args.extend(["-d", dev.dev_type.as_str()]);
    }
    args.push(&dev.name);
    let v = run_smartctl(&args)?;
    Ok(parse(&dev.name, &v))
}

/// Builds `DriveHealth` from `smartctl -a -j` output.
pub fn parse(device: &str, v: &Value) -> DriveHealth {
    let s = |p: &Value| p.as_str().unwrap_or("").trim().to_string();
    let attributes: Vec<Attribute> = v["ata_smart_attributes"]["table"]
        .as_array()
        .map(|t| {
            t.iter()
                .map(|a| Attribute {
                    id: a["id"].as_u64().unwrap_or(0) as u32,
                    name: s(&a["name"]).replace('_', " "),
                    value: a["value"].as_u64().unwrap_or(0) as u32,
                    worst: a["worst"].as_u64().unwrap_or(0) as u32,
                    threshold: a["thresh"].as_u64().unwrap_or(0) as u32,
                    raw: a["raw"]["value"].as_u64().unwrap_or(0),
                    raw_string: s(&a["raw"]["string"]),
                    failing_now: a["when_failed"].as_str() == Some("now"),
                })
                .collect()
        })
        .unwrap_or_default();
    let nv = &v["nvme_smart_health_information_log"];
    let nvme = nv.is_object().then(|| NvmeHealth {
        percentage_used: nv["percentage_used"].as_u64().unwrap_or(0) as u32,
        available_spare: nv["available_spare"].as_u64().unwrap_or(100) as u32,
        media_errors: nv["media_errors"].as_u64().unwrap_or(0),
        unsafe_shutdowns: nv["unsafe_shutdowns"].as_u64().unwrap_or(0),
        data_units_written: nv["data_units_written"].as_u64().unwrap_or(0),
    });
    let raw = |id: u32| attributes.iter().find(|a| a.id == id).map(|a| a.raw);
    // ATA temperature raw values often pack min/max into the upper bytes.
    let temperature = v["temperature"]["current"]
        .as_i64()
        .or_else(|| raw(194).or(raw(190)).map(|r| (r & 0xFF) as i64));
    let bytes_written = match &nvme {
        Some(n) => Some(n.data_units_written * 512_000),
        None => raw(241).map(|lbas| lbas * v["logical_block_size"].as_u64().unwrap_or(512)),
    };
    DriveHealth {
        device: device.to_string(),
        model: s(&v["model_name"]),
        serial: s(&v["serial_number"]),
        firmware: s(&v["firmware_version"]),
        protocol: s(&v["device"]["protocol"]),
        capacity: v["user_capacity"]["bytes"]
            .as_u64()
            .or_else(|| v["nvme_total_capacity"].as_u64())
            .unwrap_or(0),
        rotation_rate: v["rotation_rate"]
            .as_u64()
            .map(|r| r as u32)
            .or(if nvme.is_some() { Some(0) } else { None }),
        smart_passed: v["smart_status"]["passed"].as_bool(),
        temperature,
        power_on_hours: v["power_on_time"]["hours"].as_u64().or_else(|| raw(9)),
        power_cycles: v["power_cycle_count"].as_u64().or_else(|| raw(12)),
        attributes,
        nvme,
        bytes_written,
    }
}

/// Health score with reasons, from S.M.A.R.T. data alone.
pub fn assess(h: &DriveHealth) -> Assessment {
    let mut score: i64 = 100;
    let mut reasons = vec![];
    let raw = |id: u32| {
        h.attributes
            .iter()
            .find(|a| a.id == id)
            .map(|a| a.raw)
            .unwrap_or(0)
    };
    let plural = |n: u64, one: &str, many: &str| {
        if n == 1 {
            format!("1 {one}")
        } else {
            format!("{n} {many}")
        }
    };

    if h.smart_passed == Some(false) {
        score = score.min(5);
        reasons.push("The drive's own self-assessment reports FAILING".into());
    }
    for a in h.attributes.iter().filter(|a| a.failing_now) {
        score = score.min(10);
        reasons.push(format!("{} is below its failure threshold", a.name));
    }
    let realloc = raw(5);
    if realloc > 0 {
        score -= (5 + realloc as i64 * 2).min(40);
        reasons.push(plural(realloc, "reallocated sector", "reallocated sectors"));
    }
    let pending = raw(197);
    if pending > 0 {
        score -= (5 + pending as i64 * 3).min(40);
        reasons.push(plural(
            pending,
            "sector pending reallocation",
            "sectors pending reallocation",
        ));
    }
    let offline = raw(198);
    if offline > 0 {
        score -= (10 + offline as i64 * 3).min(40);
        reasons.push(plural(
            offline,
            "uncorrectable sector",
            "uncorrectable sectors",
        ));
    }
    let reported = raw(187);
    if reported > 0 {
        score -= (reported as i64 * 2).min(20);
        reasons.push(plural(
            reported,
            "reported uncorrectable error",
            "reported uncorrectable errors",
        ));
    }
    let spin_retry = raw(10);
    if spin_retry > 0 && h.rotation_rate.unwrap_or(1) != 0 {
        score -= 10;
        reasons.push(plural(spin_retry, "spin-up retry", "spin-up retries"));
    }
    if raw(199) > 0 {
        reasons.push(format!(
            "{} interface CRC errors (often a loose or faulty cable)",
            raw(199)
        ));
    }
    // SATA SSD wear indicators (normalised value counts down from 100).
    for id in [177u32, 231, 233, 202] {
        if let Some(a) = h.attributes.iter().find(|a| a.id == id) {
            if h.rotation_rate == Some(0) && a.value > 0 && a.value <= 100 {
                let used = 100 - a.value as i64;
                if used >= 90 {
                    score -= 30;
                    reasons.push(format!("{used}% of rated write endurance used"));
                } else if used >= 70 {
                    score -= 10;
                    reasons.push(format!("{used}% of rated write endurance used"));
                }
                break;
            }
        }
    }
    if let Some(n) = &h.nvme {
        if n.percentage_used >= 100 {
            score -= 40;
            reasons.push(format!(
                "{}% of rated write endurance used",
                n.percentage_used
            ));
        } else if n.percentage_used >= 80 {
            score -= 15;
            reasons.push(format!(
                "{}% of rated write endurance used",
                n.percentage_used
            ));
        }
        if n.available_spare <= 10 {
            score -= 40;
            reasons.push(format!("only {}% spare blocks left", n.available_spare));
        }
        if n.media_errors > 0 {
            score -= (10 + n.media_errors as i64).min(40);
            reasons.push(plural(n.media_errors, "media error", "media errors"));
        }
    }
    let limit = temperature_limit(h);
    let hot = h.temperature.is_some_and(|t| t >= limit);
    if hot {
        score -= 5;
        reasons.push(format!("running hot ({}°C)", h.temperature.unwrap_or(0)));
    }
    let health = score.clamp(0, 100) as u32;
    let level = if health >= 90 {
        Level::Good
    } else if health >= 50 {
        Level::Watch
    } else {
        Level::Critical
    };
    let verdict = match level {
        Level::Good => "Healthy.",
        Level::Watch => "Watch this drive.",
        Level::Critical => "Back up now: this drive is failing.",
    }
    .to_string();
    Assessment {
        health,
        level,
        verdict,
        reasons,
        temperature_warning: hot,
    }
}

/// Temperature that counts as running hot.
pub fn temperature_limit(h: &DriveHealth) -> i64 {
    if h.nvme.is_some() {
        70
    } else if h.rotation_rate == Some(0) {
        65
    } else {
        55
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_scores_a_worn_hdd() {
        let j = serde_json::json!({
            "model_name": "WDC WD20EZAZ", "serial_number": "WD-WX12", "firmware_version": "80.00A80",
            "device": {"protocol": "ATA"}, "user_capacity": {"bytes": 2000398934016u64}, "rotation_rate": 5400,
            "smart_status": {"passed": true}, "temperature": {"current": 38}, "power_on_time": {"hours": 18402}, "power_cycle_count": 1903,
            "ata_smart_attributes": {"table": [
                {"id": 5, "name": "Reallocated_Sector_Ct", "value": 199, "worst": 199, "thresh": 140, "raw": {"value": 8, "string": "8"}},
                {"id": 197, "name": "Current_Pending_Sector", "value": 200, "worst": 200, "thresh": 0, "raw": {"value": 2, "string": "2"}}
            ]}
        });
        let h = parse("/dev/sda", &j);
        assert_eq!(
            (
                h.temperature,
                h.power_on_hours,
                h.attributes[0].name.as_str()
            ),
            (Some(38), Some(18402), "Reallocated Sector Ct")
        );
        let a = assess(&h);
        assert_eq!(a.level, Level::Watch);
        assert_eq!(
            a.reasons,
            vec!["8 reallocated sectors", "2 sectors pending reallocation"]
        );
    }

    #[test]
    fn healthy_nvme() {
        let j = serde_json::json!({"model_name": "SSD", "device": {"protocol": "NVMe"}, "smart_status": {"passed": true}, "temperature": {"current": 44},
            "nvme_smart_health_information_log": {"percentage_used": 3, "available_spare": 100, "media_errors": 0, "unsafe_shutdowns": 27, "data_units_written": 1000}});
        let h = parse("/dev/nvme0", &j);
        assert_eq!(
            (h.rotation_rate, h.bytes_written),
            (Some(0), Some(512_000_000))
        );
        let a = assess(&h);
        assert_eq!((a.health, a.level), (100, Level::Good));
    }
}
