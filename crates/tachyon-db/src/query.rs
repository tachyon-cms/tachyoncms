//! Listing with filters, sorting and cursors.
//!
//! The only text spliced into SQL here is static, a schema-validated field name (checked
//! again by `assert_identifier`), or a `Uuid`. Every user-supplied value is bound.

use std::collections::{HashMap, HashSet};

use serde_json::json;
use sqlx::types::Json;
use sqlx::{PgConnection, PgPool, Postgres, QueryBuilder};
pub use tachyon_core::query::Readable;
use tachyon_core::query::{
    Cond, Cursor, DocCopy, Filter, Guards, Op, Operand, Scalar, Sort, Target, ValueKind,
};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::documents::{Document, Reference};
use crate::{DEFAULT_TENANT, DbError};

pub struct ListQuery<'a> {
    /// The query's own filter, judged on the copy each document is read in.
    pub filter: Option<&'a Filter>,
    pub sort: Option<&'a Sort>,
    pub limit: i64,
    pub offset: i64,
    pub after: Option<&'a Cursor>,
    pub count: bool,
    /// How the caller reads the documents: the copy read, filtered and returned, with its
    /// read filter and owner, and for each document it can't reach, its `otherwise`.
    pub read: &'a Readable,
}

#[derive(Debug)]
pub struct Page {
    pub docs: Vec<Document>,
    /// Only counted when asked for, because counting a large collection is slow.
    pub total: Option<i64>,
    /// Where the next page starts, when this one came back full.
    pub next: Option<Cursor>,
    /// Whether at least one more document follows this page.
    pub has_more: bool,
    /// Documents read as the fallback copy: in a draft list, the published copies of
    /// documents whose draft the caller can't read. Lists only; empty elsewhere.
    pub fallback: HashSet<Uuid>,
}

/// A listed document, with the copy it was read in.
#[derive(sqlx::FromRow)]
struct Listed {
    #[sqlx(flatten)]
    doc: Document,
    copy: String,
    /// The sorted field's value as the sort reads it, as text: what a cursor resumes from.
    sort_key: Option<String>,
}

fn assert_identifier(segment: &str) {
    assert!(
        !segment.is_empty()
            && segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_'),
        "`{segment}` is not a safe identifier"
    );
}

/// The SQL expression for a field. Index DDL uses this too, so indexes always match queries.
pub fn field_expr(path: &[String], kind: ValueKind) -> String {
    field_expr_for(DocCopy::Published, path, kind)
}

/// `field_expr`, read from `copy`.
pub fn field_expr_for(copy: DocCopy, path: &[String], kind: ValueKind) -> String {
    field_expr_on(copy.as_str(), path, kind)
}

/// `field_expr` read from another JSON expression: a linked document's `t1.published`, or a
/// list row's `r1.v`.
fn field_expr_on(base: &str, path: &[String], kind: ValueKind) -> String {
    path.iter().for_each(|s| assert_identifier(s));
    let path = path.join(",");
    match kind {
        ValueKind::Text | ValueKind::Date => format!("({base} #>> '{{{path}}}')"),
        // Guarded casts: values left behind by a retype read as NULL instead of failing the query.
        ValueKind::Number => format!(
            "(CASE WHEN jsonb_typeof({base} #> '{{{path}}}') = 'number' THEN ({base} #>> '{{{path}}}')::numeric END)"
        ),
        ValueKind::Boolean => format!(
            "(CASE WHEN jsonb_typeof({base} #> '{{{path}}}') = 'boolean' THEN ({base} #>> '{{{path}}}')::boolean END)"
        ),
        ValueKind::List | ValueKind::LinkList | ValueKind::Point | ValueKind::RichText => {
            format!("({base} #> '{{{path}}}')")
        }
    }
}

/// One coordinate of a stored `[lng, lat]`, or NULL when the stored value isn't a number.
/// Only a two-number array whose numbers are in range counts. The CASEs are nested
/// because Postgres doesn't promise to evaluate AND left to right, and
/// `jsonb_array_length` fails on anything that isn't an array.
fn coordinate(base: &str, path: &[String], index: usize) -> String {
    path.iter().for_each(|s| assert_identifier(s));
    let path = path.join(",");
    let limit = if index == 0 { 180 } else { 90 };
    format!(
        "(CASE WHEN jsonb_typeof({base} #> '{{{path}}}') = 'array' THEN \
           CASE WHEN jsonb_array_length({base} #> '{{{path}}}') = 2 \
                 AND jsonb_typeof({base} #> '{{{path},{index}}}') = 'number' THEN \
             CASE WHEN ({base} #>> '{{{path},{index}}}')::numeric BETWEEN -{limit} AND {limit} \
               THEN ({base} #>> '{{{path},{index}}}')::float8 END \
           END \
         END)"
    )
}

/// Metres from a stored point to (`lng`, `lat`): haversine on a sphere of the mean earth
/// radius, accurate to well under 1% for finding nearby places.
fn push_distance(qb: &mut QueryBuilder<Postgres>, base: &str, path: &[String], lng: f64, lat: f64) {
    let (x, y) = (coordinate(base, path, 0), coordinate(base, path, 1));
    qb.push("(6371008.8 * 2 * asin(least(1, sqrt(power(sin(radians((")
        .push(&y)
        .push(" - ");
    qb.push_bind(lat);
    qb.push(") / 2)), 2) + cos(radians(");
    qb.push_bind(lat);
    qb.push(")) * cos(radians(")
        .push(&y)
        .push(")) * power(sin(radians((")
        .push(&x)
        .push(" - ");
    qb.push_bind(lng);
    qb.push(") / 2)), 2)))))");
}

/// When the document was published, reported only where drafts are on (only there is the
/// draft never NULL), so a collection without drafts may have a field of that name.
const PUBLISHED_AT: &str = "CASE WHEN draft IS NOT NULL THEN published_at END AS published_at";

/// `updated_at` as `copy` shows it: a published read gets when the published copy last
/// changed, so a draft-only save doesn't show through.
fn updated_at(copy: DocCopy) -> &'static str {
    match copy {
        DocCopy::Published => "published_updated_at AS updated_at",
        DocCopy::Draft => "updated_at",
    }
}

/// What a condition reads from: the document's own JSON (the copy read) and columns at the
/// top, a linked document's (`t1.published`, `t1.id`) or a list row's (`r1.v`) further in.
/// `depth` keeps each nested alias distinct.
struct Base {
    json: String,
    columns: String,
    depth: u8,
}

impl Base {
    fn top(copy: DocCopy) -> Self {
        Self {
            json: copy.as_str().into(),
            columns: String::new(),
            depth: 0,
        }
    }
}

/// ` AND` the row (columns prefixed with `columns`) has `copy` to read and, with an
/// `owner`, was created by them.
fn push_copy(qb: &mut QueryBuilder<Postgres>, columns: &str, copy: DocCopy, owner: Option<Uuid>) {
    // A guard as well as a filter: a row without the copy must never reach decoding.
    qb.push(format!(" AND {columns}{} IS NOT NULL", copy.as_str()));
    if let Some(owner) = owner {
        qb.push(format!(" AND {columns}created_by = "))
            .push_bind(owner);
    }
}

/// Where a row's `copy` is read: its JSON and columns, `columns` naming the row.
fn copy_base(columns: &str, depth: u8, copy: DocCopy) -> Base {
    Base {
        json: format!("{columns}{}", copy.as_str()),
        columns: columns.into(),
        depth,
    }
}

/// ` AND` the row (columns prefixed with `columns`) can be read as `read` says: its copy,
/// owner and filter. Not `read.otherwise`, which callers add.
fn push_readable(qb: &mut QueryBuilder<Postgres>, columns: &str, depth: u8, read: &Readable) {
    push_copy(qb, columns, read.copy, read.owner);
    if let Some(f) = &read.filter {
        qb.push(" AND ");
        push_filter_in(qb, f, &copy_base(columns, depth, read.copy));
    }
}

/// ` AND` the row can't be read as `read` says. A filter that comes to NULL (a missing
/// value) means it can't, so the row falls through to what it's read as otherwise.
fn push_unreadable(qb: &mut QueryBuilder<Postgres>, columns: &str, depth: u8, read: &Readable) {
    qb.push(" AND NOT COALESCE((TRUE");
    push_readable(qb, columns, depth, read);
    qb.push("), FALSE)");
}

/// Each way a row of a collection read as `read` may be read: `read` itself, then its
/// `otherwise` for rows `read` can't reach. One level: a fallback has no fallback.
fn ways(read: &Readable) -> impl Iterator<Item = (&Readable, Option<&Readable>)> {
    debug_assert!(
        read.otherwise
            .as_ref()
            .is_none_or(|o| o.otherwise.is_none()),
        "a fallback has no fallback"
    );
    std::iter::once((read, None)).chain(read.otherwise.as_deref().map(|o| (o, Some(read))))
}

