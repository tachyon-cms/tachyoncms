//! Content model and validation for TachyonCMS. This crate does no I/O except `env`, which reads environment variables and secret files.

pub mod access;
pub mod auth;
pub mod diff;
pub mod env;
pub mod history;
pub mod joins;
pub mod net;
pub mod publish;
pub mod query;
pub mod richtext;
pub mod schema;
pub mod select;
pub mod uploads;
pub mod validate;
pub mod virtuals;

/// This thread's CPU time. A guard on how long work takes reads this, not the wall clock:
/// other work on a busy machine, such as tests running beside it, doesn't add to it.
#[cfg(test)]
pub(crate) fn cpu_time() -> std::time::Duration {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    std::time::Duration::try_from(t).expect("CPU time is never negative")
}

pub use schema::{
    Admin, Autosave, BlockDef, BlockSource, Breakpoint, CollectionAdmin, CollectionKind,
    CollectionSchema, Condition, ConditionTest, Drafts, FOLDERS, Field, FieldKind,
    LIVE_PREVIEW_TOKEN, Labels, LivePreview, Position, Referrer, RelationTo, SchemaError,
    SelectOption, Tab, Versions, built_in_fields_json, check_breakpoints, check_preview_url,
    check_status_referrers, check_upload_referrers, data_fields, explain_parse_error, referrers,
};
pub use validate::{
    FieldError, RelationRef, adopt_ids, defaults, is_email, is_slug, map_relations, merged,
    normalize_date_time, relations, rich_texts_mut, slugify, validate_document,
    validate_document_in,
};
