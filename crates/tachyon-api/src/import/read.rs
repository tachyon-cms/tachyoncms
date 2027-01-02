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

/// Counts the bytes read through it, into a counter another thread may read.
struct Counted<R> {
    inner: R,
    read: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read
            .fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
        Ok(n)
    }
}

/// Refuses to read past `cap` bytes: a gzipped source past the decompressed limit.
struct Capped<R> {
    inner: R,
    left: u64,
    cap: u64,
}

impl<R: Read> Read for Capped<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.left = self.left.checked_sub(n as u64).ok_or_else(|| {
            std::io::Error::other(format!(
                "the file is larger than {} bytes once uncompressed",
                self.cap
            ))
        })?;
        Ok(n)
    }
}

/// The stored source at `path` to read rows from: uncompressed when `gzip`, and then
/// refused past `cap` bytes, as the upload checked, so a file swapped in storage can't grow
/// past it. `read` counts the bytes read from the file itself, for progress.
pub(crate) fn source(
    path: &Path,
    gzip: bool,
    cap: u64,
    read: std::sync::Arc<std::sync::atomic::AtomicU64>,
) -> Result<impl BufRead + Send + use<>, ApiError> {
    let file = std::fs::File::open(path)
        .map_err(|e| ApiError::Internal(format!("can't read a spooled import: {e}")))?;
    let counted = BufReader::new(Counted { inner: file, read });
    let plain: Box<dyn Read + Send> = match gzip {
        true => Box::new(MultiGzDecoder::new(counted)),
        false => Box::new(counted),
    };
    Ok(BufReader::new(Capped {
        inner: plain,
        left: cap,
        cap,
    }))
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
/// A CSV is read with `delimiter`, or the one its header holds most, and answers it as
/// `delimiter`: the one its import reads it with. A WordPress export's is its site and
/// item counts by post type, from the whole file: a gzipped one has passed `check_gzip`
/// first.
pub(crate) fn preview(
    path: &Path,
    format: Format,
    gzip: bool,
    delimiter: Option<u8>,
) -> Result<Value, ApiError> {
    if format == Format::Wxr {
        return wxr_preview(BufReader::new(open(path, gzip)?));
    }
    let read = open(path, gzip)?.take(PREVIEW_BYTES);
    match format {
        Format::Csv => csv_preview(BufReader::new(read), delimiter),
        _ => json_preview(read, format),
    }
}

/// A preview's columns, and a CSV's delimiter.
pub(crate) fn columns_in(preview: &Value) -> (Vec<String>, Option<char>) {
    let columns = preview["columns"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let delimiter = preview["delimiter"].as_str().and_then(|d| d.chars().next());
    (columns, delimiter)
}

/// `delimiter` as a byte: options allow only `,`, `;` and tab.
pub(crate) fn delimiter_byte(delimiter: Option<char>) -> Option<u8> {
    delimiter.and_then(|d| u8::try_from(d).ok())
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

fn csv_preview(mut read: impl BufRead, delimiter: Option<u8>) -> Result<Value, ApiError> {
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
    let delimiter = delimiter.unwrap_or_else(|| {
        (*b",;\t")
            .into_iter()
            .max_by_key(|d| first_line.iter().filter(|b| *b == d).count())
            .filter(|d| first_line.contains(d))
            .unwrap_or(b',')
    });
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
    let delimiter = char::from(delimiter).to_string();
    Ok(json!({"columns": columns, "rows": rows, "delimiter": delimiter}))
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

/// One row of a source, as read: its position among the rows (from 1), the line it
/// starts on as a person sees it in the file (a JSON array's element index, from 1), the
/// line it ends on (past `line` only for a CSV row with a newline in a quoted cell), the
/// bytes it was read from, and its cells.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SourceRow {
    pub seq: u32,
    pub line: u32,
    pub last_line: u32,
    pub size: usize,
    pub cells: RowCells,
}

/// A row's cells: a CSV row's `(header, cell)` pairs in the header's order, a JSON object,
/// or why the row can't be read (invalid UTF-8, too large, not an object), which is that
/// row's error alone.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RowCells {
    Csv(Vec<(String, String)>),
    Json(Map<String, Value>),
    Bad(String),
}

/// A source that can't be read on: the rows before it stand, nothing after it is read.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ReadError {
    Fatal { line: u32, message: String },
}

/// The rows of `src`, one at a time, never more than one row (at most `max_row_bytes`)
/// held: a CSV with `delimiter` and a header row, a JSON array element by element, or
/// NDJSON line by line. A row past `max_row_bytes` is scanned to its end, unkept, and is
/// that row's error; past `max_rows` rows the read is fatal.
pub(crate) fn rows<R: BufRead>(
    src: R,
    format: Format,
    delimiter: u8,
    limits: &crate::ImportConfig,
) -> impl Iterator<Item = Result<SourceRow, ReadError>> + use<R> {
    Rows {
        scan: Scan {
            src,
            line: 1,
            cap: usize::try_from(limits.max_row_bytes).unwrap_or(usize::MAX),
        },
        format,
        delimiter,
        max_rows: limits.max_rows,
        seq: 0,
        headers: None,
        started: false,
        closed: false,
        done: false,
    }
}

/// One row's bytes as scanned: kept up to the cap, and whether it went past it; the line
/// it ends on; and, when the input ended inside a quoted field, the line that quote
/// opened on.
struct Piece {
    bytes: Vec<u8>,
    line: u32,
    last: u32,
    over: bool,
    unclosed: Option<u32>,
}

/// The bytes of a source, a row at a time, with the physical line it's on.
struct Scan<R> {
    src: R,
    line: u32,
    cap: usize,
}

/// Where a CSV scan is within a field.
#[derive(Clone, Copy)]
enum Field {
    Start,
    Plain,
    Quoted,
    /// A `"` inside a quoted field: it closes the field, or a second `"` escapes it.
    QuoteInQuoted,
}

/// What ends a JSON array's element.
#[derive(PartialEq)]
enum Ends {
    Comma,
    Close,
}

impl<R: BufRead> Scan<R> {
    /// Skips a UTF-8 byte order mark at the very start.
    fn skip_bom(&mut self) -> std::io::Result<()> {
        if self.src.fill_buf()?.starts_with(UTF8_BOM) {
            self.src.consume(UTF8_BOM.len());
        }
        Ok(())
    }

    fn keep(piece: &mut Piece, bytes: &[u8], cap: usize) {
        if piece.over {
            return;
        }
        match piece.bytes.len() + bytes.len() > cap {
            true => {
                piece.over = true;
                piece.bytes = Vec::new();
            }
            false => piece.bytes.extend_from_slice(bytes),
        }
    }

    /// The next line-ended record, `None` at the end: with a CSV `delimiter`, a newline
    /// inside a quoted field doesn't end it; the newline isn't kept. As the csv crate
    /// reads it, a `"` opens a quoted field only at the field's start, so `27" wide`
    /// is a plain cell.
    fn record(&mut self, delimiter: Option<u8>) -> std::io::Result<Option<Piece>> {
        let mut piece = Piece {
            bytes: Vec::new(),
            line: self.line,
            last: self.line,
            over: false,
            unclosed: None,
        };
        let mut state = Field::Start;
        let mut opened = self.line;
        let mut any = false;
        loop {
            let buf = self.src.fill_buf()?;
            if buf.is_empty() {
                piece.last = self.line;
                if matches!(state, Field::Quoted) {
                    piece.unclosed = Some(opened);
                }
                return Ok(any.then_some(piece));
            }
            any = true;
            let mut used = buf.len();
            let mut ended = false;
            for (i, &b) in buf.iter().enumerate() {
                if b == b'\n' {
                    self.line += 1;
                }
                let Some(d) = delimiter else {
                    if b == b'\n' {
                        used = i + 1;
                        ended = true;
                        break;
                    }
                    continue;
                };
                state = match (state, b) {
                    (Field::Quoted, b'"') => Field::QuoteInQuoted,
                    (Field::Quoted, _) => Field::Quoted,
                    (Field::Start, b'"') => {
                        opened = self.line;
                        Field::Quoted
                    }
                    (Field::QuoteInQuoted, b'"') => Field::Quoted,
                    (_, b'\n') => {
                        used = i + 1;
                        ended = true;
                        break;
                    }
                    (_, b) if b == d => Field::Start,
                    _ => Field::Plain,
                };
            }
            let kept = if ended {
                &buf[..used - 1]
            } else {
                &buf[..used]
            };
            Self::keep(&mut piece, kept, self.cap);
            self.src.consume(used);
            if ended {
                piece.last = self.line - 1;
                return Ok(Some(piece));
            }
        }
    }

    /// Skips whitespace; the next byte, not consumed, `None` at the end.
    fn next_byte(&mut self) -> std::io::Result<Option<u8>> {
        loop {
            let buf = self.src.fill_buf()?;
            let Some(&b) = buf.first() else {
                return Ok(None);
            };
            if !b.is_ascii_whitespace() {
                return Ok(Some(b));
            }
            if b == b'\n' {
                self.line += 1;
            }
            self.src.consume(1);
        }
    }

    /// The next element of a JSON array, the array's `[` already read, and what ended it:
    /// `None` at the end of the input, before the array closed.
    fn element(&mut self) -> std::io::Result<Option<(Piece, Ends)>> {
        let mut piece = Piece {
            bytes: Vec::new(),
            line: self.line,
            last: self.line,
            over: false,
            unclosed: None,
        };
        let (mut depth, mut in_str, mut esc) = (0usize, false, false);
        loop {
            let buf = self.src.fill_buf()?;
            if buf.is_empty() {
                return Ok(None);
            }
            let mut end = None;
            for (i, &b) in buf.iter().enumerate() {
                if b == b'\n' {
                    self.line += 1;
                }
                if in_str {
                    match b {
                        _ if esc => esc = false,
                        b'\\' => esc = true,
                        b'"' => in_str = false,
                        _ => {}
                    }
                    continue;
                }
                match b {
                    b'"' => in_str = true,
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' if depth > 0 => depth -= 1,
                    b']' => {
                        end = Some((i, Ends::Close));
                        break;
                    }
                    b',' if depth == 0 => {
                        end = Some((i, Ends::Comma));
                        break;
                    }
                    _ => {}
                }
            }
            match end {
                Some((i, ends)) => {
                    Self::keep(&mut piece, &buf[..i], self.cap);
                    self.src.consume(i + 1);
                    return Ok(Some((piece, ends)));
                }
                None => {
                    let n = buf.len();
                    Self::keep(&mut piece, &buf[..n], self.cap);
                    self.src.consume(n);
                }
            }
        }
    }
}

struct Rows<R> {
    scan: Scan<R>,
    format: Format,
    delimiter: u8,
    max_rows: u64,
    seq: u32,
    /// A CSV's header, once read; `None` for a column whose header is empty.
    headers: Option<Vec<Option<String>>>,
    started: bool,
    /// A JSON array's `]` is read.
    closed: bool,
    done: bool,
}

fn fatal(line: u32, message: impl Into<String>) -> ReadError {
    ReadError::Fatal {
        line,
        message: message.into(),
    }
}

fn unreadable(line: u32, e: &std::io::Error) -> ReadError {
    fatal(line, format!("The file can't be read past here: {e}"))
}

/// A CSV record's cells, as bytes: `None` if the bytes hold more than one record (a lone
/// `\r` ends one), so nothing is ever dropped unseen.
fn split_csv(bytes: &[u8], delimiter: u8) -> Option<Vec<Vec<u8>>> {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delimiter)
        .buffer_capacity(bytes.len().clamp(64, 64 * 1024))
        .from_reader(bytes);
    let mut record = csv::ByteRecord::new();
    // Reading bytes in memory fails on nothing but UTF-8, which isn't asked for.
    let cells = match reader.read_byte_record(&mut record) {
        Ok(true) => record.iter().map(<[u8]>::to_vec).collect(),
        _ => Vec::new(),
    };
    match reader.read_byte_record(&mut csv::ByteRecord::new()) {
        Ok(false) => Some(cells),
        _ => None,
    }
}