/// Where a document stands, from its columns prefixed with `columns`: a draft with a
/// publish queued or running is `scheduled`. Worked out from the job rather than stored,
/// so every way a job ends ends it too. The subquery is uncorrelated, so Postgres runs it
/// once per query and hashes it (`jobs_pending_publish`).
fn status_expr(columns: &str) -> String {
    format!(
        "CASE WHEN {columns}status = 'draft' AND {columns}id IN (SELECT document_id FROM jobs \
         WHERE tenant_id = '{DEFAULT_TENANT}' AND kind = 'publish' \
         AND state IN ('queued', 'running')) THEN 'scheduled' \
         ELSE {columns}status END"
    )
}

/// `SELECT … FROM jobs …`: the publishes queued or running, read from
/// `jobs_pending_publish`, of this tenant as `jobs::pending_times` reads them.
fn push_pending_publishes(qb: &mut QueryBuilder<Postgres>, select: &str) {
    qb.push(format!("SELECT {select} FROM jobs WHERE tenant_id = "))
        .push_bind(DEFAULT_TENANT)
        .push(" AND kind = 'publish' AND state IN ('queued', 'running')");
}

/// ` LEFT JOIN …`: each document's soonest pending publish as `pending_publish_at`, for a
/// sort by `_publishAt`. Uncorrelated, so it's read once per query and hashed, not probed
/// per row.
fn push_pending_join(qb: &mut QueryBuilder<Postgres>) {
    qb.push(" LEFT JOIN (");
    push_pending_publishes(qb, "document_id, min(run_at) AS pending_publish_at");
    qb.push(" GROUP BY document_id) AS pending ON pending.document_id = documents.id");
}

/// `_status` equals `scheduled`, or is in a list holding it (`others`, the rest of the
/// list): written so Postgres can start from the pending publishes and fetch only their
/// documents, rather than work out every row's status. Means what `status_expr` means.
fn push_scheduled_status(qb: &mut QueryBuilder<Postgres>, columns: &str, others: &[Scalar]) {
    qb.push(format!("(({columns}status = 'draft' AND {columns}id IN ("));
    push_pending_publishes(qb, "document_id");
    qb.push("))");
    if !others.is_empty() {
        qb.push(format!(" OR {} = ANY(", status_expr(columns)));
        bind_list(qb, &Target::Status, others);
        qb.push(")");
    }
    qb.push(")");
}

fn expr_in(target: &Target, base: &Base) -> String {
    let columns = &base.columns;
    match target {
        Target::Id => format!("{columns}id"),
        Target::CreatedAt => format!("{columns}created_at"),
        Target::Status => status_expr(columns),
        // A published copy's own time (see `updated_at`); a source row has it already.
        Target::UpdatedAt if base.json.ends_with(DocCopy::Published.as_str()) => {
            format!("{columns}published_updated_at")
        }
        Target::UpdatedAt => format!("{columns}updated_at"),
        Target::Field { path, kind } => field_expr_on(&base.json, path, *kind),
        // From `push_pending_join`, which a list sorted by it joins.
        Target::PublishAt { .. } => "pending_publish_at".to_owned(),
        Target::Via { .. } | Target::Row { .. } => {
            unreachable!("nested targets compile to EXISTS, never to an expression")
        }
    }
}

fn bind(qb: &mut QueryBuilder<Postgres>, target: &Target, value: &Scalar) {
    match (target, value) {
        (Target::Id, Scalar::Text(s)) => {
            qb.push_bind(Uuid::try_parse(s).expect("parser validated the ID"));
        }
        (Target::CreatedAt | Target::UpdatedAt, Scalar::Text(s)) => {
            qb.push_bind(OffsetDateTime::parse(s, &Rfc3339).expect("parser normalized the date"));
        }
        // Bound as text, which Postgres reads exactly; float8→numeric would keep 15 digits.
        (_, Scalar::Number(n)) => {
            qb.push_bind(n.to_string()).push("::numeric");
        }
        // A number cursor's exact decimal text (`Cursor::fits` checked it).
        (
            Target::Field {
                kind: ValueKind::Number,
                ..
            },
            Scalar::Text(s),
        ) => {
            qb.push_bind(s.clone()).push("::numeric");
        }
        (_, Scalar::Bool(b)) => {
            qb.push_bind(*b);
        }
        (_, Scalar::Text(s)) => {
            qb.push_bind(s.clone());
        }
    }
}

fn bind_list(qb: &mut QueryBuilder<Postgres>, target: &Target, values: &[Scalar]) {
    let texts = || {
        values.iter().filter_map(|v| match v {
            Scalar::Text(s) => Some(s.clone()),
            _ => None,
        })
    };
    match target {
        Target::Id => {
            qb.push_bind(
                texts()
                    .filter_map(|s| Uuid::try_parse(&s).ok())
                    .collect::<Vec<_>>(),
            );
        }
        Target::CreatedAt | Target::UpdatedAt => {
            let times: Vec<OffsetDateTime> = texts()
                .filter_map(|s| OffsetDateTime::parse(&s, &Rfc3339).ok())
                .collect();
            qb.push_bind(times);
        }
        Target::Field {
            kind: ValueKind::Number,
            ..
        } => {
            let numbers: Vec<String> = values
                .iter()
                .filter_map(|v| match v {
                    Scalar::Number(n) => Some(n.to_string()),
                    _ => None,
                })
                .collect();
            qb.push_bind(numbers).push("::numeric[]");
        }
        Target::Status | Target::Field { .. } => {
            qb.push_bind(texts().collect::<Vec<_>>());
        }
        Target::PublishAt { .. } => unreachable!("only a sort reads `_publishAt`"),
        Target::Via { .. } | Target::Row { .. } => {
            unreachable!("values bind against the innermost target")
        }
    }
}

fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn push_filter(qb: &mut QueryBuilder<Postgres>, copy: DocCopy, f: &Filter) {
    push_filter_in(qb, f, &Base::top(copy));
}

fn push_filter_in(qb: &mut QueryBuilder<Postgres>, f: &Filter, base: &Base) {
    match f {
        Filter::All(parts) | Filter::Any(parts) => {
            let all = matches!(f, Filter::All(_));
            if parts.is_empty() {
                qb.push(if all { "TRUE" } else { "FALSE" });
                return;
            }
            qb.push("(");
            for (i, part) in parts.iter().enumerate() {
                if i > 0 {
                    qb.push(if all { " AND " } else { " OR " });
                }
                push_filter_in(qb, part, base);
            }
            qb.push(")");
        }
        Filter::Cond(c) if c.target.is_nested() => push_nested(qb, c, base),
        Filter::Cond(c) => push_cond(qb, c, base),
    }
}

/// A condition through a relationship or into a list: `EXISTS` some linked document or
/// row matching it. The negative operators mean "none matches", so they become `NOT EXISTS`
/// of the positive form, the way a missing value already satisfies them on plain fields.
fn push_nested(qb: &mut QueryBuilder<Postgres>, c: &Cond, base: &Base) {
    let (negate, op, value) = match (c.op, &c.value) {
        (Op::NotEquals, v) => (true, Op::Equals, v.clone()),
        (Op::NotIn, v) => (true, Op::In, v.clone()),
        (Op::Exists, Operand::One(Scalar::Bool(false))) => {
            (true, Op::Exists, Operand::One(Scalar::Bool(true)))
        }
        (op, v) => (false, op, v.clone()),
    };
    if negate {
        qb.push("NOT ");
    }
    push_exists(qb, &c.target, op, &value, base);
}

/// A stored link's text, as a `uuid` only when it looks like one, so bad data never errors.
fn guarded_uuid(text: &str) -> String {
    format!(
        "(CASE WHEN {text} ~* '^[0-9a-f]{{8}}-[0-9a-f]{{4}}-[0-9a-f]{{4}}-[0-9a-f]{{4}}-[0-9a-f]{{12}}$' THEN ({text})::uuid END)"
    )
}

/// `jsonb` at `path` when it's an array, else an empty one, so `jsonb_array_elements` never fails.
fn array_at(base: &str, path: &[String]) -> String {
    path.iter().for_each(|s| assert_identifier(s));
    let at = format!("({base} #> '{{{}}}')", path.join(","));
    format!("(CASE WHEN jsonb_typeof({at}) = 'array' THEN {at} ELSE '[]'::jsonb END)")
}

