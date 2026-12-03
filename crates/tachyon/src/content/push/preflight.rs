//! The preflight: before any write, the key must hold every right the run needs (spec D13).

use super::*;

/// The collections (and globals, by slug) a run needs each right in.
#[derive(Default)]
pub struct Plan {
    pub creates: BTreeSet<String>,
    pub updates: BTreeSet<String>,
    /// Those of `creates` and `updates` with drafts: what `--publish` would publish in.
    pub touched_drafts: BTreeSet<String>,
    /// What links by slug, in relationships and rich text, point into.
    pub read_targets: BTreeSet<String>,
}

impl Plan {
    /// The plan of `inputs` as matched; a file that already failed needs nothing.
    pub fn of(site: &Site, inputs: &[Input], matched: &[Matched]) -> Plan {
        let mut plan = Plan::default();
        for (i, m) in inputs.iter().zip(matched) {
            let (c, r) = match i.collection.as_str() {
                "globals" => {
                    let slug = i.slug.as_deref().unwrap_or_default();
                    (slug, site.globals.get(slug))
                }
                c => (c, site.collections.get(c)),
            };
            match m {
                Matched::Create { .. } => plan.creates.insert(c.to_owned()),
                Matched::Existing { .. } => plan.updates.insert(c.to_owned()),
                Matched::Failed(_) => continue,
            };
            if r.is_some_and(|r| r.schema.drafts()) {
                plan.touched_drafts.insert(c.to_owned());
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
    let mut needs: Vec<(&str, &str, &BTreeSet<String>)> = vec![
        ("create", "write", &plan.creates),
        ("update", "write", &plan.updates),
        ("read", "read", &plan.read_targets),
    ];
    if publish {
        needs.push(("publish", "publish", &plan.touched_drafts));
    }
    let mut missing: BTreeMap<&str, (Vec<&str>, Vec<&str>)> = BTreeMap::new();
    for (right, scope, cs) in needs {
        for c in cs.iter().filter(|c| !has(c, right)) {
            let (rights, scopes) = missing.entry(c).or_default();
            rights.push(right);
            if !scopes.contains(&scope) {
                scopes.push(scope);
            }
        }
    }
    // `/api/access` says only that a right is missing, not whether the key's scopes or the
    // owner's role or a rule refused it, so the advice is always the scope.
    let mut lines = missing.into_iter().map(|(c, (rights, scopes))| {
        let rights = match rights.split_last() {
            Some((last, [])) => last.to_string(),
            Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
            None => String::new(),
        };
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
                json!({"read": true, "create": "conditional", "update": true, "publish": "conditional"}),
            ),
            (
                "notes",
                true,
                json!({"read": true, "create": false, "update": true, "publish": false}),
            ),
        ]);
        let plan = |creates: &[&str], reads: &[&str]| Plan {
            creates: set(creates),
            updates: set(&["notes", "posts"]),
            touched_drafts: set(&["notes", "posts"]),
            read_targets: set(reads),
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
        // `authors` was printed; `notes` is the last line.
        assert_eq!(
            why,
            "notes: this key can't create; give it notes:write (or *:write)"
        );
    }
}