/// Why a JSON row holding a NUL character is refused: Postgres stores none, in text or
/// JSON, so one would fail every write that carried it, a note quoting it included. A CSV
/// cell's is judged by `map::row_input`, only in a cell that's written.
const NUL_ROW: &str = "This row holds a NUL character, which can't be stored.";

const NUL_HEADER: &str = "The header row holds a NUL character.";

/// Whether `v` holds a NUL character in any string or key.
pub(crate) fn has_nul(v: &Value) -> bool {
    match v {
        Value::String(s) => s.contains('\0'),
        Value::Array(a) => a.iter().any(has_nul),
        Value::Object(o) => o.iter().any(|(k, v)| k.contains('\0') || has_nul(v)),
        _ => false,
    }
}

/// Whether a record holds nothing: an empty line, or a lone `\r`.
fn blank(bytes: &[u8]) -> bool {
    bytes.iter().all(|b| *b == b'\r')
}

impl<R: BufRead> Rows<R> {
    fn next_row(&mut self) -> Result<Option<SourceRow>, ReadError> {
        if !self.started {
            self.started = true;
            let line = self.scan.line;
            self.scan.skip_bom().map_err(|e| unreadable(line, &e))?;
            if self.format == Format::Json {
                match self.scan.next_byte().map_err(|e| unreadable(line, &e))? {
                    Some(b'[') => self.scan.src.consume(1),
                    _ => return Err(fatal(1, "A JSON file holds one array of objects.")),
                }
                if self.scan.next_byte().map_err(|e| unreadable(line, &e))? == Some(b']') {
                    return Ok(None);
                }
            }
        }
        let piece = match self.format {
            Format::Csv => self.csv_piece()?,
            Format::Ndjson => self.ndjson_piece()?,
            Format::Json => self.json_piece()?,
            Format::Wxr => return Err(fatal(1, "A WordPress export isn't read as rows.")),
        };
        let Some(piece) = piece else {
            return Ok(None);
        };
        let (line, last_line) = match self.format {
            Format::Json => (self.seq + 1, self.seq + 1),
            _ => (piece.line, piece.last),
        };
        if u64::from(self.seq) >= self.max_rows {
            let n = self.max_rows;
            return Err(fatal(line, format!("This file has more than {n} rows.")));
        }
        self.seq += 1;
        let (cells, size) = match piece.over {
            true => (
                RowCells::Bad(format!("This row is larger than {} bytes.", self.scan.cap)),
                0,
            ),
            false => (self.cells(&piece.bytes), piece.bytes.len()),
        };
        Ok(Some(SourceRow {
            seq: self.seq,
            line,
            last_line,
            size,
            cells,
        }))
    }

