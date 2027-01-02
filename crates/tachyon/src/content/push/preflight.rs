//! The preflight: before any write, the key must hold every right the run needs (spec D13).

use super::*;

/// The collections (and globals, by slug) a run needs each right in.
#[derive(Default)]
pub struct Plan {
    pub creates: BTreeSet<String>,
    /// Only where a document changes: one that compares equal needs no update.
    pub updates: BTreeSet<String>,
    /// Where a `.json` file's `_published` is written to the draft: with `--publish`, an
    /// update (spec D11).
    pub restores: BTreeSet<String>,
    /// Where the run creates or matches a document with drafts, changed or not: what
    /// `--publish` would publish in.
    pub touched_drafts: BTreeSet<String>,
    /// What links by slug, in relationships and rich text, point into.
    pub read_targets: BTreeSet<String>,
    /// Where the run uploads a new draft: the key must read every draft there, or the next
    /// run can't find it (spec D7).
    pub finds_drafts: BTreeSet<String>,
}

impl Plan {
    /// The plan of the documents still to write, each a file's input and its match; `ids`
    /// are the links found so far, which an update is compared with. A file that already
    /// failed needs nothing.
    pub fn of<'a>(
        site: &Site,
        docs: impl IntoIterator<Item = (&'a Input, &'a Matched)>,
        ids: &HashMap<Key, String>,
    ) -> Plan {
        let id_of = |c: &str, s: &str| ids.get(&(c.to_owned(), s.to_owned())).cloned();
        let mut plan = Plan::default();
        for (i, m) in docs {
            let (c, r) = match (i.collection.as_str(), i.slug.as_deref()) {
                ("globals", Some(slug)) => (slug, site.globals.get(slug)),
                // `match_one` fails a global without a name, so it never gets here.
                ("globals", None) => {
                    debug_assert!(matches!(m, Matched::Failed(_)), "{:?}", i.file);
                    continue;
                }
                (c, _) => (c, site.collections.get(c)),
            };
            let Some(r) = r else { continue };
            match m {
                Matched::Create { .. } => {
                    plan.creates.insert(c.to_owned());
                    // A link to a document this run makes may close a cycle, whose links are
                    // PATCHed after the create.
                    if i.refs
                        .iter()
                        .any(|r| id_of(&r.collection, &r.slug).is_none())
                    {
                        plan.updates.insert(c.to_owned());
                    }
                }
                Matched::Existing { stored, .. } => {
                    if !differing(&r.schema, stored, &i.fields, &id_of).is_empty() {
                        plan.updates.insert(c.to_owned());
                    }
                }
                Matched::Failed(_) | Matched::Skipped(_) => continue,
            }
            if r.schema.drafts() {
                plan.touched_drafts.insert(c.to_owned());
            }
            if i.published.is_some() {
                plan.restores.insert(c.to_owned());
            }
            (plan.read_targets).extend(i.refs.iter().map(|r| r.collection.clone()));
        }
        plan
    }
}

