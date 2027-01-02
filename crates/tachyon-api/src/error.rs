use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::json;
use tachyon_core::FieldError;
use tachyon_db::DbError;
use tachyon_db::documents::is_missing_link;
use uuid::Uuid;

/// What a write whose `updatedAt` no longer matches the copy it writes is told: a publish's
/// draft, or what a PATCH with `Tachyon-If-Updated-At` saves.
const STALE: &str = "This document changed since you read it.";

/// A write that met another's locks and was undone, which may safely run again.
pub(crate) const TRY_AGAIN: &str =
    "Another change to the same documents got in the way; try again.";

/// Every taken client id's answer, whatever took it, so it never says which.
pub(crate) const ID_TAKEN: &str = "that id is taken; leave `id` out to get a new one";

/// A write judged against fields that changed before it landed.
pub(crate) const SCHEMA_CHANGED: &str =
    "This collection's fields just changed. Reload and try again.";

/// Put on the answer to a `SchemaChanged` write, with the collection and the version the
/// write was judged against, so a layer can tell it from other conflicts
/// (`schemas::retry_stale`).
#[derive(Clone, Copy)]
pub(crate) struct SchemaChangedIn(pub tachyon_db::SchemaAt);

/// On a coded error's response: its `code`, so a layer can tell refusals apart without
/// reading the body.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ProblemCode(pub(crate) &'static str);

