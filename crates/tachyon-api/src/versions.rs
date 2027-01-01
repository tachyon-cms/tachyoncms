//! Publishing and history: `/api/{collection}/{id}/publish`, `…/unpublish`, `…/versions`,
//! `…/versions/{vid}`, `…/versions/{vid}/restore` and `…/diff`, and the same for globals
//! under `/api/globals/{slug}/…`. Versions are read at depth 0: links stay IDs.

use std::collections::HashSet;
use std::ops::ControlFlow;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tachyon_core::CollectionKind;
use tachyon_core::auth::Action;
use tachyon_core::history::diff_documents;
use tachyon_core::publish::changes;
use tachyon_core::query::Readable;
use tachyon_core::uploads::SERVER_SET;
use tachyon_core::validate::Mode;
use tachyon_db::DocCopy;
use tachyon_db::collections::Collection;
use tachyon_db::documents::{self, Document, FileChange, Prepared};
use tachyon_db::{DbError, End, in_tx};
use tachyon_db::{files, jobs, versions};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::access::Access;
use crate::documents::{
    Pause, collection, mode_for, parse_id, pause_next, paused, record, unique_error,
};
use crate::files::{direct_urls, fill_upload_urls};
use crate::globals::global;
use crate::locks::{holder, named, named_entries, refuse_if_held};
use crate::names::names;
use crate::params::{diff_params, lock_check, no_params, version_page_params};
use crate::populate::{
    Held, LinkTargets, Sent, check_links, filtered_links, link_ids, link_targets, prepare,
    published_links, vouched_links,
};
use crate::schedule::{PUBLISH, UNPUBLISH, dedupe_key};
use crate::uploads::{file_writes, keep_server_set};
use crate::{ApiError, AppState};

/// The document a route names: one of a collection, or a global's own.
pub(crate) struct Doc {
    pub(crate) c: Arc<Collection>,
    pub(crate) id: Uuid,
}

impl Doc {
    pub(crate) fn global(&self) -> bool {
        self.c.schema.kind == CollectionKind::Global
    }

    /// What changing it is called: a global is only ever updated as a whole.
    fn update(&self) -> Action {
        match self.global() {
            true => Action::UpdateGlobal,
            false => Action::Update,
        }
    }
}

/// A collection's document, with a key's 403 for `action` coming before a bad ID's 404.
pub(crate) fn in_collection(
    state: &AppState,
    access: &Access,
    action: Action,
    slug: &str,
    id: &str,
) -> Result<Doc, ApiError> {
    access.scope(action, slug)?;
    let id = parse_id(id)?;
    Ok(Doc {
        c: collection(state, slug)?,
        id,
    })
}

/// A global's document.
pub(crate) fn of_global(state: &AppState, slug: String) -> Result<Doc, ApiError> {
    let c = global(state, Ok(Path(slug)))?;
    Ok(Doc { id: c.id, c })
}

/// The document just written, as `copy`, the way a save answers.
async fn answer(
    state: &AppState,
    access: &Access,
    d: &Doc,
    doc: &Document,
    copy: DocCopy,
) -> Result<Json<Value>, ApiError> {
    match d.global() {
        true => crate::globals::respond(state, access, d.c.clone(), doc, copy, 1).await,
        false => crate::documents::respond(state, access, d.c.clone(), doc, copy, 1).await,
    }
}

/// The most names `onlyFields` may hold.
const MAX_ONLY_FIELDS: usize = 1000;

/// What a publish may ask for: that the draft is still the one read at `updatedAt`, that
/// it changes nothing outside `onlyFields`, and that a draft equal to the published copy
/// is left as it is.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PublishBody {
    updated_at: Option<String>,
    only_fields: Option<Vec<String>>,
    #[serde(default)]
    skip_unchanged: bool,
}

impl PublishBody {
    /// No body at all (or only whitespace) is none of it, as before there was one.
    fn read(body: &[u8]) -> Result<Checked, ApiError> {
        if body.trim_ascii().is_empty() {
            return Ok((None, Self::default()));
        }
        Self::checked(serde_json::from_slice(body))
    }

    /// `body` as parsed, refused as a publish refuses it, with its `updatedAt` read.
    fn checked(body: serde_json::Result<Self>) -> Result<Checked, ApiError> {
        let body = body.map_err(|e| ApiError::BadRequest(format!("body: {e}")))?;
        if body
            .only_fields
            .as_ref()
            .is_some_and(|f| f.len() > MAX_ONLY_FIELDS)
        {
            return Err(ApiError::BadRequest(format!(
                "onlyFields can name at most {MAX_ONLY_FIELDS} fields"
            )));
        }
        Ok((body.updated_at()?, body))
    }

    fn updated_at(&self) -> Result<Option<OffsetDateTime>, ApiError> {
        self.updated_at
            .as_deref()
            .map(|at| OffsetDateTime::parse(at, &Rfc3339))
            .transpose()
            .map_err(|_| ApiError::BadRequest("`updatedAt` must be an RFC 3339 date-time".into()))
    }
}

/// A publish body that passed its checks, with its `updatedAt` read.
type Checked = (Option<OffsetDateTime>, PublishBody);

/// A draft as `lock_with_time_in` locked it: its data, `updatedAt` and creator, and
/// whether its file differs from the published copy's.
type Locked = (Map<String, Value>, OffsetDateTime, Option<Uuid>, bool);

