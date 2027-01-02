//! The shared blocks a WordPress import needs and the checks that plan them [M11].
//!
//! S6 turns block markup into rich text holding `html`, `embed`, `gallery`, `buttons`
//! and `columns` blocks. A site's existing `content` field won't list them, so every
//! converted body would fail its validation: the plan creates the blocks that are
//! missing, adds the `blockRef`s the mapped field lacks, and refuses a slug already
//! taken by something of another shape (the `map` option renames ours).

use serde_json::{Value, json};
use tachyon_core::schema::{CollectionSchema, Field, FieldKind};

/// The shared blocks S6's output may hold.
pub const STANDARD: [&str; 5] = ["html", "embed", "gallery", "buttons", "columns"];

/// The standard shared block `slug` (one of `STANDARD`), its images from the upload
/// collection `media`. `columns` holds rich text taking the other four by reference and
/// linking to `links` (the collections the body's own field links to, so a link to an
/// imported page inside a column is a link to that document too) and to `media`.
///
/// # Panics
///
/// When `slug` isn't one of `STANDARD`.
pub fn standard_block(slug: &str, media: &str, links: &[&str]) -> CollectionSchema {
    let text = |name: &str| json!({"name": name, "type": "text"});
    let fields = match slug {
        "html" => json!([{"name": "code", "type": "code", "language": "html"}]),
        "embed" => json!([text("url"), text("provider"), text("caption")]),
        "gallery" => json!([
            {"name": "images", "type": "upload", "relationTo": media, "hasMany": true},
            text("caption")
        ]),
        "buttons" => json!([{"name": "buttons", "type": "array", "fields": [
            text("text"), text("url"), {"name": "newTab", "type": "checkbox"}]}]),
        "columns" => {
            let refs: Vec<Value> = STANDARD[..4]
                .iter()
                .map(|s| json!({"blockRef": s}))
                .collect();
            let mut to: Vec<&str> = links.to_vec();
            if !to.contains(&media) {
                to.push(media);
            }
            json!([{"name": "columns", "type": "array", "fields": [
                text("width"),
                {"name": "content", "type": "richText", "blocks": refs, "relationTo": to,
                 "upload": {"collections": {media: {}}}}]}])
        }
        _ => panic!("`{slug}` isn't a standard block"),
    };
    serde_json::from_value(json!({"slug": slug, "kind": "block", "fields": fields}))
        .expect("the standard blocks are valid schemas")
}

/// Whether `existing` can stand for `wanted`, so what S6 writes for `wanted` validates
/// against it: the same kind; every field `wanted` has present with the same type, an
/// upload or relationship to the same collections as one or many alike, a rich text
/// field taking every block `wanted`'s does and linking everywhere it does, the fields
/// of arrays and groups alike; and no field `wanted` lacks that a row must carry.
pub fn fits(existing: &CollectionSchema, wanted: &CollectionSchema) -> bool {
    existing.kind == wanted.kind && fields_fit(&existing.fields, &wanted.fields)
}

fn fields_fit(have: &[Field], want: &[Field]) -> bool {
    let extra_required = have
        .iter()
        .any(|h| h.required && !want.iter().any(|w| w.name == h.name));
    !extra_required
        && want.iter().all(|w| {
            have.iter()
                .any(|h| h.name == w.name && kind_fits(&h.kind, &w.kind))
        })
}

fn kind_fits(have: &FieldKind, want: &FieldKind) -> bool {
    use FieldKind as K;
    if std::mem::discriminant(have) != std::mem::discriminant(want) {
        return false;
    }
    match (have, want) {
        (K::Array { fields: h, .. }, K::Array { fields: w, .. })
        | (K::Group { fields: h }, K::Group { fields: w }) => fields_fit(h, w),
        (
            K::Upload {
                relation_to: h,
                has_many: hm,
                ..
            },
            K::Upload {
                relation_to: w,
                has_many: wm,
                ..
            },
        )
        | (
            K::Relationship {
                relation_to: h,
                has_many: hm,
                ..
            },
            K::Relationship {
                relation_to: w,
                has_many: wm,
                ..
            },
        ) => h == w && hm == wm,
        (
            K::RichText {
                blocks: h,
                relation_to: hl,
                ..
            },
            K::RichText {
                blocks: w,
                relation_to: wl,
                ..
            },
        ) => {
            w.iter().all(|wb| h.iter().any(|hb| hb.slug() == wb.slug()))
                && wl.iter().all(|l| hl.contains(l))
        }
        _ => true,
    }
}