/// Every API error, rendered as RFC 9457 `application/problem+json`.
#[derive(Debug)]
pub enum ApiError {
    NotFound,
    MethodNotAllowed,
    BadRequest(String),
    /// No credentials, or ones that don't work.
    Unauthorized(String),
    /// Credentials that work, for someone who may not do this.
    Forbidden(String),
    /// A cookie-signed write whose Origin isn't the public URL or an allowed origin.
    CrossSite,
    /// Says what was over which limit, in bytes.
    BodyTooLarge(String),
    /// A file of a type this collection doesn't take; says what it looked like.
    UnsupportedMediaType(String),
    /// The request ran past its time limit.
    Timeout,
    /// Something this needs, such as a storage's signer, is failing for now; says what.
    Unavailable(String),
    /// `Unavailable` for a moment: worth asking again after `retry_after` seconds.
    Busy {
        detail: String,
        retry_after: u64,
    },
    /// Too much is waiting on this caller already; worth asking again after `retry_after`
    /// seconds.
    TooManyRequests {
        detail: String,
        retry_after: u64,
    },
    /// A `Range` that starts past the end of a file of this many bytes.
    RangeNotSatisfiable(u64),
    Conflict(String),
    /// `SCHEMA_CHANGED`, from a write judged against this version of the collection.
    SchemaChanged(tachyon_db::SchemaAt),
    Validation(Vec<FieldError>),
    /// A unique index rejected the write; handlers turn this into a field error when they can.
    Unique(String),
    /// A schema change needs `"confirm": true`; carries what it costs and the preview to show.
    NeedsConfirmation {
        detail: String,
        preview: serde_json::Value,
    },
    /// The cause is logged, never sent to the client.
    Internal(String),
    /// A publish whose draft differs from the published copy outside its `onlyFields`:
    /// those the caller can read, and `hidden` when only fields they can't read differ.
    OutsideFields {
        fields: Vec<String>,
        hidden: bool,
    },
    /// A publish whose `updatedAt`, or a PATCH whose `Tachyon-If-Updated-At`, no longer
    /// matches the copy it writes.
    Stale,
    /// A `skipUnchanged` update that would change nothing. Never sent: the update handler
    /// answers it with the stored copy.
    Unchanged,
    /// A batch publish refused for the entries at `documents`, by their place in its list:
    /// `error` is the answer a single publish would give, its paths under each entry's.
    InBatch {
        documents: Vec<usize>,
        error: Box<ApiError>,
    },
    /// `inner`, answered with `code`, a machine word a client acts on, and an extra key
    /// beside it, such as the queued job's ID.
    Coded {
        code: &'static str,
        extra: Option<(&'static str, serde_json::Value)>,
        inner: Box<ApiError>,
    },
    /// A write with `Tachyon-If-Not-Locked` refused for this user's lock (S25), before the
    /// handler names them with `locks::named` once its transaction is over. Answered as it
    /// is, it names nobody.
    Held(Uuid),
    /// A batch publish's `Held`: each held entry's place in the list and its holder, in
    /// list order, named with `locks::named_entries` once the transaction is over.
    HeldIn(Vec<(usize, Uuid)>),
    /// A document-lock answer (409 `locked`, 409 `lock_taken`, 423 `locked`): `extra`'s
    /// entries sit at the top level of the body, e.g. `lockedBy`.
    Lock {
        status: StatusCode,
        code: &'static str,
        detail: String,
        extra: serde_json::Map<String, serde_json::Value>,
    },
}

/// `errors` as sent, logged or kept: at most `MAX_ERRORS` and a word that more were left
/// out, whatever built them. Those hidden already were capped by what the caller sees; this
/// caps the rest alike, and leaves an answer capped already as it was.
pub(crate) fn capped(errors: Vec<tachyon_core::FieldError>) -> Vec<tachyon_core::FieldError> {
    let mut out = tachyon_core::validate::Errors::all();
    out.again(errors);
    out.finish()
}

impl From<DbError> for ApiError {
    fn from(e: DbError) -> Self {
        match e {
            DbError::NotFound => Self::NotFound,
            DbError::Conflict(what) => Self::Conflict(format!("{what} already exists")),
            DbError::Validation(errors) => Self::Validation(errors),
            DbError::UniqueViolation(constraint) => Self::Unique(constraint),
            DbError::Referenced(1) => {
                Self::Conflict("1 other document links to this one; remove that link first".into())
                    .coded("linked")
            }
            DbError::Referenced(n) => Self::Conflict(format!(
                "{n} other documents link to this one; remove those links first"
            ))
            .coded("linked"),
            DbError::InvalidQuery(message) => Self::BadRequest(message.to_owned()),
            DbError::Refused(why) => Self::Conflict(why),
            DbError::NotOwner => {
                Self::Forbidden("You can only change documents you created.".into())
            }
            DbError::Forbidden => {
                Self::Forbidden("An access rule doesn't let you change this document.".into())
            }
            DbError::IdTaken => Self::Conflict(ID_TAKEN.into()),
            DbError::SetupToken => Self::setup_token(),
            DbError::SchemaInUse(why) => Self::Conflict(why).coded("referenced"),
            DbError::Stale { label } => Self::Conflict(format!(
                "{label} changed since you opened it. Reload it and try again."
            ))
            .coded("stale"),
            DbError::SchemaChanged(id) => Self::SchemaChanged(id),
            // Two writes that met each other's locks: Postgres undid one, which may run again.
            // A lock waited on past `lock_timeout` is the same, where a write set one.
            DbError::Sqlx(sqlx::Error::Database(e))
                if matches!(e.code().as_deref(), Some("40P01" | "40001" | "55P03")) =>
            {
                Self::Conflict(TRY_AGAIN.into())
            }
            // A write into a collection that went after this server last loaded it, before
            // its reload: missing, as for any collection it doesn't know.
            DbError::Sqlx(sqlx::Error::Database(e))
                if matches!(
                    e.constraint(),
                    Some("documents_collection_fkey" | "preview_tokens_collection_id_fkey")
                ) =>
            {
                Self::NotFound
            }
            // Every connection busy past the pool's acquire timeout: this server is
            // overloaded for now, as a full in-flight limit is, not broken.
            DbError::Sqlx(sqlx::Error::PoolTimedOut) => {
                tracing::warn!("no database connection came free in time; answered 503");
                Self::Busy {
                    detail: "The server is busy; try again shortly.".into(),
                    retry_after: 5,
                }
            }
            DbError::Sqlx(e) => Self::Internal(e.to_string()),
        }
    }
}

/// Keys of a problem body that an `extra` entry must never replace.
const RESERVED: [&str; 6] = ["type", "title", "status", "detail", "code", "requestId"];

/// `extra`'s entries into `body`, but never over a standard key.
fn put_extra(body: &mut serde_json::Value, extra: serde_json::Map<String, serde_json::Value>) {
    for (key, value) in extra {
        if !RESERVED.contains(&key.as_str()) {
            body[key] = value;
        }
    }
}

impl ApiError {
    /// A setup whose token is missing or wrong.
    pub(crate) fn setup_token() -> Self {
        Self::Forbidden(
            "The setup token is missing or wrong. It's in the server log, or run tachyon setup-token on the host."
                .into(),
        )
        .coded("setup_token")
    }

