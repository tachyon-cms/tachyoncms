# Route inventory

Every route the server answers, generated from the route table in `crates/tachyon-api/src/routes.rs`. Don't edit this file: change the table, then regenerate it with

```sh
TACHYON_WRITE_INVENTORY=1 SQLX_OFFLINE=true cargo test -p tachyon-api --test inventory security_routes_md_matches_the_table
```

While it migrates at startup, the server answers every other path with a 503 from a separate router (`startup::Switch`); it holds no routes of its own, so it isn't listed.

- **Who** is the identity gate the handler enforces, exactly. It names the identity only: on a route with a collection or global in its path, that one's access rules also apply after it (read, drafts, or the right to share), as on the `/preview`, share and live-preview rows.
  - `Public`: no identity checked.
  - `Rules`: the collection's access rules decide, anonymous callers included; a read or share token also reaches the read of its one document or global.
  - `SignedIn`: anyone but anonymous: a session or an API key with any scopes.
  - `Session`: a signed-in session only; API keys and preview tokens are refused.
  - `SessionOrAdminKey`: a session, or an API key with the `admin` scope.
  - `OwnOrUsers`: a session or `admin`-scoped key acting on its own account; another account needs the Users ability.
  - `SessionOrShareOrAdminKey`: a session, an API key with the `admin` scope, or an API key with a `share` scope (for that collection on a document's or global's share routes, or any on `/api/auth/shares`).
  - `SessionOrPopulate`: a session, or a live-preview token for this document or global.
  - `Users`, `Schemas`: that ability, through a session or an API key with the `admin` scope.
  - `UsersOrSchemas`: either ability; with Schemas alone, only schema jobs.
- **Limit** is the per-address rate rule. `AnonymousWrites`: counted by `anonymous_writes` when the caller isn't signed in. `Exempt`: a write `anonymous_writes` never counts. `CredentialOnly`: only `credential_failures` can refuse it. `None`: outside the session layer, so no rate rule sees it. Every route but `/healthz` and `/readyz` also takes an in-flight slot, and any route behind the session layer counts a credential that doesn't resolve.
- **Document data** says whether a response can carry document content.
- **Needs** is what must exist before a sample request gets past validation.
- Every `GET` route also answers `HEAD`.