    fn csv_piece(&mut self) -> Result<Option<Piece>, ReadError> {
        loop {
            let line = self.scan.line;
            let Some(piece) = self
                .scan
                .record(Some(self.delimiter))
                .map_err(|e| unreadable(line, &e))?
            else {
                return Ok(None);
            };
            if let Some(opened) = piece.unclosed {
                let message = format!("A quote opened on line {opened} is never closed.");
                return Err(fatal(opened, message));
            }
            if !piece.over && blank(&piece.bytes) {
                continue;
            }
            if self.headers.is_some() {
                return Ok(Some(piece));
            }
            if piece.over {
                return Err(fatal(piece.line, "The header row is too large."));
            }
            let mut headers: Vec<Option<String>> = Vec::new();
            let Some(cells) = split_csv(&piece.bytes, self.delimiter) else {
                return Err(fatal(piece.line, "The header row holds more than one row."));
            };
            for cell in cells {
                let Ok(name) = String::from_utf8(cell) else {
                    return Err(fatal(piece.line, "The header row isn't UTF-8."));
                };
                if name.contains('\0') {
                    return Err(fatal(piece.line, NUL_HEADER));
                }
                let name = (!name.is_empty()).then_some(name);
                if let Some(n) = &name
                    && headers.iter().flatten().any(|h| h == n)
                {
                    return Err(fatal(piece.line, format!("Column \"{n}\" appears twice.")));
                }
                headers.push(name);
            }
            self.headers = Some(headers);
        }
    }

