//! The write core: a document create, update and publish as functions of a connection, so
//! a handler and a caller holding its own transaction write the same way. Every read goes
//! through the connection it's given, so a write sees what that connection's transaction
//! already wrote.
//!
//! Each has two halves: `prepare_*` (every read and check, nothing written, no file
//! stored) and `commit_*` (the writes, in the caller's transaction). A file, if any, is
//! stored between the two, outside any transaction, and given up by the caller if the
//! transaction doesn't commit.

use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use std::sync::Arc;
use time::OffsetDateTime;
use uuid::Uuid;

use tachyon_core::auth::Action;
use tachyon_core::query::{Filter, Readable};
use tachyon_core::validate::fill_caller;
use tachyon_core::{adopt_ids, merged};
use tachyon_db::collections::Collection;
use tachyon_db::documents::{self, Actor, Document, FileChange, Prepared};
use tachyon_db::{DbError, DocCopy, jobs};

use crate::access::Access;
use crate::documents::{
    Change, delete_error, may_change, mode_for, paused, read_back, record, sent_id, stale_in,
    unique_error, unknown_first,
};
use crate::media_jobs::queue_sizes;
use crate::params::LockCheck;
use crate::populate::{
    Held, LinkTargets, Sent, Unseen, Vouched, check_links, filtered_links, from_markdown, link_ids,
    link_targets, prepare, prepare_kept, published_links, vouched_links,
};
use crate::schedule::{PUBLISH, dedupe_key};
use crate::uploads::{
    Checked, Edit, Incoming, Stored, edit_of, edited, file_writes, focal_moved, focal_of,
    or_give_up, persist, require_file, scope_of, server_fields, settle_server_set, take_edits,
    with_fields,
};
use crate::versions::{self, Doc, PublishBody};
use crate::{ApiError, AppState, Limit, folders, locks};

#[cfg(test)]
pub(crate) mod tests;

/// Who writes, and to which server.
pub(crate) struct WriteCtx<'a> {
    pub state: &'a AppState,
    pub access: &'a Access,
}

