//! Replaces relationship IDs with the documents they point at, one query per depth level.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use serde_json::{Map, Value};
use sqlx::PgConnection;
use tachyon_core::auth::Action;
use tachyon_core::query::{Filter, check_status, parse_filter_with};
use tachyon_core::richtext::{self, Reads, RenderCtx};
use tachyon_core::select::{Select, parse_select, project};
use tachyon_core::validate::{Errors, has_markdown, markdown_inputs, stored_paths, value_at};
use tachyon_core::virtuals::{self, VirtualField};
use tachyon_core::{
    CollectionKind, FieldError, FieldKind, map_relations, merged, relations, rich_texts_mut,
};
use tachyon_db::DbError;
use tachyon_db::collections::{self, Collection};
use tachyon_db::documents::{Document, FileChange, MISSING_LINK, Prepared, Relation};
use tachyon_db::query::{self, Readable, get_many_readable};
use uuid::Uuid;

use crate::access::Access;
use crate::params::Format;
use crate::{ApiError, AppState};

type Populated<'a> = Pin<Box<dyn Future<Output = Result<Vec<Value>, ApiError>> + Send + 'a>>;

/// What a collection's links resolve to, for `prepare`.
pub(crate) struct LinkTargets {
    /// The collection IDs its relationship fields may link to, by slug.
    ids: HashMap<String, Uuid>,
    /// Every collection loaded, for a link stored before its field narrowed past the
    /// collection it names.
    schemas: Arc<crate::schemas::Schemas>,
}

/// The collection IDs a collection's relationship fields may link to, by slug. Reads the
/// database, through `conn` (the pool when `None`), when the cache hasn't caught up (another
/// server may have just created the target). Globals and unknown slugs are left out, so
/// `prepare` refuses links to them.
pub(crate) async fn link_targets(
    mut conn: Option<&mut PgConnection>,
    state: &AppState,
    c: &Collection,
) -> Result<LinkTargets, ApiError> {
    let mut out = HashMap::new();
    for slug in c.schema.relation_targets() {
        let found = if slug == c.schema.slug {
            Some((c.id, c.schema.kind))
        } else if let Some(t) = state.schemas.get(slug) {
            Some((t.id, t.schema.kind))
        } else {
            let got = match conn.as_deref_mut() {
                Some(conn) => collections::get_by_slug(conn, slug).await,
                None => collections::get_by_slug(&state.pool, slug).await,
            };
            match got {
                Ok(t) => Some((t.id, t.schema.kind)),
                Err(DbError::NotFound) => None,
                Err(e) => return Err(e.into()),
            }
        };
        if let Some((id, CollectionKind::Collection)) = found {
            out.insert(slug.to_owned(), id);
        }
    }
    Ok(LinkTargets {
        ids: out,
        schemas: state.schemas.clone(),
    })
}

/// Pairs validated data with the links it holds, resolved to collection IDs from `targets`.
/// `held` is the stored document the write carries links over from, if any: one of its links
/// to a collection no field links to any more, carried over as it was, is resolved as it was
/// stored, so it keeps holding its target and is checked as any link is where every link is
/// (a publish). Only one whose collection is gone stays unresolved.
pub(crate) fn prepare(
    targets: &LinkTargets,
    c: &Collection,
    data: Map<String, Value>,
    held: Option<&Map<String, Value>>,
) -> Result<Prepared, ApiError> {
    let mut errors = Vec::new();
    let mut found = Vec::new();
    // Read only once a link has no target, which a document rarely holds.
    let mut stored: Option<HashSet<(String, String, Uuid)>> = None;
    for r in relations(c.schema.data(), &data) {
        let resolved = match targets.ids.get(&r.relation_to) {
            Some(&id) => Some(id),
            None => {
                let stored = stored.get_or_insert_with(|| {
                    held.map(|h| relations(c.schema.data(), h))
                        .unwrap_or_default()
                        .into_iter()
                        .map(|s| (s.field, s.relation_to, s.id))
                        .collect()
                });
                if !stored.contains(&(r.field.clone(), r.relation_to.clone(), r.id)) {
                    errors.push(FieldError {
                        message: format!("links to `{}`, which isn't a collection", r.relation_to),
                        path: r.at,
                    });
                    continue;
                }
                targets
                    .schemas
                    .get(&r.relation_to)
                    .filter(|t| t.schema.kind == CollectionKind::Collection)
                    .map(|t| t.id)
            }
        };
        if let Some(collection_id) = resolved {
            found.push(Relation {
                path: r.path,
                at: r.at,
                field: r.field,
                collection_id,
                id: r.id,
            });
        }
    }
    if !errors.is_empty() {
        return Err(ApiError::Validation(errors));
    }
    Ok(Prepared {
        data,
        relations: found,
        file: FileChange::Keep,
    })
}

/// The links a stored document holds, as `(field, ID)`: the field is the link's schema
/// position (`RelationRef::field`), so a list keeps its links whatever their order and
/// same-named fields of different block types stay apart.
pub(crate) type Held = HashSet<(String, Uuid)>;

/// The links `next` holds in fields the caller can neither read, create nor update
/// (`Access::blind_to`). A write that writes a whole stored copy (a restore, a publish)
/// keeps them as they are, as an update keeps what it can't see: judging them would answer
/// by what a hidden field holds, and the caller can't have put them there. A field they
/// write but can't read is judged in full, since a link in it may be theirs.
pub(crate) fn unseen_fields(access: &Access, c: &Collection, next: &Prepared) -> Held {
    (next.relations.iter())
        .filter(|r| access.blind_to(c, &r.at, Some(&next.data)))
        .map(|r| (r.field.clone(), r.id))
        .collect()
}

/// The links `data` of `c` holds (see `Held`).
pub(crate) fn link_ids(c: &Collection, data: &Map<String, Value>) -> Held {
    relations(c.schema.data(), data)
        .into_iter()
        .map(|r| (r.field, r.id))
        .collect()
}

/// Documents with these IDs, from any collection, as this request reads what it links to
/// (see `Access::linked`).
pub(crate) async fn readable_docs(
    state: &AppState,
    access: &Access,
    ids: &[Uuid],
) -> Result<Vec<(Uuid, Document)>, ApiError> {
    Ok(get_many_readable(&state.pool, ids, access.linked()).await?)
}

/// The most documents one write may name by slug.
const MAX_SLUGS: usize = 1000;

