//! What an uploaded source file is, and its preview: gzip by its magic bytes, then the
//! format by its first bytes once uncompressed [M20], archives refused [A9].

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

use flate2::read::MultiGzDecoder;
use serde::de::{DeserializeSeed, SeqAccess, Visitor};
use serde_json::{Map, Value, json};
use tachyon_import::wxr;

use crate::ApiError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    Csv,
    Json,
    Ndjson,
    Wxr,
}

impl Format {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Csv => "csv",
            Self::Json => "json",
            Self::Ndjson => "ndjson",
            Self::Wxr => "wxr",
        }
    }
}

const GZIP: &[u8] = &[0x1f, 0x8b];
/// How much of a file, once uncompressed, the sniff reads.
const HEAD: usize = 8 * 1024;
/// How much of a file, once uncompressed, the preview reads.
const PREVIEW_BYTES: u64 = 8 << 20;
const PREVIEW_ROWS: usize = 5;
/// Objects a JSON preview takes its columns from.
const PREVIEW_KEYS_FROM: usize = 100;
/// Post types a WordPress export's preview counts apart; items of the rest count in
/// `otherTypes`, kept out of `counts` so no real post type can share its name.
const PREVIEW_TYPES: usize = 100;
/// The longest post type name a preview shows, in bytes.
const PREVIEW_TYPE_LEN: usize = 64;
const WXR_NAMESPACE: &[u8] = b"xmlns:wp=\"http://wordpress.org/export/";
const UTF8_BOM: &[u8] = &[0xef, 0xbb, 0xbf];

/// A 415 for an archive: zip, 7z, rar, xz, bzip2, zstd or tar.
fn archive(bytes: &[u8]) -> Result<(), ApiError> {
    let magic: [&[u8]; 8] = [
        b"PK\x03\x04",
        b"PK\x05\x06",
        b"PK\x07\x08",
        b"7z\xbc\xaf\x27\x1c",
        b"Rar!\x1a\x07",
        b"\xfd7zXZ\x00",
        b"BZh",
        b"\x28\xb5\x2f\xfd",
    ];
    let tar = bytes.get(257..262) == Some(b"ustar");
    if tar || magic.iter().any(|m| bytes.starts_with(m)) {
        return Err(ApiError::UnsupportedMediaType(
            "Archives can't be imported; upload the file itself.".into(),
        ));
    }
    Ok(())
}

