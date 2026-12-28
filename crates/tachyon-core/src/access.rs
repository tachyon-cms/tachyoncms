//! Access rules: who may read and write documents and fields. Rules live in the schema,
//! are checked when it's saved, and compile per caller into allow, deny or a filter.

use std::borrow::Cow;
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::FieldError;
use crate::auth::Action;
use crate::query::{Filter, Lookup, check_target, parse_filter_with};
use crate::schema::{
    BLOCK_ROW_KEYS, BlockSource, CollectionKind, CollectionSchema, Field, FieldKind, SchemaError,
    data_fields,
};

/// One access rule, as stored in the schema.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Value", into = "Value")]
pub enum Rule {
    Bool(bool),
    /// The caller has one of these roles.
    Role(Vec<String>),
    /// The caller is (or isn't) signed in. A write rule (create, update, delete, publish)
    /// admits signed-out callers only when it names `{"signedIn": false}` somewhere
    /// (`admits_signed_out`), so `true` or a filter alone never opens writes to everyone.
    SignedIn(bool),
    And(Vec<Rule>),
    Or(Vec<Rule>),
    /// A `where` filter the document must match, as written (with shorthand and `$user`).
    Where(Map<String, Value>),
}

impl Rule {
    /// Whether the rule names `{"signedIn": false}`, alone or inside `and`/`or`: how a
    /// write rule opts in to signed-out callers, such as
    /// `{"or": [{"signedIn": true}, {"signedIn": false}]}` for a public form. Naming it is
    /// enough, even in a branch nobody can pass: `{"and": [{"signedIn": false}, false]}`
    /// opts in and still admits nobody.
    pub fn admits_signed_out(&self) -> bool {
        match self {
            Rule::SignedIn(false) => true,
            Rule::And(rules) | Rule::Or(rules) => rules.iter().any(Rule::admits_signed_out),
            _ => false,
        }
    }

    /// Whether the rule lets in someone with no role, signed in or signed out: judged by
    /// compiling it for each, so every combinator counts. Only roles and filters narrow it.
    pub fn admits_anyone(&self) -> bool {
        [true, false].into_iter().any(|signed_in| {
            let nobody = Caller {
                signed_in,
                admin: false,
                role: None,
                user: None,
            };
            compile(self, &nobody, &[], &|_| None) == Compiled::Allow
        })
    }
}

impl TryFrom<Value> for Rule {
    type Error = String;

    fn try_from(v: Value) -> Result<Self, String> {
        parse_rule(&v)
    }
}

impl From<Rule> for Value {
    fn from(rule: Rule) -> Value {
        let list = |rules: Vec<Rule>| rules.into_iter().map(Value::from).collect::<Vec<_>>();
        match rule {
            Rule::Bool(b) => b.into(),
            Rule::Role(mut roles) if roles.len() == 1 => json!({"role": roles.remove(0)}),
            Rule::Role(roles) => json!({"role": roles}),
            Rule::SignedIn(b) => json!({"signedIn": b}),
            Rule::And(rules) => json!({"and": list(rules)}),
            Rule::Or(rules) => json!({"or": list(rules)}),
            Rule::Where(w) => Value::Object(w),
        }
    }
}

/// `access` on a collection. A global takes no `create` or `delete`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CollectionAccess {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<Rule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub create: Option<Rule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<Rule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete: Option<Rule>,
    /// Read drafts. Needs `versions.drafts`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_drafts: Option<Rule>,
    /// Read past versions. Needs `versions`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_versions: Option<Rule>,
    /// Publish and unpublish. Needs `versions.drafts`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publish: Option<Rule>,
}

/// `access` on a field.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldAccess {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<Rule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub create: Option<Rule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<Rule>,
}

/// Reads a rule. An object with the single key `role` (a name or list of names),
/// `signedIn` (a boolean), `and` or `or` (a list of rules) is that rule; any other object
/// is a `where` filter, checked against the schema by `check_rules`. So a filter on a field
/// named `role` spells out its operator: `{"role": {"equals": "editor"}}`.
pub fn parse_rule(v: &Value) -> Result<Rule, String> {
    const SHAPES: &str = "a rule is true, false, {\"role\": …}, {\"signedIn\": …}, {\"and\": […]}, {\"or\": […]} or a where filter";
    let Value::Object(obj) = v else {
        return v.as_bool().map(Rule::Bool).ok_or_else(|| SHAPES.into());
    };
    let mut entries = obj.iter();
    let single = match (entries.next(), entries.next()) {
        (Some(entry), None) => entry,
        (None, _) => return Err(SHAPES.into()),
        _ => return Ok(Rule::Where(obj.clone())),
    };
    match single {
        (k, Value::String(role)) if k == "role" => Ok(Rule::Role(vec![role.clone()])),
        (k, Value::Array(roles)) if k == "role" => roles
            .iter()
            .map(|r| r.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .filter(|roles| !roles.is_empty())
            .map(Rule::Role)
            .ok_or_else(|| "role takes a role name or a list of them".into()),
        (k, Value::Bool(b)) if k == "signedIn" => Ok(Rule::SignedIn(*b)),
        (k, Value::Array(rules)) if k == "and" || k == "or" => {
            if rules.is_empty() {
                return Err(format!("{k} needs at least one rule"));
            }
            let rules = rules
                .iter()
                .enumerate()
                .map(|(i, r)| parse_rule(r).map_err(|e| format!("{k}.{i}: {e}")))
                .collect::<Result<_, _>>()?;
            Ok(if k == "and" {
                Rule::And(rules)
            } else {
                Rule::Or(rules)
            })
        }
        _ => Ok(Rule::Where(obj.clone())),
    }
}

/// Who's asking.
#[derive(Debug, Clone, Copy, Default)]
pub struct Caller<'a> {
    pub signed_in: bool,
    /// Admins pass every rule, so nobody can lock themselves out.
    pub admin: bool,
    pub role: Option<&'a str>,
    /// What `$user.<name>` reads: `id`, `role` and the profile fields.
    pub user: Option<&'a Map<String, Value>>,
}

/// A rule's answer for one caller.
#[derive(Debug, Clone, PartialEq)]
pub enum Compiled {
    Allow,
    Deny,
    /// Allowed for the documents that match.
    Filter(Filter),
}

impl Compiled {
    fn from_bool(allowed: bool) -> Self {
        if allowed { Self::Allow } else { Self::Deny }
    }
}

/// Refused if any part is; otherwise the parts' filters, all of which must match.
fn all(parts: impl IntoIterator<Item = Compiled>) -> Compiled {
    let mut filters = Vec::new();
    for part in parts {
        match part {
            Compiled::Deny => return Compiled::Deny,
            Compiled::Allow => {}
            Compiled::Filter(f) => filters.push(f),
        }
    }
    match filters.len() {
        0 => Compiled::Allow,
        1 => Compiled::Filter(filters.remove(0)),
        _ => Compiled::Filter(Filter::All(filters)),
    }
}

/// Allowed if any part is; otherwise the parts' filters, any of which may match.
fn any(parts: impl IntoIterator<Item = Compiled>) -> Compiled {
    let mut filters = Vec::new();
    for part in parts {
        match part {
            Compiled::Allow => return Compiled::Allow,
            Compiled::Deny => {}
            Compiled::Filter(f) => filters.push(f),
        }
    }
    match filters.len() {
        0 => Compiled::Deny,
        1 => Compiled::Filter(filters.remove(0)),
        _ => Compiled::Filter(Filter::Any(filters)),
    }
}

/// What `rule` means for `caller` in a collection with `fields`. Admins pass every rule.
/// A filter condition whose `$user` value is missing (always so when signed out), or
/// doesn't fit its field, matches nothing; the second is logged, since it's a mistake in
/// the rule rather than in the request.
pub fn compile(rule: &Rule, caller: &Caller, fields: &[Field], lookup: Lookup) -> Compiled {
    if caller.admin {
        return Compiled::Allow;
    }
    match rule {
        Rule::Bool(b) => Compiled::from_bool(*b),
        Rule::Role(roles) => {
            Compiled::from_bool(caller.role.is_some_and(|r| roles.iter().any(|x| x == r)))
        }
        Rule::SignedIn(b) => Compiled::from_bool(caller.signed_in == *b),
        Rule::And(rules) => all(rules.iter().map(|r| compile(r, caller, fields, lookup))),
        Rule::Or(rules) => any(rules.iter().map(|r| compile(r, caller, fields, lookup))),
        Rule::Where(group) => compile_group(group, caller, fields, lookup),
    }
}

/// A `where` condition: field, operator and value.
type Condition<'a> = (&'a str, &'a str, &'a Value);

/// The conditions in a `where` group, as `(field, operator, value)` with shorthand values
/// read as `equals`, and its nested `and`/`or` groups.
fn split(group: &Map<String, Value>) -> (Vec<Condition<'_>>, Vec<(&str, &Value)>) {
    let mut conds = Vec::new();
    let mut groups = Vec::new();
    for (key, value) in group {
        match (key.as_str(), value) {
            ("and" | "or", _) => groups.push((key.as_str(), value)),
            // An empty operator object falls through to `equals {}`, which matches nothing.
            (_, Value::Object(ops)) if !ops.is_empty() => {
                conds.extend(ops.iter().map(|(op, v)| (key.as_str(), op.as_str(), v)))
            }
            _ => conds.push((key.as_str(), "equals", value)),
        }
    }
    (conds, groups)
}

/// The members of a nested `and`/`or`, which `where` takes as a list or an object.
fn members(v: &Value) -> Option<Vec<&Map<String, Value>>> {
    let items: Vec<&Value> = match v {
        Value::Array(items) => items.iter().collect(),
        Value::Object(m) => m.values().collect(),
        _ => return None,
    };
    items
        .into_iter()
        .map(|m| m.as_object().filter(|m| !m.is_empty()))
        .collect::<Option<Vec<_>>>()
        .filter(|ms| !ms.is_empty())
}

/// Compiled one condition at a time, so a `$user` value that can't be used rules out only
/// its own condition.
// NOTE: the parser's MAX_CONDITIONS and MAX_DEPTH apply per condition here, not to the
// whole rule. Rules are written by admins and serde bounds JSON depth; count conditions
// across the rule in `check_rules` if rules ever come from less trusted hands.
fn compile_group(
    group: &Map<String, Value>,
    caller: &Caller,
    fields: &[Field],
    lookup: Lookup,
) -> Compiled {
    let (conds, groups) = split(group);
    let conds = conds.into_iter().map(|(name, op, value)| {
        let Some(value) = substitute(op, value, caller.user) else {
            return Compiled::Deny;
        };
        let one = json!({ name: { op: value } });
        match parse_filter_with(fields, &one, lookup) {
            // Refused when rules are checked; a schema written straight to the database
            // still never lets the state decide what a reader sees.
            Ok(f) if crate::query::uses_status(&f) => {
                tracing::warn!("an access rule names `_status`, so its condition matches nothing");
                Compiled::Deny
            }
            Ok(f) => Compiled::Filter(f.unguarded()),
            Err(e) => {
                tracing::warn!("an access rule's condition matches nothing for this caller: {e}");
                Compiled::Deny
            }
        }
    });
    let groups = groups.into_iter().map(|(key, v)| {
        let Some(members) = members(v) else {
            return Compiled::Deny;
        };
        let parts = members
            .into_iter()
            .map(|m| compile_group(m, caller, fields, lookup));
        if key == "and" { all(parts) } else { any(parts) }
    });
    all(conds.chain(groups))
}

/// Operators that would read a `$user` value as something other than one value to
/// compare: `near` as a point and distances, `exists` as a flag.
const NO_USER_VALUES: [&str; 2] = ["exists", "near"];

/// The caller's value for `s` when it's a `$user.<name>` reference: `Some(None)` when the
/// caller has none. Empty text and empty lists count as none, so `like` can't match all.
fn user_value<'a>(s: &str, user: Option<&'a Map<String, Value>>) -> Option<Option<&'a Value>> {
    let name = s.strip_prefix("$user.")?;
    Some(user.and_then(|u| u.get(name)).filter(|v| match v {
        Value::Null => false,
        Value::String(s) => !s.is_empty(),
        Value::Array(items) => !items.is_empty(),
        _ => true,
    }))
}

/// `value` with each `$user.<name>` replaced by the caller's, or `None` when the caller
/// has no such value. A `$user` value is always one value, or a list's members: `in`
/// gets a list, so text with commas in it is never split into several values.
fn substitute(op: &str, value: &Value, user: Option<&Map<String, Value>>) -> Option<Value> {
    let refs = user_refs(value);
    if refs.is_empty() {
        return Some(value.clone());
    }
    if NO_USER_VALUES.contains(&op) {
        return None;
    }
    let items = match value {
        Value::Array(items) => items.as_slice(),
        _ if matches!(op, "in" | "not_in") => std::slice::from_ref(value),
        // One `$user` value, used as it is.
        Value::String(s) => return user_value(s, user).flatten().cloned(),
        _ => return Some(value.clone()),
    };
    let mut out = Vec::new();
    for item in items {
        match item.as_str().and_then(|s| user_value(s, user)) {
            None => out.push(item.clone()),
            Some(found) => match found? {
                Value::Array(members) => out.extend(members.iter().cloned()),
                v => out.push(v.clone()),
            },
        }
    }
    Some(Value::Array(out))
}

/// The `$user.<name>` references in a condition's value.
fn user_refs(value: &Value) -> Vec<&str> {
    match value {
        Value::String(s) => s.strip_prefix("$user.").into_iter().collect(),
        Value::Array(items) => items.iter().flat_map(user_refs).collect(),
        _ => Vec::new(),
    }
}

/// Checks a schema's rules before it's stored: their syntax (already parsed), that roles
/// exist, that `$user.<name>` names `id`, `role` or one of `user_fields`, that filter fields
/// and operators exist, and that create and field rules are static.
pub fn check_rules(
    schema: &CollectionSchema,
    user_fields: &[Field],
    roles: &[&str],
    lookup: Lookup,
) -> Result<(), SchemaError> {
    let user_fields = data_fields(user_fields);
    let checker = Checker {
        fields: &schema.fields,
        user_fields: &user_fields,
        roles,
        lookup,
    };
    if let Some(a) = &schema.access {
        for (action, rule) in [
            ("read", &a.read),
            ("create", &a.create),
            ("update", &a.update),
            ("delete", &a.delete),
            ("readDrafts", &a.read_drafts),
            ("readVersions", &a.read_versions),
            ("publish", &a.publish),
        ] {
            let Some(rule) = rule else { continue };
            let fail = |m: String| SchemaError::InvalidOption(format!("access.{action}: {m}"));
            if schema.kind == CollectionKind::Global && matches!(action, "create" | "delete") {
                return Err(fail("a global is one document that always exists, so it takes no create or delete rule".into()));
            }
            if matches!(action, "readDrafts" | "publish") && !schema.drafts() {
                return Err(fail("needs drafts on, in versions.drafts".into()));
            }
            if action == "readVersions" && !schema.versioned() {
                return Err(fail("needs versions on".into()));
            }
            let fixed = (action == "create").then_some(
                "can use only roles, signedIn, true and false, since there's no document to compare yet",
            );
            checker.rule(rule, fixed).map_err(fail)?;
        }
    }
    checker.fields(&schema.fields, "", "fields")
}

/// Every rule in the schema, on it or on a field at any depth.
pub fn all_rules(schema: &CollectionSchema) -> Vec<Rule> {
    // Saving refuses rules on layout fields, so the data fields hold every field rule.
    fn from_fields(fields: &[Field], out: &mut Vec<Rule>) {
        for f in fields {
            if let Some(a) = &f.access {
                out.extend(
                    [&a.read, &a.create, &a.update]
                        .into_iter()
                        .flatten()
                        .cloned(),
                );
            }
            for inner in inside(f) {
                from_fields(inner, out);
            }
        }
    }
    let mut out = Vec::new();
    if let Some(a) = &schema.access {
        out.extend(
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
            .cloned(),
        );
    }
    from_fields(&data_fields(&schema.fields), &mut out);
    out
}

/// Every role the schema's rules name, on it or on a field at any depth.
pub fn named_roles(schema: &CollectionSchema) -> BTreeSet<String> {
    fn from_rule(rule: &Rule, out: &mut BTreeSet<String>) {
        match rule {
            Rule::Role(roles) => out.extend(roles.iter().cloned()),
            Rule::And(rules) | Rule::Or(rules) => rules.iter().for_each(|r| from_rule(r, out)),
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    all_rules(schema)
        .iter()
        .for_each(|r| from_rule(r, &mut out));
    out
}

/// The profile fields `rule` compares with as `$user.<name>`: anything but `id` and
/// `role`, which come with the caller.
pub fn profile_names(rule: &Rule) -> Vec<&str> {
    fn value<'v>(v: &'v Value, out: &mut Vec<&'v str>) {
        match v {
            Value::String(s) => out.extend(
                s.strip_prefix("$user.")
                    .filter(|name| *name != "id" && *name != "role"),
            ),
            Value::Array(items) => items.iter().for_each(|v| value(v, out)),
            Value::Object(m) => m.values().for_each(|v| value(v, out)),
            _ => {}
        }
    }
    fn walk<'r>(rule: &'r Rule, out: &mut Vec<&'r str>) {
        match rule {
            Rule::And(rules) | Rule::Or(rules) => rules.iter().for_each(|r| walk(r, out)),
            Rule::Where(w) => w.values().for_each(|v| value(v, out)),
            Rule::Bool(_) | Rule::Role(_) | Rule::SignedIn(_) => {}
        }
    }
    let mut out = Vec::new();
    walk(rule, &mut out);
    out
}

/// Whether `rule` compares with a profile field (`profile_names`).
pub fn reads_profile(rule: &Rule) -> bool {
    !profile_names(rule).is_empty()
}

/// Whether each of the schema's rules lets `mine` through at least as far as `theirs`:
/// allowed wherever they're allowed, and where they get a filter, allowed or given the
/// very same one. A rule reading the profile counts only when it lets `mine` in outright,
/// since whoever holds the other role may hold other values. What can't be shown to be
/// as far counts as not.
pub fn lets_through_as_far(
    schema: &CollectionSchema,
    mine: &Caller,
    theirs: &Caller,
    lookup: Lookup,
) -> bool {
    let fields = schema.data();
    all_rules(schema).iter().all(|rule| {
        let my_answer = compile(rule, mine, fields, lookup);
        if reads_profile(rule) {
            return my_answer == Compiled::Allow;
        }
        match (compile(rule, theirs, fields, lookup), my_answer) {
            (Compiled::Deny, _) | (_, Compiled::Allow) => true,
            (Compiled::Filter(a), Compiled::Filter(b)) => a == b,
            _ => false,
        }
    })
}

struct Checker<'a> {
    fields: &'a [Field],
    user_fields: &'a [Field],
    roles: &'a [&'a str],
    lookup: Lookup<'a>,
}