    /// This error answered with `code`.
    pub(crate) fn coded(self, code: &'static str) -> Self {
        Self::Coded {
            code,
            extra: None,
            inner: Box::new(self),
        }
    }

    /// 423 `locked` for a write with `Tachyon-If-Not-Locked` (S25), with `by` as `lockedBy`:
    /// `{id, name}`, or null when the caller may not know who holds the lock.
    pub(crate) fn locked(by: serde_json::Value) -> Self {
        let name = by["name"].as_str().unwrap_or("Someone else");
        let detail = format!("{name} is editing this document.");
        let mut extra = serde_json::Map::new();
        extra.insert("lockedBy".into(), by);
        Self::Lock {
            status: StatusCode::LOCKED,
            code: "locked",
            detail,
            extra,
        }
    }

    /// The status and problem+json body this error answers with.
    pub(crate) fn problem(self) -> (StatusCode, serde_json::Value) {
        match self {
            Self::InBatch { documents, error } => {
                let (status, mut body) = error.problem();
                body["documents"] = json!(documents);
                return (status, body);
            }
            Self::Held(_) | Self::HeldIn(_) => {
                return Self::locked(serde_json::Value::Null).problem();
            }
            Self::Coded { code, extra, inner } => {
                let (status, mut body) = inner.problem();
                body["code"] = code.into();
                if let Some((key, value)) = extra {
                    body[key] = value;
                }
                return (status, body);
            }
            _ => {}
        }
        let mut extra = None;
        // A machine word for refusals a client acts on, so it never matches message text.
        let mut code = None;
        let mut hidden_only = None;
        let mut lock_extra = serde_json::Map::new();
        let (status, title, detail, errors) = match self {
            Self::NeedsConfirmation { detail, preview } => {
                code = Some("confirm");
                extra = Some(("preview", preview));
                (
                    StatusCode::CONFLICT,
                    "Confirmation required",
                    Some(format!(
                        "{detail} Send it again with \"confirm\": true to go ahead."
                    )),
                    None,
                )
            }
            Self::OutsideFields { fields, hidden } => {
                code = Some("outside");
                extra = Some(("fields", json!(fields)));
                hidden_only = Some(hidden);
                let unread = if hidden {
                    ", in fields you can't read"
                } else {
                    ""
                };
                (
                    StatusCode::CONFLICT,
                    "Conflict",
                    Some(format!("the draft has changes outside onlyFields{unread}")),
                    None,
                )
            }
            Self::NotFound => (StatusCode::NOT_FOUND, "Not found", None, None),
            Self::MethodNotAllowed => (
                StatusCode::METHOD_NOT_ALLOWED,
                "Method not allowed",
                None,
                None,
            ),
            Self::BadRequest(d) => (StatusCode::BAD_REQUEST, "Bad request", Some(d), None),
            Self::Unauthorized(d) => (StatusCode::UNAUTHORIZED, "Unauthorized", Some(d), None),
            Self::Forbidden(d) => (StatusCode::FORBIDDEN, "Forbidden", Some(d), None),
            Self::CrossSite => {
                code = Some("origin");
                (
                    StatusCode::FORBIDDEN,
                    "Forbidden",
                    Some("This request came from another site.".to_owned()),
                    None,
                )
            }
            Self::BodyTooLarge(d) => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "Content too large",
                Some(d),
                None,
            ),
            Self::UnsupportedMediaType(d) => (
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "Unsupported media type",
                Some(d),
                None,
            ),
            Self::Timeout => (
                StatusCode::SERVICE_UNAVAILABLE,
                "Service unavailable",
                Some("the request took too long; try again".to_owned()),
                None,
            ),
            Self::Unavailable(d) | Self::Busy { detail: d, .. } => (
                StatusCode::SERVICE_UNAVAILABLE,
                "Service unavailable",
                Some(d),
                None,
            ),
            Self::RangeNotSatisfiable(size) => (
                StatusCode::RANGE_NOT_SATISFIABLE,
                "Range not satisfiable",
                Some(format!("the file has {size} bytes")),
                None,
            ),
            Self::Conflict(d) => (StatusCode::CONFLICT, "Conflict", Some(d), None),
            Self::SchemaChanged(_) => (
                StatusCode::CONFLICT,
                "Conflict",
                Some(SCHEMA_CHANGED.to_owned()),
                None,
            ),
            Self::Stale => {
                code = Some("stale");
                (
                    StatusCode::CONFLICT,
                    "Conflict",
                    Some(STALE.to_owned()),
                    None,
                )
            }
            Self::TooManyRequests { detail, .. } => (
                StatusCode::TOO_MANY_REQUESTS,
                "Too many requests",
                Some(detail),
                None,
            ),
            Self::Unique(_) => (
                StatusCode::CONFLICT,
                "Conflict",
                Some("a document with this value already exists".to_owned()),
                None,
            ),
            Self::Validation(e) => {
                // Judged before capping: a hidden error is no missing link.
                if !e.is_empty() && e.iter().all(|e| is_missing_link(&e.message)) {
                    code = Some("missing-link");
                }
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "Validation failed",
                    None,
                    Some(capped(e)),
                )
            }
            Self::Lock {
                status,
                code: c,
                detail,
                extra,
            } => {
                code = Some(c);
                debug_assert!(
                    !extra.keys().any(|k| RESERVED.contains(&k.as_str())),
                    "a lock's extra keys must not shadow the standard ones"
                );
                lock_extra = extra;
                let title = if status == StatusCode::LOCKED {
                    "Locked"
                } else {
                    "Conflict"
                };
                (status, title, Some(detail), None)
            }
            Self::InBatch { .. } | Self::Coded { .. } | Self::Held(_) | Self::HeldIn(_) => {
                unreachable!("answered above")
            }
            Self::Unchanged => {
                tracing::error!("an unchanged update reached the client");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal server error",
                    None,
                    None,
                )
            }
            Self::Internal(cause) => {
                tracing::error!(%cause, "internal error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal server error",
                    None,
                    None,
                )
            }
        };
        let mut body = json!({
            "type": "about:blank",
            "title": title,
            "status": status.as_u16(),
            "requestId": crate::request_id::current(),
        });
        if let Some(detail) = detail {
            body["detail"] = detail.into();
        }
        if let Some(errors) = errors {
            body["errors"] = json!(errors);
        }
        if let Some(code) = code {
            body["code"] = code.into();
        }
        if let Some(hidden) = hidden_only {
            body["hidden"] = hidden.into();
        }
        if let Some((key, value)) = extra {
            body[key] = value;
        }
        put_extra(&mut body, lock_extra);
        (status, body)
    }
}

