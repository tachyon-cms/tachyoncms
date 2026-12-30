# Contributing to TachyonCMS

Thanks for taking a look. Whether it's a typo fix or a new field type, this page gets you from clone to merged pull request.

## If you came to write

You don't need to write Rust, or build anything, to help with the docs.
Everything below works from the browser.

### Where the words live

- The docs at [docs.tachyoncms.com](https://docs.tachyoncms.com) and the
  website at [tachyoncms.com](https://tachyoncms.com) live in
  [tachyon-cms/website](https://github.com/tachyon-cms/website). Each docs
  page is a Markdown file under `docs/src/content/docs/`.
- This file, the [README](README.md) and [SECURITY.md](SECURITY.md) live in
  this repository.

### Make a small change from the browser

1. On any docs page, click **Edit page** at the bottom. It opens the page's
   Markdown on GitHub. The first time, GitHub makes a copy of the repository
   (a fork) under your account for you.
2. Make your change, and check it with **Preview**.
3. Click **Commit changes**. Write a short message that says what was wrong,
   such as `docs: the install page skipped a step`. In the extended
   description, add your sign-off line at the end (see below).
4. Click **Propose changes**, then **Create pull request**.

### What a sign-off is, and why we ask for one

A sign-off is a line at the end of a commit message:

```
Signed-off-by: Your Name <you@example.com>
```

With it, you certify that you wrote the change, or have the right to submit
it, under the project's license. That's the
[Developer Certificate of Origin](https://developercertificate.org/). It lets
the project show where every change came from without asking you to sign an
agreement or hand over your copyright. Your name stays on your commit.

GitHub's editor doesn't add the line for you, so type it in yourself. The
email has to match the one GitHub puts on the commit, or the DCO check on
your pull request fails. If you keep your email private on GitHub, that's the
`@users.noreply.github.com` address in
[your email settings](https://github.com/settings/emails). From a terminal,
`git commit -s` adds the line for you.

### Where to start

Issues for writers carry the
[writers wanted](https://github.com/search?q=org%3Atachyon-cms+label%3A%22writers+wanted%22+state%3Aopen&type=issues)
label. Not sure of a fact? Ask on the issue: we check every claim before it
goes out. To tell us what you'd like to write, post in
[Discussions](https://github.com/tachyon-cms/tachyoncms/discussions).

The rest of this file is about the code.

## Before you start

- **Small fixes** (typos, docs, an obvious bug): open a pull request straight away.
- **Anything bigger** (a feature, a new dependency, a change to the API's shape): open an issue or a discussion first, so nobody spends a weekend on something that clashes with the roadmap.
- **Security issues**: don't open a public issue. Follow [SECURITY.md](SECURITY.md).

## Setting up

You'll need Rust (stable), Docker, and `sqlx-cli`:

```bash
cargo install sqlx-cli --locked
cp .env.example .env
docker compose up -d
set -a; source .env; set +a
sqlx migrate run --source crates/tachyon-db/migrations
cargo test --workspace
```

All tests should pass before you change anything. If they don't, that's a bug, so please tell us.

Running the tests from two checkouts at once? Give each its own Postgres. `#[sqlx::test]` names each test's database after the test, so two runs against one server drop each other's databases halfway through, and you'll see `database "_sqlx_test_…" does not exist` or a `500` at setup that has nothing to do with your change. A second container on another port, with `DATABASE_URL` pointing at it, is enough.

## Making a change

1. Fork the repo and create a branch from `main` (`fix/empty-slug`, `feat/number-step`).
2. Write a failing test first, then the change that makes it pass. Database tests use `#[sqlx::test]`, which gives each test its own fresh database, so don't mock Postgres.
3. If you add or change a SQL query, run `cargo sqlx prepare --workspace` and commit the updated `.sqlx/` folder. CI builds without a database and needs it.
   A new migration runs on databases that already hold content, inside one transaction. An index on a table that already has rows blocks every write to it until the build ends, so don't build it in a migration. `CREATE INDEX CONCURRENTLY` in a `-- no-transaction` file won't do either: when two servers start together, it deadlocks with the other server, which is waiting for the migration lock inside a transaction. Build it at startup instead, under the build lock, the way `ensure_time_indexes` in `crates/tachyon-db/src/indexes.rs` does; its doc comment says how to add one. `python3 scripts/check_migrations.py` checks this, and so does CI.
4. Run the same checks CI runs:

   ```bash
   cargo fmt --all
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```

5. Open a pull request and fill in the template.

## Signing off

Every commit needs a [Developer Certificate of Origin](https://developercertificate.org/) sign-off. Add it with `-s`:

```bash
git commit -s -m "fix: reject an empty slug"
```

The sign-off says you wrote the change, or otherwise have the right to submit it under the project's license. The `DCO` check fails without it. Forgot? `git rebase --signoff main` and a force-push fixes every commit at once. There's no CLA, and we'll never ask you to assign copyright: see [GOVERNANCE.md](GOVERNANCE.md).

## Docs

The docs at [docs.tachyoncms.com](https://docs.tachyoncms.com) live in [tachyon-cms/website](https://github.com/tachyon-cms/website) under `docs/`. If your change alters behaviour, open a matching docs PR there. Each release is checked against the docs before it's published, and the docs for a new feature ship with the release that has it.

## Commit messages

We use [Conventional Commits](https://www.conventionalcommits.org/): `feat:`, `fix:`, `test:`, `docs:`, `perf:`, `refactor:`, `build:`, `ci:`, `style:` or `chore:`, with an optional scope such as `fix(admin):`.

After the prefix, name the problem the change fixes, not the action it takes. Say what was wrong before it, in words a person using TachyonCMS would recognise. Features count too: before one lands, there's something you can't do.

- Instead of `fix(api): large schema changes timed out; run them on the jobs worker`
- write `fix(api): a large schema change times out` ([#189](https://github.com/tachyon-cms/tachyoncms/pull/189) as it would read today), and put the fix in the body.

Keep the subject to 72 characters at most, prefix included. Pull requests are squash-merged, so the PR title becomes the commit on `main`. Please give it the same care.

## How review works

- Nothing lands on `main` without a pull request and green CI. That applies to maintainers too.
- We aim to give a first response within a few days. If a week passes with no reply, a polite nudge is welcome.
- CI has to pass: `lint`, `test` on each Postgres version, and `DCO`.
- Reviews are about the code, never the person. The [Code of Conduct](CODE_OF_CONDUCT.md) applies everywhere in the project.

## When a pull request goes quiet

Life happens, and nobody owes the project their evenings. A person, not a bot, keeps an eye on open pull requests. Here's what to expect:

- While a PR is waiting on us, it never goes stale.
- Once we've asked for a change or a rebase, the PR is waiting on you, and there's still no rush. After 30 days without a reply we'll check in with a comment.
- After 60 days without a reply, we may close the PR, or finish the change ourselves if it's close. If we finish it, your commits stay in it or you're credited with a `Co-authored-by:` line, and you're thanked in the release notes either way.
- A closed PR can always be reopened. Come back whenever you like.

## Good first issues

Look for the [`good first issue`](https://github.com/tachyon-cms/tachyoncms/labels/good%20first%20issue) label. If one looks interesting, say so on the issue with a rough idea of when you'll open a PR, and it's yours. Need longer? Just say. If the time passes with no word, the issue opens up for someone else.

## License

By contributing, you agree that your contributions are licensed under the [MIT License](LICENSE).
