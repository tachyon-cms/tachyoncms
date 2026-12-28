# Authentication and access: the internal audit

Before an outside reviewer reads a line of TachyonCMS, we ran nine checks of our own
against who can sign in, what each caller can reach, and what a refusal gives away. This
is the record: for each check, what we tried, what we found, the test that proves the
result today, and every finding with its issue, pull request or accepted-risk number.

Every check landed as tests in the repository, so each result holds for the code it's
committed with. Every test named in a `Test` column below is checked by
`every_cited_test_exists` (`crates/tachyon-api/tests/inventory.rs`), which reads this file
as it reads the [threat model](../threat-model.md), so a renamed or deleted test fails CI.
Two pieces of item 8 are proved on a branch this file isn't on yet. They sit in a table of
their own under [Tests on another branch](#tests-on-another-branch), and the guard checks
them once that branch merges and they move into a `Test` column.

Row IDs such as `E3-2` and `A24` are the threat model's. The route inventory is
[`routes.md`](../routes.md).

## Contents

- [Results](#results)
- [How the suites were checked](#how-the-suites-were-checked)
- [1. Authorization matrix](#1-authorization-matrix)
- [2. Hidden-field canary sweep](#2-hidden-field-canary-sweep)
- [3. Oracles](#3-oracles)
- [4. Session and key lifecycle](#4-session-and-key-lifecycle)
- [5. Cross-site](#5-cross-site)
- [6. Limits](#6-limits)
- [7. SQL construction](#7-sql-construction)
- [8. Admin](#8-admin)
- [9. Uploads and fetch](#9-uploads-and-fetch)
- [Findings](#findings)
- [Accepted risks this audit relies on](#accepted-risks-this-audit-relies-on)
- [The unique-clash decision](#the-unique-clash-decision)
- [Still open](#still-open)
- [Tests on another branch](#tests-on-another-branch)

## Results

| Check | Result | Test |
|---|---|---|
| 1. Authorization matrix | Every route answers every principal as the route table says. One status-code mismatch found and fixed | `content_routes_answer_each_principal_as_the_table_says` |
| 2. Hidden-field canary sweep | No hidden value in any body or header, except a slug made from a hidden field: open, PR #703 | `a_viewer_never_sees_the_canary_on_any_data_route` |
| 3. Oracles | No read oracle beyond the documented unique clash. Two write-side channels found and fixed, others accepted with reasons | `filters_on_a_hidden_field_are_refused_or_ignored` |
| 4. Session and key lifecycle | Every end of a session or key takes effect on the next request; no key can make a key | `a_deleted_users_session_and_keys_stop_at_once` |
| 5. Cross-site | Every cookie write refuses a foreign or missing `Origin`; only the two preview routes send CORS headers | `every_cookie_write_refuses_a_foreign_or_missing_origin` |
| 6. Limits | No way around a rate rule. A credential flood that could crowd out signed-in callers was found and fixed | `path_case_and_trailing_slashes_dont_escape_a_rule` |
| 7. SQL construction | No site builds SQL from request text | `every_built_sql_site_is_listed` |
| 8. Admin | No markup runs in any view; no inline or eval script is allowed | `the_nonce_differs_per_response_and_matches_every_script` |
| 9. Uploads and fetch | Every suite mapped to its rows; gaps closed with tests; no vulnerability | `double_extensions_go_by_the_bytes_and_the_last_one` |

## How the suites were checked

A test that passes proves nothing until it's been seen to fail. For every suite below we
broke the product on purpose, one change at a time (a gate loosened, a field left
unstripped, a header trusted), ran the suite, and put the code back. A suite went in only
when it caught each of those changes itself, with a failure line that names the route,
the caller and what went wrong. Over the nine checks that came to more than a hundred
deliberate breakages; the ones a suite first missed are why several of the tests below
exist.

Every check ran against a real Postgres, through the same router the server builds, as the
callers the server knows: no credential, each built-in role by cookie and by bearer token,
a custom role, API keys of every scope and owner, share links, preview tokens, and
credentials that have ended.

## 1. Authorization matrix

For every route in the inventory and every kind of caller, the exact status the route table's
`Who` column and the collection's rules say it should get.

- 95 routes (every row of `routes.md`) by 46 principals: 4,370 requests, each checked for its
  exact status. A 4xx body must carry no value the row's documents hold.
- The 46: signed out; Viewer, Author on their own and on another's document, Editor and Admin
  by cookie; each role by bearer token; API keys in 13 scopes (including scopes naming another
  collection, `*:read`, and a two-scope key); 8 keys owned by Viewers and Authors; an
  `admin`-scoped key owned by an Editor; a custom role; a share link; a preview token; and 11
  ended credentials: expired and stale sessions, a deleted user's credentials, expired and
  revoked keys, share links revoked, expired or outlived by their minter's role or email, and
  an expired preview token.
- On top of the role defaults, the same routes under varied rules (filters, roles,
  `signedIn`, drafts by role, hidden fields), and every token checked to reach its own
  document and nothing else.
- A route added without a matrix row fails, and a route added outside the shared table fails
  before that.

**Result.** Every pair answers as expected. One mismatch: `POST /api/auth/logout` answered an
API key 401 "Sign in first." where its sibling session-only routes answer 403. Nobody gained
access; the message was wrong. Fixed here, with its own test.

The anonymous `200` on `GET /api/users/access` was carried here to be checked against the
known leaks. It isn't one: a caller who may not see a user gets exactly `{}`, and the matrix
checks the body for every principal. The `users` collection's own rules remain the planned
item E4-3.

| What it proves | Test |
|---|---|
| Auth, setup, users and access routes | `auth_routes_answer_each_principal_as_the_table_says` |
| Content routes | `content_routes_answer_each_principal_as_the_table_says`, `more_content_routes_answer_each_principal_as_the_table_says` |
| Globals | `global_routes_answer_each_principal_as_the_table_says`, `more_global_routes_answer_each_principal_as_the_table_says` |
| Schemas, jobs, roles, admin files, probes | `admin_routes_answer_each_principal_as_the_table_says` |
| Real rules on every rules-decided route, by caller group | `ruled_rows_reach_nothing_hidden_signed_out`, `ruled_rows_reach_nothing_hidden_as_viewer_and_author`, `ruled_rows_reach_nothing_hidden_as_editor_and_admin`, `ruled_rows_reach_nothing_hidden_by_read_and_editor_keys`, `ruled_rows_reach_nothing_hidden_by_non_admin_write_keys`, `ruled_rows_reach_nothing_hidden_by_share_and_publish_keys` |
| Varied rules on the main read and write paths | `rules_decide_what_each_principal_reads` |
| Share links and preview tokens reach only their document | `tokens_reach_only_their_document` |
| A new route needs a matrix row | `a_route_without_a_matrix_row_fails`, `every_route_is_added_through_the_builder` |
| Logout refuses a key with 403 | `a_key_cant_sign_out` |

## 2. Hidden-field canary sweep

A field hidden from the caller holds a random string, unique in every 8-letter window, and
every answer is searched for it raw, lowercased, percent-encoded, base64, hex and in part.

- Swept: all 95 routes, each with an Admin control that must see the canary, so a sweep that
  can't find it fails rather than passes. Every error path (validation, unique, link, stale,
  bad request, failed jobs), every version, diff, trash and history answer, populate and joins
  at depths 0 to 5, rich text as HTML, Markdown and text, and every header.
- Callers: signed out, Viewer, Author by cookie, bearer and key, a custom role with its keys,
  share links and a preview token it minted, and an Author reading another Author's document.
- Hidden fields of many shapes: text, numbers, dates, selects, rich text, fields in groups,
  arrays, blocks and tabs, links, and values derived from hidden fields. Point, checkbox,
  email, URL and radio fields carry no canary; the last three hold text as text fields do.

**Result.** No hidden value appears anywhere, with one exception: a slug generated from a
hidden field showed that field's value to everyone who could read the document. That is
issue #701, fixed by PR #703, which isn't merged yet. Until it is, the sweep records that one
place without failing, and fails if the value appears anywhere else or in its stored form.
No ETag or other header moves with a hidden value.

| What it proves | Test |
|---|---|
| Every data route, as each kind of caller | `a_viewer_never_sees_the_canary_on_any_data_route`, `a_curator_never_sees_the_canary_on_any_data_route` |
| Another Author's document | `an_author_never_sees_another_authors_canary` |
| Every error path | `error_paths_never_carry_the_canary` |
| Versions, diffs, trash and history | `versions_diffs_trash_and_history_never_carry_it` |
| Populate and joins | `every_populate_and_join_depth_hides_it` |
| The search finds a canary however it's encoded | `the_matcher_finds_a_canary_however_its_carried` |
| Lock conflicts get a case when the lock routes merge | `lock_routes_get_a_423_case_before_they_merge` |

## 3. Oracles

A caller who can't read a field shouldn't learn its value by asking questions about it.

- Filters: every operator the parser has (equals, not equals, in, not in, the four
  comparisons, like, contains, exists, near) on every field type that takes it, at every depth,
  through links, inside `and` and `or`, on lists, drafts, the trash and joins. About 9,000
  requests.
- Sorting, cursors, `select`, `populate`, `linkedFrom`, counts and `totalDocs`.
- Each probe is sent with two different guesses and must answer byte for byte the same, and
  the same as a probe naming a field that doesn't exist. A control caller who may read the
  field must get different answers, so the probe is known to reach the data.
- A blind caller's whole battery of answers is compared with a database whose schemas don't
  have the hidden fields at all.
- Writes: updates, publishes, `onlyFields`, trash and version restores, scheduled publishes and
  deletes, each asked as sessions, a custom role, keys and share links.

**Result.** Reading, filtering, sorting and counting give nothing away. A hidden field is
refused exactly as a missing one is, before any query runs. On the write side two channels
were found and fixed here:

- A refused `onlyFields` publish counted how many hidden fields had changed. It now says only
  whether nothing readable holds the publish back.
- A trash restore, publish, batch publish, scheduled publish or version restore could be
  refused because of what a link in a hidden field pointed at. A link the caller can neither
  read nor write is now kept as it is, as an update already kept it.

Some one-bit channels stay, each because closing it would break something worth more. They are
accepted with reasons: A18 (unique values, below), A24 (timestamps move on every save), A25
(a delete refused because something links here), A26 (a write-only list), A27 (work done by
`references`), A28 (a hidden required field left empty), A29 (a write-only link) and A30 (a
trash restore of a hidden link to a document that's gone).

One documentation gap, not an oracle, since the caller can't choose a guess: a collection read
rule may filter on a field some readers can't see, and every document it shows them then
matches it. The website's access-rules page owes that sentence.

| What it proves | Test |
|---|---|
| Filters on a hidden field read as a missing field | `filters_on_a_hidden_field_are_refused_or_ignored` |
| No order or cursor follows a hidden value | `sorting_on_a_hidden_field_reveals_no_order` |
| No count, page or report changes with a hidden value | `counts_dont_change_with_a_hidden_filter` |
| A blind caller sees the world without the hidden fields | `a_blind_caller_sees_the_world_without_the_hidden_fields` |
| Writes don't confirm a hidden value | `writes_dont_confirm_a_hidden_value` |
| `select` and `populate` read as a missing field | `selecting_or_populating_a_hidden_field_is_refused_like_a_missing_one` |
| Only timestamps move on a hidden-only change (A24) | `a_hidden_only_change_moves_only_updated_at` |
| `onlyFields` refusals carry no count | `a_refusal_is_the_same_however_many_hidden_fields_changed`, `a_readable_subfield_change_isnt_reported_as_hidden` |
| Whole-copy writes keep a link the caller can't see | `a_link_in_a_field_the_caller_cant_see_is_kept_by_whole_copy_writes`, `a_hidden_link_doesnt_hold_the_batch_back`, `a_scheduled_publish_judges_links_with_the_schedulers_rights`, `an_update_keeps_a_link_in_a_subfield_the_caller_cant_see`, `a_hidden_link_changed_before_the_lock_is_kept` |
| A write-only link is judged in full (A29) | `a_link_added_to_a_write_only_field_is_judged_on_publish`, `a_guess_at_a_write_only_link_gets_one_answer`, `a_hidden_error_beside_a_missing_link_gives_no_code` |
| A hidden required field left empty (A28) | `a_hidden_required_field_left_empty_holds_its_entry_back` |
| Unique values (A18) | `unique_values_are_field_errors` |

## 4. Session and key lifecycle

**Result.** Every way a session or key ends takes effect on the next request, and nothing
else ends with it. No finding.

- Logout ends the session it's sent with, by cookie or bearer, and only that one.
- A password change ends the other sessions and the keys, and keeps the current session.
- The recovery CLI's `set-password` ends every session. It leaves API keys working and reports
  them, so the operator decides (A14).
- A role change reaches live sessions and keys on their next request, in both directions.
- Deleting a user stops their cookie sessions, bearer sessions, keys and share links at once.
- No key of any scope can make or rotate a key, and no session can make a key wider than its
  role allows. Key scopes narrow every route: the matrix in item 1 runs each of its 22 keys on
  all 95 routes.
- An Admin ends only their own sessions, keys and links through these routes.

| What it proves | Test |
|---|---|
| Logout | `logout_ends_the_session` |
| Password change | `a_password_change_ends_other_sessions` |
| Recovery CLI | `the_recovery_cli_ends_every_session` |
| Role change | `a_role_change_applies_on_the_next_request` |
| Deleted user | `a_deleted_users_session_and_keys_stop_at_once` |
| No key wider than its maker | `a_key_cant_create_a_wider_key` |
| An Admin's reach over others' credentials | `an_admin_ends_only_their_own_sessions_keys_and_links` |

## 5. Cross-site

**Result.** No finding.

- Every route in the inventory that takes a cookie and changes something refuses a foreign
  `Origin`, a `null` one, another port on the same host, and a missing one, and accepts ours.
- Only the two live-preview routes send any `access-control-*` header, only to the configured
  site, and never with credentials.
- Sign-in takes JSON only, so a form on another site can't sign your browser in to its account.

| What it proves | Test |
|---|---|
| Cookie writes check `Origin` | `every_cookie_write_refuses_a_foreign_or_missing_origin` |
| CORS on the preview routes only | `only_the_preview_routes_send_cors_headers` |
| Login refuses a form | `login_refuses_a_body_that_isnt_json` |

## 6. Limits

We tried to get around the rate rules and the in-flight caps, then tried to turn them against
a signed-in editor.

- Spoofed forwarding headers from untrusted peers: six header names, every value form, repeated
  and upper-cased, from public, loopback and private peers.
- IPv6 rotation inside one /64, and IPv4-mapped IPv6.
- Path case, trailing slashes, dot segments, encoded bytes and absolute-form URIs on every
  limited route.
- `HEAD`, `OPTIONS`, four method-override headers and `?_method=`.
- 25 kinds of malformed or unknown `Authorization` value, and every kind of bad credential.
- Pipelined requests on one connection, and 64 failures at once.
- An office address that has spent every limit, with an editor signed in behind it.

**Result.** No request got around a rate rule: each spelling either reaches its route's own
row and is counted, or reaches no route at all.

One finding, fixed here: a flood of requests carrying junk credentials skipped the cap meant
for anonymous callers and could fill every in-flight slot, keeping signed-in callers from
being verified. Admission now treats a credential that hasn't verified on this server as no
one. At the defaults, everything unverified shares at most 448 of the 512 slots (the 384
anonymous share and a 64-slot reserve, of which one client holds at most 8), so verified
callers always keep 64. A follow-up found the admin's own
files and the 404 for an unknown path were outside that share; they're inside it now.

Accepted as A31: a signed-in editor behind an address an attacker has locked out can still be
refused where a password is checked (sign-in, password change, and an email change, which asks
for the current password), so that a stolen session can't be used to guess the password. The
lockout is keyed by account and address, never by session, so it can't tell the owner from
someone holding their session. Their session keeps working everywhere else: the editor test
allows refusals on sign-in and password change only, and nothing else. Rotation across a /48 is accepted as A2; a range in
`trusted_proxies` wide enough to include clients is A22.

| What it proves | Test |
|---|---|
| Forwarding headers from untrusted peers | `spoofed_forwarding_headers_from_untrusted_peers_change_nothing`, `a_trusted_peer_is_read_only_as_chained` |
| IPv6 and mapped addresses | `rotating_inside_one_v6_64_shares_one_count`, `ipv4_mapped_ipv6_shares_the_v4_count` |
| Path spellings | `path_case_and_trailing_slashes_dont_escape_a_rule` |
| Methods and overrides | `head_and_options_dont_count_or_bypass`, `method_override_headers_are_ignored` |
| Unknown and bad credentials | `an_unknown_token_format_is_a_credential_failure`, `a_bad_credential_of_every_kind_is_counted_on_every_route` |
| Every request counts | `pipelined_requests_on_one_connection_are_each_counted`, `n_parallel_failures_count_n`, `a_refusal_lapses_at_its_edge_and_postgres_decides_after` |
| The lockout and a signed-in editor | `the_lockout_follows_the_account_across_addresses`, `another_addresss_failures_never_refuse_a_signed_in_editor` |
| Junk credentials can't crowd out verified callers | `a_bad_key_flood_holds_the_anonymous_share_and_eight_more`, `a_stale_cookie_flood_is_held_the_same_way_and_never_counted`, `a_proven_credential_passes_a_flood_from_its_own_refused_address`, `anonymous_readers_and_a_full_reserve_leave_signed_in_callers_room`, `the_reserve_is_counted_by_client_not_by_address`, `admission_holds_for_every_method`, `admin_files_and_404s_cant_refuse_a_proven_key` |
| Admission gives back what it takes | `a_cancelled_or_refused_lookup_gives_everything_back`, `a_reserve_slot_given_back_frees_one_turn_not_all`, `a_failed_credential_holds_its_slot_until_its_answer_is_read`, `the_reserve_map_is_empty_when_nothing_is_held` |
| A credential is trusted only after it verifies | `a_failed_or_stale_credential_is_never_proven`, `a_revoked_credential_is_refused_at_once_and_forgotten`, `a_bearer_beside_a_proven_cookie_is_judged_by_the_bearer`, `a_share_link_and_a_preview_token_are_proven_once_they_work`, `proven_stays_under_ten_thousand_and_the_least_recent_goes_first` |

## 7. SQL construction

Every place SQL text is put together at run time is listed, with why its inputs can't carry
user text, in [`sql-construction.md`](sql-construction.md): 61 rows, each a constant, a value
from a fixed list, a schema identifier validated at save and checked again before use, a
UUID, or a number the code generates. Request values are always bound parameters. The list
lands with PR #683.

**Result.** No site takes text from a request. A test fails when a new site appears that isn't
listed, or when a listed one is gone.

One hardening note, not a vulnerability: the identifier check panics on a bad segment rather
than returning an error. Schema validation runs first, so no request should reach it, and if
one did the answer would be a 500, not an injection.

| What it proves | Test |
|---|---|
| A new SQL site must be listed | `every_built_sql_site_is_listed` |
| The detector sees what it should | `the_detector_sees_what_it_should` |

## 8. Admin

**The CSP.** The admin's `script-src` is exactly `'self'` and a per-response nonce, so
`'unsafe-inline'` or `'unsafe-eval'` can't be added to it without a test failing. The test that
checks every other directive is on another branch (below). Inline style
attributes are allowed (A12): no script, and `img-src` limits where a `url()` can load from.
API answers carry no CSP of their own.

**Markup in values.** A Playwright suite puts eight markup payloads (an `onerror` image, an
`onload` SVG, a Svelte `{@html}` tag, a `javascript:` link, a closing `</script>`, template
syntax, a closing `</style>` and a CSS expression) into every field kind's value, label and
option, and into user names, role names, user agents and lock holders. It checks the list,
edit, history, diff, Trash, dashboard, sidebar, account, sessions, users, roles and lock
views on Chromium, Firefox and WebKit, at 1280 pixels wide and, for the list, account and
sessions, at 320 too. A positive control first shows each payload running on a page without
the CSP, so the scan is known to see it. The admin source has no `{@html}` and no
`innerHTML`, and a lint rule refuses `{@html}`.

The suite is a new file, `admin/e2e/markup.spec.ts`, rather than an extension of
`review.spec.ts`, which covers the schema builder's save dialog and had no markup check to
extend.

**Result.** No payload ran in any view on any engine. One defence-in-depth gap, CSS only and not
reachable through the server: a field width that got past the server's size check could have
added style declarations to a field's wrapper. The admin now drops any width that isn't a size,
with the server's own check. A test that states the whole script policy outright, every
directive and every admin answer, was added beside the nonce test. The suite, the width fix
and that test are on the branch listed under
[Tests on another branch](#tests-on-another-branch).

| What it proves | Test |
|---|---|
| `script-src` is `'self'` and a nonce, nothing looser | `the_nonce_differs_per_response_and_matches_every_script` |
| Styles are `'self'`, inline attributes only (A12) | `styles_are_self_with_attributes_allowed` |
| API answers carry no admin CSP | `api_responses_carry_no_csp` |

## 9. Uploads and fetch

The upload, file and fetch suites (`uploads_leaks.rs`, `drafts_leaks.rs`, `hardening.rs` and
the rest) are mapped test by test to threat-model rows in
[`uploads-and-fetch.md`](uploads-and-fetch.md), with the 14 attacks tried and their results.

**Result.** No vulnerability. Six gap tests added and one strengthened: a streamed upload
without a length, names with paths in both upload routes, double extensions, GPS in pasted
images and in every size, and EXIF in a claimed client upload. Three rows need product changes, not tests:

- One stolen Schemas password could turn off the SSRF guard (B4-4): PR #702.
- Client uploads to S3 and Azure aren't size-bound until claimed (A9): PR #704, which also
  serves active file types as downloads.
- PDFs are served inline without a sandbox: accepted (A19).

| What it proves | Test |
|---|---|
| A body without a length stops at the limit | `a_streamed_upload_without_a_length_stops_at_the_limit` |
| A name with a path stays a name | `a_name_with_a_path_stays_a_name`, `an_instructed_name_with_a_path_stays_a_name` |
| A file is served by its bytes | `double_extensions_go_by_the_bytes_and_the_last_one` |
| No copy keeps GPS or EXIF | `no_copy_carries_the_uploads_gps`, `a_pasted_jpeg_keeps_no_gps`, `a_claimed_jpeg_with_exif_is_hashed_as_stored` |

## Findings

Every finding from the nine checks, and those the threat model turned up while it was being
written for them. "Fixed here" means the fix and its test are in the same commit as this
report. Fixes on pull requests that haven't merged are described by effect only.

| Finding | Check | Status | Number |
|---|---|---|---|
| Logout told an API key holder to sign in (401, not 403) | 1 | Fixed here | None: no access gained |
| A slug made from a hidden field showed its value to everyone | 2 | Fix approved, not merged | #701, PR #703 |
| A refused `onlyFields` publish counted the hidden fields that changed | 3 | Fixed here | None |
| A whole-copy write answered by what a link in a hidden field held | 3 | Fixed here | None |
| A write-only link went live unjudged | 3 | Fixed here; what's left is A29 | None |
| A readable subfield change was reported as hidden; a failed job counted errors its viewer can't see | 3 | Fixed here | None |
| A trash restore of a hidden link to a trashed or purged document is refused | 3 | Accepted | A30 |
| A junk-credential flood could fill every in-flight slot and keep editors from being verified | 6 | Fixed here | None |
| Admin files and 404s sat outside the anonymous share | 6 | Fixed here | None |
| A locked-out address can refuse a signed-in owner's password checks | 6 | Accepted | A31 |
| A field width past the server's check could add style declarations in the admin | 8 | Fixed on another branch | None: not reachable through the server |
| One stolen Schemas password could turn off the SSRF guard | 9 | Fix approved, not merged | PR #702 |
| A client upload could exceed its size limit until claimed | 9 | Fix approved, not merged | PR #704 |
| A stranger could claim a fresh server before its owner | Threat model | Fix approved, not merged | PR #697 |
| The admin's npm tree has no advisory gate or update PRs | Threat model | Open | #698 |
| Nothing tests what the per-request log line may contain | Threat model | Open | #699 |
| Audit rows keep client addresses forever | Threat model | Open | #700 |

No finding has a private advisory. Each one that could be used against a released version
has a public issue or pull request that names only its effect, and an approved fix. This
report gives no more detail than those titles until the fixes merge.

## Accepted risks this audit relies on

The reasons are in the threat model's [Accepted risks](../threat-model.md#accepted-risks); this
is where each came from.

| ID | Risk, in short | Check |
|---|---|---|
| A2 | IPv6 /48 rotation gives many rate-limit keys | 6 |
| A9 | Client uploads aren't size-bound until claimed (PR #704 closes it) | 9 |
| A12 | The admin CSP allows inline style attributes | 8 |
| A14 | `set-password` leaves API keys working | 4 |
| A18 | Unique fields show that a hidden document holds a value | 3 |
| A19 | PDFs are served inline without a sandbox | 9 |
| A20 | Hiding `filename` doesn't hide `sizes` | 9 |
| A22 | A too-wide `trusted_proxies` range | 6 |
| A24 | Timestamps and versions move on every save | 3 |
| A25 | A delete refused with `linked` | 3 |
| A26 | A write-only list answers by what it holds | 3 |
| A27 | `references` work grows with hidden links | 3 |
| A28 | A hidden required field left empty | 3 |
| A29 | A write-only link | 3 |
| A30 | A trash restore of a hidden link to a gone document | 3 |
| A31 | A locked-out address can refuse a signed-in owner's password checks | 6 |

## The unique-clash decision

A unique field stays unique even when the document already holding a value is hidden from you,
so a create or update with that value is refused `422 must be unique`. That refusal tells you
some document holds the value. It's the one leak the security model has always named, and
item 3 lists it rather than finding it again.

We keep it. Refusing the write is the only thing that keeps the value unique; any answer that
hid the clash would let two documents hold it. So the advice stands: don't make a field
unique if its values must stay secret from people who can write to the collection. Threat
model row E3-4, accepted risk A18, proved by `unique_values_are_field_errors`.

## Still open

- PRs #697, #702, #703 and #704 are approved and wait to merge. When #703 lands, the canary
  sweep's one exemption goes and E3-2 drops its open note.
- #698, #699 and #700, above.
- E4-3, the `users` collection under collection rules, belongs to the next milestone.
- The website's access-rules page owes the sentence on read rules that filter on hidden
  fields (item 3).

## Tests on another branch

These prove part of item 8 and live on branch `test/admin-markup-xss`, which builds on the
admin views (history, diff, Trash) that haven't merged yet. When it merges, this table's rows
move into item 8's table, where the guard checks them.

| What it proves | File | Test on another branch |
|---|---|---|
| The scan sees a payload run | `admin/e2e/markup.spec.ts` | "the check itself sees each payload run as markup" |
| Every field kind in list, edit, history, diff and Trash | `admin/e2e/markup.spec.ts` | "every field kind's value, label and option shows as text in the list, edit, history, diff and Trash" |
| Names, roles, sessions, locks, sidebar, dashboard | `admin/e2e/markup.spec.ts` | "names, roles, sessions, locks, the sidebar and the dashboard show hostile text as text" |
| Values the server refuses, injected anyway | `admin/e2e/markup.spec.ts` | "a value the server refuses stays text when it reaches the admin anyway" |
| A width that isn't a size adds no style | `admin/e2e/markup.spec.ts` | "a field width the server would refuse adds nothing to the style" |
| The admin keeps only a size | `admin/src/lib/schema/width.test.ts` | "only a size is kept" |
| No directive lets an inline or foreign script run, on any admin answer | `crates/tachyon-api/tests/admin_serving.rs` | `no_admin_response_lets_an_inline_or_foreign_script_run` |
| The policy check catches each loose source | `crates/tachyon-api/tests/admin_serving.rs` | `the_script_rule_catches_each_loose_source` |
