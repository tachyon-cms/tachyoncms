//! The write core: a document create as a function of a connection, so a handler and a
//! caller holding its own transaction write the same way. Every read goes through the
//! connection it's given, so a write sees what that connection's transaction already wrote.
//!
//! A create has two halves: `prepare_create` (every read and check, nothing written, no
//! file stored) and `commit_create` (the writes, in the caller's transaction). A file, if
//! any, is stored between the two, outside any transaction, and given up by the caller if
//! the transaction doesn't commit.

use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use std::sync::Arc;
use time::OffsetDateTime;
use uuid::Uuid;

use tachyon_core::auth::Action;
use tachyon_core::merged;
use tachyon_core::validate::fill_caller;
use tachyon_db::collections::Collection;
use tachyon_db::documents::{self, Document, FileChange, Prepared};
use tachyon_db::{DbError, DocCopy};

use crate::access::Access;
use crate::documents::{mode_for, paused, record, sent_id, unique_error, unknown_first};
use crate::folders;
use crate::media_jobs::queue_sizes;
use crate::params::LockCheck;
use crate::populate::{
    Held, LinkTargets, Sent, check_links, filtered_links, from_markdown, link_targets, prepare,
};
use crate::uploads::{
    Checked, Incoming, Stored, file_writes, focal_of, or_give_up, persist, require_file, scope_of,
    server_fields, settle_server_set, with_fields,
};
use crate::{ApiError, AppState};

#[cfg(test)]
mod tests;

/// Who writes, and to which server.
pub(crate) struct WriteCtx<'a> {
    pub state: &'a AppState,
    pub access: &'a Access,
}

/// How a write is made. `copy` is the copy it writes, as `Access::write_copy` decides, so
/// there's no default for it.
pub(crate) struct WriteOpts {
    pub copy: DocCopy,
    #[expect(dead_code, reason = "the update path reads it")]
    pub skip_unchanged: bool,
    #[expect(dead_code, reason = "the update path reads it")]
    pub seen: Option<OffsetDateTime>,
    #[expect(dead_code, reason = "the WordPress import reads it")]
    pub owner: Option<Uuid>,
    #[expect(dead_code, reason = "the import reads it")]
    pub transfer: Option<Uuid>,
    /// Stores no file, and neither fetches a pasted URL nor claims a client's file.
    pub dry: bool,
    #[expect(dead_code, reason = "the update path reads it")]
    pub lock: Option<LockCheck>,
    #[expect(dead_code, reason = "the import reads it")]
    pub client_id: Option<Uuid>,
}

impl WriteOpts {
    /// A plain write of `copy`.
    pub(crate) fn new(copy: DocCopy) -> Self {
        Self {
            copy,
            skip_unchanged: false,
            seen: None,
            owner: None,
            transfer: None,
            dry: false,
            lock: None,
            client_id: None,
        }
    }
}

/// What a create writes: JSON, or a payload with a file.
pub(crate) use crate::uploads::UploadBody as Input;

/// A create judged without its file: every read before the file is looked at.
pub(crate) struct CreateJudged {
    c: Arc<Collection>,
    copy: DocCopy,
    dry: bool,
    body: Value,
    file: Option<Incoming>,
    sent: Option<Uuid>,
    moves: bool,
    targets: LinkTargets,
}

/// A create with its file checked, if it has one; nothing stored yet.
pub(crate) struct CreateChecked {
    judged: CreateJudged,
    checked: Option<Checked>,
}

/// A create ready to write: judged with what its file sets, every link checked.
pub(crate) struct CreateReady {
    judged: CreateJudged,
    checked: Option<Checked>,
    prepared: Prepared,
}

/// A document written, and the sizes job queued for its file, if any.
pub(crate) struct Written {
    pub doc: Document,
    pub sizes: Option<Uuid>,
}

/// Every read and check a create makes, through `conn`: nothing written, no file stored.
/// A file a client put in storage, claimed here, is given up if this refuses; after it
/// returns, the caller gives it up (`CreateReady::claimed`) if the write fails.
///
/// `conn` is held while a file is fetched, claimed or decoded, and a claim opens a second
/// pool connection of its own. So a caller with files (the handler, and the import's media)
/// runs the three steps itself, `judge_create`, `CreateJudged::checked` and
/// `CreateChecked::ready`, holding no connection across the middle one.
#[cfg_attr(not(test), expect(dead_code, reason = "the import calls it"))]
pub(crate) async fn prepare_create(
    conn: &mut PgConnection,
    ctx: &WriteCtx<'_>,
    c: &Arc<Collection>,
    input: Input,
    opts: &WriteOpts,
) -> Result<CreateReady, ApiError> {
    let checked = judge_create(Some(&mut *conn), ctx, c, input, opts)
        .await?
        .checked(ctx)
        .await?;
    let claimed = checked.claimed();
    let ready = checked.ready(Some(conn), ctx).await;
    or_give_up(ctx.state, claimed, ready).await
}

