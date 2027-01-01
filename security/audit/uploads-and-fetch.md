# Uploads and fetch: what proves each threat

This maps every test in the upload and fetch suites to the rows of the
[threat model](../threat-model.md) it proves, then turns it round: every row about
uploads, file serving, `pasteURL` fetches, image processing, storage, content types,
filenames, size limits and client uploads, with the tests that prove it. Where a row had
no test, this audit added one; where closing it would need a change to the product, it's
listed under [Findings](#findings).

Reviewed against commit `452ccab4`. Every test named in a `Test` column below is checked
by `every_cited_test_exists` (`crates/tachyon-api/tests/inventory.rs`), which reads this
file as it reads the threat model, so a renamed or deleted test fails CI.

## Contents

- [The suites, test by test](#the-suites-test-by-test)
- [The rows, and what proves them](#the-rows-and-what-proves-them)
- [Attacks tried](#attacks-tried)
- [Tests this audit added](#tests-this-audit-added)
- [Findings](#findings)

## The suites, test by test

A dash in `Rows` means the test proves behaviour, not a threat.

### `crates/tachyon-api/tests/uploads_leaks.rs`

| Test | What it proves | Rows |
|---|---|---|
| `generated_fixtures_say_what_they_claim` | The generated bombs claim at least 100 million pixels in under 5 KB, and the polyglots are real PNGs with an HTML or ZIP tail, so the corpus tests what it says | E3-15 |
| `fixture_corpus` | Every committed and generated hostile file (GPS and turned JPEGs, CMYK, animations, a truncated PNG, scripted and external-`use` SVGs, PNG+HTML and PNG+ZIP polyglots, header and frame bombs in five formats), uploaded with and without `withMetadata`: refused with its message and nothing left, or stored with the sniffed type, EXIF only when kept, the polyglot tail cut, SVG script gone, and served as stored with `nosniff` and a sandbox on SVG | E3-11, E3-15 |
| `uploads_never_leak` | Signed out, as a Viewer, a Viewer's read key and another Author, nothing reveals a draft-only file, another user's download or an Editors' folder: the file route by every name, signed or not, with `?draft=true`, `HEAD`, a `Range`, `If-None-Match` and `If-Modified-Since`; lists, reads at every depth and format, link filters, references, versions, diffs, trash, folders, upload instructions, claims and a pasted URL's refusal. Each probe answers as the same probe about something that doesn't exist | E3-13, E3-1, E3-2, E3-8, B3-5 |
| `removing_uploads_stays_in_its_tenant` | Turning `upload` off releases only that tenant's files; another tenant's collection of the same name keeps its files | - (integrity, no row) |
| `a_guessed_filename_shows_only_that_it_is_taken` | A guessed name tells an Author only that some document holds it, never which one or what's in it | E3-14 (A20) |

### `crates/tachyon-api/tests/drafts_leaks.rs`

| Test | What it proves | Rows |
|---|---|---|
| `drafts_never_leak` | Signed out, as a Viewer, a read key and another Author, no read, filter, populate, version, diff, history or trash answer carries a draft's value, slug or title; filters on draft-only values answer as filters on values nothing holds | E3-1, E3-8, E3-3 |

### `crates/tachyon-api/tests/hardening.rs`

This suite isn't about uploads; one test covers the headers every answer, files included,
is sent with. The rest are mapped for completeness.

| Test | What it proves | Rows |
|---|---|---|
| `hardening_headers_cover_success_and_not_found` | `nosniff`, `X-Frame-Options: DENY` and `Referrer-Policy: no-referrer` on a success and on a 404 | B5-6, B5-8 |
| `users_cant_be_reached_through_the_generic_routes` | `/api/users` has its own routes; the generic content routes don't reach accounts | E4-2 |
| `read_only_keys_stay_read_only` | A read-scoped key can't write | E2-3 |
| `an_admin_setting_their_own_password_stays_signed_in` | A password change keeps the session that made it | E2-4 |
| `changing_email_doesnt_reveal_who_else_has_an_account` | A taken email is refused in words that don't say it's taken | E1-2 |
| `the_bearer_scheme_is_case_insensitive` | `bearer` and `Bearer` both authenticate | E2-1 |
| `every_unsafe_cookie_write_needs_our_origin` | Each cookie-signed unsafe route refuses a foreign `Origin` | B5-1 |
| `two_admins_demoting_each_other_at_once_leave_one` | Two Admins demoting each other at once leave one Admin | E4-1 |
| `a_demoted_owner_narrows_their_keys` | Keys narrow when their owner loses a role | E2-3 |
| `keys_and_sessions_of_others_are_out_of_reach` | A user sees and ends only their own keys and sessions | E4-6 |
| `idle_sessions_end_and_disappear_from_the_list` | An idle session ends and leaves the list | E2-4 |
| `users_record_who_created_them` | A user created by an Admin records who did it | E4-7 |
| `the_users_name_field_stays` | The `users` collection keeps its `name` field | - |

### `crates/tachyon-api/tests/uploads.rs`

| Test | What it proves | Rows |
|---|---|---|
| `upload_creates_a_document` | A multipart upload makes a document and its stored file, and a taken name is numbered | - |
| `sniffing_ignores_the_name_and_type` | HTML named `a.png` and sent as `image/png` is sniffed as `text/html` and refused by an `image/*` collection; nothing is stored or spooled | E3-15 |
| `restricted_types_are_refused` | ELF, PE, Mach-O and shell scripts are refused by their bytes, and a text file by a script extension, unless the collection allows restricted types | E3-11, E3-15 |
| `over_the_limit_is_413` | One byte over the collection's limit is a 413, with nothing spooled or stored | B1-4 |
| `a_streamed_upload_without_a_length_stops_at_the_limit` | A chunked body with no length is held to the limit as it arrives, and the rest isn't read | B1-4, B1-14 |
| `an_aborted_upload_leaves_no_spool_file` | A body cut off mid-file leaves nothing in the spool | B3-4 |
| `a_crash_s_spools_are_swept_at_startup` | Spool files older than any request could be are deleted at startup | B3-4 |
| `stray_parts_are_refused` | Unknown parts, nameless parts, and two JSON parts are refused | E3-16 |
| `the_old_part_name_still_works` | The old JSON part name has the same cap as `_data` | E3-16 |
| `files_required_on_create` | A create needs a file | - |
| `a_failed_insert_leaves_nothing_stored` | A failed database write deletes the stored object | - |
| `pending_uploads_expire` | A reserve left by a dead upload is cleaned up | - |
| `replace_keeps_the_old_file_for_versions` | A replaced file stays for the versions that hold it | - |
| `server_set_fields_are_refused` | The fields the server sets (`filesize`, `sizes`, the hashes and the rest) can't be sent by a caller | E3-6, E3-15 |
| `uploads_obey_access` | Create and replace answer the collection's rules before the body is read | E3-5, E3-7 |
| `restoring_a_version_brings_its_file_back` | A version restore brings back its file | - |
| `a_restore_racing_the_hash_walk_keeps_the_files_hashes` | A restore racing the hash walk keeps the walk's hashes | - |
| `a_scheduled_publish_carries_the_drafts_file` | A scheduled publish carries the draft's file | - |
| `endless_part_headers_are_refused` | A part whose headers never end is refused | E3-16 |
| `a_file_may_be_bigger_than_a_json_body` | The 10 MB JSON limit doesn't cap files | B1-4 |
| `the_server_limit_applies_without_a_collection_one` | With no collection limit, the server's limit holds | B1-4 |
| `a_failed_store_gives_the_file_up` | A storage failure releases the file's reserve | - |
| `decompression_bomb_is_refused_before_decoding` | A PNG claiming more pixels than the cap is refused before decoding | E3-15 |
| `frames_count_toward_the_cap` | Animation frames count toward the pixel cap | E3-15 |
| `gps_is_stripped` | GPS EXIF is gone from a stored JPEG unless `withMetadata` keeps it | E3-15 |
| `orientation_survives_stripping` | Stripping turns the picture upright first | - |
| `cmyk_jpeg_decodes` | A CMYK JPEG decodes | - |
| `transforms_apply_to_the_original` | Resize and format options apply to the original | - |
| `sharp_only_options_are_422` | Options the server doesn't support are refused | - |
| `svg_is_sanitised` | Script, handlers and outside references are removed from an uploaded SVG | E3-11 |
| `decodes_queue_for_a_permit` | Decodes wait for a permit, so parallel uploads can't decode without bound | E3-15 |
| `a_cancelled_upload_keeps_its_permit_until_the_work_ends` | A cancelled upload holds its permit until the decode ends | E3-15 |
| `a_file_that_panics_a_decoder_is_a_422` | A decoder panic is a 422, not a crash | E3-15 |
| `paste_url_fetches_and_stores` | A pasted URL is fetched and stored like an upload | - |
| `paste_url_refuses_private_targets` | Loopback, `[::1]`, the metadata address, `localhost` and other schemes are refused; skipping the guard for one server doesn't let it redirect elsewhere | B4-1, B4-4 |
| `a_pasted_jpeg_keeps_no_gps` | A pasted JPEG is stripped of GPS as an uploaded one is | E3-15 |
| `a_doomed_paste_never_fetches` | A paste whose create would be refused anyway (a missing or wrong field, one the caller can't write, `pasteURL` off) never fetches, so a refused request can't be used to make the server call out | B4-1 |
| `paste_url_allow_list_and_cap` | `pasteURL.allowList` refuses other hosts, a listed host can't redirect off the list, and the size cap holds | B4-1, B4-2 |
| `an_untouched_png_has_equal_hashes` | An unchanged file's two hashes match | - |
| `a_jpeg_with_exif_stores_a_different_hash` | A stripped JPEG's stored hash is of what's served | - |
| `a_replaced_file_brings_both_hashes` | A replacement carries both hashes | - |
| `a_pasted_url_is_hashed` | A pasted file is hashed | - |
| `a_resized_original_is_hashed_as_stored` | A resized original is hashed as stored | - |
| `an_exif_rotated_image_is_hashed_as_stored` | A turned original is hashed as stored | - |
| `upload_limits_list_storages_and_limits` | `/api/admin/uploads` lists storages and limits | - |
| `upload_limits_are_for_schema_holders_only` | Only a Schemas holder reads it | E4-4 |
| `upload_limits_hold_no_storage_internals` | It holds no endpoint, bucket, key or path | B3-2 |
| `upload_limits_name_a_remote_storage_without_leaking_it` | A remote storage is named, not described | B3-2 |

### `crates/tachyon-media`: the fetch guard

`tests/fetch.rs` runs real servers on loopback; `src/fetch.rs` holds the unit tests.

| Test | What it proves | Rows |
|---|---|---|
| `fetches_through_redirects_as_sent` | A relative redirect is followed, the file is named by the URL first sent, and a body sent as gzip is kept as it came, never decompressed, so a gzip bomb stays its own size | B4-2 |
| `redirects_are_bounded_and_checked` | At most 5 redirects; one to `ftp:`, `file:`, a URL with credentials or an over-long `Location` is refused | B4-1 |
| `names_resolving_privately_are_refused` | A name that resolves to any private address is refused | B4-1 |
| `connects_to_the_resolved_address` | The connection goes to the address that was checked, so a second lookup can't rebind it | B4-1 |
| `each_hop_is_guarded_on_its_own` | Every redirect hop is checked again | B4-1 |
| `the_cap_holds_with_and_without_a_length` | The size cap holds whether or not the remote sends a length | B4-2 |
| `a_slow_body_times_out` | One timeout covers the whole fetch | B4-2 |
| `upstream_errors_say_nothing_the_server_sent` | An error never carries the resolved address or the remote body | B4-3 |
| `proxy_variables_are_ignored` | `HTTP_PROXY` and the rest are ignored (run in a child process by `proxy_child`) | B4-1 |
| `patterns_match_as_documented` | `allowList` patterns match as the docs say | B4-1 |
| `a_long_path_matches_quickly` | A 100,000-character path or 50,000 segments against `*` and `**` patterns match in under a second of CPU | B4-2 |
| `glob_agrees_with_the_recursive_matcher` | The fast matcher agrees with a simple one | B4-1 |
| `hostnames_are_normalised_on_both_sides` | Case, trailing dots, IDN and punycode, IPv6 spellings and `127.1` are read alike in a pattern and a URL, so no spelling slips past `allowList` | B4-1 |
| `filenames_come_from_the_last_segment` | A pasted file's name is the URL's last segment, cleaned | B3-1 |
| `hops_are_checked_before_they_are_sent` | No request leaves before its hop is checked | B4-1 |

## The rows, and what proves them

Every threat-model row about uploads, file serving, `pasteURL`, image processing, storage,
content types, filenames, size limits and client uploads.

| Row | Threat | Test | Status |
|---|---|---|---|
| B1-4 | A huge body exhausts memory | `over_the_limit_is_413`, `a_streamed_upload_without_a_length_stops_at_the_limit`, `the_server_limit_applies_without_a_collection_one`, `a_file_may_be_bigger_than_a_json_body` | Tested |
| B1-14 | Request smuggling | `a_streamed_upload_without_a_length_stops_at_the_limit` (a chunked body is capped like any other) | Accepted (A23); the parser is hyper's |
| B3-1 | A filename or key escapes the storage root | `local_store_stays_under_root`, `keys_are_plain_segments`, `awkward_names_round_trip`, `filenames_are_made_safe`, `a_name_with_a_path_stays_a_name`, `an_instructed_name_with_a_path_stays_a_name`, `filenames_come_from_the_last_segment`, `a_bad_prefix_stops_startup` | Tested |
| B3-2 | Storage credentials leak | `credentials_only_from_env`, `debug_shows_no_secret`, `an_azure_identity_takes_only_identity_variables`, `upload_limits_hold_no_storage_internals`, `upload_limits_name_a_remote_storage_without_leaking_it` | Tested |
| B3-3 | Credentials in environment variables | `the_database_url_comes_from_a_file`, `a_storage_credential_comes_from_a_file`, `a_storage_credential_file_stays_out_of_the_settings`, `both_set_is_an_error_naming_both`, `an_unreadable_file_names_the_path_not_the_contents` | Tested |
| B3-4 | Uploads read mid-flight from the spool | `the_spool_is_private_to_the_server`, `the_spool_check_follows_no_links`, `an_aborted_upload_leaves_no_spool_file`, `a_crash_s_spools_are_swept_at_startup` | Tested |
| B3-5 | A public bucket exposes a private collection | `signed_downloads_redirect_after_access`, `signed_storages_keep_the_route_s_rules`, `uploads_never_leak` | Tested for the server; the bucket policy is yours (A1) |
| B3-6 | A signed link outlives access | `signed_links_last_seven_days_at_most`, `identity_links_last_two_hours_at_most_on_azure`, `signed_downloads_redirect_after_access` | Accepted (A8) |
| B3-7 | A client upload overwrites a checked file or is claimed by someone else | `client_upload_cant_be_claimed_by_another_user`, `a_claim_is_taken_once`, `a_client_cant_overwrite_the_checked_file`, `claims_are_matched_in_their_scope`, `client_upload_is_verified_after_put`, `the_stored_file_carries_its_sniffed_type`, `rights_come_before_the_body`, `a_claimed_upload_isnt_swept_from_under_its_claim` | Tested |
| B3-8 | A client upload to S3 or Azure is any size until claimed | `sigv4_matches_the_aws_sdk`, `s3_without_its_credentials_signs_no_put`, `outstanding_instructions_are_capped`, `the_cap_holds_under_concurrency`, `giving_up_doesnt_escape_the_cap`, `stray_staging_objects_are_swept` | Tested on S3 (#704, the PUT is signed over the exact length); accepted on Azure (A9) |
| B3-9 | Signed links point outside the CSP | `s3_presigned_links_come_from_a_listed_origin`, `azure_presigned_links_come_from_a_listed_origin`, `gcs_presigned_links_come_from_a_listed_origin`, `media_origins_are_exactly_the_storages` | Tested |
| B4-1 | `pasteURL` reaches a private network (SSRF) | `names_resolving_privately_are_refused`, `connects_to_the_resolved_address`, `each_hop_is_guarded_on_its_own`, `redirects_are_bounded_and_checked`, `hops_are_checked_before_they_are_sent`, `public_addr_table`, `proxy_variables_are_ignored`, `paste_url_refuses_private_targets`, `paste_url_allow_list_and_cap`, `hostnames_are_normalised_on_both_sides` | Tested |
| B4-2 | A slow or huge remote file | `a_slow_body_times_out`, `the_cap_holds_with_and_without_a_length`, `a_pasted_url_gets_the_upload_time_limit`, `paste_url_allow_list_and_cap` | Tested |
| B4-3 | A fetch error reflects an internal answer | `upstream_errors_say_nothing_the_server_sent` | Tested |
| B4-4 | `skipSafeFetch` turns the guard off for any Schemas holder | `allow_skip_safe_fetch_is_off_by_default`, `skip_safe_fetch_is_ignored_without_the_host_setting`, `a_schema_write_setting_skip_safe_fetch_is_refused_without_it`, `skip_safe_fetch_works_with_the_host_setting`, `paste_url_refuses_private_targets` | Tested |
| B5-6 | Clickjacking, and files that may be framed | `files_may_be_framed_and_the_rest_may_not`, `hardening_headers_cover_success_and_not_found` | Tested |
| B5-8 | A token leaks through `Referer` | `hardening_headers_cover_success_and_not_found` | Tested |
| E1-10 | An open redirect through a signed download | `signed_downloads_redirect_after_access` | Tested |
| E3-2 | A hidden filename or URL in an answer | `hidden_fields_hide_their_urls`, `uploads_never_leak` | Tested |
| E3-11 | An uploaded SVG or HTML file runs script on the server's origin | `active_content_is_sandboxed`, `active_types_are_sandboxed`, `modify_response_headers_cant_override_security`, `author_headers_never_replace_the_servers`, `svg_is_sanitised`, `smuggled_urls_are_dropped`, `namespaced_and_cased_scripts_go`, `dtds_entities_cdata_and_pis_go`, `fixture_corpus`, `double_extensions_go_by_the_bytes_and_the_last_one`, `signed_storages_keep_the_route_s_rules` | Tested |
| E3-12 | A PDF served inline isn't sandboxed | | Accepted (A19) |
| E3-13 | A private or draft-only file reaches someone who can't read it | `private_files_stay_private`, `an_authors_draft_is_theirs_alone`, `own_only_draft_readers_get_only_their_own_drafts`, `drafts_fall_back_only_where_drafts_are_readable`, `uploads_never_leak`, `refusals_are_never_cached` | Tested |
| E3-14 | Hiding `filename` doesn't hide `sizes`; a guessed name shows it's taken | `a_guessed_filename_shows_only_that_it_is_taken` | Accepted (A20) |
| E3-15 | A spoofed type, a decompression bomb, a decoder panic, GPS metadata | `types_come_from_the_bytes`, `sniffing_ignores_the_name_and_type`, `a_bomb_is_refused_before_decoding`, `the_bomb_never_reaches_a_decoder`, `decompression_bomb_is_refused_before_decoding`, `frames_count_toward_the_cap`, `a_panic_while_decoding_is_a_corrupt_file`, `a_file_that_panics_a_decoder_is_a_422`, `gps_is_stripped`, `no_copy_carries_the_uploads_gps`, `a_pasted_jpeg_keeps_no_gps`, `a_claimed_jpeg_with_exif_is_hashed_as_stored`, `fixture_corpus`, `decodes_queue_for_a_permit` | Tested |
| E3-16 | Malformed multipart bodies | `every_header_block_is_bounded`, `multipart_fuzz`, `endless_part_headers_are_refused`, `stray_parts_are_refused` | Tested |
| X3-1 | Path traversal beside the admin build | `safe_path_decodes_once_and_refuses_escapes`, `dot_dot_backslash_and_nul_are_404_raw_and_encoded`, `siblings_arent_served_by_name` | Tested |

## Attacks tried

| Attack | What happens | Test |
|---|---|---|
| An SVG with `<script>`, handlers or an outside `<use>`, served inline | The script, handlers and outside references are removed on upload, and the file is served with `content-security-policy: sandbox`, from the server even when the storage signs downloads | `svg_is_sanitised`, `fixture_corpus`, `active_content_is_sandboxed`, `signed_storages_keep_the_route_s_rules` |
| An HTML upload served with a type a browser would sniff | HTML is restricted by default. Allowed, it's served as `text/html` with `nosniff` and a sandbox; so is anything that isn't a raster image, audio, video or PDF | `active_content_is_sandboxed`, `active_types_are_sandboxed`, `restricted_types_are_refused` |
| `Content-Disposition` on an inline file | Always `inline` with a cleaned ASCII `filename` and an encoded `filename*`, so a name can't break the header; `modifyResponseHeaders` can't replace it | `serves_the_original_and_sizes`, `awkward_names_round_trip`, `modify_response_headers_cant_override_security` |
| No `X-Content-Type-Options` | `nosniff` on every file answer and every other answer, 404s included | `fixture_corpus`, `files_may_be_framed_and_the_rest_may_not`, `hardening_headers_cover_success_and_not_found` |
| A path in a filename, multipart or client upload | Cut to its last part; the key is the server's, under the collection; nothing lands beside the stores; a path sent to the file route finds nothing | `a_name_with_a_path_stays_a_name`, `an_instructed_name_with_a_path_stays_a_name`, `filenames_are_made_safe`, `local_store_stays_under_root` |
| A path in a folder | Folders are documents, not directories: nothing a folder holds reaches a storage key | `keys_are_plain_segments` |
| A double extension | The type comes from the bytes and the restricted list reads the last extension: `shell.php.png` is a PNG, an SVG named `logo.png` is sandboxed SVG, `photo.png.php` is refused | `double_extensions_go_by_the_bytes_and_the_last_one` |
| A polyglot (PNG+HTML, PNG+ZIP) | Served as `image/png` with `nosniff`, and whatever follows the PNG's end is cut off when it's stored | `fixture_corpus`, `active_content_is_sandboxed` |
| A decompression bomb | The pixel count, every frame counted, is read from the headers and refused before a decoder runs | `fixture_corpus`, `decompression_bomb_is_refused_before_decoding`, `the_bomb_never_reaches_a_decoder`, `frames_count_toward_the_cap` |
| EXIF and GPS leaking | Stripped from the stored original, every size and format made from it, a pasted file and a claimed client upload, unless the collection sets `withMetadata` | `gps_is_stripped`, `no_copy_carries_the_uploads_gps`, `a_pasted_jpeg_keeps_no_gps`, `a_claimed_jpeg_with_exif_is_hashed_as_stored`, `fixture_corpus` |
| A paste that redirects to a private address | Each hop is checked before it's sent, at most 5, and the connection goes to the checked address | `redirects_are_bounded_and_checked`, `each_hop_is_guarded_on_its_own`, `connects_to_the_resolved_address`, `paste_url_refuses_private_targets` |
| An upload's size hidden by chunked encoding | The limit counts bytes as they arrive, so a body without a length is refused at the limit and not read further | `a_streamed_upload_without_a_length_stops_at_the_limit` |
| The client-upload path | The claim is the caller's, once, in scope; the stored file is sniffed and copied from staging, so a second `PUT` changes nothing; S3's PUT is signed over the exact size; Azure's size is checked at the claim (A9) | `client_upload_is_verified_after_put`, `client_upload_cant_be_claimed_by_another_user`, `a_client_cant_overwrite_the_checked_file`, `outstanding_instructions_are_capped` |
| A `Range` on a file the caller can't read | `HEAD`, `Range`, `If-None-Match` and `If-Modified-Since` on a hidden file answer as they do for a missing one | `uploads_never_leak` |

## Tests this audit added

| Test | Gap it closes |
|---|---|
| `a_streamed_upload_without_a_length_stops_at_the_limit` | Every size test sent a body whose length was known; none showed a chunked body is capped |
| `a_name_with_a_path_stays_a_name` | The filename cleaner had a unit test, but nothing showed a path in a multipart name reaches no key outside the collection |
| `an_instructed_name_with_a_path_stays_a_name` | The same, for the name sent with upload instructions |
| `double_extensions_go_by_the_bytes_and_the_last_one` | Nothing tried a double extension, or an SVG under a raster name |
| `no_copy_carries_the_uploads_gps` | GPS was checked in the original only, never in the sizes and formats made from it |
| `a_pasted_jpeg_keeps_no_gps` | Nothing checked GPS on a pasted file |
| `a_claimed_jpeg_with_exif_is_hashed_as_stored` | It checked the claimed file was rewritten, not that the EXIF was gone; it now does |

## Findings

No vulnerability was found. Two rows stay accepted, and each would need a change to the
product rather than a test:

- **B3-8 (A9)**: a client upload to Azure isn't size-bound until claimed, because its SAS
  can't carry a limit. On S3 the PUT is signed over the exact length since #704. A
  container-side limit is the mitigation on Azure.
- **E3-12 (A19)**: PDFs are served inline without a sandbox.

One observation, not a gap: types the route sandboxes (SVG, HTML, XML, text) are served
`inline`. The sandbox is what stops script, and every modern browser honours it; serving
those types as `attachment` would add a second control, at a cost: an SVG or text file opened
directly would download instead of showing, though it would still show in an `<img>`.