/// Publishes the draft: it must pass full validation, and link only to documents that are
/// published and that the caller may read.
async fn publish_doc(
    state: &AppState,
    access: &Access,
    d: Doc,
    raw: Option<String>,
    body: Bytes,
    headers: &HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let c = &d.c;
    // A collection's handler checked it before reading the ID.
    if d.global() {
        access.scope(Action::Publish, &c.schema.slug)?;
    }
    // After the scope, so a key without it hears 403 whatever header it sent.
    let check = lock_check(headers)?;
    no_params(raw.as_deref())?;
    let guard = access.publish_guard(&state.pool, c, d.id).await?;
    let targets = link_targets(None, state, c).await?;
    // Read now, not under the lock; refused only once the lock says they may publish it,
    // so whoever may not is refused whatever they sent.
    let body = PublishBody::read(&body);
    paused("publish", d.id).await;
    let doc = in_tx::<_, ApiError>(&state.pool, async |tx| {
        let locked = lock(tx, &d, &guard).await?;
        // Before the body is judged, on purpose: the lock has judged their rights first.
        refuse_if_held(tx, check.as_ref(), &d).await?;
        let body = body?;
        if let Some(p) = judged(tx, access, &d, &body, &locked).await? {
            // Nothing to write, but what's live is what they meant: a scheduled publish of an
            // older snapshot would replace it.
            jobs::cancel(tx, &dedupe_key(PUBLISH, d.id)).await?;
            return Ok(End::Commit(p));
        }
        let draft = &locked.0;
        let prepared = validated(access, &targets, c, draft)?;
        published_links(tx, state, access, c, &prepared)
            .await
            .map_err(|e| access.hide(c, e, Some(draft)))?;
        let doc = published(tx, access, &d, &prepared).await?;
        Ok(End::Commit(doc))
    })
    .await;
    let doc = named(state, access, &d, doc).await?;
    answer(state, access, &d, &doc, DocCopy::Published).await
}

/// Locks the draft of `d` for publishing, as `guard` (from `publish_guard`) allows.
async fn lock(tx: &mut sqlx::PgConnection, d: &Doc, guard: &Readable) -> Result<Locked, ApiError> {
    Ok(documents::lock_with_time_in(
        tx,
        d.c.id,
        d.c.schema_version,
        d.id,
        DocCopy::Draft,
        guard.filter.as_ref(),
        guard.owner,
    )
    .await?)
}

/// Judges a locked draft of `d` against what the publish asked: its `updatedAt`, then
/// its `onlyFields`. The published copy when `skipUnchanged` finds nothing to publish.
async fn judged(
    tx: &mut sqlx::PgConnection,
    access: &Access,
    d: &Doc,
    (at, body): &Checked,
    (draft, updated_at, created_by, other_file): &Locked,
) -> Result<Option<Document>, ApiError> {
    let c = &d.c;
    if at.is_some_and(|at| at != *updated_at) {
        return Err(ApiError::Stale);
    }
    if !body.skip_unchanged && body.only_fields.is_none() {
        return Ok(None);
    }
    let published = match documents::get(&mut *tx, c.id, d.id, DocCopy::Published).await {
        Ok(doc) => Some(doc),
        Err(DbError::NotFound) => None,
        Err(e) => return Err(e.into()),
    };
    let fields = c.schema.data();
    let copy = published.as_ref().map(|p| &p.data.0);
    let mut differ = changes(fields, draft, copy, *created_by);
    // A new file can look the same as the live one, down to its name and length.
    if *other_file && copy.is_some() {
        for f in SERVER_SET {
            if !differ.iter().any(|d| d == f) {
                differ.push(f.to_string());
            }
        }
    }
    // Skipping for a caller who can't read every field would tell them whether a
    // hidden one matches the live copy, so for them it always publishes.
    if body.skip_unchanged
        && fields.iter().all(|f| access.reads_whole(c, &f.name))
        && published.is_some()
        && differ.is_empty()
    {
        return Ok(published);
    }
    if let Some(only) = &body.only_fields {
        let only: HashSet<&str> = only.iter().map(String::as_str).collect();
        let whole = |path: &str| access.reads_whole(c, path);
        let changed = outside_paths(fields, "", differ, draft, copy, &only, &whole, false);
        // A field the caller can't read, or that holds one, blocks even when named, so
        // naming hidden fields can't find out which of them changed.
        let (fields, hidden): (Vec<_>, Vec<_>) = changed
            .into_iter()
            .map(|(f, named)| (access.reads_whole(c, &f), named, f))
            .filter(|(read, named, _)| !read || !named)
            .partition(|(read, _, _)| *read);
        if !fields.is_empty() || !hidden.is_empty() {
            let fields: Vec<String> = fields.into_iter().map(|(_, _, f)| f).collect();
            // No count, and no word of them beside a readable field: the refusal mustn't
            // say how many hidden fields changed, or whether any did when others hold it
            // back anyway. With nothing readable left, refusing is the one bit it gives.
            let hidden = fields.is_empty();
            return Err(ApiError::OutsideFields { fields, hidden });
        }
    }
    Ok(None)
}

