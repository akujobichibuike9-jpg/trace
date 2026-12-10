//! The evidence model: one `EvidenceItem` per file, message, call, contact,
//! location, web visit, note or database record that Trace finds.

use crate::hash::Digests;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    File,
    Message,
    Call,
    Contact,
    Location,
    WebVisit,
    Note,
    Record,
}

impl ItemKind {
    pub fn label(self) -> &'static str {
        match self {
            ItemKind::File => "File",
            ItemKind::Message => "Message",
            ItemKind::Call => "Call",
            ItemKind::Contact => "Contact",
            ItemKind::Location => "Location",
            ItemKind::WebVisit => "Web visit",
            ItemKind::Note => "Note",
            ItemKind::Record => "Record",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    /// Present and in use on the source.
    Live,
    /// Deleted, recovered from file system records or database free space.
    Deleted,
    /// Found by signature carving; original name and location unknown.
    Carved,
    /// Deleted and only partly recoverable (some data overwritten).
    Partial,
}

impl ItemState {
    pub fn label(self) -> &'static str {
        match self {
            ItemState::Live => "Live",
            ItemState::Deleted => "Deleted",
            ItemState::Carved => "Carved",
            ItemState::Partial => "Partial",
        }
    }
}

/// Where an item came from, precisely enough to find it again.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Provenance {
    /// Source device or image ("Pixel 7", "PhysicalDrive2.img").
    pub source: String,
    /// Path inside the source (file system path or extracted file).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Byte offset inside the source or file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    /// How it was found: "MFT record 1234", "freeblock, page 40 offset 812 · message".
    #[serde(default)]
    pub detail: String,
}

/// A copy of the item's bytes stored in the case folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileRef {
    /// Path relative to the case folder, with forward slashes.
    pub path: String,
    pub digests: Digests,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceItem {
    /// `<case id>-<6-digit number>`, assigned when added to a case.
    #[serde(default)]
    pub id: String,
    pub kind: ItemKind,
    pub state: ItemState,
    /// App or engine that produced it: "WhatsApp", "SMS", "Deep scan".
    pub app: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<DateTime<Utc>>,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
    pub provenance: Provenance,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<FileRef>,
    /// 0..=100: how sure Trace is that the item is genuine and complete.
    pub confidence: u8,
}

impl EvidenceItem {
    pub fn new(
        kind: ItemKind,
        state: ItemState,
        app: impl Into<String>,
        title: impl Into<String>,
    ) -> Self {
        Self {
            id: String::new(),
            kind,
            state,
            app: app.into(),
            timestamp: None,
            title: title.into(),
            body: String::new(),
            fields: BTreeMap::new(),
            provenance: Provenance::default(),
            file: None,
            confidence: 100,
        }
    }

    pub fn body(mut self, b: impl Into<String>) -> Self {
        self.body = b.into();
        self
    }
    pub fn at(mut self, t: Option<DateTime<Utc>>) -> Self {
        self.timestamp = t;
        self
    }
    /// Adds a field; empty values are skipped.
    pub fn field(mut self, k: &str, v: impl Into<String>) -> Self {
        let v = v.into();
        if !v.trim().is_empty() {
            self.fields.insert(k.to_string(), v);
        }
        self
    }
    pub fn source(
        mut self,
        source: impl Into<String>,
        path: Option<String>,
        detail: impl Into<String>,
    ) -> Self {
        self.provenance = Provenance {
            source: source.into(),
            path,
            offset: None,
            detail: detail.into(),
        };
        self
    }
    pub fn offset(mut self, o: u64) -> Self {
        self.provenance.offset = Some(o);
        self
    }
    pub fn confidence(mut self, c: u8) -> Self {
        self.confidence = c.min(100);
        self
    }
    pub fn with_file(mut self, f: FileRef) -> Self {
        self.file = Some(f);
        self
    }

    /// Anything that is not live (deleted, carved, partial).
    pub fn is_deleted(&self) -> bool {
        self.state != ItemState::Live
    }

    /// Latitude/longitude from `fields`, if present and sane.
    pub fn coordinates(&self) -> Option<(f64, f64)> {
        let lat: f64 = self.fields.get("latitude")?.trim().parse().ok()?;
        let lon: f64 = self.fields.get("longitude")?.trim().parse().ok()?;
        let ok = lat.is_finite()
            && lon.is_finite()
            && lat.abs() <= 90.0
            && lon.abs() <= 180.0
            && !(lat == 0.0 && lon == 0.0);
        ok.then_some((lat, lon))
    }
}
