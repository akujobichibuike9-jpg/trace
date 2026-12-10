//! Files rather than databases: the Android trash, thumbnail caches and
//! photo GPS positions from EXIF.

use super::Ctx;
use chrono::{DateTime, NaiveDateTime, TimeZone, Utc};
use std::io;
use std::path::Path;
use trace_core::{EvidenceItem, ItemKind, ItemState};

const IMAGE_EXT: [&str; 9] = [
    "jpg", "jpeg", "heic", "heif", "tif", "tiff", "dng", "png", "webp",
];

#[derive(Debug, Clone, PartialEq)]
pub struct PhotoGps {
    pub latitude: f64,
    pub longitude: f64,
    pub taken: Option<DateTime<Utc>>,
    pub camera: String,
}

/// GPS position and capture time from a photo's EXIF data.
pub fn photo_gps(path: &Path) -> Option<PhotoGps> {
    use exif::{In, Tag, Value};
    let f = std::fs::File::open(path).ok()?;
    if f.metadata().ok()?.len() > 400 << 20 {
        return None;
    }
    let ex = exif::Reader::new()
        .read_from_container(&mut io::BufReader::new(f))
        .ok()?;
    let coord = |t: Tag, r: Tag| -> Option<f64> {
        let f = ex.get_field(t, In::PRIMARY)?;
        let Value::Rational(v) = &f.value else {
            return None;
        };
        if v.len() < 3 {
            return None;
        }
        let d = v[0].to_f64() + v[1].to_f64() / 60.0 + v[2].to_f64() / 3600.0;
        let neg = ex
            .get_field(r, In::PRIMARY)
            .map(|x| x.display_value().to_string())
            .is_some_and(|s| s.starts_with('S') || s.starts_with('W'));
        Some(if neg { -d } else { d })
    };
    let lat = coord(Tag::GPSLatitude, Tag::GPSLatitudeRef)?;
    let lon = coord(Tag::GPSLongitude, Tag::GPSLongitudeRef)?;
    if !lat.is_finite()
        || !lon.is_finite()
        || lat.abs() > 90.0
        || lon.abs() > 180.0
        || (lat == 0.0 && lon == 0.0)
    {
        return None;
    }
    let ascii = |t: Tag| -> String {
        ex.get_field(t, In::PRIMARY)
            .and_then(|f| match &f.value {
                Value::Ascii(v) => v
                    .first()
                    .map(|s| String::from_utf8_lossy(s).trim().to_string()),
                _ => None,
            })
            .unwrap_or_default()
    };
    let when = [Tag::DateTimeOriginal, Tag::DateTime]
        .iter()
        .find_map(|&t| {
            let s = ascii(t);
            NaiveDateTime::parse_from_str(&s, "%Y:%m:%d %H:%M:%S")
                .ok()
                .map(|n| Utc.from_utc_datetime(&n))
        });
    let camera = format!("{} {}", ascii(Tag::Make), ascii(Tag::Model))
        .trim()
        .to_string();
    Some(PhotoGps {
        latitude: lat,
        longitude: lon,
        taken: when,
        camera,
    })
}

