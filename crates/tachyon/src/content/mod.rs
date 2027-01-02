//! `tachyon content`: a folder of Markdown and JSON files, kept on a server.

pub mod files;
#[allow(dead_code)] // its writer is for pull (step 11)
pub mod front_matter;
#[cfg(test)]
mod front_matter_fuzz;
pub mod out;
pub mod paths;
#[cfg(test)]
mod paths_fuzz;
pub mod pull;
pub mod push;
pub mod uploads;

pub use pull::{PullArgs, pull};

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Deserialize;
use serde_json::{Map, Value};
use tachyon_core::CollectionSchema;
use tachyon_core::schema::{BLOCK_ROW_KEYS, Field, FieldKind};

use crate::client::{self, Client, ClientArgs, Exit, Failure, Fatal};

/// `tachyon content push`.
#[derive(clap::Args)]
pub struct PushArgs {
    /// The folder to push: one subfolder per collection.
    pub dir: PathBuf,
    #[command(flatten)]
    pub client: ClientArgs,
    /// Show what would change, without changing anything.
    #[arg(long)]
    pub dry_run: bool,
    /// Publish what's pushed, where the collection has drafts.
    #[arg(long)]
    pub publish: bool,
    /// Push only this collection. Repeat for more.
    #[arg(long = "collection")]
    pub collections: Vec<String>,
    /// The upload collection local images go to, where a field takes files from several.
    #[arg(long)]
    pub upload_to: Option<String>,
    /// Find each file's document by this field instead of its slug: one the schema marks
    /// unique, such as sku. A file's `id` is still tried first.
    #[arg(long, value_name = "FIELD")]
    pub match_field: Option<String>,
    /// What to write: new documents only (create), documents here already only (update),
    /// or both. Files left out are skipped with a line.
    #[arg(long, value_enum, default_value_t = Mode::Upsert)]
    pub mode: Mode,
}

/// `content push --mode`.
#[derive(Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Mode {
    Create,
    Update,
    #[default]
    Upsert,
}

/// How push finds and picks documents: `--match-field` and `--mode`.
#[derive(Clone, Copy, Default)]
pub struct Matching<'a> {
    pub field: Option<&'a str>,
    pub mode: Mode,
}

/// Pushes `args.dir`: walk, read, match, resolve, compare, then write in rounds (spec D5,
/// D6, D15). Exit 0 when every file went, 1 when some failed, 2 when the run stopped.
pub async fn push(args: PushArgs) -> Exit {
    match run(&args).await {
        Ok(exit) => exit,
        Err(Fatal(why)) => {
            eprintln!("{}", out::shown(&why));
            Exit::Stopped
        }
    }
}