/// `prepare_create` up to its file: the body settled, its Markdown turned into links, its
/// field rules and the checks a paste gets before it's fetched. Reads through `conn`, or
/// the pool when `None`.
pub(crate) async fn judge_create(
    mut conn: Option<&mut PgConnection>,
    ctx: &WriteCtx<'_>,
    c: &Arc<Collection>,
    input: Input,
    opts: &WriteOpts,
) -> Result<CreateJudged, ApiError> {
    let WriteCtx { state, access } = *ctx;
    let (body, file) = match input {
        Input::Json(v) => (v, None),
        Input::Upload { payload, file } => (payload, Some(file)),
    };
    let mut body = body;
    let sent = sent_id(state, &mut body)?;
    let hide = |e, body: &Value| access.hide(c, e, Some(&merged(c.schema.data(), body, None)));
    let mut body = settle_server_set(c, &body, None).map_err(|e| hide(e, &body))?;
    folders::normalise(c, &mut body);
    let moves = folders::moves(c, &body);
    require_file(c, file.is_some())?;
    from_markdown(conn.as_deref_mut(), state, access, c, &mut body, None).await?;
    access.writes(c, &body, Action::Create, None)?;
    // Only once the client's own fields pass, so a `$user.id` field is never theirs to send.
    fill_caller(c.schema.data(), &mut body, access.user_id());
    if file.is_some() {
        unknown_first(access, c, &body, None)?;
    }
    let targets = link_targets(conn.as_deref_mut(), state, c).await?;
    let judged = CreateJudged {
        c: c.clone(),
        copy: opts.copy,
        dry: opts.dry,
        body,
        file,
        sent,
        moves,
        targets,
    };
    // A URL is fetched only for a write that could pass: judged first without what its file
    // sets, which no other field's rules depend on, and again with it below.
    // So a paste faulty both in its file and elsewhere is told the other fault first.
    if let Some(f) = &judged.file
        && f.pasted(c.schema.upload.as_ref())?
    {
        // Every file sets these, whatever its bytes: their field rules refuse it unfetched.
        let sets = json!({"filename": "", "mimeType": "", "filesize": 0});
        access.writes(c, &sets, Action::Create, None)?;
        let prepared = judged.judge(access, None)?;
        check_links(conn, state, access, c, &prepared, &Held::new()).await?;
    }
    Ok(judged)
}

impl CreateJudged {
    /// The body prepared as the document will be, with the server-set fields `fields` (the
    /// file's).
    fn judge(
        &self,
        access: &Access,
        fields: Option<&Map<String, Value>>,
    ) -> Result<Prepared, ApiError> {
        let c = &self.c;
        let hide = |e, body: &Value| access.hide(c, e, Some(&merged(c.schema.data(), body, None)));
        // The file is written too: field rules on what it sets apply to it.
        access.writes(c, &file_writes(fields, None), Action::Create, None)?;
        let input = with_fields(&self.body, fields);
        access
            .validate(c, mode_for(self.copy), &input, None)
            .map_err(ApiError::Validation)
            .and_then(|data| prepare(&self.targets, c, data, None))
            .map_err(|e| hide(e, &input))
    }

    /// Its file checked and decoded, once the write is allowed; reads no connection of the
    /// caller's, so none is held while a URL is fetched or an image decoded. A dry run
    /// fetches no URL and claims no client's file, which a claim would use up: it's judged
    /// without what the file sets, as a paste is before its fetch. A spooled file is checked.
    pub(crate) async fn checked(mut self, ctx: &WriteCtx<'_>) -> Result<CreateChecked, ApiError> {
        let file = self
            .file
            .take()
            .filter(|f| !self.dry || matches!(f, Incoming::Spooled(_)));
        let checked = match (&self.c.schema.upload, file) {
            (Some(u), Some(file)) => Some(
                file.checked(ctx.state, ctx.access, &self.c, u, None)
                    .await?,
            ),
            _ => None,
        };
        Ok(CreateChecked {
            judged: self,
            checked,
        })
    }
}

impl CreateChecked {
    /// The file a client put in storage, claimed above, to give up if the write is refused.
    pub(crate) fn claimed(&self) -> Option<Uuid> {
        self.checked.as_ref().and_then(Checked::claimed)
    }

