//! What the caller may do, per request: each collection's access rules compiled for them,
//! or the role defaults where a collection has no rule for an action, always narrowed by an
//! API key's scopes. A join's schema `where` and the relationships inside rule filters are
//! deliberately left unguarded: Admins write them, so they can't be used to probe.
//! Likewise a write rule naming a field the caller can't read shows through a document's
//! `update` answer, as it does through the update's own check before the body is read.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ops::Deref;
use std::sync::{Arc, Mutex, OnceLock};

use axum::Json;
use axum::extract::rejection::PathRejection;
use axum::extract::{FromRequestParts, MatchedPath, Path, RawPathParams, State};
use axum::http::request::Parts;
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgPool};
use tachyon_core::access::{
    Caller, Compiled, Locked, Rule, UNKNOWN_MARK, all_rules, compile, conditional_updates,
    error_visible, field_answers, has_blocks, hides, mark_unknown, path_exists, profile_names,
    reached_fields, readable_fields, readable_rows, reads_profile, strip_to, unwritable,
    visible_errors,
};
use tachyon_core::auth::{Action, Decision, Scope, decide, decide_anonymous, scopes_allow};
use tachyon_core::query::{DocCopy, Filter, Guards, Readable, Target};
use tachyon_core::validate::{Mode, validate_document_as, validate_restore_as};
use tachyon_core::{CollectionKind, CollectionSchema, Field, FieldError, merged};
use tachyon_db::DbError;
use tachyon_db::auth::{PreviewScope, USERS};
use tachyon_db::collections::Collection;
use tachyon_db::documents::{self, Actor, Document};
use tachyon_db::query::{get_many_readable, readable_ids};
use uuid::Uuid;

use crate::auth::authorize;
use crate::auth::principal::Principal;
use crate::auth::users::{account_answers, manages_users, self_or_admin};
use crate::documents::{any_collection, collection, may_change, parse_id};
use crate::globals::global;
use crate::schemas::Schemas;
use crate::{ApiError, AppState};

pub(crate) struct Access {
    principal: Principal,
    /// What `$user.<name>` reads: `id`, `role` and, when some rule uses them, the profile
    /// fields. `None` when signed out.
    user: Option<Map<String, Value>>,
    schemas: Arc<Schemas>,
    /// Whether the request works on drafts: asked for with `?draft=true`, or a write to a
    /// collection with drafts. Each linked document is then read as its draft where the
    /// caller may read that draft, else as what's published. Set once, before anything is
    /// read: the first read fixes it.
    drafts: OnceLock<bool>,
    /// `linked()`, worked out once per request.
    linked: OnceLock<HashMap<Uuid, Readable>>,
    /// Each collection (by ID and schema version) as the caller can read it, worked out
    /// once per request.
    visible: Mutex<HashMap<(Uuid, i32), Shape>>,
}

/// A collection with the fields the caller can't read removed, or `None` for all of it.
type Pruned = Option<Arc<CollectionSchema>>;

/// A collection as the caller can read it.
#[derive(Clone)]
struct Shape {
    /// What filters, sorts and paths may name: a name inside blocks only when every block
    /// type with it lets the caller read it.
    named: Pruned,
    /// What documents show, each block row by its own type; `None` when nothing is hidden.
    rows: Option<Arc<Vec<Field>>>,
    /// Holds blocks, whose rows of a removed block type every read cuts down.
    blocks: bool,
}

/// A collection's fields as the caller can read them: all of them, or a pruned copy
/// shared for the request.
pub(crate) enum Visible<'c> {
    All(&'c [Field]),
    Some(Arc<CollectionSchema>),
}

impl Deref for Visible<'_> {
    type Target = [Field];

    fn deref(&self) -> &[Field] {
        match self {
            Visible::All(fields) => fields,
            Visible::Some(schema) => schema.data(),
        }
    }
}

/// Why an update or delete is refused before any document is looked at.
pub(crate) enum WriteRefusal {
    /// The caller can't read the collection at all.
    Hidden,
    /// The caller may not do this to any of it.
    Refused,
}

/// The read and write filters a write must match on the stored document (`None`: anywhere).
pub(crate) type WriteRules = Result<(Option<Filter>, Option<Filter>), WriteRefusal>;

/// Which collections' rules a request can reach, to decide whether it needs the profile.
pub(crate) enum Reach<'a> {
    /// Nothing: the route names no collection that exists.
    Nothing,
    /// This collection or global (every action), and the read rules of every collection it
    /// links or joins to, however indirectly.
    From(&'a Collection),
    /// Every collection's read rule, as for references, which can come from anywhere.
    Everything,
    /// Every rule of every collection, as `/api/access` answers for all of them.
    EveryRule,
}

impl FromRequestParts<AppState> for Access {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let principal = parts
            .extensions
            .get::<Principal>()
            .cloned()
            .unwrap_or(Principal::Anonymous);
        // The collection or global the route names: `{collection}` or `{slug}`.
        let named = RawPathParams::from_request_parts(parts, state)
            .await
            .ok()
            .and_then(|params| {
                params
                    .iter()
                    .find(|(k, _)| *k == "collection" || *k == "slug")
                    .and_then(|(_, slug)| state.schemas.get(slug))
            });
        let matched = parts
            .extensions
            .get::<MatchedPath>()
            .map(MatchedPath::as_str);
        let references = matched.is_some_and(|m| m.ends_with("/references"));
        let reach = match (references, &named) {
            // The list of content types judges every collection's rules.
            _ if matched == Some("/api/admin/collections") => Reach::EveryRule,
            (true, _) => Reach::Everything,
            (false, Some(c)) => Reach::From(c),
            (false, None) => Reach::Nothing,
        };
        Access::new(state, principal, reach).await
    }
}

/// Both filters, either, or neither.
pub(crate) fn both(a: Option<Filter>, b: Option<Filter>) -> Option<Filter> {
    match (a, b) {
        (Some(a), Some(b)) => Some(Filter::All(vec![a, b])),
        (a, b) => a.or(b),
    }
}

/// Someone signed in with `role`, for static rules: field rules never read `$user`.
pub(crate) fn signed_in_as(role: &str) -> Caller<'_> {
    Caller {
        signed_in: true,
        admin: role == "admin",
        role: Some(role),
        user: None,
    }
}

/// Who `principal` is, for static rules.
pub(crate) fn caller_of(principal: &Principal) -> Caller<'_> {
    principal
        .identity()
        .map_or_else(Caller::default, |i| signed_in_as(&i.role))
}

/// `e`, with validation errors about fields `caller` can't read folded into one that
/// names none of them. `doc` is the document validated (`merged`), when there is one, so a
/// block row's own type decides what in it they can read.
pub(crate) fn hide_errors(
    c: &Collection,
    e: ApiError,
    caller: &Caller,
    doc: Option<&Map<String, Value>>,
) -> ApiError {
    match e {
        ApiError::Validation(errors) => {
            ApiError::Validation(visible_errors(c.schema.data(), errors, caller, doc))
        }
        e => e,
    }
}

/// `validate_document_in` of `input` over `existing` for `c`, as `caller` is told it: errors
/// about fields they can't read are left out as they're found, so only those they see
/// count toward the cap (`validate::Errors`).
pub(crate) fn validate_as(
    c: &Collection,
    mode: Mode,
    input: &Value,
    existing: Option<&Map<String, Value>>,
    caller: &Caller,
) -> Result<Map<String, Value>, Vec<FieldError>> {
    let fields = c.schema.data();
    let visible =
        |path: &str, doc: &Map<String, Value>| error_visible(fields, path, caller, Some(doc));
    validate_document_as(mode, fields, input, existing, &visible)
}