/// Turns the rich text `input` sends as Markdown (`{"format": "markdown", …}`) into its
/// JSON form. Runs before field rules see `input`, since a directive's block can hold
/// fields they guard. Each document the Markdown names by slug (`doc:posts/intro`, `::ref`)
/// is found among those the caller may read and linked by ID; one they can't read is
/// refused exactly as one that isn't there. `existing` is the stored document, if any.
/// Returns what the caller can't read of the stored texts the Markdown replaces, for the
/// write to keep: always one query when it replaces any, whatever they hold.
pub(crate) async fn from_markdown(
    mut conn: Option<&mut PgConnection>,
    state: &AppState,
    access: &Access,
    c: &Collection,
    input: &mut Value,
    existing: Option<&Map<String, Value>>,
) -> Result<Unseen, ApiError> {
    let fields = c.schema.data();
    let hide = |e: Vec<FieldError>, input: &Value| {
        let doc = merged(fields, input, existing);
        access.hide(c, ApiError::Validation(e), Some(&doc))
    };
    // Most writes send no Markdown, and needn't pay for a copy of the document.
    if !has_markdown(fields, input) {
        return Ok(Unseen::default());
    }
    let doc = merged(fields, input, existing);
    let visible = |path: &str| access.shows_error(c, path, Some(&doc));
    let paths = markdown_inputs(fields, input, &visible).map_err(|e| hide(e, input))?;
    let text_at = |path: &str| format!("/{}", path.replace('.', "/"));
    let get = |link: &Map<String, Value>, k: &str| {
        link.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    // Each slug is a lookup of its own, so a write may name only so many.
    let mut named: HashMap<String, HashSet<String>> = HashMap::new();
    let mut count = 0;
    for (path, kind) in &paths {
        if let Some(text) = input.pointer_mut(&text_at(path)) {
            richtext::slug_refs_mut(text, kind, &mut |_, link| {
                let to = get(link, "relationTo");
                count += usize::from(named.entry(to).or_default().insert(get(link, "slug")));
            });
        }
        if count > MAX_SLUGS {
            let message = format!("names more than {MAX_SLUGS} documents by slug");
            return Err(hide(
                vec![FieldError {
                    path: path.clone(),
                    message,
                }],
                input,
            ));
        }
    }
    let mut found: HashMap<(String, String), HashSet<Uuid>> = HashMap::new();
    for (to, slugs) in named {
        let slugs = slugs.into_iter().collect();
        for (slug, ids) in by_slug(conn.as_deref_mut(), state, access, &to, slugs).await? {
            found.insert((to.clone(), slug), ids);
        }
    }
    let mut errors = Vec::new();
    for (path, kind) in &paths {
        if let Some(text) = input.pointer_mut(&text_at(path)) {
            richtext::slug_refs_mut(text, kind, &mut |at, link| {
                let (to, slug) = (get(link, "relationTo"), get(link, "slug"));
                let line = link.get("line").and_then(Value::as_u64).unwrap_or(1);
                match found
                    .get(&(to.clone(), slug.clone()))
                    .map(|ids| (ids.len(), ids.iter().next()))
                {
                    // Drafts may share a slug: which one is meant is the writer's to say.
                    Some((2.., _)) => errors.push(FieldError {
                        path: format!("{path}.{at}"),
                        message: format!(
                            "line {line}: `{}` matches more than one document; link it by id",
                            clipped(&slug)
                        ),
                    }),
                    Some((_, Some(id))) => {
                        link.remove("slug");
                        link.remove("line");
                        link.insert("value".into(), id.to_string().into());
                    }
                    _ => errors.push(FieldError {
                        path: format!("{path}.{at}"),
                        message: format!(
                            "line {line}: no `{to}` document you can read has the slug `{}`",
                            clipped(&slug)
                        ),
                    }),
                }
            });
        }
    }
    if !errors.is_empty() {
        return Err(hide(errors, input));
    }
    let (Some(stored), Value::Object(sent)) = (existing, &*input) else {
        return Ok(Unseen::default());
    };
    if paths.is_empty() {
        return Ok(Unseen::default());
    }
    // Which of a list row's fields the caller reads, as asked while matching rows, kept for
    // the matches made again later: one not asked counts as unread. Worked out in a block of
    // its own, so nothing that isn't `Send` is held across the lookup below.
    let (within, shown) = {
        let shown = std::cell::RefCell::new(HashMap::new());
        let ask = |path: &str| {
            *shown
                .borrow_mut()
                .entry(path.to_owned())
                .or_insert_with(|| visible(path))
        };
        let at: Vec<&str> = paths.iter().map(|(path, _)| path.as_str()).collect();
        let within: HashSet<String> = stored_paths(fields, &at, sent, stored, &ask)
            .into_iter()
            .flatten()
            .collect();
        (within, shown.into_inner())
    };
    // A link is inside a replaced text when one of its path's prefixes is that text.
    let inside = |path: &str| {
        path.match_indices('.')
            .any(|(i, _)| within.contains(&path[..i]))
    };
    let mut ids: Vec<Uuid> = relations(fields, stored)
        .into_iter()
        .filter(|r| inside(&r.path))
        .map(|r| r.id)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    Ok(Unseen {
        texts: paths,
        sent: sent.clone(),
        shown,
        targets: targets(conn, state, access, &ids).await?,
    })
}

/// `s` cut to 100 characters and `…`, so an error never echoes a whole long input (W1-R44).
fn clipped(s: &str) -> String {
    match s.char_indices().nth(100) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_owned(),
    }
}

/// The IDs of the documents of collection `to` the caller may read whose slug is one of
/// `slugs`, by slug: two where drafts share it, since no more are looked for. None when
/// they can't read the collection or its slug field.
pub(crate) async fn by_slug(
    conn: Option<&mut PgConnection>,
    state: &AppState,
    access: &Access,
    to: &str,
    slugs: Vec<String>,
) -> Result<HashMap<String, HashSet<Uuid>>, ApiError> {
    let out = HashMap::new();
    let Some(c) = state
        .schemas
        .get(to)
        .filter(|c| c.schema.kind == CollectionKind::Collection)
    else {
        return Ok(out);
    };
    let Some(field) = c.schema.slug_field().filter(|f| access.reads(&c, &f.name)) else {
        return Ok(out);
    };
    // As links are read: a draft the caller may read, else what's published.
    let Some(read) = access.linked_of(&c) else {
        return Ok(out);
    };
    // Two per slug at most: a second match already makes the link ambiguous.
    Ok(match conn {
        Some(conn) => query::by_slug(conn, c.id, &field.name, &slugs, &read).await?,
        None => query::by_slug(&state.pool, c.id, &field.name, &slugs, &read).await?,
    })
}

/// Links a write adds, as `(document, collection)`, that `check_links` has seen readable.
pub(crate) type Vouched = HashSet<(Uuid, Uuid)>;

/// Refuses the links in `next` that `before` didn't hold in the same field and that the
/// caller can't read, exactly as a link to no document is refused, so a write can't tell a
/// hidden document from a missing one. Links already in their field stay as they are; one
/// the caller can't read can't move to another field, as it can't be added. A draft (a request
/// working on drafts) may link to a draft the caller may read as well as to what's
/// published; anything else links only to what's published.
pub(crate) async fn check_links(
    conn: Option<&mut PgConnection>,
    state: &AppState,
    access: &Access,
    c: &Collection,
    next: &Prepared,
    before: &Held,
) -> Result<Vouched, ApiError> {
    let mut ids: Vec<Uuid> = next
        .relations
        .iter()
        .filter(|r| !before.contains(&(r.field.clone(), r.id)))
        .map(|r| r.id)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(Vouched::new());
    }
    // Any existing user may be linked (an author, an assignee): users aren't governed by
    // rules until front-end accounts land, so only their existence is checked. Profiles
    // read like content, so `readable()` already holds users for most callers; this keeps
    // it true for an API key whose scopes don't cover reading users, which may still link
    // any existing user it holds the ID of.
    let mut linkable = access.linked().clone();
    if let Some(users) = state.schemas.get(tachyon_db::auth::USERS) {
        linkable.insert(users.id, Readable::published(None));
    }
    let found = match conn {
        Some(conn) => query::get_many_matching(conn, &ids, &linkable, None).await?,
        None => get_many_readable(&state.pool, &ids, &linkable).await?,
    };
    let vouched = found
        .into_iter()
        .map(|(collection_id, doc)| (doc.id, collection_id))
        .collect();
    vouched_links(access, c, next, before, &vouched)?;
    Ok(vouched)
}

/// Which top-level fields a write sends, for `filtered_links`.
#[derive(Clone, Copy)]
pub(crate) enum Sent<'a> {
    /// Every field: a create, a restore or a publish writes the whole copy.
    All,
    /// The keys of a patch's body.
    Keys(&'a Value),
}

impl Sent<'_> {
    fn has(self, path: &str) -> bool {
        match self {
            Sent::All => true,
            Sent::Keys(body) => {
                let top = path.split('.').next().unwrap_or(path);
                body.get(top).is_some()
            }
        }
    }
}

/// Refuses each link that `data`, as written in `conn`'s transaction, holds in a field
/// the write sends whose `filterOptions` the linked document doesn't match, in the
/// copy `read` reads it in. Every link in a sent field is checked, the stored ones too,
/// except those the caller can't read, and those in `kept` (links already there) in a
/// field the caller can neither read, create nor update (`Access::blind_to`): checking them would
/// say something about a document, or a field, the caller can't see. A link in a field they
/// write but can't read is checked, kept or not, so the answer is the same whether a link
/// they send is the one stored. A user is the exception: any existing one may be linked, so a
/// link to one is checked against the published profile whoever writes. `vouched_links` has already refused every such link that the
/// locked document didn't hold in the same field, so those left stay where they were. The error is a missing link's, so nothing leaks.
///
/// The linked documents are locked `FOR SHARE` first, in ID order, so a replace that
/// would change what's matched (a new file's `mimeType`) waits for this write to finish,
/// or this write sees it. Two writes that lock each other's documents can deadlock;
/// Postgres breaks it and the loser gets a 409 (T8-5). `filterOptions` is the schema's
/// condition, so it may test fields the caller can't read, as a join's `where` does.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn filtered_links(
    conn: &mut PgConnection,
    state: &AppState,
    access: &Access,
    c: &Collection,
    data: &Map<String, Value>,
    sent: Sent<'_>,
    kept: &Held,
    read: &HashMap<Uuid, Readable>,
) -> Result<(), ApiError> {
    filtered_links_with(conn, state, access, c, data, sent, kept, read, true).await
}

