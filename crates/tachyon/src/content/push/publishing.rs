//! `--publish`: each document with drafts published after its write, unless its draft
//! holds what no file said (spec D13, D13a).

use super::*;

/// What one publish did.
#[derive(Debug, PartialEq)]
pub enum Published {
    Done,
    /// The draft equals the published copy: nothing written.
    Same,
    /// Not published, and that's no failure: the `!` line's text after the name.
    Skipped(String),
    /// Not published: the draft differs from the published copy outside `onlyFields`, in
    /// the fields (or subfield paths) `named` and `hidden` more the key can't read.
    Outside {
        named: Vec<String>,
        hidden: usize,
    },
    /// Not published: the draft's `updatedAt` isn't the one sent (see [`STALE_SKIP`]).
    Stale,
    /// Not published: the `✗` line's text after the file.
    Failed(String),
    /// The key can't publish here any more: nothing more is published this run.
    ScopeLost,
}

/// `named`, then `hidden` more the key can't read, as a `!` line lists them.
pub fn outside_list(named: &[String], hidden: usize) -> String {
    let mut out = named.join(", ");
    if hidden > 0 {
        let s = if hidden == 1 { "" } else { "s" };
        let more = format!("{hidden} field{s} you can't read");
        out = match out.is_empty() {
            true => more,
            false => format!("{out}, and {more}"),
        };
    }
    out
}

/// The server's word for a 409 on a stale `updatedAt`.
const STALE: &str = "the draft changed since you read it";

/// What a push says of one.
pub const STALE_SKIP: &str = "not published; the draft changed while pushing";

/// POSTs the D13a `body` to the publish route of document `id` in collection `c`, or of
/// the global `<slug>` when `c` is `globals/<slug>` (`id` is unused then). `published_at`
/// is the document's `publishedAt` as last read. Only a request that can't reach the
/// server, or a refused key, stops the run.
pub async fn publish_one(
    client: &Client,
    c: &str,
    id: Uuid,
    body: &Value,
    published_at: &Value,
) -> Result<Published, Fatal> {
    let path = match c.strip_prefix("globals/") {
        Some(slug) => format!("api/globals/{}/publish", client::segment(slug)?),
        None => format!("api/{}/{id}/publish", client::segment(c)?),
    };
    let e = match client.send_json(Method::POST, &path, body).await {
        // Publishing sets `publishedAt`; `skipUnchanged` answers the copy as it was.
        Ok(doc) => {
            return Ok(match doc["publishedAt"] == *published_at {
                true => Published::Same,
                false => Published::Done,
            });
        }
        Err(e) => e,
    };
    let skip = |s: &str| Ok(Published::Skipped(format!("not published; {s}")));
    match &e {
        Failure::Status { status: 409, body } if body["fields"].is_array() => {
            let named: Vec<String> = (body["fields"].as_array().into_iter().flatten())
                .filter_map(|f| f.as_str().map(|f| client.their_words(f)))
                .collect();
            // "… outside onlyFields (and 1 field you can't read)": names it can't give.
            let detail = body["detail"].as_str().unwrap_or_default();
            let hidden = (detail.split_once(" (and ").map(|(_, h)| h))
                .and_then(|h| h.split(' ').next()?.parse().ok())
                .unwrap_or(0);
            return Ok(Published::Outside { named, hidden });
        }
        Failure::Status { status: 409, body } if body["detail"] == STALE => {
            return Ok(Published::Stale);
        }
        Failure::Status { status: 422, body } => {
            let errors = body["errors"].as_array().map(Vec::as_slice).unwrap_or(&[]);
            let missing =
                |e: &Value| e["message"] == "doesn't match any document in the related collection";
            if !errors.is_empty() && errors.iter().all(missing) {
                // A field's name, not the path to the link inside it.
                let mut fields: Vec<&str> = errors
                    .iter()
                    .filter_map(|e| e["path"].as_str()?.split('.').next())
                    .collect();
                fields.sort_unstable();
                fields.dedup();
                return skip(&format!(
                    "{} links to a document that isn't published",
                    client.their_words(&fields.join(", "))
                ));
            }
            let why = errors.iter().map(|e| {
                let message = e["message"].as_str().unwrap_or_default();
                match e["path"].as_str().unwrap_or_default() {
                    "" => message.to_owned(),
                    p => format!("{p}: {message}"),
                }
            });
            if !errors.is_empty() {
                let why = why.collect::<Vec<_>>().join("; ");
                return Ok(Published::Failed(client.their_words(&why)));
            }
        }
        // The preflight said the key may publish here: a rule refusing this document, or
        // the key's right gone since. `/api/access` tells them apart.
        Failure::Status { status: 403, .. } => {
            let access = match client.get_json("api/access").await {
                Ok(access) => access,
                Err(e) => {
                    return match failed(client, "GET", "api/access", e) {
                        Why::Stop(f) => Err(f),
                        Why::File(why) => Ok(Published::Failed(why)),
                    };
                }
            };
            let right = match c.strip_prefix("globals/") {
                Some(slug) => &access["globals"][slug]["publish"],
                None => &access["collections"][c]["publish"],
            };
            return Ok(match *right == true || *right == "conditional" {
                true => Published::Failed("a rule refused publishing it".into()),
                false => Published::ScopeLost,
            });
        }
        _ => {}
    }
    match failed(client, "POST", &path, e) {
        Why::Stop(f) => Err(f),
        Why::File(why) => Ok(Published::Failed(why)),
    }
}

