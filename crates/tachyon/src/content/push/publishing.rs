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
    /// Not published for a link to a document that isn't: [`Published::Skipped`]'s `why`,
    /// and the `entry` a batch publish sends for it, should that document be on a loop of
    /// links with it (spec D5).
    Linked {
        why: String,
        entry: Value,
    },
    /// Not published: the draft differs from the published copy outside `onlyFields`, in
    /// the fields (or subfield paths) `named`, or, when `hidden`, in fields the key can't read.
    Outside {
        named: Vec<String>,
        hidden: bool,
    },
    /// Not published: the draft's `updatedAt` isn't the one sent (see [`STALE_SKIP`]).
    Stale,
    /// Not published: the `✗` line's text after the file.
    Failed(String),
    /// The key can't publish here any more: nothing more is published this run.
    ScopeLost,
}

/// A server's refusals as one line: `why` joined by `; `, the key hidden and the whole cut
/// to 1 KiB, however many there are.
pub(super) fn joined(client: &Client, why: &[String]) -> String {
    client.their_words(&why.join("; "))
}

/// `named`, then fields the key can't read when `hidden`, as a `!` line lists them.
pub fn outside_list(named: &[String], hidden: bool) -> String {
    let mut out = named.join(", ");
    if hidden {
        let more = "fields you can't read";
        out = match out.is_empty() {
            true => more.to_owned(),
            false => format!("{out}, and {more}"),
        };
    }
    out
}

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
    let sent = body;
    let e = match client.send_json(Method::POST, &path, sent).await {
        // Publishing sets `publishedAt`; `skipUnchanged` answers the copy as it was.
        Ok(doc) => {
            return Ok(match doc["publishedAt"] == *published_at {
                true => Published::Same,
                false => Published::Done,
            });
        }
        Err(e) => e,
    };
    match &e {
        Failure::Status { status: 409, body } if body["code"] == "outside" => {
            let named: Vec<&str> = (body["fields"].as_array().into_iter().flatten())
                .filter_map(Value::as_str)
                .collect();
            // The server's names, cut as one list: however many, one short line.
            let named = match named.is_empty() {
                true => vec![],
                false => vec![client.their_words(&named.join(", "))],
            };
            // Names it can't give: `true`, or a count from an older server.
            let hidden = (body["hidden"].as_bool())
                .unwrap_or_else(|| body["hidden"].as_u64().is_some_and(|n| n > 0));
            return Ok(Published::Outside { named, hidden });
        }
        Failure::Status { status: 409, body } if body["code"] == "stale" => {
            return Ok(Published::Stale);
        }
        Failure::Status { status: 422, body } => {
            let errors = body["errors"].as_array().map(Vec::as_slice).unwrap_or(&[]);
            if body["code"] == "missing-link" {
                // A field's name, not the path to the link inside it.
                let mut fields: Vec<&str> = errors
                    .iter()
                    .filter_map(|e| e["path"].as_str()?.split('.').next())
                    .collect();
                fields.sort_unstable();
                fields.dedup();
                let why = format!(
                    "not published; {} links to a document that isn't published",
                    client.their_words(&fields.join(", "))
                );
                // A batch takes no `skipUnchanged`: a document on a loop is never unchanged.
                let mut entry = sent.clone();
                if let Some(entry) = entry.as_object_mut() {
                    entry.remove("skipUnchanged");
                    entry.insert("collection".into(), c.into());
                    entry.insert("id".into(), id.to_string().into());
                }
                return Ok(Published::Linked { why, entry });
            }
            let why = errors.iter().map(|e| {
                let message = e["message"].as_str().unwrap_or_default();
                match e["path"].as_str().unwrap_or_default() {
                    "" => message.to_owned(),
                    p => format!("{p}: {message}"),
                }
            });
            if !errors.is_empty() {
                return Ok(Published::Failed(joined(client, &why.collect::<Vec<_>>())));
            }
        }
        // The preflight said the key may publish here: a rule refusing this document, or
        // the key's right gone since. `/api/access` tells them apart.
        Failure::Status { status: 403, .. } => {
            return Ok(match access(client).await? {
                Ok(access) if may_publish(&access, c) => {
                    Published::Failed("a rule refused publishing it".into())
                }
                Ok(_) => Published::ScopeLost,
                Err(why) => Published::Failed(why),
            });
        }
        _ => {}
    }
    match failed(client, "POST", &path, e) {
        Why::Stop(f) => Err(f),
        Why::File(why) => Ok(Published::Failed(why)),
    }
}

/// What `/api/access` says the key may do; `Err` is the file's failure.
pub(super) async fn access(client: &Client) -> Result<Result<Value, String>, Fatal> {
    match client.get_json("api/access").await {
        Ok(access) => Ok(Ok(access)),
        Err(e) => match failed(client, "GET", "api/access", e) {
            Why::Stop(f) => Err(f),
            Why::File(why) => Ok(Err(why)),
        },
    }
}