/// `filtered_links`, locking only when `lock`. A read, which writes nothing, passes false:
/// outside a transaction the lock holds nothing, and would only wait on, and deadlock with,
/// writers, lock rows the caller can't read, and write each row's `xmax`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn filtered_links_with(
    conn: &mut PgConnection,
    state: &AppState,
    access: &Access,
    c: &Collection,
    data: &Map<String, Value>,
    sent: Sent<'_>,
    kept: &Held,
    read: &HashMap<Uuid, Readable>,
    lock: bool,
) -> Result<(), ApiError> {
    struct Group {
        filter: Map<String, Value>,
        collection: Uuid,
        links: Vec<(String, Uuid)>,
    }
    let missing = |at: String| FieldError {
        path: at,
        message: MISSING_LINK.into(),
    };
    let visible = |path: &str| access.shows_error(c, path, Some(data));
    let (mut groups, mut errors) = (Vec::<Group>::new(), Errors::new(&visible));
    for r in relations(c.schema.data(), data) {
        let Some(filter) = r.filter_options else {
            continue;
        };
        let unseen = || access.blind_to(c, &r.at, Some(data));
        if !sent.has(&r.path) || (kept.contains(&(r.field.clone(), r.id)) && unseen()) {
            continue;
        }
        let Some(target) = state.schemas.get(&r.relation_to) else {
            errors.push(missing(r.at));
            continue;
        };
        // One group per field filter and target collection, a handful per schema.
        match groups
            .iter_mut()
            .find(|g| g.collection == target.id && g.filter == filter)
        {
            Some(g) => g.links.push((r.at, r.id)),
            None => groups.push(Group {
                filter,
                collection: target.id,
                links: vec![(r.at, r.id)],
            }),
        }
    }
    let mut ids: Vec<Uuid> = groups
        .iter()
        .flat_map(|g| g.links.iter().map(|(_, id)| *id))
        .collect();
    ids.sort_unstable();
    ids.dedup();
    if lock && !ids.is_empty() {
        query::lock_shared(conn, &ids).await?;
    }
    // Any existing user may be linked, as `check_links` explains, so a link to one is
    // checked even for a caller who can't read users, as publishing checks it.
    let users = state.schemas.get(tachyon_db::auth::USERS).map(|u| u.id);
    let any_user = Readable::published(None);
    for g in groups {
        // None of it readable: stored links stay unchecked, new ones were refused already.
        let Some(r) = read
            .get(&g.collection)
            .or_else(|| (users == Some(g.collection)).then_some(&any_user))
        else {
            continue;
        };
        let one = HashMap::from([(g.collection, r.clone())]);
        let ids: Vec<Uuid> = g.links.iter().map(|(_, id)| *id).collect();
        let found = |docs: Vec<(Uuid, Document)>| -> HashSet<Uuid> {
            docs.into_iter().map(|(_, d)| d.id).collect()
        };
        let readable = found(query::get_many_matching(&mut *conn, &ids, &one, None).await?);
        let field = g.links.first().map_or("", |(at, _)| at.as_str());
        let filter = state
            .schemas
            .get_by_id(g.collection)
            .and_then(|t| link_filter(state, access, c, field, &t, &g.filter));
        let matched = match filter {
            Some(f) => found(query::get_many_matching(&mut *conn, &ids, &one, Some(&f)).await?),
            None => HashSet::new(),
        };
        errors.extend(
            g.links
                .into_iter()
                .filter(|(_, id)| readable.contains(id) && !matched.contains(id))
                .map(|(at, _)| missing(at)),
        );
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ApiError::Validation(errors.finish()))
    }
}

/// The filter a document of `target` must match to be linked from `c`'s `field` (named
/// for the log), whose `filterOptions` is `filter`: parsed against every field of `target`,
/// whether the caller reads it or not, and guarded as any filter through links is. `None`
/// when it matches nothing: one that no longer parses, or tests `_status` where there are
/// no drafts. A save's check and `?linkedFrom=` both use it, so they can't disagree.
pub(crate) fn link_filter(
    state: &AppState,
    access: &Access,
    c: &Collection,
    field: &str,
    target: &Collection,
    filter: &Map<String, Value>,
) -> Option<Filter> {
    let lookup = |slug: &str| state.schemas.lookup(slug);
    let f = parse_filter_with(
        target.schema.data(),
        &Value::Object(filter.clone()),
        &lookup,
    )
    .ok()?;
    if let Err(e) = check_status(&f, &target.schema) {
        tracing::warn!(
            "{}.{field}'s filterOptions matches nothing: {e}",
            c.schema.slug
        );
        return None;
    }
    Some(access.guard(f))
}

/// What `GET /api/{target}?linkedFrom={source}.{field}` ANDs into the list: the
/// `filterOptions` of `source`'s relationship or upload field at the data path `field`
/// (`rows.author`, `layout.gallery.file`), as `link_filter` resolves it for a save. `None`
/// when the field has none. Where it matches nothing, the list is empty, as every link
/// would be refused.
///
/// Only for a caller who could save a link there: one who may create or update in `source`
/// (update a global), and whose field rules let them write the field and everything holding
/// it. The field must also be in the schema they're shown, linking to `target`. Anything
/// else is a 400 that says the same whether the collection or field doesn't exist or is
/// kept from them. On either miss the schemas are caught up first (`Schemas::catch_up`),
/// whichever it is, so a field another server just added is found, and a hidden one takes
/// as long as a missing one.
pub(crate) async fn linked_from(
    state: &AppState,
    access: &Access,
    target: &Collection,
    linked_from: &str,
) -> Result<Option<Filter>, ApiError> {
    let (slug, path) = linked_from.split_once('.').ok_or_else(|| {
        ApiError::BadRequest(
            "`linkedFrom` must be `collection.field`, such as `posts.author`".into(),
        )
    })?;
    if let Ok(found) = resolve_linked_from(state, access, target, slug, path) {
        return Ok(found);
    }
    state.schemas.catch_up(&state.pool).await?;
    // The target as caught up too, so a filter naming a field it just gained parses.
    let target = state.schemas.get_by_id(target.id);
    let target = target.as_deref().ok_or(ApiError::NotFound)?;
    resolve_linked_from(state, access, target, slug, path).map_err(ApiError::BadRequest)
}

