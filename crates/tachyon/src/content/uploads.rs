//! Local files uploaded once, by content hash (spec D7, D8, D14).

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use reqwest::multipart::{Form, Part};
use serde_json::{Map, Value};
use tachyon_core::normalize_date_time;
use tokio::io::AsyncReadExt;
use uuid::Uuid;

use super::push::{Why, find};
use super::{Remote, Site, as_id, draft_param, files};
use crate::client::{self, Client, Failure, Fatal, Method};

/// The server's answer to a create naming an id that's taken (`tachyon-api` `ID_TAKEN`).
const ID_TAKEN: &str = "that id is taken; leave `id` out to get a new one";

/// An upload's cap where its collection shows no `filesizeLimit` (spec D14).
pub const UPLOAD_CAP: u64 = 1 << 30;

/// How a local file got its upload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// One already here: by its sidecar's `id`, or by its hash.
    Matched,
    /// A new upload; in a dry run, its id is nil.
    Uploaded,
    /// The sidecar's document, whose file had other bytes or no hash: its file replaced.
    Replaced,
}

/// What a lookup found for one file in one collection.
#[derive(Debug, Clone, Copy)]
enum Found {
    Matched(Uuid),
    Replace(Uuid),
    New,
}

/// A file as push hashed it: what's uploaded must be these bytes.
#[derive(Debug, Clone, PartialEq)]
struct Hashed {
    /// SHA-256, in hex.
    hash: String,
    len: u64,
    /// Device and inode, and the modification time, as it was read.
    at: (u64, u64, Option<SystemTime>),
}

impl Hashed {
    fn at(meta: &std::fs::Metadata) -> (u64, u64, Option<SystemTime>) {
        (meta.dev(), meta.ino(), meta.modified().ok())
    }
}

/// The run's uploads: each file hashed once, looked up once and uploaded once.
pub struct Uploads {
    dir: PathBuf,
    /// Each file as it was hashed, by path under `dir`.
    hashed: HashMap<PathBuf, Hashed>,
    /// What the lookup found, by collection and path.
    found: HashMap<(String, PathBuf), Found>,
    /// What's written, by collection and path: its id and how, or why it failed.
    done: HashMap<(String, PathBuf), Result<(Uuid, Outcome), String>>,
    /// Ids by collection and hash, of what's matched or written.
    by_hash: HashMap<(String, String), Uuid>,
    /// Hashes a dry run would upload, so a second path with the same bytes isn't twice.
    planned: HashSet<(String, String)>,
    /// The `updatedAt` each upload or replacement answered with, by id.
    updated: HashMap<Uuid, String>,
    /// Whether each collection still has a file the server hasn't hashed, once asked.
    unhashed: HashMap<String, bool>,
}

/// Stops the run: the key can't filter `target` by its hashes (spec D8, M11).
pub fn unreadable_hashes(target: &str) -> Fatal {
    Fatal(format!(
        "this key can't read the file hashes in {target}; give it read on {target}'s filename, sha256 and storedSha256, or every push would upload again"
    ))
}

/// Whether the key reads every field push asks hashes by in `r` (`unhashed` filters by
/// `filename` too): in the schema it was shown, and not refused by its access entry.
pub fn hashes_readable(r: &Remote) -> bool {
    ["filename", "sha256", "storedSha256"].iter().all(|k| {
        r.schema.data().iter().any(|f| f.name == *k)
            && r.access.get("fields").is_none_or(|a| a[*k]["read"] == true)
    })
}

/// `n` bytes, as a line says it: `412 KB`.
pub fn size(n: u64) -> String {
    match n {
        n if n < 1024 => format!("{n} bytes"),
        n if n < 1024 * 1024 => format!("{} KB", n.div_ceil(1024)),
        n => format!("{:.1} MB", n as f64 / (1024.0 * 1024.0)),
    }
}

/// The most bytes an upload to `r` may hold.
fn cap(r: &Remote) -> u64 {
    (r.schema.upload.as_ref())
        .and_then(|u| u.filesize_limit)
        .unwrap_or(UPLOAD_CAP)
}