/// How a write is made. `copy` is the copy a create writes, as `Access::write_copy`
/// decides, so there's no default for it; an update writes the copy `may_change` decides,
/// and a publish the published copy, and neither reads it.
pub(crate) struct WriteOpts {
    pub copy: DocCopy,
    /// An update that would change nothing writes nothing (`?skipUnchanged=true`). A
    /// publish ignores it: its body's `skipUnchanged` decides.
    pub skip_unchanged: bool,
    /// The `updatedAt` the caller last saw: an update of a copy changed since is stale. A
    /// publish ignores it: its body's `updatedAt` decides.
    pub seen: Option<OffsetDateTime>,
    #[expect(dead_code, reason = "the WordPress import reads it")]
    pub owner: Option<Uuid>,
    pub transfer: Option<Uuid>,
    /// Stores no file, and neither fetches a pasted URL nor claims a client's file.
    pub dry: bool,
    /// `Tachyon-If-Not-Locked`: an update or publish is refused while someone else holds
    /// the lock.
    pub lock: Option<LockCheck>,
    /// An update's version is an autosave (`?autosave=true`).
    pub autosave: bool,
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
            autosave: false,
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
/// transaction, so `Input::Upload` is refused here as a bug. The document returned is
/// unpruned, with every hidden field: it's never shown to the caller's user without
/// pruning, as the handler's answer prunes it.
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

/// What an update did: wrote a change, or found it would change nothing
/// (`skip_unchanged`) and wrote nothing, with the stored copy as it is under the lock.
pub(crate) enum Updated {
    Changed(Written),
    Unchanged(#[cfg_attr(not(test), expect(dead_code, reason = "the import reads it"))] Document),
}

/// An update judged without its file: every read before the file is looked at.
pub(crate) struct UpdateJudged {
    c: Arc<Collection>,
    id: Uuid,
    copy: DocCopy,
    guard: Option<Filter>,
    actor: Option<Actor>,
    dry: bool,
    seen: Option<OffsetDateTime>,
    lock: Option<LockCheck>,
    autosave: bool,
    /// The body as sent, less what a read gives back and its edits.
    sent: Value,
    file: Option<Incoming>,
    edit: Option<Edit>,
    moves: bool,
    /// The copy as read before the lock.
    stored: Map<String, Value>,
    patch: Value,
    unseen: Unseen,
    targets: LinkTargets,
    skip: bool,
}

/// An update with its file checked or made, if it has one; nothing stored yet.
pub(crate) struct UpdateChecked {
    judged: UpdateJudged,
    checked: Option<Checked>,
}

/// An update ready to write: judged against the copy read before the lock, with what its
/// file sets, and its links checked.
pub(crate) struct UpdateReady {
    judged: UpdateJudged,
    checked: Option<Checked>,
    prepared: Prepared,
    vouched: Vouched,
}

/// Every read and check an update of document `id` makes, through `conn`: nothing written,
/// no file stored. As `prepare_create`, `conn` is held while a file is fetched, claimed,
/// made or decoded, so a handler runs `may_change`, `judge_update`, `UpdateJudged::checked`
/// and `UpdateChecked::ready` itself.
///
/// A dry run makes no edit's file, so it skips the checks `uploads::edited` makes before
/// it (a document with no file to edit, a file that isn't an image, a crop past its
/// bounds): a dry run can pass where the real run is a 422.
#[cfg_attr(not(test), expect(dead_code, reason = "the import calls it"))]
pub(crate) async fn prepare_update(
    conn: &mut PgConnection,
    ctx: &WriteCtx<'_>,
    c: &Arc<Collection>,
    id: Uuid,
    input: Input,
    opts: &WriteOpts,
) -> Result<UpdateReady, ApiError> {
    let WriteCtx { state, access } = *ctx;
    let change = may_change(Some(&mut *conn), state, access, Action::Update, c, id).await?;
    let checked = judge_update(Some(&mut *conn), ctx, c, id, change, input, opts)
        .await?
        .checked(Some(&mut *conn), ctx, None)
        .await?;
    let claimed = checked.claimed();
    let ready = checked.ready(Some(conn), ctx).await;
    or_give_up(state, claimed, ready).await
}

/// `prepare_update` up to its file, once `may_change` has said who may change what: the
/// stored copy read, the patch settled against it, its Markdown turned into links, its
/// field rules and the checks a paste gets before it's fetched. Reads through `conn`, or
/// the pool when `None`.
pub(crate) async fn judge_update(
    mut conn: Option<&mut PgConnection>,
    ctx: &WriteCtx<'_>,
    c: &Arc<Collection>,
    id: Uuid,
    (copy, guard, actor): Change,
    input: Input,
    opts: &WriteOpts,
) -> Result<UpdateJudged, ApiError> {
    let WriteCtx { state, access } = *ctx;
    let (mut sent, file) = match input {
        Input::Json(v) => (v, None),
        Input::Upload { payload, file } => (payload, Some(file)),
    };
    let edits = take_edits(c, &mut sent, file.is_some())?;
    folders::normalise(c, &mut sent);
    let moves = folders::moves(c, &sent);
    // Which fields the patch writes depends on the block rows it replaces, so it's checked
    // against the stored document, then again against the locked one. `write_guard` has
    // seen the caller may read this copy of it.
    let stored = match conn.as_deref_mut() {
        Some(conn) => documents::get(conn, c.id, id, copy).await?,
        None => documents::get(&state.pool, c.id, id, copy).await?,
    };
    read_back(c, &mut sent, id, Some(stored.created_at), &access.caller())?;
    let stored = stored.data.0;
    paused("update", id).await;
    let hidden = |e, current: &Map<String, Value>| {
        access.hide(c, e, Some(&merged(c.schema.data(), &sent, Some(current))))
    };
    // Server-set fields are only compared, here and again against the locked document, and
    // never written from the patch: the stored ones, or the new file's, stay.
    let mut patch = settle_server_set(c, &sent, Some(&stored)).map_err(|e| hidden(e, &stored))?;
    // The focal point an edit ends at is written into the patch, for the field rules and
    // validation to judge like any other value.
    let edit =
        edit_of(c, edits, &mut patch, &stored, file.is_some()).map_err(|e| hidden(e, &stored))?;
    // What the caller can't read of the texts their Markdown replaces stays: field rules
    // judge the rest, and it goes back in once the write validates.
    let unseen = from_markdown(
        conn.as_deref_mut(),
        state,
        access,
        c,
        &mut patch,
        Some(&stored),
    )
    .await?;
    access.writes(c, &patch, Action::Update, Some(&unseen.seen(c, &stored)))?;
    if file.is_some() || edit.is_some() {
        unknown_first(access, c, &patch, Some(&stored))?;
    }
    let targets = link_targets(conn.as_deref_mut(), state, c).await?;
    // A file part or an image edit is always written, and so is a field the caller can't
    // read: a no-op would tell them whether what they sent is what's stored.
    let skip =
        opts.skip_unchanged && file.is_none() && edit.is_none() && access.reads_all(c, &patch);
    let judged = UpdateJudged {
        c: c.clone(),
        id,
        copy,
        guard,
        actor,
        dry: opts.dry,
        seen: opts.seen,
        lock: opts.lock.clone(),
        autosave: opts.autosave,
        sent,
        file,
        edit,
        moves,
        stored,
        patch,
        unseen,
        targets,
        skip,
    };
    // A URL is fetched only for a write that could pass: judged first without what its file
    // sets, which no other field's rules depend on, and again with it below.
    // So a paste faulty both in its file and elsewhere is told the other fault first. The
    // rules on what the file sets wait for it: only what differs from the stored file counts.
    if let Some(f) = &judged.file
        && f.pasted(c.schema.upload.as_ref())?
    {
        let (next, own) = judged.apply(access, &judged.stored, None)?;
        let own = own.as_ref().unwrap_or(&next);
        let before = link_ids(c, &judged.stored);
        check_links(conn, state, access, c, own, &before).await?;
    }
    Ok(judged)
}

impl UpdateJudged {
    /// The patch settled against `current`, a copy of the document.
    fn settle(&self, access: &Access, current: &Map<String, Value>) -> Result<Value, ApiError> {
        let c = &self.c;
        settle_server_set(c, &self.sent, Some(current)).map_err(|e| {
            access.hide(
                c,
                e,
                Some(&merged(c.schema.data(), &self.sent, Some(current))),
            )
        })
    }