| Method | Path | Who | Limit | Document data | Needs |
|---|---|---|---|---|---|
| GET | `/api/admin/collections` | SignedIn | CredentialOnly | no |  |
| POST | `/api/admin/collections` | Schemas | AnonymousWrites | no |  |
| GET | `/api/admin/collections/{slug}` | SignedIn | CredentialOnly | no | Collection |
| PUT | `/api/admin/collections/{slug}` | Schemas | AnonymousWrites | yes | Collection |
| DELETE | `/api/admin/collections/{slug}` | Schemas | AnonymousWrites | no | Collection |
| POST | `/api/admin/collections/{slug}/preview` | Schemas | AnonymousWrites | yes | Collection |
| POST | `/api/admin/collections/{slug}/delete-preview` | Schemas | AnonymousWrites | no | Collection |
| GET | `/api/admin/jobs` | Users | CredentialOnly | yes |  |
| GET | `/api/admin/jobs/{id}` | UsersOrSchemas | CredentialOnly | yes | FailedJob |
| POST | `/api/admin/jobs/{id}/retry` | Users | AnonymousWrites | yes | FailedJob |
| POST | `/api/admin/jobs/{id}/cancel` | Users | AnonymousWrites | yes | QueuedJob |
| GET | `/api/admin/uploads` | Schemas | CredentialOnly | no |  |
| GET | `/api/admin/transfers` | SignedIn | CredentialOnly | no |  |
| GET | `/api/admin/transfers/{id}` | SignedIn | CredentialOnly | no | Transfer |
| DELETE | `/api/admin/transfers/{id}` | SignedIn | AnonymousWrites | no | Transfer |
| GET | `/api/admin/transfers/{id}/rows` | SignedIn | CredentialOnly | no | Transfer |
| GET | `/api/admin/transfers/{id}/report.csv` | SignedIn | CredentialOnly | no | Transfer |
| GET | `/api/admin/transfers/{id}/file` | SignedIn | CredentialOnly | yes | Transfer |
| POST | `/api/admin/transfers/{id}/dry-run` | SignedIn | AnonymousWrites | no | Transfer |
| POST | `/api/admin/transfers/{id}/run` | SignedIn | AnonymousWrites | no | Transfer, Reviewed |
| POST | `/api/admin/transfers/{id}/cancel` | SignedIn | AnonymousWrites | no | Transfer, Running |
| POST | `/api/admin/transfers/{id}/resume` | SignedIn | AnonymousWrites | no | Transfer, Stopped |
| POST | `/api/admin/transfers/{id}/undo` | SignedIn | AnonymousWrites | no | Transfer |
| POST | `/api/admin/transfers` | SignedIn | AnonymousWrites | no | Collection |
| GET | `/api/access` | Rules | CredentialOnly | no |  |
| GET | `/api/globals/{slug}` | Rules | CredentialOnly | yes | Global |
| PATCH | `/api/globals/{slug}` | Rules | AnonymousWrites | yes | Global |
| POST | `/api/globals/{slug}/publish` | Rules | AnonymousWrites | yes | Global |
| POST | `/api/globals/{slug}/unpublish` | Rules | AnonymousWrites | yes | Global, Published |
| GET | `/api/globals/{slug}/versions` | Rules | CredentialOnly | yes | Global |
| GET | `/api/globals/{slug}/versions/{vid}` | Rules | CredentialOnly | yes | Global, Version |
| POST | `/api/globals/{slug}/versions/{vid}/restore` | Rules | AnonymousWrites | yes | Global, Version |
| GET | `/api/globals/{slug}/diff` | Rules | CredentialOnly | yes | Global, Version |
| POST | `/api/globals/{slug}/lock` | Rules | AnonymousWrites | no | Global |
| GET | `/api/globals/{slug}/lock` | Rules | CredentialOnly | no | Global |
| DELETE | `/api/globals/{slug}/lock` | Rules | AnonymousWrites | no | Global |
| GET | `/api/globals/{slug}/access` | Rules | CredentialOnly | no | Global |
| POST | `/api/globals/{slug}/preview` | Session | AnonymousWrites | yes | Global, PreviewUrl |
| POST | `/api/globals/{slug}/share` | SessionOrShareOrAdminKey | AnonymousWrites | yes | Global |
| DELETE | `/api/globals/{slug}/share` | SessionOrShareOrAdminKey | AnonymousWrites | no | Global |
| GET | `/api/globals/{slug}/share` | SessionOrShareOrAdminKey | CredentialOnly | no | Global |
| DELETE | `/api/globals/{slug}/share/{share}` | SessionOrShareOrAdminKey | AnonymousWrites | no | Global, Share |
| GET | `/api/auth/shares` | SessionOrShareOrAdminKey | CredentialOnly | no |  |
| DELETE | `/api/auth/shares` | SessionOrShareOrAdminKey | AnonymousWrites | no |  |
| DELETE | `/api/auth/shares/{share}` | SessionOrShareOrAdminKey | AnonymousWrites | no | Share |
| POST | `/api/globals/{slug}/live-preview` | SessionOrPopulate | AnonymousWrites | yes | Global, PreviewUrl |
| PUT | `/api/globals/{slug}/schedule` | Rules | AnonymousWrites | no | Global |
| GET | `/api/globals/{slug}/schedule` | Rules | CredentialOnly | no | Global |
| DELETE | `/api/globals/{slug}/schedule` | Rules | AnonymousWrites | no | Global |
| GET | `/api/{collection}` | Rules | CredentialOnly | yes | Collection |
| POST | `/api/{collection}` | Rules | AnonymousWrites | yes | Collection |
| POST | `/api/publish-batch` | Rules | AnonymousWrites | no | Document |
| POST | `/api/upload-instructions` | Rules | AnonymousWrites | no | UploadCollection |
| POST | `/api/{collection}/upload-instructions` | Rules | AnonymousWrites | no | UploadCollection |
| POST | `/api/{collection}/import` | Rules | AnonymousWrites | no | Collection |
| GET | `/api/{collection}/export` | Rules | CredentialOnly | yes | Collection |
| POST | `/api/{collection}/export` | Rules | AnonymousWrites | no | Collection |
| GET | `/api/{collection}/trash` | Rules | CredentialOnly | yes | Collection |
| DELETE | `/api/{collection}/trash` | Rules | AnonymousWrites | no | Collection |
| GET | `/api/{collection}/trash/{id}` | Rules | CredentialOnly | yes | Trashed |
| DELETE | `/api/{collection}/trash/{id}` | Rules | AnonymousWrites | no | Trashed |
| GET | `/api/{collection}/access` | Rules | CredentialOnly | no | Document |
| GET | `/api/{collection}/locks` | Rules | CredentialOnly | no | Collection |
| GET | `/api/{collection}/file/{filename}` | Rules | CredentialOnly | yes | File |
| POST | `/api/{collection}/trash/{id}/restore` | Rules | AnonymousWrites | yes | Trashed |
| GET | `/api/{collection}/{id}` | Rules | CredentialOnly | yes | Document |
| PATCH | `/api/{collection}/{id}` | Rules | AnonymousWrites | yes | Document |
| DELETE | `/api/{collection}/{id}` | Rules | AnonymousWrites | no | Document |
| GET | `/api/{collection}/{id}/references` | Rules | CredentialOnly | yes | Document |
| POST | `/api/{collection}/{id}/publish` | Rules | AnonymousWrites | yes | Document |
| POST | `/api/{collection}/{id}/unpublish` | Rules | AnonymousWrites | yes | Document, Published |
| GET | `/api/{collection}/{id}/versions` | Rules | CredentialOnly | yes | Document |
| GET | `/api/{collection}/{id}/versions/{vid}` | Rules | CredentialOnly | yes | Document, Version |
| POST | `/api/{collection}/{id}/versions/{vid}/restore` | Rules | AnonymousWrites | yes | Document, Version |
| GET | `/api/{collection}/{id}/diff` | Rules | CredentialOnly | yes | Document, Version |
| POST | `/api/{collection}/{id}/lock` | Rules | AnonymousWrites | no | Document |
| GET | `/api/{collection}/{id}/lock` | Rules | CredentialOnly | no | Document |
| DELETE | `/api/{collection}/{id}/lock` | Rules | AnonymousWrites | no | Document |
| GET | `/api/{collection}/{id}/access` | Rules | CredentialOnly | no | Document |
| POST | `/api/{collection}/{id}/preview` | Session | AnonymousWrites | yes | Document, PreviewUrl |
| POST | `/api/{collection}/{id}/share` | SessionOrShareOrAdminKey | AnonymousWrites | yes | Document |
| DELETE | `/api/{collection}/{id}/share` | SessionOrShareOrAdminKey | AnonymousWrites | no | Document |
| GET | `/api/{collection}/{id}/share` | SessionOrShareOrAdminKey | CredentialOnly | no | Document |
| DELETE | `/api/{collection}/{id}/share/{share}` | SessionOrShareOrAdminKey | AnonymousWrites | no | Document, Share |
| POST | `/api/{collection}/{id}/live-preview` | SessionOrPopulate | AnonymousWrites | yes | Document, PreviewUrl |
| PUT | `/api/{collection}/{id}/schedule` | Rules | AnonymousWrites | no | Document |
| GET | `/api/{collection}/{id}/schedule` | Rules | CredentialOnly | no | Document |
| DELETE | `/api/{collection}/{id}/schedule` | Rules | AnonymousWrites | no | Document |
| GET | `/api/setup` | Public | CredentialOnly | no |  |
| POST | `/api/setup` | Public | Exempt | yes |  |
| POST | `/api/auth/login` | Public | Exempt | yes |  |
| POST | `/api/auth/logout` | Session | Exempt | no |  |
| GET | `/api/auth/me` | SessionOrAdminKey | CredentialOnly | yes |  |
| GET | `/api/auth/sessions` | SessionOrAdminKey | CredentialOnly | no |  |
| DELETE | `/api/auth/sessions/{id}` | SessionOrAdminKey | AnonymousWrites | no | Session |
| POST | `/api/auth/password` | Session | AnonymousWrites | no |  |
| GET | `/api/auth/keys` | Session | CredentialOnly | no |  |
| POST | `/api/auth/keys` | Session | AnonymousWrites | no | Collection |
| DELETE | `/api/auth/keys/{id}` | Session | AnonymousWrites | no | Key |
| POST | `/api/auth/keys/{id}/rotate` | Session | AnonymousWrites | no | Key |
| GET | `/api/users` | Users | CredentialOnly | yes |  |
| POST | `/api/users` | Users | AnonymousWrites | yes |  |
| GET | `/api/users/export` | Users | CredentialOnly | yes |  |
| GET | `/api/users/access` | Rules | CredentialOnly | no | User |
| GET | `/api/users/{id}` | OwnOrUsers | CredentialOnly | yes | User |
| PATCH | `/api/users/{id}` | OwnOrUsers | AnonymousWrites | yes | User |
| DELETE | `/api/users/{id}` | Users | AnonymousWrites | no | User |
| GET | `/api/admin/roles` | SessionOrAdminKey | CredentialOnly | no |  |
| POST | `/api/admin/roles` | Users | AnonymousWrites | no |  |
| PUT | `/api/admin/roles/{slug}` | Users | AnonymousWrites | no | Role |
| DELETE | `/api/admin/roles/{slug}` | Users | AnonymousWrites | no | Role |
| GET | `/` | Public | None | no |  |
| GET | `/admin` | Public | None | no |  |
| GET | `/admin/` | Public | None | no |  |
| GET | `/admin/{*path}` | Public | None | no |  |
| GET | `/healthz` | Public | None | no |  |
| HEAD | `/healthz` | Public | None | no |  |
| GET | `/readyz` | Public | None | no |  |
| HEAD | `/readyz` | Public | None | no |  |