/// `linked_from` against the schemas held now: the 400's message when it misses.
fn resolve_linked_from(
    state: &AppState,
    access: &Access,
    target: &Collection,
    slug: &str,
    path: &str,
) -> Result<Option<Filter>, String> {
    let caller = access.caller();
    let source = state
        .schemas
        .get(slug)
        .filter(|s| {
            matches!(
                s.schema.kind,
                CollectionKind::Collection | CollectionKind::Global
            )
        })
        .filter(|s| access.permits_any(Action::Read, s))
        .ok_or_else(|| format!("`linkedFrom`: there's no collection or global `{slug}`"))?;
    // What a save of the link would be: a create or an update, or a global's update.
    let actions: &[Action] = match source.schema.kind {
        CollectionKind::Global => &[Action::UpdateGlobal],
        _ => &[Action::Create, Action::Update],
    };
    let writes = |a: Action| match slug {
        // Profiles are written through the users routes, which decide for themselves.
        tachyon_db::auth::USERS => access.writes_users(a),
        _ => access.scope(a, slug).is_ok() && access.permits_any(a, &source),
    };
    if !actions.iter().any(|a| writes(*a)) {
        return Err(format!(
            "`linkedFrom`: there's no collection or global `{slug}`"
        ));
    }
    let to = &target.schema.slug;
    let links_here =
        |f: &tachyon_core::Field| f.kind.link().is_some_and(|l| l.relation_to.allows(to));
    let lookup = |s: &str| access.lookup(s);
    let shown = tachyon_core::access::shown_schema(&source.schema, &caller, &lookup);
    let shown_here = shown
        .link_field(path)
        .is_some_and(|chain| chain.last().is_some_and(|f| links_here(f)));
    let field = source
        .schema
        .link_field(path)
        .filter(|chain| {
            actions.iter().any(|a| {
                // An update replaces a list whole, so it takes every field in the
                // outermost one, as the save's `unwritable` counts them.
                let whole = match a {
                    Action::Create => true,
                    _ => chain
                        .iter()
                        .find(|f| tachyon_core::access::replaced_whole(f))
                        .is_none_or(|list| tachyon_core::access::replaceable(list, &caller)),
                };
                writes(*a)
                    && whole
                    && chain
                        .iter()
                        .all(|f| tachyon_core::access::field_allows(f, *a, &caller))
            })
        })
        .and_then(|chain| chain.last().copied())
        .filter(|f| shown_here && links_here(f))
        .ok_or_else(|| {
            format!(
                "`linkedFrom`: `{slug}` has no relationship or upload field `{path}` that links to `{to}`"
            )
        })?;
    let Some(filter) = field.kind.link().and_then(|l| l.filter_options) else {
        return Ok(None);
    };
    Ok(Some(
        link_filter(state, access, &source, path, target, filter)
            .unwrap_or_else(|| Filter::Any(Vec::new())),
    ))
}

/// Refuses every link in `next`, about to be published in `conn`'s transaction, to a
/// document with no published copy the caller may read: a draft may link to drafts,
/// what's published may not. A hidden target and a missing one get the same error. A link
/// the caller can't read at all stays, as `unseen_links` says. Then `filtered_links`,
/// every field sent.
///
/// The exception is a link in a field the caller can neither read nor write
/// (`unseen_fields`): it stays whatever its target, unjudged by `filterOptions` too, since
/// refusing it would tell them what the field holds, and they can't have put it there. A
/// published copy may then hold a draft's ID there. Only those the field's rule lets read
/// it see the bare ID, as when a target is unpublished after the link went live; populate
/// still serves each reader only what they may read.
///
/// Whether a target is readable isn't held by a lock. A target trashed meanwhile can't
/// slip through: `sync_relations` re-checks every target under `FOR KEY SHARE`, which
/// blocks a delete. A target unpublished, or hidden by a rule change, meanwhile leaves what
/// unpublishing it a moment later would anyway, which is allowed: published copies keep
/// their links to it, shown as bare IDs. What `filterOptions` tests is held, `FOR SHARE`,
/// by `filtered_links`, since a target's contents matter there and not only its existence.
pub(crate) async fn published_links(
    conn: &mut PgConnection,
    state: &AppState,
    access: &Access,
    c: &Collection,
    next: &Prepared,
) -> Result<(), ApiError> {
    let mut ids: Vec<Uuid> = next.relations.iter().map(|r| r.id).collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(());
    }
    // Any existing user may be linked, as `check_links` explains.
    let mut linkable = access.publishable();
    if let Some(users) = state.schemas.get(tachyon_db::auth::USERS) {
        linkable.insert(users.id, Readable::published(None));
    }
    let vouched = query::get_many_matching(&mut *conn, &ids, &linkable, None)
        .await?
        .into_iter()
        .map(|(collection_id, doc)| (doc.id, collection_id))
        .collect();
    // A link in a field the publisher can't see stays as it is, whatever its target: refusing
    // it would tell them what the field holds.
    let unseen = unseen_fields(access, c, next);
    let mut kept = unseen_links(conn, state, access, next, &vouched).await?;
    kept.extend(unseen.iter().cloned());
    vouched_links(access, c, next, &kept, &vouched)?;
    filtered_links(
        conn,
        state,
        access,
        c,
        &next.data,
        Sent::All,
        &unseen,
        &linkable,
    )
    .await
}

/// The links in `next`, a stored draft about to be published, that `vouched` left out,
/// that the caller can't read even as a draft, and whose target is live: kept, as a save
/// keeps what's already in a document. `check_links` refuses such a link to whoever adds
/// it, so the caller didn't, and refusing it would tell them it's there. One they can read
/// is checked as ever. One to a document with no published copy is refused as a missing
/// link, as a save refuses one to a document that's gone: what's live links only to what's
/// live, whoever publishes. Nor are kept links judged by `filterOptions`, as on a save.
///
/// That refusal tells the publisher one thing about a document they can't read: whether
/// it's live. It's accepted where they read the field. Keeping such a link whatever its
/// target would put links to unpublished drafts in published copies, showing everyone who
/// reads the field their IDs, and with a UUIDv7 the time each was made. The publisher
/// already sees the ID in their own read of the draft, and can't test IDs of their
/// choosing, since a link they add is checked in full. In a field they can neither read
/// nor write, the refusal would tell them what the field holds instead, so
/// `published_links` keeps the link whatever its target, and this isn't asked.
/// For a scheduled publish, "already there" is "in the draft when it was scheduled": the
/// job publishes that snapshot.
async fn unseen_links(
    conn: &mut PgConnection,
    state: &AppState,
    access: &Access,
    next: &Prepared,
    vouched: &Vouched,
) -> Result<Held, ApiError> {
    let mut ids: Vec<Uuid> = next
        .relations
        .iter()
        .filter(|r| !vouched.contains(&(r.id, r.collection_id)))
        .map(|r| r.id)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(Held::new());
    }
    let mut read = access.linked_as_draft();
    if let Some(users) = state.schemas.get(tachyon_db::auth::USERS) {
        read.insert(users.id, Readable::published(None));
    }
    let seen: HashSet<Uuid> = query::get_many_matching(&mut *conn, &ids, &read, None)
        .await?
        .into_iter()
        .map(|(_, doc)| doc.id)
        .collect();
    ids.retain(|id| !seen.contains(id));
    if ids.is_empty() {
        return Ok(Held::new());
    }
    let anyone: HashMap<Uuid, Readable> = state
        .schemas
        .all()
        .iter()
        .map(|c| (c.id, Readable::published(None)))
        .collect();
    let live: HashSet<(Uuid, Uuid)> = query::get_many_matching(&mut *conn, &ids, &anyone, None)
        .await?
        .into_iter()
        .map(|(collection_id, doc)| (doc.id, collection_id))
        .collect();
    Ok(next
        .relations
        .iter()
        .filter(|r| ids.binary_search(&r.id).is_ok() && live.contains(&(r.id, r.collection_id)))
        .map(|r| (r.field.clone(), r.id))
        .collect())
}

/// `check_links`' answer applied to the document as locked for the write: a link added
/// since the check (relative to `before`, the locked document's `link_ids`) that it didn't
/// vouch for is refused the same way. One in a field the caller can't read is told only as
/// `validate::Errors` tells it, and doesn't count toward the cap.
pub(crate) fn vouched_links(
    access: &Access,
    c: &Collection,
    next: &Prepared,
    before: &Held,
    vouched: &Vouched,
) -> Result<(), ApiError> {
    let visible = |path: &str| access.shows_error(c, path, Some(&next.data));
    let mut missing = Errors::new(&visible);
    missing.extend(
        next.relations
            .iter()
            .filter(|r| {
                !before.contains(&(r.field.clone(), r.id))
                    && !vouched.contains(&(r.id, r.collection_id))
            })
            .map(|r| FieldError {
                path: r.at.clone(),
                message: MISSING_LINK.into(),
            }),
    );
    if missing.is_empty() {
        Ok(())
    } else {
        Err(ApiError::Validation(missing.finish()))
    }
}

pub(crate) fn to_value(doc: &Document) -> Result<Value, ApiError> {
    serde_json::to_value(doc).map_err(|e| ApiError::Internal(e.to_string()))
}