/// Refuses a write of `input` naming fields `caller` may not write with `action`, over
/// `existing` (the stored document) when it's known: a 403 naming those they can read. One
/// they can't read either is answered as validation answers a key naming no field, the same
/// 422 byte for byte, so nothing says it's there; validated in `mode`, as the write would be.
/// One they didn't send, but that replacing a group or list would change, is a 403 naming
/// what they sent.
pub(crate) fn refuse_fields(
    c: &Collection,
    input: &Value,
    action: Action,
    caller: &Caller,
    existing: Option<&Map<String, Value>>,
    mode: Mode,
) -> Result<(), ApiError> {
    let Value::Object(input) = input else {
        return Ok(());
    };
    let data = c.schema.data();
    let refused = unwritable(data, input, action, caller, existing);
    if refused.is_empty() {
        return Ok(());
    }
    // Judged as if each hidden key sent were one naming no field, as a caller who can't
    // read them would expect: what's still refused then is refused either way.
    let mut marked = input.clone();
    mark_unknown(data, &mut marked, action, caller);
    let mut names = Vec::new();
    // Names the caller reads somewhere, in any block type, give nothing away.
    let rows = readable_rows(data, caller);
    for p in unwritable(data, &marked, action, caller, existing) {
        // A hidden field is never named: the top-level field sent stands for it.
        let name = match path_exists(&rows, &p) {
            true => p,
            false => p.split('.').next().unwrap_or(&p).to_owned(),
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    if !names.is_empty() {
        let names: Vec<String> = names.iter().map(|p| format!("`{p}`")).collect();
        return Err(ApiError::Forbidden(format!(
            "You don't have permission to write {}.",
            names.join(", ")
        )));
    }
    let marked = Value::Object(marked);
    let errors = validate_as(c, mode, &marked, existing, caller)
        .err()
        .unwrap_or_default();
    if errors.is_empty() {
        // Validation dropped every hidden key, as it drops any `null` in a new row or a
        // group not yet stored: one there sets nothing, so the write goes ahead as it would
        // with a key naming no field. A `null` anywhere else is reported, so isn't here.
        return Ok(());
    }
    let doc = merged(data, &marked, existing);
    match hide_errors(c, ApiError::Validation(errors), caller, Some(&doc)) {
        ApiError::Validation(errors) => Err(ApiError::Validation(
            errors
                .into_iter()
                .map(|e| FieldError {
                    path: match e.path.strip_suffix(UNKNOWN_MARK) {
                        Some(p) => p.to_owned(),
                        None => e.path,
                    },
                    ..e
                })
                .collect(),
        )),
        e => Err(e),
    }
}

/// A filter that matches nothing.
fn nothing() -> Filter {
    Filter::Any(Vec::new())
}

/// Every profile field some rule reads as `$user.<name>`, on any collection or global.
pub(crate) fn profile_fields(schemas: &Schemas) -> Vec<String> {
    let mut names: Vec<String> = schemas
        .all()
        .iter()
        .flat_map(|c| all_rules(&c.schema))
        .flat_map(|r| {
            profile_names(&r)
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Whether a rule the request can reach reads a profile field. Rules that don't match the
/// request's collections never compile for it, and a rule missing a profile value it needed
/// fails closed anyway, so this only decides whether the lookup is worth making.
fn needs_profile(schemas: &Schemas, reach: &Reach) -> bool {
    // A read is of either copy, so `readDrafts` counts as reading.
    let read = |c: &Collection| {
        c.schema.access.as_ref().is_some_and(|a| {
            [&a.read, &a.read_drafts]
                .into_iter()
                .flatten()
                .any(reads_profile)
        })
    };
    let any_action = |c: &Collection| {
        c.schema.access.as_ref().is_some_and(|a| {
            [
                &a.read,
                &a.create,
                &a.update,
                &a.delete,
                &a.read_drafts,
                &a.read_versions,
                &a.publish,
            ]
            .into_iter()
            .flatten()
            .any(reads_profile)
        })
    };
    let start = match reach {
        Reach::Nothing => return false,
        Reach::Everything => return schemas.all().iter().any(|c| read(c)),
        // Folders answer to the rules of the collections they hold: reading one, every
        // collection's read rule (`folder_reads`); moving what's in one, theirs to change.
        Reach::EveryRule => return schemas.all().iter().any(|c| any_action(c)),
        Reach::From(c) if c.is_folders() => {
            return schemas.all().iter().any(|c| any_action(c));
        }
        Reach::From(c) => c,
    };
    if any_action(start) {
        return true;
    }
    // Every collection reachable through links and joins: populate, virtual fields, joins
    // and filters only ever read those.
    let links = |c: &Collection| -> Vec<String> {
        c.schema
            .relation_targets()
            .into_iter()
            .map(str::to_owned)
            .chain(c.schema.join_fields().into_iter().map(|j| j.collection))
            .collect()
    };
    let mut seen = vec![start.schema.slug.clone()];
    let mut queue = links(start);
    while let Some(slug) = queue.pop() {
        if seen.contains(&slug) {
            continue;
        }
        let Some(c) = schemas.get(&slug) else {
            continue;
        };
        if c.is_folders() {
            return schemas.all().iter().any(|c| read(c));
        }
        if read(&c) {
            return true;
        }
        queue.extend(links(&c));
        seen.push(slug);
    }
    false
}

impl Access {
    /// Loads the caller's profile once, and only when a rule the request can reach reads one
    /// of its fields. Admins pass every rule, so theirs is never needed.
    pub(crate) async fn new(
        state: &AppState,
        principal: Principal,
        reach: Reach<'_>,
    ) -> Result<Self, ApiError> {
        let user = match principal.identity() {
            None => None,
            Some(identity) => {
                let mut user = Map::new();
                if identity.role != "admin"
                    && needs_profile(&state.schemas, &reach)
                    && let Some(users) = state.schemas.get(USERS)
                {
                    match documents::get(
                        &state.pool,
                        users.id,
                        identity.user_id,
                        DocCopy::Published,
                    )
                    .await
                    {
                        Ok(doc) => user = doc.data.0,
                        Err(DbError::NotFound) => {}
                        Err(e) => return Err(e.into()),
                    }
                }
                user.insert("id".into(), identity.user_id.to_string().into());
                user.insert("role".into(), identity.role.clone().into());
                Some(user)
            }
        };
        Ok(Self {
            principal,
            user,
            schemas: state.schemas.clone(),
            drafts: OnceLock::new(),
            linked: OnceLock::new(),
            visible: Mutex::new(HashMap::new()),
        })
    }

    pub(crate) fn schemas(&self) -> &Schemas {
        &self.schemas
    }

    /// How a signed-out caller would read, to decide what may be cached or linked publicly.
    pub(crate) fn anonymous(&self) -> Access {
        Access {
            principal: Principal::Anonymous,
            user: None,
            schemas: self.schemas.clone(),
            drafts: OnceLock::new(),
            linked: OnceLock::new(),
            visible: Mutex::new(HashMap::new()),
        }
    }

    /// The same caller on a request that doesn't work on drafts, as every publish request
    /// is: links read as what's published. For a publish inside a caller's transaction
    /// whose `Access` has written a draft already.
    pub(crate) fn published_twin(&self) -> Access {
        Access {
            principal: self.principal.clone(),
            user: self.user.clone(),
            schemas: self.schemas.clone(),
            drafts: OnceLock::from(false),
            linked: OnceLock::new(),
            visible: Mutex::new(HashMap::new()),
        }
    }

    /// The same caller as a new request sees them, nothing read yet: for each row of an
    /// import, which fixes its own drafts flag (`write_copy`) as a request does.
    pub(crate) fn fresh(&self) -> Access {
        Access {
            principal: self.principal.clone(),
            user: self.user.clone(),
            schemas: self.schemas.clone(),
            drafts: OnceLock::new(),
            linked: OnceLock::new(),
            visible: Mutex::new(HashMap::new()),
        }
    }

    /// Whether the caller may read every document of `c`: its read is an unconditional
    /// `Allow`, not a filter.
    pub(crate) fn reads_every_document(&self, c: &Collection) -> bool {
        matches!(self.allows(Action::Read, c), Compiled::Allow)
    }

    /// Whether the caller may change any account, as the users routes decide.
    pub(crate) fn manages_users(&self) -> bool {
        manages_users(&self.principal)
    }

    /// Whether the caller could write a profile with `action` through the users routes:
    /// making one takes managing users; changing one, their own will do (`self_or_admin`).
    pub(crate) fn writes_users(&self, action: Action) -> bool {
        self.principal.require().is_ok() && (self.manages_users() || action == Action::Update)
    }

    /// Whether the caller may do `action` to some document of `c`, if only where a filter
    /// matches.
    pub(crate) fn permits_any(&self, action: Action, c: &Collection) -> bool {
        !matches!(self.allows(action, c), Compiled::Deny)
    }

    pub(crate) fn caller(&self) -> Caller<'_> {
        Caller {
            user: self.user.as_ref(),
            ..caller_of(&self.principal)
        }
    }

    /// `c` as the caller can read it.
    fn shape(&self, c: &Collection) -> Shape {
        let key = (c.id, c.schema_version);
        let visible = || self.visible.lock().expect("never held across a panic");
        if let Some(shape) = visible().get(&key) {
            return shape.clone();
        }
        // Worked out unlocked: following a virtual field's links reads other collections.
        let caller = self.caller();
        let fields = c.schema.data();
        let lookup = |slug: &str| {
            self.schemas
                .get(slug)
                .filter(|t| t.schema.kind == CollectionKind::Collection)
                .filter(|t| self.linked_of(t).is_some())
                .map(|t| t.schema.0.clone())
        };
        let named = readable_fields(fields, &caller);
        let named = match reached_fields(&named, &caller, &lookup) {
            Some(reached) => Cow::Owned(reached),
            None => named,
        };
        let shape = Shape {
            named: match named {
                Cow::Borrowed(_) => None,
                Cow::Owned(fields) => Some(Arc::new(c.schema.with_data(fields))),
            },
            rows: match readable_rows(fields, &caller) {
                Cow::Borrowed(_) => None,
                Cow::Owned(fields) => Some(Arc::new(fields)),
            },
            blocks: has_blocks(fields),
        };
        visible().entry(key).or_insert(shape).clone()
    }

    /// `c` as filters and paths may name it, when some of it is hidden from the caller.
    fn pruned(&self, c: &Collection) -> Pruned {
        self.shape(c).named
    }

    /// `doc` of `c` without the fields the caller can't read, and with rows of removed block
    /// types cut down to their `id` and `blockType`, whoever reads them.
    pub(crate) fn strip(&self, c: &Collection, doc: &mut Value) {
        let Value::Object(doc) = doc else { return };
        let shape = self.shape(c);
        match (&shape.rows, shape.blocks) {
            (Some(visible), _) => strip_to(c.schema.data(), visible, doc),
            (None, true) => strip_to(c.schema.data(), c.schema.data(), doc),
            (None, false) => {}
        }
    }

    /// Whether the caller can read every field along `path` in `c`: whether it's still
    /// there once what they can't read is pruned.
    pub(crate) fn reads(&self, c: &Collection, path: &str) -> bool {
        path_exists(&self.readable_fields(c), path)
    }

    /// Whether the caller can read field `path` of `c` (top level, or through groups as
    /// `seo.title`) and all it holds, at any depth.
    pub(crate) fn reads_whole(&self, c: &Collection, path: &str) -> bool {
        let mut fields = c.schema.data().to_vec();
        let mut field = None;
        for name in path.split('.') {
            let found = fields.iter().find(|f| f.name == name).cloned();
            fields = match found.as_ref().map(|f| &f.kind) {
                Some(tachyon_core::FieldKind::Group { fields }) => {
                    tachyon_core::schema::data_fields(fields).into_owned()
                }
                _ => vec![],
            };
            field = found;
        }
        self.reads(c, path)
            && field.is_none_or(|f| !hides(std::slice::from_ref(&f), &self.caller()))
    }

    /// Whether the caller can read everything `input`, a write to `c`, names: whether
    /// `strip` leaves it as it is.
    pub(crate) fn reads_all(&self, c: &Collection, input: &Value) -> bool {
        let mut seen = input.clone();
        self.strip(c, &mut seen);
        seen == *input
    }

    /// The fields of `c` the caller can read: all a filter or sort may name.
    pub(crate) fn readable_fields<'c>(&self, c: &'c Collection) -> Visible<'c> {
        match self.pruned(c) {
            Some(schema) => Visible::Some(schema),
            None => Visible::All(c.schema.data()),
        }
    }

    /// Another collection's schema as the caller can read it, for filters through links;
    /// `None` for one they can't read at all, as for one that doesn't exist.
    pub(crate) fn lookup(&self, slug: &str) -> Option<CollectionSchema> {
        let c = self
            .schemas
            .get(slug)
            .filter(|c| c.schema.kind == CollectionKind::Collection)
            .filter(|c| self.linked_of(c).is_some())?;
        Some(match self.pruned(&c) {
            Some(schema) => (*schema).clone(),
            None => c.schema.0.clone(),
        })
    }

    /// `e`, with validation errors about fields of `c` the caller can't read folded into
    /// one that names none of them; `doc` is the document validated, when there is one.
    pub(crate) fn hide(
        &self,
        c: &Collection,
        e: ApiError,
        doc: Option<&Map<String, Value>>,
    ) -> ApiError {
        hide_errors(c, e, &self.caller(), doc)
    }

    /// `validate_as`, for this caller.
    pub(crate) fn validate(
        &self,
        c: &Collection,
        mode: Mode,
        input: &Value,
        existing: Option<&Map<String, Value>>,
    ) -> Result<Map<String, Value>, Vec<FieldError>> {
        validate_as(c, mode, input, existing, &self.caller())
    }

    /// `validate_restore_as` of `input`, a restore's whole copy, over `kept`, the copy it
    /// replaces, for this caller (`validate_as`).
    pub(crate) fn validate_restore(
        &self,
        c: &Collection,
        mode: Mode,
        input: &Value,
        kept: &Map<String, Value>,
    ) -> Result<Map<String, Value>, Vec<FieldError>> {
        let (fields, caller) = (c.schema.data(), self.caller());
        let visible =
            |path: &str, doc: &Map<String, Value>| error_visible(fields, path, &caller, Some(doc));
        validate_restore_as(mode, fields, input, kept, &visible)
    }

    /// Whether the caller is shown an error at `path` of `c`'s document `doc`, as `hide`
    /// shows it.
    pub(crate) fn shows_error(
        &self,
        c: &Collection,
        path: &str,
        doc: Option<&Map<String, Value>>,
    ) -> bool {
        error_visible(c.schema.data(), path, &self.caller(), doc)
    }

    /// Whether the field at `path` of `c`'s document `doc` is one the caller can neither
    /// read, create or update. A link there wasn't put there by them, and judging it would
    /// answer by what it holds; one they write but can't read, at create or after, may hold
    /// a link they added.
    pub(crate) fn blind_to(
        &self,
        c: &Collection,
        path: &str,
        doc: Option<&Map<String, Value>>,
    ) -> bool {
        // A global has no create: it's only ever updated.
        let writes: &[Action] = match c.schema.kind {
            CollectionKind::Global => &[Action::UpdateGlobal],
            _ => &[Action::Create, Action::Update],
        };
        let (fields, caller) = (c.schema.data(), self.caller());
        !error_visible(fields, path, &caller, doc)
            && !(writes.iter())
                .any(|&a| tachyon_core::access::path_writable(fields, path, a, &caller, doc))
    }

    /// A 403 naming each field in `input` the caller may not write with `action`, over
    /// `existing` (the stored document) when it's known.
    pub(crate) fn writes(
        &self,
        c: &Collection,
        input: &Value,
        action: Action,
        existing: Option<&Map<String, Value>>,
    ) -> Result<(), ApiError> {
        // Validated as the write will be (`write_copy`): its draft leniently, what's
        // published in full.
        let mode = match c.schema.drafts() {
            true => Mode::Draft,
            false => Mode::Full,
        };
        refuse_fields(c, input, action, &self.caller(), existing, mode)
    }

    /// The role default, narrowed by a key's scopes when `scoped`; otherwise what a key's
    /// owner may do, whatever its scopes.
    fn by_role_in(&self, action: Action, slug: &str, scoped: bool) -> Decision {
        match &self.principal {
            Principal::Anonymous => decide_anonymous(action),
            Principal::User { identity, .. }
            | Principal::Key { identity, .. }
            | Principal::Preview { identity, .. } => decide(
                &identity.abilities,
                self.principal.scopes().filter(|_| scoped),
                action,
                slug,
            ),
        }
    }

    fn rule<'c>(&self, action: Action, c: &'c Collection) -> Option<&'c Rule> {
        let a = c.schema.access.as_ref()?;
        match action {
            Action::Read => a.read.as_ref(),
            Action::Create => a.create.as_ref(),
            Action::Update | Action::UpdateGlobal => a.update.as_ref(),
            Action::Delete => a.delete.as_ref(),
            Action::ReadDrafts => a.read_drafts.as_ref(),
            Action::ReadVersions => a.read_versions.as_ref(),
            Action::Publish => a.publish.as_ref(),
            Action::Schemas | Action::Users => None,
        }
    }

    /// A 403 when an API key's scopes don't cover `action` on `slug`, whatever the rules say.
    /// A preview token's is the 404 (see `refuse`).
    pub(crate) fn scope(&self, action: Action, slug: &str) -> Result<(), ApiError> {
        match self.principal.scopes() {
            Some(scopes) if !scopes_allow(scopes, action, slug) => Err(self.refuse()),
            _ => Ok(()),
        }
    }

    /// What `action` on `c` comes to for this caller: its rule, compiled, or the role default
    /// where there's none. An Author's own-only default is `Allow` here; `actor` carries it.
    pub(crate) fn allows(&self, action: Action, c: &Collection) -> Compiled {
        self.allows_in(action, c, true)
    }

    /// `allows`, or with `scoped` false what a key's owner may do, whatever its scopes:
    /// only for what publishing reads on a `:publish` key's behalf (Ruling T1-2).
    fn allows_in(&self, action: Action, c: &Collection, scoped: bool) -> Compiled {
        let slug = c.schema.slug.as_str();
        if scoped && self.scope(action, slug).is_err() {
            return Compiled::Deny;
        }
        // A profile reads like content wherever a document links to it (populate, filters,
        // virtuals, joins, references); field rules hide what's private. Accounts are
        // listed and changed only through their own routes, which check self-or-admin.
        if slug == USERS {
            return match action {
                Action::Read if self.by_role_in(action, USERS, scoped) != Decision::Deny => {
                    Compiled::Allow
                }
                _ => Compiled::Deny,
            };
        }
        let reads = matches!(
            action,
            Action::Read | Action::ReadDrafts | Action::ReadVersions
        );
        let own = match self.rule(action, c) {
            // A write rule lets signed-out callers in only when it says so.
            Some(rule) if !reads && !self.caller().signed_in && !rule.admits_signed_out() => {
                Compiled::Deny
            }
            Some(rule) => {
                let lookup = |s: &str| self.schemas.lookup(s);
                compile(rule, &self.caller(), c.schema.data(), &lookup)
            }
            None if self.by_role_in(action, slug, scoped) == Decision::Deny => Compiled::Deny,
            None => Compiled::Allow,
        };
        match (c.is_folders() && action == Action::Read, own) {
            (true, Compiled::Allow) => self.folder_reads(c, scoped),
            (true, Compiled::Filter(f)) => match self.folder_reads(c, scoped) {
                Compiled::Allow => Compiled::Filter(f),
                Compiled::Deny => Compiled::Deny,
                Compiled::Filter(g) => Compiled::Filter(Filter::All(vec![f, g])),
            },
            (_, own) => own,
        }
    }

    /// The folders of `folders` the caller may read besides its own read rule: those for
    /// a collection they can read, and those for no collection in particular. Every read
    /// of a folder, linked or asked for, goes through it, so a hidden one is missing.
    fn folder_reads(&self, folders: &Collection, scoped: bool) -> Compiled {
        // Every collection a folder may list, folders on or not, so turning a collection's
        // folders off never opens the folders made for it.
        let all = self.schemas.all();
        let listable = tachyon_db::folders::listable(all.iter().map(|c| &c.schema.0));
        let readable: Vec<&str> = all
            .iter()
            .filter(|c| listable.contains(&c.schema.slug))
            .filter(|c| self.allows_in(Action::Read, c, scoped) != Compiled::Deny)
            .map(|c| c.schema.slug.as_str())
            .collect();
        if readable.len() == listable.len() {
            return Compiled::Allow;
        }
        // Stored lists name listable collections, never an empty one.
        let mut any: Vec<Value> = readable
            .iter()
            .map(|s| json!({"collections": {"contains": s}}))
            .collect();
        any.push(json!({"collections": {"exists": false}}));
        let Value::Object(group) = json!({"or": any}) else {
            unreachable!("an object")
        };
        let lookup = |s: &str| self.schemas.lookup(s);
        compile(
            &Rule::Where(group),
            &self.caller(),
            folders.schema.data(),
            &lookup,
        )
    }

    /// A refusal that mustn't say why: sign in first when signed out (Ruling F-6), else a
    /// 404, as for what isn't there.
    pub(crate) fn hidden(&self) -> ApiError {
        match self.principal {
            Principal::Anonymous => self.refuse(),
            _ => ApiError::NotFound,
        }
    }

    /// The refusal for this caller: sign in first, or not allowed. A preview token gets
    /// the 404 a missing document gets (D15), so it can't tell refused from missing.
    pub(crate) fn refuse(&self) -> ApiError {
        match self.principal {
            Principal::Anonymous => ApiError::Unauthorized("Sign in first.".into()),
            Principal::Preview { .. } => ApiError::NotFound,
            _ => ApiError::Forbidden("You don't have permission to do this.".into()),
        }
    }

    /// `action` on `c` as a whole: refused, or allowed where the filter matches (`None`:
    /// everywhere).
    pub(crate) fn permit(
        &self,
        action: Action,
        c: &Collection,
    ) -> Result<Option<Filter>, ApiError> {
        self.scope(action, &c.schema.slug)?;
        match self.allows(action, c) {
            Compiled::Allow => Ok(None),
            Compiled::Filter(f) => Ok(Some(f)),
            Compiled::Deny => Err(self.refuse()),
        }
    }

    /// Whether the role default limits `action` on `c` to documents the caller created
    /// (only when `c` has no rule for it). `allows` reads that as `Allow`.
    fn own_only(&self, action: Action, c: &Collection) -> bool {
        self.own_only_in(action, c, true)
    }

    /// `own_only`, scoped as `allows_in` is.
    fn own_only_in(&self, action: Action, c: &Collection, scoped: bool) -> bool {
        self.rule(action, c).is_none()
            && self.by_role_in(action, &c.schema.slug, scoped) == Decision::OwnOnly
    }

    /// Who the database records as writing, and whether the role default limits them to
    /// documents they created.
    pub(crate) fn actor(&self, action: Action, c: &Collection) -> Option<Actor> {
        let own_only = self.own_only(action, c);
        self.principal.identity().map(|i| Actor {
            id: i.user_id,
            own_only,
        })
    }

    /// Whether the request works on drafts (see `drafts`). Asking fixes the answer.
    pub(crate) fn drafts(&self) -> bool {
        *self.drafts.get_or_init(|| false)
    }

    /// Makes the request one that works on drafts. Refused once anything has been read
    /// without them, since what was read then would no longer match.
    fn use_drafts(&self) -> Result<(), ApiError> {
        match self.drafts.set(true) {
            Ok(()) => Ok(()),
            Err(_) if self.drafts() => Ok(()),
            Err(_) => {
                debug_assert!(false, "drafts turned on after a published read");
                Err(ApiError::Internal(
                    "drafts were asked for after reading began".into(),
                ))
            }
        }
    }

    /// The copy a write to `c` changes: its draft when it has drafts, which makes the
    /// request one that works on drafts.
    pub(crate) fn write_copy(&self, c: &Collection) -> Result<DocCopy, ApiError> {
        if c.schema.drafts() {
            self.use_drafts()?;
            Ok(DocCopy::Draft)
        } else {
            Ok(DocCopy::Published)
        }
    }

    /// How the caller reads `c`'s drafts, given its `read` filter: the read rule and the
    /// `readDrafts` rule both judge the draft, and an own-only right narrows it to what they
    /// created. `None` when `c` has no drafts or they may not read them. Nobody created a
    /// global, so an own-only right reaches no global's draft.
    fn draft_readable(&self, c: &Collection, read: Option<Filter>) -> Option<Readable> {
        self.draft_readable_in(c, read, true)
    }

    /// `draft_readable`, scoped as `allows_in` is.
    fn draft_readable_in(
        &self,
        c: &Collection,
        read: Option<Filter>,
        scoped: bool,
    ) -> Option<Readable> {
        if !c.schema.drafts() {
            return None;
        }
        let drafts = match self.allows_in(Action::ReadDrafts, c, scoped) {
            Compiled::Deny => return None,
            Compiled::Allow => None,
            Compiled::Filter(f) => Some(f),
        };
        let owner = match self.own_only_in(Action::ReadDrafts, c, scoped) {
            false => None,
            true if c.schema.kind == CollectionKind::Global => return None,
            true => Some(self.principal.identity()?.user_id),
        };
        Some(Readable {
            filter: both(read, drafts),
            copy: DocCopy::Draft,
            owner,
            otherwise: None,
        })
    }

    /// How the caller reads a document of `c` that something links to: with `drafts`, as
    /// its draft where they may read that draft, else as what's published where they may
    /// read that. Filters through links, joins, populate, virtuals, rendering, link checks
    /// and slug lookups all read linked documents this way.
    fn linked_in(&self, c: &Collection, drafts: bool) -> Option<Readable> {
        let read = self.readable_in(c, false)?;
        match self.readable_in(c, drafts) {
            Some(draft) if draft.copy == DocCopy::Draft => Some(Readable {
                otherwise: Some(Box::new(read)),
                ..draft
            }),
            _ => Some(read),
        }
    }

    /// How the caller reads documents of `c` that this request links to (see `linked_in`).
    pub(crate) fn linked_of(&self, c: &Collection) -> Option<Readable> {
        self.linked_in(c, self.links_drafts())
    }

    /// Whether what this request links to reads as drafts: when it works on drafts, but
    /// never for a share link, which shows only its own document's draft (D9).
    fn links_drafts(&self) -> bool {
        self.drafts() && !self.is_share()
    }

    /// How the caller reads `c`, its draft when `drafts` and they may read it there, else
    /// its published copy; `None` when they can't read `c`. Never both: a document asked
    /// for itself is read in one copy.
    fn readable_in(&self, c: &Collection, drafts: bool) -> Option<Readable> {
        let read = match self.allows(Action::Read, c) {
            Compiled::Deny => return None,
            Compiled::Allow => None,
            Compiled::Filter(f) => Some(f),
        };
        match drafts {
            true => self.draft_readable(c, read.clone()),
            false => None,
        }
        .or(Some(Readable::published(read)))
    }

    /// How the caller reads `c` in this request (see `drafts`), for documents asked for
    /// themselves (a get): one copy, no fallback. Links use `linked_of`, lists `listed_of`.
    pub(crate) fn readable_of(&self, c: &Collection) -> Option<Readable> {
        self.readable_in(c, self.drafts())
    }

    /// How the caller lists `c` in this request: as `linked_in` reads it, each document its
    /// draft where they may read that, else what's published. When every draft is theirs to
    /// read the fallback is dropped: with drafts on, every document has one.
    pub(crate) fn listed_of(&self, c: &Collection) -> Option<Readable> {
        let read = self.linked_in(c, self.drafts())?;
        match (&read.filter, read.owner) {
            (None, None) => Some(read.alone()),
            _ => Some(read),
        }
    }

    /// The copy of `c` a read asking for its draft (`draft`) gets: a 400 when `c` has no
    /// drafts, and a 403 when the caller may not read them (a 401 when signed out). Asking
    /// for it makes the request one that works on drafts. A preview token gets neither: it
    /// reads the published copy where there are no drafts, and its refusal is the 404.
    pub(crate) fn copy_for(&self, c: &Collection, draft: bool) -> Result<DocCopy, ApiError> {
        if !draft {
            return Ok(DocCopy::Published);
        }
        let slug = &c.schema.slug;
        if !c.schema.drafts() {
            if self.is_preview() {
                return Ok(DocCopy::Published);
            }
            return Err(ApiError::BadRequest(format!(
                "`draft`: `{slug}` has no drafts"
            )));
        }
        if self
            .readable_in(c, true)
            .is_none_or(|r| r.copy != DocCopy::Draft)
        {
            // Signed out is a 401, as every other refusal gives it (Ruling F-6).
            if matches!(self.principal, Principal::Anonymous) {
                return Err(self.refuse());
            }
            if self.is_preview() {
                return Err(ApiError::NotFound);
            }
            return Err(ApiError::Forbidden(format!(
                "`draft`: you don't have permission to read the drafts of `{slug}`"
            )));
        }
        self.use_drafts()?;
        Ok(DocCopy::Draft)
    }

    /// The rules an update or delete (`action`) on `c` runs under, before any document is
    /// looked at. `write_guard`, the global update and `/api/access` all decide by this.
    pub(crate) fn write_rules(&self, action: Action, c: &Collection) -> WriteRules {
        let read = match self.allows(Action::Read, c) {
            Compiled::Deny => return Err(WriteRefusal::Hidden),
            Compiled::Allow => None,
            Compiled::Filter(f) => Some(f),
        };
        let write = match self.allows(action, c) {
            Compiled::Deny => return Err(WriteRefusal::Refused),
            Compiled::Allow => None,
            Compiled::Filter(f) => Some(f),
        };
        Ok((read, write))
    }

    /// Whether the caller may create in `c`. A create rule can't depend on a document that
    /// doesn't exist yet: schemas refuse such rules when saved, and one that got through
    /// anyway refuses here.
    pub(crate) fn may_create(&self, c: &Collection) -> bool {
        self.allows(Action::Create, c) == Compiled::Allow
    }

    /// `/api/access`'s answer for `action` (update or delete) on `c`: conditional when either
    /// rule is a filter or the role default is own-only. With drafts, every write changes the
    /// draft, so it's judged as `guard_rules` and `global_guard` judge it: false when the
    /// caller may read no drafts there, conditional when only some.
    fn write_answer(&self, action: Action, c: &Collection) -> Value {
        let own_only = self.actor(action, c).is_some_and(|a| a.own_only);
        let Ok((read, write)) = self.write_rules(action, c) else {
            return false.into();
        };
        let read = match self.draft_readable(c, read.clone()) {
            Some(r) => r,
            None if c.schema.drafts() => return false.into(),
            None => Readable::published(read),
        };
        match (read.filter, read.owner, write) {
            (None, None, None) if !own_only => true.into(),
            _ => "conditional".into(),
        }
    }

    /// How the caller reads each collection's documents that this request links to (see
    /// `linked_in`). Globals are left out: nothing links to them.
    pub(crate) fn linked(&self) -> &HashMap<Uuid, Readable> {
        let drafts = self.links_drafts();
        self.linked.get_or_init(|| {
            self.schemas
                .all()
                .iter()
                .filter(|c| c.schema.kind == CollectionKind::Collection)
                .filter_map(|c| Some((c.id, self.linked_in(c, drafts)?)))
                .collect()
        })
    }

    /// `linked`, drafts and all, whatever this request works on, with the owner's rights
    /// as `publishable` has them: a key's scopes don't narrow it, so a key is never more
    /// permissive than its owner (Ruling T1-2). Every document the owner's save of a draft
    /// could link to, so one outside it is one they couldn't have added.
    pub(crate) fn linked_as_draft(&self) -> HashMap<Uuid, Readable> {
        self.schemas
            .all()
            .iter()
            .filter(|c| c.schema.kind == CollectionKind::Collection)
            .filter_map(|c| {
                let read = match self.allows_in(Action::Read, c, false) {
                    Compiled::Deny => return None,
                    Compiled::Allow => None,
                    Compiled::Filter(f) => Some(f),
                };
                let published = Readable::published(read.clone());
                let linked = match self.draft_readable_in(c, read, false) {
                    Some(draft) if draft.copy == DocCopy::Draft => Readable {
                        otherwise: Some(Box::new(published)),
                        ..draft
                    },
                    _ => published,
                };
                Some((c.id, linked))
            })
            .collect()
    }

    /// Each collection, globals too, as the caller reads it in one copy: drafts where they
    /// may read them there (`drafts`), else published. A global can link to a document, so
    /// it can be one of that document's references.
    pub(crate) fn readable_with_globals(&self, drafts: bool) -> HashMap<Uuid, Readable> {
        self.schemas
            .all()
            .iter()
            .filter_map(|c| Some((c.id, self.readable_in(c, drafts)?)))
            .collect()
    }

    /// Whether the caller is a preview token, which reads its one document and nothing
    /// that links to it.
    pub(crate) fn is_preview(&self) -> bool {
        matches!(self.principal, Principal::Preview { .. })
    }

    /// Whether document `id` of `c` reads as its draft in this request: when it works on
    /// drafts and `c` has them, but for a share link only its own document does (D9). A
    /// document linking to itself reads as published there too, yet gets this answer.
    pub(crate) fn reads_draft_of(&self, c: &Collection, id: Uuid) -> bool {
        self.drafts()
            && c.schema.drafts()
            && match &self.principal {
                Principal::Preview { token, .. } if token.scope == PreviewScope::Share => {
                    token.collection_id == c.id && token.document_id == id
                }
                _ => true,
            }
    }

    /// Whether the caller is a share link: its own document reads as a draft, and what it
    /// links to as published, one level deep.
    pub(crate) fn is_share(&self) -> bool {
        matches!(&self.principal, Principal::Preview { token, .. } if token.scope == PreviewScope::Share)
    }

    /// Whether the caller is an Admin whose credential no key scope narrows: a session, or
    /// a key with the `admin` scope. Only they may see everything, such as how many
    /// documents link to one.
    pub(crate) fn unscoped_admin(&self) -> bool {
        self.caller().admin
            && !self.is_preview()
            && self
                .principal
                .scopes()
                .is_none_or(|s| s.contains(&Scope::Admin))
    }

    /// Whether the caller may read `copy` of document `doc` of `c`, which they just wrote.
    pub(crate) async fn can_read(
        &self,
        pool: &PgPool,
        c: &Collection,
        doc: Uuid,
        copy: DocCopy,
    ) -> Result<bool, ApiError> {
        Ok(self.read_copy(pool, c, doc, copy).await?.is_some())
    }

    /// `copy` of document `doc` of `c`, when the caller may read that copy of it.
    pub(crate) async fn read_copy(
        &self,
        pool: &PgPool,
        c: &Collection,
        doc: Uuid,
        copy: DocCopy,
    ) -> Result<Option<Document>, ApiError> {
        let read = self
            .readable_in(c, copy == DocCopy::Draft)
            .filter(|r| r.copy == copy);
        Ok(match read {
            None => None,
            Some(r) => {
                let one = HashMap::from([(c.id, r)]);
                get_many_readable(pool, &[doc], &one)
                    .await?
                    .pop()
                    .map(|(_, d)| d)
            }
        })
    }

    /// How the caller reads the document a job works on, of `c`: its draft where `c` has
    /// drafts (`ReadDrafts` and the read rule), else its published copy. `None` when they
    /// can't, and then the job doesn't show its kept problem.
    pub(crate) fn job_readable(&self, c: &Collection) -> Option<Readable> {
        let drafts = c.schema.drafts();
        self.readable_in(c, drafts)
            .filter(|r| (r.copy == DocCopy::Draft) == drafts)
    }

    /// How the caller reads a document of `c` to name it: its draft where they may read
    /// that, else what's published (`linked_in`).
    pub(crate) fn title_readable(&self, c: &Collection) -> Option<Readable> {
        self.linked_in(c, true)
    }

    /// Document `id` of `c` as this request reads it, when the caller may; a 404 when they
    /// may not. Always through the read filter, copy and owner together: an own-only draft
    /// read must never fall back to a plain get.
    pub(crate) async fn read_one(
        &self,
        pool: &PgPool,
        c: &Collection,
        id: Uuid,
    ) -> Result<Document, ApiError> {
        self.scope(Action::Read, &c.schema.slug)?;
        let read = self.readable_of(c).ok_or(ApiError::NotFound)?;
        let read = HashMap::from([(c.id, read)]);
        get_many_readable(pool, &[id], &read)
            .await?
            .pop()
            .map(|(_, doc)| doc)
            .ok_or(ApiError::NotFound)
    }

    /// How the caller reads `c`'s drafts, whatever this request works on: `None` when they
    /// may read none (or `c` has none). Asking changes nothing about the request.
    pub(crate) fn draft_read(&self, c: &Collection) -> Option<Readable> {
        self.readable_in(c, true)
            .filter(|r| r.copy == DocCopy::Draft)
    }

    /// Those of `ids` whose draft the caller may read (see `draft_read`).
    pub(crate) async fn draft_readable_ids(
        &self,
        pool: &PgPool,
        c: &Collection,
        ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, ApiError> {
        let Some(read) = self.draft_read(c) else {
            return Ok(HashSet::new());
        };
        let one = HashMap::from([(c.id, read)]);
        Ok(readable_ids(pool, ids, &one).await?.into_iter().collect())
    }

    /// Whether the caller may read the published copy of document `id` of `c`.
    async fn sees_published(
        &self,
        db: impl sqlx::PgExecutor<'_>,
        c: &Collection,
        id: Uuid,
    ) -> Result<bool, ApiError> {
        let Some(read) = self.readable_in(c, false) else {
            return Ok(false);
        };
        let one = HashMap::from([(c.id, read)]);
        Ok(!readable_ids(db, &[id], &one).await?.is_empty())
    }

    /// Whether the caller may read either copy of document `id` of `c`.
    pub(crate) async fn sees(
        &self,
        pool: &PgPool,
        c: &Collection,
        id: Uuid,
    ) -> Result<bool, ApiError> {
        for drafts in [false, true] {
            if let Some(r) = self.readable_in(c, drafts)
                && (r.copy == DocCopy::Draft) == drafts
            {
                let one = HashMap::from([(c.id, r)]);
                if !readable_ids(pool, &[id], &one).await?.is_empty() {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Whether account `id` is the caller's own, as the account routes judge it.
    fn is_own_account(&self, id: Uuid) -> bool {
        self.principal.require().is_ok_and(|me| me.user_id == id)
    }

    /// Whether the caller may read account `id`'s profile, as `GET /api/users/{id}` lets
    /// them: their own always when signed in or using a key with the `admin` scope, anyone's
    /// when they manage users and the read rule allows. Other keys and preview links see none.
    pub(crate) async fn sees_account(
        &self,
        pool: &PgPool,
        users: &Collection,
        id: Uuid,
    ) -> Result<bool, ApiError> {
        if self.is_own_account(id) {
            return match documents::get(pool, users.id, id, DocCopy::Published).await {
                Ok(_) => Ok(true),
                Err(DbError::NotFound) => Ok(false),
                Err(e) => Err(e.into()),
            };
        }
        if self_or_admin(&self.principal, id).is_err() {
            return Ok(false);
        }
        self.sees(pool, users, id).await
    }

    /// The guard an update or delete of document `id` runs under: the read filter and the
    /// action's filter, both checked on the locked row. A document the caller can't read is
    /// a 404; one they can read but not change is a 403 (from the write, when it's a filter).
    /// With drafts, a write changes the draft, so it's the draft they must be able to read
    /// (`readDrafts` too, and their own for an own-only right), and the draft the guard
    /// judges. Reads through `conn`, or `pool` when `None`.
    pub(crate) async fn write_guard(
        &self,
        pool: &PgPool,
        mut conn: Option<&mut PgConnection>,
        action: Action,
        c: &Collection,
        id: Uuid,
    ) -> Result<Option<Filter>, ApiError> {
        let (read, write) = self.guard_rules(action, c)?;
        // Checked first so a hidden document is a 404; the guard checks it again under the
        // lock, so a change in between can only turn this into a 403. The owner never
        // changes, so it needn't be. A draft the caller can't read, of a document whose
        // published copy they can, is theirs to know about: a 403.
        if read.filter.is_some() || read.owner.is_some() {
            let one = HashMap::from([(c.id, read.clone())]);
            let found = match conn.as_deref_mut() {
                Some(conn) => readable_ids(conn, &[id], &one).await?,
                None => readable_ids(pool, &[id], &one).await?,
            };
            if found.is_empty() {
                let sees = async {
                    match conn {
                        Some(conn) => self.sees_published(conn, c, id).await,
                        None => self.sees_published(pool, c, id).await,
                    }
                };
                return Err(match read.copy {
                    DocCopy::Draft if sees.await? => self.refuse(),
                    _ => ApiError::NotFound,
                });
            }
        }
        Ok(both(read.filter, write))
    }

    /// What `write_guard` judges, worked out without looking at any document: how the
    /// caller reads the copy the write changes, and the action's own filter. A caller with
    /// a transaction open uses this, and lets the locked row be judged by both.
    pub(crate) fn guard_rules(
        &self,
        action: Action,
        c: &Collection,
    ) -> Result<(Readable, Option<Filter>), ApiError> {
        self.may_write(action, c)?;
        let (read, write) = match self.write_rules(action, c) {
            Err(WriteRefusal::Hidden) => return Err(ApiError::NotFound),
            // Refused for the whole collection, so a 403 before the readability check is
            // intended: it says nothing about this document.
            Err(WriteRefusal::Refused) => return Err(self.refuse()),
            Ok(filters) => filters,
        };
        let read = match self.draft_readable(c, read.clone()) {
            Some(r) => r,
            // Refused for the whole collection, as above.
            None if c.schema.drafts() => return Err(self.refuse()),
            None => Readable::published(read),
        };
        Ok((read, write))
    }

    /// Which of `ids` the caller may update, as an update judges each one (`may_change`):
    /// read as the update's copy, under the read and update filters together, and only
    /// their own with an own-only right. Refuses only as `guard_rules` refuses the whole
    /// collection; a document they may not update is just left out.
    pub(crate) async fn updatable_ids(
        &self,
        pool: &PgPool,
        c: &Collection,
        ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, ApiError> {
        let (read, write) = self.guard_rules(Action::Update, c)?;
        let own = self
            .actor(Action::Update, c)
            .filter(|a| a.own_only)
            .map(|a| a.id);
        let may = Readable {
            filter: both(read.filter, write),
            copy: read.copy,
            owner: own.or(read.owner),
            otherwise: None,
        };
        let one = HashMap::from([(c.id, may)]);
        Ok(readable_ids(pool, ids, &one).await?.into_iter().collect())
    }

    /// The refusals an update or delete (`action`) of `c` meets before any document is
    /// looked at, as `write_guard` gives them: so a refused caller hears that first, before
    /// anything about the request's parameters.
    pub(crate) fn may_write(&self, action: Action, c: &Collection) -> Result<(), ApiError> {
        self.scope(action, &c.schema.slug)?;
        match self.write_rules(action, c) {
            Err(WriteRefusal::Hidden) => Err(ApiError::NotFound),
            Err(WriteRefusal::Refused) => Err(self.refuse()),
            Ok((read, _))
                if c.schema.drafts() && self.draft_readable(c, read.clone()).is_none() =>
            {
                Err(self.refuse())
            }
            Ok(_) => Ok(()),
        }
    }

    /// How the caller reaches `c`'s trash, where everything takes `delete` (plan call 9):
    /// the copy a delete judges (the draft, with drafts, which makes the request one that
    /// works on drafts), the read filter (and `readDrafts`) with the delete filter, and
    /// only what they created when either right is own-only. The trash shows a document
    /// only this way, so one it doesn't reach is a 404.
    pub(crate) fn trash_readable(&self, c: &Collection) -> Result<Readable, ApiError> {
        let read = self.trash_rules(c)?;
        self.write_copy(c)?;
        Ok(read)
    }

    /// `trash_readable`, without making the request one that works on drafts: what a write
    /// already reading in another copy judges a trashed document by.
    pub(crate) fn trash_rules(&self, c: &Collection) -> Result<Readable, ApiError> {
        self.may_write(Action::Delete, c)?;
        let (read, delete) = self
            .write_rules(Action::Delete, c)
            .map_err(|_| self.refuse())?;
        let read = match self.draft_readable(c, read.clone()) {
            Some(r) => r,
            // `may_write` refused a drafts collection whose drafts they can't read.
            None => Readable::published(read),
        };
        let owner = match self.own_only(Action::Delete, c) {
            true => Some(self.user_id().ok_or_else(|| self.refuse())?),
            false => read.owner,
        };
        Ok(Readable {
            filter: both(read.filter, delete),
            owner,
            ..read
        })
    }

    /// What publishing or unpublishing document `id` of `c` runs under, judged on its draft
    /// once locked: the read, `readDrafts` and `publish` rules, and the creator for an
    /// own-only `readDrafts`. A key needs only the `:publish` scope (Ruling T1-2): its
    /// owner's rights decide what it may read to publish, and it reads nothing back. A
    /// document whose draft the caller can't read is a 404, or a 403 when they can read
    /// what's published; a global, whose existence isn't secret, is a 403. Reads through
    /// `conn`, or `pool` when `None`.
    pub(crate) async fn publish_guard(
        &self,
        pool: &PgPool,
        mut conn: Option<&mut PgConnection>,
        c: &Collection,
        id: Uuid,
    ) -> Result<Readable, ApiError> {
        let global = c.schema.kind == CollectionKind::Global;
        let draft = self.publish_rules(c)?;
        // Checked first so a hidden document is a 404; the lock checks it again.
        let one = HashMap::from([(c.id, draft.clone())]);
        let found = match conn.as_deref_mut() {
            Some(conn) => readable_ids(conn, &[id], &one).await?,
            None => readable_ids(pool, &[id], &one).await?,
        };
        if found.is_empty() {
            let known = match (global, conn.as_deref_mut()) {
                (true, Some(conn)) => documents::get(conn, c.id, id, DocCopy::Draft).await.is_ok(),
                (true, None) => documents::get(pool, c.id, id, DocCopy::Draft).await.is_ok(),
                (false, Some(conn)) => self.sees_published(conn, c, id).await?,
                (false, None) => self.sees_published(pool, c, id).await?,
            };
            if !known {
                return Err(ApiError::NotFound);
            }
            // Only distinguish ownership after the document is known to the caller.
            if let Some(owner) = draft.owner {
                let own = Readable {
                    owner: Some(owner),
                    ..Readable::published(None)
                };
                let one = HashMap::from([(c.id, own)]);
                let own = match conn {
                    Some(conn) => readable_ids(conn, &[id], &one).await?,
                    None => readable_ids(pool, &[id], &one).await?,
                };
                if own.is_empty() {
                    return Err(DbError::NotOwner.into());
                }
            }
            return Err(self.refuse());
        }
        Ok(draft)
    }

    /// Refuses unless the caller may share document `id` of `c`: `publish_guard`'s
    /// judgement (the read, `readDrafts` and `publish` rules on its draft, an own-only right
    /// meaning one they created) on the owner's rights, so a key's scopes don't apply: its
    /// `share` scope gated the route, and the owner's rights decide (D11). A draft they
    /// can't read is a 404, or a 403 for a global that's there; one they can read but not
    /// publish is a 403.
    pub(crate) async fn share_right(
        &self,
        pool: &PgPool,
        c: &Collection,
        id: Uuid,
    ) -> Result<(), ApiError> {
        let global = c.schema.kind == CollectionKind::Global;
        let sees = |r: Readable| async move {
            let one = HashMap::from([(c.id, r)]);
            Ok::<_, ApiError>(!readable_ids(pool, &[id], &one).await?.is_empty())
        };
        let draft = match self.allows_in(Action::Read, c, false) {
            Compiled::Deny => None,
            Compiled::Allow => self.draft_readable_in(c, None, false),
            Compiled::Filter(f) => self.draft_readable_in(c, Some(f), false),
        };
        let draft = match draft {
            Some(d) if sees(d.clone()).await? => d,
            _ if global && documents::get(pool, c.id, id, DocCopy::Draft).await.is_ok() => {
                return Err(self.refuse());
            }
            _ => return Err(ApiError::NotFound),
        };
        let refused = || {
            ApiError::Forbidden("Only someone who can publish this document can share it.".into())
        };
        let publish = match self.allows_in(Action::Publish, c, false) {
            Compiled::Deny => return Err(refused()),
            Compiled::Allow => None,
            Compiled::Filter(f) => Some(f),
        };
        // Nobody created a global, so an own-only right reaches none.
        let owner = match self.own_only_in(Action::Publish, c, false) {
            false => draft.owner,
            true if global => return Err(refused()),
            true => Some(self.user_id().ok_or_else(refused)?),
        };
        let publishable = Readable {
            filter: both(draft.filter, publish),
            owner,
            ..draft
        };
        match sees(publishable).await? {
            true => Ok(()),
            false => Err(refused()),
        }
    }

    /// For a share link's read: refused, as the 404 a missing document gets, unless its
    /// minter may still share document `id` of `c` (`share_right`, run per request).
    pub(crate) async fn still_shares(
        &self,
        pool: &PgPool,
        c: &Collection,
        id: Uuid,
    ) -> Result<(), ApiError> {
        match self.share_right(pool, c, id).await {
            Err(ApiError::Forbidden(_) | ApiError::NotFound) => Err(ApiError::NotFound),
            r => r,
        }
    }

    /// What publishing a document of `c` runs under, before any document is looked at (see
    /// `publish_guard`, which also judges the document): the draft under the read,
    /// `readDrafts` and `publish` rules. A 400 when `c` has no drafts; a 404 when the
    /// caller can't read the collection, or a 403 for a global; a 403 when they may not
    /// publish or read its drafts.
    fn publish_rules(&self, c: &Collection) -> Result<Readable, ApiError> {
        let slug = &c.schema.slug;
        // Callers check the `:publish` scope first, before anything about the request.
        if !c.schema.drafts() {
            return Err(ApiError::BadRequest(format!("`{slug}` has no drafts")));
        }
        let global = c.schema.kind == CollectionKind::Global;
        let read = match self.allows_in(Action::Read, c, false) {
            Compiled::Deny if !global => return Err(ApiError::NotFound),
            Compiled::Deny => return Err(self.refuse()),
            Compiled::Allow => None,
            Compiled::Filter(f) => Some(f),
        };
        let publish = match self.allows(Action::Publish, c) {
            Compiled::Deny => return Err(self.refuse()),
            Compiled::Allow => None,
            Compiled::Filter(f) => Some(f),
        };
        let draft = self
            .draft_readable_in(c, read, false)
            .ok_or_else(|| self.refuse())?;
        Ok(Readable {
            filter: both(draft.filter, publish),
            ..draft
        })
    }

    /// Refuses unless the caller may read the past versions of document `id` of `c`: its
    /// `readVersions` and read rules, and the creator for an own-only right, which reaches
    /// no global: judged on the draft together with every rule a read of the draft takes
    /// (`readDrafts` and its owner, Ruling T5-3), and where the draft fails them, on the
    /// published copy, since only what was published is then shown. Refused and missing are
    /// both a 404 (W1-R14), as is a document in the trash; a global, whose existence isn't
    /// secret, is refused with a 403 (Ruling T5-5), even before it's saved when a rule
    /// limits the caller. Answers whether they may also read the versions that were drafts.
    pub(crate) async fn versions_of(
        &self,
        pool: &PgPool,
        c: &Collection,
        id: Uuid,
    ) -> Result<bool, ApiError> {
        let global = c.schema.kind == CollectionKind::Global;
        let (versions, read) = self.versions_rules(c)?;
        // A rule could refuse even what isn't saved yet, so a global it limits is refused,
        // saved or not; only a global nothing limits can be missing, a 404.
        let limited = versions.filter.is_some();
        let refused = async || {
            // Saved in any copy counts: a global never published, or taken down, is still known.
            let saved = async |copy| documents::get(pool, c.id, id, copy).await.is_ok();
            let known = global
                && (limited
                    || (c.schema.drafts() && saved(DocCopy::Draft).await)
                    || saved(DocCopy::Published).await);
            match known {
                true => self.refuse(),
                false => ApiError::NotFound,
            }
        };
        let found = async |versions: &Readable| -> Result<bool, ApiError> {
            let one = HashMap::from([(c.id, versions.clone())]);
            Ok(!readable_ids(pool, &[id], &one).await?.is_empty())
        };
        // The draft's history takes every rule a read of the draft takes, `readDrafts` and
        // its owner included: judged by fewer, a draft hidden from the caller would still
        // tell them whether it passes the rest.
        if let Some(d) = self.draft_readable(c, read) {
            let draft = Readable {
                filter: both(d.filter, versions.filter.clone()),
                copy: DocCopy::Draft,
                owner: versions.owner.or(d.owner),
                otherwise: None,
            };
            if found(&draft).await? {
                return Ok(true);
            }
        }
        // Otherwise they're shown what was published, so that copy must pass the same
        // rules: one taken down, never published or failing them is hidden. Without
        // drafts, every version is of what was published.
        let published = Readable {
            copy: DocCopy::Published,
            ..versions
        };
        if found(&published).await? {
            return Ok(!c.schema.drafts());
        }
        Err(refused().await)
    }

    /// What reading the past versions of a document of `c` runs under, before any document
    /// is looked at (see `versions_of`, which also judges the document and picks the copy):
    /// the read and `readVersions` rules, and the creator for an own-only right. Also the
    /// read filter alone. Refusals are as `versions_of` gives them.
    fn versions_rules(&self, c: &Collection) -> Result<(Readable, Option<Filter>), ApiError> {
        let slug = &c.schema.slug;
        self.scope(Action::ReadVersions, slug)?;
        if !c.schema.versioned() {
            return Err(ApiError::BadRequest(format!("`{slug}` keeps no versions")));
        }
        let global = c.schema.kind == CollectionKind::Global;
        let refused = || match global {
            true => self.refuse(),
            false => ApiError::NotFound,
        };
        let rule = |action| match self.allows(action, c) {
            Compiled::Deny => Err(refused()),
            Compiled::Allow => Ok(None),
            Compiled::Filter(f) => Ok(Some(f)),
        };
        let read = rule(Action::Read)?;
        let filter = both(read.clone(), rule(Action::ReadVersions)?);
        let owner = match self.own_only(Action::ReadVersions, c) {
            false => None,
            true if global => return Err(refused()),
            true => Some(self.principal.identity().ok_or_else(refused)?.user_id),
        };
        // `versions_of` sets the copy it judges; `history_answers` reads only the rules.
        let versions = Readable {
            filter,
            copy: DocCopy::Published,
            owner,
            otherwise: None,
        };
        Ok((versions, read))
    }

    /// `/api/access`'s answers for drafts and history on `c`, added to `a`: `readDrafts`
    /// and `publish` when it has drafts, `readVersions` when it keeps versions. Each is
    /// judged as its routes judge it before looking at a document, and is conditional when
    /// a rule is a filter or the right is own-only, as `write_answer` is.
    fn history_answers(&self, c: &Collection, a: &mut Value) {
        let answer = |r: Option<Readable>| -> Value {
            match r {
                None => false.into(),
                Some(r) if r.filter.is_none() && r.owner.is_none() => true.into(),
                Some(_) => "conditional".into(),
            }
        };
        if c.schema.drafts() {
            // What `?draft=true` reads, which every draft route goes by.
            let drafts = self
                .readable_in(c, true)
                .filter(|r| r.copy == DocCopy::Draft);
            a["readDrafts"] = answer(drafts);
            let publish = match self.scope(Action::Publish, &c.schema.slug) {
                Ok(()) => self.publish_rules(c).ok(),
                Err(_) => None,
            };
            a["publish"] = answer(publish);
        }
        if c.schema.versioned() {
            a["readVersions"] = answer(self.versions_rules(c).ok().map(|(r, _)| r));
        }
    }

    /// What a published copy may link to: each collection's published documents the caller
    /// may read, as their key's owner would (see `publish_guard`). Globals are left out:
    /// nothing links to them.
    pub(crate) fn publishable(&self) -> HashMap<Uuid, Readable> {
        self.schemas
            .all()
            .iter()
            .filter(|c| c.schema.kind == CollectionKind::Collection)
            .filter_map(|c| {
                let read = match self.allows_in(Action::Read, c, false) {
                    Compiled::Deny => return None,
                    Compiled::Allow => None,
                    Compiled::Filter(f) => Some(f),
                };
                Some((c.id, Readable::published(read)))
            })
            .collect()
    }

    /// Who the caller acts for, as versions and publishing record them.
    pub(crate) fn user_id(&self) -> Option<Uuid> {
        self.principal.identity().map(|i| i.user_id)
    }

    /// The API key the caller came with, if any, which a job they schedule acts as.
    /// The caller's account, role and abilities, when signed in.
    pub(crate) fn identity(&self) -> Option<&tachyon_db::auth::Identity> {
        self.principal.identity()
    }

    /// The caller's key scopes, when it's a key (or a scoped token).
    pub(crate) fn key_scopes(&self) -> Option<&[tachyon_core::auth::Scope]> {
        self.principal.scopes()
    }

    pub(crate) fn key_id(&self) -> Option<Uuid> {
        match &self.principal {
            Principal::Key { key, .. } => Some(*key),
            _ => None,
        }
    }

    /// The guard a global's update runs under (see `write_guard`); a global's existence
    /// isn't secret, so one the caller can't read or change is refused, not hidden.
    pub(crate) fn global_guard(&self, c: &Collection) -> Result<Option<Filter>, ApiError> {
        let (read, write) = self
            .write_rules(Action::UpdateGlobal, c)
            .map_err(|_| self.refuse())?;
        let read = match self.draft_readable(c, read.clone()) {
            Some(r) => r.filter,
            None if c.schema.drafts() => return Err(self.refuse()),
            None => read,
        };
        Ok(both(read, write))
    }

    /// `f` with every relationship it reaches through, at any depth, guarded by the linked
    /// collections' read rules, so it can't find documents by what hidden ones hold.
    pub(crate) fn guard(&self, f: Filter) -> Filter {
        match f {
            Filter::All(parts) => Filter::All(parts.into_iter().map(|p| self.guard(p)).collect()),
            Filter::Any(parts) => Filter::Any(parts.into_iter().map(|p| self.guard(p)).collect()),
            Filter::Cond(mut c) => {
                c.target = self.guard_target(c.target);
                Filter::Cond(c)
            }
        }
    }

    fn guard_target(&self, t: Target) -> Target {
        match t {
            Target::Via {
                link,
                many,
                polymorphic,
                collections,
                inner,
                ..
            } => {
                let guards = collections
                    .iter()
                    .map(|slug| {
                        let read = self
                            .schemas
                            .get(slug)
                            .filter(|c| c.schema.kind == CollectionKind::Collection)
                            .and_then(|c| self.linked_of(&c));
                        let guard = read.unwrap_or_else(|| Readable::published(Some(nothing())));
                        (slug.clone(), guard)
                    })
                    .collect();
                Target::Via {
                    link,
                    many,
                    polymorphic,
                    collections,
                    inner: Box::new(self.guard_target(*inner)),
                    guards: Guards::Each(guards),
                }
            }
            Target::Row {
                list,
                inner,
                blocks,
            } => Target::Row {
                list,
                inner: Box::new(self.guard_target(*inner)),
                blocks,
            },
            other => other,
        }
    }
}

impl Access {
    /// `/api/access`'s answers for `c`, without its fields.
    fn answers(&self, c: &Collection) -> Value {
        let mut a = if c.schema.slug == USERS {
            let mut a = account_answers(&self.principal);
            a["read"] = answer(&self.allows(Action::Read, c));
            a
        } else if c.schema.kind == CollectionKind::Global {
            json!({
                "read": answer(&self.allows(Action::Read, c)),
                "update": self.write_answer(Action::UpdateGlobal, c),
            })
        } else {
            json!({
                "read": answer(&self.allows(Action::Read, c)),
                "create": self.may_create(c),
                "update": self.write_answer(Action::Update, c),
                "delete": self.write_answer(Action::Delete, c),
            })
        };
        if c.schema.slug != USERS {
            self.history_answers(c, &mut a);
        }
        if c.schema.kind != CollectionKind::Global {
            // What the import and export routes would let them do (S10). Users export only
            // for those who may list them, as their list route asks.
            a["import"] =
                (c.schema.allows_import() && crate::import::may_import(self, c, None)).into();
            a["export"] = (crate::export::may_export(self, c)
                && (c.schema.slug != USERS || self.manages_users()))
            .into();
        }
        a
    }

    /// `a`, the answers for `c`, with its `fields`: none allowing more than `a` does. A
    /// field is read in whichever copy the caller can read, so `readDrafts` opens it too.
    /// `stored` is the document's copy an update replaces, when the answer is for one: a
    /// conditional field update is then settled against it.
    fn with_fields(
        &self,
        c: &Collection,
        mut a: Value,
        stored: Option<&Map<String, Value>>,
        rules: &FieldRules<'_>,
    ) -> Value {
        let caller = self.caller();
        let yes = |k: &str| a[k] != false && !a[k].is_null();
        let gate = [
            yes("read") || yes("readDrafts"),
            yes("create"),
            yes("update"),
        ];
        a["fields"] = field_map(c, rules, gate, stored);
        if c.schema.slug == USERS && !self.manages_users() {
            // What a rule trusts, editing their own profile won't change.
            let fields = a["fields"].as_object_mut().expect("a map");
            for name in crate::auth::users::rule_fields(self.schemas(), c, &caller) {
                let Some(f) = fields.get_mut(&name) else {
                    continue;
                };
                f["update"] = false.into();
                if f.as_object()
                    .is_some_and(|m| m.values().all(|v| v == false))
                {
                    fields.remove(&name);
                }
            }
        }
        a
    }

    /// `c`'s entry in `/api/access`, or `None` when every answer would be false.
    fn entry(&self, c: &Collection) -> Option<Value> {
        let a = self.answers(c);
        (!none(&a)).then(|| self.with_fields(c, a, None, &FieldRules::new(c, self.caller())))
    }

    /// `a`, the answers for `c`, with each `"conditional"` settled for document `id` by
    /// the checks the routes themselves run, so the two can't disagree. `read` is settled
    /// on the published copy, as a read without `draft` sees it; `readDrafts` on the draft.
    async fn settle(
        &self,
        state: &AppState,
        c: &Collection,
        id: Uuid,
        mut a: Value,
    ) -> Result<Value, ApiError> {
        let pool = &state.pool;
        let global = c.schema.kind == CollectionKind::Global;
        let keys: Vec<String> = a.as_object().expect("a map").keys().cloned().collect();
        for k in keys {
            if a[&k] != "conditional" {
                continue;
            }
            let yes = match k.as_str() {
                "read" => self
                    .read_copy(pool, c, id, DocCopy::Published)
                    .await?
                    .is_some(),
                "readDrafts" => self.read_copy(pool, c, id, DocCopy::Draft).await?.is_some(),
                "readVersions" => passes(self.versions_of(pool, c, id).await)?,
                "publish" => {
                    self.scope(Action::Publish, &c.schema.slug).is_ok()
                        && passes(self.publish_guard(pool, None, c, id).await)?
                }
                "update" if global => self.may_update_global(pool, c).await?,
                // The account routes judge accounts, never the collection's write rules.
                "update" if c.schema.slug == USERS => self_or_admin(&self.principal, id).is_ok(),
                "update" => passes(may_change(None, state, self, Action::Update, c, id).await)?,
                "delete" => passes(may_change(None, state, self, Action::Delete, c, id).await)?,
                _ => unreachable!("no other answer is conditional"),
            };
            a[&k] = yes.into();
        }
        Ok(a)
    }

    /// Whether the caller may update global `c` as it's stored: `global_guard` judged on
    /// the copy the update writes, as the update's lock judges it. One never saved has
    /// nothing for a filter to match, so only a rule without one lets them save it.
    async fn may_update_global(&self, pool: &PgPool, c: &Collection) -> Result<bool, ApiError> {
        // Nobody created a global, so no role default limits its update to its creator.
        debug_assert!(!self.own_only(Action::UpdateGlobal, c));
        let guard = match self.global_guard(c) {
            Ok(None) => return Ok(true),
            Ok(Some(f)) => f,
            Err(e) => return passes(Err::<(), _>(e)),
        };
        let may = Readable {
            filter: Some(guard),
            copy: self.write_copy(c)?,
            owner: None,
            otherwise: None,
        };
        let one = HashMap::from([(c.id, may)]);
        Ok(!readable_ids(pool, &[c.id], &one).await?.is_empty())
    }
}

/// Whether every answer in `a` is false: nothing `/api/access` would list.
fn none(a: &Value) -> bool {
    a.as_object()
        .is_some_and(|m| m.values().all(|v| v == false))
}

/// Whether a route's check let the caller through: a refusal is a no, anything else
/// that went wrong is an error.
fn passes<T>(r: Result<T, ApiError>) -> Result<bool, ApiError> {
    match r {
        Ok(_) => Ok(true),
        Err(ApiError::Forbidden(_) | ApiError::NotFound | ApiError::Unauthorized(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// An answer for `/api/access`.
fn answer(c: &Compiled) -> Value {
    match c {
        Compiled::Allow => true.into(),
        Compiled::Deny => false.into(),
        Compiled::Filter(_) => "conditional".into(),
    }
}

/// Each field of `c` the caller may do something with, by dotted path: `{read, create,
/// update}`, or `{read, update}` for a global, which is only ever updated. `gate` is the
/// collection's own `[read, create, update]`: no field allows more than that.
///
/// An update the document decides is `"update": "conditional"`: a blocks or rich text field
/// (or a group or array holding one) the caller may update as long as no row or node of a
/// type they can't write is stored or sent. Such a path lists those types as `lockedBlocks`
/// (by slug) and `lockedUploads` (upload nodes, by collection).
///
/// For one document (`stored`, the copy an update replaces), a conditional update is
/// settled: `true` when what's stored holds none of the locked types, keeping the lists so
/// an editor knows what it can't add, and `false` when it does.
fn field_map(
    c: &Collection,
    rules: &FieldRules<'_>,
    gate: [bool; 3],
    stored: Option<&Map<String, Value>>,
) -> Value {
    let global = c.schema.kind == CollectionKind::Global;
    // Whether the list a conditional path sits in may be updated over what's stored:
    // sending the stored list back is refused exactly when a locked type is in it.
    let mut settled: HashMap<Vec<String>, bool> = HashMap::new();
    let mut settle = |list: &[String], stored: &Map<String, Value>| -> bool {
        if let Some(ok) = settled.get(list) {
            return *ok;
        }
        let ok = unwritable(
            c.schema.data(),
            &sent_back(list, stored),
            Action::Update,
            &rules.caller,
            Some(stored),
        )
        .is_empty();
        settled.insert(list.to_vec(), ok);
        ok
    };
    let fields = rules
        .strict
        .iter()
        .map(|(path, a)| (path, [0, 1, 2].map(|i| a[i] && gate[i])))
        .filter_map(|(path, [read, create, update])| {
            let conditional = match rules.conditional.get(path) {
                Some(cond) if gate[2] && !update => Some(cond),
                _ => None,
            };
            // Settled whether or not the caller reads it: a field the form doesn't know it
            // may write is left out of the rows it sends, and the list is replaced whole.
            let (update, locked): (Value, _) = match (conditional, stored) {
                (Some((list, locked)), Some(doc)) => {
                    let ok = settle(list, doc);
                    (ok.into(), ok.then_some(locked))
                }
                (Some((_, locked)), None) => ("conditional".into(), Some(locked)),
                (None, _) => (update.into(), None),
            };
            if !(read || update != false || (create && !global)) {
                return None;
            }
            let mut a = json!({"read": read, "update": update});
            if !global {
                a["create"] = create.into();
            }
            // The locked types only where the path itself is named to the caller.
            if let Some(locked) = locked.filter(|_| read) {
                if !locked.blocks.is_empty() {
                    a["lockedBlocks"] = locked.blocks.clone().into();
                }
                if !locked.uploads.is_empty() {
                    a["lockedUploads"] = locked.uploads.clone().into();
                }
            }
            Some((path.clone(), a))
        });
    Value::Object(fields.collect())
}

/// What `field_map` needs to know about a collection's fields for one caller: worked out
/// once, however many documents it answers for.
pub(crate) struct FieldRules<'a> {
    caller: Caller<'a>,
    /// `field_answers`, in schema order.
    strict: Vec<(String, [bool; 3])>,
    /// Each path `field_answers` can't call updatable but the document might allow, with
    /// the path of the outermost list holding it (what a save replaces whole) and the types
    /// locked at it.
    conditional: HashMap<String, (Vec<String>, Locked)>,
}

impl<'a> FieldRules<'a> {
    pub(crate) fn new(c: &Collection, caller: Caller<'a>) -> Self {
        let fields = c.schema.data();
        let strict = field_answers(fields, &caller);
        let conditional = conditional_updates(fields, &caller)
            .into_iter()
            .filter(|(p, _)| strict.iter().any(|(q, a)| q == p && !a[2]))
            .map(|(p, locked)| {
                let list = outermost_list(fields, &p);
                (p, (list, locked))
            })
            .collect();
        Self {
            caller,
            strict,
            conditional,
        }
    }

    /// The top-level fields a document's answer settles against, if any.
    fn settled_on(&self) -> Vec<String> {
        let mut tops: Vec<String> = self
            .conditional
            .values()
            .map(|(list, _)| list[0].clone())
            .collect();
        tops.sort();
        tops.dedup();
        tops
    }
}

/// The path, by name, of the first array, blocks or rich text field on `path`: groups are
/// written key by key, a list whole. The whole path when there's none.
fn outermost_list(fields: &[tachyon_core::Field], path: &str) -> Vec<String> {
    use tachyon_core::{FieldKind, schema::data_fields};
    let mut level = data_fields(fields);
    let mut out = Vec::new();
    for name in path.split('.') {
        out.push(name.to_owned());
        let next = match level.iter().find(|f| f.name == name).map(|f| &f.kind) {
            Some(FieldKind::Group { fields }) => data_fields(fields).into_owned(),
            _ => break,
        };
        level = std::borrow::Cow::Owned(next);
    }
    out
}

/// What sending `stored`'s list at `list` back unchanged looks like: nested in its groups.
fn sent_back(list: &[String], stored: &Map<String, Value>) -> Map<String, Value> {
    let mut at = stored.get(&list[0]);
    for name in &list[1..] {
        at = at.and_then(|v| v.get(name));
    }
    let mut leaf = at.cloned().unwrap_or(Value::Null);
    for name in list[1..].iter().rev() {
        leaf = json!({ name: leaf });
    }
    let mut out = Map::new();
    out.insert(list[0].clone(), leaf);
    out
}

/// `GET /api/access`: what the caller may do with each collection, global and field, and
/// whether they may change schemas and manage users. Signed out is an answer too.
///
/// - Only what the caller can do something with is listed: a collection, global or field
///   whose answers would all be false is left out, so a missing key means no access.
/// - `"conditional"` means the answer depends on the document, even when every stored one
///   happens to pass, and for a global with a filter rule that hasn't been saved yet.
/// - Answers agree with what the routes enforce: update and delete are false where the
///   caller can't read at all, or with drafts, where they may read no drafts; a field
///   allows no more than its collection or global does; a list (and everything in it) is
///   updatable only when all of it is; join and virtual fields are never written; a create
///   rule shaped like a filter is false; a global's fields have no create.
/// - For `users`, `read` is about profiles as links show them, like content; create,
///   update and delete are about the account routes, which keep to self-or-admin.
/// - A collection or global with drafts also answers `readDrafts` and `publish`, and one
///   that keeps versions `readVersions`; a `:publish` key's `publish` goes by its owner's
///   read rights, as publishing does.
/// - Each collection also answers `import` (the caller may create or update some of it,
///   as the import routes take, and it allows import; never for users) and `export` (they
///   may read some of it, and it allows export).
/// - `allowIDOnCreate` says whether a create keeps a sent `id`; it's there only for a
///   caller who may create in some collection, and absent means off.
pub(crate) async fn report(
    State(state): State<AppState>,
    principal: Principal,
) -> Result<Json<Value>, ApiError> {
    let schemas = authorize(&principal, Action::Schemas, "").is_ok();
    let users = manages_users(&principal);
    let access = Access::new(&state, principal, Reach::EveryRule).await?;
    let (mut collections, mut globals) = (Map::new(), Map::new());
    let mut creates = false;
    for c in access.schemas().all().iter() {
        let Some(a) = access.entry(c) else { continue };
        creates |= a["create"] == true;
        match c.schema.kind {
            CollectionKind::Global => globals.insert(c.schema.slug.clone(), a),
            _ => collections.insert(c.schema.slug.clone(), a),
        };
    }
    let mut body = json!({
        "collections": collections,
        "globals": globals,
        "schemas": schemas,
        "users": users,
    });
    if creates {
        body["allowIDOnCreate"] = state.allow_id_on_create.into();
    }
    Ok(Json(body))
}

/// An empty document, for one whose copy isn't there to settle against.
static NO_DATA: std::sync::LazyLock<Map<String, Value>> = std::sync::LazyLock::new(Map::new);

/// The stored copies of `ids` (documents of `c`) a conditional field update settles
/// against, holding only the fields it reads: none when `rules` has nothing to settle.
async fn settled_against(
    state: &AppState,
    c: &Collection,
    rules: &FieldRules<'_>,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Map<String, Value>>, ApiError> {
    let keys = rules.settled_on();
    if keys.is_empty() || ids.is_empty() {
        return Ok(HashMap::new());
    }
    let copy = if c.schema.drafts() {
        DocCopy::Draft
    } else {
        DocCopy::Published
    };
    Ok(
        tachyon_db::documents::data_many(&state.pool, c.id, ids, copy, &keys)
            .await?
            .into_iter()
            .collect(),
    )
}

/// `GET /api/{collection}/{id}/access`: `/api/access`'s entry for the collection, each
/// `"conditional"` settled for this document, and its fields allowing no more than that.
/// A document the caller can't read in either copy is a 404, as one that isn't there.
pub(crate) async fn document_report(
    State(state): State<AppState>,
    access: Access,
    path: Result<Path<(String, String)>, PathRejection>,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    let c = report_collection(&state, &slug)?;
    let id = parse_id(&id)?;
    let mut a = document_answers(&state, &access, &c, &[id]).await?;
    a.remove(&id.to_string())
        .map(Json)
        .ok_or(ApiError::NotFound)
}

/// Most distinct, well-formed ids `GET /api/{collection}/access` takes: a list page's
/// most rows.
const MAX_IDS: usize = 100;

#[derive(serde::Deserialize)]
pub(crate) struct Ids {
    ids: String,
}

/// `GET /api/{collection}/access?ids=a,b,c`: `/api/{collection}/{id}/access` for each of
/// up to 100 documents at once (counted after repeats and malformed ids are dropped), as
/// a map from id to its answers. A document the caller
/// can't read in either copy is left out, as one that isn't there or an id that isn't
/// one; a collection `/api/access` leaves out is a 404, as one that isn't there.
pub(crate) async fn documents_report(
    State(state): State<AppState>,
    access: Access,
    path: Result<Path<String>, PathRejection>,
    query: IdsQuery,
) -> Result<Json<Map<String, Value>>, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    many_report(&state, &access, &slug, query).await.map(Json)
}

/// `GET /api/users/access?ids=a,b,c`: as for any collection, on a route of its own, since
/// `/api/users/{id}` would take it otherwise.
pub(crate) async fn users_report(
    State(state): State<AppState>,
    access: Access,
    query: IdsQuery,
) -> Result<Json<Map<String, Value>>, ApiError> {
    many_report(&state, &access, USERS, query).await.map(Json)
}

type IdsQuery = Result<axum::extract::Query<Ids>, axum::extract::rejection::QueryRejection>;

async fn many_report(
    state: &AppState,
    access: &Access,
    slug: &str,
    query: IdsQuery,
) -> Result<Map<String, Value>, ApiError> {
    let c = report_collection(state, slug)?;
    if none(&access.answers(&c)) {
        return Err(ApiError::NotFound);
    }
    let axum::extract::Query(Ids { ids }) = query
        .map_err(|_| ApiError::BadRequest("ids: list the document ids, comma-separated".into()))?;
    // Malformed ids match nothing and repeats are answered once, so neither counts.
    let mut ids: Vec<Uuid> = ids.split(',').filter_map(|s| parse_id(s).ok()).collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.len() > MAX_IDS {
        return Err(ApiError::BadRequest(format!(
            "ids: at most {MAX_IDS} different ones at once"
        )));
    }
    document_answers(state, access, &c, &ids).await
}

/// The collection a document access report is for: `users` too, which other document
/// routes keep to their own.
fn report_collection(state: &AppState, slug: &str) -> Result<Arc<Collection>, ApiError> {
    match slug == USERS {
        true => any_collection(state, slug),
        false => collection(state, slug),
    }
}

/// `/api/access`'s entry for `c` settled for each of `ids` the caller can read in either
/// copy, by id; the rest are left out. A few queries for the lot, however many ids: each
/// check runs once over all of them.
async fn document_answers(
    state: &AppState,
    access: &Access,
    c: &Collection,
    ids: &[Uuid],
) -> Result<Map<String, Value>, ApiError> {
    let users = c.schema.slug == USERS;
    let seen = access.visible(&state.pool, c, ids).await?;
    let seen: Vec<Uuid> = ids.iter().copied().filter(|id| seen.contains(id)).collect();
    let mut out = Map::new();
    if seen.is_empty() {
        return Ok(out);
    }
    // Writes judge the draft and fix the request as one on drafts; fixed first, so no
    // answer settled before them has read it the other way.
    if c.schema.drafts() {
        access.write_copy(c)?;
    }
    let rules = FieldRules::new(c, access.caller());
    let answers = access
        .settle_many(state, c, &seen, access.answers(c))
        .await?;
    // Only a document the caller may update has a field update to settle.
    let updatable: Vec<Uuid> = answers
        .iter()
        .filter(|(_, a)| a["update"] == true)
        .map(|(id, _)| *id)
        .collect();
    let stored = settled_against(state, c, &rules, &updatable).await?;
    for (id, mut a) in answers {
        // `GET /api/users/{id}` reads your own profile whatever the read rule says, when
        // signed in or using a key with the `admin` scope; other keys can't read accounts.
        if users && access.is_own_account(id) {
            a["read"] = true.into();
        }
        let doc = stored.get(&id).unwrap_or(&NO_DATA);
        out.insert(id.to_string(), access.with_fields(c, a, Some(doc), &rules));
    }
    Ok(out)
}

/// Which of `ids` (documents of `c`) pass `read`, in one query.
async fn passing(
    pool: &PgPool,
    c: &Collection,
    ids: &[Uuid],
    read: Readable,
) -> Result<HashSet<Uuid>, ApiError> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let one = HashMap::from([(c.id, read)]);
    Ok(readable_ids(pool, ids, &one).await?.into_iter().collect())
}

/// `Ok(none)` where `r` is a refusal, as `passes` judges one; any other error stands.
fn refused_or<T>(r: Result<T, ApiError>) -> Result<Option<T>, ApiError> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e) => passes(Err::<(), _>(e)).map(|_| None),
    }
}

impl Access {
    /// Which of `ids` the caller may read in either copy: `sees`, or for `users`
    /// `sees_account`, for all of them at once.
    async fn visible(
        &self,
        pool: &PgPool,
        c: &Collection,
        ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, ApiError> {
        let users = c.schema.slug == USERS;
        let mut out = HashSet::new();
        let mut rest = Vec::new();
        for &id in ids {
            if users && self.is_own_account(id) {
                if self.sees_account(pool, c, id).await? {
                    out.insert(id);
                }
            } else if !users || self_or_admin(&self.principal, id).is_ok() {
                rest.push(id);
            }
        }
        for drafts in [false, true] {
            if let Some(r) = self.readable_in(c, drafts)
                && (r.copy == DocCopy::Draft) == drafts
            {
                // Only what the published pass didn't already find.
                rest.retain(|id| !out.contains(id));
                out.extend(passing(pool, c, &rest, r).await?);
            }
        }
        Ok(out)
    }

    /// `settle` for each of `ids` (documents of a collection, not a global), each check
    /// run once over all of them: the same rules `settle`'s routes judge one by one.
    async fn settle_many(
        &self,
        state: &AppState,
        c: &Collection,
        ids: &[Uuid],
        a: Value,
    ) -> Result<Vec<(Uuid, Value)>, ApiError> {
        let pool = &state.pool;
        let users = c.schema.slug == USERS;
        let mut out: Vec<(Uuid, Value)> = ids.iter().map(|&id| (id, a.clone())).collect();
        for (k, v) in a.as_object().expect("a map") {
            if v != "conditional" {
                continue;
            }
            let yes = match k.as_str() {
                "read" => self.copy_readers(pool, c, ids, DocCopy::Published).await?,
                "readDrafts" => self.copy_readers(pool, c, ids, DocCopy::Draft).await?,
                "readVersions" => self.version_readers(pool, c, ids).await?,
                "publish" => match self.scope(Action::Publish, &c.schema.slug) {
                    Err(_) => HashSet::new(),
                    Ok(()) => match refused_or(self.publish_rules(c))? {
                        Some(r) => passing(pool, c, ids, r).await?,
                        None => HashSet::new(),
                    },
                },
                // The account routes judge accounts, never the collection's write rules.
                "update" if users => ids
                    .iter()
                    .copied()
                    .filter(|&id| self_or_admin(&self.principal, id).is_ok())
                    .collect(),
                "update" => self.changers(pool, Action::Update, c, ids).await?,
                "delete" => self.changers(pool, Action::Delete, c, ids).await?,
                _ => unreachable!("no other answer is conditional"),
            };
            for (id, answers) in &mut out {
                answers[k] = yes.contains(id).into();
            }
        }
        Ok(out)
    }

    /// Which of `ids` the caller may read in `copy`, as `read_copy` judges one.
    async fn copy_readers(
        &self,
        pool: &PgPool,
        c: &Collection,
        ids: &[Uuid],
        copy: DocCopy,
    ) -> Result<HashSet<Uuid>, ApiError> {
        match self
            .readable_in(c, copy == DocCopy::Draft)
            .filter(|r| r.copy == copy)
        {
            Some(r) => passing(pool, c, ids, r).await,
            None => Ok(HashSet::new()),
        }
    }

    /// Which of `ids` the caller may read the versions of, as `versions_of` judges one
    /// (not a global): the draft's history, or else what was published.
    async fn version_readers(
        &self,
        pool: &PgPool,
        c: &Collection,
        ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, ApiError> {
        let Some((versions, read)) = refused_or(self.versions_rules(c))? else {
            return Ok(HashSet::new());
        };
        let mut yes = HashSet::new();
        if let Some(d) = self.draft_readable(c, read) {
            let draft = Readable {
                filter: both(d.filter, versions.filter.clone()),
                copy: DocCopy::Draft,
                owner: versions.owner.or(d.owner),
                otherwise: None,
            };
            yes = passing(pool, c, ids, draft).await?;
        }
        // Otherwise they're shown what was published, as `versions_of` falls back for every
        // collection: a draft hidden from them still leaves the published history readable.
        let rest: Vec<Uuid> = ids.iter().copied().filter(|id| !yes.contains(id)).collect();
        let published = Readable {
            copy: DocCopy::Published,
            ..versions
        };
        yes.extend(passing(pool, c, &rest, published).await?);
        Ok(yes)
    }

    /// Which of `ids` the caller may `action` (update or delete), as `may_change` judges
    /// one: the copy the write reads, then the write rule and ownership.
    async fn changers(
        &self,
        pool: &PgPool,
        action: Action,
        c: &Collection,
        ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, ApiError> {
        let rules = (|| Ok::<_, ApiError>((self.write_copy(c)?, self.guard_rules(action, c)?)))();
        let Some((copy, (read, write))) = refused_or(rules)? else {
            return Ok(HashSet::new());
        };
        let mut ok = ids.to_vec();
        if read.filter.is_some() || read.owner.is_some() {
            let seen = passing(pool, c, &ok, read.clone()).await?;
            ok.retain(|id| seen.contains(id));
        }
        let guard = both(read.filter, write);
        let own = self.actor(action, c).filter(|a| a.own_only).map(|a| a.id);
        if guard.is_some() || own.is_some() {
            let may = Readable {
                filter: guard,
                copy,
                owner: own,
                otherwise: None,
            };
            let may = passing(pool, c, &ok, may).await?;
            ok.retain(|id| may.contains(id));
        }
        Ok(ok.into_iter().collect())
    }
}

/// `GET /api/globals/{slug}/access`: `/api/access`'s entry for the global, each
/// `"conditional"` settled against what's stored. A 404 where `/api/access` leaves it out.
pub(crate) async fn global_report(
    State(state): State<AppState>,
    access: Access,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<Value>, ApiError> {
    let c = global(&state, path)?;
    let a = access.answers(&c);
    if none(&a) {
        return Err(ApiError::NotFound);
    }
    // As for a document: the update judges the draft, so drafts are fixed first.
    if c.schema.drafts() {
        access.write_copy(&c)?;
    }
    let a = access.settle(&state, &c, c.id, a).await?;
    let rules = FieldRules::new(&c, access.caller());
    let ids: &[Uuid] = if a["update"] == true { &[c.id] } else { &[] };
    let stored = settled_against(&state, &c, &rules, ids).await?;
    let doc = stored.get(&c.id).unwrap_or(&NO_DATA);
    Ok(Json(access.with_fields(&c, a, Some(doc), &rules)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tachyon_core::CollectionSchema;
    use tachyon_core::auth::builtin_roles;
    use tachyon_db::auth::{Identity, NewAccount, create_account, ensure_users_collection};
    use tachyon_db::collections;

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn the_profile_loads_only_when_a_reachable_rule_reads_it(pool: PgPool) {
        let users = ensure_users_collection(&pool).await.unwrap();
        let new = NewAccount {
            email: "ann@example.com",
            name: "Ann",
            password_hash: "x",
            role: "viewer",
        };
        let me = create_account(&pool, &users, &new, None).await.unwrap();
        let schema = |v: Value| -> CollectionSchema { serde_json::from_value(v).unwrap() };
        for s in [
            json!({"slug": "boards", "access": {"read": {"title": "$user.name"}},
                   "fields": [{"name": "title", "type": "text"}]}),
            json!({"slug": "pins", "fields": [
                {"name": "board", "type": "relationship", "relationTo": "boards"}
            ]}),
            json!({"slug": "posts", "access": {"update": {"author": "$user.id"}},
                   "fields": [{"name": "author", "type": "text"}]}),
        ] {
            collections::create(&pool, &schema(s)).await.unwrap();
        }
        let state = AppState {
            limits: Default::default(),
            pool: pool.clone(),
            schemas: Arc::new(Schemas::load(&pool).await.unwrap()),
            auth: Arc::new(crate::auth::AuthState::new(Default::default()).unwrap()),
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
        let viewer = builtin_roles()
            .into_iter()
            .find(|r| r.0 == "viewer")
            .unwrap()
            .2;
        let principal = Principal::User {
            identity: Identity {
                user_id: me,
                role: "viewer".into(),
                abilities: viewer,
            },
            session: Uuid::now_v7(),
            cookie: false,
        };
        let loaded = |slug: Option<&str>, reach_all: bool| {
            let (state, principal) = (state.clone(), principal.clone());
            let slug = slug.map(str::to_owned);
            async move {
                let c = slug.and_then(|s| state.schemas.get(&s));
                let reach = match (&c, reach_all) {
                    (_, true) => Reach::Everything,
                    (Some(c), _) => Reach::From(c),
                    (None, _) => Reach::Nothing,
                };
                let access = Access::new(&state, principal, reach).await.unwrap();
                let user = access.user.unwrap();
                assert_eq!(user["id"], me.to_string(), "always there");
                user.contains_key("name")
            }
        };
        assert!(loaded(Some("boards"), false).await, "its own rule reads it");
        assert!(loaded(Some("pins"), false).await, "pins link to boards");
        assert!(
            !loaded(Some("posts"), false).await,
            "$user.id needs no profile"
        );
        assert!(!loaded(None, false).await);
        assert!(
            loaded(None, true).await,
            "references can come from anywhere"
        );
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn every_rule_loads_the_profile_for_any_action(pool: PgPool) {
        let users = ensure_users_collection(&pool).await.unwrap();
        let new = NewAccount {
            email: "ann@example.com",
            name: "Ann",
            password_hash: "x",
            role: "viewer",
        };
        let me = create_account(&pool, &users, &new, None).await.unwrap();
        // Only an update rule reads the profile, which references never need.
        let tasks = json!({"slug": "tasks", "access": {"update": {"title": "$user.name"}},
                           "fields": [{"name": "title", "type": "text"}]});
        collections::create(&pool, &serde_json::from_value(tasks).unwrap())
            .await
            .unwrap();
        let state = AppState {
            limits: Default::default(),
            pool: pool.clone(),
            schemas: Arc::new(Schemas::load(&pool).await.unwrap()),
            auth: Arc::new(crate::auth::AuthState::new(Default::default()).unwrap()),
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
        let principal = Principal::User {
            identity: Identity {
                user_id: me,
                role: "viewer".into(),
                abilities: builtin_roles()
                    .into_iter()
                    .find(|r| r.0 == "viewer")
                    .unwrap()
                    .2,
            },
            session: Uuid::now_v7(),
            cookie: false,
        };
        let loaded = |reach| {
            let (state, principal) = (state.clone(), principal.clone());
            async move {
                let access = Access::new(&state, principal, reach).await.unwrap();
                access.user.unwrap().contains_key("name")
            }
        };
        assert!(!loaded(Reach::Everything).await);
        assert!(loaded(Reach::EveryRule).await);
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_share_link_is_narrowed_by_its_key_and_refused_as_missing(pool: PgPool) {
        for slug in ["posts", "pages"] {
            let s = json!({"slug": slug, "versions": {"drafts": true},
                           "fields": [{"name": "title", "type": "text"}]});
            collections::create(&pool, &serde_json::from_value(s).unwrap())
                .await
                .unwrap();
        }
        let state = AppState {
            limits: Default::default(),
            pool: pool.clone(),
            schemas: Arc::new(Schemas::load(&pool).await.unwrap()),
            auth: Arc::new(crate::auth::AuthState::new(Default::default()).unwrap()),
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
        let posts = state.schemas.get("posts").unwrap();
        let pages = state.schemas.get("pages").unwrap();
        // Minted by an Admin, through a key.
        let link = |scope: PreviewScope, scopes: &[&str]| Principal::Preview {
            identity: Identity {
                user_id: Uuid::now_v7(),
                role: "admin".into(),
                abilities: builtin_roles()
                    .into_iter()
                    .find(|r| r.0 == "admin")
                    .unwrap()
                    .2,
            },
            token: tachyon_db::auth::PreviewToken {
                scope,
                collection_id: posts.id,
                document_id: Uuid::now_v7(),
                api_key_id: Some(Uuid::now_v7()),
                key_scopes: Some(scopes.iter().map(|s| s.to_string()).collect()),
            },
            scopes: Some(
                tachyon_core::auth::parse_scopes(
                    &scopes.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
                )
                .unwrap(),
            ),
        };
        use PreviewScope::{Read, Share};
        let access = |p| Access::new(&state, p, Reach::Nothing);
        let shared = access(link(Share, &["posts:share"])).await.unwrap();
        let read = access(link(Read, &["posts:share"])).await.unwrap();
        // Reading its own document's draft, what it links to reads as published, where a
        // `read` token's links read as drafts. First, since a published read fixes the copy.
        for a in [&shared, &read] {
            assert_eq!(a.copy_for(&posts, true).unwrap(), DocCopy::Draft);
        }
        let copies = |a: &Access| {
            let one = a.linked_of(&posts).unwrap();
            let all = a.linked()[&posts.id].clone();
            (
                one.copy,
                one.otherwise.is_some(),
                all.copy,
                all.otherwise.is_some(),
            )
        };
        let published = DocCopy::Published;
        assert_eq!(copies(&shared), (published, false, published, false));
        assert_eq!(copies(&read), (DocCopy::Draft, true, DocCopy::Draft, true));
        assert!(shared.is_share());
        assert!(!shared.unscoped_admin());
        assert_eq!(shared.allows(Action::Read, &pages), Compiled::Deny);
        assert!(shared.linked_of(&pages).is_none());
        // Every refusal is the 404 a missing document gets, never a 403.
        assert!(matches!(
            shared.scope(Action::Read, "pages"),
            Err(ApiError::NotFound)
        ));
        assert!(matches!(shared.refuse(), ApiError::NotFound));
        // Even an `admin` key's link is no unscoped Admin, and a `read` token isn't a link.
        let admin = access(link(Share, &["admin"])).await.unwrap();
        assert!(!admin.unscoped_admin());
        let read = access(link(Read, &["admin"])).await.unwrap();
        assert!(!read.is_share());
        assert!(matches!(read.refuse(), ApiError::NotFound));
    }
}
