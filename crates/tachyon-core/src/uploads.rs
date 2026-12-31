//! Upload collections: the `upload` option, the fields it adds, and the rules for the names
//! and types of the files they hold. This module does no I/O.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::FieldError;
use crate::schema::{Admin, Field, FieldKind, SchemaError};

/// `upload` on a collection: where its files go and what's made from them. Names and
/// meanings follow the reference's, so a config written for it reads the same here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Upload {
    /// The `[storage.<name>]` the files go to.
    pub storage: String,
    /// Allowed types, such as `image/*` or `application/pdf`; empty allows any.
    pub mime_types: Vec<String>,
    /// Bytes; the instance's `[uploads] max_file_size` when unset.
    pub filesize_limit: Option<u64>,
    pub image_sizes: Vec<ImageSize>,
    /// The size the admin shows as the thumbnail.
    pub admin_thumbnail: Option<String>,
    pub crop: bool,
    pub focal_point: bool,
    pub format_options: Option<FormatOptions>,
    pub resize_options: Option<ResizeOptions>,
    pub trim_options: Option<TrimOptions>,
    pub with_metadata: bool,
    pub constructor_options: Option<ConstructorOptions>,
    pub static_dir: Option<String>,
    pub disable_local_storage: bool,
    pub files_required_on_create: bool,
    pub filename_compound_index: Option<Vec<String>>,
    #[serde(rename = "pasteURL")]
    pub paste_url: PasteUrl,
    pub skip_safe_fetch: SkipSafeFetch,
    pub allow_restricted_file_types: bool,
    pub bulk_upload: bool,
    pub display_preview: bool,
    pub hide_file_input_on_create: bool,
    pub hide_remove_file: bool,
    pub cache_tags: bool,
    /// Headers merged into every file response.
    pub modify_response_headers: BTreeMap<String, String>,
}

impl Default for Upload {
    fn default() -> Self {
        Self {
            storage: "default".into(),
            mime_types: Vec::new(),
            filesize_limit: None,
            image_sizes: Vec::new(),
            admin_thumbnail: None,
            crop: true,
            focal_point: true,
            format_options: None,
            resize_options: None,
            trim_options: None,
            with_metadata: false,
            constructor_options: None,
            static_dir: None,
            disable_local_storage: false,
            files_required_on_create: true,
            filename_compound_index: None,
            paste_url: PasteUrl::On,
            skip_safe_fetch: SkipSafeFetch::No,
            allow_restricted_file_types: false,
            bulk_upload: false,
            display_preview: false,
            hide_file_input_on_create: false,
            hide_remove_file: false,
            cache_tags: false,
            modify_response_headers: BTreeMap::new(),
        }
    }
}

/// One image made from each upload, such as a `thumbnail`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageSize {
    pub name: String,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub fit: Fit,
    /// Unset, a cover crop keeps the focal point (with `focalPoint`), else the centre.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    #[serde(default)]
    pub without_enlargement: Option<bool>,
    #[serde(default)]
    pub format_options: Option<FormatOptions>,
    #[serde(default)]
    pub crop: Option<Position>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Fit {
    #[default]
    Cover,
    Contain,
    Fill,
    Inside,
    Outside,
}

