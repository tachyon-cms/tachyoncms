//! The jobs routes: what whoever manages users may see of the jobs queue.

use serde_json::{Map, Value, json};
use tachyon_core::access::path_readable;
use tachyon_db::collections::Collection;

use crate::access::Access;
use crate::jobs::Code;

/// The keys of a kept problem anyone shown the job may see: the rest (`detail`, `preview`,
/// `referrers` and the like) can carry values no field rule checks here.
const SHOWN: [&str; 4] = ["type", "title", "status", "code"];

/// What `viewer` may see of a job's failure: `None` without a code, else the code, and for
/// a refusal (`invalid`, `refused`) of a job on `c` the problem kept in `result`, cut down
/// to `SHOWN` and its `errors`. An error about a field of `c` they can't read through every
/// field on its way, or one `c` doesn't have, is left out and counted in `hiddenErrors`,
/// when there are any; one with no path is left out uncounted. A job on no collection shows
/// its code alone. `last_error` is free text for operators: never pass it.
///
/// `c` comes only from the job's `collection_id`, and only when `viewer` can read the job's
/// document (`ReadDrafts` and its row rule): for one they can't read, or one trashed or
/// deleted, pass `None`.
#[allow(dead_code)] // Step 11's jobs routes call it.
pub(crate) fn error_json(
    code: Option<&str>,
    result: Option<&Value>,
    viewer: &Access,
    c: Option<&Collection>,
) -> Option<Value> {
    let code = code?;
    let mut out = json!({ "code": code });
    let refusal = [Code::Invalid, Code::Refused]
        .map(Code::as_str)
        .contains(&code);
    let (true, Some(c), Some(kept)) = (
        refusal,
        c,
        result
            .and_then(|r| r.get("problem"))
            .and_then(Value::as_object),
    ) else {
        return Some(out);
    };
    let mut problem: Map<String, Value> = SHOWN
        .iter()
        .filter_map(|&k| Some((k.to_owned(), kept.get(k)?.clone())))
        .collect();
    if let Some(errors) = kept.get("errors").and_then(Value::as_array) {
        let caller = viewer.caller();
        let mut hidden = 0;
        let shown: Vec<Value> = errors
            .iter()
            .filter(|e| match e.get("path").and_then(Value::as_str) {
                None | Some("") => false,
                Some(path) if path_readable(c.schema.data(), path, &caller) => true,
                Some(_) => {
                    hidden += 1;
                    false
                }
            })
            .cloned()
            .collect();
        problem.insert("errors".into(), shown.into());
        if hidden > 0 {
            problem.insert("hiddenErrors".into(), hidden.into());
        }
    }
    out["problem"] = problem.into();
    Some(out)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sqlx::PgPool;
    use tachyon_core::auth::{Abilities, Content};
    use tachyon_db::auth::{Identity, NewAccount, create_account, ensure_users_collection};
    use tachyon_db::documents::{self, Prepared};
    use tachyon_db::jobs::{self, NewJob};
    use tachyon_db::versions::record_version;
    use tachyon_db::{DocCopy, collections};
    use uuid::Uuid;

    use super::*;
    use crate::AppState;
    use crate::access::Reach;
    use crate::auth::principal::Principal;
    use crate::jobs::{LEASE, RunningJobs};
    use crate::schemas::Schemas;

    fn app_state(pool: &PgPool, schemas: Schemas) -> AppState {
        AppState {
            limits: Default::default(),
            pool: pool.clone(),
            schemas: Arc::new(schemas),
            auth: Arc::new(crate::auth::AuthState::new(Default::default()).unwrap()),
            inline_rows: crate::collections::INLINE_ROWS,
            media: Default::default(),
            live_preview: Default::default(),
            fetch: tachyon_media::fetch::SafeFetch::new(std::time::Duration::from_secs(1)).unwrap(),
            allow_id_on_create: false,
            admin: crate::admin::AdminState::unbuilt(),
        }
    }

    /// `role`, signed in, managing users as an Admin does.
    async fn viewer(state: &AppState, c: &Collection, role: &str) -> Access {
        let principal = Principal::User {
            identity: Identity {
                user_id: Uuid::now_v7(),
                role: role.into(),
                abilities: Abilities {
                    content: Content::All,
                    schemas: true,
                    users: true,
                },
            },
            session: Uuid::now_v7(),
            cookie: false,
        };
        Access::new(state, principal, Reach::From(c)).await.unwrap()
    }

    /// A `posts` collection whose `secret` only editors read, and an editor's scheduled
    /// publish of it that failed on `secret`'s validation, run to its end: the state, and
    /// the job's id.
    async fn failed_publish(pool: &PgPool) -> (AppState, Uuid) {
        let users = ensure_users_collection(pool).await.unwrap();
        let new = NewAccount {
            email: "ed@example.com",
            name: "Ed",
            password_hash: "x",
            role: "editor",
        };
        let ed = create_account(pool, &users, &new, None).await.unwrap();
        let posts = json!({"slug": "posts", "versions": {"drafts": true}, "fields": [
            {"name": "title", "type": "text"},
            {"name": "secret", "type": "text", "access": {"read": {"role": "editor"}}}
        ]});
        collections::create(pool, &serde_json::from_value(posts).unwrap())
            .await
            .unwrap();
        let state = app_state(pool, Schemas::load(pool).await.unwrap());
        let c = state.schemas.get("posts").unwrap();
        let mut conn = pool.acquire().await.unwrap();
        let data = json!({"title": "Hi", "secret": "s"});
        let data = data.as_object().unwrap();
        let doc = documents::insert_in(
            &mut conn,
            c.id,
            c.schema_version,
            None,
            DocCopy::Draft,
            &Prepared::plain(data.clone()),
            Some(ed),
        )
        .await
        .unwrap();
        // A snapshot whose `secret` stopped being text, as no write since could leave it.
        let bad = json!({"title": "Hi", "secret": ["s"]});
        let version = record_version(
            &mut conn,
            doc.id,
            &c,
            DocCopy::Draft,
            bad.as_object().unwrap(),
            Some(ed),
        )
        .await
        .unwrap();
        let now = sqlx::query_scalar("SELECT now()")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        let job = NewJob {
            kind: "publish",
            document_id: Some(doc.id),
            collection_id: Some(c.id),
            payload: json!({"version": version.to_string()}),
            run_at: now,
            dedupe_key: None,
            created_by: Some(ed),
            key_id: None,
            max_attempts: Some(1),
        };
        let id = jobs::enqueue(&mut conn, &job).await.unwrap();
        let claimed = jobs::claim(pool, LEASE).await.unwrap().unwrap();
        assert_eq!(claimed.id, id);
        crate::jobs::run(&state, &RunningJobs::default(), claimed).await;
        (state, id)
    }

    async fn stored(pool: &PgPool, id: Uuid) -> (Option<String>, Option<Value>) {
        sqlx::query_as("SELECT error_code, result FROM jobs WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_hidden_fields_error_is_dropped_and_counted(pool: PgPool) {
        let (state, id) = failed_publish(&pool).await;
        let c = state.schemas.get("posts").unwrap();
        let (code, result) = stored(&pool, id).await;
        assert_eq!(code.as_deref(), Some("invalid"));
        let error = |viewer: &Access| {
            error_json(code.as_deref(), result.as_ref(), viewer, Some(&*c)).unwrap()
        };

        let manager = error(&viewer(&state, &c, "manager").await);
        assert_eq!(manager["code"], "invalid", "{manager}");
        assert_eq!(manager["problem"]["hiddenErrors"], 1, "{manager}");
        assert_eq!(manager["problem"]["errors"], json!([]), "{manager}");
        assert_eq!(manager["problem"]["status"], 422, "{manager}");
        assert!(!manager.to_string().contains("secret"), "{manager}");

        let editor = error(&viewer(&state, &c, "editor").await);
        assert_eq!(editor["problem"]["errors"][0]["path"], "secret", "{editor}");
        assert!(editor["problem"].get("hiddenErrors").is_none(), "{editor}");
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn last_error_never_reaches_error_json(pool: PgPool) {
        const CANARY: &str = "canary-91b2";
        let (state, id) = failed_publish(&pool).await;
        let c = state.schemas.get("posts").unwrap();
        sqlx::query("UPDATE jobs SET last_error = $2 WHERE id = $1")
            .bind(id)
            .bind(CANARY)
            .execute(&pool)
            .await
            .unwrap();
        let (code, result) = stored(&pool, id).await;
        for role in ["manager", "editor"] {
            let viewer = viewer(&state, &c, role).await;
            for c in [Some(&*c), None] {
                let out = error_json(code.as_deref(), result.as_ref(), &viewer, c).unwrap();
                assert!(!out.to_string().contains(CANARY), "{out}");
            }
        }
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn only_a_refusal_on_a_collection_shows_its_problem(pool: PgPool) {
        let posts = json!({"slug": "posts", "fields": [
            {"name": "title", "type": "text"},
            {"name": "seo", "type": "group", "fields": [
                {"name": "hidden", "type": "text", "access": {"read": false}},
                {"name": "shown", "type": "text"}
            ]},
            {"name": "rows", "type": "array", "fields": [
                {"name": "hidden", "type": "text", "access": {"read": false}},
                {"name": "shown", "type": "text"}
            ]},
            {"name": "locked", "type": "group", "access": {"read": false}, "fields": [
                {"name": "inner", "type": "text"}
            ]}
        ]});
        collections::create(&pool, &serde_json::from_value(posts).unwrap())
            .await
            .unwrap();
        let state = app_state(&pool, Schemas::load(&pool).await.unwrap());
        let c = state.schemas.get("posts").unwrap();
        let viewer = viewer(&state, &c, "manager").await;
        let error = |path: Value| json!({"path": path, "message": "is required"});
        let result = json!({"status": 422, "problem": {
            "title": "Validation failed", "status": 422, "detail": "d", "type": "t",
            "code": "invalid",
            "errors": [
                error(json!("title")),
                error(json!("seo.shown")),
                error(json!("rows.0.shown")),
                error(json!("seo.hidden")),
                error(json!("rows.0.hidden")),
                error(json!("locked.inner")),
                error(json!("nowhere")),
                error(json!("")),
                error(Value::Null),
            ]
        }});

        let out = error_json(Some("invalid"), Some(&result), &viewer, Some(&*c)).unwrap();
        let problem = &out["problem"];
        let paths: Vec<&str> = problem["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["path"].as_str().unwrap())
            .collect();
        assert_eq!(paths, ["title", "seo.shown", "rows.0.shown"], "{out}");
        // The two with no path are left out, but only fields they can't read count.
        assert_eq!(problem["hiddenErrors"], 4, "{out}");
        for key in ["title", "status", "type", "code"] {
            assert_eq!(problem[key], result["problem"][key], "{key}");
        }

        let none_hidden = json!({"status": 403, "problem": {"status": 403, "errors": [
            error(json!("title")), error(json!("")), error(Value::Null)
        ]}});
        let out = error_json(Some("refused"), Some(&none_hidden), &viewer, Some(&*c)).unwrap();
        assert_eq!(
            out,
            json!({"code": "refused", "problem": {"status": 403, "errors": [error(json!("title"))]}}),
            "no hiddenErrors for errors with no path"
        );

        assert_eq!(
            error_json(Some("invalid"), Some(&result), &viewer, None),
            Some(json!({"code": "invalid"})),
            "a job on no collection"
        );
        assert_eq!(
            error_json(Some("fault"), Some(&result), &viewer, Some(&*c)),
            Some(json!({"code": "fault"})),
            "not a refusal"
        );
        assert_eq!(error_json(None, Some(&result), &viewer, Some(&*c)), None);
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_kept_problem_shows_only_the_keys_a_viewer_may_see(pool: PgPool) {
        const CANARY: &str = "canary-5d1e";
        let posts = json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}]});
        collections::create(&pool, &serde_json::from_value(posts).unwrap())
            .await
            .unwrap();
        let state = app_state(&pool, Schemas::load(&pool).await.unwrap());
        let c = state.schemas.get("posts").unwrap();
        let viewer = viewer(&state, &c, "manager").await;
        let result = json!({"status": 409, "problem": {
            "type": "t", "title": "Conflict", "status": 409, "code": "linked",
            "detail": CANARY, "preview": {"title": CANARY}, "referrers": [CANARY],
            "fields": [CANARY], "documents": [CANARY], "requestId": CANARY,
        }});
        for code in ["refused", "invalid"] {
            let out = error_json(Some(code), Some(&result), &viewer, Some(&*c)).unwrap();
            assert_eq!(
                out,
                json!({"code": code, "problem":
                    {"type": "t", "title": "Conflict", "status": 409, "code": "linked"}}),
            );
            assert!(!out.to_string().contains(CANARY), "{out}");
        }
    }
}
