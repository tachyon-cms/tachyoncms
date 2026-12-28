# Outside security review: scope

We want someone who didn't write TachyonCMS to try to break it before 1.0. This page is what we'd hand them on day one: what to attack, what to leave alone, the rules, when it happens, and what they get from us. It's public on purpose. Anyone weighing TachyonCMS for their own site should be able to read the same scope the reviewer works from.

No reviewer has been chosen and no budget is set. The [selection criteria](#choosing-a-reviewer) say what we'll look for once there is one.

## In scope

Everything a request from outside can reach, and everything that decides what it's allowed to do.

**Authentication.** Passwords and their hashing, lockout, sessions and the `__Host-` cookie, the CSRF and `Origin` check, API keys and their scopes, preview tokens, share links, and the recovery CLI, `tachyon users`. From the host it sets a password, which ends that account's sessions and clears its lockout, or makes an account an Admin.

**Authorization.** Roles, abilities and custom roles; per-collection actions; `OwnOnly`; field read and write rules; how those rules become SQL in `crates/tachyon-db/src/query.rs` and its filters; drafts and versions; joins and `populate`; the Trash; document locks; and the jobs API. A document or field a caller can't read should behave exactly as if it didn't exist. Finding a way to tell the difference is a finding.

**Input handling.** JSON bodies, the filter and query-string parser, Markdown and rich text, multipart uploads, the SVG cleaner (`crates/tachyon-media/src/svg.rs`) and the image decoder's size and pixel limits.

**Outbound fetch.** SafeFetch (`crates/tachyon-media/src/fetch.rs`), which `pasteURL` uploads go through: SSRF to private and metadata addresses, redirects, and DNS pinning between the check and the connection.

**The admin.** Its Content Security Policy, how rich text renders, and stored XSS through any field type, in every view that shows a value: list, edit, history, diff and the Trash.

**Rate limits and the in-flight cap.** Getting past them, and the reverse: using them to lock out someone else, such as a signed-in editor on another address.

**Health endpoints.** `/healthz` and `/readyz`, for anything they say that they shouldn't.

**The release pipeline.** Signing, provenance and the container image, as built by `.github/workflows/release.yml`.

## Out of scope

- Volumetric denial of service. Flooding the box proves the box is small.
- Hardening of Postgres and of the host OS.
- The controls of cloud storage providers themselves (S3, R2, Azure, Google Cloud Storage). How TachyonCMS signs links and checks uploads for them is in scope.
- Social engineering of maintainers or users.
- The website repository (tachyoncms.com and the docs).
- Third-party front ends that read from TachyonCMS.

If you find something just outside the line that matters, tell us anyway. We'd rather hear it.

## Rules

- **Test only the instance in [`test-instance/`](test-instance/README.md).** It runs on your own machine, behind TLS, seeded with one account per role and one of everything else, and goes back to its seeded state in under a minute. Never test a live site, including ours, and including any site you find running TachyonCMS.
- **Report privately**, through [GitHub's private vulnerability reporting](https://github.com/tachyon-cms/tachyoncms/security/advisories/new), as [SECURITY.md](../SECURITY.md) describes.
- **We fix everything rated medium or above before 1.0**, then ask you to retest those fixes.
- **We publish a summary** of the review once the fixes ship.

## Timing and the freeze

The review starts after the API freeze, the Contract milestone, on a tagged, feature-frozen branch. Reviewing a moving target wastes your time and ours.

Frozen means no change to these files during the review without a note to you first:

- `crates/tachyon-api/src/auth/`
- `crates/tachyon-api/src/access.rs` and `crates/tachyon-core/src/access.rs`
- `crates/tachyon-db/src/query.rs`
- `crates/tachyon-media/src/fetch.rs`
- `crates/tachyon-api/src/limits.rs`
- the route inventory, `crates/tachyon-api/src/routes.rs` and [`routes.md`](routes.md)

A fix for something you found is a change too, and it comes with the same note.

## What we hand over

- This scope.
- The [threat model](threat-model.md): the data-flow diagram, its trust boundaries, and every threat with its control and test, or why it has none yet.
- The [route inventory](routes.md): every route, who may call it, the rate limit it falls under, and whether it can return document data. A test keeps it in step with the router.
- Our own audit of authentication and access rules, [`audit/2027-auth-and-access.md`](audit/2027-auth-and-access.md), with every check, its result and the test that proves it. We run it before you start, so you find new things instead of our backlog.
- The known leaks we've already decided about, from the [security model](https://docs.tachyoncms.com/security-model), each with its decision. You don't need to find those again, though you're welcome to argue with a decision.
- The [test instance](test-instance/README.md).

## Choosing a reviewer

The owner sets the budget later. Whoever does the review, we'll look for:

- experience reviewing both Rust and web applications;
- a methodology they've published, so we know what we're buying before we buy it;
- a retest of the fixes, included in the price;
- permission for us to publish a summary.

There's more than one way to pay for it. A paid review is the obvious one. Funded-audit programmes for open-source projects are another. If neither comes through, the fallback is a public bug bounty plus a second, independent reviewer from the community, so no single pair of eyes is the whole review.
