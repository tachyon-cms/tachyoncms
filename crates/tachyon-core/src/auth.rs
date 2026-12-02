//! The rules of signing in and of who may do what, with no I/O.

/// Long enough to resist guessing, short enough that hashing can't be used to burn CPU,
/// and not the first two things an attacker tries: one key held down, or the account's
/// own `email`.
pub fn check_password(p: &str, email: &str) -> Result<(), &'static str> {
    match p.chars().count() {
        0..=11 => Err("a password needs at least 12 characters"),
        257.. => Err("a password can be at most 256 characters"),
        _ if p.chars().all(|c| p.starts_with(c)) => {
            Err("a password can't be one character repeated")
        }
        _ if p.to_lowercase() == email.trim().to_lowercase() => {
            Err("a password can't be the account's email")
        }
        _ => Ok(()),
    }
}

/// What a role may do with content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Content {
    /// Create, change and delete any document, and change globals.
    All,
    /// Create documents, and change or delete only their own.
    Own,
    /// Read only.
    Read,
}

/// A role's default access, used until a collection has its own rules.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Abilities {
    pub content: Content,
    /// Change collection schemas.
    pub schemas: bool,
    /// Manage users, roles and other people's sessions.
    pub users: bool,
}

impl Abilities {
    /// Whether these include everything `other` lets a role do.
    pub fn covers(&self, other: &Abilities) -> bool {
        let rank = |c: Content| match c {
            Content::Read => 0,
            Content::Own => 1,
            Content::All => 2,
        };
        rank(self.content) >= rank(other.content)
            && (self.schemas || !other.schemas)
            && (self.users || !other.users)
    }
}

/// The roles every install has: `(slug, name, abilities)`.
pub fn builtin_roles() -> [(&'static str, &'static str, Abilities); 4] {
    let role = |content, admin| Abilities {
        content,
        schemas: admin,
        users: admin,
    };
    [
        ("admin", "Admin", role(Content::All, true)),
        ("editor", "Editor", role(Content::All, false)),
        ("author", "Author", role(Content::Own, false)),
        ("viewer", "Viewer", role(Content::Read, false)),
    ]
}

/// What an API key may do, on top of what its owner may.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// `posts:read`, or `*:read` for every collection.
    Read(String),
    /// `posts:read:drafts`: reading, drafts too, and nothing more; for a site's server
    /// showing previews.
    ReadDrafts(String),
    /// `posts:write`: create, change and delete, which includes reading, drafts and
    /// versions too. Not publishing.
    Write(String),
    /// `posts:publish`: publish and unpublish, and nothing else.
    Publish(String),
    /// `posts:share`: read drafts and manage share links, and nothing more.
    Share(String),
    /// Schemas, users and roles.
    Admin,
}

/// Reads scopes like `posts:read`, `*:write` and `admin`. A key needs at least one.
pub fn parse_scopes(scopes: &[String]) -> Result<Vec<Scope>, String> {
    if scopes.is_empty() {
        return Err("a key needs at least one scope, like posts:read".into());
    }
    scopes
        .iter()
        .map(|s| {
            let bad = || format!("`{s}` isn't a scope; use collection:read, collection:read:drafts, collection:write, collection:publish, collection:share (or * for every collection) or admin");
            if s == "admin" {
                return Ok(Scope::Admin);
            }
            let (collection, verb) = s.split_once(':').ok_or_else(bad)?;
            // Reserved paths like `admin` aren't collections a key could be scoped to.
            let valid = collection == "*"
                || (!collection.is_empty()
                    && !crate::schema::RESERVED_SLUGS.contains(&collection)
                    && collection.starts_with(|c: char| c.is_ascii_lowercase())
                    && collection.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'));
            match (valid, verb) {
                (true, "read") => Ok(Scope::Read(collection.to_owned())),
                (true, "read:drafts") => Ok(Scope::ReadDrafts(collection.to_owned())),
                (true, "write") => Ok(Scope::Write(collection.to_owned())),
                (true, "publish") => Ok(Scope::Publish(collection.to_owned())),
                (true, "share") => Ok(Scope::Share(collection.to_owned())),
                _ => Err(bad()),
            }
        })
        .collect()
}

/// Something a request wants to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Read,
    Create,
    Update,
    Delete,
    UpdateGlobal,
    Schemas,
    Users,
    /// Read the working copy of a collection with drafts.
    ReadDrafts,
    /// Read past versions.
    ReadVersions,
    /// Publish, unpublish and schedule.
    Publish,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    /// Allowed on documents the caller created.
    OwnOnly,
    Deny,
}