impl Uploads {
    pub fn new(dir: &Path) -> Uploads {
        Uploads {
            dir: dir.to_path_buf(),
            hashed: HashMap::new(),
            found: HashMap::new(),
            done: HashMap::new(),
            by_hash: HashMap::new(),
            planned: HashSet::new(),
            updated: HashMap::new(),
            unhashed: HashMap::new(),
        }
    }

    /// The SHA-256 of `file` (under the push folder), once it's hashed.
    pub fn hash_of(&self, file: &Path) -> Option<&str> {
        self.hashed.get(file).map(|h| h.hash.as_str())
    }

    /// The `updatedAt` of the upload `id` as this run's upload or replacement left it.
    pub fn updated_at(&self, id: Uuid) -> Option<&str> {
        self.updated.get(&id).map(String::as_str)
    }

    /// The size of `file` (under the push folder), once it's hashed.
    pub fn size(&self, file: &Path) -> u64 {
        self.hashed.get(file).map_or(0, |h| h.len)
    }

    /// The upload in `target` for `file` (a path under the push folder, checked by
    /// `files::open_local`), in D7's one order (m8): the sidecar's `sidecar_id` where that
    /// document is here, its file replaced in place when its hashes are null or differ
    /// (N6); else the oldest published document with the file's hash, then the oldest
    /// draft-only one; else a new upload, with `data` as its `_data` where it has any.
    /// `dry_run` only reads, and gives a new upload the nil id. Uploads are never sent again
    /// (spec D15); a lookup is a GET, retried like any. A key that can't filter by hash
    /// stops the run.
    #[allow(clippy::too_many_arguments)]
    pub async fn resolve(
        &mut self,
        client: &Client,
        site: &Site,
        target: &str,
        file: &Path,
        sidecar_id: Option<Uuid>,
        data: &Map<String, Value>,
        dry_run: bool,
    ) -> Result<(Uuid, Outcome), Why> {
        let key = (target.to_owned(), file.to_path_buf());
        if let Some(done) = self.done.get(&key) {
            return done.clone().map_err(Why::File);
        }
        let r = (site.collections.get(target))
            .filter(|r| r.schema.upload.is_some())
            .ok_or_else(|| format!("{target} isn't an upload collection this key can see"))?;
        let hash = self.hash(r, target, file)?.hash;
        let found = match self.found.get(&key) {
            Some(f) => *f,
            None => {
                let f = self.look(client, r, target, &hash, sidecar_id).await?;
                self.found.insert(key.clone(), f);
                f
            }
        };
        let at_hash = (target.to_owned(), hash);
        let sent = match found {
            Found::Matched(id) => Ok((id, Outcome::Matched)),
            Found::Replace(_) if !sendable(file) => Err(UNSENDABLE.to_owned()),
            Found::New if !sendable(file) && !self.by_hash.contains_key(&at_hash) => {
                Err(UNSENDABLE.to_owned())
            }
            Found::Replace(id) if dry_run => return Ok((id, Outcome::Replaced)),
            Found::Replace(id) => {
                let path = format!("api/{}/{id}?skipUnchanged=true", client::segment(target)?);
                let none = Map::new();
                (self.send(client, Method::PATCH, &path, file, &none).await?)
                    .map(|_| (id, Outcome::Replaced))
            }
            Found::New => match self.by_hash.get(&at_hash).copied() {
                Some(id) => Ok((id, Outcome::Matched)),
                // Before the backfill, the file may be here under no hash: uploaded, it'd be
                // a second copy, and the post would link that (spec D8, N6).
                None if self.unhashed(client, r, target).await? => Err(format!(
                    "{target} still has files the server hasn't hashed; push again once it has, or this would upload a second copy"
                )),
                None if dry_run => {
                    let first = self.planned.insert(at_hash);
                    return Ok(match first {
                        true => (Uuid::nil(), Outcome::Uploaded),
                        false => (Uuid::nil(), Outcome::Matched),
                    });
                }
                None => {
                    let path = format!("api/{}", client::segment(target)?);
                    (self.send(client, Method::POST, &path, file, data).await?)
                        .map(|id| (id, Outcome::Uploaded))
                }
            },
        };
        if dry_run {
            return sent.map_err(Why::File);
        }
        if let Ok((id, _)) = &sent {
            self.by_hash.insert(at_hash, *id);
        }
        self.done.insert(key, sent.clone());
        sent.map_err(Why::File)
    }