/// Fills each document's virtual fields (those `select` keeps) with one query for all of them.
/// A linked document the caller can't read gives no value. Each value copied in is charged
/// to `budget` first.
pub(crate) async fn fill_virtuals(
    state: &AppState,
    access: &Access,
    items: &mut [(Value, Arc<Collection>)],
    select: Option<&Select>,
    budget: &Budget,
) -> Result<(), ApiError> {
    let selects = vec![select; items.len()];
    fill_virtuals_each(state, access, items, &selects, budget).await
}

/// `fill_virtuals` where each document has its own `select`, still in one query.
pub(crate) async fn fill_virtuals_each(
    state: &AppState,
    access: &Access,
    items: &mut [(Value, Arc<Collection>)],
    selects: &[Option<&Select>],
    budget: &Budget,
) -> Result<(), ApiError> {
    crate::files::fill_urls(state, access, items).await?;
    let wanted: Vec<Vec<VirtualField>> = items
        .iter()
        .zip(selects)
        .map(|((_, c), select)| {
            c.schema
                .virtual_fields()
                .into_iter()
                .filter(|v| select.is_none_or(|s| s.keeps(&v.path)) && access.reads(c, &v.path))
                .collect()
        })
        .collect();
    let mut ids: Vec<Uuid> = items
        .iter()
        .zip(&wanted)
        .filter_map(|((v, _), wanted)| Some((v.as_object()?, wanted)))
        .flat_map(|(doc, wanted)| wanted.iter().flat_map(|v| virtuals::linked_ids(v, doc)))
        .collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(());
    }
    // Each linked document as the caller may read it, so a hidden field gives no value.
    let mut found = Vec::new();
    for (collection_id, doc) in readable_docs(state, access, &ids).await? {
        if let Some(c) = state.schemas.get_by_id(collection_id) {
            let mut value = to_value(&doc)?;
            access.strip(&c, &mut value);
            found.push((value, c));
        }
    }
    // A virtual may read a linked file's `url`, worked out like any read's.
    crate::files::fill_urls(state, access, &mut found).await?;
    let linked: HashMap<Uuid, Value> = found
        .into_iter()
        .filter_map(|(value, _)| Some((value.get("id")?.as_str()?.parse().ok()?, value)))
        .collect();
    for ((value, _), wanted) in items.iter_mut().zip(&wanted) {
        if let Some(doc) = value.as_object_mut() {
            for v in wanted {
                // A hasMany link copies the value once per reference: 1,000 references to a
                // 1 MB field would be 1 GB, so each copy is charged before any is made.
                let values = virtuals::read(v, doc, |id| linked.get(&id));
                for value in &values {
                    budget.charge(json_size(value))?;
                }
                let values = values.into_iter().cloned().collect();
                virtuals::fill(v, doc, values);
            }
        }
    }
    Ok(())
}

/// `populate[collection]` choices: how documents of each collection look when populated.
pub(crate) type Shapes = HashMap<String, Select>;

/// How a populated document of `c` is cut down: `populate[its collection]`, or else its
/// collection's `defaultPopulate`, or not at all.
// NOTE: defaultPopulate is parsed per populated document; cache the parsed Select on the
// collection if it shows up in a profile.
pub(crate) fn child_shape(c: &Collection, shapes: &Shapes) -> Option<Select> {
    if let Some(select) = shapes.get(&c.schema.slug) {
        return Some(select.clone());
    }
    let dp = c.schema.default_populate.as_ref()?;
    // Checked when the schema was saved, so this only fails on a hand-edited row.
    parse_select(
        c.schema.data(),
        c.schema.drafts(),
        &Value::Object(dp.clone()),
        "defaultPopulate",
    )
    .ok()
}

/// A link to a document the caller can't read stays an ID. Rich text in every document,
/// populated ones included, comes back as `format` asks. What it copies in is charged to
/// `budget`.
pub(crate) fn populate<'a>(
    state: &'a AppState,
    access: &'a Access,
    docs: Vec<(Value, Arc<Collection>)>,
    depth: u8,
    shapes: &'a Shapes,
    format: Format,
    budget: &'a Budget,
) -> Populated<'a> {
    let items = docs.into_iter().map(|(v, c)| (v, c, depth)).collect();
    populate_each(state, access, items, shapes, format, budget)
}

/// The most JSON, in bytes, one answer may copy in from other documents: populated links,
/// joined documents, virtual values and what rich text shows of what it links to. Each
/// link takes its own copy of what it points at, so 1,000 links to a 200 KB document would
/// be 200 MB, and the copying is synchronous: the time limit can't stop it.
const MAX_POPULATED: usize = 32 * 1024 * 1024;

/// The 400 for an answer over `MAX_POPULATED`.
pub(crate) const TOO_BIG: &str = "the answer would be over 32 MiB with its links, joins and \
     virtual fields filled in; ask for a lower `depth`, fewer fields with `select` or \
     `populate`, or `joins=false`";

/// What one answer has left to copy in, of `MAX_POPULATED`. Made once per request and
/// handed to everything that copies into its answer, so no path gets a budget of its own.
pub(crate) struct Budget {
    left: AtomicUsize,
    /// Set by a refused `charge`, for copies made where an error can't be returned.
    refused: AtomicBool,
}

impl Budget {
    pub(crate) fn new() -> Self {
        Budget {
            left: AtomicUsize::new(MAX_POPULATED),
            refused: AtomicBool::new(false),
        }
    }

    /// Takes `bytes` before they're copied in, or refuses with the 400, taking nothing.
    pub(crate) fn charge(&self, bytes: usize) -> Result<(), ApiError> {
        // A compare-and-swap loop: `try_update` is too new to rely on with no `rust-version`
        // pinned, and `fetch_update`, its old name, is deprecated on the newest.
        let mut left = self.left.load(Ordering::Relaxed);
        while let Some(rest) = left.checked_sub(bytes) {
            match self
                .left
                .compare_exchange_weak(left, rest, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => return Ok(()),
                Err(now) => left = now,
            }
        }
        self.refused.store(true, Ordering::Relaxed);
        Err(ApiError::BadRequest(TOO_BIG.into()))
    }

    /// The 400 if any `charge` was refused.
    fn check(&self) -> Result<(), ApiError> {
        match self.refused.load(Ordering::Relaxed) {
            true => Err(ApiError::BadRequest(TOO_BIG.into())),
            false => Ok(()),
        }
    }
}

/// `answer(depth)` built with a budget of its own, or when that's over `MAX_POPULATED`,
/// `answer(0)`, then `saved`: a write is saved already, so its answer shrinks rather than
/// refuse.
pub(crate) async fn or_smaller<F: Future<Output = Result<Value, ApiError>>>(
    answer: impl Fn(u8) -> F,
    depth: u8,
    saved: impl Future<Output = Result<Value, ApiError>>,
) -> Result<Value, ApiError> {
    let depths: &[u8] = if depth > 0 { &[depth, 0] } else { &[0] };
    for &depth in depths {
        match answer(depth).await {
            Err(ApiError::BadRequest(d)) if d == TOO_BIG => continue,
            done => return done,
        }
    }
    saved.await
}

/// `value`'s size as JSON, without building the JSON.
pub(crate) fn json_size(value: &Value) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    // Writing a `Value` to a writer that never fails can't fail.
    let _ = serde_json::to_writer(&mut count, value);
    count.0
}