/// The published copy of the document at `c` (as [`publish_one`] takes it), if it has one;
/// `Err` is the file's failure.
pub async fn live(
    client: &Client,
    c: &str,
    id: Uuid,
) -> Result<Result<Option<Map<String, Value>>, String>, Fatal> {
    copy(client, c, id, false).await
}

/// The draft (`draft`) or published copy of the document at `c`, as [`live`] reads it.
pub async fn copy(
    client: &Client,
    c: &str,
    id: Uuid,
    draft: bool,
) -> Result<Result<Option<Map<String, Value>>, String>, Fatal> {
    let path = match c.strip_prefix("globals/") {
        Some(slug) => format!(
            "api/globals/{}?depth=0&draft={draft}",
            client::segment(slug)?
        ),
        None => format!("api/{}/{id}?depth=0&draft={draft}", client::segment(c)?),
    };
    match find(client, &path).await {
        Ok(Some(Value::Object(doc))) => Ok(Ok(Some(doc))),
        Ok(_) => Ok(Ok(None)),
        Err(Why::Stop(f)) => Err(f),
        Err(Why::File(why)) => Ok(Err(why)),
    }
}

/// Whether a publish of the document at `c` (as [`publish_one`] takes it) must wait: an
/// editor's schedule wins over CI (spec m5). `None` when nothing is scheduled (a 404, or no
/// `publishAt`); a schedule the key can't read, or a failed read, holds the publish back.
pub async fn scheduled(client: &Client, c: &str, id: Uuid) -> Result<Option<Published>, Fatal> {
    let path = match c.strip_prefix("globals/") {
        Some(slug) => format!("api/globals/{}/schedule", client::segment(slug)?),
        None => format!("api/{}/{id}/schedule", client::segment(c)?),
    };
    let skip = |s: String| Ok(Some(Published::Skipped(format!("not published; {s}"))));
    match client.get_json(&path).await {
        Ok(v) => match v["publishAt"].as_str() {
            Some(at) => skip(format!("scheduled for {at}")),
            None => Ok(None),
        },
        Err(Failure::Status { status: 404, .. }) => Ok(None),
        Err(Failure::Status { status: 403, .. }) => skip("this key can't read its schedule".into()),
        Err(e) => match failed(client, "GET", &path, e) {
            Why::Stop(f) => Err(f),
            Why::File(why) => Ok(Some(Published::Failed(why))),
        },
    }
}