    /// The patch over `current`, validated with the server-set fields `fields` the file
    /// brings; those are written in after, as they are, `null`s included. With what the
    /// caller can't read put back, and without it when that differs (`prepare_kept`).
    fn apply(
        &self,
        access: &Access,
        current: &Map<String, Value>,
        fields: Option<&Map<String, Value>>,
    ) -> Result<(Prepared, Option<Prepared>), ApiError> {
        let c = &self.c;
        let patch = &self.patch;
        self.settle(access, current)?;
        access.writes(
            c,
            patch,
            Action::Update,
            Some(&self.unseen.seen(c, current)),
        )?;
        // A new file writes what it sets: the field rules judge what changes. The dry run
        // judges the name as sent, this run the one `reserve` numbered, which only it knows;
        // a refusal here gives up what was stored.
        // Its sets include taking away the stored file's `hashSkipped`, as a restore's do:
        // every server-set field a new file changes is a write the field rules judge.
        let sets = fields.map(|f| {
            let mut sets = f.clone();
            sets.entry("hashSkipped").or_insert(Value::Null);
            sets
        });
        let file = file_writes(sets.as_ref(), Some(current));
        access.writes(c, &file, Action::Update, Some(current))?;
        let mut input = with_fields(patch, fields);
        // Block rows and nodes sent without ids take the stored ones, so a list sent back
        // as it was compares as unchanged.
        if self.skip
            && let Value::Object(input) = &mut input
        {
            adopt_ids(c.schema.data(), input, current);
        }
        // Put back after validation, so an error's path is the same whether or not the
        // text held anything the caller can't read.
        let (mut next, own) = access
            .validate(c, mode_for(self.copy), &input, Some(current))
            .map_err(ApiError::Validation)
            .and_then(|data| prepare_kept(&self.targets, c, data, &self.unseen, Some(current)))
            .map_err(|e| {
                let doc = merged(c.schema.data(), &input, Some(current));
                access.hide(c, e, Some(&doc))
            })?;
        if let Some(fields) = fields {
            // A new file is hashed, or skipped anew: the old file's mark goes with it,
            // judged above.
            next.data.remove("hashSkipped");
            next.data.extend(fields.clone());
        }
        Ok((next, own))
    }