/// Renders the rich text in `items` as `format` asks, in place. What it links to is read
/// as the caller may read it, whatever the depth, in one query for all of `items`: a link
/// to a document they can't read, or whose collection has no `url`, is its text alone, and
/// an upload node holding a file they can't read is left out.
// NOTE: a second query per level beside populate's own, and it also reads the targets
// of relationship fields inside block nodes, which render as IDs. Fold it into populate's
// query if rendered reads show up in a profile.
async fn render(
    state: &AppState,
    access: &Access,
    items: &mut [(Value, Arc<Collection>, u8)],
    format: Format,
    budget: &Budget,
) -> Result<(), ApiError> {
    let to_string: fn(&Value, &FieldKind, &RenderCtx) -> String = match format {
        Format::Json => return Ok(()),
        Format::Html => |text, _, ctx| richtext::to_html(text, ctx),
        Format::Markdown => richtext::to_markdown,
        Format::Text => |text, _, ctx| richtext::to_text(text, ctx),
    };
    // The links inside each rich text field, block nodes' fields included.
    let mut ids = Vec::new();
    for (v, c, _) in items.iter_mut() {
        let Some(doc) = v.as_object_mut() else {
            continue;
        };
        let mut texts = Vec::new();
        rich_texts_mut(c.schema.data(), doc, &mut |path, _, _| {
            texts.push(format!("{path}."))
        });
        ids.extend(
            relations(c.schema.data(), doc)
                .into_iter()
                .filter(|r| texts.iter().any(|t| r.path.starts_with(t)))
                .map(|r| r.id),
        );
    }
    ids.sort_unstable();
    ids.dedup();
    let targets = match ids.is_empty() {
        true => Targets::new(),
        false => targets(None, state, access, &ids).await?,
    };
    with_ctx(&targets, Some((budget, format)), |ctx, _| {
        // Past a refusal the answer is a 400, so nothing more is rendered.
        for (v, c, _) in items.iter_mut().take_while(|_| budget.check().is_ok()) {
            if let Some(doc) = v.as_object_mut() {
                rich_texts_mut(c.schema.data(), doc, &mut |_, kind, text| {
                    if budget.check().is_ok() {
                        *text = Value::String(to_string(text, kind, ctx));
                    }
                });
            }
        }
    });
    budget.check()
}

/// What rich text links to, as the caller reads it: each document they read, by ID, with
/// its collection, its hidden fields gone and its file's URLs filled.
type Targets = HashMap<Uuid, (Arc<Collection>, Map<String, Value>)>;

/// The `Targets` among `ids`, in one query through `conn` (the pool when `None`), whatever
/// `ids` holds.
async fn targets(
    mut conn: Option<&mut PgConnection>,
    state: &AppState,
    access: &Access,
    ids: &[Uuid],
) -> Result<Targets, ApiError> {
    let (mut found, mut found_ids) = (Vec::new(), Vec::new());
    let read = access.linked();
    let docs = match conn.as_deref_mut() {
        Some(conn) => query::get_many_matching(conn, ids, read, None).await?,
        None => query::get_many_matching(&state.pool, ids, read, None).await?,
    };
    for (collection_id, doc) in docs {
        let Some(c) = state.schemas.get_by_id(collection_id) else {
            continue;
        };
        let mut value = to_value(&doc)?;
        access.strip(&c, &mut value);
        found.push((value, c));
        found_ids.push(doc.id);
    }
    // An upload node shows its file's URLs, worked out as any read's are.
    match conn {
        Some(conn) => crate::files::fill_urls_in(conn, state, access, &mut found).await?,
        None => crate::files::fill_urls(state, access, &mut found).await?,
    }
    Ok(found_ids
        .into_iter()
        .zip(found)
        .filter_map(|(id, (value, c))| match value {
            Value::Object(fields) => Some((id, (c, fields))),
            _ => None,
        })
        .collect())
}

/// Calls `f` with how rich text shows what it links to, from `targets`, and whether the
/// caller reads a link's target: a document they read, in the collection the link names.
/// Each node repeats its target's text, so with a budget, each is charged what `format`
/// writes of it before it's copied. Once one is refused, every later node shows nothing
/// and copies nothing, and `budget.check()` gives the 400.
fn with_ctx<R>(
    targets: &Targets,
    budget: Option<(&Budget, Format)>,
    f: impl FnOnce(&RenderCtx, Reads) -> R,
) -> R {
    let target = |to: &str, value: &Value| {
        let (c, doc) = targets.get(&Uuid::try_parse(value.as_str()?).ok()?)?;
        (c.schema.slug == to).then_some((c, doc))
    };
    // A target, unless the budget has refused already.
    let open = |to: &str, value: &Value| {
        let refused = budget.is_some_and(|(b, _)| b.refused.load(Ordering::Relaxed));
        target(to, value).filter(|_| !refused)
    };
    let fits = |bytes: usize| budget.is_none_or(|(b, _)| b.charge(bytes).is_ok());
    let written = |s: &str| match budget {
        Some((_, Format::Html)) => richtext::html_len(s),
        Some((_, Format::Markdown)) => richtext::markdown_len(s),
        _ => s.len(),
    };
    let shown = |s: Option<&str>| s.filter(|s| fits(written(s))).map(str::to_owned);
    // Built, not copied, so it's measured once built: one URL past the budget at most.
    let link_url = |to: &str, v: &Value| {
        let url = open(to, v).and_then(|(c, d)| c.schema.link_url(d))?;
        fits(written(&url)).then_some(url)
    };
    let title = |to: &str, v: &Value| shown(open(to, v).and_then(|(c, d)| c.schema.title_of(d)));
    // Only Markdown writes a slug, in a relationship node or a document link.
    let slug = |to: &str, v: &Value| {
        let s = open(to, v).and_then(|(c, d)| c.schema.slug_of(d))?;
        fits(richtext::markdown_slug_len(s)).then(|| s.to_owned())
    };
    let upload = |to: &str, v: &Value| {
        let (_, d) = open(to, v).filter(|(c, _)| c.schema.upload.is_some())?;
        let format = budget.map_or(Format::Json, |(_, f)| f);
        fits(upload_size(d, format, &written)).then(|| written_view(d, format))?
    };
    let reads = |to: &str, v: &Value| target(to, v).is_some();
    let ctx = RenderCtx {
        link_url: &link_url,
        title: &title,
        slug: &slug,
        upload: &upload,
    };
    f(&ctx, &reads)
}

/// What `format` writes of upload document `doc`, copied: `richtext::upload_view` for HTML,
/// only the alt text for Markdown, and the alt text or, without one, the filename for plain
/// text. `None` without a URL, as `upload_view` gives.
fn written_view(doc: &Map<String, Value>, format: Format) -> Option<richtext::UploadView> {
    if matches!(format, Format::Html | Format::Json) {
        return richtext::upload_view(doc);
    }
    doc.get("url")?.as_str()?;
    let text = |k: &str| doc.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
    let alt = text("alt").map(str::to_owned);
    let filename = match (format, &alt) {
        (Format::Text, None) => text("filename").unwrap_or_default().to_owned(),
        _ => String::new(),
    };
    Some(richtext::UploadView {
        url: String::new(),
        width: None,
        height: None,
        alt,
        mime_type: String::new(),
        filename,
        srcset: Vec::new(),
        sources: Vec::new(),
    })
}

/// The most `format` writes of upload document `doc` for one node, `written` measuring
/// each text as it's escaped, read in place before any of it is copied. Markdown writes
/// only the alt text; plain text the alt text, or the filename without one.
fn upload_size(doc: &Map<String, Value>, format: Format, written: &dyn Fn(&str) -> usize) -> usize {
    let text = |k: &str| doc.get(k).and_then(Value::as_str).unwrap_or("");
    match format {
        Format::Json => 0,
        Format::Markdown => written(text("alt")),
        Format::Text => match text("alt") {
            "" => text("filename").len(),
            alt => alt.len(),
        },
        Format::Html => {
            // Each URL, the file's and every size's in every type, is written three times
            // at most: as the `src`, in its `srcset` and in an AVIF `<source>`.
            let sizes = doc
                .get("sizes")
                .and_then(Value::as_object)
                .into_iter()
                .flat_map(Map::values);
            let made = sizes.flat_map(|size| {
                let formats = size.get("formats").and_then(Value::as_object);
                std::iter::once(size).chain(formats.into_iter().flat_map(Map::values))
            });
            let urls: usize = std::iter::once(doc.get("url"))
                .chain(made.map(|m| m.get("url")))
                .filter_map(|u| u?.as_str())
                .map(written)
                .sum();
            3 * urls + written(text("filename")) + written(text("alt"))
        }
    }
}

