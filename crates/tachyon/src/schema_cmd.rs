//! `tachyon schema export | diff | apply`: keep content types in a file under version control.

use std::collections::BTreeMap;

use anyhow::{Context, anyhow, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::{UploadLimits, check_upload};
use tachyon_core::access::check_rules;
use tachyon_core::diff::{Change, Renames};
use tachyon_core::{CollectionKind, CollectionSchema, explain_parse_error};
use tachyon_db::auth::{USERS, check_users_schema};
use tachyon_db::folders::{FOLDERS, check_folders_schema, listable, system_schema};
use tachyon_db::schema_change::{self, ChangeError, ConfirmationScope, Preview, Save};
use tachyon_db::{collections, indexes};

/// Every collection's schema as a pretty JSON bundle.
pub async fn export(pool: &PgPool) -> anyhow::Result<String> {
    let all = collections::list(pool).await?;
    // Labels equal to the ones the slug makes are left out, however the row was stored.
    let schemas: Vec<Value> = all
        .iter()
        .map(|c| {
            let mut s = c.schema.0.clone();
            s.drop_derived_labels();
            s.to_compact_json()
        })
        .collect();
    Ok(serde_json::to_string_pretty(&json!({ "collections": schemas }))? + "\n")
}

/// `posts:seo.title=headline` means: in posts, rename seo.title to headline.
pub fn parse_renames(args: &[String]) -> anyhow::Result<BTreeMap<String, Renames>> {
    let mut out: BTreeMap<String, Renames> = BTreeMap::new();
    for arg in args {
        let parsed = arg
            .split_once(':')
            .and_then(|(slug, rest)| Some((slug, rest.split_once('=')?)));
        let Some((slug, (from, to))) = parsed else {
            bail!("--rename {arg}: expected collection:field=new_name, like posts:title=headline");
        };
        out.entry(slug.to_owned())
            .or_default()
            .insert(from.to_owned(), to.to_owned());
    }
    Ok(out)
}

/// The file's schemas, each checked, its admin options following `renames` first (see
/// `CollectionSchema::rename_admin_names`).
fn parse_bundle(
    text: &str,
    renames: &BTreeMap<String, Renames>,
) -> anyhow::Result<Vec<CollectionSchema>> {
    let bundle: Value = serde_json::from_str(text).context("the schema file isn't valid JSON")?;
    let items = bundle
        .get("collections")
        .and_then(Value::as_array)
        .context("the schema file needs a \"collections\" list")?;
    let mut seen = std::collections::HashSet::new();
    for slug in items
        .iter()
        .filter_map(|i| i.get("slug").and_then(Value::as_str))
    {
        if !seen.insert(slug) {
            bail!("`{slug}` appears more than once in the file");
        }
    }
    items
        .iter()
        .map(|item| {
            let slug = item.get("slug").and_then(Value::as_str).unwrap_or("?");
            CollectionSchema::check_option_types(item).with_context(|| slug.to_owned())?;
            let mut schema = CollectionSchema::deserialize(item)
                .map_err(|e| anyhow!("{slug}: {}", explain_parse_error(item, &e)))?;
            schema
                .reject_unknown_options(item)
                .with_context(|| slug.to_owned())?;
            if let Some(r) = renames.get(slug) {
                schema.rename_admin_names(r);
            }
            // Stored as the API stores it, so the admin saving it back is no change.
            schema.drop_derived_labels();
            // One naming shared blocks is checked once they're in place, in `run`, and the
            // folders once it's known whether they're the system's.
            if schema.block_refs().is_empty() && schema.slug != FOLDERS {
                schema.check().with_context(|| slug.to_owned())?;
            }
            Ok(schema)
        })
        .collect()
}

/// A preview's changes, in words.
fn changes(p: &Preview) -> String {
    let changes: Vec<String> = p
        .diff
        .changes
        .iter()
        .map(|c| match c {
            Change::Added { path, kind } => format!("add {path} ({kind})"),
            Change::Removed { path, .. } => format!("remove {path}, deleting its data"),
            Change::Renamed { from, to } => format!("rename {from} to {to}"),
            Change::TypeChanged { path, from, to } => format!("change {path} from {from} to {to}"),
            Change::OptionsChanged { path } => format!("update options on {path}"),
            Change::LayoutChanged => "rearrange fields in the admin".to_owned(),
            Change::CollectionOptionsChanged => "update collection options".to_owned(),
            Change::AdminChanged => "update where the admin previews documents".to_owned(),
            Change::UrlChanged => "update where links to documents go".to_owned(),
            Change::VersionsChanged { .. } => "update versions and drafts".to_owned(),
            Change::VirtualRemoved { path } => format!("remove {path} (it stored nothing)"),
            Change::UploadChanged { removed: true, .. } => {
                "stop holding files, deleting every file's details".to_owned()
            }
            Change::UploadChanged {
                sizes, focal_point, ..
            } => {
                let what = match (sizes, focal_point) {
                    (true, true) => "image sizes and focal point",
                    (true, false) => "image sizes",
                    _ => "focal point",
                };
                format!("change the {what} of uploaded files")
            }
            Change::Relinked { path, from, to } => {
                format!("change what {path} links to from {from} to {to}, keeping its links")
            }
            Change::Retargeted { path, from, to } => {
                format!("point {path} at {to} instead of {from}, clearing links that no longer fit")
            }
        })
        .collect();
    changes.join("; ")
}

fn describe(slug: &str, p: &Preview) -> String {
    let mut line = format!("~ change {slug}: {}", changes(p));
    // A shared block's change, as each schema naming it sees it.
    for (other, sub) in &p.collections {
        line += &format!("\n  in {other}: {}", changes(sub));
        if sub.invalid > 0 {
            line += &format!(
                "\n    {} of {} documents won't validate against the new fields",
                sub.invalid, sub.documents
            );
        }
    }
    if p.invalid > 0 && p.collections.is_empty() {
        line += &format!(
            "\n  {} of {} documents won't validate against the new fields",
            p.invalid, p.documents
        );
    }
    if !p.duplicates.is_empty() {
        line += &format!("\n  duplicate values in: {}", p.duplicates.join(", "));
    }
    let mut indexes = Vec::new();
    if !p.indexes.create.is_empty() {
        indexes.push(format!("create {}", p.indexes.create.join(", ")));
    }
    if !p.indexes.drop.is_empty() {
        indexes.push(format!("drop {}", p.indexes.drop.join(", ")));
    }
    if !indexes.is_empty() {
        line += &format!("\n  indexes: {}", indexes.join("; "));
    }
    line
}

/// Compares a schema file with the database. `apply: None` only reports; `Some(yes)` applies,
/// refusing destructive changes unless `yes`. Collections missing from the file are left alone.
pub async fn run(
    pool: &PgPool,
    uploads: &UploadLimits,
    text: &str,
    renames: &BTreeMap<String, Renames>,
    apply: Option<bool>,
) -> anyhow::Result<String> {
    let wanted = parse_bundle(text, renames)?;
    let stored = collections::list(pool).await?;
    let built_in = stored.iter().find(|c| c.is_folders());
    // The file's `folders` is the owner's own, for which unused built-in folders give way,
    // only when it has no top-level `folder` or `collections` at all. Otherwise it's a change
    // to the built-in one, so a mistake in it is reported, not taken as a wish to replace them.
    let own_in_file = wanted.iter().any(|s| {
        s.slug == FOLDERS
            && !["folder", "collections"]
                .iter()
                .all(|n| s.fields.iter().any(|f| f.name == *n))
    });
    let replaces = own_in_file && built_in.is_some();
    // No folders stored yet: the file's own takes the slug before built-in folders are made.
    let claims = own_in_file && !stored.iter().any(|c| c.schema.slug == FOLDERS);
    // A `folders` its owner made, in the database or in the file, is theirs to change.
    let own_folders = own_in_file
        || stored
            .iter()
            .any(|c| c.schema.slug == FOLDERS && !c.builtin);
    if own_folders && wanted.iter().any(|s| s.folders) {
        anyhow::bail!(tachyon_db::folders::TAKEN);
    }
    let mut existing: Vec<CollectionSchema> = stored
        .into_iter()
        .filter(|c| !(replaces && c.is_folders()))
        .map(|c| c.schema.0)
        .collect();
    // The folders are the system's, made when a server starts. A file using them may come
    // first: the change makes them, and until then they're checked as they'll be made.
    let makes_folders = !own_folders
        && wanted.iter().any(|s| s.folders || s.slug == FOLDERS)
        && !existing.iter().any(|c| c.slug == FOLDERS);
    if makes_folders {
        existing.push(system_schema(listable(existing.iter().chain(&wanted))));
    }
    let is_new = |slug: &str| !existing.iter().any(|c| c.slug == slug);

    for slug in renames.keys() {
        if !wanted.iter().any(|s| &s.slug == slug) {
            bail!("--rename {slug}: that collection isn't in the file");
        }
        if is_new(slug) {
            bail!("--rename {slug}: the file creates {slug}, so it has no fields to rename yet");
        }
    }
    for s in &wanted {
        // What the API checks at save against this server's storages and limits.
        let stored = existing.iter().find(|c| c.slug == s.slug);
        check_upload(uploads, s, stored)
            .map_err(|e| anyhow!("{}: {}: {}", s.slug, e.path, e.message))?;
        for target in s.relation_targets() {
            let mut known = wanted.iter().chain(&existing);
            if !known.any(|o| o.slug == target && o.kind == CollectionKind::Collection) {
                bail!(
                    "{}: relationTo `{target}` doesn't match a collection in the file or the database",
                    s.slug
                );
            }
        }
    }

    // Every collection must work with the file's schemas in place of the database's, those
    // left out of the file included: virtual and join fields read other collections, and
    // access rules filter through them or read `$user` fields from `users`. Each sees its
    // shared blocks as the file leaves them.
    let raw = |slug: &str| {
        wanted
            .iter()
            .find(|o| o.slug == slug)
            .or_else(|| existing.iter().find(|o| o.slug == slug))
    };
    let mut world = Vec::new();
    for s in &wanted {
        let expanded = s.expand(raw).with_context(|| s.slug.clone())?;
        let builtin = s.slug == FOLDERS && !own_folders;
        expanded.check_as(builtin).with_context(|| s.slug.clone())?;
        world.push(expanded);
    }
    for other in &existing {
        if !wanted.iter().any(|s| s.slug == other.slug) {
            world.push(
                other
                    .expand(raw)
                    .with_context(|| format!("{} (not in the file) would break", other.slug))?,
            );
        }
    }
    let lookup = |slug: &str| world.iter().find(|o| o.slug == slug).cloned();
    let roles = tachyon_db::auth::roles_list(pool).await?;
    let roles: Vec<&str> = roles.iter().map(|r| r.slug.as_str()).collect();
    let users = lookup(USERS).map(|u| u.fields).unwrap_or_default();
    let works = |s: &CollectionSchema| {
        s.check_virtual_targets(lookup)
            .and_then(|()| s.check_join_targets(lookup))
            .and_then(|()| s.check_link_targets(lookup))
            .and_then(|()| check_rules(s, &users, &roles, &lookup))
    };
    for s in &wanted {
        tachyon_core::check_upload_referrers(s, &world)?;
        tachyon_core::check_status_referrers(s, &world)?;
    }
    for s in &world {
        // `check_users_schema` here too for a `users` the file creates, which skips the
        // change's own check.
        if wanted.iter().any(|w| w.slug == s.slug) {
            check_users_schema(s)
                .and_then(|()| match own_folders && s.slug == FOLDERS {
                    true => Ok(()),
                    false => check_folders_schema(s),
                })
                .and_then(|()| works(s))
                .with_context(|| s.slug.clone())?;
        } else {
            works(s).with_context(|| format!("{} (not in the file) would break", s.slug))?;
        }
    }
    // Shared blocks first, so the schemas naming them find them.
    let is_block = |s: &&CollectionSchema| s.kind == CollectionKind::Block;
    let ordered: Vec<&CollectionSchema> = wanted
        .iter()
        .filter(is_block)
        .chain(wanted.iter().filter(|s| !is_block(s)))
        .collect();

    let none = Renames::new();
    // The whole file is one change: each schema sees the file's version of the others, so
    // a shared block's cascade reaches a schema the file also changes as the file has it.
    let saves: Vec<Save> = ordered
        .iter()
        .map(|s| Save {
            slug: &s.slug,
            schema: s,
            renames: renames.get(&s.slug).unwrap_or(&none),
            new: is_new(&s.slug),
            version: None,
            allow_skip_safe_fetch: uploads.allow_skip_safe_fetch,
        })
        .collect();
    let refused = |e: ChangeError| -> anyhow::Error {
        match e {
            // With several saves the error names its schema already.
            ChangeError::Invalid(e) if saves.len() == 1 => anyhow!("{}: {e}", saves[0].slug),
            ChangeError::Invalid(e) => anyhow!("{e}"),
            e => e.into(),
        }
    };
    let outcomes = schema_change::preview_all(pool, &saves)
        .await
        .map_err(refused)?;
    let mut report = Vec::new();
    for o in &outcomes {
        let slug = &o.collection.schema.slug;
        report.push(if o.created {
            format!("+ create {slug}")
        } else if o.preview.diff.is_empty() {
            format!("= {slug} unchanged")
        } else {
            describe(slug, &o.preview)
        });
    }
    if makes_folders {
        report.push(format!("+ create {FOLDERS} (built in, for folders)"));
    }
    if replaces {
        report.push(format!(
            "- remove the unused built-in {FOLDERS} for yours, which can't be undone; role rules naming {FOLDERS} then apply to yours"
        ));
    }
    if claims {
        report.push(format!(
            "- {FOLDERS} is yours, so built-in folders stay off, which can't be undone"
        ));
    }
    for c in &existing {
        if !wanted.iter().any(|s| s.slug == c.slug) && !(makes_folders && c.slug == FOLDERS) {
            report.push(format!("  {} isn't in the file; left as it is", c.slug));
        }
    }
    let report = report.join("\n");

    let Some(yes) = apply else { return Ok(report) };
    if outcomes.iter().any(|o| !o.preview.duplicates.is_empty()) {
        bail!("{report}\n\nSome unique fields have duplicate values. Fix those documents first.");
    }
    let confirm = outcomes.iter().any(|o| o.preview.needs_confirmation);
    if !yes && (replaces || claims) && !confirm {
        bail!(
            "{report}\n\nTaking {FOLDERS} for your own, with built-in folders off for good, needs confirmation. Re-run with --yes."
        );
    }
    if !yes && (replaces || claims || confirm) {
        let scope = outcomes
            .iter()
            .map(|o| o.preview.confirmation_scope())
            .fold(ConfirmationScope::default(), ConfirmationScope::combine);
        bail!(
            "{report}\n\n{} Re-run with --yes to apply them.",
            scope.what()
        );
    }
    // One transaction: if anything fails, nothing went in. `yes` again here: the check
    // inside it decides, not the preview above.
    let applied = schema_change::apply_all(pool, &saves, yes)
        .await
        .map_err(|e| anyhow!("{report}\n\nNothing was applied: {:#}", refused(e)))?;
    for o in &applied {
        if let Err(e) = indexes::reconcile_indexes(pool, o.collection.id).await {
            bail!(
                "{report}\n\nApplied, but building indexes for {} failed: {e}. The server retries when it starts.",
                o.collection.schema.slug
            );
        }
    }
    Ok(format!("{report}\n\nApplied."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// What a server with only `default` local storage checks uploads against.
    fn limits() -> UploadLimits {
        UploadLimits {
            storages: BTreeMap::from([("default".to_owned(), true)]),
            max_pixels: 50_000_000,
            allow_skip_safe_fetch: false,
        }
    }

    /// `skipSafeFetch` in a schema file is refused unless `[uploads] allow_skip_safe_fetch`
    /// is on, as the API refuses it; cleared, it applies.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn schema_apply_refuses_it_too(pool: PgPool) {
        let file = |skip: Value| {
            json!({"collections": [{"slug": "media", "upload": {"skipSafeFetch": skip}, "fields": []}]})
                .to_string()
        };
        for skip in [json!(true), json!([{"hostname": "localhost"}])] {
            let e = run(&pool, &limits(), &file(skip), &BTreeMap::new(), Some(false))
                .await
                .unwrap_err();
            assert_eq!(
                e.to_string(),
                format!("media: upload.skipSafeFetch: {}", tachyon_api::SKIP_REFUSED)
            );
        }
        for skip in [json!(false), json!([])] {
            run(&pool, &limits(), &file(skip), &BTreeMap::new(), Some(false))
                .await
                .unwrap();
        }
        let allowed = UploadLimits {
            allow_skip_safe_fetch: true,
            ..limits()
        };
        let out = run(
            &pool,
            &allowed,
            &file(json!(true)),
            &BTreeMap::new(),
            Some(false),
        )
        .await
        .unwrap();
        assert!(out.contains("media"), "{out}");
        // Stored now: the same value applies unchanged without the setting, a changed one
        // is refused, and clearing it applies.
        run(
            &pool,
            &limits(),
            &file(json!(true)),
            &BTreeMap::new(),
            Some(false),
        )
        .await
        .unwrap();
        let changed = file(json!([{"hostname": "localhost"}]));
        let e = run(&pool, &limits(), &changed, &BTreeMap::new(), Some(false))
            .await
            .unwrap_err();
        assert!(e.to_string().contains(tachyon_api::SKIP_REFUSED), "{e}");
        run(
            &pool,
            &limits(),
            &file(json!(false)),
            &BTreeMap::new(),
            Some(false),
        )
        .await
        .unwrap();
    }

    fn posts(fields: Value) -> CollectionSchema {
        serde_json::from_value(json!({"slug": "posts", "fields": fields})).unwrap()
    }

    #[test]
    fn rename_arguments_parse() {
        let r = parse_renames(&[
            "posts:seo.title=headline".into(),
            "posts:body=content".into(),
        ])
        .unwrap();
        assert_eq!(r["posts"]["seo.title"], "headline");
        assert_eq!(r["posts"]["body"], "content");
        assert!(parse_renames(&["posts-title".into()]).is_err());
        assert!(parse_renames(&["posts:title".into()]).is_err());
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn export_then_apply_changes_nothing(pool: PgPool) {
        collections::create(&pool, &posts(json!([{"name": "title", "type": "text"}])))
            .await
            .unwrap();
        let file = export(&pool).await.unwrap();
        assert!(!file.contains("false") && !file.contains("null"), "{file}");
        let out = run(&pool, &limits(), &file, &BTreeMap::new(), Some(false))
            .await
            .unwrap();
        assert!(out.contains("= posts unchanged"), "{out}");
    }

    /// Labels written the same as the slug makes them are left out on every path, so a file,
    /// a row stored by an older release and an admin save all agree.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn labels_the_slug_makes_are_no_change_either_way(pool: PgPool) {
        let labelled = json!({"slug": "pages",
        "labels": {"singular": "Page", "plural": "Pages"},
        "fields": [{"name": "layout", "type": "blocks", "blocks": [
            {"slug": "callout", "labels": {"singular": "Callout", "plural": "Callouts"},
             "fields": []}
        ]}]});
        let mut bare = labelled.clone();
        bare.as_object_mut().unwrap().remove("labels");
        bare["fields"][0]["blocks"][0]
            .as_object_mut()
            .unwrap()
            .remove("labels");
        // Applied, they're not stored, and the export leaves them out.
        let file = |s: &Value| json!({"collections": [s]}).to_string();
        run(
            &pool,
            &limits(),
            &file(&labelled),
            &BTreeMap::new(),
            Some(false),
        )
        .await
        .unwrap();
        let stored = collections::get_by_slug(&pool, "pages").await.unwrap();
        assert_eq!(stored.schema.to_compact_json()["fields"], bare["fields"]);
        assert_eq!(stored.schema.labels, None);
        let exported: Value = serde_json::from_str(&export(&pool).await.unwrap()).unwrap();
        assert_eq!(
            exported["collections"][0]["labels"],
            Value::Null,
            "{exported}"
        );
        // With them or without, the file is no change.
        for s in [&labelled, &bare] {
            let out = run(&pool, &limits(), &file(s), &BTreeMap::new(), Some(false))
                .await
                .unwrap();
            assert!(out.contains("= pages unchanged"), "{out}");
        }
    }

    /// A row an older release stored with the labels written out.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_row_stored_with_labels_the_slug_makes_is_no_change(pool: PgPool) {
        let labelled: CollectionSchema = serde_json::from_value(json!({"slug": "pages",
        "labels": {"singular": "Page", "plural": "Pages"},
        "fields": [{"name": "layout", "type": "blocks", "blocks": [
            {"slug": "callout", "labels": {"singular": "Callout", "plural": "Callouts"},
             "fields": []}
        ]}]}))
        .unwrap();
        collections::create(&pool, &labelled).await.unwrap();
        let file = export(&pool).await.unwrap();
        assert!(!file.contains("labels"), "{file}");
        let out = run(&pool, &limits(), &file, &BTreeMap::new(), Some(false))
            .await
            .unwrap();
        assert!(out.contains("= pages unchanged"), "{out}");
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn admin_options_round_trip_through_the_cli(pool: PgPool) {
        let posts = json!({"slug": "posts", "kind": "collection",
            "labels": {"singular": "Article", "plural": "Articles"},
            "admin": {
                "useAsTitle": "title", "defaultColumns": ["title", "updatedAt"],
                "listSearchableFields": ["title"], "group": "Content",
                "description": "Articles", "hidden": true, "hideAPIURL": true,
                "pagination": {"defaultLimit": 20, "limits": [10, 20]},
            },
            "fields": [{"name": "title", "type": "text"}]});
        let file = json!({"collections": [posts]}).to_string();
        run(&pool, &limits(), &file, &BTreeMap::new(), Some(false))
            .await
            .unwrap();
        let exported: Value = serde_json::from_str(&export(&pool).await.unwrap()).unwrap();
        let found = exported["collections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["slug"] == "posts");
        assert_eq!(found, Some(&posts), "{exported}");
        // What the schema list works out on read is never written to a file.
        let text = exported.to_string();
        assert!(
            !text.contains("dataOnly") && !text.contains("builtin"),
            "{text}"
        );
        let out = run(&pool, &limits(), &text, &BTreeMap::new(), Some(false))
            .await
            .unwrap();
        assert!(out.contains("= posts unchanged"), "{out}");
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_cli_rename_updates_use_as_title(pool: PgPool) {
        collections::create(&pool, &posts(json!([{"name": "title", "type": "text"}])))
            .await
            .unwrap();
        // The file still names `title` in its admin keys; the rename carries them across.
        let file = json!({"collections": [{"slug": "posts",
            "admin": {"useAsTitle": "title", "listSearchableFields": ["title"]},
            "fields": [{"name": "headline", "type": "text"}]}]})
        .to_string();
        let renames = parse_renames(&["posts:title=headline".into()]).unwrap();
        run(&pool, &limits(), &file, &renames, Some(false))
            .await
            .unwrap();
        let stored = collections::get_by_slug(&pool, "posts").await.unwrap();
        let admin = stored.schema.0.admin.unwrap();
        assert_eq!(admin.use_as_title.as_deref(), Some("headline"));
        assert_eq!(admin.list_searchable_fields.unwrap(), ["headline"]);
    }

    /// A file can turn folders on before any server has made the folders collection, and
    /// the folders then list it.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_file_files_into_folders(pool: PgPool) {
        let file = json!({"collections": [{"slug": "posts", "folders": true, "fields": [
            {"name": "title", "type": "text"}]}]})
        .to_string();
        // A diff only says what it would do.
        let plan = run(&pool, &limits(), &file, &BTreeMap::new(), None)
            .await
            .unwrap();
        assert!(plan.contains("+ create folders"), "{plan}");
        assert!(collections::list(&pool).await.unwrap().is_empty(), "{plan}");
        run(&pool, &limits(), &file, &BTreeMap::new(), Some(false))
            .await
            .unwrap();
        let folders = collections::get_by_slug(&pool, FOLDERS).await.unwrap();
        let listed = folders
            .schema
            .0
            .fields
            .iter()
            .find(|f| f.name == "collections");
        assert!(
            matches!(&listed.unwrap().kind, tachyon_core::FieldKind::Select { options, .. }
                if options.iter().map(|o| o.value()).eq(["posts"])),
            "{:?}",
            folders.schema.0
        );
        // Exported and applied again, the folders are a change like any other.
        let file = export(&pool).await.unwrap();
        let out = run(&pool, &limits(), &file, &BTreeMap::new(), Some(false))
            .await
            .unwrap();
        assert!(out.contains("= folders unchanged"), "{out}");
    }

    /// A `folders` of your own: changed freely, never with folders on beside it.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_file_keeps_your_own_folders(pool: PgPool) {
        let mine = |fields: Value| json!({"slug": FOLDERS, "fields": fields});
        // Made before folders were built in.
        collections::create(
            &pool,
            &serde_json::from_value(mine(json!([
            {"name": "title", "type": "text"}])))
            .unwrap(),
        )
        .await
        .unwrap();
        let file = json!({"collections": [mine(json!([
            {"name": "title", "type": "text"}, {"name": "colour", "type": "text"}]))]})
        .to_string();
        let plan = run(&pool, &limits(), &file, &BTreeMap::new(), None)
            .await
            .unwrap();
        assert!(
            plan.contains("folders") && !plan.contains("built in"),
            "{plan}"
        );
        run(&pool, &limits(), &file, &BTreeMap::new(), Some(false))
            .await
            .unwrap();
        let stored = collections::get_by_slug(&pool, FOLDERS).await.unwrap();
        assert!(!stored.builtin);
        assert_eq!(stored.schema.fields.len(), 2);
        let filed = json!({"collections": [{"slug": "posts", "folders": true, "fields": [
            {"name": "title", "type": "text"}]}]})
        .to_string();
        for apply in [None, Some(false)] {
            let err = run(&pool, &limits(), &filed, &BTreeMap::new(), apply)
                .await
                .unwrap_err();
            assert_eq!(err.to_string(), tachyon_db::folders::TAKEN);
        }
        // Several saves at once get the same conflict, naming the one at fault.
        let notes: CollectionSchema = serde_json::from_value(json!({"slug": "notes",
            "folders": true, "fields": [{"name": "title", "type": "text"}]}))
        .unwrap();
        let tags: CollectionSchema = serde_json::from_value(json!({"slug": "tags",
            "fields": [{"name": "title", "type": "text"}]}))
        .unwrap();
        let none = Renames::new();
        let save = |s: &'static str, schema| Save {
            slug: s,
            schema,
            renames: &none,
            new: true,
            version: None,
            allow_skip_safe_fetch: true,
        };
        let saves = [save("tags", &tags), save("notes", &notes)];
        match schema_change::preview_all(&pool, &saves).await {
            Err(ChangeError::Invalid(tachyon_core::SchemaError::FoldersTaken(m))) => {
                assert_eq!(m, format!("notes: {}", tachyon_db::folders::TAKEN));
            }
            other => panic!("{:?}", other.map(|_| ())),
        }
    }

    /// Unused built-in folders give way to a file's `folders` of your own: one without the
    /// fields built-in folders are made with. In use, they don't.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_file_stands_up_your_own_folders(pool: PgPool) {
        let built = tachyon_db::folders::ensure_folders_collection(&pool)
            .await
            .unwrap()
            .unwrap();
        let file = json!({"collections": [{"slug": FOLDERS, "fields": [
            {"name": "title", "type": "text"}]}]})
        .to_string();
        // A change to the built-in ones with a mistake in it is that mistake, used or not.
        let mut versioned = serde_json::to_value(&built.schema.0).unwrap();
        versioned["versions"] = json!(true);
        let versioned = json!({"collections": [versioned]}).to_string();
        let (lim, none) = (limits(), BTreeMap::new());
        let mistake = |apply| run(&pool, &lim, &versioned, &none, apply);
        let said = format!("{:#}", mistake(Some(true)).await.unwrap_err());
        assert!(
            said.contains("versions: folders can't have versions"),
            "{said}"
        );
        // In use: a folder is filed.
        sqlx::query(
            "INSERT INTO documents (id, tenant_id, collection_id, status, published, published_at)
             VALUES (gen_random_uuid(), $1, $2, 'published', '{\"name\": \"Top\"}', now())",
        )
        .bind(tachyon_db::DEFAULT_TENANT)
        .bind(built.id)
        .execute(&pool)
        .await
        .unwrap();
        let said = format!("{:#}", mistake(Some(true)).await.unwrap_err());
        assert!(
            said.contains("versions: folders can't have versions"),
            "{said}"
        );
        let err = run(&pool, &limits(), &file, &BTreeMap::new(), Some(true))
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("in use (1 folder)"), "{err:#}");
        sqlx::query("DELETE FROM documents")
            .execute(&pool)
            .await
            .unwrap();
        let plan = run(&pool, &limits(), &file, &BTreeMap::new(), None)
            .await
            .unwrap();
        assert!(plan.contains("+ create folders"), "{plan}");
        assert!(plan.contains("can't be undone"), "{plan}");
        assert!(plan.contains("role rules naming folders"), "{plan}");
        // Removing them is for `--yes` only.
        let err = run(&pool, &limits(), &file, &BTreeMap::new(), Some(false))
            .await
            .unwrap_err();
        let said = format!("{err:#}");
        assert!(said.contains("Taking folders for your own"), "{said}");
        assert!(said.contains("Re-run with --yes"), "{said}");
        assert!(
            collections::get_by_slug(&pool, FOLDERS)
                .await
                .unwrap()
                .builtin
        );
        run(&pool, &limits(), &file, &BTreeMap::new(), Some(true))
            .await
            .unwrap();
        let stored = collections::get_by_slug(&pool, FOLDERS).await.unwrap();
        assert!(!stored.builtin);
        assert_eq!(stored.schema.fields.len(), 1);
    }

    /// On a database no server has started yet, a file's `folders` of your own takes the slug
    /// before built-in folders are made, which keeps them off: that too needs `--yes`.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_file_claims_folders_before_any_server(pool: PgPool) {
        let file = json!({"collections": [{"slug": FOLDERS, "fields": [
            {"name": "title", "type": "text"}]}]})
        .to_string();
        let plan = run(&pool, &limits(), &file, &BTreeMap::new(), None)
            .await
            .unwrap();
        assert!(plan.contains("built-in folders stay off"), "{plan}");
        let said = format!(
            "{:#}",
            run(&pool, &limits(), &file, &BTreeMap::new(), Some(false))
                .await
                .unwrap_err()
        );
        assert!(said.contains("Taking folders for your own"), "{said}");
        assert!(collections::list(&pool).await.unwrap().is_empty());
        run(&pool, &limits(), &file, &BTreeMap::new(), Some(true))
            .await
            .unwrap();
        assert!(
            !collections::get_by_slug(&pool, FOLDERS)
                .await
                .unwrap()
                .builtin
        );
        assert!(
            tachyon_db::folders::ensure_folders_collection(&pool)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn creates_new_collections_and_changes_existing_ones(pool: PgPool) {
        collections::create(&pool, &posts(json!([{"name": "title", "type": "text"}])))
            .await
            .unwrap();
        let file = json!({"collections": [
            {"slug": "posts", "fields": [
                {"name": "headline", "type": "text"},
                {"name": "author", "type": "relationship", "relationTo": "authors"}
            ]},
            {"slug": "authors", "fields": [{"name": "name", "type": "text"}]}
        ]})
        .to_string();
        let renames = parse_renames(&["posts:title=headline".into()]).unwrap();

        let plan = run(&pool, &limits(), &file, &renames, None).await.unwrap();
        assert!(
            plan.contains("~ change posts: rename title to headline; add author (relationship)"),
            "{plan}"
        );
        assert!(plan.contains("+ create authors"), "{plan}");
        assert_eq!(
            collections::list(&pool).await.unwrap().len(),
            1,
            "diff changes nothing"
        );

        run(&pool, &limits(), &file, &renames, Some(false))
            .await
            .unwrap();
        let slugs: Vec<String> = collections::list(&pool)
            .await
            .unwrap()
            .into_iter()
            .map(|c| c.schema.0.slug)
            .collect();
        assert_eq!(slugs, ["authors", "posts"]);
        let posts = collections::get_by_slug(&pool, "posts").await.unwrap();
        assert_eq!(posts.schema.0.fields[0].name, "headline");
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn destructive_changes_need_yes(pool: PgPool) {
        collections::create(
            &pool,
            &posts(json!([
                {"name": "title", "type": "text"}, {"name": "summary", "type": "textarea"}
            ])),
        )
        .await
        .unwrap();
        let file = json!({"collections": [{"slug": "posts", "fields": [{"name": "title", "type": "text"}]}]}).to_string();

        let err = run(&pool, &limits(), &file, &BTreeMap::new(), Some(false))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("remove summary") && err.contains("--yes"),
            "{err}"
        );
        assert_eq!(
            collections::get_by_slug(&pool, "posts")
                .await
                .unwrap()
                .schema
                .0
                .fields
                .len(),
            2
        );

        run(&pool, &limits(), &file, &BTreeMap::new(), Some(true))
            .await
            .unwrap();
        assert_eq!(
            collections::get_by_slug(&pool, "posts")
                .await
                .unwrap()
                .schema
                .0
                .fields
                .len(),
            1
        );
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn diffs_say_which_indexes_change(pool: PgPool) {
        collections::create(&pool, &posts(json!([{"name": "title", "type": "text"}])))
            .await
            .unwrap();
        let file = json!({"collections": [{"slug": "posts", "fields": [
            {"name": "title", "type": "text", "unique": true}
        ]}]})
        .to_string();
        let plan = run(&pool, &limits(), &file, &BTreeMap::new(), None)
            .await
            .unwrap();
        assert!(
            plan.contains("\n  indexes: create title (unique)"),
            "{plan}"
        );
    }

    #[test]
    fn the_access_slug_is_reserved() {
        for kind in ["collection", "global"] {
            let file = json!({"collections": [{"slug": "access", "kind": kind, "fields": []}]});
            let err = parse_bundle(&file.to_string(), &BTreeMap::new()).unwrap_err();
            assert_eq!(
                format!("{err:#}"),
                "access: collection slug `access` is reserved"
            );
        }
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn duplicate_slugs_and_renames_on_new_collections_are_refused(pool: PgPool) {
        let twice = json!({"collections": [
            {"slug": "posts", "fields": []}, {"slug": "posts", "fields": []}
        ]})
        .to_string();
        let err = run(&pool, &limits(), &twice, &BTreeMap::new(), None)
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(err, "`posts` appears more than once in the file");

        let new = json!({"collections": [{"slug": "posts", "fields": [
            {"name": "headline", "type": "text"}
        ]}]})
        .to_string();
        let renames = parse_renames(&["posts:title=headline".into()]).unwrap();
        let err = run(&pool, &limits(), &new, &renames, None)
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(
            err,
            "--rename posts: the file creates posts, so it has no fields to rename yet"
        );
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn virtual_fields_must_read_a_real_field(pool: PgPool) {
        let file = |read: &str| {
            json!({"collections": [
                {"slug": "authors", "fields": [{"name": "name", "type": "text"}]},
                {"slug": "posts", "fields": [
                    {"name": "author", "type": "relationship", "relationTo": "authors"},
                    {"name": "authorName", "type": "text", "virtual": read}
                ]}
            ]})
            .to_string()
        };
        let err = run(
            &pool,
            &limits(),
            &file("author.nope"),
            &BTreeMap::new(),
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(
            format!("{err:#}"),
            "posts: field `authorName`: authors has no field `nope` to read"
        );
        run(
            &pool,
            &limits(),
            &file("author.name"),
            &BTreeMap::new(),
            Some(false),
        )
        .await
        .unwrap();
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn schema_apply_refuses_a_slug_from_a_ruled_field(pool: PgPool) {
        let file = |read: Value| {
            json!({"collections": [{"slug": "posts", "fields": [
                {"name": "secret", "type": "text", "access": {"read": read}},
                {"name": "slug", "type": "slug", "from": "secret"}
            ]}]})
            .to_string()
        };
        let apply = |read: Value| {
            let pool = pool.clone();
            async move { run(&pool, &limits(), &file(read), &BTreeMap::new(), Some(false)).await }
        };
        let refused = "posts: fields.1.from: This slug can't be made from secret, which some \
                       people can't read: its value would show in the slug.";
        let err = apply(json!({"role": ["admin"]})).await.unwrap_err();
        assert_eq!(format!("{err:#}"), refused);
        assert!(collections::get_by_slug(&pool, "posts").await.is_err());
        // A rule everyone passes hides nothing.
        apply(json!(true)).await.unwrap();
        // A rule added to the source is refused at the rule.
        let err = apply(json!({"signedIn": true})).await.unwrap_err();
        assert_eq!(
            format!("{err:#}"),
            "posts: fields.0.access.read: This slug can't be made from secret, which some \
             people can't read: its value would show in the slug."
        );
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn joins_must_read_a_field_that_links_here(pool: PgPool) {
        let file = |on: &str| {
            json!({"collections": [
                {"slug": "categories", "fields": [
                    {"name": "posts", "type": "join", "collection": "posts", "on": on}
                ]},
                {"slug": "posts", "fields": [
                    {"name": "title", "type": "text"},
                    {"name": "category", "type": "relationship", "relationTo": "categories"}
                ]}
            ]})
            .to_string()
        };
        let err = run(&pool, &limits(), &file("title"), &BTreeMap::new(), None)
            .await
            .unwrap_err();
        assert_eq!(
            format!("{err:#}"),
            "categories: field `posts`: posts.title isn't a relationship field"
        );
        run(
            &pool,
            &limits(),
            &file("category"),
            &BTreeMap::new(),
            Some(false),
        )
        .await
        .unwrap();
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn changes_that_break_a_join_elsewhere_are_refused(pool: PgPool) {
        let both = json!({"collections": [
            {"slug": "categories", "fields": [
                {"name": "posts", "type": "join", "collection": "posts", "on": "category"}
            ]},
            {"slug": "posts", "fields": [
                {"name": "category", "type": "relationship", "relationTo": "categories"}
            ]}
        ]})
        .to_string();
        run(&pool, &limits(), &both, &BTreeMap::new(), Some(false))
            .await
            .unwrap();
        let only_posts = json!({"collections": [{"slug": "posts", "fields": [
            {"name": "title", "type": "text"}
        ]}]})
        .to_string();
        let err = run(&pool, &limits(), &only_posts, &BTreeMap::new(), None)
            .await
            .unwrap_err();
        assert_eq!(
            format!("{err:#}"),
            "categories (not in the file) would break: field `posts`: posts has no field `category`"
        );
        let plan = run(
            &pool,
            &limits(),
            &json!({"collections": [{"slug": "categories", "fields": []}]}).to_string(),
            &BTreeMap::new(),
            None,
        )
        .await
        .unwrap();
        assert!(plan.contains("remove posts (it stored nothing)"), "{plan}");
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn rules_round_trip_through_export_and_apply(pool: PgPool) {
        let abilities =
            serde_json::from_value(json!({"content": "read", "schemas": false, "users": false}))
                .unwrap();
        tachyon_db::auth::role_create(&pool, "reviewer", "Reviewer", &abilities)
            .await
            .unwrap();
        let posts = |read: Value| {
            json!({"slug": "posts",
            "access": {"read": read, "create": {"signedIn": true}, "update": {"author": "$user.id"}},
            "fields": [
                {"name": "title", "type": "text", "access": {"update": {"role": ["editor", "reviewer"]}}},
                {"name": "author", "type": "relationship", "relationTo": "users"},
                {"name": "notes", "type": "group", "fields": [
                    {"name": "body", "type": "text", "access": {"read": {"or": [{"signedIn": true}, false]}}}
                ]}
            ]})
        };
        let users = json!({"slug": "users", "fields": [
            {"name": "name", "type": "text", "required": true},
            {"name": "team", "type": "text"}
        ]});
        let read = json!({"or": [{"author.team": "$user.team"}, {"title": {"like": "public"}}]});
        let file = json!({"collections": [users, posts(read)]});
        run(
            &pool,
            &limits(),
            &file.to_string(),
            &BTreeMap::new(),
            Some(false),
        )
        .await
        .unwrap();

        let exported: Value = serde_json::from_str(&export(&pool).await.unwrap()).unwrap();
        let saved = exported["collections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["slug"] == "posts")
            .unwrap();
        assert_eq!(saved["access"], file["collections"][1]["access"]);
        assert_eq!(
            saved["fields"][0]["access"],
            json!({"update": {"role": ["editor", "reviewer"]}})
        );
        assert_eq!(
            saved["fields"][2]["fields"][0]["access"],
            json!({"read": {"or": [{"signedIn": true}, false]}})
        );
        let out = run(
            &pool,
            &limits(),
            &exported.to_string(),
            &BTreeMap::new(),
            Some(false),
        )
        .await
        .unwrap();
        assert!(out.contains("= posts unchanged"), "{out}");

        for (read, message) in [
            (
                json!(1),
                "posts: access.read: a rule is true, false, {\"role\": …}, {\"signedIn\": …}, {\"and\": […]}, {\"or\": […]} or a where filter",
            ),
            (
                json!({"role": "ghost"}),
                "posts: access.read: there's no role `ghost`",
            ),
            (
                json!({"title": "$user.nope"}),
                "posts: access.read: `$user.nope` isn't id, role or a users field",
            ),
        ] {
            let file = json!({"collections": [posts(read)]}).to_string();
            let err = run(&pool, &limits(), &file, &BTreeMap::new(), Some(false))
                .await
                .unwrap_err();
            assert_eq!(format!("{err:#}"), message);
        }

        // A change that would break a rule in a collection left out of the file.
        let no_team = json!({"collections": [{"slug": "users", "fields": [
            {"name": "name", "type": "text", "required": true}
        ]}]});
        let err = run(
            &pool,
            &limits(),
            &no_team.to_string(),
            &BTreeMap::new(),
            Some(true),
        )
        .await
        .unwrap_err();
        assert!(
            format!("{err:#}").starts_with("posts (not in the file) would break: access.read: "),
            "{err:#}"
        );

        // Rules on users itself aren't enforced, so they're refused.
        let mut ruled = file["collections"][0].clone();
        ruled["access"] = json!({"read": true});
        let err = run(
            &pool,
            &limits(),
            &json!({"collections": [ruled]}).to_string(),
            &BTreeMap::new(),
            Some(false),
        )
        .await
        .unwrap_err();
        assert!(
            format!("{err:#}").starts_with("users: access: rules on users aren't enforced yet"),
            "{err:#}"
        );
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn shared_blocks_round_trip_through_export_and_apply(pool: PgPool) {
        let cta = |fields: Value| json!({"slug": "cta", "kind": "block", "fields": fields});
        let pages = json!({"slug": "pages", "fields": [
            {"name": "layout", "type": "blocks", "blocks": [{"blockRef": "cta"}]}
        ]});
        let label = json!([{"name": "label", "type": "text"}]);
        // The block comes after the collection in the file, and is still applied first.
        let file = json!({"collections": [pages, cta(label.clone())]}).to_string();
        let plan = run(&pool, &limits(), &file, &BTreeMap::new(), Some(false))
            .await
            .unwrap();
        assert!(
            plan.contains("+ create cta") && plan.contains("+ create pages"),
            "{plan}"
        );

        let exported: Value = serde_json::from_str(&export(&pool).await.unwrap()).unwrap();
        let saved = |slug: &str| {
            exported["collections"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["slug"] == slug)
                .cloned()
                .unwrap()
        };
        assert_eq!(saved("cta"), cta(label));
        assert_eq!(
            saved("pages")["fields"][0]["blocks"],
            json!([{"blockRef": "cta"}])
        );
        let out = run(
            &pool,
            &limits(),
            &exported.to_string(),
            &BTreeMap::new(),
            Some(false),
        )
        .await
        .unwrap();
        assert!(
            out.contains("= cta unchanged") && out.contains("= pages unchanged"),
            "{out}"
        );

        // Changing the block reports the change in each collection that uses it.
        let changed = json!({"collections": [cta(json!([
            {"name": "label", "type": "text"}, {"name": "url", "type": "text"}
        ]))]})
        .to_string();
        let plan = run(&pool, &limits(), &changed, &BTreeMap::new(), Some(false))
            .await
            .unwrap();
        assert!(plan.contains("~ change cta: add url (text)"), "{plan}");
        assert!(
            plan.contains("in pages: add layout.cta.url (text)"),
            "{plan}"
        );

        // A rename names the field within the block.
        let renamed = json!({"collections": [cta(json!([
            {"name": "text", "type": "text"}, {"name": "url", "type": "text"}
        ]))]})
        .to_string();
        let r = parse_renames(&["cta:label=text".into()]).unwrap();
        let plan = run(&pool, &limits(), &renamed, &r, None).await.unwrap();
        assert!(
            plan.contains("in pages: rename layout.cta.label to layout.cta.text"),
            "{plan}"
        );

        // A reference must name a block in the file or the database.
        let missing = json!({"collections": [{"slug": "posts", "fields": [
            {"name": "layout", "type": "blocks", "blocks": [{"blockRef": "nope"}]}
        ]}]})
        .to_string();
        let err = run(&pool, &limits(), &missing, &BTreeMap::new(), None)
            .await
            .unwrap_err();
        assert_eq!(
            format!("{err:#}"),
            "posts: field `layout`: blockRef `nope` doesn't match a shared block"
        );
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_file_changing_a_block_and_its_user_applies_as_one(pool: PgPool) {
        let cta = |fields: Value| json!({"slug": "cta", "kind": "block", "fields": fields});
        let both = json!([{"name": "label", "type": "text"}, {"name": "note", "type": "text"}]);
        let first = json!({"collections": [cta(both.clone()), {"slug": "pages", "fields": [
            {"name": "layout", "type": "blocks", "blocks": [{"blockRef": "cta"}]}
        ]}]});
        run(
            &pool,
            &limits(),
            &first.to_string(),
            &BTreeMap::new(),
            Some(false),
        )
        .await
        .unwrap();

        // `cta` drops `note`, but `pages` keeps it in an inline block of its own: against
        // the file's `pages` nothing is lost, so no --yes.
        let second = json!({"collections": [
            cta(json!([{"name": "label", "type": "text"}])),
            {"slug": "pages", "fields": [{"name": "layout", "type": "blocks", "blocks": [
                {"slug": "cta", "fields": both}
            ]}]}
        ]})
        .to_string();
        let out = run(&pool, &limits(), &second, &BTreeMap::new(), Some(false))
            .await
            .unwrap();
        assert!(out.contains("~ change cta: remove note"), "{out}");
        let pages = collections::get_by_slug(&pool, "pages").await.unwrap();
        assert_eq!(
            pages.schema.to_compact_json()["fields"][0]["blocks"][0]["slug"],
            "cta"
        );

        // Nothing goes in when any part fails: the new `posts` names a block that isn't there.
        let broken = json!({"collections": [
            cta(json!([])),
            {"slug": "posts", "fields": [
                {"name": "l", "type": "blocks", "blocks": [{"blockRef": "nope"}]}
            ]}
        ]})
        .to_string();
        assert!(
            run(&pool, &limits(), &broken, &BTreeMap::new(), Some(true))
                .await
                .is_err()
        );
        let cta_now = collections::get_by_slug(&pool, "cta").await.unwrap();
        assert_eq!(cta_now.schema.fields.len(), 1);
        assert!(collections::get_by_slug(&pool, "posts").await.is_err());
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn upload_stays_on_while_upload_fields_point_here(pool: PgPool) {
        let apply = |file: Value| {
            let pool = pool.clone();
            async move {
                run(
                    &pool,
                    &limits(),
                    &file.to_string(),
                    &BTreeMap::new(),
                    Some(true),
                )
                .await
            }
        };
        apply(json!({"collections": [
            {"slug": "media", "upload": true, "fields": []},
            {"slug": "posts", "fields": [{"name": "cover", "type": "upload", "relationTo": "media"}]}
        ]}))
        .await
        .unwrap();
        let err = apply(json!({"collections": [{"slug": "media", "fields": []}]}))
            .await
            .unwrap_err();
        assert_eq!(
            format!("{err:#}"),
            "media can't stop holding files while these upload fields point at it: posts.cover; change them first"
        );
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn upload_options_are_checked_against_this_server(pool: PgPool) {
        for (upload, error) in [
            (
                json!({"storage": "nope"}),
                "images: upload.storage: no storage named `nope` is configured; this server has default",
            ),
            (
                json!({"staticDir": "../x"}),
                "images: upload.staticDir: `../x` has to be a relative path of plain names, like media/images: no empty, `.` or `..` parts, no leading or trailing /, and no backslash",
            ),
            (
                json!({"constructorOptions": {"limitInputPixels": 50_000_001}}),
                "images: upload.constructorOptions.limitInputPixels: 50000001 is above this server's limit of 50000000 (`[uploads] max_pixels`)",
            ),
        ] {
            let file = json!({"collections": [{"slug": "images", "upload": upload, "fields": []}]});
            let err = run(
                &pool,
                &limits(),
                &file.to_string(),
                &BTreeMap::new(),
                Some(true),
            )
            .await
            .unwrap_err();
            assert_eq!(format!("{err:#}"), error);
        }
        assert!(
            collections::list(&pool)
                .await
                .unwrap()
                .iter()
                .all(|c| c.schema.0.slug != "images")
        );
        let ok = json!({"collections": [{"slug": "images", "upload": {"staticDir": "media"}, "fields": []}]});
        run(
            &pool,
            &limits(),
            &ok.to_string(),
            &BTreeMap::new(),
            Some(true),
        )
        .await
        .unwrap();
    }
}