/// The format of a file whose first bytes are `head`, and whether it's gzipped: gzip by its
/// magic bytes only, never by its name, then the format from the uncompressed start: a
/// WordPress export (`<rss` with the WXR namespace), `[` JSON, `{` NDJSON, else CSV.
pub(crate) fn sniff(head: &[u8]) -> Result<(Format, bool), ApiError> {
    archive(head)?;
    let gzip = head.starts_with(GZIP);
    let plain = match gzip {
        true => {
            let mut out = Vec::new();
            // A head cut off mid-stream ends in an error: what came before it is the start.
            let _ = MultiGzDecoder::new(head)
                .take(HEAD as u64)
                .read_to_end(&mut out);
            archive(&out)?;
            out
        }
        false => head.to_vec(),
    };
    let text = plain.strip_prefix(UTF8_BOM).unwrap_or(&plain);
    let first = text.iter().find(|b| !b.is_ascii_whitespace());
    let format = match first {
        None => {
            return Err(ApiError::Validation(vec![tachyon_core::FieldError {
                path: "file".into(),
                message: "This file is empty.".into(),
            }]));
        }
        Some(b'<') if contains(text, b"<rss") && contains(text, WXR_NAMESPACE) => Format::Wxr,
        Some(b'[') => Format::Json,
        Some(b'{') => Format::Ndjson,
        Some(_) => Format::Csv,
    };
    Ok((format, gzip))
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// The file at `path`, uncompressed when `gzip`.
fn open(path: &Path, gzip: bool) -> Result<Box<dyn Read>, ApiError> {
    let file = std::fs::File::open(path)
        .map_err(|e| ApiError::Internal(format!("can't read a spooled import: {e}")))?;
    Ok(match gzip {
        true => Box::new(MultiGzDecoder::new(BufReader::new(file))),
        false => Box::new(file),
    })
}

/// Reads a gzipped file through to its end, refusing it once it passes `cap` bytes
/// uncompressed (a decompression bomb) or turns out not to be gzip after all.
pub(crate) fn check_gzip(path: &Path, cap: u64) -> Result<(), ApiError> {
    let mut out = open(path, true)?.take(cap.saturating_add(1));
    let n = std::io::copy(&mut out, &mut std::io::sink()).map_err(|e| {
        ApiError::Validation(vec![tachyon_core::FieldError {
            path: "file".into(),
            message: format!("This file isn't valid gzip: {e}"),
        }])
    })?;
    if n > cap {
        return Err(ApiError::BodyTooLarge(format!(
            "This file is larger than {cap} bytes once uncompressed."
        )));
    }
    Ok(())
}

/// What a person sees before mapping: `{columns, rows}` with the first five rows. A CSV's
/// columns are its header and each row a list of cells in their order; JSON's columns are
/// the keys of its first 100 objects, in the order first seen, and each row an object.
/// A WordPress export's is its site and item counts by post type, from the whole file: a
/// gzipped one has passed `check_gzip` first.
pub(crate) fn preview(path: &Path, format: Format, gzip: bool) -> Result<Value, ApiError> {
    if format == Format::Wxr {
        return wxr_preview(BufReader::new(open(path, gzip)?));
    }
    let read = open(path, gzip)?.take(PREVIEW_BYTES);
    match format {
        Format::Csv => csv_preview(BufReader::new(read)),
        _ => json_preview(read, format),
    }
}

fn wxr_preview(read: impl BufRead) -> Result<Value, ApiError> {
    let mut site = wxr::Site::default();
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut other_types = 0u64;
    for item in wxr::Reader::new(read) {
        match item {
            Ok(wxr::Item::Site(s)) => site = s,
            Ok(wxr::Item::Post(p)) => {
                // The file names its post types, so both their number and length are capped.
                let mut key = p.post_type;
                key.truncate(key.floor_char_boundary(PREVIEW_TYPE_LEN));
                if counts.len() >= PREVIEW_TYPES && !counts.contains_key(&key) {
                    other_types += 1;
                } else {
                    *counts.entry(key).or_default() += 1
                }
            }
            Ok(_) => {}
            Err(e) => {
                return Err(ApiError::Validation(vec![tachyon_core::FieldError {
                    path: "file".into(),
                    message: format!("This WordPress export can't be read: {e}"),
                }]));
            }
        }
    }
    Ok(
        json!({"title": site.title, "baseUrl": site.base_site_url, "version": site.version,
        "counts": counts, "otherTypes": other_types}),
    )
}

fn csv_preview(mut read: impl BufRead) -> Result<Value, ApiError> {
    let buffered = read
        .fill_buf()
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    if buffered.starts_with(UTF8_BOM) {
        read.consume(UTF8_BOM.len());
    }
    let first_line = {
        let buffered = read
            .fill_buf()
            .map_err(|e| ApiError::Internal(e.to_string()))?;
        let end = buffered
            .iter()
            .position(|&b| b == b'\n')
            .unwrap_or(buffered.len());
        buffered[..end].to_vec()
    };
    // Whichever of `,` `;` and tab the header holds most, as Excel saves by locale.
    let delimiter = (*b",;\t")
        .into_iter()
        .max_by_key(|d| first_line.iter().filter(|b| *b == d).count())
        .filter(|d| first_line.contains(d))
        .unwrap_or(b',');
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delimiter)
        .from_reader(read);
    let cells = |r: &csv::ByteRecord| -> Vec<Value> {
        r.iter()
            .map(|c| Value::String(String::from_utf8_lossy(c).into_owned()))
            .collect()
    };
    let mut records = reader.byte_records();
    let columns = match records.next() {
        Some(Ok(r)) => cells(&r),
        _ => Vec::new(),
    };
    // A row cut off at the preview's end, or malformed, ends the preview: the import
    // itself reports it with its line.
    let rows: Vec<Value> = records
        .take(PREVIEW_ROWS)
        .map_while(Result::ok)
        .map(|r| Value::Array(cells(&r)))
        .collect();
    Ok(json!({"columns": columns, "rows": rows}))
}