    /// Its file checked and decoded, or an edit's made, once the write is allowed; reads no
    /// connection of the caller's. `limit` is the request's, lengthened as an edit fetches
    /// the original. A dry run fetches no URL, claims no client's file and makes no edit's
    /// file: it's judged without what the file sets, as a paste is before its fetch. A
    /// spooled file is checked. An edit's stored file is read through `conn`, or the pool
    /// when `None`; a handler passes `None`, so none is held while the original is fetched.
    pub(crate) async fn checked(
        mut self,
        conn: Option<&mut PgConnection>,
        ctx: &WriteCtx<'_>,
        limit: Option<&Limit>,
    ) -> Result<UpdateChecked, ApiError> {
        let WriteCtx { state, access } = *ctx;
        let (c, id, copy) = (self.c.clone(), self.id, self.copy);
        let file = self
            .file
            .take()
            .filter(|f| !self.dry || matches!(f, Incoming::Spooled(_)));
        // An edit makes its new file as a replacement would arrive, and goes the same way
        // from here.
        let checked = match (&c.schema.upload, file, &self.edit) {
            (Some(u), Some(file), _) => Some(file.checked(state, access, &c, u, Some(id)).await?),
            (Some(u), None, Some(e)) if !self.dry => {
                edited(conn, state, &c, u, id, copy, e, limit).await?
            }
            _ => None,
        };
        Ok(UpdateChecked {
            judged: self,
            checked,
        })
    }
}

impl UpdateChecked {
    /// The file a client put in storage, claimed above, to give up if the write is refused.
    pub(crate) fn claimed(&self) -> Option<Uuid> {
        self.checked.as_ref().and_then(Checked::claimed)
    }

    /// The rest of `prepare_update`, through `conn` (the pool when `None`): judged against
    /// the copy read before the lock with what the file sets, and the links the patch adds
    /// checked, both again against the locked copy in case it changed in between.
    pub(crate) async fn ready(
        self,
        conn: Option<&mut PgConnection>,
        ctx: &WriteCtx<'_>,
    ) -> Result<UpdateReady, ApiError> {
        let WriteCtx { state, access } = *ctx;
        let Self { judged, checked } = self;
        let c = &judged.c;
        let would = match (&c.schema.upload, &checked) {
            (Some(u), Some(f)) => Some(server_fields(u, f, &f.name)),
            _ => None,
        };
        let (prepared, own) = judged.apply(access, &judged.stored, would.as_ref())?;
        let own = own.as_ref().unwrap_or(&prepared);
        let before = link_ids(c, &judged.stored);
        let vouched = check_links(conn, state, access, c, own, &before).await?;
        Ok(UpdateReady {
            judged,
            checked,
            prepared,
            vouched,
        })
    }
}

impl UpdateReady {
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
                let id = Some(self.judged.id);
                Ok(Some(persist(ctx.state, c, u, f, &scope, focal, id).await?))
            }
            _ => Ok(None),
        }
    }
}