/// The locked `draft` of `c`, validated in full and ready to publish.
fn validated(
    access: &Access,
    targets: &LinkTargets,
    c: &Collection,
    draft: &Map<String, Value>,
) -> Result<Prepared, ApiError> {
    access
        .validate(c, Mode::Full, &json!({}), Some(draft))
        .map_err(ApiError::Validation)
        .and_then(|data| prepare(targets, c, data, Some(draft)))
        .map_err(|e| access.hide(c, e, Some(draft)))
}

/// Writes `prepared` as the published copy of `d`, and cancels a scheduled publish, which
/// would put back an older snapshot. A scheduled unpublish stays: it's when this expires.
async fn published(
    tx: &mut sqlx::PgConnection,
    access: &Access,
    d: &Doc,
    prepared: &Prepared,
) -> Result<Document, ApiError> {
    let c = &d.c;
    let doc = documents::publish_in(tx, c, d.id, Some(prepared), access.user_id())
        .await
        .map_err(|e| access.hide(c, unique_error(c, e.into()), None))?;
    jobs::cancel(tx, &dedupe_key(PUBLISH, d.id)).await?;
    Ok(doc)
}

/// The paths under `prefix` whose change publishing would ship, each with whether `only`
/// names it (or names a group holding it, when `covered`). `differ` are the changed fields
/// of `fields`, judged against `published`. A group `only` names part of (`seo.title`), or
/// that holds a field the caller can't read (`whole` is false for it), is judged by its
/// subfields, so a change to one they read is named as theirs; any other changed field is
/// one path, the whole of it.
#[allow(clippy::too_many_arguments)]
fn outside_paths(
    fields: &[tachyon_core::Field],
    prefix: &str,
    differ: Vec<String>,
    draft: &Map<String, Value>,
    published: Option<&Map<String, Value>>,
    only: &HashSet<&str>,
    whole: &dyn Fn(&str) -> bool,
    covered: bool,
) -> Vec<(String, bool)> {
    let fields = tachyon_core::schema::data_fields(fields);
    let mut out = vec![];
    for name in differ {
        let path = format!("{prefix}{name}");
        let below = format!("{path}.");
        let group = fields
            .iter()
            .find(|f| f.name == name)
            .and_then(|f| match &f.kind {
                tachyon_core::FieldKind::Group { fields } => Some(fields),
                _ => None,
            });
        let named = covered || only.contains(path.as_str());
        let partly = !named && only.iter().any(|o| o.starts_with(&below));
        if let (Some(subfields), true) = (group, partly || !whole(&path)) {
            let empty = Map::new();
            let draft = draft
                .get(&name)
                .and_then(Value::as_object)
                .unwrap_or(&empty);
            let published = published.and_then(|p| p.get(&name)?.as_object());
            let differ = changes(subfields, draft, published, None);
            let inner = outside_paths(
                subfields, &below, differ, draft, published, only, whole, named,
            );
            // Judged differently from the whole and found nothing: the whole still counts.
            if !inner.is_empty() {
                out.extend(inner);
                continue;
            }
        }
        out.push((path, named));
    }
    out
}

/// Pauses the next publish of document `id` before it locks the draft, as
/// `pause_next_update` does an update.
#[doc(hidden)]
pub fn pause_next_publish(id: Uuid) -> Arc<Pause> {
    pause_next("publish", id)
}

/// Pauses the next batch publish that names document `id` just before it locks that
/// document's draft, after it locked those that come before it.
#[doc(hidden)]
pub fn pause_next_batch_lock(id: Uuid) -> Arc<Pause> {
    pause_next("publish-batch", id)
}

/// The most documents one batch publish may name.
const MAX_BATCH: usize = 100;

/// What a batch publish is sent.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    #[serde(deserialize_with = "at_most_a_batch")]
    documents: Vec<Entry>,
}

/// `documents`, refused at its 101st entry rather than read to the end.
fn at_most_a_batch<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Entry>, D::Error> {
    struct Entries;
    impl<'de> serde::de::Visitor<'de> for Entries {
        type Value = Vec<Entry>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            write!(f, "a list of at most {MAX_BATCH} documents")
        }

        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Vec<Entry>, A::Error> {
            let mut out = Vec::new();
            while out.len() < MAX_BATCH {
                match seq.next_element()? {
                    Some(e) => out.push(e),
                    None => return Ok(out),
                }
            }
            match seq.next_element::<serde::de::IgnoredAny>()? {
                Some(_) => Err(serde::de::Error::custom(WRONG_SIZE)),
                None => Ok(out),
            }
        }
    }
    d.deserialize_seq(Entries)
}

/// What a batch of no documents, or of more than `MAX_BATCH`, is told.
const WRONG_SIZE: &str = "`documents` must name 1 to 100 documents";
// `WRONG_SIZE` spells the cap out; this keeps the two from drifting apart.
const _: () = assert!(MAX_BATCH == 100);

/// One document of a batch. The rest of it stays raw until its draft is locked, so a bad
/// key in it is refused only where a single publish would refuse it: after the rights.
struct Entry {
    collection: String,
    id: String,
    /// Every other key, in order, repeats and all, so the publish body's own parse
    /// refuses them as it refuses them in a single publish.
    rest: Vec<(String, Value)>,
}