// NOTE: the EXISTS runs per candidate document (a primary-key probe each), so a very
// selective filter through a link on a huge collection still visits every row. If that shows
// up, drive top-level links from `relations` (matching linked documents first, then
// `relations_to_doc_from_doc`) and keep this form for links inside list rows.
fn push_exists(
    qb: &mut QueryBuilder<Postgres>,
    target: &Target,
    op: Op,
    value: &Operand,
    base: &Base,
) {
    let depth = base.depth + 1;
    // Inside the subquery a bare `published` would mean the linked document's, so the
    // outer document's JSON is named by its table.
    let outer = if base.depth == 0 {
        format!("documents.{}", base.json)
    } else {
        base.json.clone()
    };
    match target {
        Target::Row {
            list,
            inner,
            blocks,
        } => {
            let alias = format!("r{depth}");
            qb.push(format!(
                "EXISTS (SELECT 1 FROM jsonb_array_elements({}) AS {alias}(v) \
                 WHERE jsonb_typeof({alias}.v) = 'object' AND ",
                array_at(&outer, list)
            ));
            // Only rows of the block types that have the field: another type's field of the
            // same name may hold something else entirely.
            if let Some(types) = blocks {
                qb.push(format!("({alias}.v ->> 'blockType') = ANY("))
                    .push_bind(types.clone())
                    .push(") AND ");
            }
            let row = Base {
                json: format!("{alias}.v"),
                columns: String::new(),
                depth,
            };
            push_inner(qb, inner, op, value, &row);
        }
        Target::Via {
            link,
            many,
            polymorphic,
            collections,
            inner,
            guards,
        } => {
            let alias = format!("t{depth}");
            link.iter().for_each(|s| assert_identifier(s));
            let path = link.join(",");
            let ids = match (many, polymorphic) {
                (false, false) => format!(
                    "ARRAY[{}]",
                    guarded_uuid(&format!("({outer} #>> '{{{path}}}')"))
                ),
                (false, true) => format!(
                    "ARRAY[{}]",
                    guarded_uuid(&format!("({outer} #>> '{{{path},value}}')"))
                ),
                (true, false) => format!(
                    "ARRAY(SELECT {} FROM jsonb_array_elements({}) AS x WHERE jsonb_typeof(x) = 'string')",
                    guarded_uuid("(x #>> '{}')"),
                    array_at(&outer, link)
                ),
                (true, true) => format!(
                    "ARRAY(SELECT {} FROM jsonb_array_elements({}) AS x WHERE jsonb_typeof(x) = 'object')",
                    guarded_uuid("(x ->> 'value')"),
                    array_at(&outer, link)
                ),
            };
            qb.push(format!(
                "EXISTS (SELECT 1 FROM documents {alias} WHERE {alias}.tenant_id = "
            ))
            .push_bind(DEFAULT_TENANT)
            .push(format!(
                " AND {alias}.deleted_at IS NULL AND {alias}.id = ANY({ids}) \
                     AND {alias}.collection_id IN (SELECT id FROM collections WHERE tenant_id = "
            ))
            .push_bind(DEFAULT_TENANT)
            .push(" AND slug = ANY(")
            .push_bind(collections.clone())
            .push("))");
            match guards {
                Guards::Unguarded => {
                    qb.push(" AND ");
                    push_linked_copy(
                        qb,
                        &alias,
                        depth,
                        inner,
                        op,
                        value,
                        &Readable::published(None),
                    );
                }
                Guards::Unset => {
                    push_guards(qb, &alias, depth, collections, &[], (inner, op, value))
                }
                Guards::Each(guards) => {
                    push_guards(qb, &alias, depth, collections, guards, (inner, op, value))
                }
            }
        }
        _ => unreachable!("push_exists is only called on nested targets"),
    }
    qb.push(")");
}

/// `inner` matched in `base`, through further links or rows when it's nested.
fn push_inner(
    qb: &mut QueryBuilder<Postgres>,
    inner: &Target,
    op: Op,
    value: &Operand,
    base: &Base,
) {
    if inner.is_nested() {
        push_exists(qb, inner, op, value, base);
    } else {
        let leaf = Cond {
            target: inner.clone(),
            op,
            value: value.clone(),
        };
        push_cond(qb, &leaf, base);
    }
}

/// `(…)`: linked document `alias` can be read as `read` says (or else as its
/// `otherwise`), and matches `inner` in the copy it's read in.
fn push_linked_copy(
    qb: &mut QueryBuilder<Postgres>,
    alias: &str,
    depth: u8,
    inner: &Target,
    op: Op,
    value: &Operand,
    read: &Readable,
) {
    let columns = format!("{alias}.");
    qb.push("(FALSE");
    for (way, unless) in ways(read) {
        qb.push(" OR (TRUE");
        if let Some(first) = unless {
            push_unreadable(qb, &columns, depth, first);
        }
        push_readable(qb, &columns, depth, way);
        qb.push(" AND ");
        push_inner(qb, inner, op, value, &copy_base(&columns, depth, way.copy));
        qb.push(")");
    }
    qb.push(")");
}

/// ` AND (…)`: a linked document must be in a collection the caller may read, and match
/// `inner` in the copy they read there. A collection with no guard entry reads nothing.
/// Each collection gets its own branch, since each may be read in a different copy.
fn push_guards(
    qb: &mut QueryBuilder<Postgres>,
    alias: &str,
    depth: u8,
    collections: &[String],
    guards: &[(String, Readable)],
    (inner, op, value): (&Target, Op, &Operand),
) {
    qb.push(" AND (FALSE");
    for slug in collections {
        let Some((_, read)) = guards.iter().find(|(s, _)| s == slug) else {
            continue;
        };
        qb.push(format!(
            " OR ({alias}.collection_id = (SELECT id FROM collections WHERE tenant_id = "
        ))
        .push_bind(DEFAULT_TENANT)
        .push(" AND slug = ")
        .push_bind(slug.clone())
        .push(") AND ");
        push_linked_copy(qb, alias, depth, inner, op, value, read);
        qb.push(")");
    }
    qb.push(")");
}

fn push_cond(qb: &mut QueryBuilder<Postgres>, c: &Cond, base: &Base) {
    let scheduled = Scalar::Text("scheduled".into());
    if c.target == Target::Status {
        match (c.op, &c.value) {
            (Op::Equals, Operand::One(v)) if *v == scheduled => {
                return push_scheduled_status(qb, &base.columns, &[]);
            }
            (Op::In, Operand::Many(vs)) if vs.contains(&scheduled) => {
                let others: Vec<Scalar> = vs.iter().filter(|v| **v != scheduled).cloned().collect();
                return push_scheduled_status(qb, &base.columns, &others);
            }
            _ => {}
        }
    }
    let e = expr_in(&c.target, base);
    let compare = |qb: &mut QueryBuilder<Postgres>, sql_op: &str, v: &Scalar| {
        qb.push(&e).push(sql_op);
        bind(qb, &c.target, v);
    };
    match (c.op, &c.value) {
        (Op::Exists, Operand::One(Scalar::Bool(present))) => {
            // A list is set only when it holds something: `[]`, `null` and anything left
            // behind by a retype all read as not set. `<>` can't fail on a non-array, so
            // the AND's order doesn't matter.
            let set = match c.target.kind() {
                ValueKind::List | ValueKind::LinkList => {
                    format!("(jsonb_typeof({e}) = 'array' AND {e} <> '[]'::jsonb)")
                }
                // `#>` gives a stored `null` as JSON null, not SQL NULL.
                ValueKind::Point | ValueKind::RichText => {
                    format!("(jsonb_typeof({e}) <> 'null')")
                }
                _ => format!("({e} IS NOT NULL)"),
            };
            qb.push(set)
                .push(if *present { " IS TRUE" } else { " IS NOT TRUE" });
        }
        (Op::Equals, Operand::One(v)) => compare(qb, " = ", v),
        (Op::NotEquals, Operand::One(v)) => compare(qb, " IS DISTINCT FROM ", v),
        (Op::Gt, Operand::One(v)) => compare(qb, " > ", v),
        (Op::Gte, Operand::One(v)) => compare(qb, " >= ", v),
        (Op::Lt, Operand::One(v)) => compare(qb, " < ", v),
        (Op::Lte, Operand::One(v)) => compare(qb, " <= ", v),
        (Op::In, Operand::Many(vs)) => {
            qb.push(&e).push(" = ANY(");
            bind_list(qb, &c.target, vs);
            qb.push(")");
        }
        (Op::NotIn, Operand::Many(vs)) => {
            qb.push("(")
                .push(&e)
                .push(" IS NULL OR ")
                .push(&e)
                .push(" <> ALL(");
            bind_list(qb, &c.target, vs);
            qb.push("))");
        }
        (Op::Like, Operand::One(Scalar::Text(s))) => {
            qb.push(&e).push(" ILIKE ");
            qb.push_bind(format!("%{}%", escape_like(s)));
        }
        (Op::Contains, Operand::One(Scalar::Text(s))) => {
            qb.push(&e).push(" @> ");
            let element = if c.target.kind() == ValueKind::LinkList {
                json!({ "value": s })
            } else {
                json!(s)
            };
            qb.push_bind(Json(json!([element])));
        }
        (Op::Contains, Operand::One(Scalar::Number(n))) => {
            // jsonb containment compares numbers by value, so 3 matches 3.0.
            qb.push(&e).push(" @> ");
            qb.push_bind(Json(json!([n])));
        }
        (Op::Near, Operand::Near { lng, lat, max, min }) => {
            let Target::Field { path, .. } = &c.target else {
                unreachable!("near only targets fields")
            };
            // Both coordinates must be real numbers: `least()` ignores NULLs, so a broken
            // value would otherwise come out as a distance.
            qb.push("(")
                .push(coordinate(&base.json, path, 0))
                .push(" IS NOT NULL AND ")
                .push(coordinate(&base.json, path, 1))
                .push(" IS NOT NULL");
            if let Some(max) = max {
                qb.push(" AND ");
                push_distance(qb, &base.json, path, *lng, *lat);
                qb.push(" <= ").push_bind(*max);
            }
            if let Some(min) = min {
                qb.push(" AND ");
                push_distance(qb, &base.json, path, *lng, *lat);
                qb.push(" >= ").push_bind(*min);
            }
            qb.push(")");
        }
        (op, value) => unreachable!("the parser never builds {op:?} with {value:?}"),
    }
}