impl Checker<'_> {
    /// `fixed` is the complaint when the rule must be static but holds a filter.
    fn rule(&self, rule: &Rule, fixed: Option<&str>) -> Result<(), String> {
        match rule {
            Rule::Bool(_) | Rule::SignedIn(_) => Ok(()),
            Rule::Role(roles) => match roles.iter().find(|r| !self.roles.contains(&r.as_str())) {
                Some(r) => Err(format!("there's no role `{r}`")),
                None => Ok(()),
            },
            Rule::And(rules) | Rule::Or(rules) => {
                rules.iter().try_for_each(|r| self.rule(r, fixed))
            }
            Rule::Where(group) => match fixed {
                Some(complaint) => Err(complaint.into()),
                None => self.group(group),
            },
        }
    }

    fn group(&self, group: &Map<String, Value>) -> Result<(), String> {
        let (conds, groups) = split(group);
        for (key, v) in groups {
            members(v)
                .ok_or_else(|| format!("{key} takes a list of conditions"))?
                .into_iter()
                .try_for_each(|m| self.group(m))?;
        }
        for (name, value) in group {
            if value.as_object().is_some_and(Map::is_empty) {
                return Err(format!("`{name}` needs an operator like equals"));
            }
        }
        for (name, op, value) in conds {
            let refs = user_refs(value);
            if let Some(bad) = refs.iter().find(|r| {
                !matches!(**r, "id" | "role") && !self.user_fields.iter().any(|f| f.name == **r)
            }) {
                return Err(format!("`$user.{bad}` isn't id, role or a users field"));
            }
            // `substitute` hands a list to `in` and `not_in` only; anything else gets one value.
            for f in refs
                .iter()
                .filter_map(|r| self.user_fields.iter().find(|f| f.name == *r))
            {
                if f.virtual_path.is_some() || matches!(f.kind, FieldKind::Join { .. }) {
                    return Err(format!(
                        "`$user.{}` is filled on read, and profiles are loaded as stored, so a rule can't compare with it",
                        f.name
                    ));
                }
                let list = matches!(
                    &f.kind,
                    FieldKind::Text { has_many: true, .. }
                        | FieldKind::Number { has_many: true, .. }
                        | FieldKind::Select { multiple: true, .. }
                ) || f
                    .kind
                    .link()
                    .is_some_and(|l| l.has_many && !l.relation_to.is_polymorphic());
                if list && !matches!(op, "in" | "not_in") {
                    return Err(format!(
                        "`$user.{}` holds a list, so it works only with in or not_in",
                        f.name
                    ));
                }
                if !list && !f.kind.is_indexable() {
                    return Err(format!(
                        "`$user.{}` isn't one value or a list of them, so a rule can't compare with it",
                        f.name
                    ));
                }
            }
            let parse = |v: &Value| {
                parse_filter_with(self.fields, &json!({ name: { op: v } }), self.lookup)
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            };
            check_target(self.fields, name, op, self.lookup).map_err(|e| e.to_string())?;
            if refs.is_empty() {
                parse(value)?;
                continue;
            }
            if NO_USER_VALUES.contains(&op) {
                return Err("`$user` values can't be used with exists or near".into());
            }
            // The literal members of a list beside `$user` values are known now.
            if let Value::Array(items) = value {
                let literals: Vec<&Value> = items
                    .iter()
                    .filter(|v| !v.as_str().is_some_and(|s| s.starts_with("$user.")))
                    .collect();
                if !literals.is_empty() {
                    parse(&json!(literals))?;
                }
            }
        }
        Ok(())
    }

    /// Field rules, at any depth: static, never on layout fields, and only `read` on fields
    /// that are never written. `loc` names layout fields, which have no name.
    fn fields(&self, fields: &[Field], prefix: &str, loc: &str) -> Result<(), SchemaError> {
        for (i, f) in fields.iter().enumerate() {
            let path = if prefix.is_empty() {
                f.name.clone()
            } else {
                format!("{prefix}.{}", f.name)
            };
            let here = format!("{loc}.{i}");
            if let Some(a) = &f.access {
                let label = if f.name.is_empty() {
                    here.clone()
                } else {
                    path.clone()
                };
                let fail = |message: String| {
                    SchemaError::InvalidField {
                        field: label.clone(),
                        message,
                    }
                    .at(format!("{here}.access"))
                };
                if f.kind.is_layout() {
                    return Err(fail(
                        "layout fields hold no data, so access rules go on the fields inside"
                            .into(),
                    ));
                }
                let written = f.virtual_path.is_none()
                    && !f.computed
                    && !matches!(f.kind, FieldKind::Join { .. });
                for (action, rule) in [
                    ("read", &a.read),
                    ("create", &a.create),
                    ("update", &a.update),
                ] {
                    let Some(rule) = rule else { continue };
                    if !written && action != "read" {
                        return Err(fail(format!(
                            "access.{action}: virtual and join fields are never written, so they take only a read rule"
                        )));
                    }
                    self.rule(
                        rule,
                        Some("field rules can use only roles, signedIn, true and false"),
                    )
                    .map_err(|m| fail(format!("access.{action}: {m}")))?;
                }
            }
            match &f.kind {
                FieldKind::Group { fields } | FieldKind::Array { fields, .. } => {
                    self.fields(fields, &path, &format!("{here}.fields"))?
                }
                FieldKind::Row { fields } | FieldKind::Collapsible { fields, .. } => {
                    self.fields(fields, prefix, &format!("{here}.fields"))?
                }
                // A block's fields are named like a list's, without the block type; so are
                // a rich text block or upload node's.
                FieldKind::Blocks { blocks, .. } | FieldKind::RichText { blocks, .. } => {
                    for (b, block) in blocks.iter().enumerate() {
                        let Some(block) = block.def() else { continue };
                        self.fields(&block.fields, &path, &format!("{here}.blocks.{b}.fields"))
                            .map_err(|e| {
                                crate::schema::shared_at(e, block, &format!("{here}.blocks.{b}"))
                            })?;
                    }
                    if let FieldKind::RichText {
                        upload: Some(u), ..
                    } = &f.kind
                    {
                        for (c, node) in &u.collections {
                            let loc = format!("{here}.upload.collections.{c}.fields");
                            self.fields(&node.fields, &path, &loc)?;
                        }
                    }
                }
                FieldKind::Tabs { tabs } => {
                    for (t, tab) in tabs.iter().enumerate() {
                        let loc = format!("{here}.tabs.{t}.fields");
                        match &tab.name {
                            Some(name) => {
                                let inner = if prefix.is_empty() {
                                    name.clone()
                                } else {
                                    format!("{prefix}.{name}")
                                };
                                self.fields(&tab.fields, &inner, &loc)?
                            }
                            None => self.fields(&tab.fields, prefix, &loc)?,
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// Whether `f`'s rule for `action` lets the caller do it. A field with no rule for the
/// action adds nothing to the collection's rule. Field rules are static, so they come to
/// allow or deny; a filter (which saving refuses) counts as deny. With no write rule, the
/// read rule decides writes too: writing blind over what you can't see, and learning
/// from the answer that it's there, are both refused.
pub fn field_allows(f: &Field, action: Action, caller: &Caller) -> bool {
    let Some(a) = &f.access else {
        return true;
    };
    let rule = match action {
        // A field hidden from readers stays hidden in drafts and past versions.
        Action::Read | Action::ReadDrafts | Action::ReadVersions => a.read.as_ref(),
        Action::Create => a.create.as_ref().or(a.read.as_ref()),
        Action::Update | Action::UpdateGlobal => a.update.as_ref().or(a.read.as_ref()),
        Action::Delete | Action::Schemas | Action::Users | Action::Publish => return true,
    };
    rule.is_none_or(|r| compile(r, caller, &[], &|_| None) == Compiled::Allow)
}

/// The fields directly inside `f`: a group's or a list's, or each block type's (of a
/// blocks field or of rich text's block nodes) and each of rich text's upload nodes'.
fn inside(f: &Field) -> Vec<&[Field]> {
    match &f.kind {
        FieldKind::Group { fields } | FieldKind::Array { fields, .. } => vec![fields],
        kind => kind
            .node_types()
            .into_iter()
            .map(|(_, _, fields)| fields)
            .collect(),
    }
}

/// The fields one dotted path can reach at some depth. A path into blocks doesn't name the
/// block type (`layout.heading`), so a level holds the fields of every block type there,
/// and a name is answered for all the fields that share it: each must allow what's asked.
type Level<'a> = Vec<&'a [Field]>;

/// Every field named `name` in `level`: one, or one per block type that has it.
fn named<'a>(level: &[&'a [Field]], name: &str) -> Vec<&'a Field> {
    level
        .iter()
        .filter_map(|fields| fields.iter().find(|f| f.name == name))
        .collect()
}

/// The level inside `peers`.
fn below<'a>(peers: &[&'a Field]) -> Level<'a> {
    peers.iter().flat_map(|f| inside(f)).collect()
}

/// The names in `level`, each once, in schema order.
fn names<'a>(level: &[&'a [Field]]) -> Vec<&'a str> {
    let mut out: Vec<&str> = Vec::new();
    for f in level.iter().flat_map(|fields| fields.iter()) {
        if !out.contains(&f.name.as_str()) {
            out.push(&f.name);
        }
    }
    out
}

/// Whether every field sharing a path lets the caller do `action`.
fn all_allow(peers: &[&Field], action: Action, caller: &Caller) -> bool {
    peers.iter().all(|f| field_allows(f, action, caller))
}

/// Holds rows, or block nodes: replaced whole, and reached past an index (`body.<k>`).
fn is_list(f: &Field) -> bool {
    matches!(
        f.kind,
        FieldKind::Array { .. } | FieldKind::Blocks { .. } | FieldKind::RichText { .. }
    )
}

/// Whether the caller may update every field in `level`, at any depth.
fn updatable(level: &[&[Field]], caller: &Caller) -> bool {
    level
        .iter()
        .flat_map(|fields| fields.iter())
        .all(|f| field_allows(f, Action::Update, caller) && updatable(&inside(f), caller))
}

/// Whether an update may replace `f` whole, as it replaces a list (an array, blocks or rich
/// text): the caller may update `f` and every field inside it, of every type, at any depth.
pub fn replaceable(f: &Field, caller: &Caller) -> bool {
    field_allows(f, Action::Update, caller) && updatable(&inside(f), caller)
}

/// Whether `f` holds rows or nodes, which an update replaces whole.
pub fn replaced_whole(f: &Field) -> bool {
    is_list(f)
}

/// What the caller may do with each of `fields` (data fields), at any depth, by dotted path
/// (a list's fields without a row index): `[read, create, update]`. A field inside one the
/// caller can't read, create or update can't be either. An update replaces a list whole
/// (as `unwritable` counts it), so a list and everything in it can be updated only when all
/// of it can. Join and virtual fields are filled on read, so they're never written.
pub fn field_answers(fields: &[Field], caller: &Caller) -> Vec<(String, [bool; 3])> {
    fn walk(
        level: &[&[Field]],
        prefix: &str,
        within: [bool; 3],
        caller: &Caller,
        out: &mut Vec<(String, [bool; 3])>,
    ) {
        for name in names(level) {
            let peers = named(level, name);
            let path = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}.{name}")
            };
            let [read, create, update] = within;
            let mut answer = [
                read && all_allow(&peers, Action::Read, caller),
                create && all_allow(&peers, Action::Create, caller),
                update && all_allow(&peers, Action::Update, caller),
            ];
            let next = below(&peers);
            if peers.iter().any(|f| is_list(f)) {
                answer[2] = answer[2] && updatable(&next, caller);
            }
            if peers.iter().any(|f| {
                matches!(f.kind, FieldKind::Join { .. }) || f.virtual_path.is_some() || f.computed
            }) {
                (answer[1], answer[2]) = (false, false);
            }
            out.push((path.clone(), answer));
            walk(&next, &path, answer, caller, out);
        }
    }
    let mut out = Vec::new();
    walk(&[fields], "", [true; 3], caller, &mut out);
    out
}

/// The block types and upload node collections at one blocks or rich text path whose
/// fields the caller can't all update: rows or nodes of these can't be added, changed or
/// removed. Blocks by slug, upload nodes by the collection they show.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Locked {
    pub blocks: Vec<String>,
    pub uploads: Vec<String>,
}

/// The paths (as `field_answers` names them) an update may write, depending on the
/// document: those `field_answers` calls updatable, and the lists that would be if none of
/// their `Locked` types appeared in what's stored or sent, as `unwritable` judges it. Each
/// comes with the types locked at it, if it's a blocks or rich text path.
pub fn conditional_updates(fields: &[Field], caller: &Caller) -> Vec<(String, Locked)> {
    /// Whether an update may replace `fields` when no locked type is in it: every field
    /// allows it, through groups and arrays, which are checked whole.
    fn open(fields: &[Field], caller: &Caller) -> bool {
        fields.iter().all(|f| {
            field_allows(f, Action::Update, caller)
                && writes(f)
                && match &f.kind {
                    FieldKind::Group { fields } | FieldKind::Array { fields, .. } => {
                        open(fields, caller)
                    }
                    _ => true,
                }
        })
    }
    fn writes(f: &Field) -> bool {
        !matches!(f.kind, FieldKind::Join { .. }) && f.virtual_path.is_none() && !f.computed
    }
    /// One level: each part's fields, and whether rows of its type may be written at all.
    fn walk(
        level: &[(&[Field], bool)],
        prefix: &str,
        caller: &Caller,
        out: &mut Vec<(String, Locked)>,
    ) {
        let parts: Vec<&[Field]> = level.iter().map(|(f, _)| *f).collect();
        for name in names(&parts) {
            // A locked type's rows can't be there, so only the open types' fields count.
            let peers: Vec<&Field> = level
                .iter()
                .filter(|(_, ok)| *ok)
                .filter_map(|(fields, _)| fields.iter().find(|f| f.name == name))
                .collect();
            // A group sent as an object is written key by key, so only its own rule counts
            // here; a list (or anything inside one) is replaced whole.
            let here = |f: &Field| match f.kind {
                FieldKind::Group { .. } => field_allows(f, Action::Update, caller) && writes(f),
                _ => open(std::slice::from_ref(f), caller),
            };
            if peers.is_empty() || !peers.iter().all(|f| here(f)) {
                continue;
            }
            let path = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}.{name}")
            };
            let mut locked = Locked::default();
            let mut next: Vec<(&[Field], bool)> = Vec::new();
            for f in &peers {
                match &f.kind {
                    FieldKind::Group { fields } | FieldKind::Array { fields, .. } => {
                        next.push((fields, true));
                    }
                    kind => {
                        for (upload, key, fields) in kind.node_types() {
                            let writable = open(fields, caller);
                            if !writable {
                                let (list, key) = match upload {
                                    true => (
                                        &mut locked.uploads,
                                        key.trim_start_matches('@').to_owned(),
                                    ),
                                    false => (&mut locked.blocks, key.into_owned()),
                                };
                                // Paths name no block type, so a type locked under one
                                // peer is locked under all: never fewer than the server.
                                if !list.contains(&key) {
                                    list.push(key);
                                }
                            }
                            next.push((fields, writable));
                        }
                    }
                }
            }
            out.push((path.clone(), locked));
            walk(&next, &path, caller, out);
        }
    }
    let mut out = Vec::new();
    walk(&[(fields, true)], "", caller, &mut out);
    out
}

/// Whether the caller can't read some field in `fields`, at any depth.
pub fn hides(fields: &[Field], caller: &Caller) -> bool {
    fields.iter().any(|f| {
        !field_allows(f, Action::Read, caller) || inside(f).iter().any(|i| hides(i, caller))
    })
}

/// `fields` (data fields) without those the caller can't read, at any depth: all that
/// filters and sorts may name. A path into blocks has no row to say which block type it
/// means, so a name goes from every block type when any one hides it. Borrows when nothing
/// is hidden.
pub fn readable_fields<'f>(fields: &'f [Field], caller: &Caller) -> Cow<'f, [Field]> {
    /// `fields`, one part of `level`, without each field whose name any field sharing its
    /// path hides.
    fn prune(fields: &[Field], level: &[&[Field]], caller: &Caller) -> Vec<Field> {
        fields
            .iter()
            .filter_map(|f| {
                let peers = named(level, &f.name);
                if !all_allow(&peers, Action::Read, caller) {
                    return None;
                }
                let next = below(&peers);
                let mut f = f.clone();
                match &mut f.kind {
                    FieldKind::Group { fields } | FieldKind::Array { fields, .. } => {
                        *fields = prune(fields, &next, caller)
                    }
                    kind => {
                        for (_, fields) in kind.node_types_mut() {
                            *fields = prune(fields, &next, caller);
                        }
                    }
                }
                Some(f)
            })
            .collect()
    }
    if !hides(fields, caller) {
        return Cow::Borrowed(fields);
    }
    Cow::Owned(prune(fields, &[fields], caller))
}

/// `fields` (as `readable_fields` gives them) without each virtual field whose path the
/// caller can't read to its end, through links too (`lookup`), as `shown_schema` leaves
/// them out: naming one answers as for a field that isn't there. `None` when none goes.
pub fn reached_fields(fields: &[Field], caller: &Caller, lookup: Lookup) -> Option<Vec<Field>> {
    fn prune(
        level: &[Field],
        root: &[Field],
        caller: &Caller,
        lookup: Lookup,
        dropped: &mut bool,
    ) -> Vec<Field> {
        let mut out = Vec::new();
        for f in level {
            if f.virtual_path
                .as_deref()
                .is_some_and(|p| !reaches(root, p, caller, lookup))
            {
                *dropped = true;
                continue;
            }
            let mut f = f.clone();
            match &mut f.kind {
                FieldKind::Group { fields } | FieldKind::Array { fields, .. } => {
                    *fields = prune(fields, root, caller, lookup, dropped)
                }
                kind => {
                    for (_, fields) in kind.node_types_mut() {
                        *fields = prune(fields, root, caller, lookup, dropped);
                    }
                }
            }
            out.push(f);
        }
        out
    }
    let mut dropped = false;
    let out = prune(fields, fields, caller, lookup, &mut dropped);
    dropped.then_some(out)
}

/// `fields` (data fields) as a document shows them to the caller: each block type keeps
/// what its own rules let them read, since a row says which type it is. Borrows when
/// nothing is hidden.
pub fn readable_rows<'f>(fields: &'f [Field], caller: &Caller) -> Cow<'f, [Field]> {
    if !hides(fields, caller) {
        return Cow::Borrowed(fields);
    }
    Cow::Owned(
        fields
            .iter()
            .filter(|f| field_allows(f, Action::Read, caller))
            .map(|f| {
                let mut f = f.clone();
                match &mut f.kind {
                    FieldKind::Group { fields } | FieldKind::Array { fields, .. } => {
                        *fields = readable_rows(fields, caller).into_owned()
                    }
                    kind => {
                        for (_, fields) in kind.node_types_mut() {
                            *fields = readable_rows(fields, caller).into_owned();
                        }
                    }
                }
                f
            })
            .collect(),
    )
}