impl<'de> Deserialize<'de> for Entry {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Fields;
        impl<'de> serde::de::Visitor<'de> for Fields {
            type Value = Entry;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a document with `collection` and `id`")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Entry, A::Error> {
                use serde::de::Error;
                let (mut collection, mut id, mut rest) = (None, None, vec![]);
                while let Some(key) = map.next_key::<String>()? {
                    let slot = match key.as_str() {
                        "collection" => &mut collection,
                        "id" => &mut id,
                        _ => {
                            rest.push((key, map.next_value()?));
                            continue;
                        }
                    };
                    if slot.is_some() {
                        return Err(A::Error::custom(format!("duplicate field `{key}`")));
                    }
                    *slot = Some(map.next_value::<String>()?);
                }
                Ok(Entry {
                    collection: collection.ok_or_else(|| A::Error::missing_field("collection"))?,
                    id: id.ok_or_else(|| A::Error::missing_field("id"))?,
                    rest,
                })
            }
        }
        d.deserialize_map(Fields)
    }
}

/// A document of a batch whose rights passed.
struct Member {
    d: Doc,
    guard: Readable,
    targets: LinkTargets,
    rest: Vec<(String, Value)>,
}

/// `e`, the refusal of entry `i` of a batch, naming it. Only refusals a single publish
/// gives about its document name it: a deadlock is the batch's, and a limit or failure is
/// the server's, which keeps its `Retry-After`.
fn entry_error(i: usize, e: ApiError) -> ApiError {
    let documents = vec![i];
    match e {
        ApiError::Validation(errors) => ApiError::InBatch {
            documents,
            error: Box::new(ApiError::Validation(under_entry(i, errors))),
        },
        ApiError::Coded { code, extra, inner } => ApiError::Coded {
            code,
            extra,
            inner: Box::new(entry_error(i, *inner)),
        },
        ApiError::Conflict(d) if d == crate::error::TRY_AGAIN => ApiError::Conflict(d),
        e @ (ApiError::NotFound
        | ApiError::BadRequest(_)
        | ApiError::Forbidden(_)
        | ApiError::Conflict(_)
        | ApiError::Unique(_)
        | ApiError::Stale
        | ApiError::OutsideFields { .. }) => ApiError::InBatch {
            documents,
            error: Box::new(e),
        },
        e => e,
    }
}

/// Entry `i`'s errors, each path under `documents.i`. Called after `access.hide`: a path
/// naming no field counts as visible, so hiding a prefixed one would show it.
fn under_entry(i: usize, errors: Vec<tachyon_core::FieldError>) -> Vec<tachyon_core::FieldError> {
    errors
        .into_iter()
        .map(|e| tachyon_core::FieldError {
            path: match e.path.is_empty() {
                true => format!("documents.{i}"),
                false => format!("documents.{i}.{}", e.path),
            },
            ..e
        })
        .collect()
}

/// An entry's body, as a single publish takes it, less `skipUnchanged`: a document on a
/// loop of links is never unchanged, since a single publish would have been refused.
fn entry_body(rest: Vec<(String, Value)>) -> Result<Checked, ApiError> {
    if rest.iter().any(|(k, _)| k == "skipUnchanged") {
        return Err(ApiError::BadRequest(
            "body: `skipUnchanged` isn't taken in a batch".into(),
        ));
    }
    // Written out again as an object, repeats kept, for the same parse a single publish's
    // body gets.
    let pairs: Vec<String> = rest
        .iter()
        .map(|(k, v)| format!("{}:{v}", Value::from(k.as_str())))
        .collect();
    let body = format!("{{{}}}", pairs.join(","));
    PublishBody::checked(serde_json::from_str(&body))
}