impl ApiError {
    /// The `Retry-After` this error answers with, a coded one's too.
    fn retry_after(&self) -> Option<u64> {
        match self {
            Self::TooManyRequests { retry_after, .. } | Self::Busy { retry_after, .. } => {
                Some(*retry_after)
            }
            Self::Coded { inner, .. } => inner.retry_after(),
            _ => None,
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let range = match self {
            Self::RangeNotSatisfiable(size) => Some(format!("bytes */{size}")),
            _ => None,
        };
        let changed = match self {
            Self::SchemaChanged(id) => Some(SchemaChangedIn(id)),
            _ => None,
        };
        let retry = self.retry_after();
        let code = match &self {
            Self::Coded { code, .. } => Some(ProblemCode(code)),
            _ => None,
        };
        let (status, body) = self.problem();
        let mut res = (
            status,
            [(header::CONTENT_TYPE, "application/problem+json")],
            body.to_string(),
        )
            .into_response();
        if let Some(range) = range.and_then(|r| r.parse().ok()) {
            res.headers_mut().insert(header::CONTENT_RANGE, range);
        }
        if let Some(secs) = retry {
            res.headers_mut()
                .insert(header::RETRY_AFTER, header::HeaderValue::from(secs));
        }
        if let Some(c) = changed {
            res.extensions_mut().insert(c);
        }
        if let Some(c) = code {
            res.extensions_mut().insert(c);
        }
        res
    }
}

#[cfg(test)]
#[allow(
    clippy::disallowed_methods,
    reason = "tests hold transactions open on purpose"
)]
mod tests {
    use super::*;
    use sqlx::PgPool;
    use tachyon_db::documents::MISSING_LINK;