/// Where a crop keeps the image, by sharp's names; its compass names are taken too.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Position {
    #[default]
    #[serde(rename = "centre", alias = "center")]
    Centre,
    #[serde(rename = "top", alias = "north")]
    Top,
    #[serde(rename = "right top", alias = "northeast")]
    RightTop,
    #[serde(rename = "right", alias = "east")]
    Right,
    #[serde(rename = "right bottom", alias = "southeast")]
    RightBottom,
    #[serde(rename = "bottom", alias = "south")]
    Bottom,
    #[serde(rename = "left bottom", alias = "southwest")]
    LeftBottom,
    #[serde(rename = "left", alias = "west")]
    Left,
    #[serde(rename = "left top", alias = "northwest")]
    LeftTop,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormatOptions {
    pub format: ImageFormat,
    #[serde(default)]
    pub options: EncodeOptions,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EncodeOptions {
    pub quality: Option<u8>,
    pub lossless: bool,
    pub effort: Option<u8>,
    pub progressive: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageFormat {
    #[serde(alias = "jpg")]
    Jpeg,
    Png,
    Webp,
    Avif,
    Gif,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ResizeOptions {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fit: Fit,
    pub position: Position,
    pub without_enlargement: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TrimOptions {
    pub background: Option<String>,
    pub threshold: Option<u8>,
}

/// The decoder options that mean something without sharp.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ConstructorOptions {
    pub limit_input_pixels: Option<u64>,
    pub fail_on: FailOn,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FailOn {
    None,
    Truncated,
    Error,
    #[default]
    Warning,
}

/// `pasteURL`: `false`, `true` or `{"allowList": [...]}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "PasteUrlShape", into = "PasteUrlShape")]
pub enum PasteUrl {
    Off,
    #[default]
    On,
    AllowList(Vec<UrlPattern>),
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum PasteUrlShape {
    Flag(bool),
    List {
        #[serde(rename = "allowList")]
        allow_list: Vec<UrlPattern>,
    },
}

impl From<PasteUrlShape> for PasteUrl {
    fn from(s: PasteUrlShape) -> Self {
        match s {
            PasteUrlShape::Flag(false) => Self::Off,
            PasteUrlShape::Flag(true) => Self::On,
            PasteUrlShape::List { allow_list } => Self::AllowList(allow_list),
        }
    }
}

impl From<PasteUrl> for PasteUrlShape {
    fn from(p: PasteUrl) -> Self {
        match p {
            PasteUrl::Off => Self::Flag(false),
            PasteUrl::On => Self::Flag(true),
            PasteUrl::AllowList(allow_list) => Self::List { allow_list },
        }
    }
}

/// Why a schema write setting a new `skipSafeFetch` is refused while the host doesn't allow
/// it (`[uploads] allow_skip_safe_fetch`).
pub const SKIP_REFUSED: &str = "The server doesn't allow skipSafeFetch. Set [uploads] allow_skip_safe_fetch on the host to use it.";

/// `skipSafeFetch`: `false`, `true`, or a list of the URLs the fetch guard skips.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "SkipShape", into = "SkipShape")]
pub enum SkipSafeFetch {
    #[default]
    No,
    All,
    AllowList(Vec<UrlPattern>),
}

impl SkipSafeFetch {
    /// Whether it skips the guard for any URL: `true`, or a list with an entry in it.
    pub fn is_set(&self) -> bool {
        match self {
            Self::No => false,
            Self::All => true,
            Self::AllowList(list) => !list.is_empty(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum SkipShape {
    Flag(bool),
    List(Vec<UrlPattern>),
}

impl From<SkipShape> for SkipSafeFetch {
    fn from(s: SkipShape) -> Self {
        match s {
            SkipShape::Flag(false) => Self::No,
            SkipShape::Flag(true) => Self::All,
            SkipShape::List(list) => Self::AllowList(list),
        }
    }
}

impl From<SkipSafeFetch> for SkipShape {
    fn from(s: SkipSafeFetch) -> Self {
        match s {
            SkipSafeFetch::No => Self::Flag(false),
            SkipSafeFetch::All => Self::Flag(true),
            SkipSafeFetch::AllowList(list) => Self::List(list),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UrlPattern {
    #[serde(default)]
    pub protocol: Option<String>,
    pub hostname: String,
    #[serde(default)]
    pub port: Option<String>,
    #[serde(default)]
    pub pathname: Option<String>,
    #[serde(default)]
    pub search: Option<String>,
}

/// An `allowList` or `skipSafeFetch` hostname as a URL's host is read: lowercase,
/// punycode, without one trailing dot, an IPv6 address in brackets, with a leading `*.` or
/// `**.` kept. Refused, with why, when it isn't a hostname or can never match one.
pub fn pattern_host(raw: &str) -> Result<String, &'static str> {
    const NOT: &str = "isn't a hostname";
    let (wild, rest) = ["**.", "*."]
        .iter()
        .find_map(|w| raw.strip_prefix(w).map(|r| (*w, r)))
        .unwrap_or(("", raw));
    if rest.starts_with('*') {
        return Err("is a wildcard without a domain, which can never match");
    }
    let rest = rest.strip_suffix('.').unwrap_or(rest);
    if rest.is_empty() {
        return Err(NOT);
    }
    let bracketed = if rest.contains(':') && !rest.starts_with('[') {
        format!("[{rest}]")
    } else {
        rest.to_owned()
    };
    let host = url::Host::parse(&bracketed).map_err(|_| NOT)?;
    if !wild.is_empty() && !matches!(host, url::Host::Domain(_)) {
        return Err("puts a wildcard before an IP address, which can never match");
    }
    Ok(format!("{wild}{host}"))
}

/// Built-in fields only the server sets.
pub const SERVER_SET: &[&str] = &[
    "filename",
    "mimeType",
    "filesize",
    "width",
    "height",
    "sizes",
    "blurhash",
    "sha256",
    "storedSha256",
    "hashSkipped",
];

/// Executables and scripts refused unless `allowRestrictedFileTypes`, as (extension, type).
/// The reference's list, plus shell scripts.
pub const RESTRICTED: &[(&str, &str)] = &[
    ("exe", "application/x-msdownload"),
    ("dll", "application/x-msdownload"),
    ("exe", "application/x-executable"),
    ("com", "application/x-executable"),
    ("app", "application/x-executable"),
    ("action", "application/x-executable"),
    ("bat", "application/x-msdos-program"),
    ("cmd", "application/x-msdos-program"),
    ("exe", "application/x-ms-dos-executable"),
    ("com", "application/x-ms-dos-executable"),
    ("dmg", "application/x-apple-diskimage"),
    ("deb", "application/x-debian-package"),
    ("rpm", "application/x-redhat-package-manager"),
    ("exe", "application/vnd.microsoft.portable-executable"),
    ("dll", "application/vnd.microsoft.portable-executable"),
    ("msi", "application/x-msi"),
    ("jar", "application/java-archive"),
    ("ear", "application/java-archive"),
    ("war", "application/java-archive"),
    ("desktop", "application/x-desktop"),
    ("cpl", "application/x-cpl"),
    ("lnk", "application/x-ms-shortcut"),
    ("pkg", "application/x-apple-installer"),
    ("htm", "text/html"),
    ("html", "text/html"),
    ("shtml", "text/html"),
    ("xhtml", "text/html"),
    ("php", "application/x-httpd-php"),
    ("phtml", "application/x-httpd-php"),
    ("js", "text/javascript"),
    ("jse", "text/javascript"),
    ("jsp", "application/x-jsp"),
    ("py", "text/x-python"),
    ("rb", "text/x-ruby"),
    ("pl", "text/x-perl"),
    ("ps1", "application/x-powershell"),
    ("psc1", "application/x-powershell"),
    ("psd1", "application/x-powershell"),
    ("psh", "application/x-powershell"),
    ("psm1", "application/x-powershell"),
    ("vbe", "application/x-vbscript"),
    ("vbs", "application/x-vbscript"),
    ("ws", "application/x-ms-wsh"),
    ("wsc", "application/x-ms-wsh"),
    ("wsf", "application/x-ms-wsh"),
    ("wsh", "application/x-ms-wsh"),
    ("scr", "application/x-msdownload"),
    ("asp", "application/x-asp"),
    ("aspx", "application/x-asp"),
    ("hta", "application/x-hta"),
    ("reg", "application/x-registry"),
    ("url", "application/x-url"),
    ("workflow", "application/x-workflow"),
    ("command", "application/x-command"),
    // Ours: shell scripts, which the reference's list leaves out.
    ("sh", "text/x-shellscript"),
    ("sh", "application/x-sh"),
    ("bash", "application/x-sh"),
    ("zsh", "application/x-sh"),
];

fn built_in(name: &str, kind: FieldKind) -> Field {
    Field {
        name: name.into(),
        label: None,
        required: false,
        default: None,
        unique: false,
        filterable: false,
        admin: Admin {
            read_only: SERVER_SET.contains(&name),
            ..Admin::default()
        },
        virtual_path: None,
        computed: false,
        conditions: Vec::new(),
        access: None,
        kind,
    }
}

fn text(name: &str) -> Field {
    built_in(
        name,
        FieldKind::Text {
            min_length: None,
            max_length: None,
            has_many: false,
            min_rows: None,
            max_rows: None,
        },
    )
}

fn number(name: &str, min: Option<f64>, max: Option<f64>, integer: bool) -> Field {
    built_in(
        name,
        FieldKind::Number {
            min,
            max,
            integer,
            has_many: false,
            min_rows: None,
            max_rows: None,
        },
    )
}

/// A value filled on read, such as `url`: never stored.
fn computed(name: &str) -> Field {
    let mut f = text(name);
    f.computed = true;
    f.admin.read_only = true;
    f
}

fn group(name: &str, fields: Vec<Field>) -> Field {
    built_in(name, FieldKind::Group { fields })
}

/// What's known about one stored image: a size, or one of its formats.
fn image_entry() -> Vec<Field> {
    vec![
        computed("url"),
        number("width", Some(0.0), None, true),
        number("height", Some(0.0), None, true),
        text("mimeType"),
        number("filesize", Some(0.0), None, true),
        text("filename"),
    ]
}

fn built_ins(u: &Upload) -> Vec<Field> {
    let sizes = u
        .image_sizes
        .iter()
        .map(|s| {
            let mut entry = image_entry();
            entry.push(group(
                "formats",
                vec![group("avif", image_entry()), group("webp", image_entry())],
            ));
            group(&s.name, entry)
        })
        .collect();
    let focal = |name| {
        let mut f = number(name, Some(0.0), Some(100.0), false);
        f.default = Some(json!(50));
        f
    };
    let mut fields = vec![
        text("filename"),
        text("mimeType"),
        number("filesize", Some(0.0), None, true),
        number("width", Some(0.0), None, true),
        number("height", Some(0.0), None, true),
        focal("focalX"),
        focal("focalY"),
        computed("url"),
        computed("thumbnailURL"),
        group("sizes", sizes),
        text("blurhash"),
        text("sha256"),
        text("storedSha256"),
        // `true` once the hash walk gave up on the file, which then never gets hashes: a
        // client waiting for them stops waiting. Absent otherwise.
        built_in("hashSkipped", FieldKind::Boolean),
    ];
    // Without a focal point there's nothing for them to set.
    if !u.focal_point {
        fields.retain(|f| f.name != "focalX" && f.name != "focalY");
    }
    fields
}

/// `user` (data fields) with the built-in upload fields: a user field of the same name keeps
/// its `label`, `admin` and `access` but takes the built-in's type; the rest are appended.
/// Whether a user field tries another type is `check`'s to refuse.
pub fn upload_fields(u: &Upload, user: &[Field]) -> Vec<Field> {
    let mut out = user.to_vec();
    merge_built_ins(&mut out, built_ins(u));
    // Read where `sha256` is, unless given rules of its own: it says why that's missing.
    let sha = out
        .iter()
        .find(|f| f.name == "sha256")
        .and_then(|f| f.access.clone());
    if let Some(f) = out
        .iter_mut()
        .find(|f| f.name == "hashSkipped" && f.access.is_none())
    {
        f.access = sha;
    }
    out
}

/// `built` added to `out`, each deep-merged with a same-named field there: that one keeps
/// its label, admin options and access rules, and takes the rest from the built-in.
pub(crate) fn merge_built_ins(out: &mut Vec<Field>, built: Vec<Field>) {
    for b in built {
        match out.iter_mut().find(|f| f.name == b.name) {
            Some(f) => {
                let read_only = b.admin.read_only;
                *f = Field {
                    label: f.label.take(),
                    admin: std::mem::take(&mut f.admin),
                    access: f.access.take(),
                    ..b
                };
                f.admin.read_only |= read_only;
            }
            None => out.push(b),
        }
    }
}

/// The type the built-in field `name` has, when it's one.
pub(crate) fn built_in_kind(u: &Upload, name: &str) -> Option<&'static str> {
    built_ins(u)
        .into_iter()
        .find(|f| f.name == name)
        .map(|f| f.kind.name())
}

const MAX_FILENAME: usize = 255;

/// `name` split at its last dot into stem and extension; no extension without a stem.
fn split(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => (&name[..i], &name[i + 1..]),
        _ => (name, ""),
    }
}

/// `s` cut to at most `max` bytes, on a character boundary.
fn cut(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// The longest extension kept whole; a longer one is cut so the stem survives.
const MAX_EXTENSION: usize = 32;

/// `stem` + `suffix` + `.ext`, the stem cut so the whole fits `MAX_FILENAME` bytes. Never
/// empty, and never starts with a dot or ends with a dot or space, however it's cut.
fn compose(stem: &str, suffix: &str, ext: &str) -> String {
    let ext = cut(ext, MAX_EXTENSION);
    let tail = if ext.is_empty() {
        suffix.to_owned()
    } else {
        format!("{suffix}.{ext}")
    };
    let stem = cut(stem, MAX_FILENAME.saturating_sub(tail.len()));
    let name = format!("{stem}{tail}");
    let name = cut(&name, MAX_FILENAME)
        .trim_start_matches('.')
        .trim_end_matches(['.', ' ']);
    if name.is_empty() {
        "file".into()
    } else {
        name.to_owned()
    }
}

/// Characters that reorder or hide text: they make `a\u{202E}gnp.exe` show as `aexe.png`.
fn invisible(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
}

const WINDOWS_RESERVED: &[&str] = &[
    "CON",
    "PRN",
    "AUX",
    "NUL",
    "CONIN$",
    "CONOUT$",
    "COM0",
    "COM1",
    "COM2",
    "COM3",
    "COM4",
    "COM5",
    "COM6",
    "COM7",
    "COM8",
    "COM9",
    "COM\u{b9}",
    "COM\u{b2}",
    "COM\u{b3}",
    "LPT0",
    "LPT1",
    "LPT2",
    "LPT3",
    "LPT4",
    "LPT5",
    "LPT6",
    "LPT7",
    "LPT8",
    "LPT9",
    "LPT\u{b9}",
    "LPT\u{b2}",
    "LPT\u{b3}",
];

/// The `filenameCompoundIndex` scope of `data`: those fields' values as JSON, or `""`.
pub fn scope_of(u: &Upload, data: &serde_json::Map<String, Value>) -> String {
    u.filename_compound_index
        .as_ref()
        .map(|names| {
            let values: Vec<&Value> = names
                .iter()
                .map(|n| data.get(n).unwrap_or(&Value::Null))
                .collect();
            json!(values).to_string()
        })
        .unwrap_or_default()
}

/// An uploaded name made safe to show and to put in a URL or storage key: its last path
/// part, without control or bidi characters, characters Windows refuses, leading dots or a
/// reserved Windows name, at most 255 bytes with its extension kept. Never empty.
pub fn sanitize_filename(raw: &str) -> String {
    let last = raw.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last
        .chars()
        .filter(|c| !invisible(*c) && !matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        .collect();
    let clean = clean
        .trim()
        .trim_start_matches('.')
        .trim_end_matches(['.', ' ']);
    if clean.is_empty() {
        return "file".into();
    }
    let (stem, ext) = split(clean);
    // Windows reserves `CON` before any extension, `CON.tar.gz` too, so the mark goes there.
    let base = stem.split('.').next().unwrap_or(stem);
    if WINDOWS_RESERVED
        .iter()
        .any(|r| r.eq_ignore_ascii_case(base.trim_end()))
    {
        let marked = format!("{}-file{}", base.trim_end(), &stem[base.len()..]);
        return compose(&marked, "", ext);
    }
    compose(stem, "", ext)
}

/// The `n`th name tried when `filename` is taken: `a.png` → `a-2.png`.
pub fn numbered(filename: &str, n: u32) -> String {
    let (stem, ext) = split(filename);
    compose(stem, &format!("-{n}"), ext)
}

/// Whether `name` is `numbered(filename, n)` for some `n`.
pub fn numbers(filename: &str, name: &str) -> bool {
    let (_, tail) = numbered_bounds(filename);
    name.strip_suffix(tail.as_str())
        .and_then(|rest| rest.rsplit_once('-'))
        .and_then(|(_, n)| n.parse::<u32>().ok())
        .is_some_and(|n| n > 0 && numbered(filename, n) == name)
}

/// What every `numbered(filename, n)` starts and ends with, so a lookup can find them
/// all at once: the stem as cut for the widest number, and the extension.
pub fn numbered_bounds(filename: &str) -> (String, String) {
    let (stem, ext) = split(filename);
    let ext = cut(ext, MAX_EXTENSION);
    let tail = if ext.is_empty() {
        String::new()
    } else {
        format!(".{ext}")
    };
    let widest = format!("-{}", u32::MAX).len() + tail.len();
    let stem = cut(stem, MAX_FILENAME.saturating_sub(widest)).trim_start_matches('.');
    (stem.to_owned(), tail)
}

/// The name of a size made from `filename`: `a.png` at 640×400 as WebP → `a-640x400.webp`.
pub fn size_filename(filename: &str, width: u32, height: u32, ext: &str) -> String {
    let (stem, _) = split(filename);
    compose(stem, &format!("-{width}x{height}"), ext)
}

/// `name`, a size's file name, without the number `numbered` gave it to keep it apart from
/// another file's: `a-40x30-2.png` → `a-40x30.png`, `a-40x30-right-2.png` →
/// `a-40x30-right.png`. A name without one is returned as it is.
pub fn unnumbered(name: &str) -> String {
    let dims = |s: &str| {
        s.split_once('x').is_some_and(|(w, h)| {
            !w.is_empty() && !h.is_empty() && w.bytes().chain(h.bytes()).all(|b| b.is_ascii_digit())
        })
    };
    let (stem, ext) = split(name);
    let Some((rest, n)) = stem.rsplit_once('-') else {
        return name.to_owned();
    };
    let Ok(n) = n.parse::<u32>() else {
        return name.to_owned();
    };
    // After the size's dimensions, or after its name past them.
    let sized = rest.rsplit_once('-').is_some_and(|(before, last)| {
        dims(last) || before.rsplit_once('-').is_some_and(|(_, d)| dims(d))
    });
    let plain = compose(rest, "", ext);
    match sized && n > 0 && numbered(&plain, n) == name {
        true => plain,
        false => name.to_owned(),
    }
}

/// `name` (a size's file name) with `-<size>` before its extension, for a size whose
/// output would otherwise share another size's name without being the same image:
/// `a-100x100.png` for `right` → `a-100x100-right.png`.
pub fn suffixed_size_filename(name: &str, size: &str) -> String {
    let (stem, ext) = split(name);
    compose(stem, &format!("-{size}"), ext)
}

/// Every name `sizes` (a file's `sizes`) stores an object under, each once.
pub fn size_names(sizes: &serde_json::Map<String, Value>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for entry in sizes.values() {
        let formats = entry.get("formats").and_then(Value::as_object);
        for e in std::iter::once(entry).chain(formats.into_iter().flat_map(|f| f.values())) {
            if let Some(name) = e.get("filename").and_then(Value::as_str)
                && !out.iter().any(|n| n == name)
            {
                out.push(name.to_owned());
            }
        }
    }
    out
}

/// Renames `entry` (a size's) and each of its `formats` to what `to` gives for its
/// `filename`, where it gives one.
pub fn rename_filenames(entry: &mut Value, to: &impl Fn(&str) -> Option<String>) {
    let rename = |e: &mut Value| {
        if let Some(new) = e.get("filename").and_then(Value::as_str).and_then(to) {
            e["filename"] = new.into();
        }
    };
    rename(entry);
    if let Some(Value::Object(formats)) = entry.get_mut("formats") {
        formats.values_mut().for_each(rename);
    }
}

/// `sizes` (a file's `sizes`, each entry with its `formats`) named after `filename`, as a
/// file renamed to it has them, and each name changed as (old, new). A name suffixed with
/// its size's name (`suffixed_size_filename`) keeps the suffix.
pub fn rename_sizes(
    sizes: &mut serde_json::Map<String, Value>,
    filename: &str,
) -> Vec<(String, String)> {
    fn rename(entry: &mut Value, size: &str, filename: &str, changed: &mut Vec<(String, String)>) {
        let dimension = |k: &str| {
            entry
                .get(k)
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
        };
        let (Some(w), Some(h)) = (dimension("width"), dimension("height")) else {
            return;
        };
        let Some(old) = entry.get("filename").and_then(Value::as_str) else {
            return;
        };
        let ext = split(old).1;
        let plain = size_filename(filename, w, h, ext);
        let new = if split(old).0.ends_with(&format!("-{w}x{h}-{size}")) {
            suffixed_size_filename(&plain, size)
        } else {
            plain
        };
        if new != old {
            changed.push((old.to_owned(), new.clone()));
            entry["filename"] = new.into();
        }
    }
    let mut changed = Vec::new();
    for (size, entry) in sizes.iter_mut() {
        rename(entry, size, filename, &mut changed);
        if let Some(Value::Object(formats)) = entry.get_mut("formats") {
            for f in formats.values_mut() {
                rename(f, size, filename, &mut changed);
            }
        }
    }
    changed
}

/// `mime` without parameters, lowercased.
pub fn essence(mime: &str) -> String {
    mime.split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

/// Whether `mime` could run script or show active content on the origin serving it:
/// everything but raster images, audio, video and PDF (call 7). Every type that opens as a
/// page is sandboxed, whatever its top-level type.
pub fn sandboxed(mime: &str) -> bool {
    let m = essence(mime);
    let inert = m.starts_with("audio/")
        || m.starts_with("video/")
        || m == "application/pdf"
        || m.starts_with("image/");
    !inert || opens_as_page(&m)
}

/// Whether `mime` opens as a page of its own when visited: HTML, XHTML, XML (`text/xsl` and
/// `text/rdf` too, which browsers read as XML) and any `+xml` type, SVG among them. The file route serves these as downloads as well as sandboxed;
/// `<img>` and other embedding ignore the disposition.
pub fn opens_as_page(mime: &str) -> bool {
    let m = essence(mime);
    matches!(
        m.as_str(),
        "text/html" | "text/xml" | "application/xml" | "text/xsl" | "text/rdf"
    ) || m.ends_with("+xml")
}

/// A `Content-Disposition` of `kind` (`inline` or `attachment`) for a file named `name`.
pub fn content_disposition(kind: &str, name: &str) -> String {
    format!(
        "{kind}; filename=\"{}\"; filename*=UTF-8''{}",
        ascii_name(name),
        encoded(name, attr_char)
    )
}

/// `name` for a quoted `filename=`: printable ASCII, with anything else as `_`.
fn ascii_name(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '"' | '\\' => '_',
            c if c == ' ' || c.is_ascii_graphic() => c,
            _ => '_',
        })
        .collect()
}

/// RFC 8187's `attr-char`, what `filename*` keeps as it is.
fn attr_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b)
}

/// `s` with each byte `keep` refuses percent-encoded.
pub fn encoded(s: &str, keep: fn(u8) -> bool) -> String {
    s.bytes()
        .map(|b| match keep(b) {
            true => char::from(b).to_string(),
            false => format!("%{b:02X}"),
        })
        .collect()
}

/// Whether `mime` matches one of `patterns`, such as `image/*`; no patterns allow any type.
pub fn mime_allowed(patterns: &[String], mime: &str) -> bool {
    let mime = essence(mime);
    patterns.is_empty()
        || patterns.iter().any(|p| {
            let p = essence(p);
            match p.strip_suffix("/*") {
                Some(top) => top == "*" || mime.split('/').next() == Some(top),
                None => p == "*" || p == mime,
            }
        })
}

/// Whether the sniffed `mime`, or `filename`'s extension, is on the restricted list.
pub fn restricted(mime: &str, filename: &str) -> bool {
    let mime = essence(mime);
    let (_, ext) = split(filename);
    RESTRICTED
        .iter()
        .any(|(e, m)| *m == mime || e.eq_ignore_ascii_case(ext))
}

/// Header names `modifyResponseHeaders` can't set: the server's own safety headers, and
/// those that frame the body or let a client revalidate or resume it.
pub const PROTECTED_HEADERS: &[&str] = &[
    "content-type",
    "content-security-policy",
    "x-content-type-options",
    "content-disposition",
    "cache-control",
    "set-cookie",
    "etag",
    "last-modified",
    "accept-ranges",
    "content-length",
    "content-range",
    "content-encoding",
    "transfer-encoding",
    "connection",
];

/// Checks `u` on its own; `fields` are the collection's data fields with the built-ins in.
/// An error message starts with the option's path, such as `upload.imageSizes.0.name`.
pub(crate) fn check(u: &Upload, fields: &[Field]) -> Result<(), String> {
    let mut names = Vec::new();
    for (i, s) in u.image_sizes.iter().enumerate() {
        let at = format!("upload.imageSizes.{i}");
        if !crate::schema::is_identifier(&s.name, true) {
            return Err(format!(
                "{at}.name: `{}` must start with a letter and use only letters, digits and underscores",
                s.name
            ));
        }
        if names.contains(&s.name.as_str()) {
            return Err(format!("{at}.name: `{}` is used by another size", s.name));
        }
        names.push(&s.name);
        if s.width.is_none() && s.height.is_none() {
            return Err(format!("{at}: needs a width, a height or both"));
        }
        for (side, v) in [("width", s.width), ("height", s.height)] {
            if v == Some(0) {
                return Err(format!("{at}.{side}: must be at least 1"));
            }
        }
    }
    if let Some(t) = &u.admin_thumbnail
        && !names.contains(&t.as_str())
    {
        return Err(format!(
            "upload.adminThumbnail: `{t}` isn't one of the imageSizes"
        ));
    }
    for (i, name) in u.filename_compound_index.iter().flatten().enumerate() {
        let stored = fields.iter().any(|f| {
            &f.name == name
                && !f.computed
                && f.virtual_path.is_none()
                && !matches!(f.kind, FieldKind::Join { .. })
        });
        if !stored {
            return Err(format!(
                "upload.filenameCompoundIndex.{i}: `{name}` must name a stored top-level field"
            ));
        }
    }
    Ok(())
}

/// Where `check_headers` and `check_raw` locate a header's error. A header name is the
/// schema author's own text, so no path is read back out of its message.
pub(crate) const HEADERS: &str = "upload.modifyResponseHeaders";

/// Checks `u.modifyResponseHeaders`: names the server doesn't set itself, valid names, and
/// values with no control characters. Each error is located at `HEADERS`.
pub(crate) fn check_headers(u: &Upload) -> Result<(), SchemaError> {
    let bad = |m: String| SchemaError::InvalidOption(m).at(HEADERS);
    for (name, value) in &u.modify_response_headers {
        let at = format!("upload.modifyResponseHeaders.{name}");
        if PROTECTED_HEADERS
            .iter()
            .any(|h| h.eq_ignore_ascii_case(name))
        {
            return Err(bad(format!("{at}: the server sets this header itself")));
        }
        let token = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c);
        if name.is_empty() || !name.chars().all(token) {
            return Err(bad(format!("{at}: isn't a valid header name")));
        }
        if value.chars().any(|c| c.is_control() && c != '\t') {
            return Err(bad(format!(
                "{at}: a header value can't hold control characters"
            )));
        }
    }
    Ok(())
}

/// Checks one raw option value, named by its path, such as `upload.imageSizes.0.fit`.
type Check = fn(&Value, &str) -> Result<(), String>;

/// `v` parses as `T`, or an error at `path` in words rather than serde's type names.
fn leaf<T: serde::de::DeserializeOwned>(v: &Value, path: &str) -> Result<(), String> {
    T::deserialize(v).map(|_| ()).map_err(|e| {
        let mut m = e.to_string();
        for (from, to) in [
            ("unknown variant", "unknown value"),
            ("expected u8", "expected a whole number from 0 to 255"),
            ("expected u32", "expected a whole number"),
            ("expected u64", "expected a whole number"),
            ("a sequence", "a list"),
            ("a map", "an object"),
        ] {
            m = m.replace(from, to);
        }
        format!("{path}: {m}")
    })
}

/// `v` is an object (or `null`, when `nullable`) whose `required` keys are present and whose
/// known keys pass their checks. Unknown keys are `reject_unknown_options`'s.
fn object(
    v: &Value,
    path: &str,
    nullable: bool,
    required: &[&str],
    keys: &[(&str, Check)],
) -> Result<(), String> {
    let o = match v {
        Value::Null if nullable => return Ok(()),
        Value::Object(o) => o,
        _ => return Err(format!("{path}: expected an object")),
    };
    if let Some(r) = required.iter().find(|r| !o.contains_key(**r)) {
        return Err(format!("{path}.{r}: is required"));
    }
    for (k, v) in o {
        if let Some((_, check)) = keys.iter().find(|(name, _)| name == k) {
            check(v, &format!("{path}.{k}"))?;
        }
    }
    Ok(())
}

/// `v` is a list, each item passing `item`.
fn list(v: &Value, path: &str, item: Check) -> Result<(), String> {
    let Value::Array(items) = v else {
        return leaf::<Vec<Value>>(v, path);
    };
    for (i, v) in items.iter().enumerate() {
        item(v, &format!("{path}.{i}"))?;
    }
    Ok(())
}

fn position(v: &Value, path: &str) -> Result<(), String> {
    if let Value::String(p) = v
        && matches!(p.as_str(), "attention" | "entropy")
    {
        return Err(format!(
            "{path}: `{p}` is a strategy only sharp has; name a position such as centre or top"
        ));
    }
    leaf::<Option<Position>>(v, path)
}

fn url_pattern(v: &Value, path: &str) -> Result<(), String> {
    let text: Check = leaf::<Option<String>>;
    object(
        v,
        path,
        false,
        &["hostname"],
        &[
            ("protocol", text),
            ("hostname", |v, p| {
                leaf::<String>(v, p)?;
                let raw = v.as_str().unwrap_or_default();
                pattern_host(raw)
                    .map(drop)
                    .map_err(|why| format!("{p}: `{raw}` {why}"))
            }),
            ("port", text),
            ("pathname", text),
            ("search", text),
        ],
    )
}

fn format_options(v: &Value, path: &str) -> Result<(), String> {
    fn encode(v: &Value, path: &str) -> Result<(), String> {
        object(
            v,
            path,
            true,
            &[],
            &[
                ("quality", leaf::<Option<u8>>),
                ("lossless", leaf::<bool>),
                ("effort", leaf::<Option<u8>>),
                ("progressive", leaf::<bool>),
            ],
        )
    }
    object(
        v,
        path,
        true,
        &["format"],
        &[("format", leaf::<ImageFormat>), ("options", encode)],
    )
}

fn image_size(v: &Value, path: &str) -> Result<(), String> {
    object(
        v,
        path,
        false,
        &["name"],
        &[
            ("name", leaf::<String>),
            ("width", leaf::<Option<u32>>),
            ("height", leaf::<Option<u32>>),
            ("fit", leaf::<Fit>),
            ("position", position),
            ("withoutEnlargement", leaf::<Option<bool>>),
            ("formatOptions", format_options),
            ("crop", position),
        ],
    )
}

fn limit_input_pixels(v: &Value, path: &str) -> Result<(), String> {
    match v {
        Value::Bool(false) => Err(format!(
            "{path}: the pixel cap can't be turned off; give a number of pixels"
        )),
        Value::Bool(true) => Err(format!(
            "{path}: `true` isn't needed; leave it out for the instance's cap, or give a number of pixels"
        )),
        // In sharp, 0 means no limit, the same as `false`.
        v if v.as_u64() == Some(0) => Err(format!(
            "{path}: 0 would turn the pixel cap off, which can't be done; give a number of pixels"
        )),
        v => leaf::<Option<u64>>(v, path),
    }
}

fn paste_url(v: &Value, path: &str) -> Result<(), String> {
    match v {
        Value::Bool(_) => Ok(()),
        Value::Object(_) => object(
            v,
            path,
            false,
            &["allowList"],
            &[("allowList", |v, p| list(v, p, url_pattern))],
        ),
        _ => Err(format!(
            "{path}: must be true, false or {{\"allowList\": [{{\"hostname\": \"example.com\"}}]}}"
        )),
    }
}

fn skip_safe_fetch(v: &Value, path: &str) -> Result<(), String> {
    match v {
        Value::Bool(_) => Ok(()),
        Value::Array(_) => list(v, path, url_pattern),
        _ => Err(format!(
            "{path}: must be true, false or a list like [{{\"hostname\": \"example.com\"}}]"
        )),
    }
}

/// Values parse would refuse with a bare serde message, and sharp-only values, named by
/// path instead. `upload` is the raw option.
pub(crate) fn check_raw(upload: &Value) -> Result<(), String> {
    match upload {
        Value::Null | Value::Bool(_) => return Ok(()),
        Value::Object(_) => {}
        _ => return Err("upload: must be true, false or an object of upload options".into()),
    }
    let flag: Check = leaf::<bool>;
    let text: Check = leaf::<Option<String>>;
    let texts: Check = leaf::<Option<Vec<String>>>;
    object(
        upload,
        "upload",
        false,
        &[],
        &[
            ("storage", leaf::<String>),
            ("mimeTypes", leaf::<Vec<String>>),
            ("filesizeLimit", leaf::<Option<u64>>),
            ("imageSizes", |v, p| list(v, p, image_size)),
            ("adminThumbnail", text),
            ("crop", flag),
            ("focalPoint", flag),
            ("formatOptions", format_options),
            ("resizeOptions", |v, p| {
                object(
                    v,
                    p,
                    true,
                    &[],
                    &[
                        ("width", leaf::<Option<u32>>),
                        ("height", leaf::<Option<u32>>),
                        ("fit", leaf::<Fit>),
                        ("position", position),
                        ("withoutEnlargement", leaf::<Option<bool>>),
                    ],
                )
            }),
            ("trimOptions", |v, p| {
                object(
                    v,
                    p,
                    true,
                    &[],
                    &[
                        ("background", leaf::<Option<String>>),
                        ("threshold", leaf::<Option<u8>>),
                    ],
                )
            }),
            ("withMetadata", flag),
            ("constructorOptions", |v, p| {
                object(
                    v,
                    p,
                    true,
                    &[],
                    &[
                        ("limitInputPixels", limit_input_pixels),
                        ("failOn", leaf::<FailOn>),
                    ],
                )
            }),
            ("staticDir", text),
            ("disableLocalStorage", flag),
            ("filesRequiredOnCreate", flag),
            ("filenameCompoundIndex", texts),
            ("pasteURL", paste_url),
            ("skipSafeFetch", skip_safe_fetch),
            ("allowRestrictedFileTypes", flag),
            ("bulkUpload", flag),
            ("displayPreview", flag),
            ("hideFileInputOnCreate", flag),
            ("hideRemoveFile", flag),
            ("cacheTags", flag),
            ("modifyResponseHeaders", |v, p| {
                let Value::Object(o) = v else {
                    return leaf::<BTreeMap<String, String>>(v, p);
                };
                for (name, value) in o {
                    leaf::<String>(value, &format!("{p}.{name}"))?;
                }
                Ok(())
            }),
        ],
    )?;
    // Anything the checks above missed still gets a path.
    Upload::deserialize(upload)
        .map(|_| ())
        .map_err(|e| format!("upload: {e}"))
}

/// `uploadEdits` on a PATCH: a crop of the stored original, a new focal point, or both.
/// Read by `UploadEdits::parse`, which refuses unknown keys as `deny_unknown_fields` would,
/// but at their own path.
#[derive(Debug, Clone, PartialEq)]
pub struct UploadEdits {
    pub crop: Option<CropRect>,
    pub focal_point: Option<FocalPoint>,
}

/// A crop of the stored original, as it's shown: upright, the way `width` and `height`
/// describe it.
#[derive(Debug, Clone, PartialEq)]
pub struct CropRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub unit: CropUnit,
}

/// `"px"` (the default) or `"%"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CropUnit {
    Px,
    Percent,
}

/// Percent across and down, 0 to 100.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FocalPoint {
    pub x: f64,
    pub y: f64,
}

/// Where `uploadEdits` sits in a request body, for error paths.
pub const UPLOAD_EDITS: &str = "uploadEdits";

fn edit_error(path: &str, message: &str) -> FieldError {
    FieldError {
        path: format!("{UPLOAD_EDITS}{path}"),
        message: message.into(),
    }
}

/// The object at `path` with only `keys`, an error at each other key.
fn edit_object<'a>(
    v: &'a Value,
    path: &str,
    keys: &[&str],
    errors: &mut Vec<FieldError>,
) -> Option<&'a serde_json::Map<String, Value>> {
    let Some(o) = v.as_object() else {
        errors.push(edit_error(path, "expected an object"));
        return None;
    };
    for k in o.keys().filter(|k| !keys.contains(&k.as_str())) {
        errors.push(edit_error(&format!("{path}.{k}"), "unknown field"));
    }
    Some(o)
}

/// The finite number at `key` of `o`, an error when it's missing or isn't one.
fn edit_number(
    o: &serde_json::Map<String, Value>,
    path: &str,
    key: &str,
    errors: &mut Vec<FieldError>,
) -> Option<f64> {
    let n = o.get(key).and_then(Value::as_f64).filter(|n| n.is_finite());
    if n.is_none() {
        errors.push(edit_error(&format!("{path}.{key}"), "expected a number"));
    }
    n
}

impl UploadEdits {
    /// `v`, the value of `uploadEdits`; every problem found, each at its own path under
    /// `uploadEdits`. A crop's values can't be negative; a focal point's are 0 to 100.
    pub fn parse(v: &Value) -> Result<Self, Vec<FieldError>> {
        let mut errors = Vec::new();
        let mut edits = UploadEdits {
            crop: None,
            focal_point: None,
        };
        if let Some(o) = edit_object(v, "", &["crop", "focalPoint"], &mut errors) {
            if let Some(c) = o.get("crop") {
                edits.crop = parse_crop(c, &mut errors);
            }
            if let Some(f) = o.get("focalPoint") {
                edits.focal_point = parse_focal(f, &mut errors);
            }
        }
        if errors.is_empty() {
            Ok(edits)
        } else {
            Err(errors)
        }
    }
}

fn parse_crop(v: &Value, errors: &mut Vec<FieldError>) -> Option<CropRect> {
    let path = ".crop";
    let o = edit_object(v, path, &["x", "y", "width", "height", "unit"], errors)?;
    let unit = match o.get("unit") {
        None => Some(CropUnit::Px),
        Some(u) if u == "px" => Some(CropUnit::Px),
        Some(u) if u == "%" => Some(CropUnit::Percent),
        Some(_) => {
            errors.push(edit_error(".crop.unit", "expected \"px\" or \"%\""));
            None
        }
    };
    let mut at = |key| {
        let n = edit_number(o, path, key, errors)?;
        if n < 0.0 {
            errors.push(edit_error(&format!("{path}.{key}"), "can't be negative"));
            return None;
        }
        Some(n)
    };
    let (x, y, width, height) = (at("x"), at("y"), at("width"), at("height"));
    Some(CropRect {
        x: x?,
        y: y?,
        width: width?,
        height: height?,
        unit: unit?,
    })
}

fn parse_focal(v: &Value, errors: &mut Vec<FieldError>) -> Option<FocalPoint> {
    let path = ".focalPoint";
    let o = edit_object(v, path, &["x", "y"], errors)?;
    let mut at = |key| {
        let n = edit_number(o, path, key, errors)?;
        if !(0.0..=100.0).contains(&n) {
            errors.push(edit_error(&format!("{path}.{key}"), "must be 0 to 100"));
            return None;
        }
        Some(n)
    };
    let (x, y) = (at("x"), at("y"));
    Some(FocalPoint { x: x?, y: y? })
}

impl CropRect {
    /// The crop of a `width`×`height` image as whole pixels `(x, y, width, height)`.
    /// Pixel values are rounded independently, halves away from zero.
    /// Percent crops use the rounded start and the rounded-up end, bounded by
    /// the image, while preserving the existing no-area and bounds checks.
    pub fn pixels(&self, width: u32, height: u32) -> Result<(u32, u32, u32, u32), FieldError> {
        let to_px = |v: f64, whole: u32| match self.unit {
            CropUnit::Px => v.round(),
            CropUnit::Percent => (v * f64::from(whole) / 100.0).round(),
        };
        let at = |key: &str, message: &str| edit_error(&format!(".crop.{key}"), message);
        // Every value is finite and not negative, so this only saturates far past the image.
        let px = |v: f64, whole: u32| to_px(v, whole).min(f64::from(u32::MAX)) as u32;

        let axis = |start: f64, size: f64, whole: u32| {
            let (pos, len) = (px(start, whole), px(size, whole));
            if self.unit == CropUnit::Px || whole == 0 {
                return (pos, len);
            }
            // A positive crop starting at the far edge takes the last pixel.
            if start == 100.0 && size > 0.0 {
                return (whole - 1, 1);
            }
            // Preserve the existing checks for empty and out-of-bounds crops.
            if len == 0 || start + size > 100.0 {
                return (pos, len);
            }
            let start_px = pos.min(whole - 1);
            // Avoid adding a pixel when floating-point noise puts an
            // otherwise integral boundary slightly above the integer.
            let end_px = ((start + size) * f64::from(whole) / 100.0 - 1e-9).ceil() as u32;
            let end_px = end_px.min(whole).max(start_px + 1);
            (start_px, end_px - start_px)
        };

        let (x, w) = axis(self.x, self.width, width);
        let (y, h) = axis(self.y, self.height, height);

        if w == 0 {
            return Err(at("width", "the crop has no area"));
        }
        if h == 0 {
            return Err(at("height", "the crop has no area"));
        }
        if x >= width {
            return Err(at(
                "x",
                &format!("past the image, which is {width} pixels wide"),
            ));
        }
        if y >= height {
            return Err(at(
                "y",
                &format!("past the image, which is {height} pixels high"),
            ));
        }
        if u64::from(x) + u64::from(w) > u64::from(width) {
            return Err(at(
                "width",
                &format!("reaches past the image, which is {width} pixels wide"),
            ));
        }
        if u64::from(y) + u64::from(h) > u64::from(height) {
            return Err(at(
                "height",
                &format!("reaches past the image, which is {height} pixels high"),
            ));
        }
        Ok((x, y, w, h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_sizes_lose_their_number() {
        assert_eq!(unnumbered("a-40x30-2.png"), "a-40x30.png");
        assert_eq!(unnumbered("a-40x30-right-1.webp"), "a-40x30-right.webp");
        assert_eq!(unnumbered("a-40x30.png"), "a-40x30.png");
        assert_eq!(unnumbered("a-40x30-right.png"), "a-40x30-right.png");
        assert_eq!(
            unnumbered("a-2.png"),
            "a-2.png",
            "an original's number isn't a size's"
        );
    }

    #[test]
    fn active_types_are_sandboxed() {
        for m in [
            "image/png",
            "image/webp",
            "audio/mpeg",
            "video/mp4",
            "application/pdf",
        ] {
            assert!(!sandboxed(m), "{m}");
        }
        for m in [
            "image/svg+xml",
            "text/html",
            "text/plain",
            "application/xml",
            "IMAGE/SVG+XML",
        ] {
            assert!(sandboxed(m), "{m}");
        }
    }

    #[test]
    fn pages_are_html_xhtml_and_xml() {
        for m in [
            "image/svg+xml",
            "IMAGE/SVG+XML; charset=utf-8",
            "text/html",
            "application/xhtml+xml",
            "text/xml",
            "application/xml",
            "application/rss+xml",
            "text/xsl",
            "text/rdf",
            "image/x+xml",
            "audio/x+xml",
            "video/x+xml",
        ] {
            assert!(opens_as_page(m), "{m}");
            // A page is never served as inert, so never through an unsandboxed signed link.
            assert!(sandboxed(m), "{m}");
        }
        for m in [
            "image/png",
            "audio/mpeg",
            "video/mp4",
            "text/plain",
            "application/pdf",
            "application/json",
        ] {
            assert!(!opens_as_page(m), "{m}");
        }
    }

    #[test]
    fn names_are_encoded_for_headers() {
        assert_eq!(ascii_name("café \"x\".png"), "caf_ _x_.png");
        assert_eq!(encoded("café 1.png", attr_char), "caf%C3%A9%201.png");
        assert_eq!(
            content_disposition("attachment", "café.xml"),
            "attachment; filename=\"caf_.xml\"; filename*=UTF-8''caf%C3%A9.xml"
        );
    }

    #[test]
    fn focal_fields_come_with_the_focal_point() {
        let names = |u: &Upload| -> Vec<String> {
            upload_fields(u, &[]).into_iter().map(|f| f.name).collect()
        };
        let on = names(&Upload::default());
        assert!(
            on.contains(&"focalX".into()) && on.contains(&"focalY".into()),
            "{on:?}"
        );
        let off = Upload {
            focal_point: false,
            ..Upload::default()
        };
        let n = names(&off);
        assert!(!n.iter().any(|n| n.starts_with("focal")), "{n:?}");
        assert_eq!(n.len(), on.len() - 2, "{n:?}");
        // A field of that name is then the schema's own, of any type.
        assert_eq!(built_in_kind(&off, "focalX"), None);
    }

    #[test]
    fn hash_built_ins_follow_blurhash() {
        let u = Upload::default();
        let names: Vec<String> = upload_fields(&u, &[]).into_iter().map(|f| f.name).collect();
        assert!(
            names.ends_with(&[
                "blurhash".into(),
                "sha256".into(),
                "storedSha256".into(),
                "hashSkipped".into()
            ]),
            "{names:?}"
        );
        for name in ["blurhash", "sha256", "storedSha256"] {
            assert!(SERVER_SET.contains(&name), "{name}");
            assert_eq!(built_in_kind(&u, name), Some("text"), "{name}");
            // A user field of that name keeps its label and takes the built-in's type,
            // read-only.
            let user: Field = serde_json::from_value(
                json!({"name": name, "type": "text", "label": "Mine", "maxLength": 3}),
            )
            .unwrap();
            let merged = upload_fields(&u, &[user]);
            let f = merged.iter().find(|f| f.name == name).unwrap();
            assert_eq!(f.label.as_deref(), Some("Mine"), "{name}");
            assert!(f.admin.read_only && !f.computed, "{name}");
            assert!(
                matches!(
                    f.kind,
                    FieldKind::Text {
                        max_length: None,
                        ..
                    }
                ),
                "{name}"
            );
        }
    }

    #[test]
    fn hash_skipped_is_read_where_sha256_is() {
        let u = Upload::default();
        let field = |fields: &[Field], name: &str| -> Field {
            fields.iter().find(|f| f.name == name).unwrap().clone()
        };
        let plain = upload_fields(&u, &[]);
        let skipped = field(&plain, "hashSkipped");
        assert!(SERVER_SET.contains(&"hashSkipped"));
        assert_eq!(skipped.kind.name(), "boolean");
        assert!(skipped.admin.read_only && skipped.access.is_none());
        let rules = json!({"read": {"role": "editor"}});
        let sha: Field =
            serde_json::from_value(json!({"name": "sha256", "type": "text", "access": rules}))
                .unwrap();
        let ruled = upload_fields(&u, std::slice::from_ref(&sha));
        assert_eq!(
            field(&ruled, "hashSkipped").access,
            field(&ruled, "sha256").access
        );
        assert!(field(&ruled, "hashSkipped").access.is_some());
        // Its own rules win.
        let own: Field = serde_json::from_value(
            json!({"name": "hashSkipped", "type": "checkbox", "access": {"read": false}}),
        )
        .unwrap();
        let ruled = upload_fields(&u, &[sha, own.clone()]);
        assert_eq!(field(&ruled, "hashSkipped").access, own.access);
    }

    #[test]
    fn upload_edits_are_read_with_paths() {
        let e = UploadEdits::parse(&json!({
            "crop": {"x": 10, "y": 12.5, "width": 40, "height": 37.5, "unit": "%"},
            "focalPoint": {"x": 20, "y": 80}
        }))
        .unwrap();
        assert_eq!(e.focal_point, Some(FocalPoint { x: 20.0, y: 80.0 }));
        let crop = e.crop.unwrap();
        assert_eq!(crop.unit, CropUnit::Percent);
        assert_eq!(crop.pixels(1000, 800), Ok((100, 100, 400, 300)));
        let px =
            UploadEdits::parse(&json!({"crop": {"x": 100, "y": 100, "width": 400, "height": 300}}))
                .unwrap();
        assert_eq!(px.crop.unwrap().pixels(1000, 800), Ok((100, 100, 400, 300)));
        let paths = |v: Value| -> Vec<String> {
            UploadEdits::parse(&v)
                .unwrap_err()
                .into_iter()
                .map(|e| e.path)
                .collect()
        };
        assert_eq!(paths(json!({"spin": 1})), ["uploadEdits.spin"]);
        assert_eq!(paths(json!([])), ["uploadEdits"]);
        assert_eq!(
            paths(json!({"crop": {"x": 0, "y": 0, "width": 1, "height": 1, "z": 1}})),
            ["uploadEdits.crop.z"]
        );
        assert_eq!(
            paths(json!({"crop": {"x": -1, "y": "a", "width": 1, "height": 1, "unit": "em"}})),
            [
                "uploadEdits.crop.unit",
                "uploadEdits.crop.x",
                "uploadEdits.crop.y"
            ]
        );
        assert_eq!(paths(json!({"crop": {"x": 0}})).len(), 3);
        assert_eq!(
            paths(json!({"focalPoint": {"x": 101, "y": -0.5}})),
            ["uploadEdits.focalPoint.x", "uploadEdits.focalPoint.y"]
        );
        assert_eq!(
            paths(json!({"focalPoint": {"x": 1, "y": 2, "z": 3}})),
            ["uploadEdits.focalPoint.z"]
        );
        assert!(UploadEdits::parse(&json!({"focalPoint": {"x": 0, "y": 100}})).is_ok());
    }

    #[test]
    fn crops_stay_inside_the_image() {
        let rect = |x, y, width, height, unit| CropRect {
            x,
            y,
            width,
            height,
            unit,
        };
        let at = |r: CropRect| r.pixels(1000, 800).map_err(|e| e.path);
        assert_eq!(
            at(rect(0.0, 0.0, 1000.0, 800.0, CropUnit::Px)),
            Ok((0, 0, 1000, 800))
        );
        assert_eq!(
            at(rect(0.0, 0.0, 100.0, 100.0, CropUnit::Percent)),
            Ok((0, 0, 1000, 800))
        );
        // Halves round away from zero, each value on its own.
        assert_eq!(at(rect(0.5, 0.4, 1.5, 2.5, CropUnit::Px)), Ok((1, 0, 2, 3)));
        assert_eq!(
            at(rect(0.05, 0.0, 0.05, 50.0, CropUnit::Percent)),
            Ok((1, 0, 1, 400))
        );
        for (r, path) in [
            (
                rect(0.0, 0.0, 0.0, 10.0, CropUnit::Px),
                "uploadEdits.crop.width",
            ),
            (
                rect(0.0, 0.0, 10.0, 0.4, CropUnit::Px),
                "uploadEdits.crop.height",
            ),
            (
                rect(0.0, 0.0, 0.04, 10.0, CropUnit::Percent),
                "uploadEdits.crop.width",
            ),
            (
                rect(1000.0, 0.0, 1.0, 1.0, CropUnit::Px),
                "uploadEdits.crop.x",
            ),
            (
                rect(0.0, 800.0, 1.0, 1.0, CropUnit::Px),
                "uploadEdits.crop.y",
            ),
            (
                rect(600.0, 0.0, 401.0, 1.0, CropUnit::Px),
                "uploadEdits.crop.width",
            ),
            (
                rect(0.0, 50.0, 1.0, 50.1, CropUnit::Percent),
                "uploadEdits.crop.height",
            ),
            (
                rect(0.0, 0.0, 1e300, 1.0, CropUnit::Px),
                "uploadEdits.crop.width",
            ),
        ] {
            assert_eq!(at(r.clone()), Err(path.to_owned()), "{r:?}");
        }
    }

    #[test]
    fn percent_crops_at_image_edges() {
        let rect = |x, y, width, height| CropRect {
            x,
            y,
            width,
            height,
            unit: CropUnit::Percent,
        };

        assert_eq!(rect(50.0, 0.0, 50.0, 100.0).pixels(3, 5), Ok((2, 0, 1, 5)));
        assert_eq!(rect(100.0, 0.0, 5.0, 100.0).pixels(3, 5), Ok((2, 0, 1, 5)));
        assert_eq!(rect(0.0, 0.0, 100.0, 100.0).pixels(3, 5), Ok((0, 0, 3, 5)));
        assert_eq!(rect(0.0, 50.0, 100.0, 50.0).pixels(5, 3), Ok((0, 2, 5, 1)));
        assert_eq!(rect(0.0, 100.0, 100.0, 5.0).pixels(5, 3), Ok((0, 2, 5, 1)));
        // Floating-point noise must not add an extra pixel.
        assert_eq!(
            rect(0.0, 0.0, 32.2, 100.0).pixels(500, 5),
            Ok((0, 0, 161, 5))
        );
        assert_eq!(rect(0.1, 0.0, 1.1, 100.0).pixels(500, 5), Ok((1, 0, 5, 5)));
        assert_eq!(
            rect(0.0, 0.0, 100.0, 32.2).pixels(5, 500),
            Ok((0, 0, 5, 161))
        );
    }

    #[test]
    fn pattern_hosts_are_read_as_urls_read_them() {
        for (raw, want) in [
            ("Example.COM", "example.com"),
            ("example.com.", "example.com"),
            ("bücher.de", "xn--bcher-kva.de"),
            ("*.Bücher.de.", "*.xn--bcher-kva.de"),
            ("**.example.com", "**.example.com"),
            ("::1", "[::1]"),
            ("[0:0::1]", "[::1]"),
            ("2001:DB8::1", "[2001:db8::1]"),
            ("127.1", "127.0.0.1"),
        ] {
            assert_eq!(pattern_host(raw).as_deref(), Ok(want), "{raw}");
        }
        for bad in [
            "",
            ".",
            "exa mple.com",
            "a/b",
            "[::1",
            "*.",
            "x:y",
            "*",
            "**",
            "*.10.0.0.1",
            "**.[::1]",
            "*.::1",
            "*.*.example.com",
        ] {
            assert!(pattern_host(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn renamed_files_rename_their_sizes() {
        let mut sizes = json!({
            "thumb": {"width": 40, "height": 30, "filename": "a-40x30.png",
                      "formats": {"avif": {"width": 40, "height": 30, "filename": "a-40x30.avif"},
                                  "webp": null}},
            "big": {"width": null, "height": null, "filename": null},
            "pending": null
        });
        let changed = rename_sizes(sizes.as_object_mut().unwrap(), "a-1.png");
        assert_eq!(
            changed,
            [
                ("a-40x30.png".to_owned(), "a-1-40x30.png".to_owned()),
                ("a-40x30.avif".to_owned(), "a-1-40x30.avif".to_owned()),
            ]
        );
        assert_eq!(sizes["thumb"]["filename"], "a-1-40x30.png");
        assert_eq!(
            sizes["thumb"]["formats"]["avif"]["filename"],
            "a-1-40x30.avif"
        );
        assert_eq!(sizes["big"]["filename"], Value::Null);
        let mut suffixed = json!({"right": {"width": 4, "height": 4,
                                            "filename": suffixed_size_filename("a-4x4.png", "right")}});
        assert_eq!(suffixed["right"]["filename"], "a-4x4-right.png");
        rename_sizes(suffixed.as_object_mut().unwrap(), "b.png");
        assert_eq!(
            suffixed["right"]["filename"], "b-4x4-right.png",
            "keeps its suffix"
        );
        assert_eq!(sizes["pending"], Value::Null);
    }

    #[test]
    fn filenames_are_made_safe() {
        let long = format!("{}.png", "é".repeat(150));
        for (raw, want) in [
            ("../../etc/passwd", "passwd"),
            ("..\\..\\boot.ini", "boot.ini"),
            (".htaccess", "htaccess"),
            ("CON.txt", "CON-file.txt"),
            ("lpt1", "lpt1-file"),
            ("con.tar.gz", "con-file.tar.gz"),
            ("aux .txt", "aux-file.txt"),
            ("a\u{202E}gnp.exe", "agnp.exe"),
            ("a\u{0}b\nc.png", "abc.png"),
            ("", "file"),
            ("..", "file"),
            ("photo.jpg", "photo.jpg"),
            ("COM0.txt", "COM0-file.txt"),
            ("lpt0", "lpt0-file"),
            ("COM\u{b9}.txt", "COM\u{b9}-file.txt"),
            ("lpt\u{b3}", "lpt\u{b3}-file"),
            ("CONIN$", "CONIN$-file"),
            ("conout$.log", "conout$-file.log"),
        ] {
            assert_eq!(sanitize_filename(raw), want, "{raw:?}");
        }
        let safe = sanitize_filename(&long);
        assert!(safe.len() <= 255 && safe.ends_with(".png"), "{safe}");
        assert!(safe.trim_end_matches(".png").chars().all(|c| c == 'é'));
        assert_eq!(numbered("a.png", 2), "a-2.png");
        assert_eq!(numbered("README", 1), "README-1");
        assert!(numbered(&safe, 12).len() <= 255);
        assert!(numbered(&safe, 12).ends_with("-12.png"));
        assert_eq!(size_filename("a.png", 640, 400, "webp"), "a-640x400.webp");
        for name in [
            "a.png".to_owned(),
            "README".to_owned(),
            safe.clone(),
            format!("{}.{}", "é".repeat(200), "x".repeat(40)),
            "...".to_owned(),
        ] {
            let (head, tail) = numbered_bounds(&name);
            for n in [1, 9, 10, 99, 100, 12345, u32::MAX] {
                let made = numbered(&name, n);
                assert!(
                    made.starts_with(&head) && made.ends_with(&tail),
                    "{made:?} {head:?} {tail:?}"
                );
                assert!(numbers(&name, &made), "{made:?}");
            }
        }
        // What only shares the stem and the extension isn't in the series.
        for (name, other) in [
            ("README", "README.md"),
            ("README", "README-old.txt"),
            ("README", "README-1.md"),
            ("a.png", "a-x.png"),
            ("a.png", "a-+2.png"),
            ("a.png", "a-02.png"),
            ("a.png", "a--2.png"),
            ("a.png", "a-0.png"),
            ("a.png", "a.png"),
        ] {
            assert!(!numbers(name, other), "{other:?}");
        }
        assert_eq!(
            numbered_bounds("a.png"),
            ("a".to_owned(), ".png".to_owned())
        );
        // Never a leading dot, a trailing dot or space, or empty, whatever is cut.
        let ext = "x".repeat(300);
        let long_ext = format!("a.{ext}");
        assert_eq!(sanitize_filename(&long_ext), format!("a.{}", &ext[..32]));
        let spaced = format!("{} b", "a".repeat(254));
        assert_eq!(sanitize_filename(&spaced), "a".repeat(254));
        for made in [
            numbered(&long_ext, 2),
            size_filename(&long_ext, 1, 1, &ext),
            size_filename(".png", 1, 1, "webp"),
            numbered("...", 3),
            numbered(&spaced, 7),
        ] {
            assert!(
                !made.is_empty()
                    && made.len() <= 255
                    && !made.starts_with('.')
                    && !made.ends_with(['.', ' ']),
                "{made:?}"
            );
        }
        assert_eq!(size_filename(".png", 1, 1, "webp"), "png-1x1.webp");
    }

    #[test]
    fn mime_and_restricted() {
        let images = vec!["image/*".to_owned()];
        assert!(mime_allowed(&images, "image/png"));
        assert!(mime_allowed(&images, "IMAGE/PNG; charset=binary"));
        assert!(!mime_allowed(&images, "application/pdf"));
        assert!(mime_allowed(&[], "application/pdf"));
        assert!(mime_allowed(&["application/pdf".into()], "application/pdf"));
        assert!(mime_allowed(&["*/*".into()], "text/plain"));
        assert!(restricted("text/x-shellscript", "a.sh"));
        assert!(restricted("image/png", "a.php"));
        assert!(restricted("application/x-msdownload", "a.png"));
        assert!(restricted("image/png", "A.EXE"));
        assert!(!restricted("image/png", "a.png"));
        assert!(!restricted("image/png", "exe"));
    }
}