/// Publishes several drafts together, or none of them: each is judged as a single publish
/// would judge it, but their links are checked only once all are written, so drafts that
/// link each other can go live at once.
pub async fn publish_batch(
    State(state): State<AppState>,
    access: Access,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    // Checked before any rights: none of it says anything about the server.
    no_params(raw.as_deref())?;
    let check = lock_check(&headers)?;
    let Batch { documents: entries } =
        serde_json::from_slice(&body).map_err(|e| ApiError::BadRequest(format!("body: {e}")))?;
    if entries.is_empty() {
        return Err(ApiError::BadRequest(WRONG_SIZE.into()));
    }
    let mut seen = std::collections::HashMap::new();
    for (i, e) in entries.iter().enumerate() {
        // The same document however its ID is spelled.
        let id =
            e.id.parse::<Uuid>()
                .map_or(e.id.clone(), |id| id.to_string());
        if let Some(j) = seen.insert((e.collection.as_str(), id), i) {
            return Err(ApiError::BadRequest(format!(
                "documents.{i}: names the same document as documents.{j}"
            )));
        }
    }
    // Every entry's rights, in entry order, as a single publish checks them.
    let mut members = Vec::with_capacity(entries.len());
    for (i, e) in entries.into_iter().enumerate() {
        let rights = async {
            let d = in_collection(&state, &access, Action::Publish, &e.collection, &e.id)?;
            let guard = access.publish_guard(&state.pool, &d.c, d.id).await?;
            let targets = link_targets(None, &state, &d.c).await?;
            Ok::<_, ApiError>((d, guard, targets))
        };
        let (d, guard, targets) = rights.await.map_err(|err| entry_error(i, err))?;
        members.push(Member {
            d,
            guard,
            targets,
            rest: e.rest,
        });
    }
    // Locked in one order whatever the list's, so two batches over the same documents
    // can't each hold one the other waits on.
    let mut order: Vec<usize> = (0..members.len()).collect();
    order.sort_by_key(|&i| (members[i].d.c.id, members[i].d.id));
    let written = in_tx(&state.pool, async |tx| {
        let (mut locked, mut held) = (Vec::with_capacity(members.len()), vec![]);
        for i in order {
            let m = &mut members[i];
            paused("publish-batch", m.d.id).await;
            let draft = lock(tx, &m.d, &m.guard)
                .await
                .map_err(|e| entry_error(i, e))?;
            // Every held member is named, so it goes on to the rest; no names are read
            // while the batch holds rows.
            if let Some(user) = holder(tx, check.as_ref(), &m.d).await? {
                held.push((i, user));
            }
            // The body is refused only once the lock says they may publish the document.
            let body = entry_body(std::mem::take(&mut m.rest)).map_err(|e| entry_error(i, e));
            // Without the header, at once, as always; with it, after any held member, as a
            // single publish refuses for the lock first.
            let body = match check {
                None => Ok(body?),
                Some(_) => body,
            };
            locked.push((i, draft, body));
        }
        if !held.is_empty() {
            held.sort_unstable();
            return Err(ApiError::HeldIn(held));
        }
        // The first bad body in lock order, as without the header.
        let mut locked = locked
            .into_iter()
            .map(|(i, draft, body)| body.map(|body| (i, draft, body)))
            .collect::<Result<Vec<_>, _>>()?;
        locked.sort_by_key(|l| l.0);
        let mut written = Vec::with_capacity(locked.len());
        for (i, draft, body) in locked {
            let m = &members[i];
            let entry = |e| entry_error(i, e);
            // It took no `skipUnchanged`, so it never answers with the published copy.
            judged(tx, &access, &m.d, &body, &draft)
                .await
                .map_err(entry)?;
            let prepared = validated(&access, &m.targets, &m.d.c, &draft.0).map_err(entry)?;
            let doc = published(tx, &access, &m.d, &prepared)
                .await
                .map_err(entry)?;
            written.push((prepared, draft.0, doc));
        }
        // Only now, with every member's published copy written, does a link to another
        // member find it. Every entry is checked, so each one refused is named.
        let (mut refused, mut errors) = (vec![], vec![]);
        for (i, (m, (prepared, draft, _))) in members.iter().zip(&written).enumerate() {
            let c = &m.d.c;
            match published_links(tx, &state, &access, c, prepared).await {
                Ok(()) => {}
                Err(e) => match access.hide(c, e, Some(draft)) {
                    ApiError::Validation(e) => {
                        refused.push(i);
                        errors.extend(under_entry(i, e));
                    }
                    e => return Err(entry_error(i, e)),
                },
            }
        }
        if !refused.is_empty() {
            return Err(ApiError::InBatch {
                documents: refused,
                error: Box::new(ApiError::Validation(errors)),
            });
        }
        Ok(End::Commit(written))
    })
    .await;
    let written = match written {
        Err(ApiError::HeldIn(held)) => {
            let held: Vec<_> = held.iter().map(|&(i, u)| (i, &members[i].d, u)).collect();
            return Err(named_entries(&state, &access, &held).await?);
        }
        w => w?,
    };
    let docs: Vec<Value> = written
        .iter()
        .map(|(_, _, doc)| {
            let doc = json!(doc);
            json!({"id": doc["id"], "updatedAt": doc["updatedAt"], "publishedAt": doc["publishedAt"]})
        })
        .collect();
    Ok(Json(json!({ "docs": docs })))
}

/// Takes the published copy down; the draft stays.
async fn unpublish_doc(
    state: &AppState,
    access: &Access,
    d: Doc,
    raw: Option<String>,
    headers: &HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let c = &d.c;
    // A collection's handler checked it before reading the ID.
    if d.global() {
        access.scope(Action::Publish, &c.schema.slug)?;
    }
    // After the scope, so a key without it hears 403 whatever header it sent.
    let check = lock_check(headers)?;
    no_params(raw.as_deref())?;
    let guard = access.publish_guard(&state.pool, c, d.id).await?;
    // The answer is the draft, its links read as a draft's are.
    let copy = access.write_copy(c)?;
    let doc = in_tx::<_, ApiError>(&state.pool, async |tx| {
        documents::lock_in(
            tx,
            c.id,
            c.schema_version,
            d.id,
            DocCopy::Draft,
            guard.filter.as_ref(),
            guard.owner,
        )
        .await?;
        refuse_if_held(tx, check.as_ref(), &d).await?;
        let doc = documents::unpublish_in(tx, c, d.id, access.user_id()).await?;
        // A scheduled publish would undo this, and a scheduled unpublish has nothing left to do.
        for kind in [PUBLISH, UNPUBLISH] {
            jobs::cancel(tx, &dedupe_key(kind, d.id)).await?;
        }
        Ok(End::Commit(doc))
    })
    .await;
    let doc = named(state, access, &d, doc).await?;
    answer(state, access, &d, &doc, copy).await
}