/// `ORDER BY` `sort` read from the JSON `base` names. Built-in columns are NOT NULL, so
/// they skip NULLS LAST and can use the plain indexes.
fn order_by_in(base: &Base, sort: Option<&Sort>) -> String {
    let Some(s) = sort else {
        return "id DESC".into();
    };
    let direction = if s.descending { "DESC" } else { "ASC" };
    let e = expr_in(&s.target, base);
    match &s.target {
        Target::Id => format!("id {direction}"),
        Target::Field { .. } | Target::PublishAt { draft: None } => {
            format!("{e} {direction} NULLS LAST, id DESC")
        }
        Target::PublishAt { draft: Some(_) } => unreachable!("push_order writes it, with binds"),
        _ => format!("{e} {direction}, id DESC"),
    }
}

/// Where one collection's live documents (its trashed ones, with `trashed`) are read as
/// `read` says, and match `filter`.
struct Scope<'a> {
    collection_id: Uuid,
    read: &'a Readable,
    filter: Option<&'a Filter>,
    trashed: bool,
    /// Whether rows carry `pending_publish_at` (`push_pending_join`), for its sort.
    pending: bool,
}

impl Scope<'_> {
    /// Whether each document is read in its own copy (`read.otherwise`). Never in the
    /// trash, which reads one copy.
    fn mixed(&self) -> bool {
        self.read.otherwise.is_some() && !self.trashed
    }

    /// What the filter and sort read: the copy read, or each document's own as `data`.
    fn base(&self) -> Base {
        match self.mixed() {
            true => Base {
                json: "data".into(),
                columns: String::new(),
                depth: 0,
            },
            false => Base::top(self.read.copy),
        }
    }
}

/// ` FROM … WHERE …`: the documents `s` reaches.
fn push_from(qb: &mut QueryBuilder<Postgres>, s: &Scope<'_>) {
    if s.mixed() {
        qb.push(" FROM ");
        push_source(qb, s.collection_id, s.read);
        if s.pending {
            push_pending_join(qb);
        }
        qb.push(" WHERE TRUE");
    } else {
        qb.push(" FROM documents");
        if s.pending {
            push_pending_join(qb);
        }
        qb.push(" WHERE tenant_id = ").push_bind(DEFAULT_TENANT);
        // A literal (not a bind) so the planner can match per-collection partial indexes.
        qb.push(format!(
            " AND collection_id = '{}' AND deleted_at IS {}NULL",
            s.collection_id,
            if s.trashed { "NOT " } else { "" }
        ));
        push_readable(qb, "", 0, s.read);
    }
    if let Some(f) = s.filter {
        qb.push(" AND ");
        push_filter_in(qb, f, &s.base());
    }
}

pub async fn list(pool: &PgPool, collection_id: Uuid, q: &ListQuery<'_>) -> Result<Page, DbError> {
    list_from(pool, collection_id, q, None).await
}

/// `list`, of the collection's trash, each with its `deleted_at`: unless `q` sorts, most
/// recently deleted first, or least recently with `oldest_first`. It pages by number only.
pub async fn list_trash(
    pool: &PgPool,
    collection_id: Uuid,
    q: &ListQuery<'_>,
    oldest_first: bool,
) -> Result<Page, DbError> {
    if q.after.is_some() {
        return Err(DbError::InvalidQuery("the trash pages by number only"));
    }
    list_from(pool, collection_id, q, Some(oldest_first)).await
}

/// The plan Postgres picks for `list`'s query, binds and all, so tests can see which
/// index it reads.
#[doc(hidden)]
pub async fn explain_list(
    conn: &mut PgConnection,
    collection_id: Uuid,
    q: &ListQuery<'_>,
) -> Result<Vec<String>, DbError> {
    let (mut qb, _, _) = list_select("EXPLAIN ", collection_id, q, None)?;
    Ok(qb.build_query_scalar().fetch_all(conn).await?)
}

/// `list`, or with `trash` (`Some(oldest_first)`) `list_trash`.
async fn list_from(
    pool: &PgPool,
    collection_id: Uuid,
    q: &ListQuery<'_>,
    trash: Option<bool>,
) -> Result<Page, DbError> {
    let (mut qb, scope, near) = list_select("", collection_id, q, trash)?;
    let mut rows: Vec<Listed> = qb.build_query_as().fetch_all(pool).await?;
    let has_more = usize::try_from(q.limit).is_ok_and(|limit| rows.len() > limit);
    if has_more {
        rows.truncate(usize::try_from(q.limit).unwrap_or(rows.len()));
    }
    let last_key = rows.last().and_then(|r| r.sort_key.clone());
    // Only the rows sent: the extra one says only whether another page follows.
    let fallback = (rows.iter())
        .filter(|r| r.copy != q.read.copy.as_str())
        .map(|r| r.doc.id)
        .collect();
    let docs: Vec<Document> = rows.into_iter().map(|r| r.doc).collect();

    let total = if q.count {
        let mut qb = QueryBuilder::<Postgres>::new("SELECT count(*)");
        let scope = Scope {
            pending: false,
            ..scope
        };
        push_from(&mut qb, &scope);
        Some(qb.build_query_scalar::<i64>().fetch_one(pool).await?)
    } else {
        None
    };

    // A pending publish isn't a stored value a cursor can resume from either.
    let by_number = near || matches!(q.sort.map(|s| &s.target), Some(Target::PublishAt { .. }));
    let next = if has_more && !by_number {
        docs.last().map(|last| Cursor {
            value: sort_value(q.sort, last, last_key),
            id: last.id,
            sort: Some(q.sort.map(Sort::key).unwrap_or_default()),
        })
    } else {
        None
    };
    Ok(Page {
        docs,
        total,
        next,
        has_more,
        fallback,
    })
}

/// `list_from`'s query after `prefix`, with the scope a count reuses and whether it's
/// ordered by distance.
fn list_select<'q>(
    prefix: &str,
    collection_id: Uuid,
    q: &ListQuery<'q>,
    trash: Option<bool>,
) -> Result<(QueryBuilder<Postgres>, Scope<'q>, bool), DbError> {
    let scope = Scope {
        collection_id,
        read: q.read,
        filter: q.filter,
        trashed: trash.is_some(),
        pending: matches!(q.sort.map(|s| &s.target), Some(Target::PublishAt { .. })),
    };
    let base = scope.base();
    let (sort_expr, descending) = match q.sort {
        Some(s) => (expr_in(&s.target, &base), s.descending),
        None => ("id".to_owned(), true),
    };

    // With `near` and no explicit sort, nearest first. Distance isn't a stored value a cursor
    // can resume from, so those results page by number only.
    let near = q
        .sort
        .is_none()
        .then(|| q.filter.and_then(Filter::near))
        .flatten();
    if q.after.is_some() && matches!(q.sort.map(|s| &s.target), Some(Target::PublishAt { .. })) {
        return Err(DbError::InvalidQuery(
            "sorting by `_publishAt` pages by number only",
        ));
    }
    if near.is_some() && q.after.is_some() {
        return Err(DbError::InvalidQuery(
            "results near a point are ordered by distance; page through them with page, not after",
        ));
    }

    // Mixed, each row's own copy comes as `data`, with that copy's `updated_at`.
    let (updated, data, copy) = match scope.mixed() {
        true => ("updated_at", "data", "copy".to_owned()),
        false => (
            updated_at(q.read.copy),
            q.read.copy.as_str(),
            format!("'{}'::text", q.read.copy.as_str()),
        ),
    };
    // A field's cursor value is read by the sort's own expression, so a value the sort
    // reads as NULL (a string in a number field) resumes as NULL, not as a mismatched type.
    let sort_key = match q.sort.map(|s| &s.target) {
        Some(Target::Field { .. }) => format!("({sort_expr})::text"),
        _ => "NULL::text".to_owned(),
    };
    let mut qb = QueryBuilder::<Postgres>::new(format!(
        "{prefix}SELECT id, {} AS status, created_at, {updated}, {PUBLISHED_AT}, deleted_at, \
         {data} AS data, {copy} AS copy, {sort_key} AS sort_key",
        status_expr("")
    ));
    // One extra row says whether another page follows, without a separate count.
    let rows = q.limit.saturating_add(1);
    let piece = Piece {
        base: &base,
        q,
        sort_expr: &sort_expr,
        descending,
        near,
        trash,
    };
    if scope.mixed() {
        // Each copy sorted and limited on its own, so each can walk its index and stop
        // at the page. No document is in both, so merging them keeps the same order.
        qb.push(" FROM (");
        for (i, (way, unless)) in ways(q.read).enumerate() {
            if i > 0 {
                qb.push(" UNION ALL ");
            }
            qb.push("(");
            let from = |qb: &mut QueryBuilder<Postgres>| {
                qb.push(" FROM (");
                push_way(qb, collection_id, way, unless);
                qb.push(") AS documents");
                if scope.pending {
                    push_pending_join(qb);
                }
                qb.push(" WHERE TRUE");
                if let Some(f) = q.filter {
                    qb.push(" AND ");
                    push_filter_in(qb, f, &base);
                }
            };
            piece.push(&mut qb, &from, rows.saturating_add(q.offset));
            qb.push(")");
        }
        qb.push(") AS documents");
    } else if q
        .after
        .is_some_and(|c| splits(q.sort, c, trash) || null_tail(q.sort, &sort_expr, c).is_some())
    {
        qb.push(" FROM (");
        let limit = rows.saturating_add(q.offset);
        piece.push(&mut qb, &|qb| push_from(qb, &scope), limit);
        qb.push(") AS documents");
    } else {
        push_from(&mut qb, &scope);
        if let Some(cursor) = q.after {
            qb.push(" AND ");
            push_after(&mut qb, q.sort, &sort_expr, descending, cursor);
        }
    }
    push_order(&mut qb, &base, q.sort, near, trash);
    qb.push_bind(rows).push(" OFFSET ").push_bind(q.offset);
    Ok((qb, scope, near.is_some()))
}