async fn run(args: &PushArgs) -> Result<Exit, Fatal> {
    if !args.dir.is_dir() {
        return Err(Fatal(format!("{} isn't a folder", args.dir.display())));
    }
    // One trailing slash, as a shell completes a folder name; anything else that isn't one
    // plain folder name would match no folder the walk reads.
    let only: Vec<String> = (args.collections.iter())
        .map(|c| c.strip_suffix('/').unwrap_or(c).to_owned())
        .collect();
    for (c, given) in only.iter().zip(&args.collections) {
        let plain = !c.contains(['/', '\\']) && !files::hidden(c.as_ref(), false);
        if c.is_empty() || !plain {
            return Err(Fatal(format!(
                "--collection {given}: name one collection folder, like posts"
            )));
        }
    }
    // A misspelt name would push nothing and say nothing.
    for c in &only {
        let folder = std::fs::symlink_metadata(args.dir.join(c));
        if !folder.is_ok_and(|m| m.is_dir()) {
            return Err(Fatal(format!(
                "--collection {c}: there's no folder {c} in {}",
                args.dir.display()
            )));
        }
    }
    let key = tachyon_core::env::env_value("TACHYON_API_KEY").map_err(Fatal)?;
    let (server, key) = client::key_and_server(&args.client, key)?;
    let client = client::connect(server, &key)?;
    let access = client.first_contact().await?;
    let site = load_site(&client, access).await?;
    if let Some(to) = &args.upload_to
        && !site
            .collections
            .get(to)
            .is_some_and(|r| r.schema.upload.is_some())
    {
        return Err(Fatal(format!(
            "--upload-to {to}: there's no upload collection {to} this key can see"
        )));
    }
    let is_upload = |c: &str| {
        site.collections
            .get(c)
            .is_some_and(|r| r.schema.upload.is_some())
    };
    let walked = files::walk(&args.dir, &only, &is_upload)?;
    if let Some(f) = &args.match_field {
        // Every collection folder pushed must hold `f` unique: a field that two documents
        // may share could match a file to the wrong one. Uploads match by their file.
        let pushed: std::collections::BTreeSet<&str> = (walked.entries.iter())
            .filter_map(|e| match e {
                files::Entry::Document { collection, .. } => Some(collection.as_str()),
                _ => None,
            })
            .collect();
        for c in pushed {
            let Some(r) = site.collections.get(c) else {
                continue;
            };
            let field = r.schema.data().iter().find(|d| d.name == *f);
            if !field.is_some_and(|d| d.unique) {
                let why = match field {
                    Some(_) => format!("{f} isn't a unique field of {c}"),
                    None => format!("{c} has no field {f}"),
                };
                let unique: Vec<&str> = (r.schema.data().iter())
                    .filter(|d| d.unique)
                    .map(|d| d.name.as_str())
                    .collect();
                let hint = match unique.as_slice() {
                    [] => format!("{c} has no unique field to match on"),
                    u => format!(
                        "match on a field the schema marks unique, such as {}",
                        u.join(" or ")
                    ),
                };
                return Err(Fatal(format!("--match-field {f}: {why}; {hint}")));
            }
        }
    }
    push::run(&client, &site, walked, args).await
}

/// A collection or global the key can see.
pub struct Remote {
    pub schema: CollectionSchema,
    /// The collection has drafts and the key may read them (`readDrafts` isn't false).
    pub drafts: bool,
    /// Its `/api/access` entry.
    pub access: Value,
}

/// What the key sees on the server.
pub struct Site {
    pub collections: BTreeMap<String, Remote>,
    pub globals: BTreeMap<String, Remote>,
    /// `/api/access`'s `allowIDOnCreate`; false where the server doesn't say.
    pub allow_id_on_create: bool,
}

/// The schemas of every collection and global in `access` (the key's `/api/access`).
pub async fn load_site(client: &Client, access: Value) -> Result<Site, Fatal> {
    let list = client
        .get_json("api/admin/collections")
        .await
        .map_err(|e| match e {
            Failure::Stopped(f) => f,
            Failure::TooBig | Failure::Unsent(_) => Fatal(
                "couldn't read the schemas (GET /api/admin/collections answered more than 16 MiB)"
                    .into(),
            ),
            Failure::Status { status, body } => {
                let why = body["detail"].as_str().or(body["title"].as_str());
                Fatal(format!(
                    "couldn't read the schemas (GET /api/admin/collections answered {status}{})",
                    why.map(|w| format!(": {}", client.their_words(w)))
                        .unwrap_or_default()
                ))
            }
        })?;
    let docs = list["docs"].as_array().ok_or_else(|| {
        Fatal("couldn't read the schemas (GET /api/admin/collections answered without docs)".into())
    })?;
    let mut site = Site {
        collections: BTreeMap::new(),
        globals: BTreeMap::new(),
        allow_id_on_create: access["allowIDOnCreate"] == true,
    };
    for doc in docs {
        let raw = &doc["schema"];
        // Picked on the raw JSON, so a schema this client can't read stops the run only
        // when the key can see it.
        let (to, kind) = match raw["kind"].as_str().unwrap_or("collection") {
            "collection" => (&mut site.collections, "collections"),
            "global" => (&mut site.globals, "globals"),
            _ => continue,
        };
        let Some(slug) = raw["slug"].as_str() else {
            continue;
        };
        // A schema the key can read but `/api/access` leaves out allows it nothing.
        let Some(access) = access[kind].get(slug) else {
            continue;
        };
        let schema = CollectionSchema::deserialize(raw)
            // serde quotes the server's values back: hidden key, cut like any server text.
            .map_err(|e| {
                Fatal(client.their_words(&format!("couldn't read the schema of {slug}: {e}")))
            })?;
        let drafts = schema.drafts()
            && !matches!(access.get("readDrafts"), None | Some(&Value::Bool(false)));
        to.insert(
            schema.slug.clone(),
            Remote {
                drafts,
                access: access.clone(),
                schema,
            },
        );
    }
    Ok(site)
}