    fn ndjson_piece(&mut self) -> Result<Option<Piece>, ReadError> {
        loop {
            let line = self.scan.line;
            let Some(piece) = self.scan.record(None).map_err(|e| unreadable(line, &e))? else {
                return Ok(None);
            };
            if piece.over || !piece.bytes.iter().all(u8::is_ascii_whitespace) {
                return Ok(Some(piece));
            }
        }
    }

    fn json_piece(&mut self) -> Result<Option<Piece>, ReadError> {
        let line = self.scan.line;
        if self.closed {
            // Nothing but whitespace may follow the array: anything else is a second
            // value, or a file cut and pasted together, that would go unread.
            return match self.scan.next_byte().map_err(|e| unreadable(line, &e))? {
                None => Ok(None),
                Some(_) => Err(fatal(
                    self.scan.line,
                    "There's more after the JSON array's closing `]`.",
                )),
            };
        }
        match self.scan.element().map_err(|e| unreadable(line, &e))? {
            None => Err(fatal(self.seq + 1, "The JSON array isn't closed.")),
            Some((piece, ends)) => {
                self.closed = ends == Ends::Close;
                // `[{..},]`: a trailing comma before the `]` holds no element.
                if self.closed
                    && self.seq > 0
                    && !piece.over
                    && piece.bytes.iter().all(u8::is_ascii_whitespace)
                {
                    return self.json_piece();
                }
                Ok(Some(piece))
            }
        }
    }

