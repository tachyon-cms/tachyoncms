# Authentication and access: the internal audit

Before an outside reviewer reads a line of TachyonCMS, we ran nine checks of our own
against who can sign in, what each caller can reach, and what a refusal gives away. This
is the record: for each check, what we tried, what we found, the test that proves the
result today, and every finding with its issue, pull request or accepted-risk number.

Every check landed as tests in the repository, so each result holds for the code it's
committed with, except the admin markup check in item 8, which is proved in PR #760 and
hasn't merged. Every test named in a `Test` column below is checked by
`every_cited_test_exists` (`crates/tachyon-api/tests/inventory.rs`), which reads this file
as it reads the [threat model](../threat-model.md), so a renamed or deleted test fails CI.
That part of item 8, and one more CSP test, sit in a table of their own under [Tests on
another branch](#tests-on-another-branch), and the guard checks them once PR #760 merges
and they move into a `Test` column.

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
| 2. Hidden-field canary sweep | No hidden value in any body or header. One leak found, a slug made from a hidden field, fixed in v0.7.0 (PR #703) | `a_viewer_never_sees_the_canary_on_any_data_route` |
| 3. Oracles | No read oracle beyond the documented unique clash. Five write-side faults found and fixed, other one-bit channels accepted with reasons | `filters_on_a_hidden_field_are_refused_or_ignored` |
| 4. Session and key lifecycle | Every end of a session or key takes effect on the next request; no key can make a key | `a_deleted_users_session_and_keys_stop_at_once` |
| 5. Cross-site | Every cookie write refuses a foreign or missing `Origin`; only the two live-preview routes send CORS headers | `every_cookie_write_refuses_a_foreign_or_missing_origin` |
| 6. Limits | No way around a rate rule. Three ways to crowd out signed-in callers found, all fixed on `main` after v0.7.0 (PRs #755, #688) | `path_case_and_trailing_slashes_dont_escape_a_rule` |
| 7. SQL construction | No site builds SQL from request text | `every_built_sql_site_is_listed` |
| 8. Admin | No inline or eval script is allowed. No markup ran in any view: proved in PR #760, not merged | `the_nonce_differs_per_response_and_matches_every_script` |
| 9. Uploads and fetch | Every suite mapped to its rows; gaps closed with tests. Two vulnerabilities, both fixed in v0.7.0; two rows accepted with reasons | `double_extensions_go_by_the_bytes_and_the_last_one` |

## How the suites were checked

A test that passes proves nothing until it's been seen to fail. While each suite was
written we broke the product on purpose, one change at a time (a gate loosened, a field
left unstripped, a header trusted), ran the suite, and put the code back. Where a suite
missed a change, it gained the test that catches it; several tests below exist for that
reason. That record isn't in the repository. What you can check here is the failure
messages: each names the route, the caller and what went wrong, so breaking a gate yourself
shows what the suite sees.

Every check ran against a real Postgres, through the same router the server builds, as the
callers the server knows: no credential, each built-in role by cookie and by bearer token,
a custom role, API keys of every scope and owner, share links, preview tokens, and
credentials that have ended.

## 1. Authorization matrix

For every route in the inventory and every kind of caller, the exact status the route table's
`Who` column and the collection's rules say it should get.

- 103 routes (every row of `routes.md`) by 46 principals: 4,738 requests, each checked for its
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
access; the message was wrong. Issue #705, fixed with its own test in PR #732, merged after
v0.7.0.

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

- Swept: all 103 routes, the seven lock routes included. On the routes `routes.md` marks as carrying document data, the Admin
  is a control that must see the canary, so a sweep that can't find it fails rather than
  passes; seven of those are exempt by name, each with its reason (the two versions lists,
  `references`, the file route, the schema save and its preview, and setup, which has run
  already). On the routes marked as carrying none, nobody may see a canary, the Admin
  included. Every error path (validation, unique, link, stale, bad request, failed jobs),
  every version, diff, trash and history answer, populate and joins at depths 0 to 5, rich
  text as HTML, Markdown and text, and every header.
- Callers: signed out, Viewer, Author by cookie, bearer and key, a custom role with its keys,
  share links and a preview token it minted, and an Author reading another Author's document.
- Hidden fields of many shapes: text, numbers, dates, selects, rich text, fields in groups,
  arrays, blocks and tabs, links, and values derived from hidden fields. Point, checkbox,
  email, URL and radio fields carry no canary; the last three hold text as text fields do.

**Result.** No hidden value appears anywhere. One leak was found and fixed: a slug generated
from a hidden field showed that field's value to everyone who could read the document. That
is issue #701, fixed by PR #703 in v0.7.0, which refuses a slug made from a field with a read
rule when the schema is saved. The sweep has no exemption for it. No ETag or other header moves with a
hidden value.

| What it proves | Test |
|---|---|
| Every data route, as each kind of caller | `a_viewer_never_sees_the_canary_on_any_data_route`, `a_curator_never_sees_the_canary_on_any_data_route` |
| Another Author's document | `an_author_never_sees_another_authors_canary` |
| Every error path | `error_paths_never_carry_the_canary` |
| Versions, diffs, trash and history | `versions_diffs_trash_and_history_never_carry_it` |
| Populate and joins | `every_populate_and_join_depth_hides_it` |
| The search finds a canary however it's encoded | `the_matcher_finds_a_canary_however_its_carried` |
| A lock refusal and a 423 name a holder, never a value | `error_paths_never_carry_the_canary` |

## 3. Oracles

A caller who can't read a field shouldn't learn its value by asking questions about it.

- Filters: every operator the parser has (equals, not equals, in, not in, the four
  comparisons, like, contains, exists, near). Text, number, checkbox, date, point, list, link
  list and rich text fields get every operator their kind takes; selects and emails, which
  filter as text, get a few each. They're tried at the
  top level, in groups, arrays, blocks and named tabs, two groups down, behind a hidden group
  or array, and through one link, inside `and` and `or`, on lists, drafts, the trash
  and joins. About 30,800 requests.
- Sorting, cursors, `select`, `populate`, `linkedFrom`, counts and `totalDocs`.
- Each probe is sent with two different guesses and must answer byte for byte the same, and
  the same as a probe naming a field that doesn't exist. A control caller who may read the
  field must get different answers, so the probe is known to reach the data.
- A blind caller's whole battery of answers is compared with a database whose schemas don't
  have the hidden fields at all.
- Writes, by caller. A document's whole life (update, publish, unpublish, schedule, version
  restore, batch publish, delete and trash restore) as the Author, the Author's `write` key,
  a custom role that changes any document, and the Editor. A `skipUnchanged` guess at a
  write-only field as the first three. Naming a hidden field in a create or update as all
  four. `skipUnchanged` and `onlyFields` publishes as the Editor alone. A share link can't
  write at all: it reaches its one document's read and nothing else
  (`tokens_reach_only_their_document`).

**Result.** Reading, filtering, sorting and counting give nothing away. A hidden field is
refused exactly as a missing one is. By reading the code, that refusal comes while the
request is parsed, before any query (threat model E3-3); no test counts queries. On the
write side five faults were found, and all five are fixed on `main`:

- A refused `onlyFields` publish counted how many hidden fields had changed. It now says only
  whether nothing readable holds the publish back (PR #712, v0.7.0).
- A trash restore, publish, batch publish, scheduled publish or version restore could be
  refused because of what a link in a hidden field pointed at. A link the caller can neither
  read nor write is now kept as it is, as an update already kept it (PR #713, v0.7.0).
- That rule at first kept links in write-only fields too, so a link a caller added there went
  live unjudged (#708). Write-only fields are judged in full now (PR #713, v0.7.0); what's
  left is A29.
- A change to a readable subfield of a group with a hidden subfield was reported as hidden
  (#706). It's named by its path now (PR #712, v0.7.0).
- A failed job's problem counted the errors its viewer can't see (#707). It now says only
  that there are some (PR #740, merged after v0.7.0).

Some one-bit channels stay, each because closing it would break something worth more. They are
accepted with reasons: A18 (unique values, below), A24 (timestamps move on every save), A25
(a delete refused because something links here), A26 (a write-only list), A27 (work done by
`references`), A28 (a hidden required field left empty), A29 (a write-only link) and A32 (a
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
| `onlyFields` refusals carry no count, and name a readable subfield | `a_refusal_is_the_same_however_many_hidden_fields_changed`, `a_readable_subfield_change_isnt_reported_as_hidden` |
| A failed job flags hidden errors without counting them | `a_hidden_fields_error_is_dropped_and_flagged`, `error_paths_never_carry_the_canary` |
| Whole-copy writes keep a link the caller can't see | `a_link_in_a_field_the_caller_cant_see_is_kept_by_whole_copy_writes`, `a_hidden_link_doesnt_hold_the_batch_back`, `a_scheduled_publish_judges_links_with_the_schedulers_rights`, `an_update_keeps_a_link_in_a_subfield_the_caller_cant_see`, `a_hidden_link_changed_before_the_lock_is_kept` |
| A write-only link is judged in full (A29) | `a_link_added_to_a_write_only_field_is_judged_on_publish`, `a_guess_at_a_write_only_link_gets_one_answer`, `a_hidden_error_beside_a_missing_link_gives_no_code` |
| A hidden required field left empty (A28) | `a_hidden_required_field_left_empty_holds_its_entry_back` |
| A unique clash with a document the caller can't read says only that it clashes (A18) | `a_unique_clash_with_a_document_the_caller_cant_read_says_only_that_it_clashes` |

## 4. Session and key lifecycle

**Result.** Every way a session or key ends takes effect on the next request, and nothing
else ends with it. No finding.

- Logout ends the session it's sent with, by cookie or bearer, and only that one.
- A password change ends the other sessions and the keys, and keeps the current session.
- The recovery CLI's `set-password` ends every session and revokes the account's API keys;
  `--keep-keys` keeps them for a site build that can't stop (B7-4).
- A role change reaches live sessions and keys on their next request, in both directions.
- Deleting a user stops their cookie sessions, bearer sessions, keys and share links at once.
- No key of any scope can make or rotate a key, and only an Admin's session makes an `admin`
  key. No key does more than its owner's role allows. Key scopes narrow every route: the
  matrix in item 1 runs each of its 22 keys on all 103 routes.
- An Admin ends only their own sessions, keys and links through these routes.

| What it proves | Test |
|---|---|
| Logout | `logout_ends_the_session` |
| Password change | `a_password_change_ends_other_sessions` |
| Recovery CLI | `the_recovery_cli_ends_every_session_and_key`, `set_password_ends_every_session`, `set_password_revokes_the_keys`, `set_password_keep_keys_leaves_them_working` |
| Role change | `a_role_change_applies_on_the_next_request` |
| Deleted user | `a_deleted_users_session_and_keys_stop_at_once` |
| No key wider than its maker | `a_key_cant_create_a_wider_key`, `rules_decide_what_each_principal_reads` |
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

- Spoofed forwarding headers from untrusted peers: six header names, five value forms (four for
  `Forwarded`), repeated and upper-cased, from public, loopback and private peers.
- IPv6 rotation inside one /64, and IPv4-mapped IPv6.
- Path case, trailing slashes, dot segments, encoded bytes and absolute-form URIs on every
  limited route.
- `HEAD`, `OPTIONS`, four method-override headers and `?_method=`.
- 25 kinds of malformed or unknown `Authorization` value, and every kind of bad credential.
- Pipelined requests on one connection, and 64 failures at once.
- An office address that has spent every limit, with an editor signed in behind it.

**Result.** No request got around a rate rule: each spelling either reaches its route's own
row and is counted, or reaches no route at all.

Two findings, fixed in PR #755 after v0.7.0. A flood of requests carrying junk credentials
skipped the cap meant for anonymous callers and could fill every in-flight slot, keeping
signed-in callers from being verified (#709). Admission now treats a credential that hasn't
verified on this server as no one. At the defaults, everything unverified shares at most 448
of the 512 slots (the 384 anonymous share and a 64-slot reserve, of which one client holds
at most 8), so verified callers always keep 64. Then the admin's own files and the 404 for
an unknown path turned out to be outside that share (#710); they're inside it now.

A third: a client that stopped reading a response, or sent a request head slowly, held its
slot and its socket for as long as it liked (B1-5). Enough of them crowded out signed-in
callers as the flood did. PR #688, merged after v0.7.0, cuts off a client that takes none of
an answer's bytes for 60 s (`[server] send_timeout`) and one whose request head takes over
30 s.

A share link, preview token or API key counts as signed in, so one holder can take every
in-flight slot with reads of one document (B1-15). That's accepted as A31: a link or key is
something you handed out, and revoking it ends it at the next request.

Accepted as A33: a signed-in owner's own password checks (sign-in, password change, and an
email change, which asks for the current password) can be refused from an address locked out
for failing on too many accounts, and, while their account is locked for everyone, from an
address they have no live session from. Every password check counts against the lockout, so a
stolen session can't be used to guess the password. The lockout is keyed by account and
address, by account from every address, and by address on any account, never by session, so
it can't tell the owner from someone holding their session. Their session keeps working
everywhere else. Rotation across a /48 is accepted as A2; a range in `trusted_proxies` wide
enough to include clients is A22.

| What it proves | Test |
|---|---|
| Stalled clients are cut off (B1-5) | `a_client_that_stops_reading_is_cut_off_and_its_answer_dropped`, `a_slow_reader_that_keeps_reading_gets_the_whole_answer`, `a_client_that_stops_mid_head_is_closed_after_the_head_timeout` |
| Forwarding headers from untrusted peers | `spoofed_forwarding_headers_from_untrusted_peers_change_nothing`, `a_trusted_peer_is_read_only_as_chained` |
| IPv6 and mapped addresses | `rotating_inside_one_v6_64_shares_one_count`, `ipv4_mapped_ipv6_shares_the_v4_count` |
| Path spellings | `path_case_and_trailing_slashes_dont_escape_a_rule` |
| Methods and overrides | `head_and_options_dont_count_or_bypass`, `method_override_headers_are_ignored` |
| Unknown and bad credentials | `an_unknown_token_format_is_a_credential_failure`, `a_bad_credential_of_every_kind_is_counted_on_every_route` |
| Every request counts | `pipelined_requests_on_one_connection_are_each_counted`, `n_parallel_failures_count_n`, `a_refusal_lapses_at_its_edge_and_postgres_decides_after` |
| The lockout and a signed-in owner (A33) | `the_lockout_follows_the_account_across_addresses`, `another_addresss_failures_never_refuse_a_signed_in_editor`, `wrong_current_passwords_count_toward_the_lockout`, `the_owner_signs_in_through_an_account_wide_lock_from_a_signed_in_client` |
| Junk credentials can't crowd out verified callers | `a_bad_key_flood_holds_the_anonymous_share_and_eight_more`, `a_stale_cookie_flood_is_held_the_same_way_and_never_counted`, `a_proven_credential_passes_a_flood_from_its_own_refused_address`, `anonymous_readers_and_a_full_reserve_leave_signed_in_callers_room`, `the_reserve_is_counted_by_client_not_by_address`, `admission_holds_for_every_method`, `admin_files_and_404s_cant_refuse_a_proven_key` |
| Admission gives back what it takes | `a_cancelled_or_refused_lookup_gives_everything_back`, `a_reserve_slot_given_back_frees_one_turn_not_all`, `a_failed_credential_holds_its_slot_until_its_answer_is_read`, `the_reserve_map_is_empty_when_nothing_is_held` |
| A credential is trusted only after it verifies | `a_failed_or_stale_credential_is_never_proven`, `a_revoked_credential_is_refused_at_once_and_forgotten`, `a_bearer_beside_a_proven_cookie_is_judged_by_the_bearer`, `a_share_link_and_a_preview_token_are_proven_once_they_work`, `proven_stays_under_ten_thousand_and_the_least_recent_goes_first` |

## 7. SQL construction

Every place SQL text is put together at run time is listed, with why its inputs can't carry
user text, in [`sql-construction.md`](sql-construction.md): 62 rows (24 the test finds, 38
kept by hand), each a constant, a value
from a fixed list, a schema identifier validated at save and checked again before use, a
UUID, or a number the code generates. Request values are always bound parameters. The list
came with PR #683.

**Result.** No site takes text from a request. A test fails when a new site of the kinds it
detects appears unlisted, or when a listed one is gone. It can't see everything: helpers that
return a `String`, new text pushed inside a listed function, and the others in the list's
"What the test can't see" section, which is why the list's second table is kept by hand. The
list was reviewed against an earlier commit, which it names; the test runs on this one.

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
checks every other directive is in PR #760 (below). Inline style
attributes are allowed (A12): no script, and `img-src` limits where a `url()` can load from.
API answers carry no CSP of their own.

**Markup in values.** A Playwright suite puts eight markup payloads (an `onerror` image, an
`onload` SVG, a Svelte `{@html}` tag, a `javascript:` link, a closing `</script>`, template
syntax, a closing `</style>` and a CSS expression) into every field kind's value, label and
option, and into user names, role names, user agents and lock holders. It checks the list,
edit, history, diff, Trash, dashboard, sidebar, account, sessions, users, roles and lock
views on Chromium, Firefox and WebKit, at 1280 pixels wide and, for the list, account and
sessions, at 320 too. A positive control first shows the payloads running on a page without
the CSP, by seven signs the scan looks for, so the scan is known to see them; template
syntax can't run on a plain page, so it has no sign of its own there. The admin source has
no `{@html}` and no `innerHTML`, and a lint rule refuses `{@html}`.

The suite is a new file, `admin/e2e/markup.spec.ts`, rather than an extension of
`review.spec.ts`, which covers the schema builder's save dialog and had no markup check to
extend.

**Result.** No payload ran in any view on any engine. One defence-in-depth gap, CSS only and
not reachable through the server: a field width that got past the server's size check could
have added style declarations to a field's wrapper. The admin now drops any width that isn't
a size, with the server's own check (#711). A test that states the whole script policy
outright, on every directive and on each of eleven kinds of admin answer, was added beside
the nonce test. The suite, the width fix and that test are in PR #760, listed under [Tests on
another branch](#tests-on-another-branch).

| What it proves | Test |
|---|---|
| `script-src` is `'self'` and a nonce, nothing looser | `the_nonce_differs_per_response_and_matches_every_script` |
| Styles are `'self'`, inline attributes only (A12) | `styles_are_self_with_attributes_allowed` |
| API answers carry no admin CSP | `api_responses_carry_no_csp` |

## 9. Uploads and fetch

The upload, file and fetch suites (`uploads_leaks.rs`, `drafts_leaks.rs`, `hardening.rs` and
the rest) are mapped test by test to threat-model rows in
[`uploads-and-fetch.md`](uploads-and-fetch.md), with the 14 attacks tried and their results.

**Result.** No vulnerability beyond the two below, both fixed in v0.7.0. Six gap tests added
and one strengthened: a streamed upload without a length, names with paths in both upload
routes, double extensions, GPS in pasted images and in every size, and EXIF in a claimed
client upload.

- One stolen Schemas password could turn off the SSRF guard (B4-4). Fixed by PR #702:
  `skipSafeFetch` now needs the host's `[uploads] allow_skip_safe_fetch`, off by default.
- A client upload could exceed its size limit until claimed (A9). PR #704 holds an S3 upload
  to its exact size. Azure can't sign a size, so there an oversize upload is stored until
  it's claimed, then deleted and refused; A9 stays accepted for Azure.
- PDFs are served inline without a sandbox: accepted (A19).

| What it proves | Test |
|---|---|
| A body without a length stops at the limit | `a_streamed_upload_without_a_length_stops_at_the_limit` |
| A name with a path stays a name | `a_name_with_a_path_stays_a_name`, `an_instructed_name_with_a_path_stays_a_name` |
| A file is served by its bytes | `double_extensions_go_by_the_bytes_and_the_last_one` |
| No copy keeps GPS or EXIF | `no_copy_carries_the_uploads_gps`, `a_pasted_jpeg_keeps_no_gps`, `a_claimed_jpeg_with_exif_is_hashed_as_stored` |

## Findings

Every finding from the nine checks, and those the threat model turned up while it was being
written for them. Every fix but the admin width fix is on `main`. "v0.7.0" means the fix shipped
in that release; "after v0.7.0" means it's merged and ships in the next one.

| Finding | Check | Status | Number |
|---|---|---|---|
| Logout told an API key holder to sign in (401, not 403) | 1 | Fixed after v0.7.0 | #705, PR #732 |
| A slug made from a hidden field showed its value to everyone | 2 | Fixed in v0.7.0 | #701, PR #703, [GHSA-hjxh-j455-q77h](https://github.com/tachyon-cms/tachyoncms/security/advisories/GHSA-hjxh-j455-q77h) |
| A refused `onlyFields` publish counted the hidden fields that changed | 3 | Fixed in v0.7.0 | PR #712, [GHSA-6qhp-62cc-v3f9](https://github.com/tachyon-cms/tachyoncms/security/advisories/GHSA-6qhp-62cc-v3f9) |
| A whole-copy write answered by what a link in a hidden field held | 3 | Fixed in v0.7.0 | PR #713, [GHSA-5xvm-v6cr-328x](https://github.com/tachyon-cms/tachyoncms/security/advisories/GHSA-5xvm-v6cr-328x) |
| A link added to a write-only field went live unjudged | 3 | Fixed in v0.7.0; what's left is A29 | #708, PR #713 |
| A readable subfield change was reported as hidden | 3 | Fixed in v0.7.0 | #706, PR #712 |
| A failed job counted the errors its viewer can't see | 3 | Fixed after v0.7.0 | #707, PR #740 |
| A trash restore of a hidden link to a trashed or purged document is refused | 3 | Accepted | A32 |
| A junk-credential flood could fill every in-flight slot and keep editors from being verified | 6 | Fixed after v0.7.0 | #709, PR #755 |
| Admin files and 404s sat outside the anonymous share | 6 | Fixed after v0.7.0 | #710, PR #755 |
| A stalled client held its slot and socket indefinitely (B1-5) | 6 | Fixed after v0.7.0 | PR #688 |
| A locked-out address can refuse a signed-in owner's password checks | 6 | Accepted | A33 |
| A field width past the server's check could add style declarations in the admin | 8 | Fix open in PR #760; not reachable through the server | #711 |
| One stolen Schemas password could turn off the SSRF guard | 9 | Fixed in v0.7.0 | PR #702, [GHSA-f66c-5m4w-grp6](https://github.com/tachyon-cms/tachyoncms/security/advisories/GHSA-f66c-5m4w-grp6) |
| A client upload could exceed its size limit until claimed | 9 | Fixed in v0.7.0 on S3; accepted on Azure (A9) | PR #704, [GHSA-v4jq-jr9h-8f95](https://github.com/tachyon-cms/tachyoncms/security/advisories/GHSA-v4jq-jr9h-8f95) |
| A stranger could claim a fresh server before its owner | Threat model | Fixed in v0.7.0 | PR #697, [GHSA-pcrj-mpw4-4m7f](https://github.com/tachyon-cms/tachyoncms/security/advisories/GHSA-pcrj-mpw4-4m7f) |
| The admin's npm tree has no advisory gate or update PRs | Threat model | Open | #698 |
| Nothing tests what the per-request log line may contain | Threat model | Open | #699 |
| Audit rows keep client addresses forever | Threat model | Open | #700 |

Four are security bugs in released versions:

- A stranger could claim a fresh server (PR #697): v0.1.0 to v0.6.0, high.
- One stolen Schemas password could turn off the SSRF guard (PR #702): v0.3.0 to v0.6.0,
  medium.
- A slug made from a hidden field showed its value (PR #703): v0.1.0 to v0.6.0, medium.
- A client upload could exceed its size limit until claimed (PR #704): v0.3.0 to v0.6.0, low.

Two one-bit leaks found here are in released versions too: the `onlyFields` count (PR #712),
v0.4.0 to v0.6.0, and a whole-copy write refused over a hidden link (PR #713), v0.3.0 to
v0.6.0, both low.

All six were fixed in public pull requests and shipped in v0.7.0, and each has a GitHub
security advisory, published with that release on 29 December 2026; the IDs are in the
table. None has a CVE ID yet. If you run v0.6.0 or earlier, upgrade to v0.7.0.

The logout status (#705) is in released versions as well, and gives nothing away; its fix
ships after v0.7.0.

## Accepted risks this audit relies on

The reasons are in the threat model's [Accepted risks](../threat-model.md#accepted-risks); this
is where each came from.

| ID | Risk, in short | Check |
|---|---|---|
| A2 | IPv6 /48 rotation gives many rate-limit keys | 6 |
| A8 | A signed download link works until it expires | 9 |
| A9 | Client uploads aren't size-bound until claimed (PR #704 closed it on S3; Azure stays) | 9 |
| A12 | The admin CSP allows inline style attributes | 8 |
| A18 | Unique fields show that a hidden document holds a value | 3 |
| A19 | PDFs are served inline without a sandbox | 9 |
| A20 | Hiding `filename` doesn't hide `sizes` | 9 |
| A22 | A too-wide `trusted_proxies` range | 6 |
| A23 | Request smuggling rests on hyper's parser | 9 |
| A24 | Timestamps and versions move on every save | 3 |
| A25 | A delete refused with `linked` | 3 |
| A26 | A write-only list answers by what it holds | 3 |
| A27 | `references` work grows with hidden links | 3 |
| A28 | A hidden required field left empty | 3 |
| A29 | A write-only link | 3 |
| A31 | A share link, preview token or API key can take every in-flight slot | 6 |
| A32 | A trash restore of a hidden link to a gone document | 3 |
| A33 | A locked-out address can refuse a signed-in owner's password checks | 6 |

## The unique-clash decision

A unique field stays unique even when the document already holding a value is hidden from you,
so a create or update with that value is refused `422 must be unique`. That refusal tells you
some document holds the value. It's the one leak the security model has always named, and
item 3 lists it rather than finding it again.

We keep it. Refusing the write is the only thing that keeps the value unique; any answer that
hid the clash would let two documents hold it. So the advice stands: don't make a field
unique if its values must stay secret from people who can write to the collection. Threat
model row E3-4, accepted risk A18. The test has an Author write a value held by a document
they can't read: the answer is 422 with one error, `code: must be unique`, and nothing of
the holder (its ID, title or state); a value nobody holds is accepted. That's
`a_unique_clash_with_a_document_the_caller_cant_read_says_only_that_it_clashes`.

## Still open

- PR #760, the admin markup suite and the width fix (#711, item 8). It's stacked on PR #669,
  which isn't merged either.
- #698, #699 and #700, above.
- E4-3, the `users` collection under collection rules, belongs to the next milestone.
- The website's access-rules page owes the sentence on read rules that filter on hidden
  fields (item 3).

## Tests on another branch

These prove the markup half of item 8, and the full script policy. They're in PR #760
(branch `test/admin-markup-xss-v2`), which hasn't merged. When it does, this table's rows
move into item 8's table, where the guard checks them.

| What it proves | File | Test on another branch |
|---|---|---|
| The scan sees a payload run | `admin/e2e/markup.spec.ts` | "the check itself sees each payload run as markup" |
| Every field kind in list, edit, history, diff and Trash | `admin/e2e/markup.spec.ts` | "every field kind's value, label and option shows as text in the list, edit, history, diff and Trash" |
| Names, roles, sessions, locks, sidebar, dashboard | `admin/e2e/markup.spec.ts` | "names, roles, sessions, locks, the sidebar and the dashboard show hostile text as text" |
| Values the server refuses, injected anyway | `admin/e2e/markup.spec.ts` | "a value the server refuses stays text when it reaches the admin anyway" |
| A width that isn't a size adds no style | `admin/e2e/markup.spec.ts` | "a field width the server would refuse adds nothing to the style" |
| The admin keeps only a size | `admin/src/lib/schema/width.test.ts` | "only a size is kept" |
| No directive lets an inline or foreign script run, on each kind of admin answer | `crates/tachyon-api/tests/admin_serving.rs` | `no_admin_response_lets_an_inline_or_foreign_script_run` |
| The policy check catches each loose source | `crates/tachyon-api/tests/admin_serving.rs` | `the_script_rule_catches_each_loose_source` |