    /// `file`'s SHA-256 and size, read in pieces: never more than `r`'s cap, checked from
    /// its metadata first.
    fn hash(&mut self, r: &Remote, target: &str, file: &Path) -> Result<Hashed, String> {
        let cap = cap(r);
        if let Some(h) = self.hashed.get(file) {
            return match h.len > cap {
                true => Err(too_big(file, h.len, target, cap)),
                false => Ok(h.clone()),
            };
        }
        let (f, meta) = files::open_inside(&self.dir, file)?;
        if meta.len() > cap {
            return Err(too_big(file, meta.len(), target, cap));
        }
        let mut hash = tachyon_media::Hasher::default();
        let mut buf = vec![0; 64 << 10];
        let mut read = 0u64;
        // shortcut: hashed on the runtime's thread; push is sequential, so nothing waits on
        // it but this run
        let mut f = f.take(cap + 1);
        loop {
            let n = (f.read(&mut buf)).map_err(|e| format!("{}: {e}", file.display()))?;
            if n == 0 {
                break;
            }
            read += n as u64;
            hash.update(&buf[..n]);
        }
        if read > cap {
            return Err(too_big(file, read, target, cap));
        }
        let out = Hashed {
            hash: hash.finish(),
            len: read,
            at: Hashed::at(&meta),
        };
        self.hashed.insert(file.to_path_buf(), out.clone());
        Ok(out)
    }

    /// Whether `target` still has a document whose file the server hasn't hashed, leaving
    /// out each it gave up on (`hashSkipped`) and each with no file, which never will be:
    /// one GET, drafts too where the key reads them, asked once a run. A server without
    /// `hashSkipped` is asked without it.
    async fn unhashed(&mut self, client: &Client, r: &Remote, target: &str) -> Result<bool, Why> {
        if let Some(any) = self.unhashed.get(target) {
            return Ok(*any);
        }
        let base = format!(
            "api/{}?where[sha256][exists]=false&where[filename][exists]=true&limit=1&depth=0{}",
            client::segment(target)?,
            draft_param(r)
        );
        let mut v = None;
        for list in [format!("{base}&where[hashSkipped][exists]=false"), base] {
            match client.get_json(&list).await {
                Ok(got) => {
                    v = Some(got);
                    break;
                }
                Err(Failure::Status { status: 400, .. }) => {}
                Err(e) => return Err(super::push::failed(client, "GET", &list, e)),
            }
        }
        let Some(v) = v else {
            return Err(Why::Stop(unreadable_hashes(target)));
        };
        let any = v["docs"].as_array().is_some_and(|d| !d.is_empty());
        self.unhashed.insert(target.to_owned(), any);
        Ok(any)
    }