/// Pushes each element of a JSON array into a list, up to its capacity, then stops reading.
struct Elements<'a>(&'a mut Vec<Value>);

impl<'de> DeserializeSeed<'de> for Elements<'_> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for Elements<'_> {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a JSON array")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while self.0.len() < PREVIEW_KEYS_FROM {
            match seq.next_element::<Value>()? {
                Some(v) => self.0.push(v),
                None => break,
            }
        }
        Ok(())
    }
}

fn json_preview(read: impl Read, format: Format) -> Result<Value, ApiError> {
    let mut objects = Vec::new();
    let failed = match format {
        Format::Json => {
            let mut de = serde_json::Deserializer::from_reader(read);
            // Stopping early leaves the array unclosed, which is an error once the first
            // objects are in: only one before any is the file's fault.
            Elements(&mut objects).deserialize(&mut de).err()
        }
        _ => {
            let stream = serde_json::Deserializer::from_reader(read).into_iter::<Value>();
            let mut failed = None;
            for v in stream.take(PREVIEW_KEYS_FROM) {
                match v {
                    Ok(v) => objects.push(v),
                    Err(e) => {
                        failed = Some(e);
                        break;
                    }
                }
            }
            failed
        }
    };
    if let (true, Some(e)) = (objects.is_empty(), failed) {
        return Err(ApiError::Validation(vec![tachyon_core::FieldError {
            path: "file".into(),
            message: format!("This file isn't JSON: {e}"),
        }]));
    }
    let mut columns: Vec<String> = Vec::new();
    for key in objects
        .iter()
        .filter_map(Value::as_object)
        .flat_map(Map::keys)
    {
        if !columns.contains(key) {
            columns.push(key.clone());
        }
    }
    objects.truncate(PREVIEW_ROWS);
    Ok(json!({"columns": columns, "rows": objects}))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn gz(bytes: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        e.write_all(bytes).unwrap();
        e.finish().unwrap()
    }

    fn format(head: &[u8]) -> Result<(Format, bool), u16> {
        sniff(head).map_err(|e| e.problem().0.as_u16())
    }

    #[test]
    fn sniff_reads_the_bytes_not_the_name() {
        let wxr = br#"<?xml version="1.0"?><rss version="2.0" xmlns:wp="http://wordpress.org/export/1.2/">"#;
        assert_eq!(format(wxr), Ok((Format::Wxr, false)));
        assert_eq!(format(b"<rss><channel>"), Ok((Format::Csv, false)));
        assert_eq!(
            format(b"\xef\xbb\xbf [{\"a\":1}]"),
            Ok((Format::Json, false))
        );
        assert_eq!(
            format(b"\n{\"a\":1}\n{\"a\":2}"),
            Ok((Format::Ndjson, false))
        );
        assert_eq!(format(b"title,price\nhi,1"), Ok((Format::Csv, false)));
        assert_eq!(format(&gz(b"[1]")), Ok((Format::Json, true)));
        assert_eq!(format(&gz(wxr)), Ok((Format::Wxr, true)));
        assert_eq!(format(b" \n\t"), Err(422));
    }

    #[test]
    fn archives_are_refused_by_their_magic() {
        for head in [
            &b"PK\x03\x04rest"[..],
            b"PK\x05\x06",
            b"7z\xbc\xaf\x27\x1crest",
            b"Rar!\x1a\x07\x00",
            b"\xfd7zXZ\x00",
            b"BZh91AY",
            b"\x28\xb5\x2f\xfd",
        ] {
            assert_eq!(format(head), Err(415), "{head:?}");
        }
        let mut tar = vec![0u8; 512];
        tar[257..262].copy_from_slice(b"ustar");
        assert_eq!(format(&tar), Err(415));
        assert_eq!(format(&gz(&tar)), Err(415), "a .tar.gz too");
    }

    fn preview_of(bytes: &[u8], f: Format) -> Value {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(bytes).unwrap();
        preview(file.path(), f, false).unwrap()
    }

    #[test]
    fn a_csv_preview_is_its_header_and_five_rows() {
        let p = preview_of(
            b"\xef\xbb\xbftitle;price\r\n\"a;1\";2\r\nb;3\r\nc;4\r\nd;5\r\ne;6\r\nf;7\r\n",
            Format::Csv,
        );
        assert_eq!(p["columns"], json!(["title", "price"]));
        assert_eq!(p["rows"].as_array().unwrap().len(), 5);
        assert_eq!(p["rows"][0], json!(["a;1", "2"]));
    }

    #[test]
    fn a_json_preview_takes_keys_from_the_first_objects() {
        let p = preview_of(br#"[{"a":1},{"b":2,"a":3},{"c":4}]"#, Format::Json);
        assert_eq!(p["columns"], json!(["a", "b", "c"]));
        assert_eq!(p["rows"].as_array().unwrap().len(), 3);
        let many: String = (0..200).map(|i| format!("{{\"k{i}\":1}}\n")).collect();
        let p = preview_of(many.as_bytes(), Format::Ndjson);
        assert_eq!(p["columns"].as_array().unwrap().len(), 100);
        assert_eq!(p["rows"].as_array().unwrap().len(), 5);
        let many = format!(
            "[{}]",
            (0..200)
                .map(|i| format!("{{\"k{i}\":1}}"))
                .collect::<Vec<_>>()
                .join(",")
        );
        let p = preview_of(many.as_bytes(), Format::Json);
        assert_eq!(p["columns"].as_array().unwrap().len(), 100);
    }

    #[test]
    fn a_wxr_preview_is_the_site_and_counts_by_type() {
        let xml = include_bytes!("../../../tachyon-import/tests/fixtures/small.xml");
        let want = json!({
            "title": "Harbour Notes",
            "baseUrl": "https://example.com",
            "version": "1.2",
            "counts": {"attachment": 4, "page": 5, "post": 10, "product": 1,
                "revision": 1, "wp_block": 1},
            "otherTypes": 0,
        });
        assert_eq!(preview_of(xml, Format::Wxr), want);
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&gz(xml)).unwrap();
        assert_eq!(preview(file.path(), Format::Wxr, true).unwrap(), want);

        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&xml[..xml.len() / 2]).unwrap();
        let e = preview(file.path(), Format::Wxr, false).unwrap_err();
        assert_eq!(e.problem().0.as_u16(), 422);
    }

    #[test]
    fn a_wxr_preview_caps_its_post_types() {
        let item = |t: &str| {
            format!("<item><wp:post_id>1</wp:post_id><wp:post_type>{t}</wp:post_type></item>")
        };
        let long = format!("{}\u{e9}tail", "a".repeat(63));
        let items: String = (0..150)
            .map(|i| item(&format!("t{i:03}")))
            .chain([item(&long)])
            .collect();
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><rss xmlns:wp="http://wordpress.org/export/1.2/"><channel><wp:wxr_version>1.2</wp:wxr_version>{items}</channel></rss>"#
        );
        let p = preview_of(xml.as_bytes(), Format::Wxr);
        let counts = p["counts"].as_object().unwrap();
        assert_eq!(counts.len(), 100);
        assert_eq!(p["otherTypes"], 51);
        assert!(counts.keys().all(|k| k.len() <= 64));

        let items: String = [item(&long), item("post")].concat();
        let xml = xml.replace(
            &xml[xml.find("<item>").unwrap()..xml.rfind("</item>").unwrap() + 7],
            &items,
        );
        let p = preview_of(xml.as_bytes(), Format::Wxr);
        assert_eq!(
            p["counts"][&"a".repeat(63)],
            1,
            "cut at a character boundary"
        );
    }
}