/// A page of versions, newest first, without their data.
async fn list_versions(
    state: &AppState,
    access: &Access,
    d: Doc,
    raw: Option<String>,
) -> Result<Json<Value>, ApiError> {
    let drafts = access.versions_of(&state.pool, &d.c, d.id).await?;
    let (limit, page, count) = version_page_params(raw.as_deref())?;
    let offset = (page - 1)
        .checked_mul(limit)
        .ok_or_else(|| ApiError::BadRequest("page is too large".into()))?;
    let mut docs = versions::list(&state.pool, d.id, drafts, limit + 1, offset).await?;
    let more = docs.len() as i64 > limit;
    docs.truncate(limit as usize);
    authors(state, access, &mut docs).await?;
    let mut body = json!({
        "docs": docs,
        "limit": limit,
        "page": page,
        "hasNextPage": more,
    });
    if count {
        body["totalDocs"] = versions::count(&state.pool, d.id, drafts).await?.into();
    }
    Ok(Json(body))
}

/// Version `vid` of the document, as stored: a 404 when it was a draft and `drafts` (from
/// `versions_of`) says the caller can't read those.
async fn stored_version(
    state: &AppState,
    d: &Doc,
    vid: &str,
    drafts: bool,
) -> Result<versions::Version, ApiError> {
    let vid = parse_id(vid)?;
    let v = versions::get(&state.pool, d.id, vid).await?;
    match v.kind == DocCopy::Draft.as_str() && !drafts {
        true => Err(ApiError::NotFound),
        false => Ok(v),
    }
}

/// `stored_version`, without the fields the caller can't read.
async fn version(
    state: &AppState,
    access: &Access,
    d: &Doc,
    vid: &str,
    drafts: bool,
) -> Result<versions::Version, ApiError> {
    let mut v = stored_version(state, d, vid, drafts).await?;
    if let Some(data) = v.data.take() {
        let mut data = stripped(access, &d.c, data);
        // A bucket link only while the document still holds the version's file; an old one
        // links to the route, which serves a version-only file to nobody.
        let key = match (v.file_id, direct_urls(state, access, &d.c)) {
            (Some(file), true) => {
                let key = files::get(&state.pool, file).await?.key;
                let now = files::published_keys(&state.pool, &[d.id]).await?;
                now.get(&d.id).is_some_and(|k| *k == key).then_some(key)
            }
            _ => None,
        };
        fill_upload_urls(state, access, &d.c, d.id, &mut data, key.as_deref());
        v.data = Some(data);
    }
    Ok(v)
}

fn stripped(access: &Access, c: &Collection, data: Map<String, Value>) -> Map<String, Value> {
    let mut value = Value::Object(data);
    access.strip(c, &mut value);
    match value {
        Value::Object(data) => data,
        _ => Map::new(),
    }
}

async fn get_version(
    state: &AppState,
    access: &Access,
    d: Doc,
    vid: String,
    raw: Option<String>,
) -> Result<Json<Value>, ApiError> {
    let drafts = access.versions_of(&state.pool, &d.c, d.id).await?;
    no_params(raw.as_deref())?;
    let mut v = version(state, access, &d, &vid, drafts).await?;
    authors(state, access, std::slice::from_mut(&mut v)).await?;
    Ok(Json(json!(v)))
}

/// Fills in who made each of `docs`, by name, with one lookup for them all.
async fn authors(
    state: &AppState,
    access: &Access,
    docs: &mut [versions::Version],
) -> Result<(), ApiError> {
    let ids: Vec<Uuid> = docs.iter().filter_map(|v| v.created_by).collect();
    let named = names(state, access, &ids).await?;
    for v in docs {
        if let Some(n) = v.created_by.and_then(|id| named.get(&id)) {
            v.created_by_name = n.name.clone();
            v.created_by_gone = n.gone;
        }
    }
    Ok(())
}

/// What a restore of `version` writes over `current`: the version's value of each field
/// the caller may write with `action` (its absence too), and the current value of each
/// they may not.
fn restored(
    access: &Access,
    c: &Collection,
    action: Action,
    version: &Map<String, Value>,
    current: &Map<String, Value>,
) -> Map<String, Value> {
    let mut out = Map::new();
    for f in c.schema.data() {
        let theirs = version.get(&f.name);
        let sent = json!({ &f.name: theirs.cloned().unwrap_or(Value::Null) });
        let keep = match access.writes(c, &sent, action, Some(current)) {
            Ok(()) => theirs,
            Err(_) => current.get(&f.name),
        };
        if let Some(v) = keep {
            out.insert(f.name.clone(), v.clone());
        }
    }
    out
}