    /// Looks `hash` up in `target`: by the sidecar's id first, then by either hash.
    async fn look(
        &self,
        client: &Client,
        r: &Remote,
        target: &str,
        hash: &str,
        sidecar_id: Option<Uuid>,
    ) -> Result<Found, Why> {
        let base = format!("api/{}", client::segment(target)?);
        if let Some(id) = sidecar_id {
            let one = format!("{base}/{id}?depth=0");
            let mut doc = find(client, &format!("{one}{}", draft_param(r))).await?;
            // `readDrafts: conditional` hides some drafts outright; the published copy is
            // still this document.
            if doc.is_none() && r.drafts {
                doc = find(client, &one).await?;
            }
            if let Some(doc) = doc {
                let same = doc["sha256"] == hash || doc["storedSha256"] == hash;
                return Ok(match same {
                    true => Found::Matched(id),
                    false => Found::Replace(id),
                });
            }
        }
        let list = format!(
            "{base}?where[or][0][sha256][equals]={hash}&where[or][1][storedSha256][equals]={hash}&limit=2&depth=0&sort=createdAt{}",
            draft_param(r)
        );
        let v = match client.get_json(&list).await {
            Ok(v) => v,
            Err(Failure::Status { status: 400, .. }) => {
                return Err(Why::Stop(unreadable_hashes(target)));
            }
            Err(e) => return Err(super::push::failed(client, "GET", &list, e)),
        };
        let Some(docs) = v.get("docs").and_then(Value::as_array) else {
            return Err(format!("GET /{base} answered without docs").into());
        };
        // A published one over a draft-only one, then the oldest (spec M10).
        let draft_only = |d: &Value| r.schema.drafts() && d["publishedAt"].is_null();
        let created = |d: &Value| d["createdAt"].as_str().and_then(normalize_date_time);
        let best = (docs.iter())
            .filter_map(|d| Some((d, d["id"].as_str().and_then(as_id)?)))
            .min_by_key(|(d, _)| (draft_only(d), created(d)));
        Ok(best.map_or(Found::New, |(_, id)| Found::Matched(id)))
    }

    /// Sends `file` as a multipart upload, streamed from disk, with `data` as `_data`
    /// where it holds anything: the document's id, or why it failed.
    async fn send(
        &mut self,
        client: &Client,
        method: Method,
        path: &str,
        file: &Path,
        data: &Map<String, Value>,
    ) -> Result<Result<Uuid, String>, Fatal> {
        let (f, meta) = match files::open_inside(&self.dir, file) {
            Ok(opened) => opened,
            Err(e) => return Ok(Err(e)),
        };
        let changed = format!("{} changed since push read it; push again", file.display());
        // Hashed by `resolve` before any send.
        let Some(want) = self.hashed.get(file).cloned() else {
            return Ok(Err(changed));
        };
        if (meta.len(), Hashed::at(&meta)) != (want.len, want.at) {
            return Ok(Err(changed));
        }
        // The bytes sent are hashed again as they go: past the length hashed, short of it,
        // or other bytes, the stream fails before the multipart ends, so the server makes
        // nothing.
        let failure: Slot = Arc::new(Mutex::new(None));
        let len = want.len;
        let opened = tokio::fs::File::from_std(f);
        let stream = checked(opened, file, want, changed, failure.clone());
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let body = reqwest::Body::wrap_stream(stream);
        let part = Part::stream_with_length(body, len).file_name(name.into_owned());
        // The file goes first: `_data` and the closing boundary only follow its last byte.
        let mut form = Form::new().part("file", part);
        if !data.is_empty() {
            form = form.text("_data", Value::Object(data.clone()).to_string());
        }
        let m = method.as_str().to_owned();
        let sent = client.send_form(method, path, file, len, form).await;
        if let Some(why) = failure.lock().unwrap_or_else(|e| e.into_inner()).take() {
            return Ok(Err(why));
        }
        let doc = match sent {
            Ok(doc) => doc,
            // The sidecar's id is taken here: never sent again without it (spec D5). Only the
            // server's own answer for that says so; another 409 is said in its words below.
            Err(Failure::Status { status: 409, body })
                if data.contains_key("id") && body["detail"] == ID_TAKEN =>
            {
                return Ok(Err(super::push::TAKEN.to_owned()));
            }
            Err(Failure::Status { status: 422, body }) if body["errors"].is_array() => {
                let errors = body["errors"].as_array().into_iter().flatten();
                let said: Vec<String> = errors
                    .map(|e| {
                        let message = e["message"].as_str().unwrap_or_default();
                        client.their_words(&match e["path"].as_str().unwrap_or_default() {
                            "" => message.to_owned(),
                            p => format!("{p}: {message}"),
                        })
                    })
                    .collect();
                return Ok(Err(format!(
                    "{m} /{} answered 422: {}",
                    super::push::route(path),
                    said.join("; ")
                )));
            }
            Err(e) => {
                return match super::push::failed(client, &m, path, e) {
                    Why::Stop(f) => Err(f),
                    Why::File(why) => Ok(Err(why)),
                };
            }
        };
        let doc = doc.get("doc").unwrap_or(&doc);
        let id = doc["id"].as_str().and_then(as_id);
        if let (Some(id), Some(at)) = (id, doc["updatedAt"].as_str()) {
            self.updated.insert(id, at.to_owned());
        }
        Ok(id.ok_or_else(|| format!("{m} /{} answered without an id", super::push::route(path))))
    }
}