/// What one part of a list's query reads: `SELECT *` from where it's given, after the
/// cursor, in the list's order, limited.
struct Piece<'a, 'q> {
    base: &'a Base,
    q: &'a ListQuery<'q>,
    sort_expr: &'a str,
    descending: bool,
    near: Option<(&'q [String], f64, f64)>,
    trash: Option<bool>,
}

/// One scan of a cursor page: the rows after the cursor (`push_after`), or, split so
/// each seeks on its index, the rest of the cursor's tie run and the values after it,
/// then the rows with no value.
enum Part {
    After,
    Ties,
    Values,
    Tail(String),
}

impl Piece<'_, '_> {
    /// `SELECT *` `from` (` FROM … WHERE …`) after the cursor, ordered, `rows` at most.
    /// Split into parts, each part is its own limited scan, started only
    /// when the ones before it don't fill the page: one OR over them can't seek.
    fn push(
        &self,
        qb: &mut QueryBuilder<Postgres>,
        from: &dyn Fn(&mut QueryBuilder<Postgres>),
        rows: i64,
    ) {
        let q = self.q;
        let ordered = |qb: &mut QueryBuilder<Postgres>| {
            push_order(qb, self.base, q.sort, self.near, self.trash);
            qb.push_bind(rows);
        };
        let Some(cursor) = q.after else {
            qb.push("SELECT *");
            from(qb);
            ordered(qb);
            return;
        };
        let mut parts = Vec::new();
        match splits(q.sort, cursor, self.trash) {
            true => parts.extend([Part::Ties, Part::Values]),
            false => parts.push(Part::After),
        }
        parts.extend(null_tail(q.sort, self.sort_expr, cursor).map(Part::Tail));
        let push_part = |qb: &mut QueryBuilder<Postgres>, part: &Part| {
            qb.push("SELECT *");
            from(qb);
            qb.push(" AND ");
            let e = self.sort_expr;
            match (part, q.sort, &cursor.value) {
                (Part::Ties, Some(s), Some(v)) => {
                    qb.push("(").push(e).push(" = ");
                    bind(qb, &s.target, v);
                    qb.push(" AND id < ").push_bind(cursor.id).push(")");
                }
                (Part::Values, Some(s), Some(v)) => {
                    qb.push(e).push(" > ");
                    bind(qb, &s.target, v);
                }
                (Part::Tail(tail), ..) => {
                    qb.push(tail.as_str());
                }
                _ => {
                    push_after(qb, q.sort, e, self.descending, cursor);
                }
            }
            ordered(qb);
        };
        if let [only] = parts.as_slice() {
            push_part(qb, only);
            return;
        }
        qb.push("WITH ");
        for (i, part) in parts.iter().enumerate() {
            if i > 0 {
                qb.push(", ");
            }
            qb.push(format!("p{i} AS MATERIALIZED (SELECT * FROM ("));
            push_part(qb, part);
            qb.push(") AS part");
            if i > 0 {
                // Outside the limited scan, so Postgres checks it before starting that scan.
                let before: Vec<String> = (0..i)
                    .map(|j| format!("(SELECT count(*) FROM p{j})"))
                    .collect();
                qb.push(format!(" WHERE {} < ", before.join(" + ")))
                    .push_bind(rows);
            }
            qb.push(")");
        }
        qb.push(" SELECT * FROM p0");
        for i in 1..parts.len() {
            qb.push(format!(" UNION ALL SELECT * FROM p{i}"));
        }
    }
}

/// ` ORDER BY … LIMIT `: a list's order, nearest first with `near` and no sort, the
/// trash's (`trash`) by when each went there.
fn push_order(
    qb: &mut QueryBuilder<Postgres>,
    base: &Base,
    sort: Option<&Sort>,
    near: Option<(&[String], f64, f64)>,
    trash: Option<bool>,
) {
    match near {
        Some((path, lng, lat)) => {
            qb.push(" ORDER BY ");
            push_distance(qb, &base.json, path, lng, lat);
            qb.push(" ASC NULLS LAST, id DESC LIMIT ");
        }
        None if trash.is_some() && sort.is_none() => {
            let direction = if trash == Some(true) { "ASC" } else { "DESC" };
            qb.push(format!(
                " ORDER BY deleted_at {direction}, id {direction} LIMIT "
            ));
        }
        None => match sort {
            Some(Sort {
                target: target @ Target::PublishAt { draft: Some(draft) },
                descending,
                ..
            }) => {
                // Others' pending publishes sort as none, so the order never shows them (P17).
                qb.push(" ORDER BY CASE WHEN ");
                match base.json == "data" {
                    // Mixed, a row is its draft exactly where `draft` reads it.
                    true => {
                        qb.push(format!("{}copy = 'draft'", base.columns));
                    }
                    false => {
                        qb.push("TRUE");
                        push_readable(qb, &base.columns, base.depth, draft);
                    }
                }
                let direction = if *descending { "DESC" } else { "ASC" };
                qb.push(format!(
                    " THEN {} END {direction} NULLS LAST, id DESC LIMIT ",
                    expr_in(target, base)
                ));
            }
            _ => {
                qb.push(format!(" ORDER BY {} LIMIT ", order_by_in(base, sort)));
            }
        },
    }
}

/// The documents of one collection that link to each of several parents: a join field.
pub struct JoinQuery<'a> {
    pub collection_id: Uuid,
    /// Matches `relations.field_path` for the linking field (see `tachyon_core::joins::on_pattern`).
    pub pattern: &'a str,
    pub filter: Option<&'a Filter>,
    pub sort: Option<&'a Sort>,
    pub limit: i64,
    pub offset: i64,
    pub count: bool,
    /// How the linking documents are read: the copy (each one's own, with a fallback),
    /// whose links are followed and `filter` judges, and who must have created them.
    pub read: &'a Readable,
}

#[derive(sqlx::FromRow)]
struct JoinedRow {
    parent: Uuid,
    #[sqlx(flatten)]
    doc: Document,
}

/// ` AND` the copy each document is read in links to `p.parent` through a path `pattern`
/// matches. `EXISTS`, so a document linking twice still counts once.
fn push_linked(qb: &mut QueryBuilder<Postgres>, pattern: &str) {
    qb.push(
        " AND EXISTS (SELECT 1 FROM relations r WHERE r.from_doc = documents.id \
         AND r.to_doc = p.parent AND r.copy = documents.copy AND r.tenant_id = ",
    )
    .push_bind(DEFAULT_TENANT)
    .push(" AND r.field_path ~ ")
    .push_bind(pattern.to_owned())
    .push(")");
}

/// `(…) AS documents`: the live documents of `collection_id` as `read` reads them, each
/// with its `data` (the copy read) and `copy` (which one, whose links count).
fn push_source(qb: &mut QueryBuilder<Postgres>, collection_id: Uuid, read: &Readable) {
    qb.push("(");
    for (i, (way, unless)) in ways(read).enumerate() {
        if i > 0 {
            qb.push(" UNION ALL ");
        }
        push_way(qb, collection_id, way, unless);
    }
    qb.push(") AS documents");
}