    /// The rest of `prepare_create`, through `conn` (the pool when `None`): judged with what
    /// the file sets, its links checked, a taken id refused before a file is stored for it.
    pub(crate) async fn ready(
        self,
        mut conn: Option<&mut PgConnection>,
        ctx: &WriteCtx<'_>,
    ) -> Result<CreateReady, ApiError> {
        let WriteCtx { state, access } = *ctx;
        let Self { judged, checked } = self;
        let c = &judged.c;
        // Judged with what the file sets before anything is stored.
        let would = match (&c.schema.upload, &checked) {
            (Some(u), Some(f)) => Some(server_fields(u, f, &f.name)),
            _ => None,
        };
        let prepared = judged.judge(access, would.as_ref())?;
        check_links(
            conn.as_deref_mut(),
            state,
            access,
            c,
            &prepared,
            &Held::new(),
        )
        .await?;
        // A taken id is refused before a file is stored for it; checked again below.
        if let Some(id) = judged.sent
            && checked.is_some()
        {
            match conn {
                Some(conn) => documents::check_client_id_in(conn, id).await?,
                None => {
                    let mut conn = state.pool.acquire().await.map_err(DbError::from)?;
                    documents::check_client_id_in(&mut conn, id).await?;
                }
            }
        }
        Ok(CreateReady {
            judged,
            checked,
            prepared,
        })
    }
}

impl CreateReady {
    /// The file a client put in storage, claimed while preparing, for the caller to give up
    /// (`uploads::or_give_up`) if the write fails after.
    #[cfg_attr(not(test), expect(dead_code, reason = "the import calls it"))]
    pub(crate) fn claimed(&self) -> Option<Uuid> {
        self.checked.as_ref().and_then(Checked::claimed)
    }

    /// Its file stored, outside any transaction: none without one, or for a dry run. The
    /// caller gives it up if the write doesn't commit (`uploads::taken_or_abandoned`).
    pub(crate) async fn persist(&self, ctx: &WriteCtx<'_>) -> Result<Option<Stored>, ApiError> {
        let c = &self.judged.c;
        match (&c.schema.upload, &self.checked) {
            (Some(u), Some(f)) if !self.judged.dry => {
                let data = &self.prepared.data;
                let (scope, focal) = (scope_of(u, data), focal_of(data));
                Ok(Some(
                    persist(ctx.state, c, u, f, &scope, focal, None).await?,
                ))
            }
            _ => Ok(None),
        }
    }
}

/// The writes of a create, in `tx`'s transaction, with the file `stored` for it, if any.
pub(crate) async fn commit_create(
    tx: &mut PgConnection,
    ctx: &WriteCtx<'_>,
    ready: CreateReady,
    stored: Option<&Stored>,
) -> Result<Written, ApiError> {
    let WriteCtx { state, access } = *ctx;
    let CreateReady {
        judged,
        mut prepared,
        ..
    } = ready;
    let (c, copy, sent, moves) = (&judged.c, judged.copy, judged.sent, judged.moves);
    if let Some(s) = stored {
        prepared.data.extend(s.fields.clone());
        prepared.file = FileChange::Set(s.file.id);
    }
    let by = access.actor(Action::Create, c).map(|a| a.id);
    if moves {
        folders::lock(tx).await?;
    }
    if let Some(id) = sent {
        documents::check_client_id_in(tx, id).await?;
        paused("create", id).await;
    }
    let doc = documents::insert_in(tx, c.id, c.schema_version, sent, copy, &prepared, by)
        .await
        .map_err(documents::clash_is_taken)
        .map_err(|e| access.hide(c, unique_error(c, e.into()), None))?;
    if let Some(id) = sent {
        documents::claim_client_id_in(tx, id).await?;
    }
    if moves {
        folders::check_place(tx, doc.id).await?;
    }
    folders::check_filed(tx, c, doc.id, copy, None, doc.data.0.get("folder")).await?;
    filtered_links(
        tx,
        state,
        access,
        c,
        &doc.data.0,
        Sent::All,
        &Held::new(),
        access.linked(),
    )
    .await?;
    record(tx, c, &doc, copy, by, false).await?;
    let sizes = match stored {
        Some(s) => queue_sizes(tx, c, s.file.id).await?,
        None => None,
    };
    Ok(Written { doc, sizes })
}

/// A create of JSON `input`, both halves on `conn`: a caller's transaction sees it, and it
/// sees what that transaction wrote. A file needs storing between the halves, outside any
/// transaction, so `Input::Upload` is refused here as a bug.
#[cfg_attr(not(test), expect(dead_code, reason = "the import calls it"))]
pub(crate) async fn create_in(
    conn: &mut PgConnection,
    ctx: &WriteCtx<'_>,
    c: &Arc<Collection>,
    input: Input,
    opts: &WriteOpts,
) -> Result<Written, ApiError> {
    if matches!(input, Input::Upload { .. }) {
        return Err(ApiError::Internal(
            "a create with a file is prepared, stored and committed in turn".into(),
        ));
    }
    let ready = prepare_create(conn, ctx, c, input, opts).await?;
    commit_create(conn, ctx, ready, None).await
}