/// Whether `fields` hold a blocks field, or rich text with block types or upload nodes, at
/// any depth, whose rows or nodes of a removed type every read cuts down.
pub fn has_blocks(fields: &[Field]) -> bool {
    fields.iter().any(|f| {
        matches!(f.kind, FieldKind::Blocks { .. })
            || !f.kind.block_sources().is_empty()
            || !f.kind.node_types().is_empty()
            || inside(f).iter().any(|i| has_blocks(i))
    })
}

/// `schema` with only the fields the caller can read.
pub fn readable_schema(schema: &CollectionSchema, caller: &Caller) -> CollectionSchema {
    schema.with_data(readable_fields(schema.data(), caller).into_owned())
}

/// `schema` as shown to a caller who can't change schemas: its fields as stored, layout
/// kept, without those they can't read, and without anything naming what they can't read.
/// `lookup` gives another collection as they can read it, `None` when they can't at all.
/// Access rules go, which would say what's hidden and from whom; so do a link's targets
/// they can't read (the link itself when none is left), a join of a collection or through
/// a field they can't read, and a virtual field reaching anything they can't. A join's
/// `where` and `defaultSort`, a link's `filterOptions`, `defaultPopulate` and the admin's
/// preview pages always go, being filters and templates that may name anything; a slug's
/// `from`, the `url` template, a condition and the admin's title, columns and search fields
/// go unless what they name is readable.
pub fn shown_schema(
    schema: &CollectionSchema,
    caller: &Caller,
    lookup: Lookup,
) -> CollectionSchema {
    let root = readable_fields(schema.data(), caller);
    let readable = |slug: &str| slug == schema.slug || lookup(slug).is_some();
    let mut shown = schema.with_fields(shown_fields(
        &schema.fields,
        &root,
        caller,
        lookup,
        &readable,
    ));
    shown.access = None;
    shown.default_populate = None;
    // The links it makes already reach the caller, so a template naming only fields they
    // read says nothing new; the admin fills its permalink line from it.
    // Judged on the stored fields they read, built-ins included with their own rules:
    // `shown.data()` would add the built-ins back whatever a field declared over one says.
    let readable_data = readable_schema(schema, caller);
    shown.url = schema
        .url
        .clone()
        .filter(|u| readable_data.url_names_only_url_fields(u));
    shown.admin = schema.admin.clone().map(|mut a| {
        // Read in `root`, and still in what's shown, which drops virtuals that can't reach.
        let readable =
            |name: &str| path_exists(&root, name) && shown.data().iter().any(|f| f.name == name);
        let keep = |names: &mut Option<Vec<String>>, also: &[&str]| {
            if let Some(list) = names {
                list.retain(|n| also.contains(&n.as_str()) || readable(n));
                if list.is_empty() {
                    *names = None;
                }
            }
        };
        a.preview = None;
        a.live_preview = None;
        a.use_as_title = a.use_as_title.filter(|n| readable(n));
        keep(&mut a.default_columns, crate::schema::DOCUMENT_COLUMNS);
        keep(&mut a.list_searchable_fields, &[]);
        a
    });
    // One left with nothing in it says no more than none.
    if shown.admin == Some(crate::schema::CollectionAdmin::default()) {
        shown.admin = None;
    }
    if let Some(u) = &mut shown.upload {
        // The filename index names fields, which may be hidden; the hosts a pasted URL may
        // come from can be internal ones. Whether pasting is on is all the admin needs.
        if let Some(names) = &mut u.filename_compound_index {
            names.retain(|n| path_exists(&root, n));
            if names.is_empty() {
                u.filename_compound_index = None;
            }
        }
        if matches!(u.paste_url, crate::uploads::PasteUrl::AllowList(_)) {
            u.paste_url = crate::uploads::PasteUrl::On;
        }
    }
    shown
}

/// `schema.data_only()` as `shown_schema` shows fields: those the caller can read, without
/// access rules.
pub fn shown_data_only(schema: &CollectionSchema, caller: &Caller, lookup: Lookup) -> Vec<Field> {
    let root = readable_fields(schema.data(), caller);
    let readable = |slug: &str| slug == schema.slug || lookup(slug).is_some();
    shown_fields(&schema.data_only(), &root, caller, lookup, &readable)
}

fn shown_fields(
    fields: &[Field],
    root: &[Field],
    caller: &Caller,
    lookup: Lookup,
    readable: &dyn Fn(&str) -> bool,
) -> Vec<Field> {
    let inner = |fields: &[Field]| shown_fields(fields, root, caller, lookup, readable);
    let mut out = Vec::new();
    for f in fields {
        if !field_allows(f, Action::Read, caller) {
            continue;
        }
        if let Some(path) = &f.virtual_path
            && !reaches(root, path, caller, lookup)
        {
            continue;
        }
        let mut f = f.clone();
        f.access = None;
        if let Some(c) = &f.admin.condition
            && !path_readable(root, &c.field, caller)
        {
            f.admin.condition = None;
        }
        match &mut f.kind {
            FieldKind::Group { fields }
            | FieldKind::Array { fields, .. }
            | FieldKind::Row { fields }
            | FieldKind::Collapsible { fields, .. } => *fields = inner(fields),
            FieldKind::Tabs { tabs } => {
                for tab in tabs {
                    tab.fields = inner(&tab.fields);
                }
            }
            FieldKind::Relationship {
                relation_to,
                filter_options,
                ..
            }
            | FieldKind::Upload {
                relation_to,
                filter_options,
                ..
            } => {
                *filter_options = None;
                if !keep_readable(relation_to, readable) {
                    continue;
                }
            }
            FieldKind::Join {
                collection,
                on,
                r#where,
                default_sort,
                ..
            } => {
                let reached =
                    lookup(collection).is_some_and(|t| path_readable(t.data(), on, caller));
                if !reached {
                    continue;
                }
                *r#where = None;
                *default_sort = None;
            }
            FieldKind::Slug { from } => {
                if from
                    .as_deref()
                    .is_some_and(|p| !path_readable(root, p, caller))
                {
                    *from = None;
                }
            }
            kind => {
                if let FieldKind::RichText {
                    relation_to,
                    upload,
                    ..
                } = kind
                {
                    relation_to.retain(|t| readable(t));
                    if let Some(u) = upload {
                        u.collections.retain(|t, _| readable(t));
                    }
                }
                for (_, fields) in kind.node_types_mut() {
                    *fields = inner(fields);
                }
            }
        }
        out.push(f);
    }
    out
}

/// Keeps the targets of a link the caller can read; `false` when none is left.
fn keep_readable(
    relation_to: &mut crate::schema::RelationTo,
    readable: &dyn Fn(&str) -> bool,
) -> bool {
    use crate::schema::RelationTo;
    match relation_to {
        RelationTo::One(t) => readable(t),
        RelationTo::Many(list) => {
            list.retain(|t| readable(t));
            !list.is_empty()
        }
    }
}

/// Whether the caller can read every field along `path` from `fields` (data fields), through
/// links too: a link's every target, as `lookup` gives it, must hold the rest.
fn reaches(fields: &[Field], path: &str, caller: &Caller, lookup: Lookup) -> bool {
    let (head, rest) = match path.split_once('.') {
        Some((h, r)) => (h, Some(r)),
        None => (path, None),
    };
    let Some(f) = fields
        .iter()
        .find(|f| f.name == head && field_allows(f, Action::Read, caller))
    else {
        return false;
    };
    let Some(rest) = rest else {
        return true;
    };
    match &f.kind {
        FieldKind::Group { fields } => reaches(fields, rest, caller, lookup),
        FieldKind::Relationship { relation_to, .. } | FieldKind::Upload { relation_to, .. } => {
            relation_to
                .targets()
                .iter()
                .all(|t| lookup(t).is_some_and(|s| reaches(s.data(), rest, caller, lookup)))
        }
        _ => false,
    }
}

/// Removes every field the caller can't read from `doc` of `fields` (data fields), at any
/// depth: inside groups and in each list row, and cuts rows of removed block types down.
pub fn strip_unreadable(fields: &[Field], doc: &mut Map<String, Value>, caller: &Caller) {
    let visible = readable_rows(fields, caller);
    if matches!(visible, Cow::Owned(_)) || has_blocks(fields) {
        strip_to(fields, &visible, doc);
    }
}

/// Removes from `doc` of `fields` what `visible` (`fields` as `readable_rows` pruned them)
/// leaves out, at any depth, without compiling a rule: worked out once, used per document.
/// A block row is stripped by its block type; one whose type isn't in the schema keeps
/// only its `id` and `blockType`, whoever reads it, since the schema says nothing of the
/// rest. With nothing hidden, pass `fields` as `visible` to do just that.
pub fn strip_to(fields: &[Field], visible: &[Field], doc: &mut Map<String, Value>) {
    for f in fields {
        let Some(v) = visible.iter().find(|v| v.name == f.name) else {
            doc.remove(&f.name);
            continue;
        };
        if inside(f).is_empty() {
            continue;
        }
        // Block and upload nodes, wherever they sit in the text, are stripped as block
        // rows are.
        if let (FieldKind::RichText { .. }, Some(text)) = (&v.kind, doc.get_mut(&f.name)) {
            crate::richtext::field_nodes_mut(text, &mut |upload, key, attrs| match f
                .kind
                .node_type(upload, key)
                .zip(v.kind.node_type(upload, key))
            {
                Some((all, kept)) => {
                    if let Some(Value::Object(fields)) = attrs.get_mut("fields") {
                        strip_to(all, kept, fields)
                    }
                }
                None => {
                    let own = crate::richtext::node_own_keys(upload);
                    attrs.retain(|k, _| own.contains(&k.as_str()))
                }
            });
            continue;
        }
        // Something may be hidden at any depth below, so every container and row is walked.
        let rows: Vec<&mut Map<String, Value>> = match doc.get_mut(&f.name) {
            Some(Value::Object(inner)) => vec![inner],
            Some(Value::Array(rows)) => rows.iter_mut().filter_map(Value::as_object_mut).collect(),
            _ => Vec::new(),
        };
        for row in rows {
            match (&f.kind, &v.kind) {
                (FieldKind::Blocks { .. }, FieldKind::Blocks { .. }) => {
                    let slug = row.get("blockType").and_then(Value::as_str);
                    let types = slug.and_then(|s| Some((f.kind.block(s)?, v.kind.block(s)?)));
                    match types {
                        Some((all, kept)) => strip_to(&all.fields, &kept.fields, row),
                        None => row.retain(|k, _| BLOCK_ROW_KEYS.contains(&k.as_str())),
                    }
                }
                (
                    FieldKind::Group { fields: all } | FieldKind::Array { fields: all, .. },
                    FieldKind::Group { fields: kept } | FieldKind::Array { fields: kept, .. },
                ) => strip_to(all, kept, row),
                _ => {}
            }
        }
    }
}

/// Appended to the name of a key `mark_unknown` renames: no field can be named with it.
pub const UNKNOWN_MARK: char = '\u{0}';

/// Renames each key in `doc` (of data `fields`) naming a field the caller may neither read
/// nor write with `action`, at any depth, by appending `UNKNOWN_MARK`: validation then
/// reports it exactly as it does a key that names no field. A key sent already ending in
/// the mark gets one more, so taking one off the end of each reported path gives back
/// exactly what was sent: a renamed field and a key sent with its name plus the mark
/// never meet.
pub fn mark_unknown(
    fields: &[Field],
    doc: &mut Map<String, Value>,
    action: Action,
    caller: &Caller,
) {
    fn mark(fields: &[Field], doc: &mut Map<String, Value>, action: Action, caller: &Caller) {
        let mut sent: Vec<String> = doc
            .keys()
            .filter(|k| k.ends_with(UNKNOWN_MARK))
            .cloned()
            .collect();
        // Longest first, so `a\0\0` moves on before `a\0` takes its place.
        sent.sort_by_key(|k| std::cmp::Reverse(k.len()));
        for k in sent {
            let value = doc.remove(&k).expect("just listed");
            doc.insert(format!("{k}{UNKNOWN_MARK}"), value);
        }
        for f in fields {
            let Some(value) = doc.get_mut(&f.name) else {
                continue;
            };
            if !field_allows(f, Action::Read, caller) && !field_allows(f, action, caller) {
                let value = doc.remove(&f.name).expect("just found");
                doc.insert(format!("{}{UNKNOWN_MARK}", f.name), value);
                continue;
            }
            match (&f.kind, value) {
                (FieldKind::Group { fields }, Value::Object(inner)) => {
                    mark(fields, inner, action, caller)
                }
                (FieldKind::Array { fields, .. }, Value::Array(rows)) => {
                    for row in rows.iter_mut().filter_map(Value::as_object_mut) {
                        mark(fields, row, action, caller);
                    }
                }
                (FieldKind::Blocks { .. }, Value::Array(rows)) => {
                    for row in rows.iter_mut().filter_map(Value::as_object_mut) {
                        let slug = row.get("blockType").and_then(Value::as_str);
                        if let Some(b) = slug.and_then(|s| f.kind.block(s)) {
                            mark(&b.fields, row, action, caller);
                        }
                    }
                }
                (FieldKind::RichText { .. }, text) => {
                    crate::richtext::field_nodes_mut(text, &mut |upload, key, attrs| {
                        if let (Some(node), Some(Value::Object(inner))) =
                            (f.kind.node_type(upload, key), attrs.get_mut("fields"))
                        {
                            mark(node, inner, action, caller);
                        }
                    });
                }
                _ => {}
            }
        }
    }
    mark(fields, doc, action, caller);
}

/// Walks `path` (dotted, as validation and references name fields) in `fields` (data
/// fields): `Some(false)` at the first field the caller can't read, `Some(true)` when every
/// field along it is readable, `None` when it names no field. A list's row index is
/// skipped, and what comes right after a field that holds no fields (a link's `value`, a
/// list item's index, a key inside `json`) is inside its value. With `doc`, the document
/// the path is in, a block row's own type answers for it; without, every block type that
/// has the name must allow it.
fn walk_path(
    fields: &[Field],
    path: &str,
    caller: &Caller,
    doc: Option<&Map<String, Value>>,
) -> Option<bool> {
    walk_path_for(fields, path, Action::Read, caller, doc)
}

/// `walk_path`, asking whether each field along `path` allows `action`.
fn walk_path_for(
    fields: &[Field],
    path: &str,
    action: Action,
    caller: &Caller,
    doc: Option<&Map<String, Value>>,
) -> Option<bool> {
    let segments: Vec<&str> = path.split('.').collect();
    walk(vec![fields], &segments, action, caller, doc, (false, false))
}

/// `walk_path` on from `level`, inside `here` when it's known. `value` says whether the
/// field matched last holds no fields, so what follows is inside its value: (all of the
/// fields sharing its name, any of them).
fn walk(
    mut level: Level,
    mut rest: &[&str],
    action: Action,
    caller: &Caller,
    mut here: Option<&Map<String, Value>>,
    mut value: (bool, bool),
) -> Option<bool> {
    let number = |s: &str| s.parse::<usize>().is_ok();
    let text = |f: &Field| matches!(f.kind, FieldKind::RichText { .. });
    while let Some((&segment, tail)) = rest.split_first() {
        let peers = named(&level, segment);
        if peers.is_empty() {
            // A name one block type's field holds could be another's hidden field; only an
            // index can't be a name.
            return (value.0 || value.1 && number(segment)).then_some(true);
        }
        if !all_allow(&peers, action, caller) {
            return Some(false);
        }
        let next_is_name = tail.first().is_some_and(|s| !number(s));
        // Block types that give the name different kinds read the rest differently: rich
        // text by its nodes, the others by their fields. It must hold in every reading.
        if next_is_name && peers.iter().any(|f| text(f)) && !peers.iter().all(|f| text(f)) {
            let only = |rich: bool| -> Level {
                level
                    .iter()
                    .filter(|fs| {
                        fs.iter()
                            .find(|f| f.name == segment)
                            .is_some_and(|f| text(f) == rich)
                    })
                    .copied()
                    .collect()
            };
            return match (
                walk(only(true), rest, action, caller, here, value),
                walk(only(false), rest, action, caller, here, value),
            ) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            };
        }
        rest = tail;
        let mut found = here.and_then(|h| h.get(segment));
        // A path validation names through rich text's nodes: on to a block node's fields,
        // or into the text's own value.
        if next_is_name && peers.iter().all(|f| text(f)) {
            while let ["content", i, tail @ ..] = rest {
                let i = i.parse::<usize>().ok()?;
                found = found.and_then(|v| v.get("content")?.get(i));
                rest = tail;
            }
            let ["attrs", "fields", tail @ ..] = rest else {
                return Some(true);
            };
            rest = tail;
            here = found
                .and_then(|v| v.get("attrs"))
                .and_then(|a| a.get("fields"))
                .and_then(Value::as_object);
            let key = found
                .and_then(Value::as_object)
                .and_then(crate::richtext::node_type_key);
            level = peers
                .iter()
                .flat_map(
                    |f| match key.as_ref().and_then(|(u, k)| f.kind.node_type(*u, k)) {
                        Some(fields) => vec![fields],
                        None => inside(f),
                    },
                )
                .collect();
            value = (false, false);
            if rest.is_empty() {
                return Some(true);
            }
            continue;
        }
        let mut indexed = false;
        if peers.iter().any(|f| is_list(f))
            && let Some((i, tail)) = rest
                .split_first()
                .and_then(|(i, tail)| Some((i.parse::<usize>().ok()?, tail)))
        {
            found = found.and_then(|v| v.get(i));
            rest = tail;
            indexed = true;
        }
        let empty = |f: &&Field| inside(f).is_empty();
        value = if indexed {
            (false, false)
        } else {
            (peers.iter().all(empty), peers.iter().any(empty))
        };
        here = found.and_then(Value::as_object);
        level = peers.iter().flat_map(|f| inside_row(f, here)).collect();
        if level.is_empty() {
            return Some(true);
        }
    }
    Some(true)
}

/// The fields inside `f`, narrowed to `row`'s own block type when `f` holds blocks and
/// `row` names one of them.
fn inside_row<'a>(f: &'a Field, row: Option<&Map<String, Value>>) -> Vec<&'a [Field]> {
    let slug = row.and_then(|r| r.get("blockType")).and_then(Value::as_str);
    match slug.and_then(|s| f.kind.block(s)) {
        Some(block) => vec![&block.fields],
        None => inside(f),
    }
}

/// Whether `path` names a field the caller can read through every field along it.
pub fn path_readable(fields: &[Field], path: &str, caller: &Caller) -> bool {
    walk_path(fields, path, caller, None) == Some(true)
}