/// `SELECT …`: the live documents of `collection_id` read as `way` says, less those
/// `unless` reads, in `push_source`'s columns.
fn push_way(
    qb: &mut QueryBuilder<Postgres>,
    collection_id: Uuid,
    way: &Readable,
    unless: Option<&Readable>,
) {
    let (copy, updated) = (way.copy.as_str(), updated_at(way.copy));
    qb.push(format!(
        "SELECT id, status, created_at, {updated}, published_at, deleted_at, draft, \
         {copy} AS data, '{copy}'::text AS copy FROM documents WHERE tenant_id = "
    ))
    .push_bind(DEFAULT_TENANT)
    // A literal (not a bind) so the planner can match per-collection partial indexes.
    .push(format!(
        " AND collection_id = '{collection_id}' AND deleted_at IS NULL"
    ));
    if let Some(first) = unless {
        push_unreadable(qb, "", 0, first);
    }
    push_readable(qb, "", 0, way);
}

/// ` WHERE` a joined document matches the join's filter, in the copy it's read in, and
/// links to the parent.
fn push_join_where(qb: &mut QueryBuilder<Postgres>, q: &JoinQuery<'_>, data: &Base) {
    qb.push(" WHERE TRUE");
    if let Some(f) = q.filter {
        qb.push(" AND ");
        push_filter_in(qb, f, data);
    }
    push_linked(qb, q.pattern);
}

/// One page of linking documents for every parent, in one query: a `LATERAL` subquery
/// pages each parent's documents on its own. Every parent gets an entry, empty or not.
pub async fn joined(
    pool: &PgPool,
    parents: &[Uuid],
    q: &JoinQuery<'_>,
) -> Result<HashMap<Uuid, Page>, DbError> {
    // Each parent once, or `unnest` would answer it twice into the same page.
    let mut unique = parents.to_vec();
    unique.sort_unstable();
    unique.dedup();
    let parents = unique.as_slice();
    let mut out: HashMap<Uuid, Page> = parents
        .iter()
        .map(|p| {
            let page = Page {
                docs: Vec::new(),
                total: None,
                next: None,
                has_more: false,
                fallback: HashSet::new(),
            };
            (*p, page)
        })
        .collect();
    if parents.is_empty() {
        return Ok(out);
    }
    let data = Base {
        json: "data".into(),
        columns: String::new(),
        depth: 0,
    };
    let order = order_by_in(&data, q.sort);
    let mut qb = QueryBuilder::<Postgres>::new(
        "SELECT p.parent, d.id, d.status, d.created_at, d.updated_at, d.published_at, d.data \
         FROM unnest(",
    );
    qb.push_bind(parents.to_vec())
        .push(format!(
            "::uuid[]) AS p(parent) CROSS JOIN LATERAL (SELECT id, {} AS status, \
             created_at, updated_at, {PUBLISHED_AT}, data, ",
            status_expr("")
        ))
        .push(format!("row_number() OVER (ORDER BY {order}) AS n FROM "));
    push_source(&mut qb, q.collection_id, q.read);
    push_join_where(&mut qb, q, &data);
    qb.push(format!(" ORDER BY {order} LIMIT "))
        .push_bind(q.limit.saturating_add(1))
        .push(" OFFSET ")
        .push_bind(q.offset)
        .push(") AS d ORDER BY p.parent, d.n");
    let rows: Vec<JoinedRow> = qb.build_query_as().fetch_all(pool).await?;
    let limit = usize::try_from(q.limit).unwrap_or(usize::MAX);
    for row in rows {
        if let Some(page) = out.get_mut(&row.parent) {
            if page.docs.len() < limit {
                page.docs.push(row.doc);
            } else {
                page.has_more = true;
            }
        }
    }

    if q.count {
        let mut qb = QueryBuilder::<Postgres>::new("SELECT p.parent, (SELECT count(*) FROM ");
        push_source(&mut qb, q.collection_id, q.read);
        push_join_where(&mut qb, q, &data);
        qb.push(") FROM unnest(")
            .push_bind(parents.to_vec())
            .push("::uuid[]) AS p(parent)");
        let counts: Vec<(Uuid, i64)> = qb.build_query_as().fetch_all(pool).await?;
        for (parent, total) in counts {
            if let Some(page) = out.get_mut(&parent) {
                page.total = Some(total);
            }
        }
    }
    Ok(out)
}

#[derive(sqlx::FromRow)]
struct ReadableRow {
    collection_id: Uuid,
    #[sqlx(flatten)]
    doc: Document,
}

/// Live documents with these IDs, keeping only what the caller may read. `read` maps each
/// readable collection's ID to how they read it, which also picks the copy returned;
/// documents in any other collection don't come back.
pub async fn get_many_readable(
    pool: &PgPool,
    ids: &[Uuid],
    read: &HashMap<Uuid, Readable>,
) -> Result<Vec<(Uuid, Document)>, DbError> {
    get_many_matching(pool, ids, read, None).await
}

/// Who may see a link to a document: how they read it, published and draft (see
/// `references_readable`).
pub struct LinkReads<'a> {
    pub published: &'a HashMap<Uuid, Readable>,
    pub drafts: &'a HashMap<Uuid, Readable>,
}

/// A link path with every list index as `0`, in SQL (see `path_shape`).
const SHAPE: &str = r"regexp_replace(rel.field_path, '(^|\.)[0-9]+(?=\.|$)', '\10', 'g')";

/// ` FROM … WHERE … ORDER BY …`: the links to document `to` from other live documents,
/// newest linking document first, then by path and copy, that `read` lets the caller see
/// and that aren't at or inside a `hidden` (collection slug, `path_shape`) pair.
fn push_references(
    qb: &mut QueryBuilder<Postgres>,
    to: Uuid,
    read: &LinkReads<'_>,
    hidden: &[(String, String)],
    after: Option<&Reference>,
) {
    qb.push(
        " FROM relations rel JOIN documents src ON src.id = rel.from_doc \
         JOIN collections col ON col.id = src.collection_id WHERE src.tenant_id = ",
    )
    .push_bind(DEFAULT_TENANT)
    .push(" AND rel.to_doc = ")
    .push_bind(to)
    .push(" AND rel.from_doc <> ")
    .push_bind(to)
    .push(" AND src.deleted_at IS NULL AND (FALSE");
    for (copy, read) in [
        (DocCopy::Published, read.published),
        (DocCopy::Draft, read.drafts),
    ] {
        // Sorted, so the same maps always build the same SQL text.
        let mut read: Vec<_> = read.iter().collect();
        read.sort_unstable_by_key(|(id, _)| **id);
        qb.push(format!(" OR (rel.copy = '{}' AND (FALSE", copy.as_str()));
        for (collection_id, r) in read {
            for (way, unless) in ways(r) {
                qb.push(" OR (src.collection_id = ")
                    .push_bind(*collection_id);
                if let Some(first) = unless {
                    push_unreadable(qb, "src.", 0, first);
                }
                push_readable(qb, "src.", 0, way);
                qb.push(")");
            }
        }
        qb.push("))");
    }
    qb.push(")");
    if !hidden.is_empty() {
        let (slugs, shapes): (Vec<String>, Vec<String>) = hidden.iter().cloned().unzip();
        // What's inside each shape too, by a LIKE pattern with its metacharacters escaped.
        let inside: Vec<String> = shapes
            .iter()
            .map(|s| format!("{}.%", escape_like(s)))
            .collect();
        qb.push(" AND NOT EXISTS (SELECT 1 FROM unnest(")
            .push_bind(slugs)
            .push("::text[], ")
            .push_bind(shapes)
            .push("::text[], ")
            .push_bind(inside)
            .push(format!(
                "::text[]) AS h(slug, shape, inside) WHERE h.slug = col.slug \
                 AND ({SHAPE} = h.shape OR {SHAPE} LIKE h.inside))"
            ));
    }
    if let Some(r) = after {
        // The `<=` says the same as the OR after it, but as an index bound, so a batch
        // starts where the last ended rather than reading again from the top.
        qb.push(" AND rel.from_doc <= ")
            .push_bind(r.id)
            .push(" AND (rel.from_doc < ")
            .push_bind(r.id)
            .push(" OR rel.from_doc = ")
            .push_bind(r.id)
            .push(" AND (rel.field_path, rel.copy) > (")
            .push_bind(r.path.clone())
            .push(", ")
            .push_bind(r.copy.as_str())
            .push("))");
    }
    // `from_doc` rather than `src.id`, so the `(to_doc, from_doc)` index gives the order.
    qb.push(" ORDER BY rel.from_doc DESC, rel.field_path, rel.copy");
}

/// A read-only transaction whose every query sees one snapshot, so what an earlier query
/// found still holds for a later one. End it with `roll_back` once read: while it's open, a
/// concurrent index build waits for it.
pub async fn snapshot(pool: &PgPool) -> Result<sqlx::Transaction<'static, Postgres>, DbError> {
    #[expect(
        clippy::disallowed_methods,
        reason = "hands its caller a snapshot, which the caller ends with `roll_back`"
    )]
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

