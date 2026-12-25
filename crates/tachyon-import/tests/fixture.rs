//! The fixture's README counts must match `small.xml`.

use std::collections::BTreeMap;

const XML: &str = include_str!("fixtures/small.xml");
const README: &str = include_str!("fixtures/README.md");

/// Rows of the README tables as `first cell -> n`, for rows whose second cell is a number.
fn rows() -> BTreeMap<String, usize> {
    README
        .lines()
        .filter_map(|l| {
            let mut cells = l.trim().strip_prefix('|')?.split('|').map(str::trim);
            let (key, n) = (cells.next()?, cells.next()?.parse().ok()?);
            Some((key.to_string(), n))
        })
        .collect()
}

#[test]
fn the_readme_counts_match_the_fixture() {
    let rows = rows();
    for t in [
        "post",
        "page",
        "attachment",
        "revision",
        "wp_block",
        "product",
    ] {
        let n = XML
            .matches(&format!("<wp:post_type><![CDATA[{t}]]></wp:post_type>"))
            .count();
        assert_eq!(rows.get(t), Some(&n), "post_type {t}");
    }
    for e in [
        "wp:author",
        "wp:category",
        "wp:tag",
        "wp:term",
        "wp:comment",
    ] {
        let n = XML.matches(&format!("<{e}>")).count();
        assert_eq!(rows.get(e), Some(&n), "element {e}");
    }
    assert_eq!(rows.len(), 11, "no row without a check");
}