/// What a Markdown write's caller can't read of the rich text it replaces. Their Markdown
/// read left it out, so they never saw it, and it goes back in (`richtext::restore_unseen`)
/// rather than being deleted by someone who couldn't see it (#325). A write that sends no
/// Markdown, or replaces nothing stored, has none.
#[derive(Default)]
pub(crate) struct Unseen {
    /// Where each text sent as Markdown is (`body`, `layout.0.copy`), with its field's kind.
    texts: Vec<(String, FieldKind)>,
    /// The write as sent, Markdown turned to JSON: the stored text each replaces is found from
    /// it (`stored_paths`) every time, never from the validated document, whose row IDs are
    /// canonical, so field rules, the lookup and the restore all mean the same text.
    sent: Map<String, Value>,
    /// Which list rows' fields the caller reads, by their path in `sent`, as `stored_paths`
    /// asked while the write was read in.
    shown: HashMap<String, bool>,
    /// What the stored texts link to that the caller reads, as their Markdown read showed it.
    targets: Targets,
}

impl Unseen {
    /// Where in `stored` each text sent as Markdown was (`stored_paths`), in `texts` order.
    fn stored_at(&self, c: &Collection, stored: &Map<String, Value>) -> Vec<Option<String>> {
        let at: Vec<&str> = self.texts.iter().map(|(path, _)| path.as_str()).collect();
        let shows = |path: &str| self.shown.get(path).copied().unwrap_or(false);
        stored_paths(c.schema.data(), &at, &self.sent, stored, &shows)
    }

    /// `stored`, without what the caller can't read in the texts this write replaces, for
    /// field rules to judge: what goes back in isn't written by them.
    pub(crate) fn seen<'s>(
        &self,
        c: &Collection,
        stored: &'s Map<String, Value>,
    ) -> Cow<'s, Map<String, Value>> {
        if self.texts.is_empty() {
            return Cow::Borrowed(stored);
        }
        let mut out = stored.clone();
        let at = self.stored_at(c, stored);
        with_ctx(&self.targets, None, |_, reads| {
            for at in at.iter().flatten() {
                if let Some(text) = value_at_mut(&mut out, at) {
                    richtext::without_unseen(text, reads);
                }
            }
        });
        Cow::Owned(out)
    }

    /// Puts back into `data`, the document a write validated, what the caller couldn't read of
    /// the texts `stored` held where it sent Markdown.
    fn restore(
        &self,
        c: &Collection,
        stored: Option<&Map<String, Value>>,
        data: &mut Map<String, Value>,
    ) {
        let Some(stored) = stored else {
            return;
        };
        let at = self.stored_at(c, stored);
        with_ctx(&self.targets, None, |ctx, reads| {
            for ((path, kind), at) in self.texts.iter().zip(&at) {
                let Some(old) = at.as_deref().and_then(|at| value_at(stored, at)) else {
                    continue;
                };
                if let Some(new) = value_at_mut(data, path) {
                    richtext::restore_unseen(old, new, kind, ctx, reads);
                }
            }
        });
    }
}

/// `prepare` for a write that may have sent Markdown: the document to store, with what
/// `unseen` kept put back into `data` (validated, over `current`), and, when it sent any, the
/// write's own links without it. Links are checked (`check_links`, `vouched_links`) as the
/// second, so a refused one is named at the same path whatever the stored text held.
pub(crate) fn prepare_kept(
    targets: &LinkTargets,
    c: &Collection,
    mut data: Map<String, Value>,
    unseen: &Unseen,
    current: Option<&Map<String, Value>>,
) -> Result<(Prepared, Option<Prepared>), ApiError> {
    if unseen.texts.is_empty() {
        return Ok((prepare(targets, c, data, current)?, None));
    }
    let own = prepare(targets, c, data.clone(), current)?;
    unseen.restore(c, current, &mut data);
    Ok((prepare(targets, c, data, current)?, Some(own)))
}

fn value_at_mut<'v>(doc: &'v mut Map<String, Value>, path: &str) -> Option<&'v mut Value> {
    let mut keys = path.split('.');
    let mut v = doc.get_mut(keys.next()?)?;
    for k in keys {
        v = match (v, k.parse::<usize>()) {
            (Value::Array(rows), Ok(i)) => rows.get_mut(i)?,
            (v, _) => v.get_mut(k)?,
        };
    }
    Some(v)
}