/// `s` as a document id: only the hyphenated form a server writes (`0190c5c8-7b5e-…`). Pull
/// names a file by it and push reads it back, so both share this one rule; the same digits
/// run together, braced or as a urn are text (a slug), not an id.
pub fn as_id(s: &str) -> Option<uuid::Uuid> {
    (s.len() == 36)
        .then(|| uuid::Uuid::try_parse(s).ok())
        .flatten()
}

/// The query a read of `r` adds: `&draft=true` only where it has drafts the key may read,
/// since `draft=true` on a collection without drafts is a 400 (spec s4).
pub fn draft_param(r: &Remote) -> &'static str {
    if r.drafts { "&draft=true" } else { "" }
}

#[cfg(test)]
#[path = "../../tests/support/mod.rs"]
mod support;

/// The fields of `obj` where it's a group's value, or a row of an array or blocks field
/// `kind` (a row of no known block type has none), with the keys it has besides them: a
/// block row's `id` and `blockType`, an array row's `id`, none for a group. `None` for
/// anything else.
pub fn object_fields<'a>(
    kind: &'a FieldKind,
    obj: &Map<String, Value>,
) -> Option<(&'a [Field], &'static [&'static str])> {
    match kind {
        FieldKind::Group { fields } => Some((fields, &[])),
        FieldKind::Array { fields, .. } => Some((fields, &["id"])),
        FieldKind::Blocks { .. } => {
            let b = obj.get("blockType").and_then(Value::as_str);
            let fields = b.and_then(|b| kind.block(b)).map_or(&[][..], |b| &b.fields);
            Some((fields, BLOCK_ROW_KEYS))
        }
        _ => None,
    }
}

/// `obj`'s entries in the order pull writes them, each with its field among `fields` (data
/// fields, layout dissolved): its `own` keys first, but for one that's a field's name,
/// then the fields in schema order, then anything else as the map has it. Each key once.
/// A map is in key order, which would read a row backwards from its schema.
pub fn in_order<'o, 'f>(
    fields: &'f [Field],
    own: &[&str],
    obj: &'o Map<String, Value>,
) -> Vec<(&'o String, &'o Value, Option<&'f Field>)> {
    let field = |k: &str| fields.iter().any(|f| f.name == k);
    let own = (own.iter().filter(|k| !field(k))).filter_map(|k| obj.get_key_value(*k));
    let own: Vec<_> = own.map(|(k, v)| (k, v, None)).collect();
    let named = fields.iter().filter_map(|f| {
        let (k, v) = obj.get_key_value(&f.name)?;
        Some((k, v, Some(f)))
    });
    let known = |k: &str| field(k) || own.iter().any(|(o, ..)| *o == k);
    let rest: Vec<_> = (obj.iter().filter(|(k, _)| !known(k)))
        .map(|(k, v)| (k, v, None))
        .collect();
    own.into_iter().chain(named).chain(rest).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn site_reads_drafts_only_where_readable(pool: sqlx::PgPool) {
        let (port, admin) = support::serve(pool).await;
        let fields = json!([{"name": "title", "type": "text"}]);
        let drafts = json!({"drafts": true});
        for (slug, kind, versions) in [
            ("posts", "collection", &drafts),
            ("pages", "collection", &drafts),
            ("notes", "collection", &Value::Null),
            ("secrets", "collection", &drafts),
            ("settings", "global", &drafts),
        ] {
            let mut schema = json!({"slug": slug, "kind": kind, "fields": fields});
            if !versions.is_null() {
                schema["versions"] = versions.clone();
            }
            support::apply_schema(&admin, schema).await;
        }
        // A slug that exists is changed in place.
        let notes = json!({"slug": "notes", "fields": [
            {"name": "title", "type": "text"}, {"name": "body", "type": "textarea"}
        ]});
        support::apply_schema(&admin, notes).await;
        let key = support::key(
            &admin,
            &[
                "posts:read:drafts",
                "pages:read",
                "notes:read",
                "settings:read",
            ],
        )
        .await;
        let base = client::server_url(&format!("http://127.0.0.1:{port}")).unwrap();
        let client = client::connect(base, &key).unwrap();
        let access = client.first_contact().await.unwrap();
        let site = load_site(&client, access).await.unwrap();

        let seen: Vec<&str> = site.collections.keys().map(String::as_str).collect();
        assert_eq!(seen, ["notes", "pages", "posts"]);
        assert_eq!(site.globals.keys().collect::<Vec<_>>(), ["settings"]);
        let posts = &site.collections["posts"];
        assert_eq!(posts.schema.slug, "posts");
        assert_eq!(posts.access["readDrafts"], true);
        assert_eq!(draft_param(posts), "&draft=true");
        // Drafts it can't read, and a collection with none, are read published.
        assert_eq!(draft_param(&site.collections["pages"]), "");
        assert_eq!(draft_param(&site.collections["notes"]), "");
        assert_eq!(site.collections["notes"].schema.fields.len(), 2);
        assert_eq!(draft_param(&site.globals["settings"]), "");
        assert!(!site.allow_id_on_create);
        admin.close().await;
    }

    /// A stub answering `/api/admin/collections` with `docs`: a client to it.
    async fn schemas_stub(docs: Value) -> Client {
        let app = axum::Router::new().route(
            "/api/admin/collections",
            axum::routing::get(move || async move { axum::Json(json!({"docs": docs})) }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        client::connect(client::server_url(&format!("http://{addr}")).unwrap(), "k").unwrap()
    }

    fn drafted(slug: &str) -> Value {
        json!({"schema": {"slug": slug, "versions": {"drafts": true},
            "fields": [{"name": "title", "type": "text"}]}})
    }

    #[tokio::test]
    async fn conditional_drafts_are_read_as_drafts() {
        let client = schemas_stub(json!([drafted("a"), drafted("b"), drafted("c")])).await;
        let access = json!({"globals": {}, "collections": {
            "a": {"read": true, "readDrafts": "conditional"},
            "b": {"read": true, "readDrafts": false},
            "c": {"read": true},
        }});
        let site = load_site(&client, access).await.unwrap();
        assert_eq!(draft_param(&site.collections["a"]), "&draft=true");
        assert_eq!(draft_param(&site.collections["b"]), "");
        assert_eq!(draft_param(&site.collections["c"]), "");
    }

    #[tokio::test]
    async fn a_schema_the_key_cant_see_is_never_parsed() {
        let bad =
            json!({"schema": {"slug": "secrets\n", "fields": [{"name": "x", "type": "hologram"}]}});
        let client = schemas_stub(json!([drafted("posts"), bad])).await;
        let mut access = json!({"globals": {}, "collections": {"posts": {"read": true}}});
        let site = load_site(&client, access.clone()).await.unwrap();
        assert_eq!(site.collections.keys().collect::<Vec<_>>(), ["posts"]);

        // Seen, it stops the run, naming it; the line is escaped once, as it's printed.
        access["collections"]["secrets\n"] = json!({"read": true});
        let Err(Fatal(why)) = load_site(&client, access).await else {
            panic!("an unreadable schema the key can see was let through");
        };
        assert!(why.contains("schema of secrets\n: "), "{why}");
        assert!(
            super::out::shown(&why).contains("schema of secrets\\n: "),
            "{why}"
        );
    }
}