/// Writes a version back: into the draft with drafts (checked as a draft save is), else
/// into what's published. It never publishes.
async fn restore_version(
    state: &AppState,
    access: &Access,
    d: Doc,
    vid: String,
    raw: Option<String>,
    headers: &HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let c = &d.c;
    let action = d.update();
    access.scope(action, &c.schema.slug)?;
    let check = lock_check(headers)?;
    if !d.global() {
        access.may_write(action, c)?;
    }
    no_params(raw.as_deref())?;
    let drafts = access.versions_of(&state.pool, c, d.id).await?;
    let v = stored_version(state, &d, &vid, drafts).await?;
    // The copy gets the version's stored file back too.
    let file = v.file_id.map_or(FileChange::Clear, FileChange::Set);
    let data = v.data.unwrap_or_default();
    let copy = access.write_copy(c)?;
    let guard = match d.global() {
        true => access.global_guard(c)?,
        false => {
            access
                .write_guard(&state.pool, None, action, c, d.id)
                .await?
        }
    };
    // As an update checks it: against the stored copy, then again against the locked one.
    let stored = documents::get(&state.pool, c.id, d.id, copy).await?.data.0;
    let targets = link_targets(None, state, c).await?;
    let apply = |current: &Map<String, Value>, data: &Map<String, Value>| {
        // The version's file writes back what it sets, so the field rules judge what that
        // changes, as they judge a replacement's.
        if c.schema.upload.is_some() {
            let sets: Map<String, Value> = SERVER_SET
                .iter()
                .map(|k| ((*k).into(), data.get(*k).cloned().unwrap_or(Value::Null)))
                .collect();
            let file = file_writes(Some(&sets), Some(current));
            access.writes(c, &file, action, Some(current))?;
        }
        let next = restored(access, c, action, data, current);
        // Replaces the copy whole: what the version lacks, the copy loses. Text it shares
        // with the copy, unchanged, is carried over as a write that doesn't send it is.
        access
            .validate_restore(c, mode_for(copy), &Value::Object(next.clone()), current)
            .map_err(ApiError::Validation)
            .and_then(|data| prepare(&targets, c, data, Some(current)))
            .map(|mut p| {
                // The version's file comes back, so what describes it does too, as stored.
                keep_server_set(c, data, &mut p.data);
                Prepared { file, ..p }
            })
            .map_err(|e| access.hide(c, e, Some(&next)))
    };
    let vouched = check_links(
        None,
        state,
        access,
        c,
        &apply(&stored, &data)?,
        &link_ids(c, &stored),
    )
    .await?;
    let actor = access.actor(action, c);
    // The version's file comes back under a free name, as a trash restore's does: a write
    // that renames its sizes is rolled back, their objects copied with nothing locked, and
    // tried again.
    let mut copied = crate::media_jobs::Copied::default();
    for _ in 0..crate::media_jobs::RESTORE_TRIES {
        let round = in_tx::<_, ApiError>(&state.pool, async |tx| {
            let data = match v.file_id.filter(|_| c.schema.upload.is_some()) {
                Some(file) => {
                    // The hash walk may have hashed the file since `data` was read: its hashes
                    // come from the file row, read under the locks the write takes, in its
                    // order (the document, then its old and new files together in ID order), so
                    // the walk can't land in between.
                    documents::lock_in(
                        tx,
                        c.id,
                        c.schema_version,
                        d.id,
                        copy,
                        guard.as_ref(),
                        None,
                    )
                    .await
                    .map_err(|e| access.hide(c, e.into(), None))?;
                    let held = documents::file_of(&mut *tx, c.id, d.id, copy).await?;
                    files::lock_in(tx, &[held, Some(file)]).await?;
                    let row = files::get(&mut *tx, file).await?;
                    let mut data = data.clone();
                    // From the locked row, not the version read before the lock: a hash or a
                    // skip landing in between is kept.
                    let skipped = row.stored_sha256.is_none() && row.hash_skipped_at.is_some();
                    if row.stored_sha256.is_some() {
                        data.insert("sha256".into(), row.sha256.into());
                        data.insert("storedSha256".into(), row.stored_sha256.into());
                    }
                    match skipped {
                        true => data.insert("hashSkipped".into(), true.into()),
                        false => data.remove("hashSkipped"),
                    };
                    data
                }
                None => data.clone(),
            };
            // The links the locked copy holds, for `filtered_links` to keep.
            let mut held = Held::new();
            let mut doc = documents::update_in(
                tx,
                c.id,
                c.schema_version,
                d.id,
                copy,
                actor,
                guard.as_ref(),
                |current| {
                    let next = apply(current, &data)?;
                    held = link_ids(c, current);
                    vouched_links(access, c, &next, &held, &vouched)?;
                    Ok(next)
                },
            )
            .await
            .map_err(|e| access.hide(c, unique_error(c, e), None))?;
            // After the row lock `update_in` took, and only once its checks pass [B9].
            refuse_if_held(tx, check.as_ref(), &d).await?;
            let renamed = files::renumber_in(tx, d.id).await?;
            if !copied.covers(&renamed) {
                return Ok(End::Rollback(ControlFlow::Continue(renamed)));
            }
            if !renamed.is_empty() {
                doc = documents::get(&mut *tx, c.id, d.id, copy).await?;
            }
            // What the caller can neither read nor write came back from the copy as it was:
            // kept, not judged. `restored` takes the version's value only where they write.
            let read = access.linked();
            filtered_links(tx, state, access, c, &doc.data.0, Sent::All, &held, read).await?;
            record(tx, c, &doc, copy, actor.map(|a| a.id), false).await?;
            crate::media_jobs::forget_old_in(tx, &renamed).await?;
            Ok(End::Commit(ControlFlow::Break(doc)))
        })
        .await;
        let round = named(state, access, &d, round).await?;
        match round {
            ControlFlow::Break(doc) => return answer(state, access, &d, &doc, copy).await,
            ControlFlow::Continue(renamed) => copied.copy(state, &renamed).await?,
        }
    }
    Err(ApiError::Conflict(
        "its file was renamed while the version was being restored; try again".into(),
    ))
}