/// The writes of an update, in `tx`'s transaction, with the file `saved` for it, if any:
/// the copy locked and judged again, then written, unless `skip_unchanged` finds it would
/// change nothing, which writes nothing.
pub(crate) async fn commit_update(
    tx: &mut PgConnection,
    ctx: &WriteCtx<'_>,
    ready: UpdateReady,
    saved: Option<&Stored>,
) -> Result<Updated, ApiError> {
    let WriteCtx { state, access } = *ctx;
    let UpdateReady {
        judged,
        checked,
        vouched,
        ..
    } = ready;
    let (c, id, copy, actor) = (&judged.c, judged.id, judged.copy, judged.actor);
    if judged.moves {
        folders::lock(tx).await?;
    }
    // The locked copy's folder, so only a change of it is judged.
    let mut filed_before = None;
    // The locked copy, when the write would change nothing.
    let mut unchanged = None;
    // The links the locked copy holds: what `filtered_links` keeps is what's
    // there under the lock, not what was read before it.
    let mut held = Held::new();
    // A copy not there is the update's to answer; any other failure, at once.
    let stale = match stale_in(tx, c, id, copy, judged.seen).await {
        Err(ApiError::NotFound) => false,
        stale => stale?,
    };
    let doc = documents::update_in(
        tx,
        c.id,
        c.schema_version,
        id,
        copy,
        actor,
        judged.guard.as_ref(),
        |current| {
            // Told only once the write's own checks pass, so it says nothing of a
            // document the caller may not change.
            if stale {
                return Err(ApiError::Stale);
            }
            filed_before = current.get("folder").cloned();
            let (mut next, own) = judged.apply(access, current, saved.map(|s| &s.fields))?;
            let own = own.as_ref().unwrap_or(&next);
            held = link_ids(c, current);
            vouched_links(access, c, own, &held, &vouched)?;
            // Judged under the lock, on what would be stored: validated, with what
            // the caller can't read put back, so it neither hides nor fakes a change.
            if judged.skip && next.data == *current {
                unchanged = Some(next.data);
                return Err(ApiError::Unchanged);
            }
            let from = checked.as_ref().and_then(|f| f.edits);
            next.file = match (saved, from) {
                (Some(s), Some(from)) => {
                    focal_moved(c, &judged.patch, &judged.stored, current)?;
                    FileChange::Edit {
                        from,
                        to: s.file.id,
                    }
                }
                (Some(s), None) => FileChange::Set(s.file.id),
                (None, _) => {
                    focal_moved(c, &judged.patch, &judged.stored, current)?;
                    FileChange::Keep
                }
            };
            Ok(next)
        },
    )
    .await;
    // After the row lock `update_in` took, and only once its checks pass [B9]: a
    // write that would change nothing is refused too.
    if doc.is_ok() || unchanged.is_some() {
        let d = Doc { c: c.clone(), id };
        locks::refuse_if_held(tx, judged.lock.as_ref(), &d).await?;
    }
    // A body is valid or not whatever the parameter says: the links the write would
    // check after it are checked before it's given up.
    if let Some(current) = &unchanged {
        let sent = Sent::Keys(&judged.sent);
        let read = access.linked();
        filtered_links(tx, state, access, c, current, sent, &held, read).await?;
    }
    let doc = match doc {
        // Nothing written: the copy as it stands under the lock.
        Err(ApiError::Unchanged) => {
            return Ok(Updated::Unchanged(
                documents::get(&mut *tx, c.id, id, copy).await?,
            ));
        }
        doc => doc.map_err(|e| access.hide(c, unique_error(c, e), None))?,
    };
    if judged.moves {
        folders::check_place(tx, id).await?;
    }
    let after = doc.data.0.get("folder");
    folders::check_filed(tx, c, id, copy, filed_before.as_ref(), after).await?;
    let data = &doc.data.0;
    filtered_links(
        tx,
        state,
        access,
        c,
        data,
        Sent::Keys(&judged.sent),
        &held,
        access.linked(),
    )
    .await?;
    record(tx, c, &doc, copy, actor.map(|a| a.id), judged.autosave).await?;
    let sizes = match saved {
        Some(s) => queue_sizes(tx, c, s.file.id).await?,
        None => None,
    };
    Ok(Updated::Changed(Written { doc, sizes }))
}