    fn cells(&self, bytes: &[u8]) -> RowCells {
        match self.format {
            Format::Csv => self.csv_cells(bytes),
            _ => match serde_json::from_slice::<Value>(bytes) {
                Ok(Value::Object(m)) => match m.iter().any(|(k, v)| k.contains('\0') || has_nul(v))
                {
                    true => RowCells::Bad(NUL_ROW.into()),
                    false => RowCells::Json(m),
                },
                Ok(_) => RowCells::Bad("This row isn't a JSON object.".into()),
                Err(e) => RowCells::Bad(format!("This row isn't JSON: {e}")),
            },
        }
    }

    fn csv_cells(&self, bytes: &[u8]) -> RowCells {
        let headers = self.headers.as_deref().unwrap_or_default();
        let Some(cells) = split_csv(bytes, self.delimiter) else {
            return RowCells::Bad("This line holds more than one row.".into());
        };
        let mut out = Vec::with_capacity(cells.len());
        for (i, cell) in cells.into_iter().enumerate() {
            let Ok(cell) = String::from_utf8(cell) else {
                return RowCells::Bad(format!("Cell {} isn't valid UTF-8.", i + 1));
            };
            match headers.get(i) {
                Some(Some(h)) => out.push((h.clone(), cell)),
                Some(None) => {}
                None if cell.is_empty() => {}
                None => {
                    return RowCells::Bad(format!(
                        "This row has more cells than the header has columns ({}).",
                        headers.len()
                    ));
                }
            }
        }
        RowCells::Csv(out)
    }
}

