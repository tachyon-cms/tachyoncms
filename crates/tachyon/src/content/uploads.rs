//! Local files uploaded once, by content hash (spec D7, D8, D14).

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};
use tachyon_core::normalize_date_time;
use uuid::Uuid;

use super::push::{Why, find};
use super::{Remote, Site, as_id, draft_param, files};
use crate::client::{self, Client, Failure, Fatal, Method};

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

/// The run's uploads: each file hashed once, looked up once and uploaded once.
pub struct Uploads {
    dir: PathBuf,
    /// Each file's SHA-256 (hex) and size, by path under `dir`.
    hashed: HashMap<PathBuf, (String, u64)>,
    /// What the lookup found, by collection and path.
    found: HashMap<(String, PathBuf), Found>,
    /// What's written, by collection and path: its id and how, or why it failed.
    done: HashMap<(String, PathBuf), Result<(Uuid, Outcome), String>>,
    /// Ids by collection and hash, of what's matched or written.
    by_hash: HashMap<(String, String), Uuid>,
    /// Hashes a dry run would upload, so a second path with the same bytes isn't twice.
    planned: HashSet<(String, String)>,
}

/// Stops the run: the key can't filter `target` by its hashes (spec D8, M11).
pub fn unreadable_hashes(target: &str) -> Fatal {
    Fatal(format!(
        "this key can't read the file hashes in {target}; give it read on {target}'s sha256 and storedSha256, or every push would upload again"
    ))
}

/// Whether the key reads both hash fields of `r`: in the schema it was shown, and not
/// refused by its access entry.
pub fn hashes_readable(r: &Remote) -> bool {
    ["sha256", "storedSha256"].iter().all(|k| {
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
        }
    }

    /// The size of `file` (under the push folder), once it's hashed.
    pub fn size(&self, file: &Path) -> u64 {
        self.hashed.get(file).map_or(0, |(_, n)| *n)
    }

    /// The upload in `target` for `file` (a path under the push folder, checked by
    /// `files::open_local`), in D7's one order (m8): the sidecar's `sidecar_id` where that
    /// document is here, its file replaced in place when its hashes are null or differ
    /// (N6); else the oldest published document with the file's hash, then the oldest
    /// draft-only one; else a new upload, with `alt` where `target` has an `alt` field.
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
        alt: Option<&str>,
        dry_run: bool,
    ) -> Result<(Uuid, Outcome), Why> {
        let key = (target.to_owned(), file.to_path_buf());
        if let Some(done) = self.done.get(&key) {
            return done.clone().map_err(Why::File);
        }
        let r = (site.collections.get(target))
            .filter(|r| r.schema.upload.is_some())
            .ok_or_else(|| format!("{target} isn't an upload collection this key can see"))?;
        let (hash, _) = self.hash(r, target, file)?;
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
            Found::Replace(id) if dry_run => return Ok((id, Outcome::Replaced)),
            Found::Replace(id) => {
                let path = format!("api/{}/{id}?skipUnchanged=true", client::segment(target)?);
                (self.send(client, Method::PATCH, &path, file, None).await?)
                    .map(|_| (id, Outcome::Replaced))
            }
            Found::New => match self.by_hash.get(&at_hash) {
                Some(id) => Ok((*id, Outcome::Matched)),
                None if dry_run => {
                    let first = self.planned.insert(at_hash);
                    return Ok(match first {
                        true => (Uuid::nil(), Outcome::Uploaded),
                        false => (Uuid::nil(), Outcome::Matched),
                    });
                }
                None => {
                    let path = format!("api/{}", client::segment(target)?);
                    let alt = alt
                        .filter(|a| !a.is_empty())
                        .filter(|_| r.schema.data().iter().any(|f| f.name == "alt"));
                    (self.send(client, Method::POST, &path, file, alt).await?)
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
    fn hash(&mut self, r: &Remote, target: &str, file: &Path) -> Result<(String, u64), String> {
        let cap = cap(r);
        if let Some((hash, n)) = self.hashed.get(file) {
            return match *n > cap {
                true => Err(too_big(file, *n, target, cap)),
                false => Ok((hash.clone(), *n)),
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
        let out = (hash.finish(), read);
        self.hashed.insert(file.to_path_buf(), out.clone());
        Ok(out)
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

    /// Sends `file` as a multipart upload, streamed from disk, with `alt` in `_data`: the
    /// document's id, or why it failed.
    async fn send(
        &self,
        client: &Client,
        method: Method,
        path: &str,
        file: &Path,
        alt: Option<&str>,
    ) -> Result<Result<Uuid, String>, Fatal> {
        let (f, meta) = match files::open_inside(&self.dir, file) {
            Ok(opened) => opened,
            Err(e) => return Ok(Err(e)),
        };
        // shortcut: the length is the metadata's, checked against the cap when it was hashed;
        // a file that grows since is sent as it is now, and the server's own limit holds
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let part = Part::stream_with_length(tokio::fs::File::from_std(f), meta.len())
            .file_name(name.into_owned());
        let mut form = Form::new().part("file", part);
        if let Some(alt) = alt {
            form = form.text("_data", json!({ "alt": alt }).to_string());
        }
        let m = method.as_str().to_owned();
        let doc = match client.send_form(method, path, form).await {
            Ok(doc) => doc,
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
        let id = doc.get("doc").unwrap_or(&doc)["id"]
            .as_str()
            .and_then(as_id);
        Ok(id.ok_or_else(|| format!("{m} /{} answered without an id", super::push::route(path))))
    }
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
    use super::*;

    #[test]
    fn sizes_read_as_a_line_says_them() {
        assert_eq!(size(10), "10 bytes");
        assert_eq!(size(412 * 1024 - 5), "412 KB");
        assert_eq!(size(3 * 1024 * 1024 / 2), "1.5 MB");
    }
}
