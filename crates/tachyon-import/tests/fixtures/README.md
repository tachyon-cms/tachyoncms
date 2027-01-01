# WXR test fixtures

`small.xml` is a hand-written WordPress export (WXR 1.2) for a made-up site,
`https://example.com`. Nothing in it comes from a real site or person, and it
is not copied from any other project's test data. It is MIT-licensed like the
rest of the repository.

## Counts

`tests/fixture.rs` checks these rows against the file by plain string scan.

| post_type  | n  |
|------------|----|
| post       | 10 |
| page       | 5  |
| attachment | 4  |
| revision   | 1  |
| wp_block   | 1  |
| product    | 1  |

| element        | n |
|----------------|---|
| wp:author      | 2 |
| wp:category    | 3 |
| wp:tag         | 2 |
| wp:term        | 1 |
| wp:comment     | 2 |

## What each part exercises

- **Authors:** `ana` (`ana@example.com`, meant to match a test user) and `ben` (no match).
- **Terms:** categories `news` > `local` (child) and `guides`; tags `rust`, `cms`; one custom taxonomy term (`genre` / `fiction`).
- **Attachments (4):** `harbour-scaled.jpg` (a `-scaled` file, has `_wp_attachment_image_alt`), `lighthouse.jpg` (a body references its `-300x200` size), `market.jpg` on `https://i0.wp.com/example.com/…`, and a PDF.
- **Statuses:** `publish`, `draft` and `pending` (`post_date_gmt` is `0000-00-00 00:00:00`), `private`, `future`, `trash`, an `inherit` revision, and a `publish` post with a `wp:post_password`.
- **Classic post (id 10):** blank-line paragraphs, `[caption]`, `[gallery ids]`, `[embed]`, an unknown shortcode, `<font>`, `<iframe>`, a `javascript:` link, a table, internal links on `http://example.com/…` and `https://www.example.com/…`, three kinds of post meta (`_thumbnail_id`, `_edit_lock`, `custom_key`), two comments.
- **Block post (id 11):** paragraph, heading, list and list-item, quote, pullquote, code, preformatted, table, separator, verse, image, gallery, embed, buttons and button, columns and column, group, cover, media-text, row, stack, html, shortcode, `core/block` (ref to the `wp_block` item, id 30), more, nextpage, spacer, one unmapped core block (`core/latest-posts`), one third-party block (`jetpack/slideshow`), classic text between and after blocks, and the same two internal link forms.
- **Pages:** `team` (id 20) comes before its parent `about` (id 21); two pages share the slug `overview` under different parents (ids 22 and 24).
- **Unknown type:** one `product` item.
- **Awkward values:** the title `Tom &amp;amp; Jerry&#8217;s` in CDATA, a percent-encoded non-ASCII slug, a forbidden control character (U+0001) in the draft's body, and a second item that repeats `wp:post_id` 10.
