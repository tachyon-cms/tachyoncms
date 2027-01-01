//! Transfers (S2): a source file uploaded for import, or a file an export made, with its
//! record and ledger (`tachyon_db::transfers`), under `/api/admin/transfers`.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, Request, State};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Value, json};
use tachyon_core::FieldError;
use tachyon_core::auth::Action;
use tachyon_db::DEFAULT_TENANT;
use tachyon_db::transfers::{self, NewTransfer};
use tachyon_media::storage::{Storage, StorageError, Storages};
use uuid::Uuid;

use crate::access::{Access, Reach};
use crate::auth::principal::Principal;
use crate::import::read::{self, Format};
use crate::uploads::{Incoming, UploadBody};
use crate::{ApiError, AppState, ImportConfig};

/// Refuses `[import]` settings the server can't serve: a `batch_rows` outside 50 to 500,
/// or a `storage` that isn't configured.
pub(crate) fn check_config(c: &ImportConfig, storages: &Storages) -> Result<(), String> {
    if !ImportConfig::BATCH_ROWS.contains(&c.batch_rows) {
        return Err(format!(
            "import.batch_rows is {}; it has to be 50 to 500",
            c.batch_rows
        ));
    }
    if storages.get(c.storage_name()).is_none() {
        return Err(format!(
            "import.storage is `{}`, which isn't a configured storage",
            c.storage_name()
        ));
    }
    Ok(())
}

/// `POST /api/admin/transfers` query: the collection a CSV or JSON file goes into, none
/// for a WordPress export, and `kind`, which is `import` when sent.
#[derive(Debug, Deserialize)]
pub struct UploadQuery {
    collection: Option<String>,
    kind: Option<String>,
}

/// `POST /api/admin/transfers`: a source file, as a multipart `file` part, stored for an
/// import into `collection`. Rights are checked before a byte is spooled: `create` on the
/// collection, or an Admin (unscoped) for a WordPress export. The body may run to `[import]
/// max_file_size` and the uploads time limit. Answers 201 `{id, format, size, preview}`.
pub async fn upload(
    State(state): State<AppState>,
    principal: Principal,
    query: Result<Query<UploadQuery>, QueryRejection>,
    req: Request,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let Some(identity) = principal.identity() else {
        return Err(ApiError::Unauthorized("Sign in first.".into()));
    };
    let created_by = identity.user_id;
    let Query(q) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    if q.kind.as_deref().is_some_and(|k| k != "import") {
        return Err(ApiError::BadRequest(
            "`kind` is `import`; an export is made by its collection's export route".into(),
        ));
    }
    let c = match &q.collection {
        Some(slug) => Some(crate::documents::collection(&state, slug)?),
        None => None,
    };
    let reach = c.as_deref().map_or(Reach::Nothing, Reach::From);
    let access = Access::new(&state, principal, reach).await?;
    match &c {
        Some(c) => {
            access.scope(Action::Create, &c.schema.slug)?;
            if !access.may_create(c) {
                return Err(access.refuse());
            }
        }
        None if !access.unscoped_admin() => {
            return Err(ApiError::Forbidden(
                "Only an Admin can import a WordPress export.".into(),
            ));
        }
        None => {}
    }
    let storage = storage(&state)?;
    let cap = state.import.max_file_size;
    let body = UploadBody::read(req, Some(cap), &state.media.temp_dir)
        .await
        .map_err(|e| match e {
            ApiError::BodyTooLarge(_) => {
                ApiError::BodyTooLarge(format!("This file is larger than {cap} bytes."))
            }
            e => e,
        })?;
    let UploadBody::Upload {
        file: Incoming::Spooled(spool),
        ..
    } = body
    else {
        return Err(ApiError::BadRequest(
            "Send the file as a multipart `file` part.".into(),
        ));
    };
    let (path, head, into) = (
        spool.file.path().to_owned(),
        spool.head.clone(),
        c.is_some(),
    );
    let inspected = tokio::task::spawn_blocking(move || {
        let (format, gzip) = read::sniff(&head)?;
        let refuse = |message: &str| {
            Err(ApiError::Validation(vec![FieldError {
                path: "file".into(),
                message: message.into(),
            }]))
        };
        match (format, into) {
            (Format::Wxr, _) => return refuse("WordPress import isn't available yet."),
            (_, false) => return refuse("Choose a collection to import a CSV or JSON file into."),
            _ => {}
        }
        if gzip {
            read::check_gzip(&path, cap)?;
        }
        Ok::<_, ApiError>((format, read::preview(&path, format, gzip)?))
    });
    let (format, preview) = inspected
        .await
        .map_err(|e| ApiError::Internal(format!("a preview failed: {e}")))??;
    let id = Uuid::now_v7();
    let key = format!("_transfers/{DEFAULT_TENANT}/{id}");
    let internal = |e: StorageError| ApiError::Internal(format!("can't store a transfer: {e}"));
    let size = storage
        .put_file(&key, spool.file.path(), "application/octet-stream")
        .await
        .map_err(internal)?;
    let sha256 = spool
        .sha256
        .as_deref()
        .and_then(|h| hex::decode(h).ok())
        .unwrap_or_default();
    let filename = match spool.name.as_str() {
        "" => "upload",
        name => name,
    };
    let new = NewTransfer {
        id,
        kind: "import",
        format: format.as_str(),
        collection_id: c.as_ref().map(|c| c.id),
        storage: state.import.storage_name(),
        key: &key,
        filename,
        size: i64::try_from(size).unwrap_or(i64::MAX),
        sha256: &sha256,
        created_by,
        key_id: access.key_id(),
        keep_days: i32::try_from(state.import.keep_days).unwrap_or(i32::MAX),
    };
    if let Err(e) = transfers::insert(&state.pool, &new).await {
        if let Err(error) = storage.delete(&key).await {
            tracing::warn!(%error, key, "couldn't delete the file of a transfer that wasn't recorded");
        }
        return Err(e.into());
    }
    let answer = json!({"id": id, "format": format.as_str(), "size": size, "preview": preview});
    Ok((StatusCode::CREATED, Json(answer)))
}

/// The storage transfer files go to, refused when browsers can read it straight from the
/// bucket (`public_url`): a transfer file is read only through these routes.
fn storage(state: &AppState) -> Result<Arc<Storage>, ApiError> {
    let name = state.import.storage_name();
    let storage = state
        .media
        .storages
        .get(name)
        .ok_or_else(|| ApiError::Internal(format!("storage `{name}` isn't configured")))?;
    if storage.config().public_url.is_some() {
        return Err(ApiError::Unavailable(format!(
            "Imports can't be kept in storage `{name}`: it has a public_url, so its files are public. Set [import] storage to one without."
        )));
    }
    Ok(storage.clone())
}