/// One side of a diff, without the fields the caller can't read: a version (which needs
/// `readVersions`), `draft` (`readDrafts`) or `published` (`read`). Refused or missing is
/// a 404.
async fn side(
    state: &AppState,
    access: &Access,
    d: &Doc,
    which: &str,
) -> Result<Map<String, Value>, ApiError> {
    let copy = match which {
        "draft" if !d.c.schema.drafts() => {
            return Err(ApiError::BadRequest(format!(
                "`draft`: `{}` has no drafts",
                d.c.schema.slug
            )));
        }
        "draft" => DocCopy::Draft,
        "published" => DocCopy::Published,
        vid => {
            let drafts = access.versions_of(&state.pool, &d.c, d.id).await?;
            return Ok(version(state, access, d, vid, drafts)
                .await?
                .data
                .unwrap_or_default());
        }
    };
    let doc = access
        .read_copy(&state.pool, &d.c, d.id, copy)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(stripped(access, &d.c, doc.data.0))
}

async fn diff_doc(
    state: &AppState,
    access: &Access,
    d: Doc,
    raw: Option<String>,
) -> Result<Json<Value>, ApiError> {
    let (from, to) = diff_params(raw.as_deref())?;
    let before = side(state, access, &d, &from).await?;
    let after = side(state, access, &d, &to).await?;
    let changes = diff_documents(d.c.schema.data(), &before, &after);
    Ok(Json(json!({ "from": from, "to": to, "changes": changes })))
}

pub(crate) type DocPath = Result<Path<(String, String)>, PathRejection>;
type VersionPath = Result<Path<(String, String, String)>, PathRejection>;
pub(crate) type GlobalPath = Result<Path<String>, PathRejection>;
type GlobalVersionPath = Result<Path<(String, String)>, PathRejection>;

pub async fn publish(
    State(state): State<AppState>,
    access: Access,
    path: DocPath,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    let d = in_collection(&state, &access, Action::Publish, &slug, &id)?;
    publish_doc(&state, &access, d, raw, body, &headers).await
}

pub async fn unpublish(
    State(state): State<AppState>,
    access: Access,
    path: DocPath,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    let d = in_collection(&state, &access, Action::Publish, &slug, &id)?;
    unpublish_doc(&state, &access, d, raw, &headers).await
}

pub async fn list(
    State(state): State<AppState>,
    access: Access,
    path: DocPath,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    let d = in_collection(&state, &access, Action::ReadVersions, &slug, &id)?;
    list_versions(&state, &access, d, raw).await
}

pub async fn get(
    State(state): State<AppState>,
    access: Access,
    path: VersionPath,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, id, vid)) = path.map_err(|_| ApiError::NotFound)?;
    let d = in_collection(&state, &access, Action::ReadVersions, &slug, &id)?;
    get_version(&state, &access, d, vid, raw).await
}

pub async fn restore(
    State(state): State<AppState>,
    access: Access,
    path: VersionPath,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, id, vid)) = path.map_err(|_| ApiError::NotFound)?;
    let d = in_collection(&state, &access, Action::Update, &slug, &id)?;
    restore_version(&state, &access, d, vid, raw, &headers).await
}

pub async fn diff(
    State(state): State<AppState>,
    access: Access,
    path: DocPath,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    // Each side checks its own right; reading is the least any of them needs.
    let d = in_collection(&state, &access, Action::Read, &slug, &id)?;
    diff_doc(&state, &access, d, raw).await
}

pub async fn publish_global(
    State(state): State<AppState>,
    access: Access,
    path: GlobalPath,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    let d = of_global(&state, slug)?;
    publish_doc(&state, &access, d, raw, body, &headers).await
}

pub async fn unpublish_global(
    State(state): State<AppState>,
    access: Access,
    path: GlobalPath,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    let d = of_global(&state, slug)?;
    unpublish_doc(&state, &access, d, raw, &headers).await
}

pub async fn list_global(
    State(state): State<AppState>,
    access: Access,
    path: GlobalPath,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    list_versions(&state, &access, of_global(&state, slug)?, raw).await
}

pub async fn get_global(
    State(state): State<AppState>,
    access: Access,
    path: GlobalVersionPath,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, vid)) = path.map_err(|_| ApiError::NotFound)?;
    get_version(&state, &access, of_global(&state, slug)?, vid, raw).await
}

pub async fn restore_global(
    State(state): State<AppState>,
    access: Access,
    path: GlobalVersionPath,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, vid)) = path.map_err(|_| ApiError::NotFound)?;
    let d = of_global(&state, slug)?;
    restore_version(&state, &access, d, vid, raw, &headers).await
}

pub async fn diff_global(
    State(state): State<AppState>,
    access: Access,
    path: GlobalPath,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    diff_doc(&state, &access, of_global(&state, slug)?, raw).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_coded_refusal_names_its_entry() {
        let e = ApiError::from(tachyon_db::DbError::Referenced(1));
        let (status, body) = entry_error(2, e).problem();
        assert_eq!(status, axum::http::StatusCode::CONFLICT);
        assert_eq!(body["code"], "linked");
        assert_eq!(body["documents"], serde_json::json!([2]));
    }
}