/// Each document carries its own remaining depth, because a field's `maxDepth` can cut it
/// short. One query per level for every distinct link, whatever the depths. Rich text is
/// rendered first, so a link inside text that's now a string isn't populated. Every copy,
/// at every level, is charged to `budget` before it's made.
fn populate_each<'a>(
    state: &'a AppState,
    access: &'a Access,
    mut items: Vec<(Value, Arc<Collection>, u8)>,
    shapes: &'a Shapes,
    format: Format,
    budget: &'a Budget,
) -> Populated<'a> {
    Box::pin(async move {
        render(state, access, &mut items, format, budget).await?;
        // For each document: the link at each path, and how deep to populate it.
        let wanted: Vec<HashMap<String, (Uuid, u8)>> = items
            .iter()
            .map(|(v, c, depth)| {
                let Some(obj) = v.as_object().filter(|_| *depth > 0) else {
                    return HashMap::new();
                };
                relations(c.schema.data(), obj)
                    .into_iter()
                    .filter_map(|r| {
                        let reach = r.max_depth.map_or(*depth, |cap| cap.min(*depth));
                        (reach > 0).then(|| (r.path, (r.id, reach - 1)))
                    })
                    .collect()
            })
            .collect();
        let mut ids: Vec<Uuid> = wanted
            .iter()
            .flat_map(|w| w.values().map(|(id, _)| *id))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            return Ok(items.into_iter().map(|(v, _, _)| v).collect());
        }

        let found: HashMap<Uuid, (Uuid, Document)> = readable_docs(state, access, &ids)
            .await?
            .into_iter()
            .map(|(collection_id, doc)| (doc.id, (collection_id, doc)))
            .collect();
        // The same document wanted at two depths is populated once for each.
        let mut keys: Vec<(Uuid, u8)> = wanted.iter().flat_map(|w| w.values().copied()).collect();
        keys.sort_unstable();
        keys.dedup();
        let mut fetched = Vec::new();
        let mut child_keys = Vec::new();
        for key @ (id, remaining) in keys {
            let Some((collection_id, doc)) = found.get(&id) else {
                continue;
            };
            if let Some(c) = state.schemas.get_by_id(*collection_id) {
                let mut value = to_value(doc)?;
                access.strip(&c, &mut value);
                fetched.push((value, c, remaining));
                child_keys.push(key);
            }
        }
        // Populated documents show their virtual fields too (those their shape keeps),
        // then take that shape.
        let shapes_of: Vec<Option<Select>> = fetched
            .iter()
            .map(|(_, c, _)| child_shape(c, shapes))
            .collect();
        let mut pairs = Vec::with_capacity(fetched.len());
        let mut depths = Vec::with_capacity(fetched.len());
        for (value, c, remaining) in fetched {
            pairs.push((value, c));
            depths.push(remaining);
        }
        let refs: Vec<Option<&Select>> = shapes_of.iter().map(Option::as_ref).collect();
        fill_virtuals_each(state, access, &mut pairs, &refs, budget).await?;
        let children: Vec<(Value, Arc<Collection>, u8)> = pairs
            .into_iter()
            .zip(shapes_of)
            .zip(depths)
            .map(|(((mut value, c), shape), remaining)| {
                if let (Some(select), Value::Object(doc)) = (&shape, &mut value) {
                    project(select, doc);
                }
                (value, c, remaining)
            })
            .collect();
        let children = populate_each(state, access, children, shapes, format, budget).await?;
        let by_key: HashMap<(Uuid, u8), Value> = child_keys.into_iter().zip(children).collect();
        // Each populated document measured once, then charged once per link that copies it.
        let sizes: HashMap<&(Uuid, u8), usize> =
            by_key.iter().map(|(k, v)| (k, json_size(v))).collect();
        let copied: usize = wanted
            .iter()
            .flat_map(HashMap::values)
            .filter_map(|key| sizes.get(key))
            .sum();
        budget.charge(copied)?;

        Ok(items
            .into_iter()
            .zip(wanted)
            .map(|((mut v, c, _), wanted)| {
                if let Some(obj) = v.as_object_mut() {
                    map_relations(c.schema.data(), obj, &mut |path, _| {
                        wanted.get(path).and_then(|key| by_key.get(key)).cloned()
                    });
                }
                v
            })
            .collect())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schemas::Schemas;
    use serde_json::json;
    use sqlx::PgPool;
    use tachyon_core::CollectionSchema;
    use tachyon_db::collections;

    fn schema(v: Value) -> CollectionSchema {
        serde_json::from_value(v).unwrap()
    }

    /// A target with title `name`, in `titled`.
    fn titled(targets: &mut Targets, name: &str) -> Value {
        let c = Collection {
            id: Uuid::now_v7(),
            schema: sqlx::types::Json(schema(
                json!({"slug": "titled", "fields": [{"name": "name", "type": "text"}]}),
            )),
            schema_version: 1,
            created_at: time::OffsetDateTime::now_utc(),
            updated_at: time::OffsetDateTime::now_utc(),
            builtin: false,
        };
        let id = Uuid::now_v7();
        let doc = json!({"name": name}).as_object().unwrap().clone();
        targets.insert(id, (Arc::new(c), doc));
        json!(id.to_string())
    }

    #[test]
    fn a_refused_render_charges_and_shows_nothing_more() {
        let mut targets = Targets::new();
        let big = titled(&mut targets, &"x".repeat(100));
        let small = titled(&mut targets, "ab");
        let budget = Budget::new();
        budget.charge(MAX_POPULATED - 10).unwrap();
        with_ctx(&targets, Some((&budget, Format::Html)), |ctx, _| {
            assert_eq!((ctx.title)("titled", &small).as_deref(), Some("ab"));
            assert_eq!((ctx.title)("titled", &big), None);
            // 8 bytes left would fit it, but the answer is a 400 now: nothing more is taken.
            assert_eq!((ctx.title)("titled", &small), None);
        });
        assert_eq!(budget.left.load(Ordering::Relaxed), 8);
        assert!(budget.check().is_err());
    }

    #[test]
    fn html_charges_a_title_as_escaped() {
        let mut targets = Targets::new();
        let quotes = titled(&mut targets, &"\"".repeat(10));
        for (format, left) in [
            (Format::Html, 0),
            // Markdown escapes no `"` outside a directive's attribute.
            (Format::Markdown, 50),
            (Format::Text, 50),
        ] {
            let budget = Budget::new();
            budget.charge(MAX_POPULATED - 60).unwrap();
            with_ctx(&targets, Some((&budget, format)), |ctx, _| {
                assert!((ctx.title)("titled", &quotes).is_some());
            });
            assert_eq!(budget.left.load(Ordering::Relaxed), left);
        }
    }

    #[test]
    fn each_format_charges_an_upload_for_what_it_writes() {
        let url = "/f/".to_owned() + &"u".repeat(1000);
        let doc = json!({"url": url, "filename": "a&b.png", "alt": "",
                         "sizes": {"thumb": {"url": "/t", "formats": {"webp": {"url": "/w"}}}}});
        let doc = doc.as_object().unwrap();
        let sizes = |format| upload_size(doc, format, &str::len);
        assert_eq!(sizes(Format::Markdown), 0);
        assert_eq!(sizes(Format::Text), "a&b.png".len());
        assert_eq!(sizes(Format::Json), 0);
        assert_eq!(sizes(Format::Html), 3 * (url.len() + 4) + 7);
        let html = upload_size(doc, Format::Html, &richtext::html_len);
        assert_eq!(html, 3 * (url.len() + 4) + "a&amp;b.png".len());

        // And copies only that.
        let view = |format| written_view(doc, format).unwrap();
        assert_eq!(view(Format::Html), richtext::upload_view(doc).unwrap());
        assert_eq!(view(Format::Text).filename, "a&b.png");
        for format in [Format::Markdown, Format::Text] {
            let v = view(format);
            assert!(v.url.is_empty() && v.srcset.is_empty() && v.sources.is_empty());
        }
        assert_eq!(view(Format::Markdown).filename, "");
        let mut alt = doc.clone();
        alt.insert("alt".into(), json!("cat"));
        assert_eq!(written_view(&alt, Format::Text).unwrap().filename, "");
        assert_eq!(
            written_view(&alt, Format::Markdown).unwrap().alt.as_deref(),
            Some("cat")
        );
        alt.remove("url");
        assert_eq!(written_view(&alt, Format::Markdown), None);
    }

    #[test]
    fn markdown_charges_a_slug_once_as_written() {
        let mut targets = Targets::new();
        let c = Collection {
            id: Uuid::now_v7(),
            schema: sqlx::types::Json(schema(json!({"slug": "posts", "fields": [
                {"name": "slug", "type": "slug"}
            ]}))),
            schema_version: 1,
            created_at: time::OffsetDateTime::now_utc(),
            updated_at: time::OffsetDateTime::now_utc(),
            builtin: false,
        };
        let id = Uuid::now_v7();
        let doc = json!({"slug": "a(b)"}).as_object().unwrap().clone();
        targets.insert(id, (Arc::new(c), doc));
        let link = json!({"type": "link", "attrs": {"doc": {"relationTo": "posts", "value": id}}});
        let body = json!({"type": "doc", "content": [{"type": "paragraph", "content": [
            {"type": "text", "text": "x", "marks": [link]}
        ]}]});
        let budget = Budget::new();
        let field: tachyon_core::schema::Field =
            serde_json::from_value(json!({"name": "body", "type": "richText"})).unwrap();
        let out = with_ctx(&targets, Some((&budget, Format::Markdown)), |ctx, _| {
            richtext::to_markdown(&body, &field.kind, ctx)
        });
        assert_eq!(out, "[x](doc:posts/a\\(b\\))");
        // `a\(b\)`, charged once.
        assert_eq!(MAX_POPULATED - budget.left.load(Ordering::Relaxed), 6);
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn links_to_collections_the_cache_hasnt_seen_are_kept(pool: PgPool) {
        // Loaded before the collections exist, as on a server that hasn't heard the news yet.
        let state = AppState {
            limits: Default::default(),
            pool: pool.clone(),
            schemas: Arc::new(Schemas::load(&pool).await.unwrap()),
            auth: std::sync::Arc::new(crate::auth::AuthState::new(Default::default()).unwrap()),
            inline_rows: crate::collections::INLINE_ROWS,
            media: Default::default(),
            live_preview: Default::default(),
            fetch: tachyon_media::fetch::SafeFetch::new(std::time::Duration::from_secs(1)).unwrap(),
            allow_id_on_create: false,
            trash_empty_after_days: 0,
            import: Default::default(),
            imports: Default::default(),
            export: Default::default(),
            streams: crate::export::Streams::new(1),
            admin: crate::admin::AdminState::unbuilt(),
        };
        let b = collections::create(&pool, &schema(json!({"slug": "b", "fields": []})))
            .await
            .unwrap();
        collections::create(
            &pool,
            &schema(json!({"slug": "settings", "kind": "global", "fields": []})),
        )
        .await
        .unwrap();
        let a = collections::create(
            &pool,
            &schema(json!({"slug": "a", "fields": [
                {"name": "to_b", "type": "relationship", "relationTo": "b"},
                {"name": "to_global", "type": "relationship", "relationTo": "settings"}
            ]})),
        )
        .await
        .unwrap();
        let id = uuid::Uuid::now_v7();

        let targets = link_targets(None, &state, &a).await.unwrap();
        let data = json!({"to_b": id.to_string()});
        let prepared = prepare(&targets, &a, data.as_object().unwrap().clone(), None).unwrap();
        assert_eq!(prepared.relations.len(), 1);
        assert_eq!(prepared.relations[0].collection_id, b.id);

        let data = json!({"to_global": id.to_string()});
        let Err(ApiError::Validation(errors)) =
            prepare(&targets, &a, data.as_object().unwrap().clone(), None)
        else {
            panic!("a link to a global must be refused");
        };
        assert_eq!(errors[0].path, "to_global");
        assert_eq!(
            errors[0].message,
            "links to `settings`, which isn't a collection"
        );
    }
}