/// Stops the run when the key lacks a right `plan` needs (`publish` with `--publish`): one
/// line per collection. Every line but the last is printed here; the last is the error.
pub fn preflight(site: &Site, plan: &Plan, publish: bool) -> Result<(), Fatal> {
    // "conditional" counts as having the right: a rule may still refuse one document, and
    // that fails only its file.
    let has = |c: &str, right: &str| {
        let r = site.collections.get(c).or_else(|| site.globals.get(c));
        r.is_some_and(|r| r.access[right] == true || r.access[right] == "conditional")
    };
    let updates: BTreeSet<String> = match publish {
        true => plan.updates.union(&plan.restores).cloned().collect(),
        false => plan.updates.clone(),
    };
    // (the access entry's right, how a line says it, the scope that gives it, where, and
    // whether "conditional" won't do)
    let mut needs: Vec<(&str, &str, &str, &BTreeSet<String>, bool)> = vec![
        ("create", "create", "write", &plan.creates, false),
        ("update", "update", "write", &updates, false),
        ("read", "read", "read", &plan.read_targets, false),
        // A conditional rule may hide a new draft from the key.
        (
            "readDrafts",
            "read drafts",
            "read:drafts",
            &plan.finds_drafts,
            true,
        ),
    ];
    // Publishing judges the draft: a key that can't read it can't tell an editor's edit
    // from its own, or read the schedule.
    if publish {
        needs.push(("publish", "publish", "publish", &plan.touched_drafts, false));
        needs.push((
            "readDrafts",
            "read drafts",
            "read:drafts",
            &plan.touched_drafts,
            false,
        ));
    }
    let mut missing: BTreeMap<&str, (Vec<&str>, Vec<&str>)> = BTreeMap::new();
    for (right, said, scope, cs, whole) in needs {
        let has = |c: &str| match whole {
            true => (site.collections.get(c)).is_some_and(|r| r.access[right] == true),
            false => has(c, right),
        };
        for c in cs.iter().filter(|c| !has(c)) {
            let (rights, scopes) = missing.entry(c).or_default();
            if !rights.contains(&said) {
                rights.push(said);
            }
            if !scopes.contains(&scope) {
                scopes.push(scope);
            }
        }
    }
    // `/api/access` says only that a right is missing, not whether the key's scopes or the
    // owner's role or a rule refused it. Only `write` gives create, update and delete, so a
    // key with one of those has the scope: then it's the role or a rule. Otherwise the
    // advice is the scope.
    let scoped = |c: &str| {
        let r = site.collections.get(c).or_else(|| site.globals.get(c));
        r.is_some_and(|r| {
            ["create", "update", "delete"]
                .iter()
                .any(|k| r.access[*k] == true || r.access[*k] == "conditional")
        })
    };
    let mut lines = missing.into_iter().map(|(c, (rights, scopes))| {
        let rights = match rights.split_last() {
            Some((last, [])) => last.to_string(),
            Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
            None => String::new(),
        };
        if scopes == ["write"] && scoped(c) {
            return format!(
                "{c}: this key can't {rights}: its role or the collection's access rules don't let it"
            );
        }
        let some = |c: &str| {
            scopes
                .iter()
                .map(|s| format!("{c}:{s}"))
                .collect::<Vec<_>>()
        };
        format!(
            "{c}: this key can't {rights}; give it {} (or {})",
            some(c).join(" and "),
            some("*").join(" and ")
        )
    });
    let Some(mut last) = lines.next() else {
        return Ok(());
    };
    for line in lines {
        eprintln!("{}", shown(&std::mem::replace(&mut last, line)));
    }
    Err(Fatal(last))
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;
    use tachyon_core::CollectionSchema;

    use super::*;

    fn site(access: &[(&str, bool, Value)]) -> Site {
        let collections = access.iter().map(|(slug, drafts, access)| {
            let mut schema = json!({"slug": slug, "fields": [{"name": "title", "type": "text"}]});
            if *drafts {
                schema["versions"] = json!({"drafts": true});
            }
            let r = Remote {
                schema: CollectionSchema::deserialize(&schema).unwrap(),
                drafts: *drafts,
                access: access.clone(),
            };
            (slug.to_string(), r)
        });
        Site {
            collections: collections.collect(),
            globals: BTreeMap::new(),
            allow_id_on_create: false,
        }
    }

    fn set(cs: &[&str]) -> BTreeSet<String> {
        cs.iter().map(|c| c.to_string()).collect()
    }

    #[test]
    fn conditional_rights_pass_and_missing_ones_stop() {
        let site = site(&[
            (
                "posts",
                true,
                json!({"read": true, "create": "conditional", "update": true, "publish": "conditional",
                       "readDrafts": "conditional"}),
            ),
            (
                "notes",
                true,
                json!({"read": true, "create": false, "update": true, "publish": false,
                       "readDrafts": true}),
            ),
        ]);
        let plan = |creates: &[&str], reads: &[&str]| Plan {
            creates: set(creates),
            updates: set(&["notes", "posts"]),
            touched_drafts: set(&["notes", "posts"]),
            read_targets: set(reads),
            restores: set(&[]),
            finds_drafts: set(&[]),
        };
        assert!(preflight(&site, &plan(&["posts"], &["posts"]), false).is_ok());
        // Without `--publish`, publish rights aren't asked for.
        let Err(Fatal(why)) = preflight(&site, &plan(&["posts"], &["posts"]), true) else {
            panic!("a key that can't publish notes passed");
        };
        assert_eq!(
            why,
            "notes: this key can't publish; give it notes:publish (or *:publish)"
        );
        // A collection the key can't see at all can't be read.
        let Err(Fatal(why)) = preflight(&site, &plan(&["notes"], &["authors"]), false) else {
            panic!("an unreadable link target passed");
        };
        // `authors` was printed; `notes` is the last line. It may update, so it has
        // `notes:write`: what refuses the create is its role or a rule.
        assert_eq!(
            why,
            "notes: this key can't create: its role or the collection's access rules don't let it"
        );
    }
}
