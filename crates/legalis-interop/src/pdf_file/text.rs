//! Text strings and dates (ISO 32000-1, 7.9).

use chrono::{DateTime, NaiveDate, NaiveDateTime};

/// What the bytes 0x18 to 0x1f and 0x80 to 0xad stand for in
/// PDFDocEncoding; the others are as in Latin-1.
const LOW: &str = "\u{2d8}\u{2c7}\u{2c6}\u{2d9}\u{2dd}\u{2db}\u{2da}\u{2dc}";
const HIGH: &str = "\u{2022}\u{2020}\u{2021}\u{2026}\u{2014}\u{2013}\u{192}\u{2044}\u{2039}\
    \u{203a}\u{2212}\u{2030}\u{201e}\u{201c}\u{201d}\u{2018}\u{2019}\u{201a}\u{2122}\u{fb01}\
    \u{fb02}\u{141}\u{152}\u{160}\u{178}\u{17d}\u{131}\u{142}\u{153}\u{161}\u{17e}\u{fffd}\u{20ac}";

/// The text of a text string.
pub(crate) fn decode(bytes: &[u8]) -> String {
    let utf16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .filter_map(|pair| pair.try_into().ok().map(unit))
            .collect();
        String::from_utf16_lossy(&units)
    };
    let text = if let Some(rest) = bytes.strip_prefix(&[0xfe, 0xff]) {
        without_language(&utf16(rest, u16::from_be_bytes))
    } else if let Some(rest) = bytes.strip_prefix(&[0xff, 0xfe]) {
        // Not in the standard, but in files.
        without_language(&utf16(rest, u16::from_le_bytes))
    } else if let Some(rest) = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        without_language(&String::from_utf8_lossy(rest))
    } else {
        bytes.iter().map(|&b| character(b)).collect()
    };
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// The text of an XML document, whose encoding is a kind of Unicode.
pub(crate) fn decode_utf8(bytes: &[u8]) -> String {
    match bytes {
        [0xfe, 0xff, ..] | [0xff, 0xfe, ..] => decode(bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

fn character(byte: u8) -> char {
    let special = |table: &str, from: u8| table.chars().nth(usize::from(byte - from));
    match byte {
        0x18..=0x1f => special(LOW, 0x18),
        0x80..=0xa0 => special(HIGH, 0x80),
        0x7f | 0xad => None,
        _ => Some(char::from(byte)),
    }
    .unwrap_or(char::REPLACEMENT_CHARACTER)
}

/// `text` without the escape sequences that name a language.
fn without_language(text: &str) -> String {
    let mut parts = text.split('\u{1b}');
    let mut out = parts.next().unwrap_or_default().to_string();
    let mut inside = false;
    for part in parts {
        inside = !inside;
        if !inside {
            out.push_str(part);
        }
    }
    out
}

/// The text string for `text`.
pub(crate) fn encode(text: &str) -> Vec<u8> {
    if text
        .bytes()
        .all(|b| (b' '..=b'~').contains(&b) || matches!(b, b'\n' | b'\t'))
    {
        return text.as_bytes().to_vec();
    }
    let units = text.encode_utf16().flat_map(u16::to_be_bytes);
    [0xfe, 0xff].into_iter().chain(units).collect()
}

/// A date of a PDF file (`D:20240131120000+01'00'`) in ISO 8601, without
/// what it does not say; `None` when it is no date.
pub(crate) fn date_to_iso(date: &str) -> Option<String> {
    let date = date.trim();
    let date = date.strip_prefix("D:").unwrap_or(date);
    let digits = date
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(date.len());
    let (digits, zone) = date.split_at(digits);
    let part = |from: usize, to: usize| digits.get(from..to).filter(|_| digits.len() >= to);
    let year = part(0, 4)?;
    let Some(month) = part(4, 6) else {
        return Some(year.to_string());
    };
    let day = part(6, 8);
    NaiveDate::parse_from_str(&format!("{year}{month}{}", day.unwrap_or("01")), "%Y%m%d").ok()?;
    let Some(day) = day else {
        return Some(format!("{year}-{month}"));
    };
    let Some(hour) = part(8, 10) else {
        return Some(format!("{year}-{month}-{day}"));
    };
    let (minute, second) = (part(10, 12).unwrap_or("00"), part(12, 14).unwrap_or("00"));
    let offset: String = zone.chars().filter(char::is_ascii_digit).collect();
    let zone = match zone.chars().next() {
        None => String::new(),
        Some('Z') => "Z".to_string(),
        Some(sign @ ('+' | '-')) => format!(
            "{sign}{}:{}",
            offset.get(..2)?,
            offset.get(2..4).unwrap_or("00")
        ),
        Some(_) => return None,
    };
    let iso = format!("{year}-{month}-{day}T{hour}:{minute}:{second}{zone}");
    let valid = if zone.is_empty() {
        NaiveDateTime::parse_from_str(&iso, "%Y-%m-%dT%H:%M:%S").is_ok()
    } else {
        DateTime::parse_from_rfc3339(&iso).is_ok()
    };
    valid.then_some(iso)
}

/// The date of a PDF file for one in ISO 8601; `None` when it is no date.
pub(crate) fn date_from_iso(iso: &str) -> Option<String> {
    let iso = iso.trim();
    if let Ok(time) = DateTime::parse_from_rfc3339(iso) {
        let local = time.format("%Y%m%d%H%M%S");
        let minutes = time.offset().local_minus_utc() / 60;
        if minutes == 0 {
            return Some(format!("D:{local}Z"));
        }
        let (sign, minutes) = (if minutes < 0 { '-' } else { '+' }, minutes.abs());
        return Some(format!(
            "D:{local}{sign}{:02}'{:02}'",
            minutes / 60,
            minutes % 60
        ));
    }
    if let Ok(time) = NaiveDateTime::parse_from_str(iso, "%Y-%m-%dT%H:%M:%S%.f") {
        return Some(format!("D:{}", time.format("%Y%m%d%H%M%S")));
    }
    // A date may say no more than the year.
    let (missing, digits) = match iso.len() {
        4 => ("-01-01", "%Y"),
        7 => ("-01", "%Y%m"),
        _ => ("", "%Y%m%d"),
    };
    let date = NaiveDate::parse_from_str(&format!("{iso}{missing}"), "%Y-%m-%d").ok()?;
    Some(format!("D:{}", date.format(digits)))
}