/// An update of document `id` with JSON `input`, both halves on `conn`: a caller's
/// transaction sees it, and it sees what that transaction wrote. A file, sent or made by
/// an image edit, needs storing between the halves, outside any transaction, so it's
/// refused here as a bug, in a dry run too. A held lock is `ApiError::Held`, unnamed, for
/// the caller to name with `locks::named`. The document returned, changed or not, is
/// unpruned, with every hidden field: it's never shown to the caller's user without
/// pruning, as the handler's answer prunes it.
pub(crate) async fn update_in(
    conn: &mut PgConnection,
    ctx: &WriteCtx<'_>,
    c: &Arc<Collection>,
    id: Uuid,
    input: Input,
    opts: &WriteOpts,
) -> Result<Updated, ApiError> {
    if matches!(input, Input::Upload { .. }) {
        return Err(ApiError::Internal(
            "an update with a file is prepared, stored and committed in turn".into(),
        ));
    }
    let WriteCtx { state, access } = *ctx;
    let change = may_change(Some(&mut *conn), state, access, Action::Update, c, id).await?;
    let judged = judge_update(Some(&mut *conn), ctx, c, id, change, input, opts).await?;
    // Refused before its file is made, dry or not, so a dry run answers as the real one.
    if judged.edit.is_some() {
        return Err(ApiError::Internal(
            "an update that edits its file is prepared, stored and committed in turn".into(),
        ));
    }
    let ready = judged
        .checked(Some(&mut *conn), ctx, None)
        .await?
        .ready(Some(&mut *conn), ctx)
        .await?;
    commit_update(conn, ctx, ready, None).await
}

/// A publish ready to lock its draft: the caller's rights to publish it judged, and where
/// its links may point.
pub(crate) struct PublishReady {
    d: Doc,
    guard: Readable,
    targets: LinkTargets,
    lock: Option<LockCheck>,
}

/// Every read a publish of document `id` makes before it locks the draft, through `conn`,
/// or the pool when `None`: whether the caller may publish it (a 404 for a draft they
/// can't read), and the collections its links may point to. Nothing written.
pub(crate) async fn prepare_publish(
    mut conn: Option<&mut PgConnection>,
    ctx: &WriteCtx<'_>,
    c: &Arc<Collection>,
    id: Uuid,
    opts: &WriteOpts,
) -> Result<PublishReady, ApiError> {
    let WriteCtx { state, access } = *ctx;
    let guard = access
        .publish_guard(&state.pool, conn.as_deref_mut(), c, id)
        .await?;
    let targets = link_targets(conn, state, c).await?;
    Ok(PublishReady {
        d: Doc { c: c.clone(), id },
        guard,
        targets,
        lock: opts.lock.clone(),
    })
}

