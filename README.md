<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/header-dark.svg">
    <img alt="TachyonCMS: a headless CMS written in Rust" src=".github/assets/header-light.svg" width="100%">
  </picture>
</p>

<p align="center">
  <a href="https://github.com/tachyon-cms/tachyoncms/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/tachyon-cms/tachyoncms/actions/workflows/ci.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-13233a"></a>
  <a href="https://scorecard.dev/viewer/?uri=github.com/tachyon-cms/tachyoncms"><img alt="OpenSSF Scorecard" src="https://api.scorecard.dev/projects/github.com/tachyon-cms/tachyoncms/badge"></a>
  <a href="https://www.bestpractices.dev/projects/16021"><img alt="OpenSSF Best Practices" src="https://www.bestpractices.dev/projects/16021/badge"></a>
  <a href="https://github.com/tachyon-cms/tachyoncms/discussions"><img alt="Discussions" src="https://img.shields.io/github/discussions/tachyon-cms/tachyoncms?color=e85d0c"></a>
  <a href="https://www.youtube.com/@TachyonCMS"><img alt="YouTube" src="https://img.shields.io/badge/youtube-watch-e85d0c?logo=youtube&logoColor=white"></a>
</p>

A headless CMS written in Rust. One binary, one Postgres database, and an API generated from the content types you define.

> [!WARNING]
> TachyonCMS is pre-alpha. The core content API, sign-in, access rules, drafts, publishing, uploads, live preview's server side and content as files work today. Since v0.5.0, so does the admin. Since v0.6.0 you build content types in it, since v0.7.0 you manage users, roles and your own account there, and since v0.8.0 history, the trash, document locks and a jobs screen are there too. The live preview pane isn't, yet. GraphQL doesn't exist yet. Don't put it on a public network. Watch the repo to follow along, or jump in.

