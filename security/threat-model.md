# Threat model

This is what TachyonCMS trusts, what can attack it, and what stops each attack. It's written for two readers: a self-hoster deciding whether to put the server on the internet, and a security reviewer looking for the gap between what we claim and what the code does.

Every threat below has one of five statuses:

- **Tested**: a control in a named file, proved by a named test. Each test name is exact, so `grep -rn <name> crates admin packages` finds it, and `every_cited_test_exists` (`crates/tachyon-api/tests/inventory.rs`) fails when one doesn't, here or in the audits under [`audit/`](audit/).
- **Planned**: no test yet; the named piece of work adds one. Planned work is listed in [Planned work](#planned-work).
- **Open**: a known gap with a GitHub issue or pull request.
- **Accepted**: we keep the risk on purpose, for the reason given.
- **CI-enforced**: a control run on every pull request or release by a CI job or by the repository's rules on GitHub, not by a test in the code. The job or rule is named.

It describes the code in the same commit as itself, so a change to a gate or a cited test updates it in the same pull request. When the code and this file disagree, the code wins and this file has a bug.

## Contents

- [Data flow and trust boundaries](#data-flow-and-trust-boundaries)
- [Assets](#assets)
- [Actors](#actors)
- [Entry points](#entry-points)
- [B1: client to proxy to server](#b1-client-to-proxy-to-server)
- [B2: server to Postgres](#b2-server-to-postgres)
- [B3: server to storage](#b3-server-to-storage)
- [B4: server to the outside](#b4-server-to-the-outside)
- [B5: admin page to API](#b5-admin-page-to-api)
- [B6: CLI to server over HTTP](#b6-cli-to-server-over-http)
- [B7: CLI to Postgres directly](#b7-cli-to-postgres-directly)
- [B8: a job acting as a user later](#b8-a-job-acting-as-a-user-later)
- [Entry points in the route table](#entry-points-in-the-route-table)
- [Entry points outside the route table](#entry-points-outside-the-route-table)
- [Release pipeline and dependencies](#release-pipeline-and-dependencies)
- [Accepted risks](#accepted-risks)
- [Planned work](#planned-work)
- [Keeping this current](#keeping-this-current)

## Data flow and trust boundaries

```mermaid
flowchart LR
  subgraph internet["Internet, untrusted"]
    visitor["Visitor or script"]
    browser["Editor's browser running the admin"]
    site["Front end on another origin"]
    cli["tachyon content, on a laptop or in CI"]
  end
  subgraph edge["Your edge"]
    proxy["Reverse proxy that terminates TLS"]
  end
  subgraph host["CMS host"]
    server["tachyon serve: API, admin files, startup Switch"]
    workers["Job workers, same process"]
    shell["Host shell: tachyon users, migrate, schema"]
  end
  subgraph stores["Data stores"]
    pg[("Postgres")]
    store[("Storage: local disk or S3-compatible bucket")]
    log[("Server log, on stderr")]
  end
  subgraph outside["Outside services"]
    hibp["Breach check range API"]
    urls["URLs named in pasteURL"]
  end
  visitor -->|B1| proxy
  browser -->|"B1 and B5"| proxy
  site -->|B1| proxy
  cli -->|"B1 and B6"| proxy
  proxy -->|B1| server
  server -->|B2| pg
  workers -->|B2| pg
  server -->|B3| store
  workers -->|B3| store
  browser -.->|"B3, signed links"| store
  server -->|B4| hibp
  server -->|B4| urls
  shell -->|B7| pg
  server -.-> log
  server -->|"B8, enqueue as a user"| workers
```

| Boundary | What crosses it | Where it's enforced |
|---|---|---|
| B1 | HTTP from anyone, through your proxy | `crates/tachyon-api/src/auth/client.rs` (client address), `crates/tachyon-api/src/limits.rs`, `crates/tachyon-api/src/lib.rs` (layers) |
| B2 | SQL from the server and workers | `crates/tachyon-db/src/`, `crates/tachyon-db/src/query.rs` |
| B3 | Files to and from local disk or a bucket | `crates/tachyon-media/src/storage.rs`, `crates/tachyon-api/src/files.rs` |
| B4 | Outbound requests the server makes | `crates/tachyon-media/src/fetch.rs`, `crates/tachyon-core/src/net.rs`, `crates/tachyon-api/src/auth/password.rs` |
| B5 | The admin SPA calling the API with a session cookie | `crates/tachyon-api/src/admin.rs` (CSP), `crates/tachyon-api/src/auth/principal.rs` (Origin check) |
| B6 | `tachyon content push` and `pull` with an API key | `crates/tachyon/src/client.rs`, `crates/tachyon/src/content/` |
| B7 | Host commands with database credentials | `crates/tachyon/src/users_cmd.rs`, `crates/tachyon/src/schema_cmd.rs`, `crates/tachyon/src/main.rs` |
| B8 | A job running later as whoever queued it | `crates/tachyon-api/src/auth/principal.rs` (`Principal::for_job`), `crates/tachyon-api/src/jobs.rs` |

The request path inside the server, outermost first: security headers, request ID, live-preview CORS, in-flight cap, time limit, panic catcher, body limit, route-table tag, session resolve, rate-limit guard, anonymous wait, folder retry, the handler. Admin files and the health probes join after resolve, so they skip the session and its limits but keep the headers and request ID (`router_with` in `crates/tachyon-api/src/lib.rs`).

## Assets

| Asset | Where it lives | Main controls |
|---|---|---|
| Account passwords | Argon2id hashes in Postgres | `crates/tachyon-api/src/auth/password.rs`, lockout in `crates/tachyon-db/src/auth.rs` |
| Sessions and API keys | SHA-256 of the secret in Postgres | `token_hash` in `crates/tachyon-api/src/auth/mod.rs` |
| Preview tokens and share links | SHA-256 of the secret in Postgres | `crates/tachyon-api/src/auth/principal.rs` (`preview_allows`) |
| Documents, drafts, past versions, hidden fields | Postgres | `crates/tachyon-api/src/access.rs`, `crates/tachyon-db/src/query.rs` |
| Uploaded files, private collections included | Local disk or a bucket | `crates/tachyon-api/src/files.rs`, `crates/tachyon-media/src/storage.rs` |
| Storage credentials | Environment variables only | `crates/tachyon-media/src/storage.rs`, `crates/tachyon/src/config.rs` |
| The database | Your Postgres | Your network and credentials; B2 below |
| Personal data: emails, client addresses, user agents | `accounts` (emails), `sessions` (address and user agent), `login_failures` and `rate_counts` (client keys), `audit_log` (address) | Swept when no longer needed, except `audit_log`: B2-11 |
| The server log | stderr, then wherever your platform keeps it | No secrets or query strings in it: X5-1 |
| The admin's integrity | Served from the binary | CSP in `crates/tachyon-api/src/admin.rs`, lint rules in `admin/eslint.config.js` |
| Release artifacts | GitHub releases, `ghcr.io/tachyon-cms/tachyoncms` | `.github/workflows/release.yml` |
| npm packages: `@tachyon-cms/live-preview` and its React and Vue wrappers, which run on your front end | The npm registry | `.github/workflows/packages-publish.yml`; R-1 |

## Actors

| Actor | Holds | Can reach |
|---|---|---|
| Anonymous internet | Nothing | `Public` and `Rules` routes, health, admin files |
| Visitor using a public create rule | Nothing | Writes a rule opens with `{"signedIn": false}` |
| Viewer, Author (own documents only), Editor, Admin | A session cookie or bearer token | What their role and the collection rules allow; an Admin passes every rule |
| API key holder | `tcy_` key with scopes | Its owner's rights, narrowed by its scopes |
| Share-link holder | `tcl_` token | One document's draft, read only, with `Tachyon-Share: 1` |
| Preview-token holder | `tcp_` token | One document: read (`read`) or its live preview (`populate`) |
| Front end on another origin | Possibly a populate token | The two live-preview routes, with CORS for `site_url` only |
| Crafted upload | Bytes: image, SVG, PDF, anything | The upload pipeline and image decoders |
| Crafted URL for `pasteURL` | A URL | The server's outbound fetch |
| Host operator | A shell and the database credentials | Everything. B7 adds rules and a trail, not power |
| CI and release pipeline | GitHub Actions tokens, signing identity | Release artifacts and the image |
| Malicious dependency | Code in the build | Whatever the process can do |

## Entry points

[`routes.md`](routes.md) lists every route with its identity gate (`Who`), rate rule (`Limit`) and whether it can return document data. It's generated from the route table in `crates/tachyon-api/src/routes.rs`, and `security_routes_md_matches_the_table` (`crates/tachyon-api/tests/inventory.rs`) fails when the two disagree. `every_route_is_added_through_the_builder` fails when a route is added without a row. This file doesn't restate the routes; it groups them by gate in [Entry points in the route table](#entry-points-in-the-route-table). `Who` is enforced: the six `…_routes_answer_each_principal_as_the_table_says` tests in `crates/tachyon-api/tests/authz_matrix.rs` send every row as every principal and fail when a handler answers looser or tighter than its row; `a_route_without_a_matrix_row_fails` fails for a row the matrix can't judge.

Some ways in aren't routes, so the table leaves them out. Each has its own section in [Entry points outside the route table](#entry-points-outside-the-route-table): the startup Switch, the live-preview preflight, host-only commands, storage backends, outbound calls, the admin's static files, the database, background jobs, and the server log. The in-flight cap's 503 answers before any route is matched too (B1-4). A middleware that answers a request by itself is a way in that no scan of router calls can see, so each needs a row here.

## B1: client to proxy to server

The server speaks plain HTTP and expects a proxy in front for TLS. It listens on `127.0.0.1:3000` by default and refuses to listen anywhere else until `public_url` is set.

| ID | STRIDE | Threat | Control | Test | Status |
|---|---|---|---|---|---|
| B1-1 | Spoofing | A client sends `X-Forwarded-For` to dodge the lockout or a rate limit | The forwarding header is read only from a peer in `trusted_proxies`, right to left, stopping at the first untrusted hop: `crates/tachyon-api/src/auth/client.rs` | `the_client_is_the_first_untrusted_hop_from_the_right`, `a_forwarded_for_from_an_untrusted_peer_is_ignored`, `a_forged_forwarded_for_from_an_untrusted_peer_changes_nothing`, `serve_knows_each_clients_address`, `spoofed_forwarding_headers_from_untrusted_peers_change_nothing`, `a_trusted_peer_is_read_only_as_chained`, `ipv4_mapped_ipv6_shares_the_v4_count` | Tested |
| B1-2 | Denial of service | A proxy forwards addresses but isn't listed in `trusted_proxies`, so every visitor shares one limit | A refused request from an untrusted peer that sent the header logs a warning once an hour: `crates/tachyon-api/src/limits.rs`. Config is checked at startup: `crates/tachyon/src/config.rs` | `the_proxy_trap_is_warned_of_for_a_public_untrusted_peer`, `trusted_proxies_and_the_client_header_are_checked` | Tested |
| B1-3 | Information disclosure | Traffic read or changed in transit | TLS is the proxy's job. The binary sends HSTS when `public_url` is https, uses a `__Host-` `Secure` cookie, and stays on loopback until `public_url` is set: `crates/tachyon-api/src/lib.rs`, `crates/tachyon-api/src/auth/routes.rs`, `crates/tachyon/src/config.rs` | `an_https_public_url_turns_on_hsts`, `login_sets_a_secure_host_cookie_and_can_return_a_bearer_token`, `listens_on_localhost_by_default_and_file_is_optional`, `public_url_is_required_off_loopback` | Tested; TLS itself is accepted as yours (A1) |
| B1-4 | Denial of service | A flood of requests exhausts memory or the pool | `max_in_flight` (512) for everyone and `anonymous_in_flight` (384) after resolve, answered 503 with `Retry-After` at once; a slot is held until the response body ends. A credential (bearer or cookie) that hasn't verified on this server is no one: its lookup takes a slot of the anonymous share, else one of a reserve of half what that share leaves (64 at the defaults, at most 8 per client, an IPv4 address or IPv6 /64), else 503 with `Retry-After: 1` from memory, with no query; a failed one holds its slot until its answer has been sent. The reserve's 8 are per client as the rate limits key it, so one /64 or one client behind a trusted proxy is one client. Everything without a verified credential (anonymous callers, unverified credentials, the admin's files and the 404 for a path with no route) takes at most 448 of 512 together, so verified callers (a session, key, share link or preview token) keep 64, and all 128 when no junk-credential flood runs; probes take no slot. A credential that has verified is remembered by its SHA-256 (at most 10,000 per process, the least recently verified going first) and needs no slot, though it's looked up every time. 30 s request limit, 10 MB JSON limit: `crates/tachyon-api/src/limits.rs`, `crates/tachyon-api/src/lib.rs` | `the_request_past_the_cap_is_503_with_headers`, `anonymous_stops_at_its_cap_while_signed_in_passes`, `a_slot_is_held_while_the_body_streams`, `a_slot_comes_back_when_the_client_disconnects`, `a_slot_comes_back_after_a_panic`, `slow_requests_get_503_problem_json`, `a_bad_key_flood_holds_the_anonymous_share_and_eight_more`, `a_stale_cookie_flood_is_held_the_same_way_and_never_counted`, `a_malformed_credential_holds_its_slot_until_it_is_counted`, `anonymous_readers_and_a_full_reserve_leave_signed_in_callers_room`, `a_cancelled_or_refused_lookup_gives_everything_back`, `a_bearer_beside_a_proven_cookie_is_judged_by_the_bearer`, `a_verified_caller_holds_no_anonymous_slot_in_its_handler`, `a_stale_cookie_is_anonymous_for_the_cap`, `a_clean_client_in_parallel_is_never_held_back`, `health_answers_at_the_cap`, `proven_stays_under_ten_thousand_and_the_least_recent_goes_first`, `the_reserve_follows_the_two_caps`, `the_reserve_map_is_empty_when_nothing_is_held`, `the_reserve_is_counted_by_client_not_by_address`, `a_reserve_slot_given_back_frees_one_turn_not_all`, `a_failed_credential_holds_its_slot_until_its_answer_is_read`, `admission_holds_for_every_method`, `a_share_link_and_a_preview_token_are_proven_once_they_work`, `admin_files_and_404s_cant_refuse_a_proven_key`, `a_streamed_upload_without_a_length_stops_at_the_limit` | Tested |
| B1-5 | Denial of service | A client that stops reading a response, or sends a request head slowly, holds its slot and socket indefinitely | A send-stall timeout (`[server] send_timeout`, 60 s) cuts off a client that takes none of an answer's bytes for that long, and a request head must arrive within 30 s: `crates/tachyon-api/src/serve.rs` | `a_client_that_stops_reading_is_cut_off_and_its_answer_dropped`, `a_slow_reader_that_keeps_reading_gets_the_whole_answer`, `a_client_that_stops_mid_head_is_closed_after_the_head_timeout` | Tested |
| B1-6 | Denial of service | One script fills a public create form | `anonymous_writes` (20/min per address, shared across servers through Postgres), counted before the body is read; refusals never raise the count: `crates/tachyon-api/src/limits.rs`, `crates/tachyon-db/src/rates.rs` | `burst_of_ten_thousand_creates_stays_under_the_limit`, `two_routers_on_one_database_share_the_count`, `retry_after_holds_after_refused_tries`, `a_refused_requests_body_is_never_read`, `a_refused_hit_does_not_raise_the_count` | Tested |
| B1-7 | Denial of service | A limit locks out an office behind one address | Signed-in callers are never counted per address; a stale cookie isn't a credential failure; only the request carrying a bad credential is refused. Admission never reads whether an address is refused, so a credential that has verified passes a flood from its own address, and sign-in with a stale cookie takes an anonymous slot like any visitor. A credential's first use on this server may get a 503 while a flood holds the anonymous share and that address's 8 reserve slots; one success ends it | `signed_in_callers_on_the_same_address_are_never_refused`, `a_stale_cookie_is_not_a_credential_failure`, `no_credential_passes_a_client_over_credential_failures`, `another_addresss_failures_never_refuse_a_signed_in_editor`, `a_proven_credential_passes_a_flood_from_its_own_refused_address`, `a_clean_client_in_parallel_is_never_held_back` | Tested |
| B1-8 | Denial of service | An attacker rotates through an IPv6 /48: 65,536 /64 keys | IPv6 is folded to its /64; the in-flight cap bounds the load; the deny cache holds at most 10,000 entries. Eight or more addresses can fill the credential reserve: while they do, a credential's first use on this server gets 503, and nobody whose credential has verified is refused | `addresses_in_one_v6_64_share_a_count_and_others_dont`, `ipv6_counts_by_its_64`, `rotating_inside_one_v6_64_shares_one_count`, `the_cache_evicts_at_ten_thousand`, `a_bad_key_flood_holds_the_anonymous_share_and_eight_more` | Accepted (A2) |
| B1-9 | Denial of service | The in-flight cap is per process, so three servers allow three times as much | | | Accepted (A3) |
| B1-10 | Denial of service | The counter store can't be reached | `credential_failures` fails closed (503); `anonymous_writes` fails open with a warning; no answer in time is a refusal | `credential_failures_fail_closed_on_a_starved_pool`, `anonymous_writes_fail_open_when_the_counts_dont_answer`, `slow_counts_refuse_rather_than_fail_open` | Tested; failing open is accepted (A4) |
| B1-11 | Tampering | Limits bypassed by path case, trailing slashes, `HEAD`, `OPTIONS`, method-override headers, an unknown token prefix, pipelining or parallel requests | Rules are read from the route-table row the router matched, so a spelling that reaches a handler has its row; a write is any `POST`, `PUT`, `PATCH` or `DELETE` under `/api/` without an exempt row, whatever headers say; an `Authorization` that doesn't resolve is a 401, never anonymous; one check per client and rule at a time, so each request counts: `crates/tachyon-api/src/limits.rs`, `crates/tachyon-api/src/routes.rs`, `crates/tachyon-api/src/auth/principal.rs` | `path_case_and_trailing_slashes_dont_escape_a_rule`, `head_and_options_dont_count_or_bypass`, `method_override_headers_are_ignored`, `an_unknown_token_format_is_a_credential_failure`, `a_bad_credential_of_every_kind_is_counted_on_every_route`, `pipelined_requests_on_one_connection_are_each_counted`, `n_parallel_failures_count_n`, `a_refusal_lapses_at_its_edge_and_postgres_decides_after` | Tested |
| B1-12 | Repudiation | No record of who sent a request | Every answer carries a request ID, logged with the request: `crates/tachyon-api/src/request_id.rs` | `request_ids_are_echoed_or_generated`, `panics_get_500_problem_json_with_request_id` | Tested |
| B1-13 | Spoofing | `trusted_proxies` lists a range that includes clients, so they can claim any address and dodge every per-address rule | A listed peer's forwarding header is believed by design. Config checks the syntax only; nothing refuses a wide range such as `0.0.0.0/0`. SECURITY.md says to list the proxy and nothing else | `trusted_proxies_and_the_client_header_are_checked` (syntax only) | Accepted (A22) |
| B1-14 | Tampering | Request smuggling: the proxy and the server disagree where a request ends | The server speaks HTTP/1.1 only, with hyper's parser: `Transfer-Encoding` wins over `Content-Length`, which it drops; differing `Content-Length` values, and `Transfer-Encoding` on HTTP/1.0, are refused. The server forwards nothing, so a desync can only be between your proxy and it: `crates/tachyon-api/src/serve.rs` | `an_h2c_client_never_gets_http2` (HTTP/1.1 only) | Accepted (A23) |
| B1-15 | Denial of service | Anyone handed a share link, a preview token or an API key holds every in-flight slot with reads of one document | Such a caller counts as signed in, so `anonymous_in_flight` doesn't bound it: only `max_in_flight` (512) does, the 128 slots kept from anonymous callers included: `guard` in `crates/tachyon-api/src/limits.rs` | `anonymous_stops_at_its_cap_while_signed_in_passes` | Accepted (A31) |

## B2: server to Postgres

Postgres holds everything but the files. Anyone with its credentials has the whole CMS.

| ID | STRIDE | Threat | Control | Test | Status |
|---|---|---|---|---|---|
| B2-1 | Tampering | SQL injection through filters, sorts or query strings | Values are always bound parameters. SQL built from strings is listed with its reasons in [`audit/sql-construction.md`](audit/sql-construction.md), and a test fails on a site that isn't listed. Query size is capped: `crates/tachyon-db/src/query.rs`, `crates/tachyon-core/src/query.rs` | `every_built_sql_site_is_listed`, `the_detector_sees_what_it_should`, `limits_size_and_depth` | Tested |
| B2-2 | Information disclosure | Database credentials in logs | The database location is logged without user or password: `crates/tachyon/src/main.rs` | `database_location_leaves_out_the_user_and_password` | Tested |
| B2-3 | Information disclosure | SQL traffic read on the network | sqlx's default `sslmode` is `prefer`, which falls back to plain text | | Accepted (A5): set `sslmode=verify-full` in `database_url` when Postgres is on another machine |
| B2-4 | Information disclosure | A leaked dump or backup | Passwords are Argon2id hashes and tokens SHA-256 hashes, so a dump hands out no working credential. Content is stored in clear | `keys_are_shown_once_and_stored_hashed`, `hashes_verify_and_differ_each_time` | Tested for credentials; content at rest is open: #94 (instance key) |
| B2-5 | Tampering | A database error's text reaches the caller | Driver errors become a 500 with a request ID; the cause goes to the log: `crates/tachyon-api/src/error.rs` | `a_job_that_failed_without_an_answer_still_has_one` (the stored problem has the title only), `error_paths_never_carry_the_canary` | Tested for jobs, and that no refusal carries a hidden field's value; no test provokes a driver error on every route |
| B2-6 | Tampering | A binary migrates a database another server is still using, or one newer than itself | `users` never migrates and refuses a mismatch; readiness fails when the database is behind or a migration failed: `crates/tachyon/src/users_cmd.rs`, `crates/tachyon-api/src/health.rs` | `mismatched_migrations_are_refused_and_nothing_migrates`, `a_changed_migration_is_refused`, `a_database_behind_the_binary_fails_migrations`, `a_failed_migration_row_fails_migrations` | Tested |
| B2-7 | Denial of service | Two servers migrating at once deadlock | Migrations take no `CONCURRENTLY` index; indexes are built in startup heal | `two_servers_started_together_both_come_up` | Tested |
| B2-8 | Denial of service | A runaway query holds a connection | Postgres cancels a request's query at 35 s (`crates/tachyon-db/src/lib.rs`), behind the 30 s request limit | `slow_requests_get_503_problem_json` (the request limit) | Accepted (A6): the statement timeout is a backstop with no test of its own |
| B2-9 | Denial of service | Tables grow for ever | Finished and failed jobs are swept after `keep_finished_days` and `keep_failed_days`; rate counts after two windows; the Trash after `[trash] empty_after_days`, when set: `crates/tachyon-db/src/jobs.rs`, `crates/tachyon-db/src/rates.rs`, `crates/tachyon-api/src/jobs.rs` | `done_and_cancelled_go_after_keep_finished_days`, `failed_jobs_stay_until_keep_failed_days`, `sweep_deletes_only_old_rows`, `the_sweep_purges_at_the_boundary` | Tested |
| B2-10 | Tampering | Rate counts vanish after a crash or on a promoted standby | `rate_counts` is unlogged on purpose; the lockout, which matters more, is in a logged table | | Accepted (A7) |
| B2-11 | Information disclosure | Personal data is kept longer than it's needed, or leaks with a dump | Failure counts go once their window and lock have passed; dead sessions, with their address and user agent, are swept; rate counts after two windows: `crates/tachyon-db/src/auth.rs`, `crates/tachyon-db/src/rates.rs`. `audit_log` keeps the client address for as long as the row lives, and emails stay in clear | `the_sweep_deletes_counts_that_have_run_out`, `sessions_expire_idle_and_absolute`, `sweep_deletes_only_old_rows` | Tested for the sweeps; audit rows have no retention: Open, #700; data at rest is open: #94 (instance key) |

## B3: server to storage

Files live on local disk, in S3 or an S3-compatible bucket, or in Azure or Google Cloud Storage. The server picks every key; nothing a request sends reaches a path unchecked.

| ID | STRIDE | Threat | Control | Test | Status |
|---|---|---|---|---|---|
| B3-1 | Tampering | A filename or key escapes the storage root | Keys are `{collection}/{id}/{filename}` with the name cleaned; local storage refuses anything outside its root: `crates/tachyon-media/src/storage.rs`, `crates/tachyon-core/src/uploads.rs` | `local_store_stays_under_root`, `keys_are_plain_segments`, `awkward_names_round_trip`, `a_name_with_a_path_stays_a_name`, `an_instructed_name_with_a_path_stays_a_name` | Tested |
| B3-2 | Information disclosure | Storage credentials leak through config output, logs or `Debug` | Credentials are read from the environment only and filtered out of the settings; `Debug` shows none | `credentials_only_from_env`, `debug_shows_no_secret`, `an_azure_identity_takes_only_identity_variables` | Tested |
| B3-3 | Information disclosure | Credentials sit in environment variables, which other tools on the host can read | Every setting, credentials included, can be read from a file instead: `TACHYON_*_FILE` names a mounted secret, and setting both forms is refused: `FileEnv` in `crates/tachyon/src/config.rs` | `the_database_url_comes_from_a_file`, `a_storage_credential_comes_from_a_file`, `a_storage_credential_file_stays_out_of_the_settings`, `both_set_is_an_error_naming_both`, `an_unreadable_file_names_the_path_not_the_contents` | Tested |
| B3-4 | Information disclosure | Another user on the host reads uploads mid-flight | The spool directory must be private to the server, and the check follows no links: `crates/tachyon/src/config.rs` | `the_spool_is_private_to_the_server`, `the_spool_check_follows_no_links` | Tested |
| B3-5 | Information disclosure | A bucket left public exposes a private collection | A storage that signs downloads gets no public URLs. The bucket's own policy is yours | `signed_downloads_redirect_after_access`, `signed_storages_keep_the_route_s_rules` | Tested for the server; the bucket policy is accepted as yours (A1) |
| B3-6 | Information disclosure | A signed download link outlives the reader's access | Links are made only after the read check, never stored, and last at most 7 days (`expires_in`) | `signed_links_last_seven_days_at_most`, `signed_downloads_redirect_after_access` | Accepted (A8) |
| B3-7 | Tampering | A client upload overwrites a checked file or is claimed by someone else | Staging keys are separate; a claim matches its user and scope once: `crates/tachyon-api/src/uploads.rs` | `client_upload_cant_be_claimed_by_another_user`, `a_claim_is_taken_once`, `a_client_cant_overwrite_the_checked_file`, `claims_are_matched_in_their_scope` | Tested |
| B3-8 | Denial of service | A client upload to S3 or Azure is any size until it's claimed | On S3 the upload is a PUT signed over the exact requested length, so the bucket refuses any other size, and a store with no credentials signs no PUT (`presign_put` in `crates/tachyon-media/src/storage.rs`). Azure's SAS can't carry a size, so there the claim is the control: an oversize object gets a 413 and is deleted. Everywhere, outstanding instructions are capped and strays swept | `sigv4_matches_the_aws_sdk`, `s3_without_its_credentials_signs_no_put`, `outstanding_instructions_are_capped`, `stray_staging_objects_are_swept` | Tested on S3; accepted on Azure (A9) |
| B3-9 | Information disclosure | Signed links point somewhere the admin's CSP doesn't list | The CSP's media origins are computed from the configured storages | `s3_presigned_links_come_from_a_listed_origin`, `media_origins_are_exactly_the_storages` | Tested |

## B4: server to the outside

The server makes three kinds of outbound call: a `pasteURL` fetch, the breach check, and the storage API. There are no webhooks yet (#108, #109). Live preview makes none: the front end calls in over B1, and a preview token never goes in a URL.

| ID | STRIDE | Threat | Control | Test | Status |
|---|---|---|---|---|---|
| B4-1 | Spoofing, elevation | A `pasteURL` reaches the server's own network or a metadata service (SSRF) | Each hop is checked before it's sent; names resolve once through a resolver that refuses any non-public address, and the connection goes to those addresses; at most 5 redirects; proxy variables ignored: `crates/tachyon-media/src/fetch.rs`, `crates/tachyon-core/src/net.rs` | `names_resolving_privately_are_refused`, `connects_to_the_resolved_address`, `each_hop_is_guarded_on_its_own`, `redirects_are_bounded_and_checked`, `hops_are_checked_before_they_are_sent`, `public_addr_table`, `proxy_variables_are_ignored` | Tested |
| B4-2 | Denial of service | A slow or huge remote file | One timeout for the whole fetch, and the collection's size cap with or without a length | `a_slow_body_times_out`, `the_cap_holds_with_and_without_a_length`, `a_pasted_url_gets_the_upload_time_limit` | Tested |
| B4-3 | Information disclosure | A fetch error reflects what an internal server answered | Errors never carry the resolved address or the remote body | `upstream_errors_say_nothing_the_server_sent` | Tested |
| B4-4 | Elevation | `skipSafeFetch` turns the SSRF guard off, and anyone who can change schemas over HTTP can set it, so one Schemas-capable password reaches the cloud metadata service | `skipSafeFetch` is honoured only when the host sets `[uploads] allow_skip_safe_fetch`, off by default; without it a schema write that sets it is refused and a stored one is ignored at fetch time: `crates/tachyon-media/src/fetch.rs`, `crates/tachyon-core/src/uploads.rs` | `allow_skip_safe_fetch_is_off_by_default`, `skip_safe_fetch_is_ignored_without_the_host_setting`, `a_schema_write_setting_skip_safe_fetch_is_refused_without_it`, `skip_safe_fetch_works_with_the_host_setting` | Tested |
| B4-5 | Information disclosure | The breach check leaks the password | Only the first five characters of its SHA-1 leave the server, with padded responses: `crates/tachyon-api/src/auth/password.rs` | `breach_check_finds_a_listed_password` | Tested |
| B4-6 | Denial of service | The breach service is down, so passwords go unchecked | Treated as clear, with a warning | `breach_check_passes_when_the_service_is_down_or_slow` | Accepted (A11) |
| B4-7 | Spoofing | A page on the front end's origin, or another window, feeds the live-preview script a token or a change | `@tachyon-cms/live-preview` takes messages only from the admin's window and origin: `packages/live-preview/src/index.ts` | "refuses a message from any window but the admin's, even on its origin", "ignores a token and a change from another origin" (`packages/live-preview/test/live-preview.test.ts`) | Tested |

## B5: admin page to API

The admin is a SvelteKit SPA served by the server. It signs in with the `__Host-tachyon_session` cookie (`HttpOnly`, `Secure`, `SameSite=Strict`).

| ID | STRIDE | Threat | Control | Test | Status |
|---|---|---|---|---|---|
| B5-1 | Tampering | Cross-site request forgery with the session cookie | Every cookie-signed unsafe request needs an `Origin` matching `public_url` or `allowed_origins`; bearer tokens skip it: `same_site` in `crates/tachyon-api/src/auth/principal.rs` | `cookie_writes_need_a_matching_origin`, `every_unsafe_cookie_write_needs_our_origin`, `a_cross_site_write_carries_code_origin`, `bearer_tokens_skip_the_origin_check`, `every_cookie_write_refuses_a_foreign_or_missing_origin` | Tested |
| B5-2 | Spoofing | Login CSRF: a site signs your browser in to its own account | Login takes JSON only, and no route but live preview answers CORS | `login_refuses_a_body_that_isnt_json`, `only_the_preview_routes_send_cors_headers` | Tested |
| B5-3 | Elevation | Stored script injection through a field value runs in the admin | A CSP with a fresh nonce per response and no inline script; the admin's lint refuses `{@html}` and `innerHTML`: `csp` in `crates/tachyon-api/src/admin.rs`, `admin/eslint.config.js` | `the_nonce_differs_per_response_and_matches_every_script`, `every_script_tag_gets_the_nonce`, "markup-like labels render as text in the builder and the review" (`admin/e2e/review.spec.ts`), "no CSP violation from the editor" (`admin/e2e/richtext.spec.ts`) | Tested for the builder; every field type in list, edit, history, diff and trash is planned (admin rendering) |
| B5-4 | Tampering | The CSP allows inline style attributes (`style-src-attr 'unsafe-inline'`) | No script can come of it, and `img-src` keeps `url()` to the server and storages | `styles_are_self_with_attributes_allowed` | Accepted (A12) |
| B5-5 | Information disclosure | Script steals the session | The cookie is `HttpOnly` | `login_sets_a_secure_host_cookie_and_can_return_a_bearer_token` | Tested |
| B5-6 | Tampering | Clickjacking | `frame-ancestors 'none'` and `X-Frame-Options: DENY` everywhere but served files | `corp_permissions_and_frame_headers`, `files_may_be_framed_and_the_rest_may_not` | Tested |
| B5-7 | Information disclosure | A shared cache keeps a signed-in answer | Signed-in answers carry `Cache-Control: no-store` unless the handler sets its own | `signed_in_answers_are_never_cached` | Tested |
| B5-8 | Information disclosure | A token leaks through `Referer` | `Referrer-Policy: no-referrer` on every answer | `hardening_headers_cover_success_and_not_found` | Tested |

## B6: CLI to server over HTTP

`tachyon content push` and `pull` keep a site's content as files. They use `TACHYON_API_KEY` and never read `tachyon.toml` or touch the database.

| ID | STRIDE | Threat | Control | Test | Status |
|---|---|---|---|---|---|
| B6-1 | Information disclosure | The API key is printed, or sent to a host other than the server | The key goes only to the server's origin; output never echoes it: `crates/tachyon/src/client.rs` | `a_server_echoing_the_key_never_prints_it`, `a_second_loopback_port_never_sees_authorization`, `client_help_hides_the_server_address` | Tested |
| B6-2 | Tampering | A hostile server makes `pull` write outside its folder | Slugs and paths are checked; symlinks planted mid-run are refused | `hostile_slugs_and_cursors_write_nothing_outside`, `symlinks_planted_mid_run_are_refused` | Tested |
| B6-3 | Spoofing | A hostile server redirects a download to a private address | Redirects are checked as SafeFetch does; a second hop isn't followed | `a_302_to_metadata_or_private_is_refused_and_never_requested`, `a_second_hop_isnt_followed` | Tested |
| B6-4 | Elevation | Anyone who can merge to the content branch publishes through CI | `push` acts as the key's account | | Accepted (A13) |
| B6-5 | Information disclosure | The key sits in an environment variable | `TACHYON_API_KEY_FILE` | `the_api_key_comes_from_a_file` | Tested |

## B7: CLI to Postgres directly

`tachyon users`, `migrate` and `schema` connect with the server's own settings. Database credentials are full control already, so these commands add no power; they add rules and a trail.

| ID | STRIDE | Threat | Control | Test | Status |
|---|---|---|---|---|---|
| B7-1 | Elevation | Account recovery is reachable over the network | No route, `serve` flag or environment variable triggers it; it needs a shell and the database: `crates/tachyon/src/users_cmd.rs` | `security_routes_md_matches_the_table` (no such route exists), `a_password_flag_is_rejected` | Tested |
| B7-2 | Information disclosure | A recovery password lands in shell history or `ps` | Read from a no-echo prompt asked twice, or one line of stdin; never an argument or variable | `a_password_flag_is_rejected`, `a_terminal_hides_the_password_and_asks_again_on_a_mismatch`, `ctrl_c_at_the_prompt_leaves_echo_on` | Tested |
| B7-3 | Repudiation | A host recovery leaves no trace | One `audit_log` row with actor `host`, in the same transaction | `set_password_writes_one_host_audit_row`, `an_entry_is_written_in_the_callers_transaction` | Tested |
| B7-4 | Spoofing | After recovery, the attacker's sessions or keys still work | `set-password` ends every session, revokes the account's API keys, and clears both kinds of lock; `--keep-keys` keeps the keys for a site build that can't stop | `set_password_ends_every_session`, `set_password_revokes_the_keys`, `set_password_keep_keys_leaves_them_working`, `set_password_clears_both_kinds_of_lock` | Tested |
| B7-5 | Tampering | `schema apply` deletes data without asking | Destructive changes need `--yes`: `crates/tachyon/src/schema_cmd.rs` | `destructive_changes_need_yes` | Tested |
| B7-6 | Tampering | A backup can't be restored, or an upgrade breaks a real database | CI restores each released version's fixture and migrates it with this build (`drill-upgrade`), and round-trips a fresh seed through `pg_dump` and `pg_restore` (`drill-roundtrip`), then smoke-tests the server on it: `.github/workflows/ci.yml`, `scripts/upgrade-drill.sh`, `crates/tachyon/tests/upgrade_drill.rs`. Migrations on synthetic old rows: `crates/tachyon-api/tests/upgrade.rs` | `every_seeded_document_reads_back_the_same`, `create_update_publish_upload_trash_restore_work`, `tachyon_users_set_password_works_on_the_restored_database` | CI-enforced |

## B8: a job acting as a user later

Scheduled publishes, schema changes and file jobs run in the server's own workers. A job runs as whoever queued it, as they are when it runs.

| ID | STRIDE | Threat | Control | Test | Status |
|---|---|---|---|---|---|
| B8-1 | Elevation | A job keeps rights its creator has since lost | `Principal::for_job` reads the user, or the key with its scopes, at run time; a deleted user or revoked key fails the job | `a_scheduler_who_lost_their_rights_fails_the_job`, `demoted_scheduler_job_fails`, `a_change_whose_creator_lost_schemas_fails` | Tested |
| B8-2 | Elevation | An Admin's retry runs the job with the Admin's rights | A retried job still runs as its creator; the audit row names who retried it: `crates/tachyon-api/src/jobs_api.rs` | `a_retry_writes_its_audit_row` | Tested |
| B8-3 | Tampering | A retry publishes stale content, or a job runs twice at once | Per-kind retry policy; `changed_since` refusals; `attempts` never reset, so the fence on the claimed attempt holds | `retry_after_the_document_changed_is_changed_since`, `retry_after_a_later_schedule_ran_is_changed_since`, `a_stale_run_cannot_complete_a_retried_job`, `two_retries_at_once_requeue_once`, `job_runs_once_across_workers`, `the_policy_matches_the_spec_table` | Tested |
| B8-4 | Information disclosure | A job's error shows a value a field rule hides | `last_error` is never returned; the shown problem is re-filtered for the viewer: `crates/tachyon-api/src/jobs_api.rs` | `last_error_never_reaches_error_json`, `a_hidden_fields_error_is_dropped_and_flagged`, `rows_never_carry_payload_or_last_error`, `a_failed_publish_stores_no_submitted_value` | Tested |

## Entry points in the route table

Grouped by the `Who` column of [`routes.md`](routes.md). That column is the identity gate only; collection rules apply on top.

### `Public`: setup, sign-in, health, admin files

| ID | STRIDE | Threat | Control | Test | Status |
|---|---|---|---|---|---|
| E1-1 | Spoofing | Password guessing | Per account and address at 5 failures, per account from everyone at 50, per address on any account at 100 (429), in Postgres: `count_attempt` in `crates/tachyon-db/src/auth.rs` | `failures_lock_after_five_in_the_window`, `wrong_passwords_from_many_addresses_lock_the_account_for_everyone`, `one_address_failing_on_many_accounts_is_told_to_wait`, `parallel_logins_get_no_more_checks_than_the_lockout_allows` | Tested |
| E1-2 | Information disclosure | Sign-in tells which emails have accounts | Same answer and one Argon2 check for a wrong password, an unknown email and a locked account | `wrong_password_unknown_email_and_lockout_look_the_same`, `every_login_runs_one_argon2_check`, `the_dummy_check_runs_argon2_as_a_real_one_does` | Tested |
| E1-3 | Denial of service | The lockout is used to keep the owner out | A lock from one address doesn't lock the owner elsewhere; the account's own live sessions pass the account-wide lock | `a_lockout_from_one_address_doesnt_lock_out_the_owner_elsewhere`, `the_owner_signs_in_through_an_account_wide_lock_from_a_signed_in_client`, `the_lockout_follows_the_account_across_addresses` | Tested; the owner's own password checks from a locked-out address: Accepted (A33) |
| E1-4 | Denial of service | Sign-ins burn the CPU on Argon2 | Checks run at most one per core; a wait over 2 s is a 429 | `a_full_gate_answers_429_with_retry_after`, `parallel_logins_get_no_more_checks_than_the_ceilings_allow` | Tested |
| E1-5 | Spoofing | Weak or breached passwords | 12 to 256 characters, not the email, checked against known breaches | `short_passwords_and_bad_emails_are_refused`, `breached_passwords_are_refused_at_setup_and_change`, `a_new_email_cant_be_the_password` | Tested |
| E1-6 | Elevation | A stranger reaches a fresh server first and creates the first Admin | While no account exists, `POST /api/setup` needs a one-time token: 32 random bytes, stored only as its SHA-256, logged once at first start or replaced by `tachyon setup-token`, and deleted by the setup that uses it. Setup works once, ever, and the server stays on loopback until `public_url` is set: `crates/tachyon-api/src/auth/setup_token.rs`, `crates/tachyon-api/src/auth/routes.rs` | `setup_needs_the_token`, `a_wrong_token_is_refused_before_hashing`, `setup_deletes_the_token`, `a_replaced_token_no_longer_works`, `two_servers_starting_make_one_token`, `setup_creates_the_first_admin_once`, `setup_token_cli_replaces_it_and_refuses_after_setup`, `public_url_is_required_off_loopback` | Tested; whoever reads the first-start log can set up first (A15) |
| E1-7 | Spoofing | Repeated failed setups | A setup tried after setup is done, and one with a wrong setup token, are both counted under `credential_failures`; past the limit the address gets a 429 | `failed_setups_are_counted`, `wrong_setup_tokens_are_counted`, `wrong_setup_tokens_over_the_limit_are_429`, `a_signed_in_callers_failed_setups_are_never_refused` | Tested |
| E1-8 | Information disclosure | Health answers reveal the version, host, database or errors | Fixed bodies and fixed check names only | `health_bodies_name_no_version_host_or_database`, `a_not_ready_body_has_only_the_fixed_fields`, `readyz_says_why_from_fixed_names_only` | Tested |
| E1-9 | Denial of service | `/readyz` hammered, or a busy pool reads as not ready | Results cached for 1 s; a dedicated connection outside the pool | `results_are_cached_for_a_second`, `health_answers_with_the_pool_exhausted`, `healthz_answers_ok_and_touches_nothing` | Tested |
| E1-10 | Spoofing | An open redirect sends a visitor from your server to a site of the attacker's | No redirect target comes from the request: `/` and `/admin` go to `/admin/`, and a signed download goes to a link the configured storage signed (`crates/tachyon-api/src/admin.rs`, `crates/tachyon-api/src/files.rs`). After sign-in the admin follows `next` only to an admin page on its own origin: `admin/src/lib/next.ts` | `root_and_bare_admin_redirect_307`, `signed_downloads_redirect_after_access`, "safeNext(%s) → %s" (`admin/src/lib/next.test.ts`) | Tested |

### Credentials on any route

`resolve` in `crates/tachyon-api/src/auth/principal.rs` turns the `Authorization` header or the session cookie into a principal once per request.

| ID | STRIDE | Threat | Control | Test | Status |
|---|---|---|---|---|---|
| E2-1 | Spoofing | A bad or revoked credential falls back to anonymous instead of failing | A credential that's present and doesn't work is a 401; an expired cookie alone means signed out | `bad_or_revoked_credentials_are_401_not_anonymous` | Tested |
| E2-2 | Spoofing | Guessing key, preview-token or share-link secrets | 32 random bytes each; key secrets compared in constant time (`subtle`); failures counted under `credential_failures`. A guess costs at most one indexed read, none for a value of no known shape, and holds an admission slot until it's answered, with one exception: a credential that verified here and was then revoked is still remembered on its next request, so that one failure is looked up without a slot, then counted and forgotten. A failed credential is never remembered as verified, a signed-out session is forgotten on its next request, and a revoked one is refused on its next request | `invalid_key_token_and_share_link_are_counted`, `valid_sign_in_key_and_share_link_are_not_counted`, `a_bad_credential_of_every_kind_is_counted_on_every_route`, `a_failed_or_stale_credential_is_never_proven`, `a_revoked_credential_is_refused_at_once_and_forgotten` | Tested for counting; constant-time comparison has no timing test (A16) |
| E2-3 | Elevation | A key mints keys, or one wider than its owner may hold | Keys are made from a session only; only a role with `users` grants `admin` scope; scopes only narrow | `scopes_narrow_what_a_key_can_do`, `read_only_keys_stay_read_only`, `a_demoted_owner_narrows_their_keys`, `keys_stay_narrowed_by_scopes`, `a_key_cant_create_a_wider_key` | Tested |
| E2-4 | Elevation | A session or key keeps working after logout, revocation, a password change or expiry | Sessions and keys end at each of these | `logout_and_session_revocation_end_access`, `changing_password_signs_out_other_sessions`, `a_new_password_revokes_every_key`, `expired_and_revoked_keys_are_refused`, `sessions_expire_idle_and_absolute`, `a_new_email_signs_out_other_sessions`, `logout_ends_the_session`, `a_password_change_ends_other_sessions`, `the_recovery_cli_ends_every_session_and_key`, `a_role_change_applies_on_the_next_request`, `a_deleted_users_session_and_keys_stop_at_once`, `an_admin_ends_only_their_own_sessions_keys_and_links` | Tested |
| E2-5 | Elevation | A preview token reaches more than its one document | Deny by default: method, route, ID as minted and query parameters must all match its scope; refusals read as a missing document | `a_read_token_reads_its_draft_and_nothing_else`, `a_populate_token_reaches_only_its_live_preview`, `a_global_read_token_reads_only_that_global`, `a_preview_tokens_refusals_look_like_a_missing_document`, `a_preview_token_ends_with_its_time_and_its_session` | Tested |
| E2-6 | Elevation | A share link outlives its minter's rights, or reads more than its document | Read only, one document, exactly one `Tachyon-Share: 1` header, ends when the minter can no longer publish it | `a_link_reaches_nothing_but_its_document`, `a_link_ends_with_its_minters_rights`, `a_link_needs_exactly_one_share_header`, `a_key_minted_link_reads_no_more_than_the_key`, `revoking_one_or_all_ends_links_at_the_next_request` | Tested; anyone holding a link reads the draft until it ends (A17) |
| E2-7 | Information disclosure | A preview token travels in a URL | No token is ever filled into a preview URL; a stored `{token}` placeholder fills nothing and is warned of at startup | `a_stored_token_placeholder_loads_and_fills_nothing`, `a_stored_token_in_a_preview_url_is_warned_of_at_startup` | Tested |
| E2-8 | Information disclosure | A share link's token travels in a URL, unlike a preview token | It does, on purpose: minting fills the `tcl_` token into the collection's `shareUrl`, so it reaches your front end's access log, the reader's browser history, and any `Referer` your front end sends: `share::mint` in `crates/tachyon-api/src/share.rs`. It's read only, for one draft, and ends as E2-6 says | `a_link_reaches_nothing_but_its_document`, `a_link_ends_with_its_minters_rights` | Accepted (A17) |

### `Rules`: content, globals, versions, trash, files

The collection's access rules decide, anonymous callers included. Read rules become part of the SQL for each caller (`crates/tachyon-api/src/access.rs`, `crates/tachyon-db/src/query.rs`).

| ID | STRIDE | Threat | Control | Test | Status |
|---|---|---|---|---|---|
| E3-1 | Elevation | Reading a document a rule hides, on any route | Hidden documents never leave the database and answer 404 | `unreadable_documents_are_404`, `answers_never_exceed_api_access`, `published_only_reads_on_every_path`, `drafts_never_leak`, `what_the_caller_cant_read_is_never_reached_through`, `content_routes_answer_each_principal_as_the_table_says`, `more_content_routes_answer_each_principal_as_the_table_says`, `global_routes_answer_each_principal_as_the_table_says`, `more_global_routes_answer_each_principal_as_the_table_says`, `ruled_rows_reach_nothing_hidden_signed_out`, `ruled_rows_reach_nothing_hidden_as_viewer_and_author`, `ruled_rows_reach_nothing_hidden_as_editor_and_admin`, `ruled_rows_reach_nothing_hidden_by_read_and_editor_keys`, `ruled_rows_reach_nothing_hidden_by_non_admin_write_keys`, `ruled_rows_reach_nothing_hidden_by_share_and_publish_keys`, `rules_decide_what_each_principal_reads`, `tokens_reach_only_their_document` | Tested |
| E3-2 | Information disclosure | A hidden field's value in a body, header, error, version, diff or populate | Unreadable fields are removed everywhere and kept out of validation errors | `unreadable_fields_are_removed_everywhere`, `select_and_populate_name_nothing_the_caller_cant_read`, `hidden_fields_stay_out_of_validation_errors`, `virtual_fields_dont_read_hidden_fields`, `hidden_fields_hide_their_urls`, `a_viewer_never_sees_the_canary_on_any_data_route`, `a_curator_never_sees_the_canary_on_any_data_route`, `an_author_never_sees_another_authors_canary`, `error_paths_never_carry_the_canary`, `versions_diffs_trash_and_history_never_carry_it`, `every_populate_and_join_depth_hides_it` | Tested |
| E3-3 | Information disclosure | Filtering, sorting, selecting, counting or writing on a hidden field as an oracle | A hidden field filters, sorts, selects and populates like one that isn't there, for sessions, a custom role, API keys and share links alike. No count, page, cursor, join, reference, header or access report changes when only hidden values do (A26 aside), and a blind caller's answers are those of a schema without the field (`a_blind_caller_sees_the_world_without_the_hidden_fields`, with the differences it lists: names and locks that follow the schema, never a value). Beside the one-bit channels accepted below (A18, A25, A26, A28, A29), a write answers the same whatever a field the caller can't read holds: `skipUnchanged` never skips for a caller who can't read every field it writes (`update` in `documents.rs`, and `globals.rs`), nor a publish by one blind to a field (`publish_doc` in `versions.rs`); `onlyFields` names only fields the caller reads (E3-17); a refused delete counts nothing (`delete_error` in `documents.rs`, A25); a link in a field the caller can neither read nor write is kept as it is (E3-18) | `unreadable_fields_cant_be_filtered_or_sorted`, `a_hidden_field_filters_like_one_that_isnt_there`, `filters_through_links_respect_the_linked_read_rule`, `filters_on_a_hidden_field_are_refused_or_ignored`, `sorting_on_a_hidden_field_reveals_no_order`, `counts_dont_change_with_a_hidden_filter`, `selecting_or_populating_a_hidden_field_is_refused_like_a_missing_one`, `a_blind_caller_sees_the_world_without_the_hidden_fields`, `writes_dont_confirm_a_hidden_value`, `field_rules_hold_under_skip`, `skip_unchanged_never_skips_for_a_caller_blind_to_a_field`, `skip_unchanged_never_skips_for_a_caller_blind_to_a_subfield`, `a_hidden_subfield_edit_blocks_even_when_named`; a JSON key ending in NUL on a write, which mustn't tell a hidden field from a missing one: `a_key_holding_nul_never_tells_a_hidden_field_apart` | Tested. A hidden `where`, `sort`, `select` or `populate` is refused while parsing, before any query runs. `updatedAt`, `publishedAt` and the versions list move on any save, a hidden-only one included: `a_hidden_only_change_moves_only_updated_at` (A24). Known one-bit channels: A18, A25, A26, A28, A29; timing: A27 |
| E3-4 | Information disclosure | A duplicate value is refused even when the document holding it is hidden | | `unique_values_are_field_errors`, `a_unique_clash_with_a_document_the_caller_cant_read_says_only_that_it_clashes` | Accepted (A18) |
| E3-5 | Elevation | An Author changes or publishes another author's document | Own-only rules are checked against the stored row in the write's transaction | `authors_edit_only_their_own`, `an_author_can_update_their_own_post_not_anothers`, `authors_publish_only_their_own_documents` | Tested |
| E3-6 | Tampering | Writing a field the caller may not write | Refused by name, the same as a field that doesn't exist | `unwritable_fields_are_refused_by_name`, `writing_a_hidden_field_reads_like_writing_one_that_isnt_there` | Tested |
| E3-7 | Elevation | Anonymous writes on a collection nobody opened | A write rule admits visitors only when it names `{"signedIn": false}` | `anonymous_reads_but_cant_write` | Tested |
| E3-8 | Information disclosure | History, versions and trash show what read rules hide | Each follows the copy the caller may read | `history_hides_unreadable_documents`, `draft_versions_need_read_drafts`, `a_hidden_draft_says_nothing_through_its_history`, `trash_is_guarded` | Tested |
| E3-9 | Denial of service | Expensive reads: depth, joins, big answers | Caps on parameters, conditions, nesting, hops, page size, depth 5 and 32 MiB per answer | `limits_size_and_depth`, `too_many_hops_and_near_through_links_are_refused`, `an_answer_populates_at_most_32_mib` | Tested |
| E3-10 | Elevation | Rich text HTML runs script on your front end | HTML is built from the stored tree; text and attributes escaped; only safe link schemes: `crates/tachyon-core/src/richtext/html.rs` | `html_output_is_inert`, `rich_text_links_respect_read_rules` | Tested |
| E3-11 | Elevation | An uploaded SVG or HTML file runs script on the server's origin | SVG is cleaned; anything but raster images, audio, video and PDF is served with `content-security-policy: sandbox`, which `modifyResponseHeaders` can't override: `crates/tachyon-api/src/files.rs`, `crates/tachyon-media/src/svg.rs` | `active_content_is_sandboxed`, `modify_response_headers_cant_override_security`, `svg_is_sanitised`, `smuggled_urls_are_dropped`, `namespaced_and_cased_scripts_go`, `dtds_entities_cdata_and_pis_go`, `double_extensions_go_by_the_bytes_and_the_last_one` | Tested |
| E3-12 | Elevation | A PDF served inline isn't sandboxed | | | Accepted (A19) |
| E3-13 | Information disclosure | A private or draft-only file reaches someone who can't read it | The file route answers to the document's read rule and field rules | `private_files_stay_private`, `an_authors_draft_is_theirs_alone`, `uploads_never_leak`, `refusals_are_never_cached` | Tested. Every upload and fetch test is mapped to its rows in [`audit/uploads-and-fetch.md`](audit/uploads-and-fetch.md) |
| E3-14 | Information disclosure | Hiding `filename` doesn't hide `sizes`; a guessed filename shows it's taken | | `a_guessed_filename_shows_only_that_it_is_taken` | Accepted (A20) |
| E3-15 | Tampering, denial of service | A crafted upload: a spoofed type, a decompression bomb, a decoder panic, GPS metadata | Type from the bytes; a pixel cap that counts every frame, checked before decoding; panics become a corrupt-file refusal; metadata stripped: `crates/tachyon-media/src/sniff.rs`, `crates/tachyon-media/src/image/mod.rs` | `types_come_from_the_bytes`, `a_bomb_is_refused_before_decoding`, `the_bomb_never_reaches_a_decoder`, `frames_count_toward_the_cap`, `a_panic_while_decoding_is_a_corrupt_file`, `gps_is_stripped`, `no_copy_carries_the_uploads_gps`, `a_pasted_jpeg_keeps_no_gps` | Tested |
| E3-16 | Denial of service | Malformed multipart bodies | Header blocks bounded; a seeded fuzz test | `every_header_block_is_bounded`, `multipart_fuzz` | Tested |
| E3-17 | Information disclosure | A publish with `onlyFields` refused for changes elsewhere tells a publisher how many fields they can't read changed | The refusal names only fields the caller reads; `hidden` is `true` only when nothing readable holds it back, and never a count, so beside a readable change it's the same whether none, one or two hidden fields changed. A group holding a hidden subfield is judged by its subfields, so a change to one the caller reads is named by its path (`seo.title`), not reported as hidden: `outside_paths` in `versions.rs` | `a_refusal_is_the_same_however_many_hidden_fields_changed`, `a_readable_subfield_change_isnt_reported_as_hidden`, `a_hidden_field_edit_blocks_and_isnt_counted`, `writes_dont_confirm_a_hidden_value` | Tested |
| E3-18 | Information disclosure | A whole-copy write (trash restore, publish, batch publish, scheduled publish, version restore) refused for what a link in a hidden field points at: a collection the caller can't read, a draft that isn't live, a target that stopped matching `filterOptions` | A link already held in a field the caller can neither read nor write is kept as it is, unjudged by liveness and `filterOptions`, as an update keeps what it can't see: they can't have put it there. `unseen_fields`, `filtered_links` and `published_links` in `crates/tachyon-api/src/populate.rs`, with `Access::blind_to`; used by `trash::restore`, a publish and a batch publish, the scheduled job (which runs as its scheduler and judges with their rights) and `restore_version`. What's kept is read from the copy the write locks. A link in a field the caller writes but can't read may be theirs, so it's judged in full, the stored one too: a publish refuses one that isn't live, and a `PATCH` guessing it answers the same whether or not it's the one stored (A29). Accepted (A32): a trash restore still refuses a link in a hidden field whose target is in the trash or was purged (422; without the link, 200), since keeping it would leave a live document linking to one that's gone | `a_link_in_a_field_the_caller_cant_see_is_kept_by_whole_copy_writes`, `a_hidden_link_doesnt_hold_the_batch_back`, `a_scheduled_publish_judges_links_with_the_schedulers_rights`, `an_update_keeps_a_link_in_a_subfield_the_caller_cant_see`, `a_hidden_link_changed_before_the_lock_is_kept`, `a_link_added_to_a_write_only_field_is_judged_on_publish`, `a_guess_at_a_write_only_link_gets_one_answer`, `a_hidden_error_beside_a_missing_link_gives_no_code` | Tested, one case open |
| E3-19 | Information disclosure | A delete refused with `linked` shows that something links here, through a field or document the caller can't read | | `rich_text_links_respect_read_rules`, `writes_dont_confirm_a_hidden_value` | Accepted (A25) |
| E3-20 | Information disclosure | A list the caller writes but can't read answers by what it holds | | `block_rows_follow_list_rules`, `a_blind_caller_sees_the_world_without_the_hidden_fields` | Accepted (A26) |
| E3-21 | Information disclosure | `references` does more work the more hidden links point at a document | | `counts_dont_change_with_a_hidden_filter` | Accepted (A27) |
| E3-22 | Information disclosure | A publish refused for a hidden required field left empty shows that it's empty | | `a_hidden_required_field_left_empty_holds_its_entry_back` | Accepted (A28) |
| E3-23 | Information disclosure | A field the caller writes but can't read answers by the link it holds, on a publish, a version restore or a guessing `PATCH` | | `a_link_added_to_a_write_only_field_is_judged_on_publish`, `a_guess_at_a_write_only_link_gets_one_answer` | Accepted (A29) |
| E3-24 | Information disclosure | A join's `where` or a relationship's `filterOptions` reads past the caller's rights | Both are written by the schema's author, like an access rule, so they're evaluated on the target as the server sees it: `crates/tachyon-api/src/joins.rs`, `crates/tachyon-api/src/populate.rs`. Each tells a caller one bit the author chose: whether a document matches | `join_where_can_reach_through_relationships`, `filter_options_bind_writes` | Accepted (A30) |
| E3-25 | Information disclosure | Who is editing a document, and since when, reaches a caller who may only read it | Every lock route, `GET` included, needs the right to change the document or global as an update judges it, before anything about the lock is read: `locking` in `crates/tachyon-api/src/locks.rs`. The collection's list of locks, `list` there, is refused as an update refuses the whole collection and leaves out every document the caller may not update (`Access::updatable_ids`). The holder is named through the users read rules, so a hidden name stays hidden; a lock answer, the 409 `locked` included, names a holder and times and never a value of the document's | `lock_routes_need_update`, `a_curator_never_sees_the_canary_on_any_data_route`, `error_paths_never_carry_the_canary`, `a_filtered_update_rule_refuses_a_lock`, `a_rule_on_users_name_withholds_the_holder`, `users_have_no_lock_route`, `an_author_sees_only_locks_on_what_they_may_update`, `a_filtered_update_rule_limits_the_list`, `viewers_and_anonymous_get_no_locks`, `a_rule_on_users_name_withholds_listed_holders`, `content_routes_answer_each_principal_as_the_table_says`, `more_content_routes_answer_each_principal_as_the_table_says`, `global_routes_answer_each_principal_as_the_table_says`, `more_global_routes_answer_each_principal_as_the_table_says` | Tested |
| E3-26 | Spoofing, tampering | Someone renews, frees or reads as theirs another editor's lock by guessing, replaying or stealing its token | Each take gets its own `tck_` token of 32 random bytes, a prefix no bearer check reads (share links are `tcl_`), so it is never a credential, answered with `Cache-Control: no-store` and stored only as its SHA-256, compared in constant time (`subtle`). A release or renew with a token that isn't the live take's changes nothing; taking over is explicit, records the old token, and only that token hears `lock_taken`: `crates/tachyon-api/src/locks.rs`, `crates/tachyon-db/src/locks.rs` | `a_take_answers_a_token_and_until`, `a_lock_token_is_not_a_bearer_credential`, `the_same_token_renews`, `another_take_is_refused_with_who`, `a_release_with_an_old_token_frees_nothing`, `a_release_needs_the_token`, `get_says_yours_only_with_the_token`, `take_over_records_the_old_token`, `only_the_last_displaced_token_hears_lock_taken`, `two_tenants_never_share_a_lock` | Tested; anyone who may change a document may take its lock over, by design |
| E3-27 | Denial of service | Lock traffic holds up writes, or a held lock row stalls every lock route | Lock routes touch only `doc_locks`, never the document's row; a take or release waits at most 2 s on a lock row, then answers 503 `busy` with `Retry-After`; `GET` never waits; a lock lapses on its own after its duration | `a_lock_take_never_waits_on_a_document_write`, `a_lock_held_past_two_seconds_is_busy`, `a_release_is_busy_but_get_never_waits`, `a_global_lock_route_is_busy_too`, `a_lock_wait_times_out_after_two_seconds`, `a_lapsed_lock_is_absent` | Tested |
| E3-28 | Tampering, information disclosure | A write sent with `Tachyon-If-Not-Locked: true` lands on a document someone else is editing, by racing their take, or its 423 names the holder to a caller who may not change the document | The check runs inside the write's transaction, after the document's row lock, reading the lock row `FOR SHARE`, so a take can't slip between check and write; a refusal rolls the whole write back, a batch's included, and a held entry refuses the batch before any body is judged. Only the live take's own `Tachyon-Lock-Token` gets through. Saves, trashes, publishes, unpublishes, restores, schedules and batch publishes all check; a value other than `true` is a 400. The holder is named only to a caller who may change the document as the lock routes judge it, after the transaction: `holder`, `refuse_if_held`, `named` and `named_entries` in `crates/tachyon-api/src/locks.rs`, `lock_check` in `crates/tachyon-api/src/params.rs` | `with_the_header_a_held_document_refuses`, `the_holders_token_writes`, `a_lapsed_lock_lets_the_write_through`, `the_check_waits_for_the_row_lock`, `a_trash_checks_after_the_row_lock_too`, `every_document_write_respects_the_header`, `global_publish_and_restore_respect_it`, `a_global_patch_checks_too`, `a_refused_restore_records_no_version`, `a_refused_publish_changes_nothing`, `a_refused_schedule_changes_no_job`, `a_header_value_other_than_true_is_a_400`, `a_locked_entry_refuses_the_whole_batch`, `a_held_entry_refuses_before_a_bad_body`, `a_trash_by_who_may_not_update_withholds_the_holder`, `a_publish_by_who_may_not_update_withholds_the_holder`, `a_batch_withholds_a_holder_the_caller_may_not_update`, `a_patch_refused_for_a_lock_keeps_no_file`, `error_paths_never_carry_the_canary` (a 423 holds no value of the document's) | Tested; a lock is advisory by design, so a write without the header, a trash restore and a scheduled publish still land on a held document (`without_the_header_a_write_lands_as_before`, `a_trash_restore_ignores_the_header`, `a_scheduled_publish_lands_on_a_held_document`) |

### `Session`, `SessionOrAdminKey`, `OwnOrUsers`, `Users`, `Schemas`, `UsersOrSchemas`

Accounts, keys, roles, schemas and jobs.

| ID | STRIDE | Threat | Control | Test | Status |
|---|---|---|---|---|---|
| E4-1 | Elevation | A user manager makes themselves, or anyone, stronger than they are | Only an Admin hands out the `admin` role or abilities the giver lacks; the last Admin is protected: `crates/tachyon-api/src/auth/users.rs` | `managing_users_never_hands_out_more_than_you_hold`, `managing_users_cant_cut_down_or_borrow_a_stronger_role`, `only_an_admin_changes_or_deletes_an_admin`, `the_last_admin_is_protected_everywhere` | Tested |
| E4-2 | Elevation | Accounts reached through the generic collection routes | The `users` collection has its own routes | `users_cant_be_reached_through_the_generic_routes`, `users_see_and_edit_only_themselves` | Tested |
| E4-3 | Elevation | The `users` collection isn't governed by collection rules | `/api/users` keeps self-or-Users | | Planned: the "Reviewed" milestone, which closes or accepts each known leak |
| E4-4 | Elevation | Schema changes by a caller without `Schemas` | `Who` is `Schemas` on every write route | `admin_routes_answer_each_principal_as_the_table_says` | Tested |
| E4-5 | Elevation, information disclosure | The jobs API used by a non-Admin, or its rows leak payloads | `Users` gate, and `UsersOrSchemas` on `GET /api/admin/jobs/{id}`, where Schemas alone sees schema jobs only; rows never carry `payload`, `result` beyond the filtered problem, `dedupe_key`, `key_id` or `last_error` | `non_admins_get_403`, `a_key_without_admin_scope_gets_403`, `rows_never_carry_payload_or_last_error`, `an_unreadable_documents_title_is_null` | Tested |
| E4-6 | Information disclosure | Another user's keys and sessions | Each caller sees and ends their own | `keys_and_sessions_of_others_are_out_of_reach` | Tested |
| E4-7 | Repudiation | Who signed in, failed, or changed a role isn't recorded, and nobody can read the audit rows | Only host recovery, job retry and cancel, and the Trash sweep write audit rows today | `a_cancel_writes_its_audit_row`, `each_batch_writes_one_audit_row` | Open: #98 (more actions), #99 (a reader) |
| E4-8 | Elevation | A stolen Admin password is the whole CMS | One factor today | | Open: #95 (two-factor sign-in) |
| E4-9 | Repudiation, elevation | An Admin can't end someone else's sessions and keys, or suspend an account, during an incident | Deleting the user ends their sessions | `a_deleted_users_cookie_writes_count_only_as_anonymous`, `a_deleted_users_old_password_signs_in_nothing` | Open: #638, #640 |

### `SignedIn`: import transfers

A source file uploaded for import, kept with its record under `/api/admin/transfers` until it expires: `crates/tachyon-api/src/transfers.rs`, `crates/tachyon-db/src/transfers.rs`.

| ID | STRIDE | Threat | Control | Test | Status |
|---|---|---|---|---|---|
| E5-1 | Elevation | Someone uploads a file to import into a collection they may not write, or a WordPress export without being an Admin | Before a byte of the body is read: a key's scope for `create` on the collection, then the collection's `create` rule, judged with the caller's profile; with no collection, an unscoped Admin only. `users` can't be named. The one-shot `POST /api/{collection}/import` judges the same before it reads its body, then runs as E5-9 says | `a_viewer_is_refused_before_spooling`, `one_shot_dry_run_true_queues_a_dry_run_only`, `admin_routes_answer_each_principal_as_the_table_says`, `content_routes_answer_each_principal_as_the_table_says` | Tested |
| E5-2 | Denial of service | A huge upload, or a small gzip that inflates without end, fills the disk or holds a worker | The body is refused one byte past `[import] max_file_size` as it streams to the spool; a gzipped file is read through once, refused past the same size uncompressed, before it's stored; the upload has the uploads time limit, and an in-flight slot like any request | `a_gzip_bomb_stops_at_the_decompressed_cap`, `a_body_over_json_limit_is_accepted_under_the_import_limit`, `uploads_get_the_upload_time_limit` | Tested |
| E5-3 | Tampering | An archive unpacks outside where it should (zip slip), or a name picks where the file lands | Archives are refused by their bytes, inside a gzip too, before anything is stored; the server names the key, `_transfers/{tenant}/{id}`, and the file's own name is only kept as text. The check reads the spooled file, so an archive is refused once its whole body has arrived, within E5-2's size and time limits, not at its first bytes | `a_zip_is_refused`, `archives_are_refused_by_their_magic` | Tested |
| E5-4 | Information disclosure | A transfer file is read through a collection's file route or straight from the bucket | Files routes serve only rows of the files table, which a transfer never has; a storage with a `public_url` is refused for transfers (503), and the server warns at startup when `[import] storage` has one. What the check can't see: a bucket made public by its own policy (A1), or a `public_url` added after files were stored there | `the_source_file_is_not_served_by_the_file_route`, `a_public_storage_keeps_no_transfers` | Tested; the bucket's policy is yours (A1) |
| E5-5 | Information disclosure, tampering | Someone reads, downloads or deletes another person's transfer, its rows or its report, or a key reaches one outside its scopes, or a creator keeps reaching one after losing the right that made it | Each `{id}` route answers an Admin, whose key needs `write` on the transfer's collection for an import (`read` for an export, `admin` when it has none or its collection is gone), or the transfer's creator while their role and key still allow what made it: `create` on the collection for an import, `read` for an export. Anyone else gets the 404 of one that isn't there, and the list leaves it out the same way. A deleted creator's transfers stay the Admins': `visible` and `list` in `crates/tachyon-api/src/transfers.rs`. The canary sweep plants values in a transfer's file, name and ledger and finds them only in its creator's answers | `another_editors_transfer_is_404`, `a_key_without_the_collection_scope_cannot_read_a_transfer`, `a_key_needs_admin_once_the_collection_is_gone`, `a_creator_who_lost_the_role_loses_the_transfer`, `an_admin_lists_everyones_with_names`, `a_transfer_shows_its_data_to_its_creator_alone`, `admin_routes_answer_each_principal_as_the_table_says` | Tested |
| E5-6 | Tampering | A report opened in a spreadsheet runs a formula a source cell planted (#238), or carries a whole cell value | Every text cell of `report.csv` goes through `escape_cell`, which prefixes `'` to `=`, `+`, `-`, `@`, tab and carriage return (and to `'` before one of those, so a round trip is exact); a message and a source key are each cut to 200 characters in the report and the rows | `report_csv_escapes_formula_cells`, `escape_cell_rules` | Tested |
| E5-7 | Tampering | A deleted transfer leaves its file behind, or a running one loses its file | The record is deleted only once its files are: its row stays locked while they go, and a storage that fails rolls the delete back (503), record and ledger kept; a running or dry-running transfer is a 409 `running`. An upload records the transfer before storing its file, so a cut-off one leaves a record, never a file nothing names | `delete_removes_record_rows_and_file`, `a_running_transfer_cannot_be_deleted`, `a_storage_failure_rolls_the_delete_back`, `a_file_that_cant_be_stored_leaves_no_transfer` | Tested |
| E5-8 | Information disclosure, denial of service | Uploaded files pile up, each a copy of someone's data, long after anyone needs them | A transfer is recorded expiring in an hour and gets its `[import] keep_days` (7 by default, at most 3650) only once its file is stored, so a cut-off upload goes on the next sweep after that hour; the hourly cleanup sweep deletes up to 100 expired ones a run with their ledgers and files, as `remove` does, and never one running. There's no per-user cap on how many transfers one person keeps, as there's none on media uploads today | `the_sweep_removes_expired_transfers_and_files`, `the_sweep_takes_a_hundred_a_run`, `a_new_transfer_expires_within_the_hour_until_kept`, `import_settings_default_and_parse` | Tested; no per-user cap: Open |
| E5-9 | Elevation | An import writes what its creator couldn't by hand: a field a rule refuses them, a link they can't read, a document someone holds locked, a publish without the right, or more than a key's scopes allow | Every row goes through the write core (`create_in`, `update_in`, `publish_in`) as the transfer's creator and its `key_id`, never the key of whoever starts, runs or resumes a pass; both are read again at the start of each batch (`Principal::for_job`), so a revoked key, a deleted account or a role that may no longer create in the collection fails the transfer before that batch writes, with an `Access` rebuilt each batch and a fresh one per row; document locks are honoured as `Tachyon-If-Not-Locked` asks; a row asking to publish without the right is saved as a draft with a note. Each `{id}` route (dry run, run, cancel, resume, undo) answers only as E5-5 says: `crates/tachyon-api/src/import/batch.rs` | `rows_run_with_the_importers_rights`, `a_revoked_key_ends_the_import_at_the_next_batch`, `a_demoted_importer_ends_the_import_at_the_next_batch`, `publish_rows_need_the_publish_right`, `links_resolve_by_slug_in_one_query_per_target`, `admin_routes_answer_each_principal_as_the_table_says` | Tested |
| E5-10 | Information disclosure | An import's match value probes for documents the importer can't read | Matches are looked up once per batch under the importer's read filter, on the copy the write changes; a document or field they can't read is absent, as a missing one is, so an update says the same for both and an upsert meets the same unique clash as by hand: `matches` in `crates/tachyon-api/src/import/plan.rs` | `an_author_cannot_probe_others_documents_by_match` | Tested |
| E5-11 | Information disclosure | A row message quotes a cell to someone who shouldn't see it, or quotes a field its reader can't read | Messages quote at most 60 characters of a cell and live only in the transfer's ledger, read as E5-5 says and cut to 200 characters there; a cell of a field the importer can't read is never quoted. The canary sweep runs a real dry run whose cell is quoted and finds it only in its creator's answers | `a_transfer_shows_its_data_to_its_creator_alone`, `a_csv_imports_and_reports_bad_rows_by_line` | Tested |
| E5-12 | Tampering | A run that lost its transfer (its lease lapsed, another run took over) keeps writing, or two runs write at once | Each batch's transaction starts with the fence on the transfer's own attempt counter, which every run moves on as it takes the transfer over, and which takes the transfer's row lock; a fence that finds another attempt, or a transfer no longer running, writes nothing and stops the run. A run killed mid-batch leaves nothing of that batch, and the next goes on from the cursor committed with the last one | `a_stale_run_stops_at_its_fence`, `a_fence_with_a_stale_attempt_updates_nothing`, `a_killed_run_goes_on_from_its_cursor`, `resume_finishes_without_doubling` | Tested |
| E5-13 | Tampering | A dry run writes something, or a run does other than its dry run checked | A dry run's batches always roll back and store no file; its ledger is kept apart by pass. A run is refused (409 `changed`) when its options or its collection's schema differ from the dry run's, or when no finished dry run stands, a cancelled one included | `a_dry_run_writes_nothing_and_matches_the_real_run`, `run_with_other_options_than_the_dry_run_is_409_changed`, `a_schema_change_after_the_dry_run_is_409_changed`, `a_cancelled_dry_run_must_be_run_again` | Tested |
| E5-14 | Denial of service | An import holds locks or connections for minutes, overflows Postgres's subtransaction cache and slows every session, or imports pile onto the pool | Batches are at most `batch_rows` rows or 2 s of reading, with `lock_timeout = 5s`; a refused row replays its batch in chunks of at most 50 savepoints; a lock timeout or deadlock replays row by row, then retries. One import runs at a time per server; one waiting is postponed without spending an attempt | `a_replayed_batch_never_overflows_the_subtransaction_cache`, `a_deadlock_replays_row_by_row`, `a_second_import_waits_without_spending_attempts`, `a_postponed_run_waits_without_spending_anything` | Tested |
| E5-15 | Tampering | Undo trashes more than the import created, or what the caller may not delete | Undo trashes only the documents the real ledger records as `created`, each through `write::trash_in` under the caller's own `delete` right, rule and key scope, honouring document locks; a document changed since the import wrote it (its `updated_at`, read under the row's lock, past the ledger row's `written_at`, so a paused import's too; a row whose write time isn't known is refused as well) is refused unless the caller sends `?force=true`; while it runs, undo holds the transfer (`undo_until`), so no run, resume or second undo writes under it; refusals are listed, with a title only where the caller may read it | `undo_trashes_only_what_was_created`, `undo_lists_what_the_caller_may_not_delete`, `undo_keeps_a_document_changed_since_the_import_unless_forced`, `undo_of_a_paused_import_keeps_a_document_changed_since`, `undo_holds_a_document_from_its_check_to_its_trashing`, `an_import_cant_resume_while_its_undo_runs`, `undo_refuses_a_document_whose_write_time_isnt_known` | Tested |
| E5-16 | Denial of service | A transfer left running by a crashed run never ends, or one expires in the middle of its run | A run clears its transfer's expiry while it runs and sets it only once the transfer finishes; the hourly sweep fails a transfer left running whose job is no longer queued or running, keeping it resumable | `a_transfer_left_running_by_a_dead_job_fails_and_may_resume`, `cancel_stops_after_the_current_batch` | Tested |

## Entry points outside the route table

### The startup Switch

`serve` binds its port before it migrates and answers through `Switch` in `crates/tachyon-api/src/startup.rs`: `/healthz` and `/readyz` from the health router, a 503 `starting` with `Retry-After: 5` for anything else, then the full app once it's built.

| ID | STRIDE | Threat | Control | Test | Status |
|---|---|---|---|---|---|
| X1-1 | Information disclosure, elevation | A request reaches a half-built app | Everything but the probes is a 503 until `ready`; the swap is atomic | `before_ready_everything_but_health_is_503_starting`, `requests_racing_the_swap_see_one_or_the_other`, `a_server_answers_while_its_migration_waits` | Tested |
| X1-2 | Spoofing | The 503 and probes during startup skip the security headers | The Switch wraps its own answers in the same request ID and header layers | `healthz_through_the_switch_has_the_apps_headers` | Tested |
| X1-3 | Denial of service | A liveness probe kills a server mid-migration | `/healthz` answers 200 while migrating; `/readyz` 503 | `a_server_answers_while_its_migration_waits`, `a_sigterm_while_migrating_stops_cleanly` | Tested |

### The live-preview preflight

`preview::cors` (`crates/tachyon-api/src/preview.rs`) answers `OPTIONS` on the two live-preview routes itself, so the preflight never reaches the route table's methods. It answers only `site_url`'s origin, grants only `POST`, and never sends `Access-Control-Allow-Credentials`.

| ID | STRIDE | Threat | Control | Test | Status |
|---|---|---|---|---|---|
| X2-1 | Information disclosure | Another origin reads API answers in a visitor's browser | CORS on the live-preview routes only, for `site_url` only, without credentials | `live_preview_answers_the_site_across_origins`, `only_the_preview_routes_send_cors_headers` | Tested |
| X2-2 | Denial of service | A busy server's 503 or a 429 reaches the site without CORS, so the page can't read `Retry-After` | The in-flight cap and the rate limits sit inside the CORS layer, so their refusals carry it: `layers` in `crates/tachyon-api/src/lib.rs` | `a_full_caps_503_answers_the_live_preview_site_across_origins`, `a_429_on_live_preview_answers_the_site_across_origins` | Tested |

### Host-only operations

`tachyon users`, `migrate`, `schema` and dump and restore with your own `pg_dump`. See [B7](#b7-cli-to-postgres-directly). `tachyon health` asks `/readyz` on the configured listen address and exits non-zero when it isn't ready; the image's `HEALTHCHECK` runs it (`crates/tachyon/src/health_cmd.rs`, `release.Containerfile`). It reads no database settings (`tachyon_health_never_reads_the_database_settings`).

### Storage backends

Local disk and S3-compatible buckets, plus Azure and Google Cloud Storage. See [B3](#b3-server-to-storage).

### Outbound calls

The breach check and `pasteURL` fetches. No webhooks exist. Live preview sends nothing to `site_url`. See [B4](#b4-server-to-the-outside).

### The admin's static files

Served from the binary at `/admin/` (`crates/tachyon-api/src/admin.rs`), outside the session layer.

| ID | STRIDE | Threat | Control | Test | Status |
|---|---|---|---|---|---|
| X3-1 | Information disclosure | Path traversal reads files beside the admin build | One decode, then `..`, backslashes and NUL refused, raw and encoded | `safe_path_decodes_once_and_refuses_escapes`, `dot_dot_backslash_and_nul_are_404_raw_and_encoded`, `siblings_arent_served_by_name` | Tested |
| X3-2 | Tampering | A cached or injected script runs in the admin | Every `<script>` gets the response's nonce; the page has only whole script tags | `every_script_tag_gets_the_nonce`, `the_built_index_has_only_whole_script_tags`, `the_nonce_differs_per_response_and_matches_every_script` | Tested |
| X3-3 | Denial of service | A garbage cookie or a write breaks admin loading | Files skip the session; writes are 405 | `a_garbage_session_cookie_still_gets_the_file`, `a_post_to_the_admin_is_405` | Tested |

### The database itself

See [B2](#b2-server-to-postgres). Protecting Postgres's network access, credentials and backups is yours (A1).

### Background jobs

Workers run inside `serve`, claim jobs with a lease, and act as the job's creator. See [B8](#b8-a-job-acting-as-a-user-later).

| ID | STRIDE | Threat | Control | Test | Status |
|---|---|---|---|---|---|
| X4-1 | Denial of service | A panicking or hung job stops the queue | A panic fails the job and the worker goes on; a lost lease is recorded and the job runs again | `a_panicking_handler_is_retried_and_the_worker_goes_on`, `a_lost_lease_is_recorded_as_lease_lost`, `a_locked_last_attempt_never_stalls_the_queue` | Tested |
| X4-2 | Tampering | The Trash sweep deletes a document something still links to | The system purge keeps linked documents and writes one audit row per batch | `a_linked_document_is_kept`, `each_batch_writes_one_audit_row` | Tested |

### The server log

Everything the server logs goes to stderr; where it's kept after that is your platform's choice. Anyone who can read it learns what's in it, so it's a store like the others.

| ID | STRIDE | Threat | Control | Test | Status |
|---|---|---|---|---|---|
| X5-1 | Information disclosure | A secret, a token or a search lands in the log | The request line has the method, the path, the status, the time and the request ID, never the query string, a header or the client address (`crates/tachyon-api/src/request_id.rs`). Startup lines drop credentials from the database location and the public URL. The setup token is logged once, at a fresh server's first start, and dies at setup | `database_location_leaves_out_the_user_and_password`, `setup_warning_links_the_token`, `debug_shows_no_secret` | Tested for startup lines; the request line's fields have no test of their own: Open, #699; protecting the log is yours (A1) |

## Release pipeline and dependencies

These are checked by CI jobs and the repository's rules on GitHub, not by tests in the code, so their status is CI-enforced with the job or rule named.

| ID | STRIDE | Threat | Control | Status |
|---|---|---|---|---|
| R-1 | Tampering | A release binary, image or npm package is swapped | `checksums.txt` and the image are signed with cosign (keyless); build provenance is attested: the `publish` job in `.github/workflows/release.yml`, rehearsed by its `dry-run` job. The npm packages are published by `.github/workflows/packages-publish.yml` through npm trusted publishing, with `--provenance` and `--ignore-scripts` | CI-enforced |
| R-2 | Tampering | A malicious or vulnerable Rust dependency | `cargo deny check` in the release `version` job, the `advisories` jobs in `ci.yml` and `advisories.yml`, CodeQL, OpenSSF Scorecard, Dependabot; binaries built with `cargo auditable`; `unsafe_code = "forbid"` across the workspace (`Cargo.toml`) | CI-enforced |
| R-3 | Elevation | A change to the release workflow or auth code merges without a second reader | The `Protect main` ruleset needs a code owner's approval on every pull request, from someone other than whoever pushed last, and a new push dismisses it. `.github/CODEOWNERS` names both maintainers on everything, and again on `auth/`, access rules, limits, recovery, SafeFetch, `security/` and the release workflows | CI-enforced |
| R-4 | Tampering | A malicious or vulnerable npm package in the admin, which is compiled into the binary | CI and the release install exact versions from `admin/package-lock.json` with `npm ci`; Dependabot security alerts read that lockfile; CodeQL analyses the admin's own code. No job fails a release on an npm advisory, and Dependabot version updates watch `packages/` only | CI-enforced for the lockfile; no advisory gate for the admin's npm tree: Open, #698 |

## Accepted risks

IDs aren't reused. A10 left this list for [Planned work](#planned-work); A14 closed when `set-password` began revoking keys (B7-4); A21 became the CI-enforced status.

| ID | Risk | Why we accept it |
|---|---|---|
| A1 | TLS, the proxy, Postgres's network and credentials, bucket policies and backups are yours | A single binary can't own your network. The [security model](https://docs.tachyoncms.com/security-model) and production checklist list each one |
| A2 | IPv6 /48 rotation gives an attacker 65,536 rate-limit keys | Bounded by the in-flight cap and the deny cache's 10,000 entries; floods belong at the proxy. Eight addresses can fill the 64-slot credential reserve, refusing first uses on this server while it lasts and nobody already verified |
| A3 | The in-flight cap is per process | It protects that process's memory and pool, which is what a cap is for. Rate limits are shared |
| A4 | `anonymous_writes` fails open when Postgres can't count | A database hiccup mustn't take every public form down; the cap and the per-process single flight still bound it |
| A5 | sqlx's default `sslmode` is `prefer` | Many installs run Postgres on the same host or a private network. Set `sslmode=verify-full` when they don't |
| A6 | The 35 s statement timeout has no test of its own | It's a backstop behind the tested 30 s request limit |
| A7 | Rate counts are unlogged | Forgetting counts after a crash only resets limits; the lockout lives in a logged table |
| A8 | A signed download link works until it expires, even if access ends sooner | Links are issued only after the read check, never stored, and last at most 7 days; set `expires_in` shorter for sensitive collections |
| A9 | Client uploads to Azure aren't size-bound until claimed | Azure's SAS can't carry a size, so the claim refuses an oversize object. S3's signed PUT carries the exact length since #704. Set a size limit on the container; the docs say how |
| A11 | The breach check fails open | A breach service outage mustn't stop people setting passwords; it's logged |
| A12 | The admin CSP allows inline style attributes | No script, and `img-src` limits where `url()` can load from |
| A13 | `content push` from CI publishes as its key's account | That's what the key is for. Protect the branch as you'd protect the CMS |
| A15 | Anyone who can read the server's first-start log can create the first Admin until setup is done | The token is single-use and dies at setup. Set up straight away, or run `tachyon setup-token` to retire the logged link |
| A16 | Constant-time comparison has no timing test | Timing tests are flaky on shared runners; the comparison is the `subtle` crate's `ct_eq` |
| A17 | Anyone holding a share link reads that draft until it ends, and the link carries its token in the URL | That's what a share link is: a URL you send. It ends at 7 days, on revoke, or when the minter loses the right to publish. Send it the way you'd send the draft |
| A18 | Unique fields show that a hidden document holds a value | The known leak in the security model; refusing the write is what keeps the value unique. The oracle audit lists the decision |
| A19 | PDFs are served inline without a sandbox | Browsers' PDF viewers don't run a document's script in the page's origin, and a sandbox would break viewing |
| A20 | Hiding `filename` doesn't hide `sizes`; a guessed filename shows it's taken | Documented in the security model with what to do instead |
| A22 | A `trusted_proxies` range wide enough to include clients lets them claim any address | Only you know which addresses are your proxy's. SECURITY.md says to list the proxy and nothing else |
| A23 | Request smuggling rests on hyper's parser, with no test of our own | The server forwards nothing, speaks HTTP/1.1 only, and hyper follows RFC 9112 on `Content-Length` and `Transfer-Encoding` |
| A24 | `updatedAt`, `publishedAt` and the versions list move when only hidden fields change, and a group written at all shows as `{}` | They move on every save and publish, even one that changes nothing, and each version names who saved it, so they say who saved and when, and that a group was written (a hidden value, a hidden `null` and an empty `{}` all show as `{}`), never what. Hiding that would need a timestamp per field rule. The oracle audit lists the decision |
| A25 | A delete refused with `linked` shows that some document links here, even through a field or a document the caller can't read | Refusing is what keeps the link whole; it's the unique clash's twin (A18). Only an unscoped Admin is told how many, and a caller learns no more than the one bit: one hidden link and two answer alike (`writes_dont_confirm_a_hidden_value`). The document goes to the trash and back, so it can be asked again |
| A26 | A list or block field the caller writes but can't read answers by what it holds | In a schema that makes such a list on purpose (`read` narrower than `update`, a block type holding a field only others may change), `GET …/{id}/access` says `update: false` for the list when it holds a row of that type and `true` when it doesn't, and `PATCH` with the list is a 403 or a 200 to match. The collection's report locks such a list or block type for everyone it applies to (`update: false`, `lockedBlocks`), whatever any document holds. One bit, in an unusual schema; refusing is what keeps rows the caller can't change from being dropped |
| A27 | `GET …/{id}/references` reads more rows the more links in hidden fields point at the document | The answer is the same (`counts_dont_change_with_a_hidden_filter`); the work grows by at most one batch of 500 rows per hidden field prefix, so measuring it over a network needs hundreds of hidden links, and it shows roughly how many there are, which A25 already gives one bit of. Working out the hidden prefixes before the first query removes it; that's in the backlog |
| A28 | A publish, a batch publish or `PUT …/schedule` refused because a required field the caller can't read is empty in the draft shows that it's empty | The answer is a 422 with the generic notice that a field they can't see needs fixing, never which field or why; filled, the publish goes ahead. One bit per field the schema makes both required and hidden. Refusing is what keeps an invalid copy from going live; a trash restore after a schema change refuses the same way (`a_hidden_required_field_left_empty_holds_its_entry_back`) |
| A29 | A field the caller writes but can't read answers by the link it holds | Only in a schema that sets `update` wider than `read` on a relationship or upload field. A link there may be the caller's own, so every write judges it in full, the stored one included: publishing a draft whose write-only link isn't live or no longer matches `filterOptions` is a 422, and a version restore over it is a 422 when the version's link no longer passes and a 200 when it does or is absent. A `PATCH` naming a document the caller can't read is a 200 when the field already holds that link and a 422 when it doesn't, as a link they can't read is only ever kept, never added; it needs the ID of a document hidden from them, and each guess is one request. A26's class of field, one bit per write; judging is what stops a link they add from going live unchecked |
| A30 | A join's `where` and a relationship's `filterOptions` read past the caller's rights | The schema's author writes them, as they write the access rules; each answers one bit they chose, whether a document matches. Don't put a condition there on a field you'd hide from the people who can see the join or write the link |
| A31 | A share link, preview token or API key counts as signed in for the in-flight cap, so one holder can take all 512 slots | The anonymous cap keeps visitors from crowding out people who've signed in; a link or key is something you handed out, and revoking it ends it at the next request. Cap connections per client at the proxy |
| A32 | A trash restore refused because a link in a field the caller can't read points at a document that is in the trash or was purged shows that the link is set | Each stored link must point at a live document, and every later save re-checks them all. Keeping the link would leave the restored document stuck, refusing every save with the same answer, and dropping it would lose data. Learning the bit takes a document the caller can delete and restore, plus a link target that's gone, and it says only that this one link is set to a missing document. One bit per document and target pair. |
| A33 | A signed-in owner's own password checks (sign-in, password change, and an email change, which asks for `currentPassword`) are refused from an address locked out for failing on too many accounts, and while the account is locked for everyone from an address they have no live session from | Every password check counts against the lockout as a sign-in does, so a stolen session can't be used to guess the password. The lockout is keyed by account and address, by account from every address, and by address on any account, never by session, so it can't tell the owner from someone holding their session. Their session keeps working on every other route (`another_addresss_failures_never_refuse_a_signed_in_editor`), and an address they're signed in from passes the account-wide lock (`the_owner_signs_in_through_an_account_wide_lock_from_a_signed_in_client`) |

## Planned work

Each of these adds the tests its rows above are missing. All but the last two land in the Safe-to-expose milestone.

| Name | What it adds |
|---|---|
| Admin rendering | Markup-like values in every field type render as text in list, edit, history, diff and trash views |
| Accounts and email (later milestone) | Audit log reader and more actions (#98, #99), two-factor sign-in (#95), incident tools (#638, #640), an instance key for secrets at rest (#94) |
| Reviewed (later milestone) | Close or accept each known leak, `users` rules included, then the outside review |

## Keeping this current

Change this file in the same pull request as any change to a boundary, a gate, a limit or a test it names. A new route needs no edit here unless it brings a new kind of threat: `routes.md` and its test cover it. If you find a threat that isn't listed, report it privately as [SECURITY.md](../SECURITY.md) describes.