    /// A pool with no connection free in time is a server too busy for now, as a full
    /// in-flight limit is: 503 with `Retry-After`, worth asking again, not a 500.
    #[test]
    fn a_pool_run_dry_is_busy_not_internal() {
        let e = ApiError::from(DbError::Sqlx(sqlx::Error::PoolTimedOut));
        assert!(matches!(e, ApiError::Busy { .. }), "{e:?}");
        let res = e.into_response();
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(res.headers().contains_key("retry-after"));
        let closed = ApiError::from(DbError::Sqlx(sqlx::Error::PoolClosed));
        assert!(
            matches!(closed, ApiError::Internal(_)),
            "a closed pool is ours to fix"
        );
    }

    #[tokio::test]
    async fn a_long_list_of_errors_is_sent_capped() {
        let e = |i: usize| tachyon_core::FieldError {
            path: format!("links.{i}"),
            message: "doesn't match any document in the related collection".into(),
        };
        let body = |errors| async {
            let res = ApiError::Validation(errors).into_response();
            let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
                .await
                .unwrap();
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["errors"].clone()
        };
        let got = body((0..3_000).map(e).collect()).await;
        let max = tachyon_core::validate::MAX_ERRORS;
        assert_eq!(got.as_array().unwrap().len(), max + 1);
        assert_eq!(got[max - 1]["path"], format!("links.{}", max - 1));
        assert_eq!(
            got[max],
            json!({"path": "", "message": "and more errors, not listed"})
        );
        // A short one, or one capped already, is sent as it is.
        let short: Vec<_> = (0..3).map(e).collect();
        assert_eq!(body(short.clone()).await, json!(short));
        let mut capped = (0..3_000).map(e).collect::<Vec<_>>();
        capped.truncate(max);
        capped.push(tachyon_core::FieldError {
            path: String::new(),
            message: "and more errors, not listed".into(),
        });
        capped.push(tachyon_core::FieldError {
            path: String::new(),
            message: tachyon_core::validate::HIDDEN_ERRORS.into(),
        });
        assert_eq!(body(capped.clone()).await, json!(capped));
    }

