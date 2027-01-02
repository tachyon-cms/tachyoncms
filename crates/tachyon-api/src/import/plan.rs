//! The plan of an import: its options checked, rows matched to documents under the
//! importer's read rules, and links given by slug turned into ids.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};
use sqlx::PgConnection;
use tachyon_core::{Field, FieldError, FieldKind, data_fields};
use tachyon_db::collections::Collection;
use tachyon_db::query;
use uuid::Uuid;

use crate::ApiError;
use crate::import::map::{ID, Mode, OnExisting, Options};
use crate::populate::by_slug;
use crate::write::WriteCtx;

#[cfg(test)]
thread_local! {
    /// Slug lookups `resolve_links` has made on this thread.
    static LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A value's SHA-256: what the planned set and the seen keys hold in its place, so a
/// value costs 32 bytes however long it is (a cell runs to `max_row_bytes`).
pub(crate) type Digest = [u8; 32];

pub(crate) fn digest(value: &str) -> Digest {
    Sha256::digest(value.as_bytes()).into()
}

/// What a dry run plans to write, across its batches, each of which rolls back [M3]: per
/// collection, each unique field's values, and the id each planned document would get by
/// match key or slug, each value by its `digest`. At most `cap` entries in all (B5: memory
/// only); past it nothing more is added, and `stopped_at` says from which row.
#[derive(Debug, Default)]
pub(crate) struct Planned {
    uniques: HashMap<(Uuid, String), HashSet<Digest>>,
    pub(crate) ids: HashMap<(Uuid, Digest), Uuid>,
    /// The ids the map hands out, which only the rolled-back batches wrote.
    planned: HashSet<Uuid>,
    entries: usize,
    pub(crate) stopped_at: Option<u32>,
}

impl Planned {
    /// Notes row `seq`, planned as document `id` of `c` with `body` and match key `key`:
    /// its unique values, and its key and slug as ways to find `id`. Nothing once past
    /// `cap`, which sets `stopped_at`.
    pub(crate) fn note(
        &mut self,
        c: &Collection,
        seq: u32,
        body: &Value,
        key: Option<&str>,
        id: Uuid,
        cap: usize,
    ) {
        if self.stopped_at.is_some() {
            return;
        }
        let mut adds: Vec<(Option<String>, String)> = Vec::new();
        for f in data_fields(&c.schema.fields).iter().filter(|f| f.unique) {
            if let Some(v) = body.get(&f.name).and_then(key_of) {
                adds.push((Some(f.name.clone()), v));
            }
        }
        let slug = c
            .schema
            .slug_field()
            .and_then(|f| body.get(&f.name))
            .and_then(key_of);
        adds.extend(
            key.map(str::to_owned)
                .into_iter()
                .chain(slug)
                .map(|k| (None, k)),
        );
        if self.entries + adds.len() > cap {
            self.stopped_at = Some(seq);
            return;
        }
        self.entries += adds.len();
        self.planned.insert(id);
        for (field, v) in adds {
            match field {
                Some(f) => {
                    self.uniques
                        .entry((c.id, f))
                        .or_default()
                        .insert(digest(&v));
                }
                None => {
                    self.ids.insert((c.id, digest(&v)), id);
                }
            }
        }
    }

    /// Whether a row planned earlier holds `value` in `c`'s unique field `field`.
    pub(crate) fn clash(&self, c: &Collection, field: &str, value: &str) -> bool {
        self.uniques
            .get(&(c.id, field.to_owned()))
            .is_some_and(|v| v.contains(&digest(value)))
    }

    /// The id a row planned earlier in collection `c` under match key or slug `key` gets.
    pub(crate) fn id_for(&self, c: &Collection, key: &str) -> Option<Uuid> {
        self.ids.get(&(c.id, digest(key))).copied()
    }

    /// The bytes its values take.
    #[cfg(test)]
    pub(crate) fn held(&self) -> usize {
        let uniques: usize = self.uniques.values().map(|v| v.len() * 32).sum();
        uniques + self.ids.len() * 32
    }

    /// Whether `id` is one only a rolled-back batch wrote.
    pub(crate) fn is_planned(&self, id: Uuid) -> bool {
        self.planned.contains(&id)
    }
}

/// The longest source key the ledger holds.
pub(crate) const KEY_CHARS: usize = 200;

/// Match key `key` as the ledger keeps it: as given under `KEY_CHARS` characters, else its
/// head, `#` and its SHA-256, exactly `KEY_CHARS` long. Two keys never share a form (short
/// ones are never that long), so the keys a resumed run reads back from the ledger still
/// tell a duplicate from a key that only starts the same way.
pub(crate) fn ledger_key(key: &str) -> String {
    if key.chars().count() < KEY_CHARS {
        return key.to_owned();
    }
    let hash = hex::encode(Sha256::digest(key.as_bytes()));
    let head: String = key.chars().take(KEY_CHARS - 1 - hash.len()).collect();
    format!("{head}#{hash}")
}

/// The line each match value was first seen on (in its `ledger_key` form), so a later row
/// with the same one is that row's error ("line 14 has the same sku as line 9"), however
/// many batches apart. Holds at
/// most `cap` values; past that, later duplicates go unnoticed here and meet the write's
/// own checks.
#[derive(Debug, Default)]
pub(crate) struct SeenKeys {
    lines: HashMap<Digest, u32>,
}

impl SeenKeys {
    /// Notes `key` on `line`; the line it was first seen on if it was.
    pub(crate) fn see(&mut self, key: &str, line: u32, cap: usize) -> Option<u32> {
        let key = digest(key);
        if let Some(first) = self.lines.get(&key) {
            return Some(*first);
        }
        if self.lines.len() < cap {
            self.lines.insert(key, line);
        }
        None
    }

    /// The bytes its keys take.
    #[cfg(test)]
    pub(crate) fn held(&self) -> usize {
        self.lines.len() * 32
    }
}

/// The error of a row on `line` whose match value in `field` line `first` had.
pub(crate) fn duplicate(line: u32, field: &str, first: u32) -> String {
    format!("line {line} has the same {field} as line {first}")
}

fn error(path: &str, message: impl Into<String>) -> FieldError {
    FieldError {
        path: path.into(),
        message: message.into(),
    }
}

/// Refuses options that can't run against `c`: a match field that isn't `id` or a unique
/// field (and none at all for an update or upsert), a create or upsert into an upload
/// collection, whose rows can't carry files [M8], `onExisting` outside an upsert, and a
/// time zone that isn't an IANA name.
pub(crate) fn check_options(c: &Collection, o: &Options) -> Result<(), Vec<FieldError>> {
    let mut errors = Vec::new();
    if c.schema.upload.is_some() && o.mode != Mode::Update {
        errors.push(error(
            "mode",
            "Rows can't carry files; use update to change existing media.",
        ));
    }
    match (&o.match_field, o.mode) {
        (None, Mode::Update | Mode::Upsert) => {
            errors.push(error("matchField", "Choose the field rows are matched on."))
        }
        (Some(f), _) if f == ID => {}
        (Some(f), _) => {
            let unique = data_fields(&c.schema.fields)
                .iter()
                .any(|d| d.name == *f && d.unique);
            if !unique {
                errors.push(error("matchField", "Only unique fields can be matched on."));
            }
        }
        (None, Mode::Create) => {}
    }
    if o.on_existing.is_some_and(|e| e == OnExisting::Skip) && o.mode != Mode::Upsert {
        errors.push(error(
            "onExisting",
            "Skipping matched rows goes with an upsert.",
        ));
    }
    if let Some(zone) = &o.time_zone
        && jiff::tz::TimeZone::get(zone).is_err()
    {
        errors.push(error(
            "timeZone",
            format!("\"{zone}\" isn't a time zone; use an IANA name, like Europe/Berlin."),
        ));
    }
    match errors.is_empty() {
        true => Ok(()),
        false => Err(errors),
    }
}

/// A cell's match key or slug: a string as it is, a number as it's written.
pub(crate) fn key_of(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// The documents of `c` whose `field` (`id` or a unique field) is one of `values`, by
/// value, in one query, as the importer reads them [M16]: a document they can't read, or
/// a field they can't, is absent, as one that isn't there is. Judged as the write judges:
/// the copy it would change, a draft where `c` has drafts.
pub(crate) async fn matches(
    conn: &mut PgConnection,
    ctx: &WriteCtx<'_>,
    c: &Collection,
    field: &str,
    values: &[Value],
) -> Result<HashMap<String, Uuid>, ApiError> {
    let access = ctx.access;
    // The copy the rows are written to fixes whether this `Access` reads drafts.
    access.write_copy(c)?;
    let Some(read) = access.linked_of(c) else {
        return Ok(HashMap::new());
    };
    let mut keys: Vec<String> = values.iter().filter_map(key_of).collect();
    keys.sort_unstable();
    keys.dedup();
    if keys.is_empty() {
        return Ok(HashMap::new());
    }
    if field == ID {
        let ids: Vec<Uuid> = keys.iter().filter_map(|k| k.parse().ok()).collect();
        let read = HashMap::from([(c.id, read)]);
        let found = query::get_many_matching(&mut *conn, &ids, &read, None).await?;
        return Ok(found
            .into_iter()
            .map(|(_, d)| (d.id.to_string(), d.id))
            .collect());
    }
    if !access.reads(c, field) {
        return Ok(HashMap::new());
    }
    let found = query::by_slug(&mut *conn, c.id, field, &keys, &read).await?;
    Ok(found
        .into_iter()
        .filter(|(_, ids)| ids.len() == 1)
        .filter_map(|(k, ids)| Some((k, ids.into_iter().next()?)))
        .collect())
}

/// Each link in `obj` (a top-level field or one in a group), by field path and where it
/// links, with the value to resolve: `f` sees each string given in it, in a list too, or
/// an object's `value`, with the collection it links to when that's known.
pub(crate) fn each_link(
    fields: &[Field],
    obj: &mut Map<String, Value>,
    prefix: &str,
    f: &mut impl FnMut(&str, Option<&str>, &mut Value),
) {
    for field in data_fields(fields).iter() {
        let Some(v) = obj.get_mut(&field.name) else {
            continue;
        };
        let path = format!("{prefix}{}", field.name);
        if let (FieldKind::Group { fields }, Value::Object(inner)) = (&field.kind, &mut *v) {
            each_link(fields, inner, &format!("{path}."), f);
            continue;
        }
        let Some(link) = field.kind.link() else {
            continue;
        };
        let targets = link.relation_to.targets();
        let only = (targets.len() == 1).then(|| targets[0]);
        let mut one = |v: &mut Value| match v {
            Value::Object(o) => {
                let to = o
                    .get("relationTo")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if let Some(value) = o.get_mut("value") {
                    f(&path, to.as_deref(), value);
                }
            }
            v => f(&path, only, v),
        };
        match v {
            Value::Array(list) if link.has_many => list.iter_mut().for_each(&mut one),
            v => one(v),
        }
    }
}

/// Turns each link `bodies` give by slug into the id it names: from `planned` first, then
/// one lookup per target collection for every slug the batch names, among the documents
/// the importer may read (as a link is read). A link given as an id is left as it is, for
/// the write to check. Each body's errors, by field path: a slug no readable document has,
/// one that two drafts share, and one into a collection with no slug field.
pub(crate) async fn resolve_links(
    conn: &mut PgConnection,
    ctx: &WriteCtx<'_>,
    c: &Collection,
    bodies: &mut [Value],
    planned: &Planned,
) -> Result<Vec<Vec<FieldError>>, ApiError> {
    let WriteCtx { state, access } = *ctx;
    let mut errors: Vec<Vec<FieldError>> = vec![Vec::new(); bodies.len()];
    let mut wanted = Vec::new();
    for (i, body) in bodies.iter_mut().enumerate() {
        let Value::Object(obj) = body else { continue };
        each_link(&c.schema.fields, obj, "", &mut |path, to, v| {
            let Some(slug) = v.as_str().filter(|s| s.parse::<Uuid>().is_err()) else {
                return;
            };
            match to {
                Some(to) => wanted.push((to.to_owned(), slug.to_owned())),
                None => errors[i].push(error(
                    path,
                    "Say which collection this links to ({\"relationTo\": …, \"value\": …}).",
                )),
            }
        });
    }
    // Resolved, by (target, slug): an id, or the reason there's none.
    let mut resolved: HashMap<(String, String), Result<Uuid, String>> = HashMap::new();
    let mut by_target: HashMap<String, HashSet<String>> = HashMap::new();
    for key in wanted {
        if resolved.contains_key(&key) {
            continue;
        }
        let (to, slug) = &key;
        let target = state.schemas.get(to);
        match target.as_deref().and_then(|t| planned.id_for(t, slug)) {
            Some(id) => {
                resolved.insert(key, Ok(id));
            }
            None if target
                .as_deref()
                .is_some_and(|t| t.schema.slug_field().is_none()) =>
            {
                let reason = format!(
                    "\"{}\" isn't an id, and {to} has no slug to find it by.",
                    clipped(slug)
                );
                resolved.insert(key, Err(reason));
            }
            None => {
                by_target
                    .entry(to.clone())
                    .or_default()
                    .insert(slug.clone());
            }
        }
    }
    for (target, slugs) in by_target {
        #[cfg(test)]
        LOOKUPS.with(|n| n.set(n.get() + 1));
        let slugs: Vec<String> = slugs.into_iter().collect();
        let found = by_slug(Some(&mut *conn), state, access, &target, slugs.clone()).await?;
        for slug in slugs {
            let outcome = match found.get(&slug).map(|ids| (ids.len(), ids.iter().next())) {
                Some((1, Some(id))) => Ok(*id),
                Some((2.., _)) => Err(format!(
                    "\"{}\" matches more than one document; link it by id.",
                    clipped(&slug)
                )),
                _ => Err(format!(
                    "No {target} document you can read has the slug \"{}\".",
                    clipped(&slug)
                )),
            };
            resolved.insert((target.clone(), slug), outcome);
        }
    }
    for (i, body) in bodies.iter_mut().enumerate() {
        let Value::Object(obj) = body else { continue };
        each_link(&c.schema.fields, obj, "", &mut |path, to, v| {
            let (Some(to), Some(slug)) = (to, v.as_str()) else {
                return;
            };
            match resolved.get(&(to.to_owned(), slug.to_owned())) {
                Some(Ok(id)) => *v = Value::String(id.to_string()),
                Some(Err(reason)) => errors[i].push(error(path, reason.clone())),
                None => {}
            }
        });
    }
    Ok(errors)
}

/// `s` cut to 60 characters and `…`, so an error never echoes a long cell.
fn clipped(s: &str) -> String {
    match s.char_indices().nth(60) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use sqlx::PgPool;

    use super::*;
    use crate::write::tests::{admin, collection, state, user};
    use crate::write::{Input, WriteOpts, create_in};

    fn options(v: Value) -> Options {
        serde_json::from_value(v).unwrap()
    }

    fn schema(v: Value) -> Collection {
        let schema = serde_json::from_value(v).unwrap();
        Collection {
            id: Uuid::now_v7(),
            schema: sqlx::types::Json(schema),
            schema_version: 1,
            created_at: time::OffsetDateTime::now_utc(),
            updated_at: time::OffsetDateTime::now_utc(),
            builtin: false,
        }
    }

    #[test]
    fn match_field_must_be_unique() {
        let c = schema(json!({"slug": "products", "fields": [
            {"name": "sku", "type": "text", "unique": true},
            {"name": "title", "type": "text"},
        ]}));
        let o = |m: Value| {
            options(json!({"collection": "products", "mode": "update", "matchField": m}))
        };
        assert!(check_options(&c, &o(json!("sku"))).is_ok());
        assert!(check_options(&c, &o(json!("id"))).is_ok());
        let errors = check_options(&c, &o(json!("title"))).unwrap_err();
        assert_eq!(errors[0].message, "Only unique fields can be matched on.");
        assert!(check_options(&c, &o(json!("nothing"))).is_err());
        let none = options(json!({"collection": "products", "mode": "upsert"}));
        assert!(
            check_options(&c, &none).is_err(),
            "an upsert matches on something"
        );
        let create = options(json!({"collection": "products", "mode": "create"}));
        assert!(check_options(&c, &create).is_ok());
        let zone =
            options(json!({"collection": "products", "mode": "create", "timeZone": "Mars/Base"}));
        assert!(check_options(&c, &zone).is_err());
        let skip = options(
            json!({"collection": "products", "mode": "update", "matchField": "sku", "onExisting": "skip"}),
        );
        assert!(
            check_options(&c, &skip).is_err(),
            "onExisting goes with upsert"
        );
    }

    #[test]
    fn a_second_row_with_one_match_value_names_the_first() {
        let mut seen = SeenKeys::default();
        assert_eq!(seen.see("A-1", 9, 10), None);
        assert_eq!(seen.see("B-2", 10, 10), None);
        assert_eq!(seen.see("A-1", 14, 10), Some(9));
        assert_eq!(
            duplicate(14, "sku", 9),
            "line 14 has the same sku as line 9"
        );
        let mut full = SeenKeys::default();
        assert_eq!(full.see("x", 1, 0), None);
        assert_eq!(full.see("x", 2, 0), None, "past its cap it notes nothing");
    }

    #[test]
    fn a_long_key_keeps_its_own_ledger_form() {
        assert_eq!(ledger_key("A-1"), "A-1");
        let short = "x".repeat(KEY_CHARS - 1);
        assert_eq!(
            ledger_key(&short),
            short,
            "under the cut it's kept as given"
        );
        let (a, b) = ("k".repeat(KEY_CHARS) + "1", "k".repeat(KEY_CHARS) + "2");
        let (la, lb) = (ledger_key(&a), ledger_key(&b));
        assert_ne!(la, lb, "keys that share the first {KEY_CHARS} characters");
        assert_eq!(la.chars().count(), KEY_CHARS);
        assert_eq!(ledger_key(&a), la, "the same key, the same form");
        assert_ne!(
            ledger_key(&la),
            la,
            "a key spelled as a long one's form is hashed too"
        );
        let wide = "é".repeat(KEY_CHARS);
        assert_eq!(
            ledger_key(&wide).chars().count(),
            KEY_CHARS,
            "cut by characters"
        );
    }

    #[test]
    fn a_long_value_costs_the_plan_and_the_seen_keys_a_hash_only() {
        let c = schema(json!({"slug": "pages", "fields": [
            {"name": "slug", "type": "slug", "unique": true},
            {"name": "sku", "type": "text", "unique": true},
        ]}));
        let big = "v".repeat(1 << 20);
        let mut p = Planned::default();
        let id = Uuid::now_v7();
        p.note(&c, 1, &json!({"slug": big, "sku": big}), Some(&big), id, 10);
        assert!(p.held() <= 3 * 32, "{} bytes held", p.held());
        assert!(p.clash(&c, "sku", &big));
        assert!(!p.clash(&c, "sku", "v"));
        assert_eq!(p.id_for(&c, &big), Some(id));
        let mut seen = SeenKeys::default();
        assert_eq!(seen.see(&big, 1, 10), None);
        assert_eq!(seen.see(&big, 2, 10), Some(1));
        assert!(seen.held() <= 32, "{} bytes held", seen.held());
    }

    #[test]
    fn the_planned_set_stops_at_its_cap() {
        let c = schema(json!({"slug": "pages", "fields": [
            {"name": "slug", "type": "slug", "unique": true},
            {"name": "sku", "type": "text", "unique": true},
        ]}));
        let mut p = Planned::default();
        let one = Uuid::now_v7();
        p.note(
            &c,
            1,
            &json!({"slug": "a", "sku": "S1"}),
            Some("S1"),
            one,
            6,
        );
        assert!(p.clash(&c, "slug", "a") && p.clash(&c, "sku", "S1"));
        assert!(!p.clash(&c, "slug", "b"));
        assert_eq!(p.id_for(&c, "a"), Some(one), "by slug");
        assert!(p.is_planned(one));
        p.note(
            &c,
            2,
            &json!({"slug": "b", "sku": "S2"}),
            Some("S2"),
            Uuid::now_v7(),
            6,
        );
        assert_eq!(p.stopped_at, Some(2), "four more entries pass six");
        assert!(!p.clash(&c, "slug", "b"));
    }

    #[test]
    fn upload_collections_take_update_only() {
        let c = schema(
            json!({"slug": "media", "upload": true, "fields": [{"name": "alt", "type": "text"}]}),
        );
        for mode in ["create", "upsert"] {
            let o = options(json!({"collection": "media", "mode": mode, "matchField": "id"}));
            let errors = check_options(&c, &o).unwrap_err();
            assert_eq!(
                errors[0].message,
                "Rows can't carry files; use update to change existing media."
            );
        }
        let o = options(json!({"collection": "media", "mode": "update", "matchField": "id"}));
        assert!(check_options(&c, &o).is_ok());
    }

    const PRODUCTS: &str = r#"{"slug": "products", "access": {"read": {"owner": "$user.id"}}, "fields": [
        {"name": "sku", "type": "text", "unique": true},
        {"name": "owner", "type": "text"},
        {"name": "title", "type": "text"}
    ]}"#;

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn an_author_cannot_probe_others_documents_by_match(pool: PgPool) {
        let dir = tempfile::tempdir().unwrap();
        let state = state(
            &pool,
            dir.path(),
            &[serde_json::from_str(PRODUCTS).unwrap()],
        )
        .await;
        let c = collection(&state, "products");
        let root = admin(&state).await;
        let ctx = WriteCtx {
            state: &state,
            access: &root,
        };
        let mut conn = pool.acquire().await.unwrap();
        let body = json!({"sku": "A-1", "owner": "someone else", "title": "hidden"});
        let theirs = create_in(
            &mut conn,
            &ctx,
            &c,
            Input::Json(body),
            &WriteOpts::new(root.write_copy(&c).unwrap()),
        )
        .await
        .unwrap()
        .doc;
        let found = matches(&mut conn, &ctx, &c, "sku", &[json!("A-1")])
            .await
            .unwrap();
        assert_eq!(found.get("A-1"), Some(&theirs.id), "an Admin finds it");
        let author = user(&state, "auth@example.com", "author").await;
        let ctx = WriteCtx {
            state: &state,
            access: &author,
        };
        let found = matches(&mut conn, &ctx, &c, "sku", &[json!("A-1"), json!("B-2")])
            .await
            .unwrap();
        assert!(
            found.is_empty(),
            "hidden and missing look the same: {found:?}"
        );
        let author = user(&state, "auth2@example.com", "author").await;
        let ctx = WriteCtx {
            state: &state,
            access: &author,
        };
        let found = matches(&mut conn, &ctx, &c, "id", &[json!(theirs.id.to_string())])
            .await
            .unwrap();
        assert!(found.is_empty(), "by id too");
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn links_resolve_by_slug_in_one_query_per_target(pool: PgPool) {
        let dir = tempfile::tempdir().unwrap();
        let state = state(
            &pool,
            dir.path(),
            &[
                json!({"slug": "brands", "fields": [{"name": "name", "type": "text"}, {"name": "slug", "type": "slug"}]}),
                json!({"slug": "notes", "fields": [{"name": "name", "type": "text"}]}),
                json!({"slug": "products", "fields": [
                    {"name": "title", "type": "text"},
                    {"name": "brand", "type": "relationship", "relationTo": "brands"},
                    {"name": "also", "type": "relationship", "relationTo": "brands", "hasMany": true},
                    {"name": "note", "type": "relationship", "relationTo": "notes"},
                    {"name": "more", "type": "group", "fields": [{"name": "brand", "type": "relationship", "relationTo": "brands"}]}
                ]}),
            ],
        )
        .await;
        let root = admin(&state).await;
        let ctx = WriteCtx {
            state: &state,
            access: &root,
        };
        let brands = collection(&state, "brands");
        let mut conn = pool.acquire().await.unwrap();
        let mut ids = HashMap::new();
        for slug in ["acme", "zeta"] {
            let opts = WriteOpts::new(root.write_copy(&brands).unwrap());
            let doc = create_in(
                &mut conn,
                &ctx,
                &brands,
                Input::Json(json!({"name": slug, "slug": slug})),
                &opts,
            )
            .await
            .unwrap()
            .doc;
            ids.insert(slug, doc.id);
        }
        let planned_id = Uuid::now_v7();
        let mut planned = Planned::default();
        planned.ids.insert((brands.id, digest("fresh")), planned_id);
        let c = collection(&state, "products");
        let mut bodies = vec![
            json!({"brand": "acme", "also": ["zeta", ids["acme"].to_string()], "more": {"brand": "fresh"}}),
            json!({"brand": "nope"}),
            json!({"note": "some-note"}),
        ];
        LOOKUPS.with(|n| n.set(0));
        let root = user(&state, "ada2@example.com", "admin").await;
        let ctx = WriteCtx {
            state: &state,
            access: &root,
        };
        let errors = resolve_links(&mut conn, &ctx, &c, &mut bodies, &planned)
            .await
            .unwrap();
        assert_eq!(
            bodies[0],
            json!({"brand": ids["acme"].to_string(), "also": [ids["zeta"].to_string(), ids["acme"].to_string()], "more": {"brand": planned_id.to_string()}})
        );
        assert!(errors[0].is_empty());
        assert_eq!(errors[1][0].path, "brand");
        assert_eq!(
            errors[2][0].path, "note",
            "notes has no slug to find one by"
        );
        assert_eq!(
            LOOKUPS.with(std::cell::Cell::get),
            1,
            "one lookup, for brands"
        );
    }
}
