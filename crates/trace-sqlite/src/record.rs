//! SQLite record format: varints, serial types and values.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Value {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl Value {
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Integer(i) => Some(*i),
            Value::Real(f) => Some(*f as i64),
            Value::Text(s) => s.trim().parse().ok(),
            _ => None,
        }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Integer(i) => Some(*i as f64),
            Value::Real(f) => Some(*f),
            Value::Text(s) => s.trim().parse().ok(),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Text(s) => Some(s),
            _ => None,
        }
    }
    /// Text, or a lossy rendering of other types ("" for NULL).
    pub fn text(&self) -> String {
        match self {
            Value::Null => String::new(),
            Value::Integer(i) => i.to_string(),
            Value::Real(f) => f.to_string(),
            Value::Text(s) => s.clone(),
            Value::Blob(b) => match std::str::from_utf8(b) {
                Ok(s) if s.chars().all(|c| !c.is_control() || c.is_whitespace()) => s.to_string(),
                _ => format!("<{} bytes>", b.len()),
            },
        }
    }
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }
    /// Stable key for de-duplication.
    pub(crate) fn key(&self, out: &mut Vec<u8>) {
        match self {
            Value::Null => out.push(0),
            Value::Integer(i) => {
                out.push(1);
                out.extend_from_slice(&i.to_le_bytes());
            }
            Value::Real(f) => {
                out.push(2);
                out.extend_from_slice(&f.to_bits().to_le_bytes());
            }
            Value::Text(s) => {
                out.push(3);
                out.extend_from_slice(&(s.len() as u32).to_le_bytes());
                out.extend_from_slice(s.as_bytes());
            }
            Value::Blob(b) => {
                out.push(4);
                out.extend_from_slice(&(b.len() as u32).to_le_bytes());
                out.extend_from_slice(b);
            }
        }
    }
}

/// Reads a varint at `p`: (value, length).
pub fn varint(b: &[u8], p: usize) -> Option<(u64, usize)> {
    let mut v: u64 = 0;
    for i in 0..9 {
        let c = *b.get(p + i)?;
        if i == 8 {
            return Some(((v << 8) | c as u64, 9));
        }
        v = (v << 7) | (c & 0x7F) as u64;
        if c & 0x80 == 0 {
            return Some((v, i + 1));
        }
    }
    None
}

pub fn varint_len(v: u64) -> usize {
    if v > 0x00FF_FFFF_FFFF_FFFF {
        return 9;
    }
    let mut n = 1;
    let mut x = v >> 7;
    while x > 0 {
        n += 1;
        x >>= 7;
    }
    n
}

/// Bytes of content for a serial type, or None if the type is invalid.
pub fn serial_len(t: u64) -> Option<usize> {
    Some(match t {
        0 | 8 | 9 => 0,
        1 => 1,
        2 => 2,
        3 => 3,
        4 => 4,
        5 => 6,
        6 | 7 => 8,
        10 | 11 => return None,
        n if n >= 12 => ((n - 12) / 2) as usize,
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
}

/// Decodes one value. Returns None for text that is not valid in `enc`.
pub fn decode(t: u64, b: &[u8], enc: Encoding) -> Option<Value> {
    let int = |n: usize| -> i64 {
        let mut v: i64 = if b[0] & 0x80 != 0 { -1 } else { 0 };
        for &c in &b[..n] {
            v = (v << 8) | c as i64;
        }
        v
    };
    Some(match t {
        0 => Value::Null,
        1 => Value::Integer(int(1)),
        2 => Value::Integer(int(2)),
        3 => Value::Integer(int(3)),
        4 => Value::Integer(int(4)),
        5 => Value::Integer(int(6)),
        6 => Value::Integer(int(8)),
        7 => {
            let f = f64::from_bits(u64::from_be_bytes(b[..8].try_into().ok()?));
            Value::Real(f)
        }
        8 => Value::Integer(0),
        9 => Value::Integer(1),
        n if n >= 12 && n % 2 == 0 => Value::Blob(b.to_vec()),
        n if n >= 13 => Value::Text(match enc {
            Encoding::Utf8 => String::from_utf8(b.to_vec()).ok()?,
            Encoding::Utf16Le | Encoding::Utf16Be => {
                if b.len() % 2 != 0 {
                    return None;
                }
                let u: Vec<u16> = b
                    .chunks_exact(2)
                    .map(|c| {
                        if enc == Encoding::Utf16Le {
                            u16::from_le_bytes([c[0], c[1]])
                        } else {
                            u16::from_be_bytes([c[0], c[1]])
                        }
                    })
                    .collect();
                String::from_utf16(&u).ok()?
            }
        }),
        _ => return None,
    })
}

/// Parses a complete record (header + body) from `b`.
/// Returns (values, bytes used). `max_cols` bounds the column count.
pub fn parse_record(b: &[u8], enc: Encoding, max_cols: usize) -> Option<(Vec<Value>, usize)> {
    let (h, hl) = varint(b, 0)?;
    let h = h as usize;
    if h < hl || h > b.len() || h > 4096 {
        return None;
    }
    let mut types = vec![];
    let mut p = hl;
    while p < h {
        let (t, l) = varint(b, p)?;
        p += l;
        types.push(t);
        if types.len() > max_cols {
            return None;
        }
    }
    if p != h {
        return None;
    }
    decode_body(b, h, &types, enc)
}

pub fn decode_body(
    b: &[u8],
    start: usize,
    types: &[u64],
    enc: Encoding,
) -> Option<(Vec<Value>, usize)> {
    let mut p = start;
    let mut vals = Vec::with_capacity(types.len());
    for &t in types {
        let n = serial_len(t)?;
        if p + n > b.len() {
            return None;
        }
        vals.push(decode(t, &b[p..p + n], enc)?);
        p += n;
    }
    Some((vals, p))
}

/// Is this text plausibly real (not random bytes that happen to be UTF-8)?
pub fn plausible_text(s: &str) -> bool {
    if s.is_empty() {
        return true;
    }
    let mut bad = 0usize;
    let mut n = 0usize;
    for c in s.chars() {
        n += 1;
        if (c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
            || c == '\u{FFFD}'
            || ('\u{E000}'..='\u{F8FF}').contains(&c)
        {
            bad += 1;
        }
    }
    bad * 10 <= n
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn varints() {
        for v in [0u64, 127, 128, 16383, 16384, 1 << 40, u64::MAX] {
            // Encode the SQLite way and read it back.
            let mut buf = vec![];
            if v > 0x00FF_FFFF_FFFF_FFFF {
                let mut x = v >> 8;
                let mut tmp = vec![];
                for _ in 0..8 {
                    tmp.push((x & 0x7F) as u8 | 0x80);
                    x >>= 7;
                }
                tmp.reverse();
                buf.extend(tmp);
                buf.push(v as u8);
            } else {
                let mut tmp = vec![(v & 0x7F) as u8];
                let mut x = v >> 7;
                while x > 0 {
                    tmp.push((x & 0x7F) as u8 | 0x80);
                    x >>= 7;
                }
                tmp.reverse();
                buf.extend(tmp);
            }
            assert_eq!(varint(&buf, 0), Some((v, buf.len())), "{v}");
            assert_eq!(varint_len(v), buf.len());
        }
    }
}