The full documentation, with a step-by-step tutorial and a complete API reference, is at **[docs.tachyoncms.com](https://docs.tachyoncms.com)**.

## Why another CMS?

Pick a CMS today and you usually pick a side. Some are built for developers: typed, API-first, a pleasure to code against, and baffling to the person who has to publish the Tuesday newsletter. WordPress is built for the editor, and you pay for that ease in plugins, patches and page speed.

We think you can have both. Here's what we're building toward:

- **Fast by default.** Rust, Axum and Tokio, with published content read from a single row. We'll publish reproducible benchmarks against the popular CMSs before we claim a single number.
- **Safe by default.** No `unsafe` code; fixed queries checked at compile time; filters and sorts built from a validated tree. Per-collection index SQL uses schema-validated field names and IDs, while request values are always bound parameters, never written into the SQL text. Plugins run in a WebAssembly sandbox with only the permissions you approve.
- **Easy for editors.** An admin that someone who has only used WordPress can pick up without training, from adding a content type to scheduling a post.

## What works today

- Open `/admin/` and you get an editing screen shaped like WordPress: a menu down the left, lists with status tabs, search and bulk actions, and an edit screen with a publish box on the right and the permalink under the title. Drafts, scheduling, autosave, a rich text editor and a media library with focal point and crop come with it, and so does a warning when someone else saved while you were typing. A fresh install's setup wizard makes your Admin account and can hand you a Blog to start from. It's built into the binary, it works from the keyboard, and every button follows what the server would let you do. Since v0.6.0 you build content types there as well: add and arrange fields, see the edit screen your writers will get, and read what a change does to stored content, with counts, before it's saved. Start from a Blog, Business or Docs template if you like. Since v0.7.0 the people are there too: add a user with a temporary password, change someone's email or role, delete one or many, and see what each role can do and how many people hold it. Your own account sits in the top-right menu, with your profile, your password and the sessions you're signed in on, and your API keys. Since v0.8.0 two people can't quietly save over each other. Open a post someone else has open and you're told who, then choose to go back, read it, or take over; if someone takes over from you, your unsaved text stays on screen with Copy my changes one press away, and lists mark what's being edited. Revisions, at the foot of the publish box, shows who changed what and when, compares any two versions, rich text word by word, and puts an old one back into the draft. Deleted posts wait in a Trash you can open, read and restore from. The Scheduled tab says when each post goes live. And Tools › Jobs shows what ran and what failed, and why, with Retry and Cancel, so you hear about a scheduled post that didn't go out before a reader does. The live preview pane comes later.
- Define collections and their fields in the admin or over the API: text (one value or a list), textarea, number (one or a list), checkbox, date, email, URL, select and radio (with labels), slug, relationship (to one collection or several), code, map points you can search by distance (`near` returns the nearest first and pages with `page`), JSON, groups and repeatable arrays, arranged in rows, collapsible sections and tabs that shape the editing screen without changing your data. Every field can carry admin hints such as a description, a placeholder, a sidebar position or a condition for when it shows.
- Sign in with a session cookie or a bearer token, or use scoped API keys. Four roles (Admin, Editor, Author, Viewer) decide who can change what, and you can add your own.
- Access rules in the schema narrow that per collection, global and field: published posts for everyone, drafts for their authors, a salary field for HR. `GET /api/access` tells each caller what they may do, and `GET /api/{collection}/{id}/access` or `GET /api/globals/{slug}/access` answers for one document, with every `"conditional"` settled. `GET /api/{collection}/access?ids=` answers a page of them in one request.
- Create, read, update and delete documents, with validation errors that tell you exactly which field is wrong (`seo.title`, `links.0.url`).
- Send only what changed. An update to `seo.title` leaves the rest of `seo` alone, lists are replaced whole, and `null` clears a field wherever it sits (inside a `json` field it's just a value). Worried about overwriting someone? Send the `updatedAt` you last read as `Tachyon-If-Updated-At`, and if the document changed since, you get a `409` with `code: "stale"` and nothing is written.
- Two people on one document? Take a lock with `POST /api/{collection}/{id}/lock` (or `/api/globals/{slug}/lock`), and send `Tachyon-If-Not-Locked: true` on a write to have it refused with a `423` and `code: "locked"` while someone else holds one. Taking a held lock is a `409` that names who has it, and `{"takeOver": true}` takes it anyway. `GET /api/{collection}/locks` lists who's editing what in a collection, for the documents you may update, and never shows a token or an email. A lock lasts 5 minutes unless renewed; `lockDocuments: {"duration": 600}` changes that per collection or global (60 to 86400 seconds), and `lockDocuments: false` turns locks off. Scripts that don't send the header see no difference.
- Date fields are stored in UTC to the millisecond, and `createdAt` and `updatedAt` to the microsecond, so what you filter on is exactly what was saved. Copy a timestamp out of a read, filter on it, and you get that document back.
- Paginated lists, newest first.
- Errors in the standard [RFC 9457](https://www.rfc-editor.org/rfc/rfc9457) format, each with a request ID you can find in the logs.
- Soft delete, UUIDv7 IDs, and date-times stored in UTC.
- Filter (`where[price][gt]=10`), including through relationships (`where[author.name][equals]=Ann`) and into list rows (`where[links.url][like]=docs`), sort (`sort=-price`) and page through results with cursors; link documents with relationship fields and get them back populated (`depth=2`), and a populated link sent back with `PATCH` is stored as the ID it stands for (on a collection document or a global, though not an account at `/api/users`, the `id`, timestamps and `status` a read adds go back unchanged too, but PATCH never publishes: that is `POST /api/{collection}/{id}/publish`, or `POST /api/globals/{slug}/publish`); edit singleton globals such as site settings.
- Ask for only what you need. `select[title]=true` returns just the title (and `id`), `populate[authors][name]=true` trims the documents your links fill in, and a collection's `defaultPopulate` sets that trim once. A relationship's `maxDepth` stops population going deeper than you want, whatever `depth` a request asks for. Every link gets its own copy of what it points at, and so does every joined document, every virtual field's value and every title or URL rich text shows for a link, counted as the format writes it, so an `&` in HTML is the five bytes of `&amp;`. One answer copies in 32 MiB at most, and every copy counts, including the ones inside a deeper level's copies, so a deep answer can be refused while still under 32 MiB itself. Past that, a read is a 400 telling you to ask for a lower `depth`, trim it with `select` or `populate`, or leave joins out with `joins=false`. A write is saved either way, and its answer comes back as a `depth=0` read shows it: links and join fields as IDs. If its virtual fields alone are over, they and its join fields are left out of the answer too.
- Say what a link may point at. Give a relationship `filterOptions`, a `where` such as `{"category": {"equals": "news"}}`, and a write linking to a document that doesn't match gets the same 422 as a link to one that isn't there. One filter covers every collection in a list `relationTo`, so it has to make sense for each of them; a field one of them lacks is refused when you save. Add or change a filter while documents already link to ones that don't fit, and the preview counts those documents as not validating, so the change waits for `"confirm": true`. The filter is yours, not the editor's, so it can test a field they can't read, as a join's `where` can, and whether their link is accepted tells them whether it matched: keep filters to fields your editors may see. Want a picker that only offers what the save will take? List the target with the field named: `GET /api/tags?linkedFrom=posts.tag` ANDs `tag`'s filter into the list, with `where`, `sort`, paging and `draft` as usual, and the filter itself never leaves the server. It answers only someone who could save that link, which means creating or updating posts and writing `tag`. Anyone else gets the same 400 as for a field that isn't there. Name a nested field by its path without row numbers: `meta.tag`, `rows.tag`. Since `linkedFrom` names a place in the schema, not in a document, a field in a block takes the block's type too, which a `where` path never does: `layout.gallery.image`. With `hasMany`, `minRows` and `maxRows` set how few and how many links it takes. Upload fields take all three too.
- Virtual fields show a value from a linked document without storing it: a field with `"virtual": "author.name"` reads the author's name on every read, and you can filter on it like any other field.
- Join fields list the documents that link to this one. Give a category `{"type": "join", "collection": "posts", "on": "category"}` and every read shows its posts, newest first. Page, sort, filter and count them per request with `joins[posts][limit]=5&joins[posts][sort]=-title`, or switch them off with `joins=false`. One join field loads at most 1,000 documents for a whole page, so on a page of 100 each gets up to 10, and `hasNextPage` tells you when there are more. A join inside a group goes by its path, `joins[meta.recent]` or `joins[meta][recent]`.
- Build pages from blocks, and write long-form text as rich text, in JSON or Markdown. Read it back as JSON, HTML, Markdown or plain text with `?format=`. [Pages and rich text](#pages-and-rich-text) shows how.
- Write in drafts and publish when you're ready, now or at a set time, and find what's where with `where[_status][equals]=scheduled` (or `draft`, or `published`). Every document can keep its history, show what changed between any two versions and go back to one, and a deleted document waits in the trash until you restore it or delete it for good. [Drafts, versions and publishing](#drafts-versions-and-publishing) shows how.
- Upload images and files into any collection you like, get each image back resized in AVIF and WebP, crop it, paste it from a URL, and keep it on disk, S3, R2, Azure or Google Cloud Storage. Files answer to the same access rules as everything else. [Uploads and the media library](#uploads-and-the-media-library) shows how.
- See a draft on your own site before it's live, redraw the page as unsaved changes come in, and send a share link to someone with no account. [Live preview](#live-preview) shows how.
- Put it behind a load balancer and let it tell you how it's doing: `/healthz` and `/readyz`, `tachyon health` for a container's health check, rate limits and in-flight caps that are on from the first start, secrets read from files, and `tachyon users` on the host for the day the only Admin is locked out. [Putting it online](#putting-it-online) shows how.
- Keep content as Markdown in Git. `tachyon content push` puts a folder of Markdown and JSON on a server, images included, and publishes it from CI if you ask; `tachyon content pull` writes a server back out as the same files. [Pushing and pulling content](#pushing-and-pulling-content) shows how.

## Try it

### With Docker

Each [release](https://github.com/tachyon-cms/tachyoncms/releases) ships a signed image. This starts Postgres and TachyonCMS side by side:

```bash
docker network create tachyon
docker run -d --name tachyon-db --network tachyon \
  -e POSTGRES_USER=tachyon -e POSTGRES_PASSWORD=tachyon -e POSTGRES_DB=tachyon \
  postgres:17
docker run --rm --network tachyon -p 127.0.0.1:3000:3000 \
  -e TACHYON_DATABASE_URL=postgres://tachyon:tachyon@tachyon-db:5432/tachyon \
  -e TACHYON_PUBLIC_URL=http://localhost:3000 \
  ghcr.io/tachyon-cms/tachyoncms:v0.8.0
```

### From a release

Download the archive for your platform from the [latest release](https://github.com/tachyon-cms/tachyoncms/releases). There are Linux builds (x86_64 and arm64, static) and macOS builds (Intel and Apple silicon). Then point it at a Postgres database:

```bash
tar xzf tachyon_0.8.0_*.tar.gz
TACHYON_DATABASE_URL=postgres://user:pass@localhost:5432/tachyon ./tachyon_0.8.0_*/tachyon serve
```

The release notes show how to check a download's signature with cosign.

Putting a connection pooler such as PgBouncer in front of Postgres? Use session pooling: the server sets per-connection limits and holds advisory locks for index builds, and transaction pooling would hand those to someone else.

### From source

You'll need Rust (stable), Node 22.23.4 (the version in `admin/.nvmrc`), Docker, and [`sqlx-cli`](https://crates.io/crates/sqlx-cli) if you plan to change queries.

```bash
git clone https://github.com/tachyon-cms/tachyoncms.git
cd tachyoncms
cp .env.example .env
docker compose up -d
set -a; source .env; set +a
npm --prefix admin ci && npm --prefix admin run build
SQLX_OFFLINE=true cargo run -p tachyon -- serve
```

The `npm` line builds the admin, which then goes into the binary. Skip it and everything still compiles, but `/admin/` answers with a `503` placeholder page, "The admin isn't in this build", and `tachyon --version` says `admin: not built` on its second line.

`SQLX_OFFLINE=true` builds against the query data checked into the repo. Without it, sqlx checks every query against the database you just started, which stays empty until the server's first run migrates it, so the build fails.

The server listens on `127.0.0.1:3000`. Until someone runs setup it logs `setup needed`, and nothing can be changed. On the first start that line holds a link with a one-time setup token, so only someone who can read the log can make the first Admin. Lost it, or restarted? `tachyon setup-token` prints a new link and retires the old one.

Every request gets one log line with its method, path, status, time in milliseconds and `requestId`, the same ID an error answer carries, so a `403` someone pastes you can be found. The query string is left out, since it can hold what someone searched for. `RUST_LOG=info,tachyon_api::request_id=warn` turns the lines off.

### First run

Open the link from the `setup needed` line. The setup wizard makes your Admin account, then offers to start you with a Blog, a Business site or Docs. Or start with nothing and build your own content types under Content types, or over the API, as below.

Setting up from a script? Get a token on the host, then create the first Admin over the API. This works once; after that, setup refuses.

```bash
SETUP_TOKEN="$(SQLX_OFFLINE=true cargo run -q -p tachyon -- setup-token | sed 's/.*token=//')"
curl -X POST localhost:3000/api/setup \
  -H 'content-type: application/json' \
  -d '{"email": "you@example.com", "name": "You", "password": "a long passphrase you will remember", "token": "'"$SETUP_TOKEN"'"}'
```

Sign in. A browser gets a session cookie; from the command line, ask for a bearer token instead and keep it:

```bash
curl -X POST localhost:3000/api/auth/login \
  -H 'content-type: application/json' \
  -d '{"email": "you@example.com", "password": "a long passphrase you will remember", "bearer": true}'

export TOKEN=tcs_...   # the "token" from the response
```

Create a content type:

```bash
curl -X POST localhost:3000/api/admin/collections \
  -H "authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' \
  -d '{"slug": "posts", "fields": [
        {"name": "title", "type": "text", "required": true, "maxLength": 120},
        {"name": "publishedOn", "type": "date", "dateOnly": true}
      ]}'
```

Add a post, then list posts. Reading needs no sign-in:

```bash
curl -X POST localhost:3000/api/posts \
  -H "authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' \
  -d '{"title": "Hello, world", "publishedOn": "2026-10-12"}'

curl localhost:3000/api/posts
```

For a website or a server that writes content, make an API key scoped to what it needs. The key is shown once:

```bash
curl -X POST localhost:3000/api/auth/keys \
  -H "authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' \
  -d '{"name": "website", "scopes": ["posts:read"]}'
```

### Who can do what

Unless an access rule says otherwise, anyone can read, and signed-in users write according to their role. Writing always takes a sign-in, unless a rule [opens it to visitors](#access-rules) on purpose:

| Role | Can |
|---|---|
| Viewer | read |
| Author | create content, and change or delete what they created |
| Editor | change all content and globals |
| Admin | everything, including content types, users and roles |

Admins manage users at `/api/users` and roles at `/api/admin/roles`, and custom roles can sit alongside the four built-in ones. `POST /api/admin/roles` makes a role and never changes one, so a slug that's taken is a 409, and `PUT /api/admin/roles/{slug}` changes one that exists and is a 404 for one that doesn't. If someone else changes or deletes the role between the server's check and its write, a `PUT` or `DELETE` gets a `409` with `code: "stale"` and nothing is written; read the role again and retry. A custom role nobody live holds can be deleted, unless a rule names it. Whoever manages users sees `holders` on each role in the list, the number of live accounts that have it, and `GET /api/auth/me` tells everyone what their own role can do, as `abilities` (`content`, `schemas`, `users`) beside `role`. That's the role's, not narrowed by an API key's scopes. Deleting a user wipes their login: the email is free for a new account straight away, and the old password hash is gone. A user's email, role and password stay private. Their profile is different: `name` and every other profile field show wherever a document links to them, to anyone who can read that document. An API key needs one more thing: a scope that covers `users`, or the author comes back as a bare ID and `where[author.name]` is a 400, as if `users` didn't exist. Got a field that shouldn't travel, like a phone number? Give it a field rule such as `"access": {"read": {"role": "admin"}}` and only Admins will see it in a populated author or be able to filter on it. A custom role with the `users` ability manages users, but it can't climb past itself. It can't give out the `admin` role, a role able to do more than its own, or a role edited to do more. Nor can it edit or delete a role that can do more than its own, or change its own role at all. Access rules can open more than a role's abilities say, so a role counts as within reach only if every rule lets the manager's own role through at least as far. `"update": {"or": [{"role": "viewer"}, {"role": "manager"}]}` lets a manager hand out `viewer`; `"read": {"role": "hr"}` keeps `hr` out of reach, and so does a rule comparing with `$user.role` or a profile field like `$user.team`, unless it lets the manager's own role in outright. The same goes for accounts: it can't change or delete an Admin's, one whose role is out of its reach, or one whose profile holds a value a rule trusts (`$user.team`, say) that its own doesn't. An account within reach is one it can act as, its documents included, since it can set the password, as an Admin can for anyone. Each of those is a 403, and only an Admin may do them. The last Admin can't be removed.

Passwords need at least 12 characters, and ones known from data breaches, one character repeated, or the account's own email are refused. Five wrong passwords in 15 minutes from one address lock the account for that address for 15 minutes; the owner can still sign in from anywhere else. Fifty from all addresses lock it for everyone, except addresses that already have a live session on the account. A hundred from one address, on any accounts, get that address a 429 with `Retry-After`. An IPv6 /64, or everyone behind one NAT, counts as one address; behind a proxy, set `trusted_proxies` (see `tachyon.example.toml`). Wrong current passwords count too, on a password change or an email change, and that 403 carries `code: "current_password"`. An email another account already holds, on a new user or an email change, is a 409 with `code: "email_taken"`. A new password, yours or one an Admin sets for you, signs out every other session and revokes every API key the account has. A new email signs out every other session. The session that made the change stays signed in. Checking a password is deliberately slow, so the server checks only a few at once. When it's busy for more than two seconds, a sign-in gets a 429 with `Retry-After`; try again then. Change the Argon2 settings and each account moves to them at its next successful sign-in.

An answer to anyone signed in carries `Cache-Control: no-store`, unless it sets its own (files do). When `public_url` is https, every answer also carries `Strict-Transport-Security`.

### Access rules

Roles answer "who are you?". Most real sites also need "which documents?": visitors see what's published, authors see their own drafts and nobody else's. That's what a rule in the schema's `access` says. Rules live in the schema, so they export and apply with it like any other change.

You can put them in three places:

- on a collection, for `read`, `create`, `update` and `delete`;
- on a global, for `read` and `update`;
- on a field at any depth, inside groups, lists and tabs too, for `read`, `create` and `update`.

A rule is one of these:

- `true` or `false`;
- `{"role": "editor"}`, or a list such as `{"role": ["editor", "reviewer"]}`, custom roles included;
- `{"signedIn": true}` (or `false`). On a write rule, `false` is also how you let visitors in, as below;
- `{"and": [rules]}` or `{"or": [rules]}`;
- any other object, which is a filter written exactly as `where` takes it: `{"published": {"equals": true}}`, or `{"published": true}` for short. Filters reach through relationships (`{"author.team": "red"}`) and into lists, just as `where` does.

A filter can compare with the person asking. `$user.id`, `$user.role` and `$user.` plus a `users` profile field (`$user.team`) stand in for their values. The profile field has to store one value or a list of them; virtual and join fields are filled on read, not stored, so rules can't use them. A list works with `in` and `not_in` only. For someone who isn't signed in there's no `$user`, so a condition that uses it matches nothing. Because a rule trusts that profile field, only an Admin sets it freely. Anyone else, on their own profile or one they manage, on create or update, can set it only to exactly what their own profile holds (a list whole, never part of it) or clear it. So a team lead on blue who manages users can put people on blue, and only Admins put anyone on red. A field's `default` counts too: a manager can create a user who'd get it only if they hold it themselves, or send another value they do hold. If you do want people to set it themselves, give the field its own update rule, like `"access": {"update": {"role": "viewer"}}`, and that rule decides.

Here's a blog where everyone reads what's published and authors also read their own drafts. Authors still change only the posts they created, because the Author role already limits them to that:

```json
{
  "slug": "posts",
  "access": {
    "read": {"or": [{"published": true}, {"author": "$user.id"}]}
  },
  "fields": [
    {"name": "title", "type": "text", "required": true},
    {"name": "published", "type": "checkbox"},
    {"name": "author", "type": "relationship", "relationTo": "users",
     "default": "$user.id", "access": {"create": false, "update": false}}
  ]
}
```

A rule replaces the role defaults for the action it covers, and only that action. Here only `read` has a rule, so the table above still decides `create`, `update` and `delete`: an Author changes only what they created, which the server records itself. The read rule binds Editors too, so they now see only published posts and their own drafts; add `{"role": "editor"}` to its `or` to keep them reading everything. Admins pass every rule, so nobody can lock themselves out.

`"default": "$user.id"` is what makes `author` trustworthy. When a create doesn't send `author`, the server fills it with whoever is asking (for an API key, the key's owner), and the field rules stop anyone else choosing it: an Author who sends `author` at all, even their own ID or `null`, gets the usual 403 for a field they may not write, and can't reassign it later either. Admins still can, and an Admin who sends `"author": null` gets a post with no author. With that in place, `"update": {"author": "$user.id"}` is a safe rule.

The default fits only a top-level relationship to `users` holding one user (`"relationTo": "users"`, the string, not a list), in a collection, not a global or `users` itself. Rows, collapsibles and unnamed tabs count as top level; groups and named tabs don't. The field needs both a `create` and an `update` rule, and neither may let in everyone: `true`, `{"signedIn": …}`, or an `or` holding one is refused, since then anyone could name someone else. Name roles, like `{"role": "editor"}`, or use `false` for Admins only. Field rules never compare the document, so a filter like `{"author": "$user.id"}` is refused there.

Nobody signed in means nobody to name, so the field stays empty, and so does every document that existed before you added the field. A restore never fills it in either. Restoring an older version as an Admin brings back the author that version held, and restoring one from before the field existed clears it. Anyone else who can't write `author` keeps the current author whatever version they restore.

**How it's enforced.**

- Reads: the rule's filter goes into the database query wherever a document can appear. That covers lists and single reads, references, joins, populated links (one you can't read stays a bare ID) and virtual fields (no value from a document you can't read). It covers filters through relationships too, so nobody can probe hidden documents with `where[author.team]`. A filter through a link into a collection you can't read at all, or into a join of one, is a 400, as if the collection didn't exist. A document you can't read is a 404. A list the rule refuses outright, such as `false` or a role you don't have, answers 401 when you're signed out and 403 when you're not.
- Updates and deletes are checked against the stored document inside the write. If you can't read the document it's a 404; if you can read it but the rule says no, it's a 403. When the rule refuses every document, such as a role you don't have, the answer is a 401 or 403 straight away. A global's existence is no secret, so an update its rule refuses is always a 403, never a 404.
- A create rule can only use roles, sign-in and `true`/`false`, since there's no document to compare yet. A refused create is a 401 or 403.
- A write rule (`create`, `update`, `delete` or `publish`) lets visitors in only when it names `{"signedIn": false}` somewhere, alone or inside `and`/`or`. Without it, `true` or a filter means anyone signed in, and a visitor gets a 401. A contact form that anyone may post to, signed in or not, says so: `"create": {"or": [{"signedIn": true}, {"signedIn": false}]}`. Naming it is what opts in, even in a branch nobody can pass: `{"and": [{"signedIn": false}, false]}` still admits nobody. Read rules aren't affected.
- If a write succeeds but you can't read the result, the response holds only its `id`.
- A new link to a document you can't read gets the same 422 as a link to one that doesn't exist.
- A delete refused because other documents link to it is a 409 with `code: "linked"`, users included. Only an Admin whose credential isn't narrowed by key scopes sees how many; everyone else just hears that something does.
- Field rules can only use roles, sign-in and `true`/`false` for now. A field you can't read is left out of every response, populated and joined documents included. Filtering, sorting, `select` or `populate` on it gets the same 400 as a field that doesn't exist, and sending it in a write you're not allowed gets exactly what a key naming no field gets, so nobody can learn it's there: a 422, `null` included, except that a `null` inside a new list row or a group not yet stored sets nothing, whatever it names, and the write goes through. A virtual field over something you can't read, such as `author.salary`, counts as a field you can't read. A field you can read but not write is a 403 that names it. A field with only a `read` rule is out of reach for writes too, to anyone it hides from: nobody overwrites what they can't see. Want a write-only field, like a contact form's email? Give it its own `create` or `update` rule and that rule decides. Replacing a group or list that holds a field you can't write, without sending that field, is a 403 too, naming the group or list.
- API keys stay narrowed by their scopes on top of every rule.

**What am I allowed to do?** `GET /api/access` answers for whoever asks, so the admin hides the buttons that would fail. Here's an Author under the blog rules above, trimmed to one field and one global:

```json
{
  "collections": {
    "posts": {
      "read": "conditional", "create": true, "update": "conditional", "delete": "conditional",
      "fields": {"title": {"read": true, "create": true, "update": true}}
    }
  },
  "globals": {
    "site": {"read": true, "update": false, "fields": {"tagline": {"read": true, "update": false}}}
  },
  "schemas": false,
  "users": false
}
```

A collection or global answers `true`, `false` or `"conditional"`. Conditional means it depends on the document: the rule is a filter, or your role only reaches documents you created. It stays conditional even when every document stored today would pass, because it's an answer about the rules, not the data. Field rules don't depend on the document, so a field answers `true` or `false`, and never allows more than its collection: when you can't update the collection at all, you can't update its fields either. There's one exception. A save replaces a blocks or rich text field whole, so if some of its block types or upload nodes hold a field you can't update, whether you can save it depends on what's in it. That field (and an array holding it) answers `"update": "conditional"`, with `lockedBlocks` (by slug) and `lockedUploads` (by collection) naming the types you can't add. Ask about one document and it settles: `true` while none of those types are stored, keeping the lists so an editor can leave them out of its menus, and `false` once one is. Fields go by their dotted path (`seo.title`, and `links.url` for a field in every row of a list). `schemas` and `users` say whether you may change content types and manage users. Under `collections.users`, `read` is about profiles as links show them, while `update` is about the account routes, where you change only your own unless you manage users. Anything you can't do at all is left out, so a missing collection, global or field means no.

A button can't do much with "conditional", though. Ask about one document instead, at `GET /api/posts/{id}/access` or `GET /api/globals/{slug}/access`, and you get the same shape with every `"conditional"` settled to `true` or `false` for that document. That's how the admin knows whether an Author may edit this post before they try. A document you can't read is a 404, as if it weren't there. For a page of them, `GET /api/posts/access?ids=a,b,c` answers up to 100 at once, keyed by id, and leaves out any you can't read.

**Checked when you save a schema.** Both the API and `tachyon schema apply` refuse a rule with bad syntax, a role that doesn't exist, a `$user` value that isn't `id`, `role` or a `users` profile field, a filter field or operator that doesn't exist, a `$user` field that doesn't store one value or a list of them (a virtual, join, group or JSON field, say), a list-valued `$user` field with anything but `in` or `not_in`, a filter in a create rule or a field rule, `create` or `delete` on a global, or a rule on a layout field (a row, collapsible or unnamed tab holds no data, so the rule goes on the fields inside). The error names the rule and what's wrong with it. A change that would break a rule somewhere else is refused too, such as removing a profile field another collection's rule reads as `$user.team` (which, while a rule reads it, only an Admin sets freely, unless the field's own update rule says otherwise). So is deleting a role that a rule names; change the rule first.

**Known limits.**

- A unique field gives one thing away. Saving a duplicate value fails with a 422, even when the document holding that value is one you can't read, so the error tells you some document has it. Don't make a field unique if its values must stay secret.
- A required field that someone can't create, and that has no default, means they can't create the document at all. Give it a default, or let them set it.
- The `users` collection doesn't take collection rules yet; saving one is refused rather than left to do nothing. Rules on its profile fields work.

### Pages and rich text

A landing page isn't one long text field. It's a hero, then a row of features, a quote, a call to action, in whatever order the editor wants this week. That's what a `blocks` field holds: a list of rows, each one of the block types you define, each with its own fields. Long-form writing goes in a `richText` field, and blocks can sit inside that too.

Define a block once and you can use it anywhere. A shared block is a schema of its own, with `"kind": "block"`:

```json
{"slug": "cta", "kind": "block",
 "labels": {"singular": "Call to action", "plural": "Calls to action"},
 "fields": [
   {"name": "label", "type": "text", "required": true},
   {"name": "href", "type": "text"}
 ]}
```

Then name it with `{"blockRef": "cta"}` beside block types written in place:

```json
{
  "slug": "pages",
  "url": "/{slug}",
  "fields": [
    {"name": "title", "type": "text", "required": true},
    {"name": "slug", "type": "slug", "from": "title"},
    {"name": "layout", "type": "blocks", "blocks": [
      {"slug": "hero", "fields": [
        {"name": "heading", "type": "text"},
        {"name": "intro", "type": "richText", "features": ["bold", "italic", "link"]}
      ]},
      {"blockRef": "cta"}
    ]},
    {"name": "body", "type": "richText", "relationTo": ["pages"], "blocks": [
      {"slug": "callout", "fields": [
        {"name": "kind", "type": "select", "options": ["note", "warning"]},
        {"name": "text", "type": "richText"}
      ]},
      {"blockRef": "cta"}
    ]}
  ]
}
```

Each row says which block type it is:

```json
{"title": "Home", "layout": [
  {"blockType": "hero", "heading": "Welcome"},
  {"blockType": "cta", "label": "Get started", "href": "/start"}
]}
```

Every row gets an `id` and keeps it. Lists are replaced whole, so to change one block on a long page, send the whole `layout` back with its `id`s. `minRows` and `maxRows` set how few and how many rows the field takes. Change a shared block and every schema that uses it changes too, with renames carrying the data across. Shared blocks can use other shared blocks, but not in a loop, and you can't delete one while a schema still names it: the 409 says which.

Field rules work inside blocks, and inside rich text's block nodes, exactly as they do in groups and lists. Each row answers to its own block type's rules, so a `secret` that only Editors read in a `hero` row stays readable in a `quote` row with no rule on it. Filters go by path without the block type: `where[layout.heading][equals]=Welcome` searches every row that has a `heading`. `/api/access` lists `layout.heading` the same way, and where block types disagree it answers with what all of them allow.

**What rich text holds.** Paragraphs, headings, bullet, numbered and task lists, quotes, code blocks, tables, horizontal rules and hard breaks; bold, italic, underline, strikethrough, subscript, superscript, inline code and links. A `relationship` node points at a document, a `block` node holds a row of any block type the field lists, and an `upload` node puts an image or a file in the flow ([below](#uploads-and-the-media-library)). It's stored as a JSON tree:

```json
{"type": "doc", "content": [
  {"type": "paragraph", "content": [
    {"type": "text", "text": "Takes "},
    {"type": "text", "text": "two", "marks": [{"type": "bold"}]},
    {"type": "text", "text": " minutes."}
  ]}
]}
```

`features` narrows what a field allows (`bold`, `italic`, `underline`, `strike`, `subscript`, `superscript`, `code`, `link`, `heading`, `bulletList`, `orderedList`, `taskList`, `blockquote`, `horizontalRule`, `hardBreak`, `table`, `codeBlock`, `relationship`, `block`, `upload`). Leave it out and everything's allowed. Paragraphs and plain text always are.

`relationTo` says which collections links and relationship nodes may point at. A link is either an `href` or a document, `{"doc": {"relationTo": "pages", "value": "<id>"}}`, and `"newTab": true` opens it in a new tab.

An `href` has to start with `http://`, `https://`, `mailto:`, `tel:`, `/` or `#`, in any case, so `JavaScript:` and `//evil.example` are refused.

One value nests at most 32 levels deep and holds at most 50,000 nodes, counting the rich text inside its block nodes. Anything else comes back as a 422 naming the node, such as `body.content.3.marks.0.attrs.href`.

Rich text can only be filtered on whether it's there: `where[body][exists]=true`. Nothing inside it can be named in a filter, and it can't be sorted on.

Removing a block type, or taking a feature off a field, while documents still use it works like dropping a select option. You get a 409 with a preview that counts the documents that won't validate, with examples, and the change only goes through when you send it again with `"confirm": true`. Stored text is never rewritten behind your back. A row of a removed block type reads back as its `id` and `blockType` alone, to everyone. When you narrow `features`, drop the settings the shorter list can't use: `blocks` needs `block` in the list, and `relationTo` needs `link` or `relationship`. Otherwise the save is refused.

**Writing Markdown.** Send `{"format": "markdown", "value": "..."}` in place of the JSON tree, on collections, globals and users alike, and it's stored as rich text:

```json
{"title": "Clean up", "body": {"format": "markdown", "value": "## Before you start\n\nBack up first. The [install guide](doc:pages/install) has the steps.\n\n:::callout{kind=\"warning\"}\nThis empties the **bin**.\n:::\n\n::cta{label=\"Get started\" href=\"/start\"}\n\n- [x] Read the guide\n- [ ] Run <u>migrate</u>\n"}}
```

That's GitHub-flavoured Markdown (tables, `~~strikethrough~~`, task lists) plus a few extensions, which are also what `?format=markdown` writes:

- `[text](doc:pages/install)` links to the `pages` document whose slug is `install`. You can only name documents you can read; anything else gets the same 422 as a slug that doesn't exist. One write names at most 1,000 documents this way.
- `::ref{collection="pages" slug="install"}` on its own line is a relationship node.
- `::cta{label="Get started" href="/start"}` is a block node. Numbers and checkboxes read as you'd expect (`start="30"` is 30), and a `json` field's value is written as JSON.
- `:::callout{kind="warning"}`, a block of Markdown, then `:::` puts that Markdown in the block's rich text field. It works when the block type has exactly one. Nest one inside another by giving the outer one more colons: `::::callout` around `:::callout`.
- `![](media:media/<id>)` on its own line is an upload node, or `media:<id>` when the field takes files from one collection. A node with fields is `::media:media/<id>{caption="Taken at dawn"}`, and one whose fields hold rich text takes a body, `:::media:media/<id>{…}` to `:::`. Only files already in TachyonCMS can be named, so an image pointing at a URL is refused.
- `<u>…</u>` is underline and `<br>` (or `<br/>`, `<br />`) is a hard break. That's all the HTML there is.

Markdown that doesn't fit is refused with a 422 and the line it's on, never half-converted: `line 3: raw HTML isn't allowed; the only tags are <u>…</u> and <br>`, or ``line 3: unknown directive `:::aside` ``. A value can be up to 1 MiB, a numbered list starts at 1,000,000 at most, a NUL character is refused anywhere, and so is a directive straight after a task box (`- [ ] ::cta{…}`). Some things have no Markdown at all: subscript and superscript come out as plain text, and cell spans and `newTab` are dropped.

Markdown can't say everything JSON can, so a few things change on the way through. Each one is deliberate:

- A table cell holding several blocks, or one block that isn't a paragraph, becomes one paragraph, with `<br>` between the blocks.
- Marks come back in a fixed order, and neighbouring text with the same marks becomes one text node.
- Code blocks end their lines with `\n`, never `\r\n` or `\r`.
- An empty paragraph beside other blocks is dropped.
- A numbered list's `"start": 1` and a block node's empty `fields` aren't written.
- A table without a header row gets its first row as the header.
- A task item with no `checked` comes back unchecked.
- An image's alt text comes from its file's `alt` field, so what you write between the brackets is dropped.
- A table cell holding only an upload node keeps the image and drops the node's fields. Next to other blocks, it becomes its alt text.

**Reading it back.** Ask for `?format=html`, `markdown` or `text` on any read of a collection or a global, single or list, and every rich text field comes back as a string, in populated and joined documents too. JSON is the default. Users read the same way, one or a page of them. Here are two pieces of what `?format=html` makes of that body:

```html
<p>Back up first. The <a href="/install">install guide</a> has the steps.</p>
<div data-block="cta" data-href="/start" data-label="Get started"></div>
```

A link to a document goes to its collection's `url`, here `/{slug}`; without one, it's the link text alone. So is a link whose `url` would fill in a `.` or `..` segment, from a title of `..` say, since that would send it up a level instead of to the document. A `url` with a `.` or `..` segment of its own, like `/blog/../{slug}`, is refused when you save the schema. Block fields become `data-*` attributes (`ctaLabel` is `data-cta-label`), and anything that isn't a plain value is written as JSON. A relationship node is a `<div data-relationship>` around the linked document's first text field. Text is escaped, every `href` is checked again on the way out, and `newTab` links get `target="_blank" rel="noopener noreferrer"`. As `text`, you get the words alone, the rich text inside block nodes included.

What you can't read stays hidden in every format. A field you can't read isn't there, inside block nodes included. A link to a document you can't read is its text alone, and a relationship node pointing at one is left out entirely. In JSON both stay as bare IDs, whatever the `depth`.

So what happens when you send that Markdown back? Nothing you couldn't see is lost. A link, relationship node or upload node you couldn't read goes back behind the block it followed in your read. That block is found by what it says, not where it sits, so a new line at the top or a deleted intro moves nothing out of place. Fix a typo in the block itself and it still stays put: a block you changed is counted on from the nearest one you left alone. If the block is gone, the node takes the place of whatever is there now, and it goes last when your text is shorter. One inside a list item or quote you removed lands just after where that was. One inside a block node's text travels with that block node, so deleting the block deletes it. A hidden link goes back on its words if they're still there, near where they were. Delete a row from a list and its hidden content goes with it, while the rows you kept hold on to theirs, as long as the other values you can see in them tell them apart. And a node to a collection the field no longer links to is dropped, as if it had never been there. None of it is a tell. The status and any errors are what you would get if those things had never been there, and your next Markdown read looks the same either way. Someone who can read everything gets what they sent, as before, except that a link to a document that has since gone is kept too: gone and hidden have to look alike.

### Drafts, versions and publishing

Without drafts, saving is publishing. Fix a typo in a live post and the fix is live; start a new one and the half-written version is out there too. Turn on `versions` and each document keeps two copies instead: the published one everyone reads, and a draft that only the people who may read drafts ever see. Edit the draft as often as you like. Nothing changes on the site until someone publishes it. Even `updatedAt` keeps quiet: a published read shows when the published copy last changed, so nobody reading the site can tell a draft is moving.

```json
{
  "slug": "posts",
  "versions": {"drafts": {"autosave": {"interval": 2000}}, "maxVersions": 50},
  "fields": [{"name": "title", "type": "text", "required": true}]
}
```

`"versions": true` keeps history and nothing more: every update goes live, and every update is recorded. `"drafts": true` adds the draft copy. The `autosave` form also allows `PATCH ?autosave=true`, which saves the draft without recording a version, so an editor that saves every couple of seconds doesn't bury your history; `interval` is kept with the schema, in milliseconds, for that editor to use. `maxVersions` is how many versions each document keeps, oldest dropped first. It's 100 unless you say otherwise, and 0 keeps every one. Globals take the same option.

Sending the same document twice records two versions, because every update counts. Add `?skipUnchanged=true` to a `PATCH` and a save that changes nothing writes nothing: you get the stored document back with a `200`, no new version, and `updatedAt` left alone. Blocks you send without an `id`, in a blocks field or in rich text, keep the stored ids by position. A file upload or an image edit always writes, and so does a patch that names a field you can't read. Collections and globals both take it.

Publishing makes the whole draft live, including an edit someone else made after you last looked. To publish only what you meant to, give `POST …/publish` a JSON body:

- `updatedAt`: the draft's `updatedAt` as you read it. If the draft changed since, you get a `409` and nothing goes live.
- `onlyFields`: the fields you changed. If the draft differs from the live copy anywhere else, you get a `409` whose `fields` lists those fields. A field you can't read is never named and always blocks: when nothing you can read holds the publish back, the `409` says only that something you can't read changed (`hidden: true`), never what or how many. A group holding a subfield you can't read is checked one subfield at a time, so a change to one you can read is named by its path. A file replaced in the draft counts as a change to its built-in fields. Inside a group, name one subfield by its path, `seo.title`, and the rest of the group is checked one field at a time.
- `skipUnchanged`: `true` publishes nothing when the draft and the live copy already match. It never skips for a caller who can't read every field, since a skip would tell them a hidden field matches.

With no body, publishing works as it always has. Collections and globals both take it. Each refusal a script can act on carries a `code`, so you never match on the message: `stale`, `outside` (with `hidden`, true when only fields you can't read hold it back; never a count) and `missing-link`.

#### Writing a draft

In a collection with drafts, every create and update writes the draft. `required` waits until you publish, so a post without a title yet still saves; every other check runs as usual. You get the draft back. Its `status` tells you whether anything is live, not what the draft holds: `draft` until the first publish, then `published` until you unpublish, however far the draft has moved on.

Reads stay on what's published. `GET /api/posts` never shows a draft, and neither does `GET /api/posts/{id}`. Add `?draft=true` to a list, a single read or a global to read drafts instead. That list holds the documents whose drafts you may read, which for an Author means their own. Links follow along: each linked document shows as its draft where you may read that draft, and as what's published where you may not. Populated links, virtual fields, joins, filters through relationships and `?format=` all work this way. Ask for drafts where there are none and it's a 400. Ask without the right to read them and it's a 403, or a 401 if you aren't signed in.

#### Publishing

```bash
curl -X POST localhost:3000/api/posts/$ID/publish -H "authorization: Bearer $TOKEN"
curl -X POST localhost:3000/api/posts/$ID/unpublish -H "authorization: Bearer $TOKEN"
```

Publishing copies the draft over what's live, and this is where the full validation happens. A missing required field is a 422 naming its path, and every link has to point at a published document you can read. Unique values are only compared between published copies, so two drafts can share a slug; the clash turns up when you publish the second, as a 422 at the field. That leaves two drafts that link each other stuck, each waiting for the other, so `POST /api/publish-batch` publishes up to 100 drafts together, all or none, and a link between them counts as live. Unpublishing takes a document off the site and leaves its draft as it was. Unpublishing something that was never published is a 409. A global publishes at `/api/globals/{slug}/publish`.

A published copy carries `publishedAt`. That makes it a reserved name in collections with drafts: a schema that turns drafts on while it has a top-level `publishedAt` field of its own gets a 422 naming it. Collections without drafts keep any `publishedAt` field they already had.

#### Scheduling

Want the post out at nine on Monday and gone at the end of the month?

```bash
curl -X PUT localhost:3000/api/posts/$ID/schedule \
  -H "authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' \
  -d '{"publishAt": "2026-12-07T09:00:00Z", "unpublishAt": "2026-12-31T23:59:00Z"}'
```

Each side takes an RFC 3339 time within the next 10 years. Leave one out and it stays as it was; send `null` and it's cancelled. `GET` on the same path shows what's pending, and `DELETE` cancels both. What a scheduled publish ships is the draft as it stood when you scheduled it, so edits made since then wait for the next publish. A new time replaces the old one, and trashing the document cancels both. Globals schedule at `/api/globals/{slug}/schedule`. While a publish or unpublish is pending, list and single reads carry `_scheduled: {publishAt?, unpublishAt?}` for anyone who may read the draft, and `sort=_publishAt` puts the soonest first.

Workers inside the server run the schedules, two unless you set `workers` under `[jobs]` in `tachyon.toml` (`TACHYON_JOBS__WORKERS`). 0 turns them off. The most you can run is 16. Each worker can hold three database connections while it changes a schema, and requests need one more, so the pool needs `3 * workers + 1` connections at least. It has 10 unless you set `database_pool` (3 to 1000) at the top of `tachyon.toml` (`TACHYON_DATABASE_POOL`), and the server holds one connection more than that for the schema listener, so leave Postgres room for it. That's enough for 3 workers, and 16 take 49. The server won't start with more workers than its pool can hold, and the error tells you the pool size you'd need. `schema_inline_rows` (2000, `TACHYON_JOBS__SCHEMA_INLINE_ROWS`) is how many rows a schema change may scan inside its request before it becomes a job. A very large value keeps every change inline, so big changes hold the request open. Schema changes saved inside a request share what's left over, two connections each, so with the defaults one runs at a time. An index that a saved change leaves to be built in the background takes one connection more while it waits its turn, so on a pool cut down to the minimum, requests can wait behind it. Another that can't start within 5 seconds gets a 409 asking you to try again in a moment. When a job's time comes, it checks again that whoever scheduled it still may. If they've been removed or lost the right, the job fails and isn't retried. A schedule made with an API key runs only while that exact key is live and still belongs to the same user, so rotating or revoking the key fails everything it scheduled. That's deliberate. A key usually gets rotated because it leaked, and nothing it queued should fire afterwards. Schedule again with the new key. Finished jobs, whether they ran, failed or were cancelled, stay in the `jobs` table so you can see what happened: 30 days for those that ran or were cancelled, 90 for those that failed. `keep_finished_days` and `keep_failed_days` under `[jobs]` (1 to 3650, `TACHYON_JOBS__KEEP_FINISHED_DAYS`, `TACHYON_JOBS__KEEP_FAILED_DAYS`) change them. After that, the workers clear them away as they go, so a server running with `workers = 0` leaves them be.

#### History

Every publish records a version, and so does every draft save that isn't an autosave. With `versions` on and drafts off, every update records one.

- `GET /api/posts/{id}/versions` lists them, newest first, without their data. Each says who made it, as `createdByName`, with `createdByGone: true` when that account has since been deleted. Page with `limit` and `page`, and add `count=true` for `totalDocs`.
- `GET /api/posts/{id}/versions/{vid}` shows one. Links stay IDs, and fields you can't read aren't there.
- `GET /api/posts/{id}/diff?from={vid}&to=draft` compares any two of a version ID, `draft` and `published`, field by field. Each change has a `path` (`seo.title`, `layout.1.heading`), an `op` (`added`, `removed` or `changed`) and the value `before` and `after`. List and block rows are matched by their `id`, so a row that only moved shows as a change of order, not as everything after it changing.
- `POST /api/posts/{id}/versions/{vid}/restore` writes a version back into the draft (into what's live, without drafts). It never publishes, and a field you may not change keeps its current value.

Globals have the same routes under `/api/globals/{slug}`.

History is data too, so the schema guards it. Removing `versions`, or lowering `maxVersions` below what documents already hold, deletes versions: it's a 409 with a preview and goes through when you send it again with `"confirm": true`. Turning drafts off is refused with a 409 while any document, trashed ones included, has a draft that isn't what's published. There's no `confirm` for that one, because the only ways through are publishing work nobody reviewed or throwing it away. The message says how many documents are in the way; publish or delete them first. Once drafts do go, so does anything scheduled to publish or unpublish in that collection: with no draft left, there's nothing for it to ship.

#### The trash

A deleted document has always been kept, out of every read. Now you can see it and act on it.

- `GET /api/posts/trash` lists it, most recently deleted first, each document with `deletedAt`. It takes `limit`, `page`, `count`, `where`, `sort` and `select`. `sort=deletedAt` means when it was deleted, even when your schema has a field with that name.
- `GET /api/posts/trash/{id}` reads one, so you can check it before you bring it back.
- `POST /api/posts/trash/{id}/restore` brings one back. It has to validate against the schema as it is today, its unique values have to be free, and every link has to reach a document that's there and that you can read. Anything else is a 422; in a collection with drafts, each error says whether it's about the draft or the published copy.
- `DELETE /api/posts/trash/{id}` deletes one for good, with its history. `DELETE /api/posts/trash` empties everything you may delete and tells you how many went: `{"deleted": 3}`.

All of it takes the `delete` right, so an Author sees, restores and empties only what they created. A collection you can't read at all is a 403. Globals have no trash, and `users` isn't in it yet.

Left alone, the trash keeps everything until someone empties it. Set `empty_after_days` under `[trash]` in `tachyon.toml` (`TACHYON_TRASH__EMPTY_AFTER_DAYS`, up to 36500) and the hourly sweep deletes for good whatever has sat there longer than that. Nothing goes at startup, but the first sweep after you turn it on takes everything already past the limit. A document that something still links to stays, and the log says so each hour.

#### Who may do what

Drafts come with three more rights:

| Right | Admin, Editor | Author | Viewer, signed out |
|---|---|---|---|
| `readDrafts` | every document | their own | no |
| `readVersions` | every document | their own | no |
| `publish` | every document | no | no |

An Author's "own" means documents they created, which no global is. Each right takes a rule in `access`, exactly as `read` does, on collections and globals: `"readDrafts": {"role": ["editor", "reviewer"]}`. The read rule still applies on top, so a draft you may read is one both rules let through. A version that was a draft needs `readDrafts` as well as `readVersions`. History also goes by the copy you can read. Without `readDrafts`, you see a document's versions only when you can read what's published of it, so a post that was never published has no history for you. Publishing, unpublishing and scheduling take `publish`; seeing a schedule takes `readDrafts`.

Since every write to a collection with drafts lands on the draft, changing or deleting a document needs `readDrafts` as well as `update` or `delete`. Creating one doesn't, though if you can't read the draft you just made, the answer holds only its `id`. If you can read what's published but not the draft, a write is a 403: you already know the document exists. If you can read neither, it's a 404, like any document you can't read.

API keys have a third kind of scope. `posts:read` reads what's published and nothing else. `posts:write` adds drafts, versions, restoring and the trash, but it can't publish. That takes `posts:publish` (or `*:publish`, or `admin`), which can publish, unpublish and schedule, and nothing more: no reading, no writing. It checks what it publishes with its owner's rights, and its answers hold only the document's `id`. A deploy script that only ever presses the button is what it's for. Then there's `posts:read:drafts` (or `*:read:drafts`), which reads drafts as well as what's published. That covers what comes with a draft, too: its files, its schedule, and the diff between it and what's published. Nothing past that, though: no versions, no writes. Give it to your site's server so it can show previews without holding a key that could change anything. Last, `posts:share` (or `*:share`) reads drafts the same way and makes [share links](#share-links) for them, if its owner may publish.

`GET /api/access` answers `readDrafts` and `publish` for each collection and global with drafts, and `readVersions` for each with versions, as `true`, `false` or `"conditional"`, like every other answer there. Its `update` and `delete` follow the draft rule too. Where you can't read the drafts, they're `false`. Where a `readDrafts` rule lets only some through, or you may read only your own, they're `"conditional"`.

#### Live preview

> This is the server half, share links and the front-end packages. The admin shipped in v0.5.0 without its preview pane, which comes later ([#285](https://github.com/tachyon-cms/tachyoncms/issues/285)), and so do the helpers for your site's preview route.

A draft is only half reviewed until you've seen it on the page. Tell the schema where a document lives on your site, and the server will hand the admin a link to it:

```json
"admin": {
  "preview": {
    "url": "/preview/{collection}/{id}",
    "shareUrl": "/blog/{slug}?id={id}#token={token}"
  },
  "livePreview": {
    "url": "/{slug}",
    "breakpoints": [{"name": "mobile", "label": "Mobile", "width": 375, "height": 667}]
  }
}
```

Templates are paths, never full addresses. The site they open on comes from the server's config, so one schema works in development, staging and production:

```toml
[live_preview]
site_url = "https://www.example.com"   # a path is kept: https://example.com/site works too
```

One `site_url` serves every collection on a server. `[live_preview]` can also hold a default `url` and `breakpoints` for the `collections` and `globals` it lists, and a schema's own `livePreview` wins key by key. List a slug that doesn't exist and the server starts anyway, with a warning: the defaults apply once you make it.

A placeholder is `{id}`, `{collection}`, `{locale}` (empty until localization arrives), `{token}` (in `preview.shareUrl` only, for [share links](#share-links)) or a top-level text or slug field. Each value is percent-encoded as one segment, so `about/team` becomes `about%2Fteam`. A value that would fill in as `.` or `..`, on its own or next to a dot or another placeholder, gives no URL at all, since a browser would read it as a step up the path. `{collection}` and `{locale}` always mean the slug and the locale, so a template can't use them in a collection with a field of that name; rename the field to put it in a URL.

The schema is refused when you save it if a template doesn't start with `/`, leaves a `{` open, holds a space, a control character or `\`, or has a `.` or `..` segment, and so is `{token}` anywhere but `shareUrl`. In `preview.url` the 422 says why: Preview hands its token to your site by `postMessage`, never in a URL. A schema saved before that rule still loads. Its `{token}` fills with nothing, so `preview` comes back `null`, and the server warns once at startup for each collection or global, by name. Breakpoints come 1 to 20 at a time, each with a unique `name`, a `label`, and a `width` and `height` from 1 to 10000 pixels.

`POST /api/posts/{id}/preview` (or `/api/globals/{slug}/preview`) answers with the filled URLs, from the draft:

```json
{"preview": "https://www.example.com/preview/posts/0196f0b2-...",
 "livePreview": {"url": "https://www.example.com/hello", "breakpoints": [...],
                 "token": "tcp_...", "expiresAt": "2026-12-01T17:10:00Z"}}
```

A URL whose placeholder has no value is `null`, and so is a default naming a field this collection doesn't have. Only someone signed in may ask, and only for a draft they can read (what's published, in a collection without drafts). An API key gets a 403, and a preview token the 404 below. Without a `site_url` it's a 409.

Your site can't read a draft on its own. So ask with `{"previewToken": true}` as the body, and the answer carries a token that can:

```json
{"preview": "https://www.example.com/preview/posts/0196f0b2-...",
 "previewToken": {"token": "tcp_...", "expiresAt": "2026-12-01T17:05:00Z"}}
```

That's all it holds, and it mints no live preview token. Leave `previewToken` out and no read token is minted. Only the live preview token is, and only when there's a live preview URL to use it with. `previewToken` is `null` when there's no preview URL to use it with, and asking for it with `rotate` is a 400.

The token never goes in a URL. Whoever asked for it opens `preview` in a new window and hands the token over by `postMessage`, which is what the admin's Preview button will do once the preview pane lands ([#285](https://github.com/tachyon-cms/tachyoncms/issues/285)). A URL gets forwarded, pasted into chat and kept in history and logs; a message to one window doesn't. Your preview page passes it to your server, which reads the draft with it:

```bash
curl 'localhost:3000/api/posts/0196f0b2-...?draft=true&depth=1' \
  -H "authorization: Bearer tcp_..."
```

That's the whole of it: a `GET` of that document (or that global), at the ID it was minted for, with `draft` and `depth`. Join fields come back unfilled, since the pages that link to this one aren't the token's to read. Another document, a list, a write, or any other query parameter (`select`, `populate`, `joins`, `format` and the rest) gets the same 404 as a document that isn't there, so a token can't even tell you which routes exist. It lasts five minutes, so have your preview route spend it straight away: read the draft once to check the editor may see it, set your own draft-mode cookie, and redirect. After that, your server reads drafts with its own `posts:read:drafts` key. Trade only `tcp_` tokens this way, and have the route build its own request to the server rather than pass the visitor's headers along. [Share links](#share-links) are why.

Mind `depth`, though. It fills in what the document links to, drafts included, and it reads them with your rights, not the site's, so a field only you may see comes back too. Leave it out and you get the default depth. A link can leak, so pass `depth=0` on that check read unless you need the linked documents. And the file URLs in a populated answer are a 404 for the token, so fetch draft files with your server's `read:drafts` key instead.

`livePreview.token` is a second kind, for live preview's own route, below. It reaches nothing else, and it lasts ten minutes. Send `{"rotate": true}` as the body and the answer is just a fresh one, `{"livePreview": {"token": "tcp_...", "expiresAt": "..."}}`. It's `null` when there's no URL to use it with, and so is the rotate answer's `livePreview`: `{"livePreview": null}`.

What makes live preview live is that your site redraws as you type, before you've saved anything. So it sends the form's unsaved values, and gets back the document as it would read after a save:

```bash
curl -X POST localhost:3000/api/posts/0196f0b2-.../live-preview \
  -H "authorization: Bearer tcp_..." \
  -H 'content-type: application/json' \
  -d '{"data": {"title": "Not saved yet", "author": "0196f0b3-..."}, "depth": 1}'
```

(`/api/globals/{slug}/live-preview` for a global.) Each top-level field in `data` replaces the draft's, a `null` clears it, and anything you leave out keeps what's stored. Nothing is saved: no draft, no version, no job. The answer is read the way `GET ?draft=true` reads it, populated to `depth` (0 to 5, default 1) with the rights of whoever minted the token, so a field you can't read stays hidden even if `data` sends it. Join fields come back unfilled for a token, as they do for a read token. And the file URLs in a populated answer are a 404 for the populate token, as they are for the read token. Public files load fine in an `<img>`; for the rest, fetch them with your site's own `read:drafts` key, or give them a public URL.

`data` is read leniently, since half-typed forms are the normal case here. A key that names no field is dropped, and so is a value of the wrong type (never converted: `"2"` for a number is dropped, not read as 2), a link a save would refuse (not a document ID, a document you can't read, one in another collection, or one the field's `filterOptions` rules out), rich text a save would refuse, and a field you aren't allowed to change. Every link populates its own copy of what it points at, so `data` can add 1,000 links at most: a field that would take it past that is dropped too. And an answer that would copy in more than 32 MiB, links, joins and virtual fields together, is a 400, as for any read; ask for a lower `depth`, or leave out the links that fill it. Each dropped field keeps its stored value. The server's own fields always come from storage: `id`, `createdAt`, `updatedAt`, `status`, and on uploads the file's `filename`, `mimeType`, `filesize`, `width`, `height`, `sizes`, `url`s and focal point. The body itself is checked strictly: `data` must be an object, `depth` a whole number, no other key, no query parameters, and no more than 10 MiB, as for any write.

The caller is the `populate` token for this document, or someone signed in who may read its draft. An API key gets a 403, and the token gets the 404 anywhere else. Without a `site_url` it's a 409, after the 404 for a document you can't read.

Your site calls this from the browser, so these two routes, and only these, answer CORS for the origin of `site_url`. A preflight from there gets `Access-Control-Allow-Methods: POST`, `Access-Control-Allow-Headers: authorization, content-type` and `Access-Control-Max-Age: 600`, and every answer to it carries `Access-Control-Allow-Origin`, errors included (a 429 and a busy server's 503 too, with `Access-Control-Expose-Headers: Retry-After`), so your page can read a 401 and wait for the next token, or read how long to back off. There's never `Access-Control-Allow-Credentials`: the token is the credential, and cookies don't ride along. So call with the token, never with cookies, and don't add `site_url`'s origin to `allowed_origins` to quiet a cookie call's 403: that would let your site make every cookie-signed write in the API. Any other origin gets no CORS headers at all. A populate token can read whatever its minter can, so it travels by `postMessage`, never in a URL.

A token belongs to the session that asked for it. Sign out, end that session, leave it idle too long, change your password or have your account deleted, and its tokens stop working. They read with your rights as they are at that moment, too, so losing `readDrafts` stops them at once. Only a hash of each one is stored. Share links are the exception: they outlive the session on purpose.

##### Share links

Some of the people who need to see a draft have no account: the client signing off a landing page, the freelancer checking their piece before it goes out. A share link shows them that one draft, for as long as you pick, and nothing else:

```bash
curl -X POST localhost:3000/api/posts/0196f0b2-.../share \
  -H "authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' \
  -d '{"expiresIn": 604800, "note": "for the freelancer"}'
```

```json
{"id": "0196f0c4-...", "url": "https://www.example.com/blog/hello?id=0196f0b2-...#token=tcl_...",
 "token": "tcl_...", "expiresAt": "2026-12-09T17:00:00Z", "note": "for the freelancer"}
```

(`/api/globals/{slug}/share` for a global.) `expiresIn` is in seconds, a whole number from 60 to 604800 (7 days), and 15 minutes if you leave it out. `note` is up to 200 characters for telling your links apart. Other people read it, so control characters, bidi controls and line separators are refused, and it never goes in the URL. Sending `null` for either is the same as leaving it out. `url` is your `shareUrl` filled in, or `null` when there's no `shareUrl` or it has no `{token}`. It's never `preview.url`, which leads to a route that trades tokens. Put the token after a `#`, as above, and it stays out of your site's access logs; your page's script then hands it to your server.

Minting takes the right to publish that document, since whoever decides what goes live should decide who sees it early. An Editor can. An Author gets a 403, even on their own draft, until a `publish` rule gives them the right. A document whose draft you can't read is a 404, as if it weren't there; a global's is a 403, since a global's existence is no secret. A collection or global without drafts has nothing to show before it's published, so that's a 400, and `users` and `folders` have no share route at all: a 404, whoever asks. You can hold 200 live links; the 201st is a 409 asking you to revoke some. Nothing old is pushed out to make room, because somebody is holding it.

Your site reads the draft from its server, as with a preview token, plus one header:

```bash
curl 'localhost:3000/api/posts/0196f0b2-...?draft=true' \
  -H "authorization: Bearer tcl_..." \
  -H 'tachyon-share: 1'
```

Without `Tachyon-Share: 1`, that's a 404, and so is `0`, an empty value, `true` or the header twice. The header is there for preview routes written before share links. Hand one of those a `tcl_` token and its check read, sent without the header, gets a 404, so it sets no cookie whatever else it checks. It's also why a preview route must never forward the visitor's own headers.

What the link shows is the draft as it is now, not a copy from when you minted it, so the reviewer sees every save. What the draft links to comes back as published, never as a draft, and one that was never published comes back as its bare ID, the way a link you can't read does. `depth` stops at 1: ask for 5 and you get 1, so one template serves both kinds of token. It reads with your rights at each request, narrowed by your key's scopes if a key minted it. Everything else is the same 404: another document, a list, live preview's route, the file route, any other query parameter. Files load as they would for anyone without an account, so public media shows and the rest doesn't.

A link ends at once when:

- it expires, or you revoke it;
- you're deleted, change your password or email or have them changed for you, or your role changes, up or down (changing it back doesn't revive the link);
- the key that minted it is revoked, rotated or expires, and a key with a day left can't mint a week: `expiresAt` is the key's own end;
- the document is trashed, deleted or unpublished, and restoring it from the trash brings no link back.

Losing `read`, `readDrafts` or the right to publish through a rule or role edit is checked at every request instead. The link gets the 404 straight away and works again if the right comes back before it ends. A mint that races any of these is refused, or its link is deleted with the rest, with two exceptions that change nothing. A mint that waits on an unpublish lands just after it, and its link works, as one minted a moment later would. And a mint that races your own deletion leaves a row that never reads.

Signing out doesn't end a share link. A week-long link that died when you closed your laptop would be no use, so share links belong to no session, and ending every session you have leaves them working. If an account is compromised, reset its password: that ends its sessions, keys and share links together.

`DELETE /api/posts/{id}/share/{shareId}` revokes one link (204), and `DELETE /api/posts/{id}/share` every one you can reach on the document, answering `{"revoked": 3}`. Globals use `/api/globals/{slug}/share`. You reach your own links, and someone with the right to publish the document reaches everyone's. A link that isn't on this document, or isn't yours to revoke, is a 404, and so is either route on a document you can't read. Turning a collection's drafts off refuses its links but doesn't strand them: you can still revoke your own, and an Admin can revoke everyone's. Revoking all leaves the editors' own preview tokens alone.

`GET /api/posts/{id}/share` (or `/api/globals/{slug}/share`) lists the document's live links, the same ones a revoke on it reaches: your own, or everyone's if you may publish the document. To see your own links across every document, call `GET /api/auth/shares`:

```json
{"docs": [{"id": "0196f0c4-...", "prefix": "...", "collection": "posts",
           "document": "0196f0b2-...", "createdBy": {"id": "0196e8a0-...", "email": "you@example.com"},
           "createdAt": "2026-12-02T17:00:00Z", "expiresAt": "2026-12-09T17:00:00Z",
           "note": "for the freelancer", "viaKey": false}],
 "totalDocs": 1, "limit": 100, "page": 1}
```

`collection` and `document` appear only in this list; for a global they're its slug and its own ID. Lists are newest first. `limit` is 100 by default and 200 at most, and `page` starts at 1; anything else is a 400, and a page past the end is empty. No list ever holds a token or its hash: the token starts `tcl_{prefix}_`, so `prefix` matches a link to the token you handed out. `createdBy` has an email only when you could read that user at `/api/users/{id}`, and otherwise just the ID. An expired or revoked link drops out of every list. A link stays in yours while a rule edit or drafts going off refuses it, so you can still revoke it.

`DELETE /api/auth/shares/{shareId}` revokes one of your links (204, or 404 if it isn't yours), and `DELETE /api/auth/shares` revokes all of them, answering `{"revoked": 5}`. That count, like a document's, includes expired links, which no list shows. Neither route touches anyone else's links or your preview tokens.

Scripts mint with a `posts:share` key (or `*:share`). It reads drafts as `read:drafts` does and mints, lists and revokes its owner's links, nothing more. On `/api/auth/shares` a key reaches only its owner's links on the collections it may share: a `pages:share` key never sees or revokes a `posts` link. A key with neither a `share` scope nor `admin` gets a 403 there. Its owner still needs the right to publish, so an Editor's key mints and an Author's gets the 403, and the key itself can't publish. A `write` key can't share: a content-push key that leaks shouldn't be able to hand out week-long links, so give a script both scopes if it needs both. An `admin` key can.

##### On your site

Your front-end needs a few lines to listen. Three packages do it:

```bash
npm install @tachyoncms/live-preview-react   # or -vue, or plain @tachyoncms/live-preview
```

In React, hand the hook the page as you rendered it, and it gives you back the page with the unsaved changes in:

```tsx
"use client";
import { useLivePreview } from "@tachyoncms/live-preview-react";

export function Post({ post }: { post: { id: string; title: string } }) {
  const { data } = useLivePreview({ serverURL: "https://cms.example.com", initialData: post, depth: 1 });
  return <h1>{data.title}</h1>;
}
```

Not using a framework? `subscribe` calls you back with each change:

```js
import { subscribe } from "@tachyoncms/live-preview";

subscribe({
  serverURL: "https://cms.example.com",
  depth: 1,
  callback: (post) => { document.querySelector("h1").textContent = post.title; },
});
```

Each change goes through `POST .../live-preview` with the populate token, so what you get back is what reading the draft would give you if it were saved: links populated, read rules applied. Nothing is written and no hooks run, and a value a save would refuse is just left out. Messages count only when they come from `serverURL`'s origin, and from the window that frames or opened your page. `serverURL` is that origin and nothing more; a path prefix for the API goes in `apiRoute`. The token lives in memory, never in a URL or storage. A change that lands before the token waits for it, and an expired token waits for the next one. Once there's a token, typing is debounced, and a newer change cancels the request still out. If your site reads drafts on its own server instead, `RefreshRouteOnSave` (React) calls your `refresh` after each create, save, autosave, publish or delete. Since 0.2.0 of the packages, a `429` or `503` doesn't drop your change: the latest one goes out again once `Retry-After` has passed (5 seconds without one, a minute at most), and the error your `onError` gets carries `retryAfter`.

#### Also changed since v0.7.0

Rate limits and in-flight caps are on, so a form that posts anonymously more than 20 times a minute from one address starts getting `429`s, and a busy server answers `503` with `Retry-After: 1`. A starting server opens its port before it migrates and answers `503` with `Retry-After: 5` until it's ready. The server speaks HTTP/1.1 only, where it used to take h2c as well. Failed jobs are kept 90 days, not 30. `POST /api/auth/logout` with an API key is a `403` where it was a `401`. The `409` for a second setup carries `code: "setup_done"`, and of two setups racing with the right token, one gets the `201` and the other that `409`. A trash restore in a collection with drafts, refused because links point at documents that are gone, now carries `code: "missing-link"`. Reads carry `_scheduled` while something is pending, as [Scheduling](#scheduling) says, so a script that compares whole answers will see it. With several servers on one database, a write that reaches a server before it hears of a schema change made elsewhere now lands, where it used to be a `409`. A server with no database address says how to set one, where it said ``missing field `database_url` ``. Every coded error keeps its `Retry-After`. In the admin, a field's `admin.width` counts only when it's a size the server would accept, so a stored width can't add style rules of its own, and a table whose box has nothing to scroll is no longer a Tab stop.

#### Also changed since v0.6.0

Deleting a user wipes their login, so their email is free for a new account, and the upgrade does the same for users deleted before it. That can't be undone. `PUT /api/admin/roles/{slug}` on a role that doesn't exist is a `404` where it used to create it, and `POST /api/admin/roles` never changes a role that exists, even one another request made a moment before: it's the `409` for a taken slug. A custom role held only by deleted users can be deleted. A `409` for deleting a user that documents link to tells only an Admin whose credential isn't narrowed by key scopes how many. `exists` on a list field reads `[]` as not set, and a stored `null` in a list, rich text or point field as well. Every schema answer carries `labels`, made from the slug where none are stored. New refusal codes, with the statuses and sentences as they were: `current_password`, `email_taken`, `linked`, and `stale` on roles. The [v0.7.0 release notes](https://github.com/tachyon-cms/tachyoncms/releases/tag/v0.7.0) have the rest.

#### Also changed since v0.5.0

A schema `422` says where in the schema you sent the problem is: `errors[].path` reads `fields.3.fields.1.maxLength` where it used to be empty, and link-target refusals moved from `fields.<name>.…` to `fields.<index>.…`. `DELETE /api/admin/collections/{slug}` on a collection or global now deletes it once confirmed, where it used to be refused. A new collection's `schemaVersion` can start above 1, since versions are never reused after a delete. Schema files exported before v0.6.0 lost upload fields' `displayPreview: false`; put it back before applying one. A required field hidden by its `admin.condition` no longer blocks a save, and a group left out of a create has its required fields checked. In a `draft=true` list, a row you got as the published copy because its draft is hidden from you now carries `"_draftHidden": true`; no other row has the key. `PATCH` and `DELETE` on `/api/{collection}/access` and `/api/users/access` answer `405` where they used to answer `404`. The [v0.6.0 release notes](https://github.com/tachyon-cms/tachyoncms/releases/tag/v0.6.0) have the rest.

#### Also changed since v0.4.0

`GET /` and `GET /admin` now redirect to `/admin/`, which belongs to the admin. A `409` with `code: "stale"` says "This document changed since you read it." where it used to talk about the draft, which is why you match on `code` and never the text. The cross-site `403`, a cookie-signed write from an origin that isn't `public_url` or in `allowed_origins`, carries `code: "origin"`, and no other `403` does. Doing it by hand now beats the schedule: publishing a document cancels its pending scheduled publish in the same step, even when `skipUnchanged` finds nothing to write, and unpublishing cancels both sides. `PUT …/schedule` refuses an unpublish due at or before the publish with a `422`, and an unpublish job that finds nothing live finishes as `done` instead of failing. Email addresses with two dots in a row, a dot at the start or end of either part, or a local part over 64 bytes are refused in `email` fields, setup, creating a user and changing a user's email. Sign-in doesn't check, so nobody is locked out, but a document already holding one is refused on its next save until you fix it. And the first save of rich text from the admin can change its stored JSON without changing what a reader sees: runs with the same marks merge, marks can change order, and attributes such as a numbered list's `start` appear. Compare stored rich text byte for byte, or cache HTML by its exact string, and you'll see one change per document. The [v0.5.0 release notes](https://github.com/tachyon-cms/tachyoncms/releases/tag/v0.5.0) have the rest.

#### Also changed since v0.3.0

`GET /api/users/{id}` takes `depth`, `select`, `populate` and `joins` like any other single read now, so with no parameters it populates relationships to depth 1, where v0.3.0 answered IDs. Send `?depth=0` if your code expects IDs. One answer copies in 32 MiB at most, links, joins and virtual fields together, and past that a read is a 400 telling you how to trim it. A create that sends `id` is no longer a 422: the id is ignored, unless [`allow_id_on_create`](#putting-it-online) is on. Changing only a collection's `url` shows in the schema-change preview as `urlChanged`, not `layoutChanged`, and a `url` with a `.` or `..` segment of its own is refused when you save. `"default": "$user.id"` is refused anywhere but a top-level, single relationship to `users` (see [Access rules](#access-rules)); a schema stored with one elsewhere keeps it until you next save it. Tightening a link field's `filterOptions` over documents that no longer fit waits for `"confirm": true`. And after the upgrade a background job hashes every file you'd already stored, which means reading each one once: on a bucket, that's one full download of your media library. It needs a server with `workers` above 0. A number too big for JSON, sent anywhere, is now a 400 naming its field where it used to be a 500, and an upload refused after its file was stored leaves nothing behind.

### Uploads and the media library

Every site has a pile of images somewhere. Covers, screenshots, headshots, a PDF price list that sales keeps asking about. Here they live in collections like the rest of your content, as many as you want, each with its own fields, rules and storage. Add `upload` to a collection and every document in it holds one file:

```bash
curl -X POST localhost:3000/api/admin/collections \
  -H "authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' \
  -d '{"slug": "media", "upload": {
        "mimeTypes": ["image/*"],
        "imageSizes": [{"name": "thumbnail", "width": 400, "height": 300}, {"name": "card", "width": 768}]
      },
      "fields": [{"name": "alt", "type": "text"}]}'

curl -X POST localhost:3000/api/media \
  -H "authorization: Bearer $TOKEN" \
  -F file=@harbour.jpg \
  -F '_data={"alt": "Boats in the harbour at dawn"}'
```

You get the document straight back, with `filename`, `mimeType`, `filesize`, `width`, `height`, a `url` and a `blurhash` for a blurred placeholder. What you don't get yet is `sizes`. Each one reads `null` until a job worker has made it, a second or so later, as a JPEG with AVIF and WebP copies beside it. Resizing a big photo five ways in three formats takes longer than a save should, so we answer first. Need them in the response? Add `?wait=true`.

Every file also carries two SHA-256 hashes, as lowercase hex: `sha256` is the bytes you sent, `storedSha256` the bytes we kept after stripping metadata or cleaning an SVG. They're read-only, and they let you find a file by its bytes: `GET /api/media?where[storedSha256][equals]=<hex>`, or `where[or][0][sha256][equals]=<hex>&where[or][1][storedSha256][equals]=<hex>` to catch either an original or a cleaned copy. Files stored before v0.4.0 get their hashes from a background job after the upgrade. If that job can't read a file's bytes, it gives up and marks the file `hashSkipped: true`, readable wherever `sha256` is, so `where[sha256][exists]=false&where[hashSkipped][exists]=false` lists only the files still waiting.

What happens to the file before it's saved matters more than how fast. Its type is read from its bytes, so `holiday.jpg` that's really a Windows program gets a 415, and executables and scripts are refused everywhere unless a collection says otherwise. Images decode on their own threads under a pixel cap, so a 100-megapixel bomb is turned away before it costs anything. Two decode at once by default, and the rest wait their turn, since each can hold a full `max_pixels` image in memory. A big machine can raise `decodes` under `[uploads]` (1 to 64, `TACHYON_UPLOADS__DECODES`); a small shared one can drop it to 1. Background size jobs take at most `job_decodes` of them (one by default; 1 to `decodes` minus 1, `TACHYON_UPLOADS__JOB_DECODES`), so uploads always keep one of their own, unless `decodes` is 1 and the two take turns. GPS and other EXIF data is stripped unless you keep it, a photo shot sideways is turned upright, and SVGs lose their scripts. Visit an SVG, HTML or XML file the CMS serves and it downloads instead of opening as a page, sandboxed all the same; an `<img>` tag still shows the SVG. Nothing from the request ever becomes a path on disk or a key in a bucket: the server makes those itself.

- **Change it.** A JSON `PATCH` edits fields; the same multipart form to `/api/media/{id}` replaces the file. The old one stays as long as a version or a published copy still holds it, so restoring a version brings its picture back.
- **Crop it.** `{"uploadEdits": {"crop": {"x": 10, "y": 0, "width": 80, "height": 100, "unit": "%"}, "focalPoint": {"x": 40, "y": 50}}}` cuts the stored image and remakes the sizes around the new focal point. `%` values are a share of the width or height, each rounded to the nearest pixel on its own. Coordinates are on the picture as you see it, upright. A moving GIF is cut on every frame. If somebody else changes the file while your crop runs, you get a 409 rather than a muddle.
- **Paste it.** `{"file": {"url": "https://…"}}` fetches it for you. Private, loopback and cloud metadata addresses are refused at every redirect, and an `allowList` narrows it further. An entry without a `port` matches only the default one. `skipSafeFetch` switches the address check off on every hop, and only does so once the host sets `[uploads] allow_skip_safe_fetch`. Keep it to your laptop.
- **Serve it.** `GET /api/media/file/harbour.jpg` checks the same read rules and field rules as the document. A file you can't read is a 404, a draft's file is never public, and an old version's file is never served at all. Public files go out as `public, no-cache` with an ETag, not cached for a year, because a deleted document's filename can be used again. Unlike the rest of the API, files can be framed, so a PDF embeds on your site; `modifyResponseHeaders` can set `X-Frame-Options` back.
- **Link it.** An `upload` field links a post to its cover, with `filterOptions` to say which files fit. In rich text, an `upload` node is a `<picture>` in HTML, offering AVIF and WebP before the original, with its own fields as `data-*` attributes, and `![alt](media:media/<id>)` in Markdown. A field rule on any of a node's fields means whoever can't write that field can't replace text holding such a node either, the same as block nodes.
- **File it.** `"folders": true` gives documents a `folder` from the built-in `folders` collection. A folder that still holds something won't delete unless you say where its contents go, with `?moveContentsTo=<id>` or `root`.

Files go wherever `[storage.<name>]` in `tachyon.toml` says, and `upload.storage` picks one per collection. It's local disk out of the box, and S3, Cloudflare R2, MinIO, Azure and Google Cloud Storage work too. Keys come only from the environment, as `TACHYON_STORAGE__R2__ACCESS_KEY_ID` and friends; write one into the file and the server refuses to start, since config files get committed. A bucket with a `public_url` serves a public collection's files directly, and it too sends an SVG, HTML or XML file as a download. `signed_downloads` hands out short-lived links after the access check, and `client_uploads` lets a browser put a big file straight into the bucket via `POST /api/media/upload-instructions`. Send that `PUT` with every header in the answer's `request.headers`, exactly as given. Most of them are signed into the URL, so the bucket turns away a request that drops or changes one.

A `public_url` can't sit on the CMS's own host, whatever the port, or on a host under it, like `files.cms.example.com`. Cookies don't care about ports, and a host under the CMS's counts as the same site, so an uploaded SVG or HTML file there would run right beside your admin. Use a separate host, such as `https://files.example.com`. The server won't start otherwise.

A bucket stores each file's type and download headers with it. Local disk can't, so when a local storage has a `public_url`, the web server in front of that folder has to add them: `X-Content-Type-Options: nosniff` on every file, and `Content-Disposition: attachment` on anything that isn't an image, video, audio or PDF, the same split a bucket gets. Without them, an uploaded HTML file opens as a page. With nginx:

```nginx
# Images, video, audio and PDFs display; everything else downloads.
map $sent_http_content_type $tachyon_disposition {
    ~^(image|video|audio)/   "";
    ~^application/pdf        "";
    default                  attachment;
}

server {
    server_name files.example.com;
    root /srv/tachyon/uploads;
    add_header X-Content-Type-Options nosniff always;
    add_header Content-Disposition $tachyon_disposition always;
}
```

If your file server can't send those headers, leave `public_url` off the local storage, and the CMS serves the files itself with them.

A few honest limits. On S3 and the stores that speak it, a signed upload URL carries the file's exact length, and on Google Cloud Storage a ceiling, so the bucket itself turns away anything bigger. On S3 that length is exact: the body you put must be the `filesize` you asked instructions for, byte for byte, or the bucket answers 403 (`SignatureDoesNotMatch`) instead of the 413 you'd get when the document is created. Azure's can't carry a size at all. There, an oversize blob sits in `_staging/` until the document is created, which deletes it and refuses the upload with a 413. Wherever the files live, set a size limit and lifecycle rules on the bucket, one for `_staging/` (older versions too, if versioning's on) and one to abort incomplete multipart uploads. Someone who can upload can tell that a filename they guess is taken, though not what holds it. Hiding `filename` with a field rule doesn't hide a file whose `sizes` they can still read. A file that isn't re-encoded keeps whatever its own format can hide inside its data, so set `formatOptions` when you need every image rewritten. Delete a collection that holds uploads and its files go too: the job workers clear them out of storage afterwards. Vercel Blob and Uploadthing will come as plugins. The [uploads](https://docs.tachyoncms.com/uploads) and [storage](https://docs.tachyoncms.com/storage) docs cover the rest, every option included.

### Putting it online

Set `public_url` to the address people use, such as `https://cms.example.com`, and serve it over HTTPS. Set it behind a reverse proxy too, even though the server itself listens on `127.0.0.1`: browser sign-ins compare against it. The server won't start on a public address without it, because browser sign-ins only accept changes coming from that address. Other settings live under `[auth]` in `tachyon.toml` (see `tachyon.example.toml`), or in the environment as `TACHYON_AUTH__SETTING`. A client that stops reading an answer, mid-download say, is cut off after a minute without taking a byte, so it can't hold one of the server's request slots for good; a download that keeps moving at any normal speed is never cut off. Change that with `send_timeout` under `[limits]`, 5s to 1h. A connection also gets 30 seconds to send each request's headers, and is closed after 30 seconds idle between requests. The server speaks HTTP/1.1 only: it no longer accepts h2c (HTTP/2 without TLS), where a stalled reader can't be told apart, so a proxy set up for an `h2c://` upstream must use `http://`. Browsers never spoke h2c to it, and proxies talk HTTP/1.1 upstream by default.


Behind a load balancer, point its checks at the two health routes. Neither takes a token, a rate limit or a cap. `/healthz` answers `200` while the process is up and touches nothing, so it's the liveness check. `/readyz` answers `200` only when the database answers, every migration this binary needs has run and startup is done; otherwise it's a `503` with a `checks` map saying what failed, and never a version, a host or an error's text. The server opens its port before it migrates, and until it's ready every other route answers `503` with `Retry-After: 5`, so a script that starts one should wait for `/readyz`, not the port. `tachyon health` asks a running server the same question and exits 0 when it's ready (`--live` for alive), without reading the config or touching Postgres, and the Docker image's own health check runs `tachyon health --live`. On `SIGTERM` the server fails `/readyz` and keeps serving for `shutdown_delay` under `[server]` (`"0s"` unless you set it, up to `5m`), so give it 5 or 10 seconds behind a balancer. The readiness check holds one Postgres connection of its own, so each server uses `database_pool` plus two.

Limits are on from the first start, counted per client address and shared by every server on the database. Callers who aren't signed in get 20 writes a minute under `/api/` (`anonymous_writes`), and each address 30 bad credentials a minute (`credential_failures`); past either it's a `429` with `code: "rate_limited"` and `Retry-After`. Reads and signed-in callers are never counted. Each server also works on at most 512 requests at once (`max_in_flight`), 384 of them from callers who aren't signed in (`anonymous_in_flight`), so editors keep 128 to themselves even under a flood, and past a cap it's a `503` that never queues. They're all under `[limits]`: a rate takes `"N/min"`, `"N/hour"` or `"off"`, and a cap of `0` turns it off. Behind a proxy, list it in `trusted_proxies`, or every visitor shares the proxy's count; the log tells you when that looks likely.

Any `TACHYON_*` setting can come from a file instead, named by `TACHYON_*_FILE`, the way Docker and Kubernetes hand secrets over: `TACHYON_DATABASE_URL_FILE=/run/secrets/database_url`. The storage credentials and the CLI's `TACHYON_API_KEY` take it too. Set one form, not both. A file that's missing, empty or unreadable stops startup with an error that names the path and never what's in it. And if `database_url` reaches Postgres on another machine without `sslmode=verify-full` or `verify-ca`, the server warns at startup: with no checked certificate, anyone on the path could read what goes over it, password hashes included. It still connects.

Locked out, and you're the only Admin? Fix it from the host, no SQL needed. `tachyon users list` shows every account, its role and any lockout. `tachyon users set-password EMAIL` asks for the new password twice, checks it against the usual rules, then ends every session, clears the lockout and revokes the account's API keys (`--keep-keys` leaves those working). `tachyon users make-admin EMAIL` promotes an account. A password never goes on the command line, each change writes a row to `audit_log`, and the command runs only against a database whose migrations match its own, so use the same version as the server.

Moving content from one server to another? Links only survive the trip if every document keeps its id. Set `allow_id_on_create = true` at the top of `tachyon.toml` (`TACHYON_ALLOW_ID_ON_CREATE`) and a create that sends a UUID `id`, on `POST /api/{collection}` or `POST /api/users`, keeps it. Some ids are never handed out: one in use, one in the trash, a collection's own, the all-zeros and all-`f` UUIDs, and, from v0.4.0 on, any id a deleted document had, since old links may still point at it. A document deleted before the upgrade is retired only if a column such as `created_by` still names it; an id held only inside JSON, like a relationship value, isn't. They all get the same 409, so a caller can't tell which. Leave the setting off and a sent `id` is ignored, where it used to be a 422. Turn it on only where everyone who can create is trusted to pick ids, and that includes signed-out visitors wherever a collection's create rule is public.

## Changing your content types

Fields change. Maybe "title" should have been "headline", or that "summary" field never earned its keep. Change the schema and TachyonCMS carries your documents across:

```bash
curl -X PUT localhost:3000/api/admin/collections/posts \
  -H "authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' \
  -d '{"schema": {"slug": "posts", "fields": [{"name": "headline", "type": "text"}]},
       "renames": {"title": "headline"}}'
```

Renamed fields keep their data. Anything that would delete or retype data comes back first as a preview (what changes, how many documents it touches, which ones won't validate) and only goes through when you send it again with `"confirm": true`. `POST .../posts/preview` shows the same report without changing anything.

In the admin, the builder does all of this for you: `Edit fields` on any list, then `Review and save`, which shows the preview as sentences ("Excerpt is removed. 3 of 12 posts have one; it's deleted from them.") before it saves.

Send the `schemaVersion` you read with a change, and if someone saved the schema since, you get a `409` with `code: "stale"` instead of overwriting their work. Refusals a script acts on carry a `code` (`confirm`, `queued`, `taken`, `drafts`, `duplicates`, `referenced`, `stale`), and a preview's `holding` counts, per changed field, the documents that lose something.

A new filterable field also gets an index, built after the change saves. If another index build is running, on this server or another, the change doesn't wait more than a few seconds for it: it answers as usual with `"indexesPending": true` on the collection, and the index follows in the background. (A change that runs as a `202` job builds its indexes in that job, so its result never carries the flag.) The same flag appears when a build fails; that one is logged, and the next server start tries again. Lists stay correct without the index, only slower.

A request gets 30 seconds. Carrying tens of thousands of documents across can take longer, so past 2,000 rows (set with `schema_inline_rows` under `[jobs]`; that's documents, trashed ones too, and their versions) a change or a preview goes to a job worker instead. So does a change that builds an index, such as a field turning unique or filterable, once the database holds more than 100,000 documents across every collection: the build reads all of them, however small the collection it's for. Creating a collection with a unique or filterable field works the same way past that size: it answers `202` with a `schema_create` job, and the job's `result` is the `201` body once the collection exists. You get `202 Accepted` straight away, with the job in the body and a `Location` header pointing at `GET /api/admin/jobs/{id}`. Poll it. Once `state` reads `done` or `failed`, `result` holds what the request would have said: the same body as the 200, or the `status` and `problem` it would have sent back. While a change runs, writes to that collection's documents wait for it to finish.

Nothing is taken on trust from when you asked. The job checks everything again against the data as it is by then, and refuses what the request would have refused: a change that loses data without `"confirm": true` fails with the 409 and a fresh preview, so you can look before you send it again. One change per schema waits at a time. Send another, large or small, and you'll get a 409 naming the job ahead of it. Somebody has to run that job, too. At least one server needs `workers` above 0 under `[jobs]`, or you can use `schema apply` from the command line, which has no time limit.

Done with a collection or global? `POST /api/admin/collections/{slug}/delete-preview` says what deleting it would take, and `DELETE /api/admin/collections/{slug}?confirm=true` deletes it with its documents, versions and files. It's refused while another content type links to it or reads it. There's no undo, so export first if you might want it back.

Prefer files under version control? Export every content type, edit the JSON, and apply it:

```bash
cargo run -p tachyon -- schema export -o schema.json
cargo run -p tachyon -- schema diff schema.json --rename posts:title=headline
cargo run -p tachyon -- schema apply schema.json --rename posts:title=headline
```

## Pushing and pulling content

Keep posts as Markdown in a repository, and `tachyon content push` puts them on a server. `tachyon content pull` brings a server's content back out as the same files. Both work over HTTP with an API key, so they need no database and no `tachyon.toml`:

```bash
export TACHYON_SERVER=https://cms.example.com
export TACHYON_API_KEY=tcy_...   # write on each collection you push (or *:write)
tachyon content push content --dry-run
tachyon content push content
```

Each folder under `content/` is a collection, and each `.md` or `.json` file in it is one document. Globals go in `globals/`, named by their slug:

```
content/
  posts/hello-world.md     # slug from the file name
  authors/ann.md
  globals/settings.json
```

Front matter keys are field names. The Markdown body goes to the collection's rich text field; where there are several, `_body` in front matter names the one it goes to. A relationship can name a document by slug (`author: ann`), and push looks up its id. Names starting with `.` or `_` are skipped, so `_drafts/` stays local. A `users/` folder is skipped with a note, since passwords can't travel in files; it doesn't fail the push.

Push matches each file to a document by its `id`, then by its slug, and creates the ones it can't find. It compares before it writes, so it sends only the fields that changed. A second push of the same folder writes nothing (with `--publish`, as long as the key can read every field; more on that below). A key you remove from a file leaves the server's value alone; `summary: null` clears it. A file that links a document this run creates waits until that document exists. Two new documents that link to each other are created first without the link, and the link is added after.

Each document gets one line: `+` created, `~` updated with the fields that changed, `=` unchanged. A summary follows. Failures start with `✗` and go to stderr, one line per error, up to 20 for a file and then a count of the rest. A failed file doesn't stop the others.

| Exit code | Meaning |
|---|---|
| 0 | Every file was pushed or already up to date. |
| 1 | A file failed or a publish was refused. The rest went through. |
| 2 | The run stopped: a bad flag or folder, no key, a key missing a right the run needs, or a server it couldn't reach or that refused the key. |

`--dry-run` prints the same lines and writes nothing, and it exits the way the real push would: 1 if a file would fail. `--collection posts` (repeatable) pushes only that folder.

Put an image beside a post and point at it, `![A cat](img/cat.png)` in the body or `cover: img/cat.png` in front matter, and push uploads it to the field's upload collection and links the post to it: `+ upload posts/img/cat.png → media (412 KB)`. The alt text you wrote becomes the new upload's `alt`, where the collection has one. An image goes up once. Push hashes the file and asks the server for an upload with the same bytes first, so the next push, the next post that uses it and a colleague's clone all find the same one. Where a field takes uploads from several collections, a file inside one of those collections' folders goes to that collection, and `--upload-to media` says where the rest go. An upload collection's own folder pushes too: `media/card.png` with a `media/card.png.json` sidecar beside it uploads with the sidecar's fields, and editing the sidecar updates them. Images come only from inside the folder you push, so a path that climbs out, a symlink, or anything under a dot-name or `_`-name fails its file before anything is read. The key needs to read `sha256` and `storedSha256` in the upload collection, or push couldn't find an image again, and it checks that before uploading anything. Links to local files that aren't images, like a PDF, aren't uploaded yet.

Where a collection has drafts, push writes drafts. Add `--publish` and each one goes live after its write, marked `^ publish posts/hello-world`. The key needs to publish and to read drafts there too (`posts:publish` and `posts:read:drafts`, or the same with `*`), since push judges the draft before it publishes it. It checks both before it writes anything, so a missing right stops the run with one line saying which to add.

What it won't do is publish someone else's work. Say an editor fixed a typo in the summary in the admin, and your file doesn't set `summary`. Publishing would ship their unreviewed edit, so push writes your change to the draft, leaves the live copy alone, and tells you why:

```
! posts/intro: not published; the draft and your files differ on summary
```

The same goes for a file that says `_status: draft`, a post somebody scheduled (their date wins), a draft edited while the push ran, and a post linking an author who isn't published yet. Each gets a `!` line, the summary counts it, and the exit code stays 0. Run `--dry-run --publish` first and you get the forecast: `^ publish posts/intro (forecast)`, or the `!` line it expects. Images go live before the posts that use them, and an image an editor has changed waits like any other document. Drafts that link each other go live together, a loop at a time, through `POST /api/publish-batch`. A forecast can still miss what only the server decides.

A `.json` file can carry the live copy too, under `_published`. When that differs from what's live, `--publish` puts it live and keeps the rest of the file as the draft. Only the fields `_published` names go live. If the draft holds someone else's edit anywhere else, nothing changes on the live copy and you're told so:

```
! posts/intro: _published not restored; the draft differs from the published copy outside it (summary)
```

Without `--publish`, you get a note that it wasn't restored.

Give push a key that can read everything it writes. If yours reads a collection, or its drafts, only when a condition holds, push still updates what it can find there but won't create anything new. It couldn't find the new document on the next run, and you'd get another copy every time. With `--publish`, give it every field too. If it can't read one, the server can't treat the document as unchanged, so every push publishes every document again: a `^ publish` line and a new version each time. And an edit in that field holds the publish back without push being able to name it.

### Pulling it back out

`tachyon content pull site` goes the other way: one JSON file per document, in the shape push reads. Pull a folder, push it straight back, and nothing on the server changes. Drafts come with their published copy as `_published`, so pushing them back publishes nothing by accident. A document whose draft your key can't read is skipped and named in a `!` line, so you never get its published copy dressed up as the working one. Globals come with `--globals` or by name, and users only by name.

```bash
tachyon content pull site --markdown --files
```

`--markdown` writes posts you can edit, front matter and a body with links by slug, but only where the Markdown reads back exactly as the server stores it. A post with a superscript, say, is written as JSON, with a line saying why. A collection with several rich text fields comes out as Markdown too: the first that holds something is the body, named in `_body`, and the others go in front matter as Markdown. `--files` downloads the uploads, each with a sidecar, and checks every file against the hash the server stored. Use both and posts link their images by path, so the folder pushes to another server with each file going up once. That covers an image with fields of its own, written `::media:../media/b.png{caption="…"}`, and a field that takes uploads from several collections, where the folder a file sits in says which collection it goes to. Turn on [`allow_id_on_create`](#putting-it-online) there, and every document keeps its id and its links.

Pull doesn't trust the server it reads. It writes nothing outside the folder or through a link, follows a download's redirect only to a public `https` address, and never sends your key to a bucket. Files in the folder it didn't write get a `?` line and are left alone, old images in a post folder included. Pull holds one collection in memory while it writes it, so it takes up to 100,000 documents from each; `--max-documents` raises that, and the memory allowed with it.

The [content as files](https://docs.tachyoncms.com/content-files) docs walk through every line push and pull print.

## Roadmap

Done: content types, validation and REST CRUD; filters, sorting, relationships and globals; sign-in, sessions, API keys and access rules; rich text and blocks; drafts, versions, scheduled publishing and the trash; document locks; uploads, image sizes and the media library; live preview's server side, share links and the packages for your site; pushing and pulling content as Markdown and files; health checks, rate limits and recovery from the host; and the admin, from the setup wizard to the publish box, with lists, drafts, scheduling, rich text, the media library, a content types builder, users, roles, your own account, history, the trash and a jobs screen. v0.8.0 ships all of it as signed binaries and a Docker image.

Next, in this order, with no dates:

1. The rest of the admin: the live preview pane
2. Authoring tools: bulk import

After that: localization and full-text search, GraphQL and OpenAPI, passkeys, two-factor and single sign-on, WebAssembly plugins and webhooks, a WordPress importer, a Helm chart and published benchmarks. [Discussion #35](https://github.com/tachyon-cms/tachyoncms/discussions/35) has the reasoning, and the polls in [#38](https://github.com/tachyon-cms/tachyoncms/discussions/38) and [#39](https://github.com/tachyon-cms/tachyoncms/discussions/39) can change the order.

## Project layout

```
admin                 the admin app (SvelteKit)
crates/tachyon-core   content model and validation (no I/O)
crates/tachyon-db     Postgres migrations and queries
crates/tachyon-media  file storage
crates/tachyon-api    the HTTP API
crates/tachyon-admin  the admin, embedded in the binary
crates/tachyon        the binary
```

## Contributing

Bug reports, ideas and pull requests are all welcome, and so is telling us what confused you. Questions go to [Discussions](https://github.com/tachyon-cms/tachyoncms/discussions). Releases and progress go out on X at [@gotachyoncms](https://x.com/gotachyoncms), on the [blog](https://tachyoncms.com/blog), and as walkthroughs on [YouTube](https://www.youtube.com/@TachyonCMS). If you want to send code, read [CONTRIBUTING.md](CONTRIBUTING.md) first. Every commit needs a DCO sign-off (`git commit -s`). There's no CLA, and there never will be. See [GOVERNANCE.md](GOVERNANCE.md) and [MAINTAINERS.md](MAINTAINERS.md).

Found a security issue? Please don't open a public issue. [SECURITY.md](SECURITY.md) explains how to report it privately.

Everyone taking part agrees to our [Code of Conduct](CODE_OF_CONDUCT.md). Using TachyonCMS for something real? [Add yourself to ADOPTERS.md](ADOPTERS.md).

## License

[MIT](LICENSE)