/// Whether the caller may write the field at `path` with `action` (an update) through
/// every field along it, as `error_visible` asks whether they read it: a path it can't
/// settle counts as writable.
pub fn path_writable(
    fields: &[Field],
    path: &str,
    action: Action,
    caller: &Caller,
    doc: Option<&Map<String, Value>>,
) -> bool {
    walk_path_for(fields, path, action, caller, doc) != Some(false)
}

/// Whether `path` names a field in `fields`, readable or not.
pub fn path_exists(fields: &[Field], path: &str) -> bool {
    let anyone = Caller {
        admin: true,
        ..Caller::default()
    };
    walk_path(fields, path, &anyone, None) == Some(true)
}

/// What validation tells the caller, `errors` about `fields`, without naming or describing
/// a field they can't read: those become one entry with no path. Errors about the document
/// as a whole, or a field that doesn't exist, are theirs to see. `doc` is the document
/// validated (`validate::merged`), so a row index finds that row's block type; without it,
/// every block type with the name must let them read it. Only what they see counts toward
/// the cap, and an answer hidden already is told once that a hidden field needs fixing.
pub fn visible_errors(
    fields: &[Field],
    errors: Vec<FieldError>,
    caller: &Caller,
    doc: Option<&Map<String, Value>>,
) -> Vec<FieldError> {
    let visible = |path: &str| error_visible(fields, path, caller, doc);
    let mut out = crate::validate::Errors::new(&visible);
    out.again(errors);
    out.finish()
}

/// Whether `visible_errors` shows the caller an error at `path`, so validation can leave
/// out the rest as it finds them (`validate::Errors`).
pub fn error_visible(
    fields: &[Field],
    path: &str,
    caller: &Caller,
    doc: Option<&Map<String, Value>>,
) -> bool {
    walk_path(fields, path, caller, doc) != Some(false)
}