/// A page of the links to document `to` (see `push_references`), keeping only what the
/// caller may see: a link held in a published copy where `read.published` reads that
/// document, in a draft where `read.drafts` does (as `get_many_readable` judges either),
/// and never one at or inside a `hidden` (collection slug, `path_shape`) pair. A rich
/// text link's index in its path counts links the caller can't see too. The database
/// pages, so a document with millions of links costs a page; `true` when another page
/// follows.
pub async fn references_readable(
    db: impl sqlx::PgExecutor<'_>,
    to: Uuid,
    read: &LinkReads<'_>,
    hidden: &[(String, String)],
    limit: i64,
    offset: i64,
) -> Result<(Vec<Reference>, bool), DbError> {
    let mut qb = QueryBuilder::<Postgres>::new(REFERENCE);
    push_references(&mut qb, to, read, hidden, None);
    qb.push(" LIMIT ")
        .push_bind(limit.saturating_add(1))
        .push(" OFFSET ")
        .push_bind(offset);
    let mut refs = fetch_references(db, qb).await?;
    let more = refs.len() as i64 > limit;
    refs.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    Ok((refs, more))
}

/// Up to `limit` of the links `references_readable` lists, from just past `after` (from
/// the first, without it): a scan's next batch.
pub async fn references_after(
    db: impl sqlx::PgExecutor<'_>,
    to: Uuid,
    read: &LinkReads<'_>,
    hidden: &[(String, String)],
    after: Option<&Reference>,
    limit: i64,
) -> Result<Vec<Reference>, DbError> {
    let mut qb = QueryBuilder::<Postgres>::new(REFERENCE);
    push_references(&mut qb, to, read, hidden, after);
    qb.push(" LIMIT ").push_bind(limit);
    fetch_references(db, qb).await
}

const REFERENCE: &str = "SELECT col.slug, rel.from_doc, rel.field_path, rel.copy";

async fn fetch_references(
    db: impl sqlx::PgExecutor<'_>,
    mut qb: QueryBuilder<Postgres>,
) -> Result<Vec<Reference>, DbError> {
    let rows: Vec<(String, Uuid, String, String)> = qb.build_query_as().fetch_all(db).await?;
    rows.into_iter()
        .map(|(collection, id, path, copy)| {
            Ok(Reference {
                collection,
                id,
                path,
                copy: DocCopy::parse(&copy).ok_or_else(|| {
                    DbError::Sqlx(sqlx::Error::Decode(
                        format!("unknown document copy `{copy}`").into(),
                    ))
                })?,
            })
        })
        .collect()
}

/// A link path with every list index as `0` (`links.3.author` is `links.0.author`): what
/// a field read rule judges, since it reads every row of a list alike.
pub fn path_shape(path: &str) -> String {
    path.split('.')
        .map(
            |s| match !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) {
                true => "0",
                false => s,
            },
        )
        .collect::<Vec<_>>()
        .join(".")
}

/// Locks the live documents with these IDs `FOR SHARE`, in ID order, until the
/// transaction ends: what a write checks them against can't change under it.
pub async fn lock_shared(conn: &mut PgConnection, ids: &[Uuid]) -> Result<(), DbError> {
    sqlx::query_scalar!(
        "SELECT id FROM documents WHERE tenant_id = $1 AND id = ANY($2) AND deleted_at IS NULL
         ORDER BY id FOR SHARE",
        DEFAULT_TENANT,
        ids
    )
    .fetch_all(conn)
    .await?;
    Ok(())
}

/// `get_many_readable`, keeping only documents whose copy read matches `filter` as well,
/// read through `db`: the pool, or a transaction's connection.
pub async fn get_many_matching(
    db: impl sqlx::PgExecutor<'_>,
    ids: &[Uuid],
    read: &HashMap<Uuid, Readable>,
    filter: Option<&Filter>,
) -> Result<Vec<(Uuid, Document)>, DbError> {
    let mut qb = many_matching(ids, read, filter, |copy| {
        format!(
            "SELECT id, collection_id, {} AS status, created_at, {}, {PUBLISHED_AT}, {} AS data",
            status_expr(""),
            updated_at(copy),
            copy.as_str()
        )
    });
    let rows: Vec<ReadableRow> = qb.build_query_as().fetch_all(db).await?;
    Ok(rows.into_iter().map(|r| (r.collection_id, r.doc)).collect())
}

/// The IDs `get_many_readable` would return documents for, without reading the documents.
pub async fn readable_ids(
    db: impl sqlx::PgExecutor<'_>,
    ids: &[Uuid],
    read: &HashMap<Uuid, Readable>,
) -> Result<Vec<Uuid>, DbError> {
    let mut qb = many_matching(ids, read, None, |_| "SELECT id".to_owned());
    Ok(qb.build_query_scalar().fetch_all(db).await?)
}

/// `get_many_matching`'s query, each copy's half opening with `select(copy)`.
fn many_matching(
    ids: &[Uuid],
    read: &HashMap<Uuid, Readable>,
    filter: Option<&Filter>,
    select: impl Fn(DocCopy) -> String,
) -> QueryBuilder<Postgres> {
    // Sorted, so the same map always builds the same SQL text (and reuses its statement).
    let mut read: Vec<_> = read.iter().collect();
    read.sort_unstable_by_key(|(id, _)| **id);
    // One half per copy, each row in exactly one: a fallback only takes rows the way
    // before it can't read.
    let mut qb = QueryBuilder::<Postgres>::new("");
    for (i, copy) in [DocCopy::Published, DocCopy::Draft].into_iter().enumerate() {
        if i > 0 {
            qb.push(" UNION ALL ");
        }
        qb.push(select(copy))
            .push(" FROM documents WHERE tenant_id = ")
            .push_bind(DEFAULT_TENANT)
            .push(" AND id = ANY(")
            .push_bind(ids.to_vec())
            .push(") AND deleted_at IS NULL AND (FALSE");
        for (collection_id, r) in &read {
            for (way, unless) in ways(r).filter(|(way, _)| way.copy == copy) {
                qb.push(" OR (collection_id = ").push_bind(**collection_id);
                if let Some(first) = unless {
                    push_unreadable(&mut qb, "", 0, first);
                }
                push_readable(&mut qb, "", 0, way);
                if let Some(f) = filter {
                    qb.push(" AND ");
                    push_filter_in(&mut qb, f, &copy_base("", 0, copy));
                }
                qb.push(")");
            }
        }
        qb.push(")");
    }
    qb
}

/// The IDs of up to two live documents of `collection_id` readable as `read` (its
/// fallback too) whose top-level text field `field`, in the copy each is read in, is one of
/// `slugs`, by slug. Two settles that a slug is ambiguous, so no more are looked for, and
/// only IDs come back.
pub async fn by_slug(
    db: impl sqlx::PgExecutor<'_>,
    collection_id: Uuid,
    field: &str,
    slugs: &[String],
    read: &Readable,
) -> Result<HashMap<String, std::collections::HashSet<Uuid>>, DbError> {
    let path = [field.to_owned()];
    let mut qb = QueryBuilder::<Postgres>::new("SELECT s.want, m.id FROM unnest(");
    qb.push_bind(slugs.to_vec())
        .push(
            "::text[]) AS s(want) CROSS JOIN LATERAL (SELECT id FROM documents WHERE tenant_id = ",
        )
        .push_bind(DEFAULT_TENANT)
        .push(" AND collection_id = ")
        .push_bind(collection_id)
        .push(" AND deleted_at IS NULL AND (FALSE");
    for (way, unless) in ways(read) {
        qb.push(" OR (");
        qb.push(field_expr_for(way.copy, &path, ValueKind::Text))
            .push(" = s.want");
        if let Some(first) = unless {
            push_unreadable(&mut qb, "", 0, first);
        }
        push_readable(&mut qb, "", 0, way);
        qb.push(")");
    }
    qb.push(") LIMIT 2) m");
    let rows: Vec<(String, Uuid)> = qb.build_query_as().fetch_all(db).await?;
    let mut out: HashMap<String, std::collections::HashSet<Uuid>> = HashMap::new();
    for (slug, id) in rows {
        out.entry(slug).or_default().insert(id);
    }
    Ok(out)
}

/// Whether document `id`'s `copy` matches `filter`. Run after locking the row, this
/// judges the version the rest of the transaction writes over.
pub(crate) async fn matches(
    conn: &mut sqlx::PgConnection,
    id: Uuid,
    copy: DocCopy,
    filter: &Filter,
) -> Result<bool, DbError> {
    let mut qb =
        QueryBuilder::<Postgres>::new("SELECT EXISTS (SELECT 1 FROM documents WHERE tenant_id = ");
    // The caller has locked the row, live or in the trash, so only the filter is judged.
    qb.push_bind(DEFAULT_TENANT)
        .push(" AND id = ")
        .push_bind(id);
    push_copy(&mut qb, "", copy, None);
    qb.push(" AND ");
    push_filter(&mut qb, copy, filter);
    qb.push(")");
    Ok(qb.build_query_scalar().fetch_one(conn).await?)
}