/// Whether `access` lets the key publish at `c` (as [`publish_one`] takes it), on some
/// documents at least.
pub(super) fn may_publish(access: &Value, c: &str) -> bool {
    let right = match c.strip_prefix("globals/") {
        Some(slug) => &access["globals"][slug]["publish"],
        None => &access["collections"][c]["publish"],
    };
    *right == true || *right == "conditional"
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A client of a stub answering every request with `status` and `body`.
    async fn answering(status: u16, body: Value) -> Client {
        use axum::response::IntoResponse;
        let app = axum::Router::new().fallback(move || {
            let body = body.clone();
            async move {
                let status = axum::http::StatusCode::from_u16(status).unwrap();
                (status, axum::Json(body)).into_response()
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let base = client::server_url(&format!("http://{addr}")).unwrap();
        client::connect(base, "tcy_x").unwrap()
    }

    #[tokio::test]
    async fn many_short_refusals_are_cut_as_one_line() {
        let id = Uuid::from_u128(1);
        // A 409 naming 5 000 fields.
        let names: Vec<String> = (0..5000).map(|i| format!("f{i}")).collect();
        let client = answering(
            409,
            json!({"code": "outside", "fields": names, "hidden": false}),
        )
        .await;
        let done = publish_one(&client, "posts", id, &json!({}), &Value::Null).await;
        let Ok(Published::Outside { named, hidden }) = done else {
            panic!("{done:?}");
        };
        let line = outside_list(&named, hidden);
        assert!(
            line.starts_with("f0, f1, ") && line.ends_with(" … (cut)"),
            "{line}"
        );
        assert!(line.len() < 1100, "{}", line.len());

        // A 422 of 5 000 errors.
        let errors: Vec<Value> = (0..5000)
            .map(|i| json!({"path": format!("f{i}"), "message": "bad"}))
            .collect();
        let client = answering(422, json!({"errors": errors})).await;
        let done = publish_one(&client, "posts", id, &json!({}), &Value::Null).await;
        let Ok(Published::Failed(line)) = done else {
            panic!("{done:?}");
        };
        assert!(
            line.starts_with("f0: bad; f1: bad") && line.ends_with(" … (cut)"),
            "{line}"
        );
        assert!(line.len() < 1100, "{}", line.len());

        // Push's 422 on a write: the same cut on its one line.
        assert_eq!(joined(&client, &["a".into(), "b".into()]), "a; b");
        let many: Vec<String> = (0..5000).map(|i| format!("f{i}: bad")).collect();
        assert!(joined(&client, &many).len() < 1100);
    }

    #[tokio::test]
    async fn refusals_are_told_apart_by_code_not_words() {
        let id = Uuid::from_u128(1);
        let publish = |status, body| async move {
            let client = answering(status, body).await;
            publish_one(&client, "posts", id, &json!({}), &Value::Null).await
        };
        let done = publish(
            409,
            json!({"code": "outside", "fields": [], "hidden": true}),
        )
        .await;
        assert!(
            matches!(&done, Ok(Published::Outside { named, hidden: true }) if named.is_empty()),
            "{done:?}"
        );
        // An older server's count reads as the same.
        let done = publish(
            409,
            json!({"code": "outside", "fields": ["a"], "hidden": 2}),
        )
        .await;
        assert!(
            matches!(&done, Ok(Published::Outside { named, hidden: true }) if named == &["a"]),
            "{done:?}"
        );
        let done = publish(409, json!({"code": "stale", "detail": "reworded"})).await;
        assert!(matches!(done, Ok(Published::Stale)), "{done:?}");
        let missing = json!({"code": "missing-link", "errors": [
            {"path": "tag", "message": "reworded"},
            {"path": "rows.0.tag", "message": "reworded"},
        ]});
        let client = answering(422, missing).await;
        let body = json!({"updatedAt": "t", "onlyFields": ["tag"], "skipUnchanged": true});
        let done = publish_one(&client, "posts", id, &body, &Value::Null).await;
        let Ok(Published::Linked { why, entry }) = done else {
            panic!("{done:?}");
        };
        assert_eq!(
            why,
            "not published; rows, tag links to a document that isn't published"
        );
        // What a batch takes: no `skipUnchanged`.
        assert_eq!(
            entry,
            json!({"collection": "posts", "id": id.to_string(), "updatedAt": "t", "onlyFields": ["tag"]})
        );
        // The old words without a code are another refusal.
        let words = json!({"errors": [
            {"path": "tag", "message": "doesn't match any document in the related collection"},
        ]});
        assert!(matches!(
            publish(422, words).await,
            Ok(Published::Failed(_))
        ));
    }
}