/// The fields in `input` the caller may not write with `action` (create or update), by
/// path. Sending a field counts as writing it, whatever the value. An update replaces a
/// list whole, and a group sent as anything but an object, so every field inside counts.
/// A block row answers to its own type's rules, at every depth: on create, the rows sent;
/// on update, the rows sent and the rows replaced in `existing` (the stored document).
/// Without `existing`, every block type counts.
pub fn unwritable(
    fields: &[Field],
    input: &Map<String, Value>,
    action: Action,
    caller: &Caller,
    existing: Option<&Map<String, Value>>,
) -> Vec<String> {
    static NOTHING: std::sync::LazyLock<Map<String, Value>> = std::sync::LazyLock::new(Map::new);
    fn push(out: &mut Vec<String>, path: String) {
        if !out.contains(&path) {
            out.push(path);
        }
    }
    /// The values at `name` in each of `values`.
    fn at<'v>(values: &[&'v Value], name: &str) -> Vec<&'v Value> {
        values.iter().filter_map(|v| v.get(name)).collect()
    }
    /// The rows of each list in `values`.
    fn rows<'v>(values: &[&'v Value]) -> Vec<&'v Value> {
        values
            .iter()
            .filter_map(|v| v.as_array())
            .flatten()
            .collect()
    }
    /// The rows of block type `slug`.
    fn of_type<'v>(rows: &[&'v Value], slug: &str) -> Vec<&'v Value> {
        rows.iter()
            .copied()
            .filter(|r| r.get("blockType").and_then(Value::as_str) == Some(slug))
            .collect()
    }
    /// What replacing `fields` writes: every field inside, except in block types with no
    /// row in what's sent (`sent`) or replaced (`stored`; `None` when not known, and then
    /// every block type counts).
    fn replaced(
        fields: &[Field],
        sent: &[&Value],
        stored: Option<&[&Value]>,
        prefix: &str,
        action: Action,
        caller: &Caller,
        out: &mut Vec<String>,
    ) {
        for f in fields {
            let path = format!("{prefix}.{}", f.name);
            if !field_allows(f, action, caller) {
                push(out, path);
                continue;
            }
            let stored = stored.map(|s| at(s, &f.name));
            replaced_in(
                f,
                &at(sent, &f.name),
                stored.as_deref(),
                &path,
                action,
                caller,
                out,
            );
        }
    }
    /// `replaced` for what's inside `f`, whose values are `sent` and `stored`.
    fn replaced_in<'v>(
        f: &Field,
        sent: &[&'v Value],
        stored: Option<&[&'v Value]>,
        path: &str,
        action: Action,
        caller: &Caller,
        out: &mut Vec<String>,
    ) {
        match &f.kind {
            FieldKind::Group { fields } => {
                replaced(fields, sent, stored, path, action, caller, out)
            }
            FieldKind::Array { fields, .. } => {
                let stored = stored.map(rows);
                replaced(
                    fields,
                    &rows(sent),
                    stored.as_deref(),
                    path,
                    action,
                    caller,
                    out,
                )
            }
            FieldKind::Blocks { blocks, .. } => {
                let (sent, stored) = (rows(sent), stored.map(rows));
                for b in blocks.iter().filter_map(BlockSource::def) {
                    let (mine, held) = (
                        of_type(&sent, &b.slug),
                        stored.as_deref().map(|s| of_type(s, &b.slug)),
                    );
                    if held
                        .as_ref()
                        .is_some_and(|h| h.is_empty() && mine.is_empty())
                    {
                        continue;
                    }
                    replaced(&b.fields, &mine, held.as_deref(), path, action, caller, out);
                }
            }
            // Block and upload nodes, wherever they sit, as block rows.
            FieldKind::RichText { .. } => {
                type Nodes<'v> = Vec<(bool, String, &'v Map<String, Value>)>;
                let nodes = |values: &[&'v Value]| -> Nodes<'v> {
                    values
                        .iter()
                        .flat_map(|v| crate::richtext::field_nodes(v))
                        .collect()
                };
                // The `fields` of the nodes of type `key`, upload nodes if `upload`.
                let of_key = |nodes: &Nodes<'v>, upload: bool, key: &str| {
                    nodes
                        .iter()
                        .filter(|(u, k, _)| *u == upload && k == key)
                        .filter_map(|(_, _, attrs)| attrs.get("fields"))
                        .collect::<Vec<&'v Value>>()
                };
                let (sent, stored) = (nodes(sent), stored.map(nodes));
                for (upload, key, fields) in f.kind.node_types() {
                    let (mine, held) = (
                        of_key(&sent, upload, &key),
                        stored.as_ref().map(|s| of_key(s, upload, &key)),
                    );
                    // Counted by node, not by `fields`: a node holding none still replaces
                    // what one of its type held.
                    let none =
                        |nodes: &Nodes| !nodes.iter().any(|(u, k, _)| *u == upload && *k == key);
                    if stored.as_ref().is_some_and(none) && none(&sent) {
                        continue;
                    }
                    replaced(fields, &mine, held.as_deref(), path, action, caller, out);
                }
            }
            _ => {}
        }
    }
    fn walk(
        fields: &[Field],
        input: &Map<String, Value>,
        existing: Option<&Map<String, Value>>,
        prefix: &str,
        action: Action,
        caller: &Caller,
        out: &mut Vec<String>,
    ) {
        for f in fields {
            let Some(value) = input.get(&f.name) else {
                continue;
            };
            let path = if prefix.is_empty() {
                f.name.clone()
            } else {
                format!("{prefix}.{}", f.name)
            };
            if !field_allows(f, action, caller) {
                push(out, path);
                continue;
            }
            match (&f.kind, value) {
                (FieldKind::Group { fields }, Value::Object(inner)) => {
                    let stored = existing.map(|e| {
                        e.get(&f.name)
                            .and_then(Value::as_object)
                            .unwrap_or(&NOTHING)
                    });
                    walk(fields, inner, stored, &path, action, caller, out)
                }
                // `field_answers` reports a list as updatable only as a whole, to match.
                (
                    FieldKind::Group { .. }
                    | FieldKind::Array { .. }
                    | FieldKind::Blocks { .. }
                    | FieldKind::RichText { .. },
                    _,
                ) if action != Action::Create => {
                    let stored: Option<Vec<&Value>> =
                        existing.map(|e| e.get(&f.name).into_iter().collect());
                    replaced_in(f, &[value], stored.as_deref(), &path, action, caller, out)
                }
                (FieldKind::Array { fields, .. }, Value::Array(rows)) => {
                    for row in rows.iter().filter_map(Value::as_object) {
                        walk(fields, row, None, &path, action, caller, out);
                    }
                }
                (FieldKind::Blocks { .. }, Value::Array(rows)) => {
                    for row in rows.iter().filter_map(Value::as_object) {
                        let fields = crate::validate::row_fields(&f.kind, row);
                        walk(fields, row, None, &path, action, caller, out);
                    }
                }
                (FieldKind::RichText { .. }, text) => {
                    for (upload, key, attrs) in crate::richtext::field_nodes(text) {
                        let fields = f.kind.node_type(upload, &key).unwrap_or(&[]);
                        if let Some(Value::Object(sent)) = attrs.get("fields") {
                            walk(fields, sent, None, &path, action, caller, out);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    if !caller.admin {
        walk(
            &data_fields(fields),
            input,
            existing,
            "",
            action,
            caller,
            &mut out,
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::{Change, Renames, diff};
    use crate::query::parse_filter_with;
    use serde_json::json;

    fn posts() -> CollectionSchema {
        schema(json!({"slug": "posts", "fields": [
            {"name": "title", "type": "text"},
            {"name": "status", "type": "select", "options": ["draft", "published"]},
            {"name": "price", "type": "number"},
            {"name": "team", "type": "text"},
            {"name": "author", "type": "relationship", "relationTo": "users"},
            {"name": "seo", "type": "group", "fields": [{"name": "title", "type": "text"}]},
            {"name": "links", "type": "array", "fields": [{"name": "url", "type": "url"}]},
            {"type": "tabs", "tabs": [{"name": "meta", "label": "Meta", "fields": [{"name": "note", "type": "text"}]}]},
            {"type": "row", "fields": [{"name": "summary", "type": "text"}]},
            {"name": "byline", "type": "text", "virtual": "author.name"}
        ]}))
    }

    fn users() -> CollectionSchema {
        schema(json!({"slug": "users", "fields": [
            {"name": "name", "type": "text"},
            {"name": "team", "type": "text"},
            {"name": "level", "type": "number"}
        ]}))
    }

    fn schema(v: Value) -> CollectionSchema {
        serde_json::from_value(v).unwrap()
    }

    fn lookup(slug: &str) -> Option<CollectionSchema> {
        (slug == "users").then(users)
    }

    fn rule(v: Value) -> Rule {
        parse_rule(&v).unwrap()
    }

    #[test]
    fn admits_anyone_judges_every_combinator() {
        for v in [
            json!(true),
            json!({"signedIn": true}),
            json!({"signedIn": false}),
            json!({"and": [{"signedIn": true}]}),
            json!({"and": [true, {"signedIn": true}]}),
            json!({"or": [{"role": "editor"}, {"and": [true]}]}),
            json!({"or": [false, {"or": [{"signedIn": false}]}]}),
        ] {
            assert!(rule(v.clone()).admits_anyone(), "{v}");
        }
        for v in [
            json!(false),
            json!({"role": "editor"}),
            json!({"role": ["author", "editor"]}),
            json!({"and": [{"signedIn": true}, {"role": "editor"}]}),
            json!({"and": [{"signedIn": true}, {"signedIn": false}]}),
            json!({"or": [false, {"role": "editor"}]}),
        ] {
            assert!(!rule(v.clone()).admits_anyone(), "{v}");
        }
    }

    /// The filter `where` would build from `v`, unguarded as rules are, to compare compiled
    /// rules against.
    fn filter(v: Value) -> Compiled {
        Compiled::Filter(
            parse_filter_with(&posts().fields, &v, &lookup)
                .unwrap()
                .unguarded(),
        )
    }

    fn run(r: Value, caller: &Caller) -> Compiled {
        compile(&rule(r), caller, &posts().fields, &lookup)
    }

    fn signed_in(role: &str) -> Caller<'_> {
        Caller {
            signed_in: true,
            role: Some(role),
            ..Caller::default()
        }
    }

    const ROLES: &[&str] = &["admin", "editor", "author", "viewer"];

    #[test]
    fn hidden_fields_are_stripped_however_deep() {
        let ed = json!({"read": {"role": "editor"}});
        let pair =
            json!([{"name": "x", "type": "text", "access": ed}, {"name": "y", "type": "text"}]);
        let s = schema(json!({"slug": "deep", "fields": [
            {"name": "gg", "type": "group", "fields": [
                {"name": "g", "type": "group", "fields": pair}
            ]},
            {"name": "ag", "type": "array", "fields": [
                {"name": "g", "type": "group", "fields": pair}
            ]},
            {"name": "ga", "type": "group", "fields": [
                {"name": "a", "type": "array", "fields": pair}
            ]},
            {"type": "tabs", "tabs": [{"name": "tab", "label": "Tab", "fields": [
                {"name": "g", "type": "group", "fields": pair}
            ]}]},
            {"type": "collapsible", "label": "C", "fields": [
                {"name": "cg", "type": "group", "fields": [
                    {"type": "row", "fields": [{"name": "g", "type": "group", "fields": pair}]}
                ]}
            ]}
        ]}));
        let xy = json!({"x": "x", "y": "y"});
        let doc = json!({"gg": {"g": xy}, "ag": [{"g": xy}, {"g": xy}], "ga": {"a": [xy, xy]},
                         "tab": {"g": xy}, "cg": {"g": xy}});
        let y = json!({"y": "y"});
        let hidden = json!({"gg": {"g": y}, "ag": [{"g": y}, {"g": y}], "ga": {"a": [y, y]},
                            "tab": {"g": y}, "cg": {"g": y}});
        for (caller, want) in [(signed_in("viewer"), &hidden), (signed_in("editor"), &doc)] {
            let mut by_rule = doc.as_object().unwrap().clone();
            strip_unreadable(s.data(), &mut by_rule, &caller);
            assert_eq!(&Value::Object(by_rule), want);
            let visible = readable_fields(s.data(), &caller);
            let mut by_shape = doc.as_object().unwrap().clone();
            strip_to(s.data(), &visible, &mut by_shape);
            assert_eq!(&Value::Object(by_shape), want);
        }
    }

    #[test]
    fn field_rules_strip_and_refuse_at_any_depth() {
        let ed = json!({"read": {"role": "editor"}, "update": {"role": "editor"}});
        let s = schema(json!({"slug": "posts", "fields": [
            {"name": "title", "type": "text"},
            {"name": "secret", "type": "text", "access": {"read": false, "create": false}},
            {"name": "seo", "type": "group", "fields": [
                {"name": "title", "type": "text"},
                {"name": "note", "type": "text", "access": ed}
            ]},
            {"name": "links", "type": "array", "fields": [
                {"name": "label", "type": "text"},
                {"name": "url", "type": "text", "access": ed}
            ]},
            {"type": "tabs", "tabs": [{"name": "meta", "label": "Meta", "fields": [
                {"name": "code", "type": "text", "access": ed}
            ]}]},
            {"type": "row", "fields": [{"name": "inRow", "type": "text", "access": ed}]}
        ]}));
        let viewer = signed_in("viewer");
        let editor = signed_in("editor");
        let admin = Caller {
            admin: true,
            ..signed_in("admin")
        };
        let doc = json!({"title": "T", "secret": "s", "seo": {"title": "S", "note": "n"},
            "links": [{"label": "a", "url": "u"}, {"label": "b"}], "meta": {"code": "c"},
            "inRow": "r", "id": "x"});
        let stripped = |caller: &Caller| {
            let mut d = doc.as_object().unwrap().clone();
            strip_unreadable(s.data(), &mut d, caller);
            Value::Object(d)
        };
        assert_eq!(
            stripped(&viewer),
            json!({"title": "T", "seo": {"title": "S"}, "links": [{"label": "a"}, {"label": "b"}],
                   "meta": {}, "id": "x"})
        );
        let mut all_but_secret = doc.clone();
        all_but_secret.as_object_mut().unwrap().remove("secret");
        assert_eq!(stripped(&editor), all_but_secret);
        assert_eq!(stripped(&admin), doc, "Admins pass every rule");

        // What filters may name.
        let names = |fields: &[Field]| -> Vec<String> {
            fn walk(fields: &[Field], prefix: &str, out: &mut Vec<String>) {
                for f in fields {
                    let path = format!("{prefix}{}", f.name);
                    out.push(path.clone());
                    for inner in inside(f) {
                        walk(inner, &format!("{path}."), out);
                    }
                }
            }
            let mut out = Vec::new();
            walk(fields, "", &mut out);
            out
        };
        assert_eq!(
            names(&readable_fields(s.data(), &viewer)),
            ["title", "seo", "seo.title", "links", "links.label", "meta"]
        );
        assert!(matches!(
            readable_fields(s.data(), &admin),
            Cow::Borrowed(_)
        ));
        assert_eq!(
            names(&readable_schema(&s, &editor).fields).len(),
            names(s.data()).len() - 1
        );
        for (path, readable) in [
            ("title", true),
            ("secret", false),
            ("seo.title", true),
            ("seo.note", false),
            ("links.0.label", true),
            ("links.1.url", false),
            ("meta.code", false),
            ("inRow", false),
            // Unknown names aren't readable; what's inside a value or past a row index is.
            ("nope", false),
            ("seo.nope", false),
            ("links.x.url", false),
            ("links.0", true),
            ("title.0", true),
            ("", false),
        ] {
            assert_eq!(path_readable(s.data(), path, &viewer), readable, "{path}");
            assert_eq!(
                path_readable(s.data(), path, &admin),
                path_exists(s.data(), path)
            );
        }
        assert!(!path_exists(s.data(), "nope"));
        assert!(path_exists(s.data(), "links.1.url"));

        // Stripping by a shape worked out once matches compiling the rules each time.
        let visible = readable_fields(s.data(), &viewer);
        let mut d = doc.as_object().unwrap().clone();
        strip_to(s.data(), &visible, &mut d);
        assert_eq!(Value::Object(d), stripped(&viewer));

        // Validation errors: what the caller can't read folds into one unnamed entry.
        let e = |path: &str, message: &str| FieldError {
            path: path.into(),
            message: message.into(),
        };
        let errors = vec![
            e("", "expected a JSON object"),
            e("title", "expected text"),
            e("seo.note", "must be at most 3 characters"),
            e("links.1.url", "is required"),
            e("nope", "unknown field"),
        ];
        let generic = e(
            "",
            "a field you can't see needs fixing; ask someone who can see it",
        );
        assert_eq!(
            visible_errors(s.data(), errors.clone(), &viewer, None),
            [
                errors[0].clone(),
                errors[1].clone(),
                errors[4].clone(),
                generic
            ]
        );
        assert_eq!(
            visible_errors(s.data(), errors.clone(), &editor, None),
            errors
        );

        // Writes: by name, at any depth.
        let refused = |input: Value, action: Action, caller: &Caller| {
            unwritable(&s.fields, input.as_object().unwrap(), action, caller, None)
        };
        let input = json!({"title": "T", "secret": null, "seo": {"note": "n"},
            "links": [{"label": "a"}, {"url": "u"}, {"url": "v"}], "inRow": "r"});
        assert_eq!(
            refused(input.clone(), Action::Create, &viewer),
            ["secret", "seo.note", "links.url", "inRow"],
            "with no create rule, the read rule decides"
        );
        assert_eq!(
            refused(input.clone(), Action::Update, &viewer),
            ["secret", "seo.note", "links.url", "inRow"]
        );
        // Nobody but an Admin reads `secret`, so nobody else writes it.
        assert_eq!(refused(input.clone(), Action::Update, &editor), ["secret"]);
        assert!(refused(input, Action::Create, &admin).is_empty());
        // An update that would replace what the caller can't change.
        assert_eq!(
            refused(
                json!({"seo": null, "links": [{"label": "b"}]}),
                Action::Update,
                &viewer
            ),
            ["seo.note", "links.url"]
        );
        assert!(refused(json!({"seo": {"title": "x"}}), Action::Update, &viewer).is_empty());
        assert_eq!(
            refused(
                json!({"meta": {"code": "c"}}),
                Action::UpdateGlobal,
                &viewer
            ),
            ["meta.code"]
        );
    }

    fn check(s: &CollectionSchema) -> Result<(), String> {
        check_rules(s, &users().fields, ROLES, &lookup).map_err(|e| e.to_string())
    }

    #[test]
    fn block_rows_answer_to_their_own_type_and_paths_to_every_type() {
        let ed = json!({"read": {"role": "editor"}, "create": {"role": "editor"}, "update": {"role": "editor"}});
        let s = schema(
            json!({"slug": "pages", "fields": [{"name": "layout", "type": "blocks", "blocks": [
                {"slug": "hero", "fields": [
                    {"name": "heading", "type": "text"},
                    {"type": "row", "fields": [{"name": "secret", "type": "text", "access": ed}]},
                    {"name": "meta", "type": "group", "fields": [{"name": "x", "type": "text", "access": ed}]},
                    {"name": "inner", "type": "blocks", "blocks": [
                        {"slug": "a", "fields": [{"name": "x", "type": "text", "access": ed}, {"name": "y", "type": "text"}]},
                        {"slug": "b", "fields": [{"name": "x", "type": "text"}]}
                    ]},
                    {"name": "cards", "type": "array", "fields": [{"name": "label", "type": "text"}]}
                ]},
                // The same names with no rule: a quote row's `secret` is anyone's to read.
                {"slug": "quote", "fields": [
                    {"name": "text", "type": "text"},
                    {"name": "secret", "type": "text"},
                    {"name": "meta", "type": "text"},
                    {"name": "cards", "type": "text"}
                ]}
            ]}]}),
        );
        assert_eq!(check(&s), Ok(()));
        let bad = schema(
            json!({"slug": "pages", "fields": [{"name": "layout", "type": "blocks", "blocks": [
                {"slug": "hero", "fields": [{"name": "s", "type": "text", "access": {"read": {"title": "x"}}}]}
            ]}]}),
        );
        assert_eq!(
            check(&bad),
            Err("field `layout.s`: access.read: field rules can use only roles, signedIn, true and false".into())
        );
        let roles = schema(
            json!({"slug": "pages", "fields": [{"name": "layout", "type": "blocks", "blocks": [
                {"slug": "hero", "fields": [{"type": "row", "fields": [
                    {"name": "s", "type": "text", "access": {"read": {"role": "author"}}}
                ]}]}
            ]}]}),
        );
        assert_eq!(named_roles(&roles), BTreeSet::from(["author".to_owned()]));

        let viewer = signed_in("viewer");
        let editor = signed_in("editor");
        let admin = Caller {
            admin: true,
            ..signed_in("admin")
        };
        let doc = json!({"layout": [
            {"id": "1", "blockType": "hero", "heading": "h", "secret": "s",
             "meta": {"x": "x"}, "inner": [
                {"id": "2", "blockType": "a", "x": "x", "y": "y"},
                {"id": "3", "blockType": "b", "x": "x"}
             ]},
            {"id": "4", "blockType": "quote", "text": "t", "secret": "s", "meta": "m"},
            {"id": "5", "blockType": "gone", "secret": "s"}
        ]});
        let doc = doc.as_object().unwrap();
        // A row whose type has gone shows only its id and type, to everyone.
        let mut whole = doc.clone();
        whole["layout"][2] = json!({"id": "5", "blockType": "gone"});
        let mut hidden = whole.clone();
        hidden["layout"][0] = json!({"id": "1", "blockType": "hero", "heading": "h", "meta": {},
            "inner": [{"id": "2", "blockType": "a", "y": "y"}, {"id": "3", "blockType": "b", "x": "x"}]});
        for (caller, want) in [(&viewer, &hidden), (&editor, &whole), (&admin, &whole)] {
            let mut by_rule = doc.clone();
            strip_unreadable(s.data(), &mut by_rule, caller);
            assert_eq!(&by_rule, want);
            let visible = readable_rows(s.data(), caller);
            let mut by_shape = doc.clone();
            strip_to(s.data(), &visible, &mut by_shape);
            assert_eq!(&by_shape, want);
        }
        assert!(has_blocks(s.data()));
        assert!(!has_blocks(posts().data()));

        // Paths with no row (filters, references, joins) answer for every block type.
        for (path, readable) in [
            ("layout", true),
            ("layout.0.heading", true),
            ("layout.1.secret", false),
            ("layout.secret", false),
            ("layout.0.meta", true),
            ("layout.0.meta.x", false),
            ("layout.0.inner.1.x", false),
            ("layout.0.inner.0.y", true),
            ("layout.1.text", true),
            ("layout.0.heading.x", true),
            ("layout.1.nope", false),
            ("layout.0.nope.x", false),
            ("layout.x.text", false),
            // Right after a field that holds no fields is inside its value; after a row
            // index, or a field that holds fields, an unknown name is no field. So is one
            // after a name that one block type gives a list and another a value.
            ("layout.1.cards.x", false),
            ("layout.1.cards.0", true),
            ("layout.0.cards.0.nope", false),
            ("layout.0.cards.0.label", true),
        ] {
            assert_eq!(path_readable(s.data(), path, &viewer), readable, "{path}");
            assert_eq!(
                path_readable(s.data(), path, &editor),
                path_exists(s.data(), path),
                "{path}"
            );
        }
        let visible = readable_fields(s.data(), &viewer);
        assert!(path_exists(&visible, "layout.0.text"));
        assert!(!path_exists(&visible, "layout.1.secret"));
        assert!(!path_exists(&visible, "layout.0.inner.0.x"));
        // Pruned, a hidden field leaves no trace for a value of the same name to cover.
        assert!(!path_exists(&visible, "layout.0.meta.x"));

        // Validation errors in a known document answer to their row's type.
        let e = |path: &str| FieldError {
            path: path.into(),
            message: "is required".into(),
        };
        let generic = FieldError {
            path: String::new(),
            message: "a field you can't see needs fixing; ask someone who can see it".into(),
        };
        let errors = || {
            vec![
                e("layout.0.heading"),
                e("layout.0.secret"),
                e("layout.1.secret"),
                e("layout.0.inner.1.x"),
            ]
        };
        assert_eq!(
            visible_errors(s.data(), errors(), &viewer, Some(doc)),
            [
                e("layout.0.heading"),
                e("layout.1.secret"),
                e("layout.0.inner.1.x"),
                generic.clone()
            ]
        );
        assert_eq!(
            visible_errors(s.data(), errors(), &viewer, None),
            [e("layout.0.heading"), generic]
        );
        assert_eq!(
            visible_errors(s.data(), errors(), &editor, Some(doc)),
            errors()
        );

        // Writes: each row answers to its own type. An update replaces the list, so every
        // type it holds or will hold counts, or every type when what's stored isn't known.
        let refused = |input: Value, action: Action, existing: Option<&Value>| {
            let existing = existing.map(|v| v.as_object().unwrap());
            unwritable(
                &s.fields,
                input.as_object().unwrap(),
                action,
                &viewer,
                existing,
            )
        };
        let quotes = json!({"layout": [{"blockType": "quote", "secret": "s"}]});
        let all_hidden = ["layout.secret", "layout.meta.x", "layout.inner.x"];
        assert_eq!(refused(quotes.clone(), Action::Update, None), all_hidden);
        assert!(refused(quotes.clone(), Action::Update, Some(&quotes)).is_empty());
        assert_eq!(
            refused(
                quotes.clone(),
                Action::Update,
                Some(&Value::Object(doc.clone()))
            ),
            all_hidden
        );
        assert!(refused(json!({"layout": []}), Action::Update, Some(&json!({}))).is_empty());
        assert!(refused(quotes, Action::Create, None).is_empty());
        let hero = |row: Value| {
            let mut row = row;
            row["blockType"] = "hero".into();
            refused(json!({"layout": [row]}), Action::Create, None)
        };
        assert_eq!(hero(json!({"secret": "s"})), ["layout.secret"]);
        assert!(hero(json!({"inner": [{"blockType": "b", "x": "x"}]})).is_empty());
        assert_eq!(
            hero(json!({"inner": [{"blockType": "a", "x": "x"}]})),
            ["layout.inner.x"]
        );
        assert!(unwritable(&s.fields, &whole, Action::Update, &editor, None).is_empty());

        // At every depth: nested rows answer to their own type too, sent or replaced.
        let nested = schema(
            json!({"slug": "pages", "fields": [{"name": "layout", "type": "blocks", "blocks": [
                {"slug": "section", "fields": [{"name": "inner", "type": "blocks", "blocks": [
                    {"slug": "a", "fields": [{"name": "x", "type": "text", "access": ed}]},
                    {"slug": "b", "fields": [{"name": "x", "type": "text"}]}
                ]}]}
            ]}]}),
        );
        let section = |types: &[&str]| {
            let inner: Vec<Value> = types
                .iter()
                .map(|t| json!({"blockType": t, "x": "x"}))
                .collect();
            json!({"layout": [{"blockType": "section", "inner": inner}]})
        };
        let update = |sent: Value, stored: Option<Value>| {
            let stored = stored.as_ref().map(|v| v.as_object().unwrap());
            unwritable(
                &nested.fields,
                sent.as_object().unwrap(),
                Action::Update,
                &viewer,
                stored,
            )
        };
        assert!(update(section(&["b"]), Some(section(&["b", "b"]))).is_empty());
        assert!(update(section(&[]), Some(section(&["b"]))).is_empty());
        let inner_x = ["layout.inner.x"];
        assert_eq!(update(section(&["b"]), Some(section(&["a", "b"]))), inner_x);
        assert_eq!(update(section(&["a"]), Some(section(&["b"]))), inner_x);
        assert_eq!(
            update(json!({"layout": []}), Some(section(&["a"]))),
            inner_x
        );
        assert_eq!(update(section(&["b"]), None), inner_x);

        // `/api/access` has no row either: block paths have no type or index, and answers
        // are ANDed across types.
        let viewer_answers = field_answers(s.data(), &viewer);
        let find = |path: &str| {
            viewer_answers
                .iter()
                .find(|(p, _)| p == path)
                .map(|(_, a)| *a)
                .unwrap_or_else(|| panic!("{path}: {viewer_answers:?}"))
        };
        assert_eq!(find("layout"), [true, true, false]);
        assert_eq!(find("layout.heading"), [true, true, false]);
        assert_eq!(find("layout.secret"), [false, false, false]);
        assert_eq!(find("layout.meta.x"), [false, false, false]);
        assert_eq!(find("layout.inner.x"), [false, false, false]);
        assert_eq!(find("layout.inner.y"), [true, true, false]);
        let paths: Vec<&str> = viewer_answers.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(
            paths,
            [
                "layout",
                "layout.heading",
                "layout.secret",
                "layout.meta",
                "layout.meta.x",
                "layout.inner",
                "layout.inner.x",
                "layout.inner.y",
                "layout.cards",
                "layout.cards.label",
                "layout.text"
            ]
        );
        assert!(
            field_answers(s.data(), &editor)
                .iter()
                .all(|(_, a)| *a == [true; 3])
        );
    }

    #[test]
    fn a_list_is_conditionally_updatable_when_only_some_types_lock() {
        let ed = json!({"update": {"role": "editor"}});
        let s = schema(json!({"slug": "pages", "fields": [
            {"name": "body", "type": "richText", "relationTo": ["media", "docs"],
             "blocks": [
                {"slug": "quote", "fields": [{"name": "text", "type": "text"}]},
                {"slug": "embed", "fields": [{"name": "html", "type": "code", "access": ed}]}
             ],
             "upload": {"collections": {
                "media": {"fields": [{"name": "alt", "type": "text", "access": ed}]},
                "docs": {"fields": [{"name": "note", "type": "text"}]}
             }}},
            {"name": "rows", "type": "array", "fields": [
                {"name": "layout", "type": "blocks", "blocks": [
                    {"slug": "plain", "fields": [{"name": "t", "type": "text"}]},
                    {"slug": "raw", "fields": [{"name": "t", "type": "text", "access": ed}]}
                ]}
            ]},
            {"name": "locked", "type": "array", "fields": [{"name": "x", "type": "text", "access": ed}]},
            {"name": "seo", "type": "group", "fields": [{"name": "x", "type": "text", "access": ed}]},
            {"name": "meta", "type": "group", "fields": [
                {"name": "x", "type": "text", "access": ed},
                {"name": "layout", "type": "blocks", "blocks": [
                    {"slug": "p", "fields": [{"name": "t", "type": "text"}]},
                    {"slug": "q", "fields": [{"name": "t", "type": "text", "access": ed}]}
                ]}
            ]}
        ]}));
        assert_eq!(check(&s), Ok(()));
        let viewer = signed_in("viewer");
        let got = conditional_updates(s.data(), &viewer);
        let paths: Vec<&str> = got.iter().map(|(p, _)| p.as_str()).collect();
        // An array is checked whole: one locked field locks it. A group is written key by
        // key, so a locked sibling leaves its list alone. A name a locked type shares counts
        // only for the open types, whose rows can be there.
        assert_eq!(
            paths,
            [
                "body",
                "body.text",
                "body.note",
                "rows",
                "rows.layout",
                "rows.layout.t",
                "seo",
                "meta",
                "meta.layout",
                "meta.layout.t"
            ]
        );
        let locks = |path: &str| got.iter().find(|(p, _)| p == path).unwrap().1.clone();
        assert_eq!(
            locks("body"),
            Locked {
                blocks: vec!["embed".into()],
                uploads: vec!["media".into()]
            }
        );
        assert_eq!(locks("rows"), Locked::default());
        assert_eq!(
            locks("rows.layout"),
            Locked {
                blocks: vec!["raw".into()],
                uploads: vec![]
            }
        );
        // The strict answers stay false for every conditional list.
        let strict = field_answers(s.data(), &viewer);
        for p in ["body", "rows", "rows.layout"] {
            assert!(strict.iter().any(|(q, a)| q == p && !a[2]), "{p}");
        }
        // Everyone else's answers: an editor may update all of it, with nothing locked.
        let editor = conditional_updates(s.data(), &signed_in("editor"));
        assert_eq!(
            editor.len(),
            field_answers(s.data(), &signed_in("editor")).len()
        );
        assert!(editor.iter().all(|(_, l)| *l == Locked::default()));

        // And they agree with what an update is refused for.
        let node =
            |t: &str| json!({"type": "block", "attrs": {"blockType": t, "fields": {"text": "x"}}});
        let body = |types: &[&str]| json!({"body": {"type": "doc", "content": types.iter().map(|t| node(t)).collect::<Vec<_>>()}});
        let refused = |sent: Value, stored: Value| {
            unwritable(
                &s.fields,
                sent.as_object().unwrap(),
                Action::Update,
                &viewer,
                Some(stored.as_object().unwrap()),
            )
        };
        assert!(refused(body(&["quote"]), body(&[])).is_empty());
        assert!(!refused(body(&["quote", "embed"]), body(&["quote"])).is_empty());
        assert!(!refused(body(&["quote"]), body(&["embed"])).is_empty());
        let rows = |t: &str| json!({"rows": [{"layout": [{"blockType": t, "t": "x"}]}]});
        assert!(refused(rows("plain"), json!({})).is_empty());
        assert!(!refused(rows("raw"), json!({})).is_empty());
        let meta = |t: &str| json!({"meta": {"layout": [{"blockType": t, "t": "x"}]}});
        assert!(refused(meta("p"), json!({})).is_empty());
        assert!(!refused(meta("q"), json!({})).is_empty());
    }

    #[test]
    fn rich_text_upload_nodes_answer_to_field_rules() {
        let ed = json!({"read": {"role": "editor"}, "create": {"role": "editor"}, "update": {"role": "editor"}});
        let s = schema(
            json!({"slug": "pages", "fields": [{"name": "body", "type": "richText",
            "relationTo": ["media", "docs"],
            "blocks": [{"slug": "hero", "fields": [{"name": "secret", "type": "text", "access": ed}]}],
            "upload": {"collections": {
                "media": {"fields": [
                    {"type": "row", "fields": [{"name": "caption", "type": "text", "access": ed}]},
                    {"name": "credit", "type": "text"},
                    {"name": "meta", "type": "group", "fields": [{"name": "x", "type": "text", "access": ed}]}
                ]},
                // The same name with no rule: a docs node's `caption` is anyone's to read.
                "docs": {"fields": [{"name": "caption", "type": "text"}]}
            }}}]}),
        );
        assert_eq!(check(&s), Ok(()));
        let bad = schema(
            json!({"slug": "pages", "fields": [{"name": "body", "type": "richText",
            "relationTo": ["media"], "upload": {"collections": {"media": {"fields": [
                {"name": "s", "type": "text", "access": {"read": {"title": "x"}}}
            ]}}}}]}),
        );
        assert_eq!(
            check(&bad),
            Err("field `body.s`: access.read: field rules can use only roles, signedIn, true and false".into())
        );

        let (viewer, editor) = (signed_in("viewer"), signed_in("editor"));
        let file = |to: &str, fields: Value| {
            json!({"type": "upload", "attrs": {"relationTo": to,
            "value": "0199d5c4-0000-7000-8000-0000000000c1", "fields": fields}})
        };
        let text = |content: Value| json!({"type": "doc", "content": content});
        // In a list, at the top, and one of a collection the field no longer holds.
        let doc = json!({"body": text(json!([
            {"type": "bulletList", "content": [{"type": "listItem", "content": [
                file("media", json!({"caption": "c", "credit": "ann", "meta": {"x": "x"}}))
            ]}]},
            file("docs", json!({"caption": "c"})),
            file("gone", json!({"caption": "c"}))
        ]))});
        let doc = doc.as_object().unwrap();
        let mut whole = Value::Object(doc.clone());
        whole["body"]["content"][2]["attrs"]
            .as_object_mut()
            .unwrap()
            .remove("fields");
        let mut hidden = whole.clone();
        hidden["body"]["content"][0]["content"][0]["content"][0]["attrs"]["fields"] =
            json!({"credit": "ann", "meta": {}});
        for (caller, want) in [(&viewer, &hidden), (&editor, &whole)] {
            let mut by_rule = doc.clone();
            strip_unreadable(s.data(), &mut by_rule, caller);
            assert_eq!(&Value::Object(by_rule), want);
        }
        let only_files = schema(
            json!({"slug": "p", "fields": [{"name": "body", "type": "richText",
            "relationTo": ["media"], "upload": {"collections": {"media": {}}}}]}),
        );
        assert!(has_blocks(only_files.data()));

        // Without the document no path names its node, so `caption` answers for both
        // collections; with it, a validation path answers to its own node's (below).
        let media_at = "body.content.0.content.0.content.0.attrs.fields";
        for (path, readable) in [
            ("body.0.credit", true),
            ("body.0.caption", false),
            ("body.0.meta.x", false),
            (&format!("{media_at}.credit"), true),
            (&format!("{media_at}.caption"), false),
            ("body.content.1.attrs.fields.caption", false),
        ] {
            assert_eq!(path_readable(s.data(), path, &viewer), readable, "{path}");
            assert!(path_readable(s.data(), path, &editor), "{path}");
        }
        let e = |path: &str| FieldError {
            path: path.into(),
            message: "is required".into(),
        };
        let generic = FieldError {
            path: String::new(),
            message: "a field you can't see needs fixing; ask someone who can see it".into(),
        };
        let errors = || {
            vec![
                e(&format!("{media_at}.caption")),
                e("body.content.1.attrs.fields.caption"),
            ]
        };
        assert_eq!(
            visible_errors(s.data(), errors(), &viewer, Some(doc)),
            [e("body.content.1.attrs.fields.caption"), generic]
        );
        let answers = field_answers(s.data(), &viewer);
        assert!(answers.contains(&("body.caption".to_owned(), [false; 3])));
        assert!(answers.contains(&("body.credit".to_owned(), [true, true, false])));

        // Writes: each node answers to its own collection's fields, sent or replaced.
        let refused = |input: Value, action: Action, existing: Option<&Value>| {
            let existing = existing.map(|v| v.as_object().unwrap());
            unwritable(
                &s.fields,
                input.as_object().unwrap(),
                action,
                &viewer,
                existing,
            )
        };
        let docs_only = json!({"body": text(json!([file("docs", json!({"caption": "c"}))]))});
        assert!(refused(docs_only.clone(), Action::Create, None).is_empty());
        assert!(refused(docs_only.clone(), Action::Update, Some(&docs_only)).is_empty());
        let all_hidden = ["body.secret", "body.caption", "body.meta.x"];
        assert_eq!(refused(docs_only.clone(), Action::Update, None), all_hidden);
        assert_eq!(
            refused(docs_only, Action::Update, Some(&Value::Object(doc.clone()))),
            ["body.caption", "body.meta.x"]
        );
        let created = |fields: Value| {
            refused(
                json!({"body": text(json!([file("media", fields)]))}),
                Action::Create,
                None,
            )
        };
        assert_eq!(created(json!({"caption": "c"})), ["body.caption"]);
        assert_eq!(created(json!({"meta": {"x": "x"}})), ["body.meta.x"]);
        assert!(created(json!({"credit": "c"})).is_empty());
    }

    #[test]
    fn rich_text_nodes_in_rows_answer_by_paths_without_indices() {
        let ed = json!({"read": {"role": "editor"}, "create": {"role": "editor"}, "update": {"role": "editor"}});
        let body = json!({"name": "body", "type": "richText", "relationTo": ["media"],
        "blocks": [{"slug": "note", "fields": [{"name": "label", "type": "text"}, {"name": "tone", "type": "text", "access": ed}]}],
        "upload": {"collections": {"media": {"fields": [
            {"name": "caption", "type": "text"}, {"name": "credit", "type": "text", "access": ed}
        ]}}}});
        let s = schema(json!({"slug": "pages", "fields": [
            {"name": "items", "type": "array", "fields": [body]},
            {"name": "layout", "type": "blocks", "blocks": [{"slug": "text", "fields": [body]}]}
        ]}));
        assert_eq!(check(&s), Ok(()));
        let viewer = signed_in("viewer");

        // What the admin reads to filter a patch: a node's fields named after the rich text
        // field in the row, and a list updatable only when all of it is.
        let answers = field_answers(s.data(), &viewer);
        for list in ["items", "layout"] {
            for (field, want) in [
                ("", [true, true, false]),
                (".body", [true, true, false]),
                (".body.label", [true, true, false]),
                (".body.caption", [true, true, false]),
                (".body.tone", [false; 3]),
                (".body.credit", [false; 3]),
            ] {
                let path = format!("{list}{field}");
                assert!(answers.contains(&(path.clone(), want)), "{path}");
            }
        }

        let text = |note: Value, media: Value| {
            json!({"type": "doc", "content": [
                {"type": "block", "attrs": {"blockType": "note", "fields": note}},
                {"type": "upload", "attrs": {"relationTo": "media",
                    "value": "0199d5c4-0000-7000-8000-0000000000c1", "fields": media}}
            ]})
        };
        let input = |note: Value, media: Value| {
            json!({"items": [{"body": text(note.clone(), media.clone())}],
                "layout": [{"blockType": "text", "body": text(note, media)}]})
        };
        let refused = |input: Value, action: Action| {
            unwritable(&s.fields, input.as_object().unwrap(), action, &viewer, None)
        };
        // A create refuses each node field sent that the caller can't write, and nothing
        // else: leaving those out is what makes it go.
        let all = input(
            json!({"label": "l", "tone": "t"}),
            json!({"caption": "c", "credit": "x"}),
        );
        assert_eq!(
            refused(all.clone(), Action::Create),
            [
                "items.body.tone",
                "items.body.credit",
                "layout.body.tone",
                "layout.body.credit"
            ]
        );
        let allowed = input(json!({"label": "l"}), json!({"caption": "c"}));
        assert!(refused(allowed.clone(), Action::Create).is_empty());
        // An update replaces each list whole, so it's refused however little is sent.
        assert_eq!(
            refused(allowed, Action::Update),
            [
                "items.body.tone",
                "items.body.credit",
                "layout.body.tone",
                "layout.body.credit"
            ]
        );
    }

    #[test]
    fn a_block_type_starting_with_at_is_no_upload_node() {
        let ed = json!({"read": {"role": "editor"}, "create": {"role": "editor"}, "update": {"role": "editor"}});
        let s = schema(
            json!({"slug": "pages", "fields": [{"name": "body", "type": "richText",
            "relationTo": ["media"],
            "blocks": [{"slug": "hero", "fields": [{"name": "credit", "type": "text", "access": ed}]}],
            "upload": {"collections": {"media": {"fields": [
                {"name": "caption", "type": "text", "access": ed},
                {"name": "credit", "type": "text"}
            ]}}}}]}),
        );
        assert_eq!(check(&s), Ok(()));
        let viewer = signed_in("viewer");
        // The node's type says block, so `@media` is an unknown block type, whatever it reads.
        let doc = json!({"body": {"type": "doc", "content": [{"type": "block", "attrs": {
            "id": "b1", "blockType": "@media", "fields": {"caption": "c", "credit": "ann"}}}]}});
        let doc = doc.as_object().unwrap();

        let mut read = doc.clone();
        strip_unreadable(s.data(), &mut read, &viewer);
        assert_eq!(
            read["body"]["content"][0]["attrs"],
            json!({"id": "b1", "blockType": "@media"})
        );

        // Unknown, so every node type's `credit` answers, and hero's is hidden.
        let hidden = FieldError {
            path: "body.content.0.attrs.fields.credit".into(),
            message: "is required".into(),
        };
        let errors = visible_errors(s.data(), vec![hidden], &viewer, Some(doc));
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].path, "");

        // No node type's fields, so not media's `caption`, sent or replaced.
        assert!(unwritable(&s.fields, doc, Action::Create, &viewer, None).is_empty());
        assert!(unwritable(&s.fields, doc, Action::Update, &viewer, Some(doc)).is_empty());
    }

    #[test]
    fn rich_text_block_nodes_answer_to_field_rules() {
        let ed = json!({"read": {"role": "editor"}, "create": {"role": "editor"}, "update": {"role": "editor"}});
        let s = schema(
            json!({"slug": "pages", "fields": [{"name": "body", "type": "richText", "blocks": [
                {"slug": "hero", "fields": [
                    {"name": "heading", "type": "text"},
                    {"type": "row", "fields": [{"name": "secret", "type": "text", "access": ed}]},
                    {"name": "meta", "type": "group", "fields": [{"name": "x", "type": "text", "access": ed}]},
                    {"name": "inner", "type": "richText", "blocks": [
                        {"slug": "a", "fields": [{"name": "x", "type": "text", "access": ed}, {"name": "y", "type": "text"}]},
                        {"slug": "b", "fields": [{"name": "x", "type": "text"}]}
                    ]}
                ]},
                // The same name with no rule: a quote node's `secret` is anyone's to read.
                {"slug": "quote", "fields": [{"name": "text", "type": "text"}, {"name": "secret", "type": "text"}]}
            ]}]}),
        );
        assert_eq!(check(&s), Ok(()));
        let bad = schema(
            json!({"slug": "pages", "fields": [{"name": "body", "type": "richText", "blocks": [
                {"slug": "hero", "fields": [{"name": "s", "type": "text", "access": {"read": {"title": "x"}}}]}
            ]}]}),
        );
        assert_eq!(
            check(&bad),
            Err("field `body.s`: access.read: field rules can use only roles, signedIn, true and false".into())
        );
        let roles = schema(
            json!({"slug": "pages", "fields": [{"name": "body", "type": "richText", "blocks": [
                {"slug": "hero", "fields": [{"name": "s", "type": "text", "access": {"read": {"role": "author"}}}]}
            ]}]}),
        );
        assert_eq!(named_roles(&roles), BTreeSet::from(["author".to_owned()]));

        let viewer = signed_in("viewer");
        let editor = signed_in("editor");
        let node = |t: &str, id: &str, fields: Value| json!({"type": "block", "attrs": {"blockType": t, "id": id, "fields": fields}});
        let text = |content: Value| json!({"type": "doc", "content": content});
        let cell = |inner: Value| {
            json!({"type": "table", "content": [{"type": "tableRow", "content": [
                {"type": "tableCell", "content": [inner]}
            ]}]})
        };
        // Block nodes at every depth: in a list in a quote, in a table, in rich text inside
        // a block node, and one of a type that's gone.
        let hero = node(
            "hero",
            "1",
            json!({"heading": "h", "secret": "s", "meta": {"x": "x"},
            "inner": text(json!([node("a", "2", json!({"x": "x", "y": "y"})), cell(node("b", "3", json!({"x": "x"})))]))}),
        );
        let doc = json!({"body": text(json!([
            {"type": "blockquote", "content": [{"type": "bulletList", "content": [
                {"type": "listItem", "content": [hero]}
            ]}]},
            node("quote", "4", json!({"text": "t", "secret": "s"})),
            cell(node("gone", "5", json!({"secret": "s"})))
        ]))});
        let doc = doc.as_object().unwrap();
        let hero_at = "/body/content/0/content/0/content/0/content/0/attrs";
        let mut whole = doc.clone();
        *whole
            .get_mut("body")
            .unwrap()
            .pointer_mut("/content/2/content/0/content/0/content/0/attrs")
            .unwrap() = json!({"blockType": "gone", "id": "5"});
        let mut hidden = Value::Object(whole.clone());
        *hidden.pointer_mut(&format!("{hero_at}/fields")).unwrap() = json!({"heading": "h", "meta": {},
            "inner": text(json!([node("a", "2", json!({"y": "y"})), cell(node("b", "3", json!({"x": "x"})))]))});
        let hidden = hidden.as_object().unwrap().clone();
        let admin = Caller {
            admin: true,
            ..signed_in("admin")
        };
        for (caller, want) in [(&viewer, &hidden), (&editor, &whole), (&admin, &whole)] {
            let mut by_rule = doc.clone();
            strip_unreadable(s.data(), &mut by_rule, caller);
            assert_eq!(&by_rule, want);
            let visible = readable_rows(s.data(), caller);
            let mut by_shape = doc.clone();
            strip_to(s.data(), &visible, &mut by_shape);
            assert_eq!(&by_shape, want);
        }
        assert!(has_blocks(s.data()));
        let plain = schema(json!({"slug": "p", "fields": [{"name": "body", "type": "richText"}]}));
        assert!(!has_blocks(plain.data()));

        // Paths as references name them (`body.<k>.<field>`) have no node to say which
        // block type they mean, so they answer for every type with the name.
        let deep = "body.content.0.content.0.content.0.content.0.attrs.fields";
        for (path, readable) in [
            ("body", true),
            ("body.0", true),
            ("body.0.heading", true),
            ("body.0.secret", false),
            ("body.1.text", true),
            ("body.0.meta.x", false),
            ("body.0.inner.0.x", false),
            ("body.0.inner.0.y", true),
            ("body.0.nope", false),
            // Paths as validation names them, through the nodes.
            ("body.content.0.content.0.content.0", true),
            ("body.content.1.attrs.blockType", true),
            ("body.content.1.marks.0.attrs.href", true),
            (&format!("{deep}.heading"), true),
            (&format!("{deep}.secret"), false),
            (&format!("{deep}.meta.x"), false),
            (&format!("{deep}.inner.content.0.attrs.fields.y"), true),
            (&format!("{deep}.inner.content.0.attrs.fields.x"), false),
            (&format!("{deep}.nope"), false),
        ] {
            assert_eq!(path_readable(s.data(), path, &viewer), readable, "{path}");
            assert_eq!(
                path_readable(s.data(), path, &editor),
                path_exists(s.data(), path),
                "{path}"
            );
        }
        let visible = readable_fields(s.data(), &viewer);
        assert!(path_exists(&visible, "body.1.text"));
        assert!(!path_exists(&visible, "body.1.secret"));
        assert!(!path_exists(&visible, "body.0.inner.0.x"));

        // Validation errors in a known document answer to their node's own type.
        let e = |path: &str| FieldError {
            path: path.into(),
            message: "is required".into(),
        };
        let generic = FieldError {
            path: String::new(),
            message: "a field you can't see needs fixing; ask someone who can see it".into(),
        };
        let quote_secret = "body.content.1.attrs.fields.secret";
        let b_x = format!("{deep}.inner.content.1.content.0.content.0.content.0.attrs.fields.x");
        let errors = || {
            vec![
                e(&format!("{deep}.heading")),
                e(&format!("{deep}.secret")),
                e(quote_secret),
                e(&format!("{deep}.inner.content.0.attrs.fields.x")),
                e(&b_x),
                e("body.content.2.content.0.content.0.content.0.attrs.fields.secret"),
                e("body.3"),
            ]
        };
        // A node of a type that's gone answers for every type, like a path with no node.
        assert_eq!(
            visible_errors(s.data(), errors(), &viewer, Some(doc)),
            [
                e(&format!("{deep}.heading")),
                e(quote_secret),
                e(&b_x),
                e("body.3"),
                generic.clone()
            ]
        );
        assert_eq!(
            visible_errors(s.data(), errors(), &viewer, None),
            [e(&format!("{deep}.heading")), e("body.3"), generic]
        );
        assert_eq!(
            visible_errors(s.data(), errors(), &editor, Some(doc)),
            errors()
        );

        // Writes: each node answers to its own type, at any depth. The text is replaced
        // whole, so an update counts every type it holds or held.
        let refused = |input: Value, action: Action, existing: Option<&Value>| {
            let existing = existing.map(|v| v.as_object().unwrap());
            unwritable(
                &s.fields,
                input.as_object().unwrap(),
                action,
                &viewer,
                existing,
            )
        };
        let quotes =
            json!({"body": text(json!([cell(node("quote", "9", json!({"secret": "s"})))]))});
        let all_hidden = ["body.secret", "body.meta.x", "body.inner.x"];
        assert_eq!(refused(quotes.clone(), Action::Update, None), all_hidden);
        assert!(refused(quotes.clone(), Action::Update, Some(&quotes)).is_empty());
        assert_eq!(
            refused(
                quotes.clone(),
                Action::Update,
                Some(&Value::Object(doc.clone()))
            ),
            all_hidden
        );
        assert_eq!(
            refused(
                json!({"body": text(json!([]))}),
                Action::Update,
                Some(&Value::Object(doc.clone()))
            ),
            all_hidden
        );
        assert!(refused(json!({"body": null}), Action::Update, Some(&json!({}))).is_empty());
        assert!(refused(quotes, Action::Create, None).is_empty());
        let created = |fields: Value| {
            let body =
                text(json!([{"type": "blockquote", "content": [node("hero", "1", fields)]}]));
            refused(json!({ "body": body }), Action::Create, None)
        };
        assert_eq!(created(json!({"secret": "s"})), ["body.secret"]);
        assert!(created(json!({"heading": "h"})).is_empty());
        assert!(
            created(json!({"inner": text(json!([cell(node("b", "1", json!({"x": "x"})))]))}))
                .is_empty()
        );
        assert_eq!(
            created(json!({"inner": text(json!([cell(node("a", "1", json!({"x": "x"})))]))})),
            ["body.inner.x"]
        );
        assert!(unwritable(&s.fields, &whole, Action::Update, &editor, None).is_empty());

        // Nested nodes on update answer to their own type, sent or replaced.
        let nested = schema(
            json!({"slug": "pages", "fields": [{"name": "body", "type": "richText", "blocks": [
                {"slug": "section", "fields": [{"name": "inner", "type": "richText", "blocks": [
                    {"slug": "a", "fields": [{"name": "x", "type": "text", "access": ed}]},
                    {"slug": "b", "fields": [{"name": "x", "type": "text"}]}
                ]}]}
            ]}]}),
        );
        let section = |types: &[&str]| {
            let inner: Vec<Value> = types
                .iter()
                .map(|t| node(t, "1", json!({"x": "x"})))
                .collect();
            json!({"body": text(json!([node("section", "2", json!({"inner": text(json!(inner))}))]))})
        };
        let update = |sent: Value, stored: Option<Value>| {
            let stored = stored.as_ref().map(|v| v.as_object().unwrap());
            unwritable(
                &nested.fields,
                sent.as_object().unwrap(),
                Action::Update,
                &viewer,
                stored,
            )
        };
        assert!(update(section(&["b"]), Some(section(&["b", "b"]))).is_empty());
        assert!(update(section(&[]), Some(section(&["b"]))).is_empty());
        let inner_x = ["body.inner.x"];
        assert_eq!(update(section(&["b"]), Some(section(&["a", "b"]))), inner_x);
        assert_eq!(update(section(&["a"]), Some(section(&["b"]))), inner_x);
        assert_eq!(update(section(&["b"]), None), inner_x);

        // `/api/access`: block node fields by their path without type or index, ANDed.
        let viewer_answers = field_answers(s.data(), &viewer);
        let paths: Vec<(&str, [bool; 3])> = viewer_answers
            .iter()
            .map(|(p, a)| (p.as_str(), *a))
            .collect();
        let (yes, no, read_only) = ([true; 3], [false; 3], [true, true, false]);
        assert_eq!(
            paths,
            [
                ("body", read_only),
                ("body.heading", read_only),
                ("body.secret", no),
                ("body.meta", read_only),
                ("body.meta.x", no),
                ("body.inner", read_only),
                ("body.inner.x", no),
                ("body.inner.y", read_only),
                ("body.text", read_only)
            ]
        );
        assert!(
            field_answers(s.data(), &editor)
                .iter()
                .all(|(_, a)| *a == yes)
        );
    }

    /// `body` is rich text in block type `a` and a group in `b`, and `extra` json in `a`
    /// and a group in `b`; each group hides `secret` from all but editors.
    fn two_kinds() -> CollectionSchema {
        let ed = json!({"read": {"role": "editor"}});
        schema(
            json!({"slug": "pages", "fields": [{"name": "layout", "type": "blocks", "blocks": [
                {"slug": "a", "fields": [
                    {"name": "body", "type": "richText", "blocks": [
                        {"slug": "note", "fields": [{"name": "x", "type": "text", "access": ed}, {"name": "y", "type": "text"}]}
                    ]},
                    {"name": "extra", "type": "json"}
                ]},
                {"slug": "b", "fields": [
                    {"name": "body", "type": "group", "fields": [
                        {"name": "secret", "type": "text", "access": ed}, {"name": "open", "type": "text"}
                    ]},
                    {"name": "extra", "type": "group", "fields": [{"name": "secret", "type": "text", "access": ed}]}
                ]}
            ]}]}),
        )
    }

    /// A path through a name of two kinds must hold in every reading, so the group's hidden
    /// field stays hidden.
    #[test]
    fn a_name_of_two_kinds_answers_for_both() {
        let s = two_kinds();
        assert_eq!(check(&s), Ok(()));
        let viewer = signed_in("viewer");
        let visible = readable_fields(s.data(), &viewer);
        for (path, readable, exists) in [
            ("layout.0.body.secret", false, true),
            ("layout.0.body.open", true, true),
            ("layout.0.extra.secret", false, true),
            // Rich text's own readings still hold.
            ("layout.0.body.0.y", true, true),
            ("layout.0.body.0.x", false, true),
            // Validation's path through nodes names no field of the group.
            ("layout.0.body.content.0.attrs.fields.x", false, false),
        ] {
            assert_eq!(path_readable(s.data(), path, &viewer), readable, "{path}");
            assert_eq!(path_exists(&visible, path), readable, "{path}");
            assert_eq!(path_exists(s.data(), path), exists, "{path}");
        }
    }

    /// Validation errors under a name of two kinds: with no document, and with one whose row
    /// doesn't say its type, the group's hidden field isn't named.
    #[test]
    fn errors_under_a_name_of_two_kinds_stay_hidden() {
        let s = two_kinds();
        let viewer = signed_in("viewer");
        let e = |path: &str| FieldError {
            path: path.into(),
            message: "is required".into(),
        };
        let generic = FieldError {
            path: String::new(),
            message: "a field you can't see needs fixing; ask someone who can see it".into(),
        };
        let unknown = json!({"layout": [{"id": "1"}]});
        let row = |t: &str| json!({"layout": [{"id": "1", "blockType": t}]});
        for doc in [None, Some(&unknown), Some(&row("b"))] {
            let doc = doc.map(|d| d.as_object().unwrap());
            for path in ["layout.0.body.secret", "layout.0.extra.secret"] {
                assert_eq!(
                    visible_errors(s.data(), vec![e(path)], &viewer, doc),
                    std::slice::from_ref(&generic),
                    "{path} {doc:?}"
                );
            }
        }
        // In an `a` row the same path is inside the text's value, which they can read.
        let a = row("a");
        assert_eq!(
            visible_errors(
                s.data(),
                vec![e("layout.0.body.secret")],
                &viewer,
                a.as_object()
            ),
            [e("layout.0.body.secret")]
        );
    }

    /// `posts` with `access` set on the collection.
    fn with_access(access: Value) -> CollectionSchema {
        let mut v = serde_json::to_value(posts()).unwrap();
        v["access"] = access;
        schema(v)
    }

    /// `posts` with `access` set on the field at `fields[index]`.
    #[test]
    fn field_rule_errors_are_located_at_the_rule() {
        let path = |s: &CollectionSchema| {
            check_rules(s, &users().fields, ROLES, &lookup)
                .unwrap_err()
                .path()
                .map(str::to_owned)
        };
        assert_eq!(
            path(&with_field_access(
                "/fields/8/access",
                json!({"read": false})
            ))
            .as_deref(),
            Some("fields.8.access")
        );
        assert_eq!(
            path(&with_field_access(
                "/fields/6/fields/0/access",
                json!({"read": {"status": "draft"}})
            ))
            .as_deref(),
            Some("fields.6.fields.0.access")
        );
        // Inside a shared block, whose fields aren't in the schema's JSON: at the reference.
        let cta = schema(json!({"slug": "cta", "kind": "block", "fields": [
            {"name": "t", "type": "text", "access": {"read": {"status": "draft"}}}
        ]}));
        let page = schema(json!({"slug": "pages", "fields": [
            {"name": "title", "type": "text"},
            {"name": "layout", "type": "blocks", "blocks": [{"blockRef": "cta"}]}
        ]}))
        .expand(|s: &str| (s == "cta").then_some(&cta))
        .unwrap();
        assert_eq!(path(&page).as_deref(), Some("fields.1.blocks.0"));
    }

    fn with_field_access(pointer: &str, access: Value) -> CollectionSchema {
        let mut v = serde_json::to_value(posts()).unwrap();
        *v.pointer_mut(pointer).unwrap() = json!(access);
        schema(v)
    }

    #[test]
    fn rules_parse_shorthand_and_combinators() {
        assert_eq!(rule(json!(true)), Rule::Bool(true));
        assert_eq!(rule(json!(false)), Rule::Bool(false));
        assert_eq!(
            rule(json!({"role": "editor"})),
            Rule::Role(vec!["editor".into()])
        );
        assert_eq!(
            rule(json!({"role": ["editor", "author"]})),
            Rule::Role(vec!["editor".into(), "author".into()])
        );
        assert_eq!(rule(json!({"signedIn": true})), Rule::SignedIn(true));
        assert_eq!(
            rule(json!({"and": [true, {"or": [{"signedIn": false}, {"role": "viewer"}]}]})),
            Rule::And(vec![
                Rule::Bool(true),
                Rule::Or(vec![
                    Rule::SignedIn(false),
                    Rule::Role(vec!["viewer".into()])
                ]),
            ])
        );
        // Any other object is a filter, kept as written.
        let Rule::Where(w) = rule(json!({"status": "published"})) else {
            panic!("expected a filter")
        };
        assert_eq!(Value::Object(w), json!({"status": "published"}));
        // A `role` that isn't a role name or list of them is a filter on a field named role.
        assert!(matches!(
            rule(json!({"role": {"equals": "editor"}})),
            Rule::Where(_)
        ));

        for (bad, message) in [
            (
                json!(1),
                "a rule is true, false, {\"role\": …}, {\"signedIn\": …}, {\"and\": […]}, {\"or\": […]} or a where filter",
            ),
            (
                json!("editor"),
                "a rule is true, false, {\"role\": …}, {\"signedIn\": …}, {\"and\": […]}, {\"or\": […]} or a where filter",
            ),
            (
                json!({}),
                "a rule is true, false, {\"role\": …}, {\"signedIn\": …}, {\"and\": […]}, {\"or\": […]} or a where filter",
            ),
            (json!({"and": []}), "and needs at least one rule"),
            (
                json!({"role": []}),
                "role takes a role name or a list of them",
            ),
            (
                json!({"role": ["editor", 1]}),
                "role takes a role name or a list of them",
            ),
            (
                json!({"or": [true, 2]}),
                "or.1: a rule is true, false, {\"role\": …}, {\"signedIn\": …}, {\"and\": […]}, {\"or\": […]} or a where filter",
            ),
        ] {
            assert_eq!(parse_rule(&bad).unwrap_err(), message, "{bad}");
        }

        // Rules round-trip through the schema, and unknown actions are refused.
        let s = with_access(json!({
            "read": {"or": [{"role": "editor"}, {"status": "published"}]},
            "create": {"role": ["editor", "author"]},
        }));
        let compact = s.to_compact_json();
        assert_eq!(
            compact["access"],
            json!({
                "read": {"or": [{"role": "editor"}, {"status": "published"}]},
                "create": {"role": ["editor", "author"]},
            })
        );
        assert_eq!(schema(compact), s);
        let mut raw = serde_json::to_value(posts()).unwrap();
        raw["access"] = json!({"remove": true});
        assert!(serde_json::from_value::<CollectionSchema>(raw).is_err());
        raw = serde_json::to_value(posts()).unwrap();
        raw["fields"][0]["access"] = json!({"delete": true});
        assert!(serde_json::from_value::<CollectionSchema>(raw).is_err());
    }

    #[test]
    fn compile_simplifies_roles_and_sign_in() {
        let anon = Caller::default();
        let editor = signed_in("editor");
        let author = signed_in("author");
        let admin = Caller {
            admin: true,
            ..signed_in("admin")
        };
        use Compiled::{Allow, Deny};

        assert_eq!(run(json!({"role": "editor"}), &editor), Allow);
        assert_eq!(run(json!({"role": "editor"}), &author), Deny);
        assert_eq!(run(json!({"role": "editor"}), &anon), Deny);
        assert_eq!(run(json!({"signedIn": true}), &anon), Deny);
        assert_eq!(run(json!({"signedIn": true}), &author), Allow);
        assert_eq!(run(json!({"signedIn": false}), &anon), Allow);
        // Admins pass every rule.
        assert_eq!(run(json!(false), &admin), Allow);
        assert_eq!(run(json!({"status": "draft"}), &admin), Allow);

        // Shorthand is `equals`.
        let published = filter(json!({"status": {"equals": "published"}}));
        assert_eq!(run(json!({"status": "published"}), &anon), published);

        // And drops what's allowed and is refused by any refusal; Or the other way round.
        let both = json!({"and": [{"role": "editor"}, {"status": "published"}]});
        assert_eq!(run(both.clone(), &editor), published);
        assert_eq!(run(both, &anon), Deny);
        let either = json!({"or": [{"role": "editor"}, {"status": "published"}]});
        assert_eq!(run(either.clone(), &editor), Allow);
        assert_eq!(run(either, &anon), published);
        assert_eq!(
            run(json!({"and": [true, {"signedIn": false}]}), &anon),
            Allow
        );
        assert_eq!(run(json!({"or": [false, {"role": "viewer"}]}), &anon), Deny);

        // Several filters stay together.
        let Compiled::Filter(Filter::Any(parts)) = run(
            json!({"or": [{"status": "published"}, {"price": {"gt": 10}}]}),
            &anon,
        ) else {
            panic!("expected an or of two filters")
        };
        assert_eq!(parts.len(), 2);
        // A where group's own `and`/`or`, and relationship paths, work as in `where`.
        assert_eq!(
            run(
                json!({"author.name": "Ann", "or": [{"status": "draft"}, {"price": {"lt": 5}}]}),
                &anon
            ),
            filter(json!({
                "author.name": {"equals": "Ann"},
                "or": [{"status": {"equals": "draft"}}, {"price": {"lt": 5}}]
            }))
        );
    }

    #[test]
    fn user_values_substitute_and_signed_out_matches_nothing() {
        let id = "0192f0c1-7a3e-7c3e-8a1b-2c3d4e5f6a7b".to_string();
        let profile = json!({"id": id, "role": "author", "team": "red", "level": 3});
        let profile = profile.as_object().unwrap();
        let me = Caller {
            user: Some(profile),
            ..signed_in("author")
        };
        let anon = Caller::default();

        assert_eq!(
            run(json!({"author": "$user.id"}), &me),
            filter(json!({"author": {"equals": id}}))
        );
        assert_eq!(
            run(
                json!({"title": {"not_equals": "$user.role"}, "price": {"gte": "$user.level"}}),
                &me
            ),
            filter(json!({"title": {"not_equals": "author"}, "price": {"gte": 3}}))
        );
        assert_eq!(
            run(json!({"team": {"in": ["$user.team", "blue"]}}), &me),
            filter(json!({"team": {"in": ["red", "blue"]}}))
        );

        // A rule naming the state, stored without being checked, matches nothing.
        assert_eq!(run(json!({"_status": "published"}), &me), Compiled::Deny);

        // Signed out, a `$user` condition matches nothing: its group is refused, and an
        // `or` keeps only its other branches.
        assert_eq!(run(json!({"author": "$user.id"}), &anon), Compiled::Deny);
        assert_eq!(
            run(json!({"author": "$user.id", "status": "published"}), &anon),
            Compiled::Deny
        );
        assert_eq!(
            run(
                json!({"or": [{"author": "$user.id"}, {"status": "published"}]}),
                &anon
            ),
            filter(json!({"status": {"equals": "published"}}))
        );
        assert_eq!(
            run(
                json!({"status": "draft", "or": [{"team": "$user.team"}, {"price": {"lt": 5}}]}),
                &anon
            ),
            filter(json!({"and": [{"status": {"equals": "draft"}}, {"price": {"lt": 5}}]}))
        );

        // A `$user` value is always one value: a comma in it never splits it into several.
        let commas = json!({"id": id, "role": "author", "team": "red,blue", "tags": ["a", "b"]});
        let commas = Caller {
            user: commas.as_object(),
            ..signed_in("author")
        };
        assert_eq!(
            run(json!({"team": {"in": "$user.team"}}), &commas),
            filter(json!({"team": {"in": ["red,blue"]}}))
        );
        assert_eq!(
            run(
                json!({"team": {"not_in": ["$user.team", "green"]}}),
                &commas
            ),
            filter(json!({"team": {"not_in": ["red,blue", "green"]}}))
        );
        // A list value is its members.
        assert_eq!(
            run(json!({"team": {"in": "$user.tags"}}), &commas),
            filter(json!({"team": {"in": ["a", "b"]}}))
        );
        // Signed out, a list holding a `$user` value matches nothing, literals included.
        assert_eq!(
            run(json!({"team": {"in": ["$user.team", "blue"]}}), &anon),
            Compiled::Deny
        );
        // `near` and `exists` would read a `$user` value as distances or a flag.
        assert_eq!(
            run(json!({"team": {"exists": "$user.team"}}), &me),
            Compiled::Deny
        );

        // An empty value counts as missing, so `like` can't match everything.
        let empty = json!({"id": id, "role": "author", "team": ""});
        let empty = Caller {
            user: empty.as_object(),
            ..signed_in("author")
        };
        for op in ["equals", "like", "in", "not_equals"] {
            assert_eq!(
                run(json!({"team": {op: "$user.team"}}), &empty),
                Compiled::Deny,
                "{op}"
            );
        }

        // A value the user doesn't have, or that doesn't fit the field, matches nothing too.
        let bare = json!({"id": id, "role": "author"});
        let bare = Caller {
            user: bare.as_object(),
            ..signed_in("author")
        };
        assert_eq!(run(json!({"team": "$user.team"}), &bare), Compiled::Deny);
        assert_eq!(
            run(json!({"price": {"gt": "$user.team"}}), &me),
            Compiled::Deny
        );
        assert_eq!(run(json!({"status": "$user.team"}), &me), Compiled::Deny);
    }

    #[test]
    fn create_and_field_rules_must_be_static() {
        assert_eq!(
            check(&with_access(json!({"create": {"role": "author"}}))),
            Ok(())
        );
        assert_eq!(
            check(&with_access(json!({"create": {"or": [{"role": "author"}, {"status": "draft"}]}}))),
            Err("access.create: can use only roles, signedIn, true and false, since there's no document to compare yet".into())
        );
        assert_eq!(
            check(&with_field_access(
                "/fields/0/access",
                json!({"read": {"role": "editor"}, "update": {"signedIn": true}})
            )),
            Ok(())
        );
        assert_eq!(
            check(&with_field_access("/fields/0/access", json!({"read": {"status": "published"}}))),
            Err("field `title`: access.read: field rules can use only roles, signedIn, true and false".into())
        );
        // A field inside a row is still top-level data.
        assert_eq!(
            check(&with_field_access(
                "/fields/8/fields/0/access",
                json!({"read": false})
            )),
            Ok(())
        );
        assert_eq!(
            check(&with_field_access("/fields/8/access", json!({"read": false}))),
            Err("field `fields.8`: layout fields hold no data, so access rules go on the fields inside".into())
        );
        assert_eq!(
            check(&with_field_access(
                "/fields/5/fields/0/access",
                json!({"read": false})
            )),
            Ok(())
        );
        // Nested fields take rules at any depth: list rows and named tabs too.
        assert_eq!(
            check(&with_field_access(
                "/fields/6/fields/0/access",
                json!({"update": {"role": "editor"}})
            )),
            Ok(())
        );
        assert_eq!(
            check(&with_field_access(
                "/fields/7/tabs/0/fields/0/access",
                json!({"read": {"signedIn": true}})
            )),
            Ok(())
        );
        assert_eq!(
            check(&with_field_access("/fields/6/fields/0/access", json!({"read": {"status": "draft"}}))),
            Err("field `links.url`: access.read: field rules can use only roles, signedIn, true and false".into())
        );
        assert_eq!(
            check(&with_field_access(
                "/fields/9/access",
                json!({"read": {"role": "editor"}})
            )),
            Ok(())
        );
        assert_eq!(
            check(&with_field_access("/fields/9/access", json!({"update": false}))),
            Err("field `byline`: access.update: virtual and join fields are never written, so they take only a read rule".into())
        );

        // Globals take no create or delete rules.
        let global = |access: Value| {
            schema(json!({"slug": "site", "kind": "global", "access": access,
                          "fields": [{"name": "title", "type": "text"}]}))
        };
        assert_eq!(
            check(&global(
                json!({"read": true, "update": {"title": {"exists": true}}})
            )),
            Ok(())
        );
        for action in ["create", "delete"] {
            assert_eq!(
                check(&global(json!({action: {"role": "editor"}}))),
                Err(format!(
                    "access.{action}: a global is one document that always exists, so it takes no create or delete rule"
                ))
            );
        }
    }

    #[test]
    fn rules_are_checked_against_fields_roles_and_user_fields() {
        let read = |r: Value| check(&with_access(json!({"read": r})));
        assert_eq!(read(json!({"role": ["editor", "author"]})), Ok(()));
        assert_eq!(
            read(json!({"or": [{"role": "ghost"}, true]})),
            Err("access.read: there's no role `ghost`".into())
        );
        assert_eq!(
            check(&with_field_access(
                "/fields/0/access",
                json!({"create": {"role": "ghost"}})
            )),
            Err("field `title`: access.create: there's no role `ghost`".into())
        );

        // Filters are checked as `where` would check them, relationship paths included.
        assert_eq!(
            read(json!({"author.name": "Ann", "price": {"gt": 3}})),
            Ok(())
        );
        assert!(
            read(json!({"nope": "x"}))
                .unwrap_err()
                .starts_with("access.read: where[nope][equals]: ")
        );
        assert!(
            read(json!({"author.nope": "x"}))
                .unwrap_err()
                .starts_with("access.read: where[author.nope][equals]: ")
        );
        assert_eq!(
            read(json!({"price": {"like": "1"}})),
            Err("access.read: where[price][like]: like can't be used on this field".into())
        );
        assert_eq!(
            read(json!({"status": "nope"})),
            Err("access.read: where[status][equals]: expected one of: draft, published".into())
        );
        assert_eq!(
            read(json!({"status": {}})),
            Err("access.read: `status` needs an operator like equals".into())
        );
        assert_eq!(
            read(json!({"status": "draft", "or": [{}]})),
            Err("access.read: or takes a list of conditions".into())
        );

        // `$user` values: the name must exist, and the field and operator must fit; the
        // value itself is only known per request, so any field type is fine.
        for ok in [
            json!({"author": "$user.id"}),
            json!({"title": "$user.role"}),
            json!({"status": "$user.team"}),
            json!({"price": {"in": ["$user.level", 4]}}),
            json!({"author.name": {"not_equals": "$user.name"}}),
        ] {
            assert_eq!(read(ok.clone()), Ok(()), "{ok}");
        }
        assert_eq!(
            read(json!({"status": {"in": ["$user.team", "bogus"]}})),
            Err("access.read: where[status][in]: expected one of: draft, published".into())
        );
        assert_eq!(
            read(json!({"team": {"exists": "$user.team"}})),
            Err("access.read: `$user` values can't be used with exists or near".into())
        );
        // A rule on the document's state would decide which drafts a reader sees.
        for (rule, op) in [
            (json!({"_status": "published"}), "equals"),
            (json!({"_status": {"in": ["$user.team"]}}), "in"),
        ] {
            assert_eq!(
                read(rule),
                Err(format!(
                    "access.read: where[_status][{op}]: `_status` can't be used in an access rule"
                ))
            );
        }
        assert_eq!(
            read(json!({"team": "$user.nope"})),
            Err("access.read: `$user.nope` isn't id, role or a users field".into())
        );
        assert_eq!(
            read(json!({"price": {"like": "$user.team"}})),
            Err("access.read: where[price][like]: like can't be used on this field".into())
        );
        assert!(
            read(json!({"nope": "$user.id"}))
                .unwrap_err()
                .starts_with("access.read: where[nope][equals]: ")
        );
    }

    #[test]
    fn rule_changes_are_option_changes() {
        let old = posts();
        let new = with_access(json!({"read": {"status": "published"}}));
        let d = diff(&old, &new, &Renames::new()).unwrap();
        assert_eq!(d.changes, vec![Change::CollectionOptionsChanged]);
        assert!(!d.is_destructive());

        let new = with_field_access("/fields/0/access", json!({"read": {"role": "editor"}}));
        let d = diff(&old, &new, &Renames::new()).unwrap();
        assert_eq!(
            d.changes,
            vec![Change::OptionsChanged {
                path: "title".into()
            }]
        );
        assert!(!d.is_destructive());

        // A field inside a row is compared as data too.
        let new = with_field_access("/fields/8/fields/0/access", json!({"read": false}));
        let d = diff(&old, &new, &Renames::new()).unwrap();
        assert_eq!(
            d.changes,
            vec![Change::OptionsChanged {
                path: "summary".into()
            }]
        );
    }

    #[test]
    fn versions_refused_where_meaningless() {
        let block = schema(
            json!({"slug": "cta", "kind": "block", "versions": {"drafts": true},
                                  "fields": [{"name": "title", "type": "text"}]}),
        );
        assert_eq!(
            block.check().unwrap_err().to_string(),
            "versions: a shared block has no documents, so it has no versions"
        );
        let posts = |versions: Value, access: Value| {
            let mut v = serde_json::to_value(posts()).unwrap();
            v["versions"] = versions;
            v["access"] = access;
            schema(v)
        };
        let own = json!({"author": {"equals": "$user.id"}});
        for right in ["readDrafts", "publish"] {
            assert_eq!(
                check(&posts(json!({"drafts": false}), json!({right: true}))),
                Err(format!(
                    "access.{right}: needs drafts on, in versions.drafts"
                ))
            );
            assert_eq!(
                check(&posts(json!(null), json!({right: true}))),
                Err(format!(
                    "access.{right}: needs drafts on, in versions.drafts"
                ))
            );
            // A filter, like read: a right on some documents only.
            assert_eq!(
                check(&posts(json!({"drafts": true}), json!({right: own}))),
                Ok(())
            );
        }
        assert_eq!(
            check(&posts(json!(null), json!({"readVersions": true}))),
            Err("access.readVersions: needs versions on".into())
        );
        assert_eq!(
            check(&posts(json!({}), json!({"readVersions": own}))),
            Ok(())
        );
        assert_eq!(
            check(&posts(
                json!({"drafts": true}),
                json!({"readDrafts": {"nope": {"equals": 1}}})
            ))
            .unwrap_err()
            .split(": ")
            .next(),
            Some("access.readDrafts"),
            "filters are checked against the fields"
        );
        let global = schema(
            json!({"slug": "site", "kind": "global", "versions": {"drafts": true},
            "access": {"read": true, "update": true, "readDrafts": true, "readVersions": true, "publish": {"role": "editor"}},
            "fields": [{"name": "title", "type": "text"}]}),
        );
        assert_eq!(global.check(), Ok(()));
        assert_eq!(check(&global), Ok(()));
        let input =
            json!({"readDrafts": true, "readVersions": false, "publish": {"role": "editor"}});
        let a: CollectionAccess = serde_json::from_value(input.clone()).unwrap();
        assert_eq!(a.publish, Some(Rule::Role(vec!["editor".into()])));
        assert_eq!(serde_json::to_value(&a).unwrap(), input);
    }

    #[test]
    fn field_read_rules_cover_drafts_and_versions() {
        let f: Field = serde_json::from_value(
            json!({"name": "secret", "type": "text", "access": {"read": {"role": "editor"}}}),
        )
        .unwrap();
        let author = signed_in("author");
        for action in [Action::Read, Action::ReadDrafts, Action::ReadVersions] {
            assert!(!field_allows(&f, action, &author), "{action:?}");
            assert!(field_allows(&f, action, &signed_in("editor")), "{action:?}");
        }
        assert!(field_allows(&f, Action::Publish, &author));
    }

    #[test]
    fn a_role_is_covered_only_where_rules_let_yours_as_far() {
        let s = schema(json!({"slug": "notes",
            "access": {"update": {"or": [{"role": "viewer"}, {"role": "manager"}]},
                       "read": {"or": [{"title": "open"}, {"role": "viewer"}]}},
            "fields": [{"name": "title", "type": "text",
                        "access": {"update": {"role": "viewer"}}}]}));
        let far = |mine: &str, theirs: &str| {
            lets_through_as_far(&s, &signed_in(mine), &signed_in(theirs), &lookup)
        };
        // `title`'s own rule lets viewers in and managers not.
        assert!(!far("manager", "viewer"));
        assert!(far("viewer", "manager"));
        let open = schema(json!({"slug": "notes",
            "access": {"read": {"or": [{"title": "open"}, {"role": ["viewer", "manager"]}]}},
            "fields": [{"name": "title", "type": "text"}]}));
        assert!(lets_through_as_far(
            &open,
            &signed_in("manager"),
            &signed_in("viewer"),
            &lookup
        ));
        // A filter for them and none for you is not as far.
        assert!(!lets_through_as_far(
            &open,
            &signed_in("author"),
            &signed_in("viewer"),
            &lookup
        ));
        assert!(lets_through_as_far(
            &open,
            &signed_in("author"),
            &signed_in("editor"),
            &lookup
        ));
        // A rule reading the profile: shut to you, it isn't as far, though it's shut to
        // them too without a profile to read.
        let teams = schema(json!({"slug": "boards",
            "access": {"read": {"and": [{"role": "viewer"}, {"team": "$user.team"}]}},
            "fields": [{"name": "team", "type": "text"}]}));
        assert!(!lets_through_as_far(
            &teams,
            &signed_in("manager"),
            &signed_in("viewer"),
            &lookup
        ));
        let anyone = schema(json!({"slug": "boards",
            "access": {"read": {"or": [{"role": "manager"}, {"team": "$user.team"}]}},
            "fields": [{"name": "team", "type": "text"}]}));
        assert!(lets_through_as_far(
            &anyone,
            &signed_in("manager"),
            &signed_in("viewer"),
            &lookup
        ));
    }

    #[test]
    fn a_field_hidden_from_you_is_unwritable_too_unless_its_rule_says() {
        let f: Field = serde_json::from_value(
            json!({"name": "reviewNotes", "type": "text", "access": {"read": {"role": "editor"}}}),
        )
        .unwrap();
        let author = signed_in("author");
        for action in [Action::Create, Action::Update, Action::UpdateGlobal] {
            assert!(!field_allows(&f, action, &author), "{action:?}");
            assert!(field_allows(&f, action, &signed_in("editor")), "{action:?}");
        }
        let f: Field = serde_json::from_value(json!({"name": "reviewNotes", "type": "text",
            "access": {"read": {"role": "editor"}, "update": {"role": "author"}}}))
        .unwrap();
        assert!(field_allows(&f, Action::Update, &author));
        assert!(!field_allows(&f, Action::Create, &author));
    }

    /// A schema whose `hidden` list and `links.url` the viewer can't read.
    fn partly_hidden() -> CollectionSchema {
        schema(json!({"slug": "posts", "fields": [
            {"name": "hidden", "type": "array", "access": {"read": false},
                "fields": [{"name": "n", "type": "text"}]},
            {"name": "links", "type": "array", "fields": [
                {"name": "url", "type": "text", "access": {"read": false}}]},
            {"name": "tags", "type": "text", "hasMany": true},
            {"name": "seo", "type": "group", "fields": [
                {"name": "title", "type": "text"},
                {"name": "note", "type": "text", "access": {"read": false}}]}
        ]}))
    }

    #[test]
    fn a_nul_beside_only_hidden_errors_is_named_for_what_the_caller_sent() {
        // `seo.note` is hidden from the viewer, `seo.title` isn't. The NUL is theirs, so
        // they're told of it, rather than having its absence say something is wrong in
        // what they can't see; whoever sees the note is told only of the note.
        let s = partly_hidden();
        let input = json!({"seo": {"title": "a\u{0}b", "note": 5}});
        let as_caller = |caller: &Caller| {
            let visible = |path: &str, doc: &Map<String, Value>| {
                error_visible(s.data(), path, caller, Some(doc))
            };
            let mode = crate::validate::Mode::Full;
            crate::validate::validate_document_as(mode, s.data(), &input, None, &visible)
                .unwrap_err()
        };
        let e = |path: &str, message: &str| FieldError {
            path: path.into(),
            message: message.into(),
        };
        assert_eq!(
            as_caller(&signed_in("viewer")),
            [e("seo", crate::validate::NUL), hidden_notice()]
        );
        let admin = Caller {
            admin: true,
            ..signed_in("admin")
        };
        assert_eq!(as_caller(&admin), [e("seo.note", "expected text")]);
    }

    #[test]
    fn hiding_an_answer_again_says_once_that_a_hidden_field_needs_fixing() {
        let s = partly_hidden();
        let viewer = signed_in("viewer");
        let e = |path: &str| FieldError {
            path: path.into(),
            message: "expected text".into(),
        };
        // An answer validation already hid, with one more hidden error from elsewhere.
        let answer = vec![e("tags.0"), hidden_notice(), e("hidden.0.n")];
        assert_eq!(
            visible_errors(s.data(), answer, &viewer, None),
            [e("tags.0"), hidden_notice()]
        );
    }

    #[test]
    fn hiding_an_answer_again_caps_what_the_caller_sees() {
        let s = partly_hidden();
        let viewer = signed_in("viewer");
        let e = |path: String| FieldError {
            path,
            message: "doesn't match any document in the related collection".into(),
        };
        // Thousands of hidden errors from a check that knew nothing of the caller.
        let mut answer: Vec<_> = (0..3_000).map(|i| e(format!("links.{i}.url"))).collect();
        answer.extend((0..2).map(|i| e(format!("tags.{i}"))));
        let got = visible_errors(s.data(), answer, &viewer, None);
        assert_eq!(
            got,
            [e("tags.0".into()), e("tags.1".into()), hidden_notice()]
        );
        let many: Vec<_> = (0..3_000).map(|i| e(format!("tags.{i}"))).collect();
        let got = visible_errors(s.data(), many, &viewer, None);
        assert_eq!(got.len(), crate::validate::MAX_ERRORS + 1);
        assert_eq!(
            got[crate::validate::MAX_ERRORS].message,
            "and more errors, not listed"
        );
        // Hiding it once more changes nothing.
        assert_eq!(visible_errors(s.data(), got.clone(), &viewer, None), got);
    }

    /// A schema whose `hidden` list and `links.url` the viewer can't read, and what
    /// validating `input` tells the viewer, with how many paths were asked about.
    fn seen_by_viewer(input: Value) -> (Vec<FieldError>, usize) {
        let s = partly_hidden();
        let viewer = signed_in("viewer");
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let visible = |path: &str, doc: &Map<String, Value>| {
            asked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            error_visible(s.data(), path, &viewer, Some(doc))
        };
        let mode = crate::validate::Mode::Full;
        let got = crate::validate::validate_document_as(mode, s.data(), &input, None, &visible);
        (got.unwrap_err(), asked.into_inner())
    }

    fn hidden_notice() -> FieldError {
        FieldError {
            path: String::new(),
            message: crate::validate::HIDDEN_ERRORS.into(),
        }
    }

    #[test]
    fn errors_on_hidden_fields_leave_the_cap_to_those_the_caller_sees() {
        let (got, _) = seen_by_viewer(json!({
            "hidden": vec![json!({"n": 1}); 5_000],
            "links": vec![json!({"url": 1}); 5_000],
            "tags": [1, 2, 3]
        }));
        let tag = |i: usize| FieldError {
            path: format!("tags.{i}"),
            message: "expected text".into(),
        };
        assert_eq!(got, [tag(0), tag(1), tag(2), hidden_notice()]);
    }

    #[test]
    fn errors_the_caller_sees_are_still_capped() {
        let (got, _) = seen_by_viewer(json!({
            "hidden": vec![json!({"n": 1}); 5_000],
            "tags": vec![json!(1); 5_000]
        }));
        let max = crate::validate::MAX_ERRORS;
        assert_eq!(got.len(), max + 2);
        assert_eq!(got[0].path, "tags.0");
        assert_eq!(got[max - 1].path, "tags.999");
        assert_eq!(got[max].path, "");
        assert_eq!(got[max].message, "and more errors, not listed");
        assert_eq!(got[max + 1], hidden_notice());
    }

    #[test]
    fn bad_markdown_in_hidden_fields_leaves_the_cap_to_what_the_caller_sees() {
        let s = schema(json!({"slug": "posts", "fields": [
            {"name": "hidden", "type": "array", "access": {"read": false},
                "fields": [{"name": "body", "type": "richText"}]},
            {"name": "body", "type": "richText"}
        ]}));
        let viewer = signed_in("viewer");
        let mut input = json!({"hidden": vec![json!({"body": {"format": 0}}); 5_000],
            "body": {"format": 0}});
        let doc = input.as_object().unwrap().clone();
        let visible = |path: &str| error_visible(s.data(), path, &viewer, Some(&doc));
        let got = crate::validate::markdown_inputs(s.data(), &mut input, &visible).unwrap_err();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].path, "body");
        assert_eq!(got[1], hidden_notice());
    }

    #[test]
    fn a_body_of_millions_of_hidden_errors_is_checked_in_linear_time() {
        use std::sync::mpsc::RecvTimeoutError;
        use std::time::Duration;
        // Up to about 5 MiB of bad rows, all on fields the viewer can't read, so nothing they
        // see stops the check early. A list they can't see stops at its first error; one they
        // can, whose rows hold a field they can't, asks once a row and once for the list.
        // The paths asked about are the exact growth check. CPU time is the other: one body
        // of 8n rows against eight bodies of n, back to back, so both runs do as much work as
        // each other. Linear work takes about as long either way, and may take at most 3
        // times as long; quadratic work takes 8 times as long. The runs take turns and the
        // fastest of each is kept. A generous bound on the whole makes quadratic work fail
        // rather than hang: a hang guard, not the measure.
        type Case = (fn(usize) -> Value, usize, fn(usize) -> usize);
        let cases: [Case; 2] = [
            (|n| json!({"hidden": vec![json!(1); n]}), 2_500_000, |_| 2),
            (
                |n| json!({"links": vec![json!({"url": 1}); n]}),
                500_000,
                |n| n + 1,
            ),
        ];
        for (input, rows, most) in cases {
            // How long checking `bodies` bodies of `n` rows each takes, back to back.
            let time = move |bodies: usize, n: usize| {
                let inputs: Vec<Value> = (0..bodies).map(|_| input(n)).collect();
                let start = crate::cpu_time();
                for input in inputs {
                    let (got, asked) = seen_by_viewer(input);
                    assert!(asked <= most(n), "{asked} paths asked about");
                    assert_eq!(got, [hidden_notice()]);
                }
                crate::cpu_time() - start
            };
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                time(1, rows / 8); // warm-up
                let (mut eight, mut one) = (Duration::MAX, Duration::MAX);
                for _ in 0..3 {
                    eight = eight.min(time(8, rows / 8));
                    one = one.min(time(1, rows));
                }
                tx.send((eight, one))
            });
            let (eight, one) = match rx.recv_timeout(Duration::from_secs(120)) {
                Ok(times) => times,
                Err(RecvTimeoutError::Timeout) => panic!("checking {rows} rows took 2 minutes"),
                Err(RecvTimeoutError::Disconnected) => panic!("a run failed: see above"),
            };
            eprintln!(
                "{rows} rows: {one:?} in one body, {eight:?} in eight ({:.1}x)",
                one.as_secs_f64() / eight.as_secs_f64()
            );
            assert!(
                one < eight * 3,
                "{rows} rows took {one:?} in one body, {eight:?} in eight"
            );
        }
    }
}