fn ext(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Android MediaStore trash: `.trashed-<expiry>-<original name>`, and
/// `.Trash` / `.trash` folders used by gallery apps.
fn trash_info(rel: &str, name: &str) -> Option<(String, Option<DateTime<Utc>>)> {
    let orig_name = rel.rsplit('/').next().unwrap_or(name);
    if let Some(rest) = orig_name.strip_prefix(".trashed-") {
        let (exp, orig) = rest.split_once('-').unwrap_or(("", rest));
        // Items stay in the trash for 30 days, so deletion ≈ expiry − 30 days.
        let deleted = exp
            .parse::<i64>()
            .ok()
            .and_then(trace_core::time::from_unix)
            .map(|t| t - chrono::Duration::days(30));
        return Some((orig.to_string(), deleted));
    }
    let lower = rel.to_ascii_lowercase();
    if lower.contains("/.trash/")
        || lower.contains("/.trash-")
        || lower.starts_with(".trash/")
        || lower.contains("/.recycle/")
        || lower.contains("/.recyclebin/")
    {
        return Some((orig_name.to_string(), None));
    }
    None
}

/// Returns true when the file was fully handled here.
pub(crate) fn handle(ctx: &mut Ctx, p: &Path, rel: &str, name: &str) -> io::Result<bool> {
    let src = ctx.opts.source.clone();
    if let Some((orig, deleted)) = trash_info(rel, name) {
        let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        let mut it = EvidenceItem::new(ItemKind::File, ItemState::Deleted, "Trash", orig.clone())
            .body(
                rel.rsplit_once('/')
                    .map(|(d, _)| d)
                    .unwrap_or("")
                    .to_string(),
            )
            .at(deleted)
            .field("size", size.to_string())
            .field(
                "deleted",
                deleted
                    .map(|d| d.format("%d %b %Y").to_string())
                    .unwrap_or_default(),
            )
            .source(&src, Some(rel.to_string()), "phone trash folder");
        if let Some(f) = ctx.file_ref(p) {
            it = it.with_file(f);
        }
        ctx.emit(it);
        if ctx.opts.exif && IMAGE_EXT.contains(&ext(name).as_str()) {
            if let Some(g) = photo_gps(p) {
                let mut l = gps_item(&src, rel, &orig, &g);
                l.state = ItemState::Deleted;
                ctx.emit(l);
            }
        }
        return Ok(true);
    }
    if name.starts_with(".thumbdata") {
        thumbdata(ctx, p, rel)?;
        return Ok(true);
    }
    if rel.to_ascii_lowercase().contains("/.thumbnails/") && IMAGE_EXT.contains(&ext(name).as_str())
    {
        let mut it = EvidenceItem::new(
            ItemKind::File,
            ItemState::Live,
            "Thumbnails",
            name.to_string(),
        )
        .body("thumbnail cache: the original photo may since have been deleted")
        .source(&src, Some(rel.to_string()), "thumbnail cache");
        it.timestamp = std::fs::metadata(p)
            .and_then(|m| m.modified())
            .ok()
            .map(DateTime::<Utc>::from);
        if let Some(f) = ctx.file_ref(p) {
            it = it.with_file(f);
        }
        ctx.emit(it);
        return Ok(true);
    }
    if ctx.opts.exif && IMAGE_EXT.contains(&ext(name).as_str()) {
        if let Some(g) = photo_gps(p) {
            ctx.emit(gps_item(
                &src,
                rel,
                rel.rsplit('/').next().unwrap_or(name),
                &g,
            ));
        }
        return Ok(true);
    }
    Ok(false)
}

fn gps_item(src: &str, rel: &str, name: &str, g: &PhotoGps) -> EvidenceItem {
    EvidenceItem::new(
        ItemKind::Location,
        ItemState::Live,
        "Photo GPS",
        format!("Photo taken · {name}"),
    )
    .at(g.taken)
    .field("latitude", format!("{:.6}", g.latitude))
    .field("longitude", format!("{:.6}", g.longitude))
    .field("camera", g.camera.clone())
    .field("file", rel.to_string())
    .source(src, Some(rel.to_string()), "EXIF GPS")
}

/// Old Android `.thumbdata` caches: many JPEG thumbnails back to back,
/// often of photos that have since been deleted.
fn thumbdata(ctx: &mut Ctx, p: &Path, rel: &str) -> io::Result<()> {
    let data = std::fs::read(p)?;
    let base = trace_core::case::sanitize_name(&rel.replace('/', "_"));
    let dir = ctx.opts.out_dir.join("thumbnails").join(base);
    let mut i = 0;
    let mut n = 0;
    while let Some(s) = find(&data, i, b"\xFF\xD8\xFF") {
        let Some(e) = find(&data, s + 3, b"\xFF\xD9") else {
            break;
        };
        let jpg = &data[s..e + 2];
        i = e + 2;
        if jpg.len() < 512 {
            continue;
        }
        n += 1;
        std::fs::create_dir_all(&dir)?;
        let out = dir.join(format!("{s:010x}.jpg"));
        std::fs::write(&out, jpg)?;
        let mut it = EvidenceItem::new(
            ItemKind::File,
            ItemState::Carved,
            "Thumbnails",
            format!(
                "Thumbnail {n} from {}",
                rel.rsplit('/').next().unwrap_or(rel)
            ),
        )
        .body("cached thumbnail; the original photo may since have been deleted")
        .source(
            &ctx.opts.source,
            Some(rel.to_string()),
            format!("thumbnail cache, offset {s}"),
        )
        .offset(s as u64)
        .confidence(90);
        if let Some(f) = ctx.file_ref(&out) {
            it = it.with_file(f);
        }
        ctx.emit(it);
    }
    Ok(())
}

fn find(h: &[u8], from: usize, n: &[u8]) -> Option<usize> {
    h.get(from..)?
        .windows(n.len())
        .position(|w| w == n)
        .map(|k| k + from)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trash_names() {
        let (n, d) = trash_info(
            "sdcard/DCIM/Camera/.trashed-1767225600-IMG_1234.jpg",
            ".trashed-1767225600-img_1234.jpg",
        )
        .unwrap();
        assert_eq!(n, "IMG_1234.jpg");
        assert_eq!(d.unwrap().format("%Y-%m-%d").to_string(), "2025-12-02");
        assert!(trash_info("sdcard/DCIM/Camera/IMG_1.jpg", "img_1.jpg").is_none());
        assert!(trash_info("sdcard/Pictures/.Trash/IMG_1.jpg", "img_1.jpg").is_some());
    }
}
