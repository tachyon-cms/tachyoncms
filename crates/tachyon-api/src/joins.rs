//! Filling join fields: the documents of another collection that link to each document read.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Map, Value, json};
use tachyon_core::CollectionKind;
use tachyon_core::joins::{JoinField, on_pattern};
use tachyon_core::query::{Filter, check_status, parse_filter_with, parse_sort};
use tachyon_core::select::{Select, project};
use tachyon_db::collections::Collection;
use tachyon_db::query::{self, JoinQuery, Readable};
use uuid::Uuid;

use crate::access::{Access, both};
use crate::params::{Format, JoinRequest, Joins};
use crate::populate::{
    Budget, Shapes, child_shape, fill_virtuals_each, json_size, populate, to_value,
};
use crate::{ApiError, AppState};

#[cfg(test)]
tokio::task_local! {
    /// How many join queries a request ran, so tests can check the batching.
    pub(crate) static JOIN_QUERIES: std::cell::Cell<usize>;
}

/// Writes `value` at a dotted path, making any group objects along the way.
fn set_at(doc: &mut Map<String, Value>, path: &str, value: Value) {
    let mut parts: Vec<&str> = path.split('.').collect();
    let last = parts.pop().expect("a path has a name");
    let mut obj = doc;
    for part in parts {
        let slot = obj
            .entry(part.to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        let Value::Object(inner) = slot else { return };
        obj = inner;
    }
    obj.insert(last.to_owned(), value);
}

fn empty(count: bool) -> Value {
    let mut v = json!({"docs": [], "hasNextPage": false});
    if count {
        v["totalDocs"] = 0.into();
    }
    v
}

/// What a join reads from, or `None` when its collection or linking field has gone since the
/// schema was saved, or the caller can't read that collection: then it comes back empty
/// rather than failing the read.
struct Plan {
    target: Arc<Collection>,
    pattern: String,
    filter: Option<Filter>,
    sort: Option<tachyon_core::query::Sort>,
    /// How the joined documents are read, the caller's read rules included.
    read: Readable,
}

// NOTE: the schema's `where` and `defaultSort` are parsed on every read; cache them on
// the collection if that shows up in a profile.
fn plan(state: &AppState, access: &Access, j: &JoinField, req: &mut JoinRequest) -> Option<Plan> {
    let target = state
        .schemas
        .get(&j.collection)
        .filter(|t| t.schema.kind == CollectionKind::Collection)?;
    let read = access.linked_of(&target)?;
    // Which documents link here through a field the caller can't read is hidden too.
    if !access.reads(&target, &j.on) {
        return None;
    }
    let pattern = on_pattern(target.schema.data(), &j.on)?;
    let schema_filter = match &j.r#where {
        Some(w) => {
            let lookup = |slug: &str| state.schemas.lookup(slug);
            // The schema's author wrote it, like an access rule, so it reads past the caller's rights.
            Some(
                parse_filter_with(target.schema.data(), &Value::Object(w.clone()), &lookup)
                    .ok()
                    // Refused at save; one stored another way, or whose target has since
                    // dropped drafts, joins nothing.
                    .filter(|f| match check_status(f, &target.schema) {
                        Ok(()) => true,
                        Err(e) => {
                            tracing::warn!("the join `{}` joins nothing: {e}", j.path);
                            false
                        }
                    })?
                    .unguarded(),
            )
        }
        None => None,
    };
    // The schema's filter and the caller's read rules (in `read`) always apply; a request
    // can only narrow them.
    let filter = both(schema_filter, req.filter.take());
    // A default sort on a field the caller can't read would rank what they can't see, so
    // they get the usual order instead.
    let sort = req.sort.take().or_else(|| {
        j.sort
            .as_deref()
            .and_then(|s| parse_sort(&access.readable_fields(&target), s).ok())
    });
    Some(Plan {
        target,
        pattern,
        filter,
        sort,
        read,
    })
}

/// The most documents one join field loads across a page of parents. A page of 100 asking
/// 100 each would load and populate 10,000, so each parent's limit is cut to its share
/// (never below 1); `hasNextPage` still says when there are more.
const MAX_JOINED: i64 = 1000;