    #[tokio::test]
    async fn a_coded_busy_keeps_its_retry_after() {
        let res = ApiError::Busy {
            detail: "x".into(),
            retry_after: 1,
        }
        .coded("busy")
        .into_response();
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(res.headers()[header::RETRY_AFTER], "1");
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["code"], "busy");
    }

    #[test]
    fn a_lock_error_carries_its_keys() {
        let mut extra = serde_json::Map::new();
        extra.insert("lockedBy".into(), json!({"id": "u1", "name": "Ann"}));
        let (status, body) = ApiError::Lock {
            status: StatusCode::LOCKED,
            code: "locked",
            detail: "Ann is editing this.".into(),
            extra: extra.clone(),
        }
        .problem();
        assert_eq!(status, StatusCode::LOCKED);
        assert_eq!(body["title"], "Locked");
        assert_eq!(body["code"], "locked");
        assert_eq!(body["detail"], "Ann is editing this.");
        assert_eq!(body["lockedBy"]["name"], "Ann");
        let mut taken = serde_json::Map::new();
        taken.insert("takenBy".into(), json!({"id": "u2", "name": "Bo"}));
        let (status, body) = ApiError::Lock {
            status: StatusCode::CONFLICT,
            code: "lock_taken",
            detail: "d".into(),
            extra: taken,
        }
        .problem();
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["title"], "Conflict");
        assert_eq!(body["code"], "lock_taken");
        assert_eq!(body["takenBy"]["name"], "Bo");
    }

    #[test]
    fn a_reserved_extra_key_leaves_the_standard_value() {
        let mut body = json!({"title": "Locked", "code": "locked", "requestId": "r"});
        let mut extra = serde_json::Map::new();
        for k in RESERVED {
            extra.insert(k.into(), json!("x"));
        }
        extra.insert("since".into(), json!("t"));
        put_extra(&mut body, extra);
        assert_eq!(body["title"], "Locked");
        assert_eq!(body["code"], "locked");
        assert_eq!(body["requestId"], "r");
        assert_eq!(body["since"], "t");
        assert!(body.get("status").is_none());
    }

    #[test]
    fn only_a_refusal_of_missing_links_alone_says_missing_link() {
        let e = |message: &str| tachyon_core::FieldError {
            path: "tag".into(),
            message: message.into(),
        };
        let code = |errors| ApiError::Validation(errors).problem().1["code"].clone();
        // Past the cap too: judged on every error, not the list sent.
        let max = tachyon_core::validate::MAX_ERRORS;
        assert_eq!(code(vec![e(MISSING_LINK); max + 5]), "missing-link");
        assert_eq!(code(vec![e(MISSING_LINK), e("is required")]), json!(null));
        // A restore's errors each say their copy, with drafts.
        let draft = e(&format!("the draft: {MISSING_LINK}"));
        let published = e(&format!("the published copy: {MISSING_LINK}"));
        assert_eq!(code(vec![draft.clone(), published]), "missing-link");
        assert_eq!(code(vec![draft, e("the draft: is required")]), json!(null));
        assert_eq!(
            code(vec![e(&format!("a copy: {MISSING_LINK}"))]),
            json!(null)
        );
        let hidden = e(tachyon_core::validate::HIDDEN_ERRORS);
        assert_eq!(code(vec![e(MISSING_LINK), hidden]), json!(null));
        assert_eq!(code(vec![]), json!(null));
        // Other answers carry no code.
        assert_eq!(
            ApiError::Conflict(STALE.into()).problem().1["code"],
            json!(null)
        );
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_deadlock_says_try_again(pool: PgPool) {
        sqlx::raw_sql("CREATE TABLE t (id int PRIMARY KEY); INSERT INTO t VALUES (1), (2)")
            .execute(&pool)
            .await
            .unwrap();
        let lock = |id: i32| sqlx::query("SELECT id FROM t WHERE id = $1 FOR UPDATE").bind(id);
        let (mut a, mut b) = (pool.begin().await.unwrap(), pool.begin().await.unwrap());
        lock(1).execute(&mut *a).await.unwrap();
        lock(2).execute(&mut *b).await.unwrap();
        // Each now waits on the other's row; Postgres undoes one of them.
        let (x, y) = tokio::join!(lock(2).execute(&mut *a), lock(1).execute(&mut *b));
        let e = x.err().or(y.err()).expect("one of them deadlocked");
        assert!(matches!(
            ApiError::from(DbError::from(e)),
            ApiError::Conflict(d) if d.contains("try again")
        ));
    }

    /// A document written into a collection that's gone is a 404, however it's found out:
    /// by the write's lock on the collection, or by the key on the row itself.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_write_into_a_gone_collection_is_missing(pool: PgPool) {
        let gone = uuid::Uuid::now_v7();
        let doc = tachyon_db::documents::Prepared::plain(serde_json::Map::new());
        let e = tachyon_db::documents::insert_as(&pool, gone, 1, None, &doc, None)
            .await
            .unwrap_err();
        assert!(matches!(ApiError::from(e), ApiError::NotFound));
        let e = sqlx::query(
            "INSERT INTO documents (id, tenant_id, collection_id, status) VALUES ($1, $2, $3, 'draft')",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(tachyon_db::DEFAULT_TENANT)
        .bind(gone)
        .execute(&pool)
        .await
        .unwrap_err();
        assert!(matches!(
            ApiError::from(DbError::from(e)),
            ApiError::NotFound
        ));
    }
}