impl<R: BufRead> Iterator for Rows<R> {
    type Item = Result<SourceRow, ReadError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        match self.next_row() {
            Ok(Some(row)) => Some(Ok(row)),
            Ok(None) => {
                self.done = true;
                None
            }
            Err(e) => {
                self.done = true;
                Some(Err(e))
            }
        }
    }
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
        preview(file.path(), f, false, None).unwrap()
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
        assert_eq!(p["delimiter"], ";", "the import reads it with the guess");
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

    fn all(
        bytes: &[u8],
        f: Format,
        d: u8,
        cfg: &crate::ImportConfig,
    ) -> Vec<Result<SourceRow, ReadError>> {
        rows(std::io::Cursor::new(bytes.to_vec()), f, d, cfg).collect()
    }

    fn csv_cells(pairs: &[(&str, &str)]) -> RowCells {
        RowCells::Csv(
            pairs
                .iter()
                .map(|(h, c)| ((*h).into(), (*c).into()))
                .collect(),
        )
    }

    #[test]
    fn excel_semicolon_crlf_file_reports_true_lines() {
        let file = b"\xef\xbb\xbftitle;price\r\n\"a\r\nb\";\"1.234,50\"\r\nc;2\r\n";
        let got = all(file, Format::Csv, b';', &Default::default());
        assert_eq!(
            got,
            vec![
                Ok(SourceRow {
                    seq: 1,
                    line: 2,
                    last_line: 3,
                    size: 18,
                    cells: csv_cells(&[("title", "a\r\nb"), ("price", "1.234,50")])
                }),
                Ok(SourceRow {
                    seq: 2,
                    line: 4,
                    last_line: 4,
                    size: 4,
                    cells: csv_cells(&[("title", "c"), ("price", "2")])
                }),
            ]
        );
    }

    #[test]
    fn a_bare_quote_inside_a_cell_drops_no_rows() {
        let file = b"title,price\nMonitor 27\" wide,100\nKeyboard,20\nCable 6\" long,5\nMouse,10\n";
        let got = all(file, Format::Csv, b',', &Default::default());
        let seen: Vec<_> = got
            .iter()
            .map(|r| {
                let r = r.as_ref().unwrap();
                (r.seq, r.line, r.cells.clone())
            })
            .collect();
        assert_eq!(
            seen,
            vec![
                (
                    1,
                    2,
                    csv_cells(&[("title", "Monitor 27\" wide"), ("price", "100")])
                ),
                (2, 3, csv_cells(&[("title", "Keyboard"), ("price", "20")])),
                (
                    3,
                    4,
                    csv_cells(&[("title", "Cable 6\" long"), ("price", "5")])
                ),
                (4, 5, csv_cells(&[("title", "Mouse"), ("price", "10")])),
            ]
        );
    }

    #[test]
    fn a_line_holding_two_records_is_that_rows_error() {
        let got = all(
            b"a,b\nx,1\ry,2\nz,3\n",
            Format::Csv,
            b',',
            &Default::default(),
        );
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(
            matches!(&got[0].as_ref().unwrap().cells, RowCells::Bad(m) if m.contains("more than one row")),
            "{got:?}"
        );
        assert_eq!(
            got[1].as_ref().unwrap().cells,
            csv_cells(&[("a", "z"), ("b", "3")])
        );
    }

    #[test]
    fn duplicate_headers_are_fatal() {
        let got = all(
            b"title,Title,title\nx,y,z\n",
            Format::Csv,
            b',',
            &Default::default(),
        );
        assert_eq!(
            got,
            vec![Err(ReadError::Fatal {
                line: 1,
                message: "Column \"title\" appears twice.".into()
            })]
        );
    }

    #[test]
    fn invalid_utf8_is_that_rows_error_only() {
        let got = all(
            b"title\none\n\xff\xfe\nthree\n",
            Format::Csv,
            b',',
            &Default::default(),
        );
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!(
            got[0].as_ref().unwrap().cells,
            csv_cells(&[("title", "one")])
        );
        let bad = got[1].as_ref().unwrap();
        assert_eq!((bad.seq, bad.line), (2, 3));
        assert!(
            matches!(&bad.cells, RowCells::Bad(m) if m.contains("UTF-8")),
            "{bad:?}"
        );
        assert_eq!(
            got[2].as_ref().unwrap().cells,
            csv_cells(&[("title", "three")])
        );
    }

    #[test]
    fn a_row_past_max_row_bytes_is_that_rows_error_only() {
        let cfg = crate::ImportConfig {
            max_row_bytes: 64,
            ..Default::default()
        };
        let big = "x".repeat(200);
        let file = format!("title\none\n\"{big}\n{big}\"\nthree\n");
        let got = all(file.as_bytes(), Format::Csv, b',', &cfg);
        assert_eq!(got.len(), 3, "{got:?}");
        assert!(
            matches!(&got[1].as_ref().unwrap().cells, RowCells::Bad(m) if m.contains("64 bytes"))
        );
        let three = got[2].as_ref().unwrap();
        assert_eq!((three.seq, three.line), (3, 5));
        let json = format!("[{{\"a\":1}},{{\"a\":\"{big}\"}},{{\"a\":3}}]");
        let got = all(json.as_bytes(), Format::Json, b',', &cfg);
        assert_eq!(got.len(), 3, "{got:?}");
        assert!(matches!(&got[1].as_ref().unwrap().cells, RowCells::Bad(_)));
        assert_eq!(got[2].as_ref().unwrap().line, 3);
    }

    /// Reads as `inner` does, panicking if ever asked for more than 64 KiB at once.
    struct Sipping<R>(R);

    impl<R: Read> Read for Sipping<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            assert!(
                buf.len() <= 64 * 1024,
                "asked for {} bytes at once",
                buf.len()
            );
            self.0.read(buf)
        }
    }

    /// A JSON array of `n` objects, generated as it's read.
    struct Generated {
        n: usize,
        at: usize,
        pending: Vec<u8>,
    }

    impl Read for Generated {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            while self.pending.len() < buf.len() && self.at <= self.n {
                let piece = match self.at {
                    0 => "[".to_owned(),
                    i if i == self.n => format!("{{\"i\":{i},\"pad\":\"{}\"}}]", "p".repeat(80)),
                    i => format!("{{\"i\":{i},\"pad\":\"{}\"}},", "p".repeat(80)),
                };
                self.pending.extend_from_slice(piece.as_bytes());
                self.at += 1;
            }
            let n = buf.len().min(self.pending.len());
            buf[..n].copy_from_slice(&self.pending[..n]);
            self.pending.drain(..n);
            Ok(n)
        }
    }

    #[test]
    fn a_json_array_streams_without_reading_it_whole() {
        // About 50 MB.
        let n = 500_000;
        let src = BufReader::new(Sipping(Generated {
            n,
            at: 0,
            pending: Vec::new(),
        }));
        let mut count = 0u32;
        for row in rows(src, Format::Json, b',', &Default::default()) {
            let row = row.unwrap();
            count += 1;
            assert_eq!(row.line, count);
            assert!(matches!(row.cells, RowCells::Json(_)));
        }
        assert_eq!(count as usize, n);
    }

    #[test]
    fn ndjson_non_objects_are_row_errors() {
        let got = all(
            b"{\"a\":1}\n\n[1,2]\n\"x\"\n{\"a\":2}\n{oops\n",
            Format::Ndjson,
            b',',
            &Default::default(),
        );
        let lines: Vec<(u32, bool)> = got
            .iter()
            .map(|r| r.as_ref().unwrap())
            .map(|r| (r.line, matches!(r.cells, RowCells::Bad(_))))
            .collect();
        assert_eq!(
            lines,
            vec![(1, false), (3, true), (4, true), (5, false), (6, true)]
        );
        let got = all(
            b"[{\"a\":1}, 5, {\"a\":2}]",
            Format::Json,
            b',',
            &Default::default(),
        );
        assert!(
            matches!(&got[1].as_ref().unwrap().cells, RowCells::Bad(m) if m.contains("object"))
        );
        assert_eq!(got.len(), 3);
    }

    #[test]
    fn a_gzipped_source_stops_at_its_cap() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        let plain = "title\n".to_owned() + &"row\n".repeat(1000);
        file.write_all(&gz(plain.as_bytes())).unwrap();
        let read = std::sync::Arc::default();
        let src = source(file.path(), true, 100, read).unwrap();
        let got: Vec<_> = rows(src, Format::Csv, b',', &Default::default()).collect();
        assert!(
            matches!(got.last(), Some(Err(ReadError::Fatal { message, .. })) if message.contains("100 bytes")),
            "{:?}",
            got.last()
        );
        let read = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let src = source(file.path(), true, 1 << 20, read.clone()).unwrap();
        assert_eq!(
            rows(src, Format::Csv, b',', &Default::default()).count(),
            1000
        );
        assert!(read.load(std::sync::atomic::Ordering::Relaxed) > 0);
    }

    #[test]
    fn max_rows_is_fatal_with_a_line() {
        let cfg = crate::ImportConfig {
            max_rows: 2,
            ..Default::default()
        };
        let got = all(b"t\na\nb\nc\nd\n", Format::Csv, b',', &cfg);
        assert_eq!(got.len(), 3);
        assert_eq!(
            got[2],
            Err(ReadError::Fatal {
                line: 4,
                message: "This file has more than 2 rows.".into()
            })
        );
        let got = all(b"[{}, {}, {}]", Format::Json, b',', &cfg);
        assert_eq!(
            got[2],
            Err(ReadError::Fatal {
                line: 3,
                message: "This file has more than 2 rows.".into()
            })
        );
        let got = all(b"[{}, {}", Format::Json, b',', &Default::default());
        assert!(
            matches!(got.last(), Some(Err(ReadError::Fatal { .. }))),
            "an unclosed array: {got:?}"
        );
    }

    #[test]
    fn a_quote_never_closed_is_fatal_at_its_line() {
        let got = all(
            b"a,b\nx,1\ny,\"open\nz,3\nw,4\n",
            Format::Csv,
            b',',
            &Default::default(),
        );
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(
            got[0].as_ref().unwrap().cells,
            csv_cells(&[("a", "x"), ("b", "1")])
        );
        assert_eq!(
            got[1],
            Err(ReadError::Fatal {
                line: 3,
                message: "A quote opened on line 3 is never closed.".into()
            })
        );
        let got = all(b"a,\"b\nc,d\n", Format::Csv, b',', &Default::default());
        assert!(
            matches!(&got[..], [Err(ReadError::Fatal { line: 1, .. })]),
            "in the header too: {got:?}"
        );
    }

    #[test]
    fn a_row_running_over_several_lines_says_where_it_ends() {
        let got = all(
            b"a,b\nx,\"1\ny,2\nz,3\"\nw,4\n",
            Format::Csv,
            b',',
            &Default::default(),
        );
        let seen: Vec<(u32, u32)> = got
            .iter()
            .map(|r| r.as_ref().unwrap())
            .map(|r| (r.line, r.last_line))
            .collect();
        assert_eq!(seen, vec![(2, 4), (5, 5)]);
    }

    #[test]
    fn anything_after_a_json_arrays_close_is_fatal() {
        let got = all(
            b"[{\"a\":1}] {\"b\":2}",
            Format::Json,
            b',',
            &Default::default(),
        );
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(matches!(got[0].as_ref().unwrap().cells, RowCells::Json(_)));
        assert!(
            matches!(&got[1], Err(ReadError::Fatal { message, .. }) if message.contains("after the JSON array")),
            "{got:?}"
        );
        let got = all(b"[{\"a\":1}]]", Format::Json, b',', &Default::default());
        assert!(
            matches!(got.last(), Some(Err(ReadError::Fatal { .. }))),
            "{got:?}"
        );
        let got = all(
            b"[{\"a\":1}]\n  \n",
            Format::Json,
            b',',
            &Default::default(),
        );
        assert_eq!(got.len(), 1, "whitespace after it is fine: {got:?}");
        let got = all(b"[{\"a\":1},\n]", Format::Json, b',', &Default::default());
        assert_eq!(got.len(), 1, "a trailing comma adds no row: {got:?}");
        assert!(got[0].is_ok());
    }

    #[test]
    fn a_nul_is_that_rows_error_and_fatal_in_a_header() {
        let bad = |got: &Result<SourceRow, ReadError>| matches!(&got.as_ref().unwrap().cells, RowCells::Bad(m) if m.contains("NUL"));
        // A CSV cell's NUL is judged where it's mapped (`row_input`): one in a column
        // that goes nowhere is never written.
        let got = all(
            b"a,b\nx\x00y,1\nz,2\n",
            Format::Csv,
            b',',
            &Default::default(),
        );
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(
            got[0].as_ref().unwrap().cells,
            csv_cells(&[("a", "x\0y"), ("b", "1")])
        );
        let got = all(b"a\x00,b\nx,1\n", Format::Csv, b',', &Default::default());
        assert!(
            matches!(&got[..], [Err(ReadError::Fatal { line: 1, message })] if message.contains("NUL")),
            "{got:?}"
        );
        for json in [
            &br#"[{"a":"x\u0000y"}, {"a":"ok"}]"#[..],
            br#"[{"a\u0000":1}, {"a":"ok"}]"#,
            br#"[{"a":{"b":["\u0000"]}}, {"a":"ok"}]"#,
        ] {
            let got = all(json, Format::Json, b',', &Default::default());
            assert_eq!(got.len(), 2, "{got:?}");
            assert!(bad(&got[0]), "{got:?}");
            assert!(!bad(&got[1]));
        }
        let got = all(
            b"{\"a\":\"\\u0000\"}\n{\"a\":1}\n",
            Format::Ndjson,
            b',',
            &Default::default(),
        );
        assert!(bad(&got[0]), "{got:?}");
        assert!(!bad(&got[1]));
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
        assert_eq!(preview(file.path(), Format::Wxr, true, None).unwrap(), want);

        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&xml[..xml.len() / 2]).unwrap();
        let e = preview(file.path(), Format::Wxr, false, None).unwrap_err();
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