/// Fills every join field `select` keeps, on documents of one or more collections: one
/// query per join field for the whole batch. Joined documents are populated objects,
/// shaped by `populate`/`defaultPopulate`, their own links filled to `depth - 1`; at depth 0
/// they're IDs. Each field loads at most `MAX_JOINED` documents in all. Every joined document,
/// and what's copied into it, is charged to `budget`, the answer's, before it goes in.
// Each argument is a separate part of the read's shape, passed straight through to populate.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn fill_joins(
    state: &AppState,
    access: &Access,
    items: &mut [(Value, Arc<Collection>)],
    select: Option<&Select>,
    joins: &Joins,
    depth: u8,
    shapes: &Shapes,
    format: Format,
    budget: &Budget,
) -> Result<(), ApiError> {
    let Joins::On(requests) = joins else {
        return Ok(());
    };
    let mut collections: Vec<Arc<Collection>> = Vec::new();
    for (_, c) in items.iter() {
        if !collections.iter().any(|seen| seen.id == c.id) {
            collections.push(c.clone());
        }
    }
    for c in collections {
        for j in c.schema.join_fields() {
            if select.is_some_and(|s| !s.keeps(&j.path)) || !access.reads(&c, &j.path) {
                continue;
            }
            let mut req = requests.get(&j.path).cloned().unwrap_or_default();
            // Parents of this collection, by position, with their IDs.
            let parents: Vec<(usize, Uuid)> = items
                .iter()
                .enumerate()
                .filter(|(_, (_, ic))| ic.id == c.id)
                .filter_map(|(i, (v, _))| Some((i, Uuid::try_parse(v.get("id")?.as_str()?).ok()?)))
                .collect();
            let count = req.count;
            let Some(plan) = plan(state, access, &j, &mut req) else {
                for (i, _) in &parents {
                    if let Some(doc) = items[*i].0.as_object_mut() {
                        set_at(doc, &j.path, empty(count));
                    }
                }
                continue;
            };
            let share = (MAX_JOINED / parents.len().max(1) as i64).max(1);
            let limit = req
                .limit
                .unwrap_or(i64::from(j.limit))
                .clamp(1, 100)
                .min(share);
            let offset = (req.page.unwrap_or(1) - 1).saturating_mul(limit);
            let ids: Vec<Uuid> = parents.iter().map(|(_, id)| *id).collect();
            let q = JoinQuery {
                collection_id: plan.target.id,
                pattern: &plan.pattern,
                filter: plan.filter.as_ref(),
                sort: plan.sort.as_ref(),
                limit,
                offset,
                count,
                read: &plan.read,
            };
            #[cfg(test)]
            let _ = JOIN_QUERIES.try_with(|n| n.set(n.get() + 1));
            let mut pages = query::joined(&state.pool, &ids, &q).await?;

            // Every joined document across all parents, filled and populated together.
            let mut owners = Vec::new();
            let mut joined = Vec::new();
            let mut meta = HashMap::new();
            for (i, id) in &parents {
                let page = pages.remove(id).unwrap_or(query::Page {
                    docs: Vec::new(),
                    total: Some(0),
                    next: None,
                    has_more: false,
                    fallback: Default::default(),
                });
                meta.insert(*i, (page.has_more, page.total));
                for doc in &page.docs {
                    owners.push(*i);
                    joined.push(if depth == 0 {
                        Value::String(doc.id.to_string())
                    } else {
                        let mut value = to_value(doc)?;
                        access.strip(&plan.target, &mut value);
                        budget.charge(json_size(&value))?;
                        value
                    });
                }
            }
            let values: Vec<Value> = if depth == 0 {
                joined
            } else {
                let shape = child_shape(&plan.target, shapes);
                let mut pairs: Vec<(Value, Arc<Collection>)> = joined
                    .into_iter()
                    .map(|v| (v, plan.target.clone()))
                    .collect();
                let selects = vec![shape.as_ref(); pairs.len()];
                fill_virtuals_each(state, access, &mut pairs, &selects, budget).await?;
                for (v, _) in &mut pairs {
                    if let (Some(s), Value::Object(doc)) = (&shape, v) {
                        project(s, doc);
                    }
                }
                populate(state, access, pairs, depth - 1, shapes, format, budget).await?
            };
            let mut by_owner: HashMap<usize, Vec<Value>> = HashMap::new();
            for (owner, v) in owners.into_iter().zip(values) {
                by_owner.entry(owner).or_default().push(v);
            }
            for (i, _) in &parents {
                let (has_more, total) = meta.get(i).copied().unwrap_or((false, None));
                let mut value = json!({
                    "docs": by_owner.remove(i).unwrap_or_default(),
                    "hasNextPage": has_more,
                });
                if let Some(total) = total.filter(|_| count) {
                    value["totalDocs"] = total.into();
                }
                if let Some(doc) = items[*i].0.as_object_mut() {
                    set_at(doc, &j.path, value);
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::JOIN_QUERIES;
    use axum::body::Body;
    use axum::http::Request;
    use serde_json::json;
    use sqlx::PgPool;
    use std::cell::Cell;
    use tower::ServiceExt;

    async fn call(app: &axum::Router, method: &str, uri: &str, body: serde_json::Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        assert!(res.status().is_success(), "{uri}: {}", res.status());
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn one_join_query_for_a_whole_page(pool: PgPool) {
        let app = crate::auth::admin_router(pool).await;
        call(
            &app,
            "POST",
            "/api/admin/collections",
            json!({"slug": "categories", "fields": [
                {"name": "name", "type": "text"}
            ]}),
        )
        .await;
        call(
            &app,
            "POST",
            "/api/admin/collections",
            json!({"slug": "posts", "fields": [
                {"name": "category", "type": "relationship", "relationTo": "categories"}
            ]}),
        )
        .await;
        call(
            &app,
            "PUT",
            "/api/admin/collections/categories",
            json!({"schema": {"slug": "categories", "fields": [
                {"name": "name", "type": "text"},
                {"name": "posts", "type": "join", "collection": "posts", "on": "category"}
            ]}}),
        )
        .await;
        for name in ["a", "b", "c", "d", "e"] {
            call(&app, "POST", "/api/categories", json!({"name": name})).await;
        }
        let queries = JOIN_QUERIES
            .scope(Cell::new(0), async {
                let req = Request::get("/api/categories").body(Body::empty()).unwrap();
                let res = app.clone().oneshot(req).await.unwrap();
                assert!(res.status().is_success());
                JOIN_QUERIES.with(Cell::get)
            })
            .await;
        assert_eq!(queries, 1, "five categories, one join field, one query");
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_big_page_gets_fewer_joined_documents_each(pool: PgPool) {
        let app = crate::auth::admin_router(pool).await;
        call(
            &app,
            "POST",
            "/api/admin/collections",
            json!({"slug": "categories", "fields": [{"name": "name", "type": "text"}]}),
        )
        .await;
        call(
            &app,
            "POST",
            "/api/admin/collections",
            json!({"slug": "posts", "fields": [
                {"name": "category", "type": "relationship", "relationTo": "categories"}
            ]}),
        )
        .await;
        call(
            &app,
            "PUT",
            "/api/admin/collections/categories",
            json!({"schema": {"slug": "categories", "fields": [
                {"name": "name", "type": "text"},
                {"name": "posts", "type": "join", "collection": "posts", "on": "category"}
            ]}}),
        )
        .await;
        let read = |uri: String| {
            let app = app.clone();
            async move {
                let res = app
                    .oneshot(Request::get(uri).body(Body::empty()).unwrap())
                    .await
                    .unwrap();
                assert!(res.status().is_success());
                let body = axum::body::to_bytes(res.into_body(), usize::MAX)
                    .await
                    .unwrap();
                serde_json::from_slice::<serde_json::Value>(&body).unwrap()
            }
        };
        for i in 0..11 {
            call(
                &app,
                "POST",
                "/api/categories",
                json!({"name": i.to_string()}),
            )
            .await;
        }
        let first = read("/api/categories?sort=name&limit=1".into()).await["docs"][0]["id"].clone();
        for _ in 0..92 {
            call(&app, "POST", "/api/posts", json!({"category": first})).await;
        }
        // 11 parents asking for 100 each could load 1,100; each gets 1,000 / 11 = 90.
        let page =
            read("/api/categories?sort=name&limit=11&depth=0&joins[posts][limit]=100".into()).await;
        let posts = &page["docs"][0]["posts"];
        assert_eq!(posts["docs"].as_array().unwrap().len(), 90);
        assert_eq!(posts["hasNextPage"], true);
        // A smaller page gets what it asked for.
        let page =
            read("/api/categories?sort=name&limit=1&depth=0&joins[posts][limit]=100".into()).await;
        assert_eq!(
            page["docs"][0]["posts"]["docs"].as_array().unwrap().len(),
            92
        );
    }
}
