//! Every place that builds SQL from strings is listed in `security/audit/sql-construction.md`
//! with why its inputs can't carry user text. A new one fails here until it is reviewed and
//! listed. No database needed.

use std::path::{Path, PathBuf};

/// What a `format!` literal must start with to count as SQL.
const KEYWORDS: [&str; 8] = [
    "SELECT", "INSERT", "UPDATE", "DELETE", "CREATE", "DROP", "ALTER", "WITH",
];

/// Whether `line` hands a query string to sqlx without its compile-time check:
/// `AssertSqlSafe(`, or `QueryBuilder` then `::new(` or `::with_arguments(`, with any
/// `::<...>` between.
fn marked(line: &str) -> bool {
    line.contains("AssertSqlSafe(")
        || line.match_indices("QueryBuilder").any(|(i, m)| {
            let rest = &line[i + m.len()..];
            let rest = match rest.strip_prefix("::<") {
                Some(generic) => generic.find('>').map_or("", |end| &generic[end + 1..]),
                None => rest,
            };
            rest.starts_with("::new(") || rest.starts_with("::with_arguments(")
        })
}

/// The (file, function) of each row of the document's tables: the first two cells, each
/// one backquoted name.
fn rows(doc: &str) -> Vec<(String, String)> {
    doc.lines()
        .filter_map(|l| {
            let mut cells = l.trim().strip_prefix('|')?.split('|').map(str::trim);
            let name = |c: &str| {
                c.strip_prefix('`')
                    .and_then(|c| c.strip_suffix('`'))
                    .map(str::to_owned)
            };
            Some((name(cells.next()?)?, name(cells.next()?)?))
        })
        .collect()
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Whether the `format!(` arguments in `rest` open with a string literal that starts with a
/// SQL keyword, allowing for a raw string and for the literal being on the next line.
fn sql_literal(rest: &str) -> bool {
    let rest = rest.trim_start();
    let rest = rest
        .strip_prefix('r')
        .unwrap_or(rest)
        .trim_start_matches('#');
    let Some(body) = rest.strip_prefix('"') else {
        return false;
    };
    let body = body.trim_start();
    KEYWORDS.iter().any(|k| {
        body.strip_prefix(k).is_some_and(|after| {
            !after.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        })
    })
}

/// The name of the function `line` declares, if it declares one.
fn declared_fn(line: &str) -> Option<&str> {
    let mut words = line.split_whitespace();
    while let Some(word) = words.next() {
        match word {
            "fn" => {
                let name = words.next()?;
                let end = name.find(['(', '<']).unwrap_or(name.len());
                return Some(&name[..end]);
            }
            "async" | "const" | "unsafe" | "extern" => {}
            w if w.starts_with("pub") => {}
            _ => return None,
        }
    }
    None
}

/// Each (file, enclosing function) in `text` that builds SQL from strings.
fn sites(file: &str, text: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    let mut offset = 0;
    for (n, line) in lines.iter().enumerate() {
        if !line.trim_start().starts_with("//") {
            let built = line
                .match_indices("format!(")
                .any(|(i, m)| sql_literal(&text[offset + i + m.len()..]));
            if marked(line) || built {
                let function = lines[..=n]
                    .iter()
                    .rev()
                    .find_map(|l| declared_fn(l))
                    .unwrap_or("(top level)");
                found.push((file.to_owned(), function.to_owned()));
            }
        }
        offset += line.len() + 1;
    }
    found
}

#[test]
fn every_built_sql_site_is_listed() {
    let root = root();
    let doc_path = root.join("security/audit/sql-construction.md");
    let doc = std::fs::read_to_string(&doc_path)
        .unwrap_or_else(|e| panic!("reading {}: {e}", doc_path.display()));
    let mut files = Vec::new();
    for krate in std::fs::read_dir(root.join("crates")).unwrap() {
        let src = krate.unwrap().path().join("src");
        if src.is_dir() {
            rust_files(&src, &mut files);
        }
    }
    files.sort();
    let mut all = Vec::new();
    for path in &files {
        let rel = path
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        all.extend(sites(&rel, &std::fs::read_to_string(path).unwrap()));
    }
    all.dedup();
    assert!(
        all.iter()
            .any(|(f, _)| f == "crates/tachyon-db/src/query.rs"),
        "the walk found none of the known sites: {all:?}"
    );
    // A site is listed when a table row names its file and function in its first two cells.
    let listed = rows(&doc);
    let missing: Vec<String> = all
        .iter()
        .filter(|site| !listed.contains(site))
        .map(|(file, function)| format!("  {file}  {function}"))
        .collect();
    assert!(
        missing.is_empty(),
        "SQL built from strings, not listed in security/audit/sql-construction.md. \
         Review each and add a row saying why its inputs can't carry user text:\n{}",
        missing.join("\n")
    );
    // Every row still names a function its file declares, so the list can't drift.
    let stale: Vec<String> = listed
        .iter()
        .filter(|(file, function)| {
            std::fs::read_to_string(root.join(file)).map_or(true, |t| {
                !t.lines().any(|l| declared_fn(l) == Some(function.as_str()))
            })
        })
        .map(|(file, function)| format!("  {file}  {function}"))
        .collect();
    assert!(
        stale.is_empty(),
        "rows in security/audit/sql-construction.md whose function is gone from its file. \
         Remove or update each:\n{}",
        stale.join("\n")
    );
}

#[test]
fn the_detector_sees_what_it_should() {
    assert!(sql_literal(" \"SELECT 1\""));
    assert!(sql_literal("\n    r#\"WITH x AS (SELECT 1)\"#"));
    assert!(!sql_literal("\"SELECTED {n}\""));
    assert!(!sql_literal("\"ON documents\""));
    assert!(!sql_literal("\"{prefix}SELECT\""));
    assert_eq!(declared_fn("    pub(crate) async fn ddl(conn"), Some("ddl"));
    assert_eq!(declared_fn("fn page_query<'q>(f"), Some("page_query"));
    assert_eq!(declared_fn("let f = fn_ptr;"), None);
    assert!(marked("QueryBuilder::<sqlx::Postgres>::new(\"\")"));
    assert!(marked("QueryBuilder::with_arguments(sql, args)"));
    assert!(!marked("fn f(qb: &mut QueryBuilder<Postgres>) {"));
    let doc =
        "| File | Function |\n|---|---|\n| `a.rs` | `f` | names `g` too |\nSee `a.rs` and `h`.\n";
    assert_eq!(rows(doc), [("a.rs".into(), "f".into())]);
    let text = "fn a() {\n    sqlx::query(sqlx::AssertSqlSafe(x));\n}\nfn b() {\n    let s = format!(\n        \"DROP INDEX {n}\"\n    );\n    // format!(\"DELETE\")\n}\n";
    assert_eq!(
        sites("f.rs", text),
        [("f.rs".into(), "a".into()), ("f.rs".into(), "b".into())]
    );
}