/// Locks the trashed documents of `collection_id` that `read` reaches (its copy, owner and
/// filter; no fallback), or only `id` among them, for a restore or a purge inside `conn`'s
/// transaction, and returns their IDs. The collection is locked first, as every write
/// locks it, and must still be at `schema_version`.
pub async fn lock_trash_in(
    conn: &mut sqlx::PgConnection,
    collection_id: Uuid,
    schema_version: i32,
    read: &Readable,
    id: Option<Uuid>,
) -> Result<Vec<Uuid>, DbError> {
    crate::documents::check_schema(&mut *conn, collection_id, schema_version).await?;
    let mut qb = QueryBuilder::<Postgres>::new("SELECT id");
    push_trash_where(&mut qb, collection_id, read, id);
    qb.push(" ORDER BY id FOR UPDATE");
    Ok(qb.build_query_scalar().fetch_all(conn).await?)
}

/// Locks up to `limit` documents of `collection_id` that went to the trash more than
/// `older_than_days` days ago, in id order, whoever may reach them: the system sweep's
/// share of the trash. Rows another transaction holds, such as a restore under way, are
/// passed over, and so is each of `skip`.
pub async fn lock_old_trash_in(
    conn: &mut sqlx::PgConnection,
    collection_id: Uuid,
    schema_version: i32,
    older_than_days: i32,
    limit: i64,
    skip: &[Uuid],
) -> Result<Vec<Uuid>, DbError> {
    crate::documents::check_schema(&mut *conn, collection_id, schema_version).await?;
    Ok(sqlx::query_scalar!(
        "SELECT id FROM documents
         WHERE tenant_id = $1 AND collection_id = $2 AND deleted_at IS NOT NULL
           AND deleted_at < now() - make_interval(days => $3) AND id <> ALL($5)
         ORDER BY id LIMIT $4 FOR UPDATE SKIP LOCKED",
        DEFAULT_TENANT,
        collection_id,
        older_than_days,
        limit,
        skip,
    )
    .fetch_all(conn)
    .await?)
}

/// `lock_trash_in`, as a plain read that locks nothing: whether `read` reaches trashed
/// document `id` of `collection_id`.
pub async fn in_trash(
    conn: &mut sqlx::PgConnection,
    collection_id: Uuid,
    read: &Readable,
    id: Uuid,
) -> Result<bool, DbError> {
    let mut qb = QueryBuilder::<Postgres>::new("SELECT EXISTS (");
    qb.push("SELECT id");
    push_trash_where(&mut qb, collection_id, read, Some(id));
    qb.push(")");
    Ok(qb.build_query_scalar().fetch_one(conn).await?)
}

fn push_trash_where(
    qb: &mut QueryBuilder<Postgres>,
    collection_id: Uuid,
    read: &Readable,
    id: Option<Uuid>,
) {
    push_from(
        qb,
        &Scope {
            collection_id,
            read,
            filter: None,
            trashed: true,
            pending: false,
        },
    );
    if let Some(id) = id {
        qb.push(" AND id = ").push_bind(id);
    }
}

/// Rows after `cursor` in `ORDER BY e <dir> [NULLS LAST], id DESC` order, written so an
/// index in that order can start at the cursor. Descending, the tie-break runs the same
/// way, so a row comparison seeks straight there; ascending it doesn't, so the index seeks
/// to the value and only the ties before the cursor are filtered. Rows without a value
/// follow only from a cursor among them: otherwise `null_tail` reads them.
fn push_after(
    qb: &mut QueryBuilder<Postgres>,
    sort: Option<&Sort>,
    e: &str,
    descending: bool,
    cursor: &Cursor,
) {
    let Some(sort) = sort else {
        qb.push("id < ").push_bind(cursor.id);
        return;
    };
    let Some(v) = &cursor.value else {
        qb.push("(")
            .push(e)
            .push(" IS NULL AND id < ")
            .push_bind(cursor.id)
            .push(")");
        return;
    };
    if sort.target == Target::Id {
        // `ORDER BY id <dir>`: the value is the id.
        qb.push(if descending { "id < " } else { "id > " });
        bind(qb, &sort.target, v);
    } else if descending {
        qb.push("(").push(e).push(", id) < (");
        bind(qb, &sort.target, v);
        qb.push(", ").push_bind(cursor.id).push(")");
    } else {
        qb.push("(").push(e).push(" >= ");
        bind(qb, &sort.target, v);
        qb.push(" AND (").push(e).push(" > ");
        bind(qb, &sort.target, v);
        qb.push(" OR id < ").push_bind(cursor.id).push("))");
    }
}

/// Whether a cursor page splits into the cursor's tie run and the values after it
/// (`Part::Ties`, `Part::Values`). Ascending, the newest-first tie-break runs against the
/// value, so one condition would filter the cursor's ties. Split where an index serves
/// both parts; with none, each part would be another scan of the collection. Never in the
/// trash (`trash`), which no sort index covers: they're all of live documents.
fn splits(sort: Option<&Sort>, cursor: &Cursor, trash: Option<bool>) -> bool {
    trash.is_none() && sort.is_some_and(|s| !s.descending && s.indexed) && cursor.value.is_some()
}

/// The rows without a value, which follow every row with one (NULLS LAST): after a cursor
/// with a value on a field, the condition that reads them. Built-in columns are never NULL.
fn null_tail(sort: Option<&Sort>, e: &str, cursor: &Cursor) -> Option<String> {
    match (&sort?.target, &cursor.value) {
        (Target::Field { .. }, Some(_)) => Some(format!("{e} IS NULL")),
        _ => None,
    }
}

/// Where `doc` sits in `sort`'s order; for a field, from `key`, its value read the way the
/// sort reads it.
fn sort_value(sort: Option<&Sort>, doc: &Document, key: Option<String>) -> Option<Scalar> {
    match &sort?.target {
        Target::Via { .. } | Target::Row { .. } | Target::PublishAt { .. } => None,
        Target::Id => Some(Scalar::Text(doc.id.to_string())),
        Target::Status => Some(Scalar::Text(doc.status.clone())),
        Target::CreatedAt => doc.created_at.format(&Rfc3339).ok().map(Scalar::Text),
        Target::UpdatedAt => doc.updated_at.format(&Rfc3339).ok().map(Scalar::Text),
        Target::Field { kind, .. } => {
            let key = key?;
            // A number stays Postgres's own numeric text, exact where an f64 would round.
            Some(match kind {
                ValueKind::Boolean => Scalar::Bool(key == "true"),
                _ => Scalar::Text(key),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn matches_judges_the_copy_named(pool: PgPool) {
        let schema: tachyon_core::CollectionSchema = serde_json::from_value(json!({
            "slug": "posts", "versions": {"drafts": true},
            "fields": [{"name": "title", "type": "text"}]
        }))
        .unwrap();
        let c = crate::collections::create(&pool, &schema).await.unwrap().id;
        let data = json!({"title": "Live"}).as_object().unwrap().clone();
        let id =
            crate::documents::insert(&pool, c, 1, None, &crate::documents::Prepared::plain(data))
                .await
                .unwrap()
                .id;
        sqlx::query("UPDATE documents SET draft = '{\"title\": \"Edited\"}' WHERE id = $1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        let title = |t: &str| {
            let raw =
                tachyon_core::query::parse_query(&format!("where[title][equals]={t}")).unwrap();
            tachyon_core::query::parse_filter(&schema.fields, &raw["where"]).unwrap()
        };
        let mut conn = pool.acquire().await.unwrap();
        for (copy, yes, no) in [
            (DocCopy::Draft, "Edited", "Live"),
            (DocCopy::Published, "Live", "Edited"),
        ] {
            assert!(
                matches(&mut conn, id, copy, &title(yes)).await.unwrap(),
                "{copy:?}"
            );
            assert!(
                !matches(&mut conn, id, copy, &title(no)).await.unwrap(),
                "{copy:?}"
            );
        }
        // A copy that isn't there matches nothing.
        sqlx::query("UPDATE documents SET draft = NULL WHERE id = $1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        let any = Filter::All(Vec::new());
        assert!(!matches(&mut conn, id, DocCopy::Draft, &any).await.unwrap());
    }

    #[test]
    fn built_in_sorts_match_their_indexes() {
        // NOT NULL columns get no NULLS LAST, so Postgres can walk the (…, id DESC) index.
        assert_eq!(order_by_in(&Base::top(DocCopy::Published), None), "id DESC");
        let created = Sort {
            target: Target::CreatedAt,
            descending: false,
            indexed: false,
        };
        assert_eq!(
            order_by_in(&Base::top(DocCopy::Published), Some(&created)),
            "created_at ASC, id DESC"
        );
        let price = Sort {
            target: Target::Field {
                path: vec!["price".into()],
                kind: ValueKind::Number,
            },
            descending: true,
            indexed: true,
        };
        assert_eq!(
            order_by_in(&Base::top(DocCopy::Published), Some(&price)),
            "(CASE WHEN jsonb_typeof(published #> '{price}') = 'number' THEN (published #>> '{price}')::numeric END) DESC NULLS LAST, id DESC"
        );
    }
}