/// Why a file whose name can't go in a multipart header fails, where it would be sent.
const UNSENDABLE: &str =
    "its name has a control character, which an upload can't carry; rename the file";

/// Whether `file`'s name can go in a multipart header: reqwest writes it as it is, so a line
/// break in it would end that header's line.
fn sendable(file: &Path) -> bool {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    !name.chars().any(char::is_control)
}

/// Where a stream says why it failed: a failure of the file, not of the connection.
type Slot = Arc<Mutex<Option<String>>>;

/// `reader`'s bytes (of `file`) in 64 KiB pieces, hashed again as they go: past `want`'s
/// length, short of it, or other bytes, it fails with `changed`; a read that fails, with
/// what went wrong. Either is said in `failure` too.
fn checked<R>(
    reader: R,
    file: &Path,
    want: Hashed,
    changed: String,
    failure: Slot,
) -> impl futures_util::Stream<Item = Result<Vec<u8>, client::BodyError>> + Send + 'static
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    let state = (reader, tachyon_media::Hasher::default(), 0u64);
    let shown = file.display().to_string();
    futures_util::stream::try_unfold(state, move |(mut f, mut h, mut sent)| {
        let (fail, changed, want) = (failure.clone(), changed.clone(), want.clone());
        let shown = shown.clone();
        async move {
            let say = |why: String| {
                *fail.lock().unwrap_or_else(|e| e.into_inner()) = Some(why.clone());
                client::BodyError(why)
            };
            let mut buf = vec![0; 64 << 10];
            let n = match f.read(&mut buf).await {
                Ok(n) => n,
                Err(e) => return Err(say(format!("{shown}: couldn't read it: {e}"))),
            };
            if n == 0 {
                let got = std::mem::take(&mut h).finish();
                return match sent == want.len && got == want.hash {
                    true => Ok(None),
                    false => Err(say(changed)),
                };
            }
            sent += n as u64;
            if sent > want.len {
                return Err(say(changed));
            }
            h.update(&buf[..n]);
            buf.truncate(n);
            Ok(Some((buf, (f, h, sent))))
        }
    })
}