/// Anyone may read; nobody signed out may do anything else.
pub fn decide_anonymous(action: Action) -> Decision {
    if action == Action::Read {
        Decision::Allow
    } else {
        Decision::Deny
    }
}

/// What a signed-in user, or an API key acting for one (`scopes`), may do on `collection`.
/// A key's scopes only ever narrow its owner's role.
pub fn decide(
    abilities: &Abilities,
    scopes: Option<&[Scope]>,
    action: Action,
    collection: &str,
) -> Decision {
    use Action::*;
    let by_role = match (action, abilities.content) {
        (Read, _) => Decision::Allow,
        (Schemas, _) => yes(abilities.schemas),
        (Users, _) => yes(abilities.users),
        (_, Content::Read) => Decision::Deny,
        (Create, _) => Decision::Allow,
        (UpdateGlobal, Content::All) => Decision::Allow,
        (UpdateGlobal, _) => Decision::Deny,
        (ReadDrafts | ReadVersions, Content::All) => Decision::Allow,
        (ReadDrafts | ReadVersions, Content::Own) => Decision::OwnOnly,
        (Publish, Content::All) => Decision::Allow,
        (Publish, Content::Own) => Decision::Deny,
        (Update | Delete, Content::All) => Decision::Allow,
        (Update | Delete, Content::Own) => Decision::OwnOnly,
    };
    match scopes {
        Some(scopes) if !scopes_allow(scopes, action, collection) => Decision::Deny,
        _ => by_role,
    }
}

/// Whether a key with `scopes` may do `action` on `collection` at all, whatever its owner's
/// role or the collection's rules say.
pub fn scopes_allow(scopes: &[Scope], action: Action, collection: &str) -> bool {
    scopes.iter().any(|s| scope_allows(s, action, collection))
}

fn yes(allowed: bool) -> Decision {
    if allowed {
        Decision::Allow
    } else {
        Decision::Deny
    }
}