/// The slugs of `wanted` that the rich text `field` doesn't list among its blocks,
/// inline or shared, in `wanted`'s order; all of them for a field that isn't rich text.
pub fn missing_refs(field: &Field, wanted: &[&str]) -> Vec<String> {
    let listed: Vec<&str> = match &field.kind {
        FieldKind::RichText { blocks, .. } => blocks.iter().map(|b| b.slug()).collect(),
        _ => Vec::new(),
    };
    wanted
        .iter()
        .filter(|w| !listed.contains(w))
        .map(|w| (*w).to_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use tachyon_core::richtext::blocks_in::from_blocks;
    use tachyon_core::richtext::{HtmlCtx, ImgRef, LinkRef, validate};

    use super::*;

    fn schema(v: Value) -> CollectionSchema {
        serde_json::from_value(v).unwrap()
    }

    fn standard() -> Vec<CollectionSchema> {
        STANDARD
            .iter()
            .map(|s| standard_block(s, "media", &["posts"]))
            .collect()
    }

    /// The standard blocks and an upload collection, found by slug.
    fn site() -> Vec<CollectionSchema> {
        let mut all = standard();
        all.push(schema(
            json!({"slug": "media", "upload": true, "fields": []}),
        ));
        all.push(schema(json!({"slug": "posts", "fields": []})));
        all
    }

    #[test]
    fn standard_blocks_pass_schema_checks() {
        let all = site();
        let lookup = |slug: &str| all.iter().find(|s| s.slug == slug);
        for block in standard() {
            assert_eq!(block.kind.as_str(), "block");
            block
                .check()
                .unwrap_or_else(|e| panic!("{}: {e}", block.slug));
            let expanded = block
                .expand(lookup)
                .unwrap_or_else(|e| panic!("{}: {e}", block.slug));
            expanded
                .check_link_targets(lookup)
                .unwrap_or_else(|e| panic!("{}: {e}", block.slug));
            assert!(fits(&block, &block));
        }
        // A posts collection whose content lists them all takes the fixture's block
        // post, converted, as it is.
        let posts = schema(json!({"slug": "posts", "fields": [
            {"name": "content", "type": "richText", "relationTo": ["posts", "media"],
             "upload": {"collections": {"media": {}}},
             "blocks": STANDARD.iter().map(|s| json!({"blockRef": s})).collect::<Vec<_>>()}
        ]}));
        posts.check().unwrap();
        let posts = posts.expand(lookup).unwrap();
        posts.check_link_targets(lookup).unwrap();
        let kind = &posts.fields[0].kind;
        let xml = include_str!("../tests/fixtures/small.xml");
        let body = &xml[xml.find("Every block in the harbour").unwrap()..];
        let start = "<content:encoded><![CDATA[";
        let body = &body[body.find(start).unwrap() + start.len()..];
        let body = &body[..body.find("]]>").unwrap()];
        let images = |img: &ImgRef| {
            img.id
                .filter(|id| (50..=52).contains(id))
                .map(|id| LinkRef::Doc {
                    collection: "media".into(),
                    id: format!("0199d5c4-0000-7000-8000-{id:012x}")
                        .parse()
                        .unwrap(),
                })
        };
        let ctx = HtmlCtx {
            kind,
            images: &images,
            internal: &|_| None,
        };
        let (doc, losses, summary) = from_blocks(body, &ctx, &|_| None);
        assert_eq!(validate(&doc, kind, "content"), Ok(()));
        assert_eq!(losses.get("invalid"), 0, "{losses:?}");
        for block in ["core/gallery", "core/embed", "core/buttons", "core/columns"] {
            assert_eq!(summary.seen[block].1, 0, "{block} kept as markup");
        }
    }

    /// The posts collection an import maps to, its content taking the standard blocks,
    /// expanded as the API serves it.
    fn posts(links: &[&str]) -> CollectionSchema {
        let mut all: Vec<CollectionSchema> = STANDARD
            .iter()
            .map(|s| standard_block(s, "media", links))
            .collect();
        all.push(schema(
            json!({"slug": "media", "upload": true, "fields": []}),
        ));
        let posts = schema(json!({"slug": "posts", "fields": [
            {"name": "content", "type": "richText", "relationTo": ["posts", "media"],
             "upload": {"collections": {"media": {}}},
             "blocks": STANDARD.iter().map(|s| json!({"blockRef": s})).collect::<Vec<_>>()}
        ]}));
        posts
            .expand(|slug: &str| all.iter().find(|s| s.slug == slug))
            .unwrap()
    }

    #[test]
    fn a_link_to_an_imported_page_inside_a_column_stays_a_link_to_it() {
        let body = "<!-- wp:columns --><div class=\"wp-block-columns\"><!-- wp:column -->\
            <div class=\"wp-block-column\"><!-- wp:paragraph --><p><a href=\"http://example.com/hello/\">\
            hi</a></p><!-- /wp:paragraph --></div><!-- /wp:column --></div><!-- /wp:columns -->";
        let internal = |h: &str| {
            (h == "http://example.com/hello/").then(|| LinkRef::Doc {
                collection: "posts".into(),
                id: "0199d5c4-0000-7000-8000-000000000001".parse().unwrap(),
            })
        };
        for (links, lost) in [(&["posts"][..], 0), (&[][..], 1)] {
            let posts = posts(links);
            let kind = &posts.fields[0].kind;
            let ctx = HtmlCtx {
                kind,
                images: &|_| None,
                internal: &internal,
            };
            let (doc, losses, _) = from_blocks(body, &ctx, &|_| None);
            assert_eq!(validate(&doc, kind, "content"), Ok(()));
            assert_eq!(losses.get("internal-link"), lost, "{links:?}");
            let link = &doc["content"][0]["attrs"]["fields"]["columns"][0]["content"]["content"][0]
                ["content"][0]["marks"][0]["attrs"];
            assert_eq!(link.get("doc").is_some(), lost == 0, "{link}");
        }
    }

    #[test]
    fn a_taken_slug_of_another_shape_does_not_fit() {
        let wanted = standard_block("embed", "media", &[]);
        // A collection of that name, not a shared block.
        let mut collection = wanted.clone();
        collection.kind = tachyon_core::schema::CollectionKind::Collection;
        assert!(!fits(&collection, &wanted));
        // A shared block missing a field, or with one of another type.
        let short = schema(json!({"slug": "embed", "kind": "block", "fields": [
            {"name": "url", "type": "text"}, {"name": "caption", "type": "text"}]}));
        assert!(!fits(&short, &wanted));
        let retyped = schema(json!({"slug": "embed", "kind": "block", "fields": [
            {"name": "url", "type": "textarea"}, {"name": "provider", "type": "text"},
            {"name": "caption", "type": "text"}]}));
        assert!(!fits(&retyped, &wanted));
        // Inside an array too.
        let buttons = schema(json!({"slug": "buttons", "kind": "block", "fields": [
            {"name": "buttons", "type": "array", "fields": [
                {"name": "text", "type": "text"}, {"name": "url", "type": "text"}]}]}));
        assert!(!fits(&buttons, &standard_block("buttons", "media", &[])));
        // An upload to another collection, or to one file where we need many.
        let gallery = standard_block("gallery", "media", &[]);
        for (to, many) in [("files", true), ("media", false)] {
            let other = schema(json!({"slug": "gallery", "kind": "block", "fields": [
                {"name": "images", "type": "upload", "relationTo": to, "hasMany": many},
                {"name": "caption", "type": "text"}]}));
            assert!(!fits(&other, &gallery), "{to} {many}");
        }
        // A field our rows won't carry that a row must have.
        let required = schema(json!({"slug": "embed", "kind": "block", "fields": [
            {"name": "url", "type": "text"}, {"name": "provider", "type": "text"},
            {"name": "caption", "type": "text"},
            {"name": "ratio", "type": "number", "required": true}]}));
        assert!(!fits(&required, &wanted));
        // Rich text that doesn't take a block ours holds.
        let columns = standard_block("columns", "media", &[]);
        let narrow = schema(json!({"slug": "columns", "kind": "block", "fields": [
            {"name": "columns", "type": "array", "fields": [
                {"name": "width", "type": "text"},
                {"name": "content", "type": "richText",
                 "blocks": [{"blockRef": "html"}]}]}]}));
        assert!(!fits(&narrow, &columns));
        // Rich text that can't link where ours does: an old columns block linking only
        // to files would keep every link to an imported page as its old URL.
        let linked = standard_block("columns", "media", &["posts"]);
        assert!(!fits(&columns, &linked));
        assert!(fits(&linked, &columns));
        assert!(fits(&columns, &columns));
        // More than we need is fine.
        let wider = schema(json!({"slug": "embed", "kind": "block", "fields": [
            {"name": "url", "type": "text"}, {"name": "provider", "type": "text"},
            {"name": "caption", "type": "text"}, {"name": "ratio", "type": "number"}]}));
        assert!(fits(&wider, &wanted));
    }

    #[test]
    fn missing_refs_lists_only_what_the_field_lacks() {
        let field: Field = serde_json::from_value(json!({"name": "content", "type": "richText",
        "blocks": [
            {"blockRef": "embed"},
            {"slug": "html", "fields": [{"name": "code", "type": "code"}]},
            {"blockRef": "cta"}
        ]}))
        .unwrap();
        assert_eq!(
            missing_refs(&field, &STANDARD),
            ["gallery", "buttons", "columns"]
        );
        let plain: Field =
            serde_json::from_value(json!({"name": "content", "type": "richText"})).unwrap();
        assert_eq!(missing_refs(&plain, &STANDARD), STANDARD);
        let text: Field = serde_json::from_value(json!({"name": "t", "type": "text"})).unwrap();
        assert_eq!(missing_refs(&text, &["html"]), ["html"]);
    }
}