/// `file` is over `target`'s cap.
fn too_big(file: &Path, n: u64, target: &str, cap: u64) -> String {
    format!(
        "{} is {}, over {target}'s limit of {}",
        file.display(),
        size(n),
        size(cap)
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::content::{load_site, support};

    async fn rows(pool: &sqlx::PgPool) -> (i64, i64) {
        let n = |q: &'static str| async move {
            sqlx::query_scalar::<_, i64>(q)
                .fetch_one(pool)
                .await
                .unwrap()
        };
        (
            n("SELECT count(*) FROM documents").await,
            n("SELECT count(*) FROM files").await,
        )
    }

    /// Between the lookup and the upload, a file that grows, is swapped, is edited in place
    /// (its time put back) or shrinks fails on its own: nothing is made, and the run goes on.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_file_changed_after_hashing_isnt_uploaded(pool: sqlx::PgPool) {
        let (port, admin) = support::serve(pool.clone()).await;
        let media = json!({"slug": "media", "upload": true,
            "fields": [{"name": "alt", "type": "text"}]});
        support::apply_schema(&admin, media).await;
        let key = support::key(&admin, &["*:write"]).await;
        let base = client::server_url(&format!("http://127.0.0.1:{port}")).unwrap();
        let client = client::connect(base, &key).unwrap();
        let site = load_site(&client, client.first_contact().await.unwrap())
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let before = rows(&pool).await;
        let mut uploads = Uploads::new(dir.path());
        type Change = fn(&Path);
        let cases: [(&str, Change); 4] = [
            ("grown.txt", |p| {
                let mut f = std::fs::OpenOptions::new().append(true).open(p).unwrap();
                std::io::Write::write_all(&mut f, b" and more").unwrap();
            }),
            ("swapped.txt", |p| {
                let other = p.with_extension("new");
                std::fs::write(&other, b"other bytes, same size?").unwrap();
                std::fs::rename(&other, p).unwrap();
            }),
            ("edited.txt", |p| {
                let was = std::fs::metadata(p).unwrap().modified().unwrap();
                let mut bytes = std::fs::read(p).unwrap();
                bytes[0] ^= 1;
                std::fs::write(p, &bytes).unwrap();
                let f = std::fs::File::options().write(true).open(p).unwrap();
                f.set_modified(was).unwrap();
            }),
            ("shrunk.txt", |p| {
                let f = std::fs::File::options().write(true).open(p).unwrap();
                f.set_len(3).unwrap();
            }),
        ];
        for (name, change) in cases {
            std::fs::write(dir.path().join(name), format!("the bytes of {name}")).unwrap();
            let file = Path::new(name);
            let none = Map::new();
            let planned = uploads.resolve(&client, &site, "media", file, None, &none, true);
            assert_eq!(
                planned.await.ok(),
                Some((Uuid::nil(), Outcome::Uploaded)),
                "{name}"
            );
            change(&dir.path().join(name));
            match uploads
                .resolve(&client, &site, "media", file, None, &Map::new(), false)
                .await
            {
                Err(Why::File(why)) => assert_eq!(
                    why,
                    format!("{name} changed since push read it; push again"),
                    "{name}"
                ),
                Err(Why::Stop(Fatal(why))) => panic!("{name}: stopped: {why}"),
                Ok(got) => panic!("{name}: uploaded {got:?}"),
            }
            assert_eq!(rows(&pool).await, before, "{name}");
        }
        // The run goes on: an unchanged file uploads.
        std::fs::write(dir.path().join("kept.txt"), "kept").unwrap();
        let file = Path::new("kept.txt");
        assert!(
            uploads
                .resolve(&client, &site, "media", file, None, &Map::new(), true)
                .await
                .is_ok()
        );
        let none = Map::new();
        let got = uploads.resolve(&client, &site, "media", file, None, &none, false);
        assert_eq!(got.await.ok().map(|g| g.1), Some(Outcome::Uploaded));
        assert_eq!(rows(&pool).await, (before.0 + 1, before.1 + 1));
        admin.close().await;
    }

    /// A reader that fails on its first read.
    struct Broken;

    impl tokio::io::AsyncRead for Broken {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            _: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Err(std::io::Error::other("disk on fire")))
        }
    }

    /// A read that fails mid-upload is the file's failure, said with its path: never taken
    /// for the server going away.
    #[tokio::test]
    async fn a_read_error_mid_upload_fails_the_file() {
        use futures_util::TryStreamExt;
        let want = Hashed {
            hash: String::new(),
            len: 3,
            at: (0, 0, None),
        };
        let slot: Slot = Arc::default();
        let file = Path::new("img/a.png");
        let stream = checked(Broken, file, want, "changed".into(), slot.clone());
        let got: Result<Vec<Vec<u8>>, _> = stream.try_collect().await;
        assert!(got.is_err());
        assert_eq!(
            slot.lock().unwrap().as_deref(),
            Some("img/a.png: couldn't read it: disk on fire"),
            "{file:?}"
        );
    }

    #[test]
    fn sizes_read_as_a_line_says_them() {
        assert_eq!(size(10), "10 bytes");
        assert_eq!(size(412 * 1024 - 5), "412 KB");
        assert_eq!(size(3 * 1024 * 1024 / 2), "1.5 MB");
    }
}