/// The publish itself, in `tx`'s transaction: the draft locked, a held document lock
/// refused, then `body` (refused only now, so whoever may not publish is told that
/// whatever they sent) judged, the draft validated in full, its links checked against
/// what's published, and written as the published copy. The published copy as it is when
/// `skipUnchanged` finds nothing to publish.
pub(crate) async fn commit_publish(
    tx: &mut PgConnection,
    ctx: &WriteCtx<'_>,
    ready: PublishReady,
    body: Result<versions::Checked, ApiError>,
) -> Result<Document, ApiError> {
    let WriteCtx { state, access } = *ctx;
    let PublishReady {
        d,
        guard,
        targets,
        lock,
    } = ready;
    let c = &d.c;
    let locked = versions::lock(tx, &d, &guard).await?;
    // Before the body is judged, on purpose: the lock has judged their rights first.
    locks::refuse_if_held(tx, lock.as_ref(), &d).await?;
    let body = body?;
    if let Some(p) = versions::judged(tx, access, &d, &body, &locked).await? {
        // Nothing to write, but what's live is what they meant: a scheduled publish of an
        // older snapshot would replace it.
        jobs::cancel(tx, &dedupe_key(PUBLISH, d.id)).await?;
        return Ok(p);
    }
    let draft = &locked.0;
    let prepared = versions::validated(access, &targets, c, draft)?;
    published_links(tx, state, access, c, &prepared)
        .await
        .map_err(|e| access.hide(c, e, Some(draft)))?;
    versions::published(tx, access, &d, &prepared).await
}

/// A publish of document `id`'s draft as `body` asks, both halves on `conn`: a caller's
/// transaction sees it, and it sees what that transaction wrote, a draft created or links'
/// targets published earlier in it included.
///
/// It judges as a publish request does, on a request that doesn't work on drafts, even
/// when `ctx`'s `Access` has written a draft: links through a `filterOptions` filter read
/// what's live, and that `Access` is left as it was.
///
/// Of `opts` it reads only `lock`: `body` carries `updatedAt` and `skipUnchanged`, so a
/// re-run that should leave an unchanged document alone sets `skip_unchanged` there.
/// A held lock is `ApiError::Held`, unnamed: the caller names it with `locks::named`, as
/// the handler does. The document returned is unpruned, with every hidden field (the whole
/// live copy when `skipUnchanged` finds nothing to publish): it's never shown to the
/// caller's user without pruning, as the handler's answer prunes it.
pub(crate) async fn publish_in(
    conn: &mut PgConnection,
    ctx: &WriteCtx<'_>,
    c: &Arc<Collection>,
    id: Uuid,
    body: PublishBody,
    opts: &WriteOpts,
) -> Result<Document, ApiError> {
    let twin = ctx.access.published_twin();
    let ctx = WriteCtx {
        state: ctx.state,
        access: &twin,
    };
    let ready = prepare_publish(Some(&mut *conn), &ctx, c, id, opts).await?;
    commit_publish(conn, &ctx, ready, PublishBody::checked(Ok(body))).await
}

/// Moves document `id` of `c` to the Trash, in `tx`'s transaction, as the caller of `ctx`
/// may (P7): their `delete` right and rule on the copy a write changes, the document's lock
/// refused when `check` asks, after the trash's own refusals, so a caller it refuses never
/// learns who holds it. A held lock is `ApiError::Held`, unnamed, for the caller to name
/// with `locks::named` once the transaction is over, and roll back on. The trash drops the
/// document's lock too.
pub(crate) async fn trash_in(
    tx: &mut PgConnection,
    ctx: &WriteCtx<'_>,
    c: &Arc<Collection>,
    id: Uuid,
    check: Option<&LockCheck>,
) -> Result<(), ApiError> {
    let WriteCtx { state, access } = *ctx;
    access.scope(Action::Delete, &c.schema.slug)?;
    access.may_write(Action::Delete, c)?;
    let copy = access.write_copy(c)?;
    let guard = access
        .write_guard(&state.pool, Some(&mut *tx), Action::Delete, c, id)
        .await?;
    let actor = access.actor(Action::Delete, c);
    let d = Doc { c: c.clone(), id };
    // The documents row, then its lock [B9]: read before `delete_in` drops it.
    if check.is_some() {
        documents::lock_for_delete_in(tx, c.id, id).await?;
    }
    let held = locks::holder(tx, check, &d).await?;
    documents::delete_in(tx, c.id, id, actor, guard.as_ref(), copy)
        .await
        .map_err(|e| delete_error(access, e))?;
    match held {
        Some(user) => Err(ApiError::Held(user)),
        None => Ok(()),
    }
}