fn scope_allows(scope: &Scope, action: Action, collection: &str) -> bool {
    let covers = |c: &str| c == "*" || c == collection;
    match (scope, action) {
        (Scope::Admin, _) => true,
        (_, Action::Schemas | Action::Users) => false,
        (Scope::Read(c), Action::Read) => covers(c),
        (Scope::Read(_), _) => false,
        (Scope::ReadDrafts(c), Action::Read | Action::ReadDrafts) => covers(c),
        (Scope::ReadDrafts(_), _) => false,
        (Scope::Write(_), Action::Publish) => false,
        (Scope::Write(c), _) => covers(c),
        (Scope::Publish(c), Action::Publish) => covers(c),
        (Scope::Publish(_), _) => false,
        (Scope::Share(c), Action::Read | Action::ReadDrafts) => covers(c),
        (Scope::Share(_), _) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn passwords_need_12_to_256_characters() {
        let check = |p: &str| check_password(p, "ada@example.com");
        assert!(check("short").is_err());
        assert!(check(&"é".repeat(11)).is_err(), "characters, not bytes");
        assert!(check(&"éa".repeat(6)).is_ok());
        assert!(check(&"ab".repeat(128)).is_ok());
        assert_eq!(
            check(&"a".repeat(257)),
            Err("a password can be at most 256 characters")
        );
        assert_eq!(
            check("eleven-char"),
            Err("a password needs at least 12 characters")
        );
    }

    #[test]
    fn passwords_cant_be_one_character_or_the_email() {
        let check = |p: &str| check_password(p, "Ada.Lovelace@example.com");
        let repeated = Err("a password can't be one character repeated");
        assert_eq!(check(&"a".repeat(12)), repeated);
        assert_eq!(check(&"é".repeat(40)), repeated);
        assert!(check(&format!("{}b", "a".repeat(11))).is_ok());
        let email = Err("a password can't be the account's email");
        assert_eq!(check("ada.lovelace@example.com"), email);
        assert_eq!(check("ADA.LOVELACE@EXAMPLE.COM"), email);
        assert!(check("ada.lovelace@example.co").is_ok());
    }

    #[test]
    fn builtin_roles_match_the_spec_table() {
        let roles = builtin_roles();
        let find = |slug: &str| roles.iter().find(|(s, _, _)| *s == slug).unwrap().2.clone();
        assert_eq!(
            find("admin"),
            Abilities {
                content: Content::All,
                schemas: true,
                users: true
            }
        );
        assert_eq!(
            find("editor"),
            Abilities {
                content: Content::All,
                schemas: false,
                users: false
            }
        );
        assert_eq!(
            find("author"),
            Abilities {
                content: Content::Own,
                schemas: false,
                users: false
            }
        );
        assert_eq!(
            find("viewer"),
            Abilities {
                content: Content::Read,
                schemas: false,
                users: false
            }
        );
    }

    #[test]
    fn scopes_parse_and_match() {
        let scopes = parse_scopes(&owned(&["posts:read", "*:write", "admin"])).unwrap();
        assert_eq!(
            scopes,
            vec![
                Scope::Read("posts".into()),
                Scope::Write("*".into()),
                Scope::Admin
            ]
        );
        for bad in [
            "posts",
            "posts:delete",
            "Posts:read",
            ":read",
            "admin:read",
            "access:read",
            "access:write",
        ] {
            assert!(parse_scopes(&owned(&[bad])).is_err(), "{bad}");
        }
        assert!(parse_scopes(&[]).is_err(), "a key needs at least one scope");
    }

    #[test]
    fn decide_follows_the_role_table() {
        use Action::*;
        let roles = builtin_roles();
        let role = |slug: &str| roles.iter().find(|(s, _, _)| *s == slug).unwrap().2.clone();
        let table = [
            (
                "viewer",
                [
                    Decision::Allow,
                    Decision::Deny,
                    Decision::Deny,
                    Decision::Deny,
                    Decision::Deny,
                    Decision::Deny,
                    Decision::Deny,
                ],
            ),
            (
                "author",
                [
                    Decision::Allow,
                    Decision::Allow,
                    Decision::OwnOnly,
                    Decision::OwnOnly,
                    Decision::Deny,
                    Decision::Deny,
                    Decision::Deny,
                ],
            ),
            (
                "editor",
                [
                    Decision::Allow,
                    Decision::Allow,
                    Decision::Allow,
                    Decision::Allow,
                    Decision::Allow,
                    Decision::Deny,
                    Decision::Deny,
                ],
            ),
            ("admin", [Decision::Allow; 7]),
        ];
        let actions = [Read, Create, Update, Delete, UpdateGlobal, Schemas, Users];
        for (slug, expected) in table {
            for (action, want) in actions.iter().zip(expected) {
                assert_eq!(
                    decide(&role(slug), None, *action, "posts"),
                    want,
                    "{slug} {action:?}"
                );
            }
        }
        assert_eq!(decide_anonymous(Read), Decision::Allow);
        for action in [Create, Update, Delete, UpdateGlobal, Schemas, Users] {
            assert_eq!(decide_anonymous(action), Decision::Deny, "{action:?}");
        }
    }

    #[test]
    fn scopes_only_narrow_a_role() {
        use Action::*;
        let roles = builtin_roles();
        let admin = roles
            .iter()
            .find(|(s, _, _)| *s == "admin")
            .unwrap()
            .2
            .clone();
        let viewer = roles
            .iter()
            .find(|(s, _, _)| *s == "viewer")
            .unwrap()
            .2
            .clone();
        let read_posts = parse_scopes(&owned(&["posts:read"])).unwrap();
        assert_eq!(
            decide(&admin, Some(&read_posts), Read, "posts"),
            Decision::Allow
        );
        assert_eq!(
            decide(&admin, Some(&read_posts), Read, "pages"),
            Decision::Deny
        );
        assert_eq!(
            decide(&admin, Some(&read_posts), Update, "posts"),
            Decision::Deny
        );
        assert_eq!(
            decide(&admin, Some(&read_posts), Schemas, "posts"),
            Decision::Deny
        );
        let write_all = parse_scopes(&owned(&["*:write"])).unwrap();
        assert_eq!(
            decide(&admin, Some(&write_all), Update, "pages"),
            Decision::Allow
        );
        assert_eq!(
            decide(&admin, Some(&write_all), Read, "pages"),
            Decision::Allow,
            "write implies read"
        );
        assert_eq!(
            decide(&viewer, Some(&write_all), Update, "pages"),
            Decision::Deny,
            "a key never exceeds its owner"
        );
        let admin_scope = parse_scopes(&owned(&["admin"])).unwrap();
        assert_eq!(
            decide(&admin, Some(&admin_scope), Schemas, "posts"),
            Decision::Allow
        );
        assert_eq!(
            decide(&admin, Some(&admin_scope), Users, "posts"),
            Decision::Allow
        );
    }

    #[test]
    fn role_defaults_for_new_rights() {
        use Action::*;
        use Decision::*;
        let roles = builtin_roles();
        let role = |slug: &str| roles.iter().find(|(s, _, _)| *s == slug).unwrap().2.clone();
        let table = [
            ("admin", [Allow, Allow, Allow]),
            ("editor", [Allow, Allow, Allow]),
            ("author", [OwnOnly, OwnOnly, Deny]),
            ("viewer", [Deny, Deny, Deny]),
        ];
        let actions = [ReadDrafts, ReadVersions, Publish];
        for (slug, expected) in table {
            for (action, want) in actions.iter().zip(expected) {
                assert_eq!(
                    decide(&role(slug), None, *action, "posts"),
                    want,
                    "{slug} {action:?}"
                );
            }
        }
        for action in actions {
            assert_eq!(decide_anonymous(action), Deny, "{action:?}");
        }
    }

    #[test]
    fn write_scope_cannot_publish() {
        use Action::*;
        let roles = builtin_roles();
        let admin = roles
            .iter()
            .find(|(s, _, _)| *s == "admin")
            .unwrap()
            .2
            .clone();
        let scopes = |v: &[&str]| parse_scopes(&owned(v)).unwrap();
        assert_eq!(
            scopes(&["posts:publish", "*:publish"]),
            vec![Scope::Publish("posts".into()), Scope::Publish("*".into())]
        );
        assert!(parse_scopes(&owned(&["admin:publish"])).is_err());
        let write = scopes(&["posts:write"]);
        assert_eq!(
            decide(&admin, Some(&write), Publish, "posts"),
            Decision::Deny
        );
        for action in [ReadDrafts, ReadVersions, Update] {
            assert_eq!(
                decide(&admin, Some(&write), action, "posts"),
                Decision::Allow,
                "{action:?}"
            );
        }
        let publish = scopes(&["posts:publish"]);
        assert_eq!(
            decide(&admin, Some(&publish), Publish, "posts"),
            Decision::Allow
        );
        assert_eq!(
            decide(&admin, Some(&publish), Publish, "pages"),
            Decision::Deny
        );
        for action in [Update, Read, ReadDrafts] {
            assert_eq!(
                decide(&admin, Some(&publish), action, "posts"),
                Decision::Deny,
                "{action:?}"
            );
        }
        let read = scopes(&["posts:read"]);
        for action in [ReadDrafts, ReadVersions, Publish] {
            assert_eq!(
                decide(&admin, Some(&read), action, "posts"),
                Decision::Deny,
                "{action:?}"
            );
        }
        let all = scopes(&["admin"]);
        for action in [Publish, Update] {
            assert_eq!(decide(&admin, Some(&all), action, "posts"), Decision::Allow);
        }
    }

    #[test]
    fn read_drafts_scope_reads_drafts_and_nothing_more() {
        use Action::*;
        let roles = builtin_roles();
        let role = |slug: &str| roles.iter().find(|(s, _, _)| *s == slug).unwrap().2.clone();
        let scopes = |v: &[&str]| parse_scopes(&owned(v)).unwrap();
        assert_eq!(
            scopes(&["posts:read:drafts", "*:read:drafts"]),
            vec![
                Scope::ReadDrafts("posts".into()),
                Scope::ReadDrafts("*".into())
            ]
        );
        for bad in ["posts:drafts", "posts:read:draft", "admin:read:drafts"] {
            assert!(parse_scopes(&owned(&[bad])).is_err(), "{bad}");
        }
        let key = scopes(&["posts:read:drafts"]);
        for action in [Read, ReadDrafts] {
            assert_eq!(
                decide(&role("admin"), Some(&key), action, "posts"),
                Decision::Allow,
                "{action:?}"
            );
            assert_eq!(
                decide(&role("admin"), Some(&key), action, "pages"),
                Decision::Deny,
                "{action:?}"
            );
        }
        for action in [
            ReadVersions,
            Create,
            Update,
            Delete,
            UpdateGlobal,
            Publish,
            Schemas,
            Users,
        ] {
            assert_eq!(
                decide(&role("admin"), Some(&key), action, "posts"),
                Decision::Deny,
                "{action:?}"
            );
        }
        // Never more than its owner: a Viewer's key reads no drafts.
        assert_eq!(
            decide(&role("viewer"), Some(&key), ReadDrafts, "posts"),
            Decision::Deny
        );
    }

    #[test]
    fn share_scope_reads_drafts_and_nothing_more() {
        use Action::*;
        let admin = builtin_roles()
            .into_iter()
            .find(|r| r.0 == "admin")
            .unwrap()
            .2;
        let scopes = |v: &[&str]| parse_scopes(&owned(v)).unwrap();
        assert_eq!(
            scopes(&["posts:share", "*:share"]),
            vec![Scope::Share("posts".into()), Scope::Share("*".into())]
        );
        for bad in [
            "posts:shares",
            "admin:share",
            "posts:share:drafts",
            "posts:read:share",
            "posts:share:read",
            "posts:write:share",
            "posts:Share",
            "share",
        ] {
            assert!(parse_scopes(&owned(&[bad])).is_err(), "{bad}");
        }
        let denied = [
            ReadVersions,
            Create,
            Update,
            Delete,
            UpdateGlobal,
            Publish,
            Schemas,
            Users,
        ];
        for (key, collection) in [
            (scopes(&["posts:share"]), "posts"),
            (scopes(&["*:share"]), "pages"),
        ] {
            for a in [Read, ReadDrafts] {
                assert_eq!(decide(&admin, Some(&key), a, collection), Decision::Allow);
            }
            for a in denied {
                assert_eq!(
                    decide(&admin, Some(&key), a, collection),
                    Decision::Deny,
                    "{a:?} on {collection}"
                );
            }
        }
        let key = scopes(&["posts:share"]);
        for a in [Read, ReadDrafts] {
            assert_eq!(decide(&admin, Some(&key), a, "pages"), Decision::Deny);
        }
    }
}
