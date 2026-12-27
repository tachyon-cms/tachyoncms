# Route inventory

Every route the server answers, generated from the route table in `crates/tachyon-api/src/routes.rs`. Don't edit this file: change the table, then regenerate it with

```sh
TACHYON_WRITE_INVENTORY=1 SQLX_OFFLINE=true cargo test -p tachyon-api --test inventory security_routes_md_matches_the_table
```

- **Who** is what the handler enforces. `Public` needs no identity. `Rules` leaves it to the collection's access rules, so an anonymous caller may get through. `SignedIn` needs an identity, and the handler may narrow it further, such as to a session. `Users` and `Schemas` need that ability.
- **Limit** is the per-address rate rule. `AnonymousWrites`: counted by `anonymous_writes` when the caller isn't signed in. `Exempt`: a write `anonymous_writes` never counts. `CredentialOnly`: only `credential_failures` can refuse it. `None`: outside the session layer, so no rate rule sees it. Every route but `/healthz` and `/readyz` also takes an in-flight slot, and any route behind the session layer counts a credential that doesn't resolve.
- **Document data** says whether a response can carry document content.
- **Needs** is what must exist before a sample request gets past validation.
- Every `GET` route also answers `HEAD`.

| Method | Path | Who | Limit | Document data | Needs |
|---|---|---|---|---|---|
| GET | `/api/admin/collections` | SignedIn | CredentialOnly | no |  |
| POST | `/api/admin/collections` | Schemas | AnonymousWrites | no |  |
| GET | `/api/admin/collections/{slug}` | SignedIn | CredentialOnly | no | Collection |
| PUT | `/api/admin/collections/{slug}` | Schemas | AnonymousWrites | no | Collection |
| DELETE | `/api/admin/collections/{slug}` | Schemas | AnonymousWrites | no | Collection |
| POST | `/api/admin/collections/{slug}/preview` | Schemas | AnonymousWrites | no | Collection |
| POST | `/api/admin/collections/{slug}/delete-preview` | Schemas | AnonymousWrites | no | Collection |
| GET | `/api/admin/jobs` | Users | CredentialOnly | yes |  |
| GET | `/api/admin/jobs/{id}` | Users | CredentialOnly | yes | Job |
| POST | `/api/admin/jobs/{id}/retry` | Users | AnonymousWrites | yes | Job |
| POST | `/api/admin/jobs/{id}/cancel` | Users | AnonymousWrites | yes | Job |
| GET | `/api/admin/uploads` | Schemas | CredentialOnly | no |  |
| GET | `/api/access` | Rules | CredentialOnly | no |  |
| GET | `/api/globals/{slug}` | Rules | CredentialOnly | yes | Global |
| PATCH | `/api/globals/{slug}` | Rules | AnonymousWrites | yes | Global |
| POST | `/api/globals/{slug}/publish` | Rules | AnonymousWrites | yes | Global |
| POST | `/api/globals/{slug}/unpublish` | Rules | AnonymousWrites | yes | Global |
| GET | `/api/globals/{slug}/versions` | Rules | CredentialOnly | yes | Global |
| GET | `/api/globals/{slug}/versions/{vid}` | Rules | CredentialOnly | yes | Global, Version |
| POST | `/api/globals/{slug}/versions/{vid}/restore` | Rules | AnonymousWrites | yes | Global, Version |
| GET | `/api/globals/{slug}/diff` | Rules | CredentialOnly | yes | Global |
| GET | `/api/globals/{slug}/access` | Rules | CredentialOnly | no | Global |
| POST | `/api/globals/{slug}/preview` | SignedIn | AnonymousWrites | no | Global |
| POST | `/api/globals/{slug}/share` | SignedIn | AnonymousWrites | no | Global |
| DELETE | `/api/globals/{slug}/share` | SignedIn | AnonymousWrites | no | Global |
| GET | `/api/globals/{slug}/share` | SignedIn | CredentialOnly | no | Global |
| DELETE | `/api/globals/{slug}/share/{share}` | SignedIn | AnonymousWrites | no | Global, Share |
| GET | `/api/auth/shares` | SignedIn | CredentialOnly | no |  |
| DELETE | `/api/auth/shares` | SignedIn | AnonymousWrites | no |  |
| DELETE | `/api/auth/shares/{share}` | SignedIn | AnonymousWrites | no | Share |
| POST | `/api/globals/{slug}/live-preview` | SignedIn | AnonymousWrites | yes | Global |
| PUT | `/api/globals/{slug}/schedule` | Rules | AnonymousWrites | no | Global |
| GET | `/api/globals/{slug}/schedule` | Rules | CredentialOnly | no | Global |
| DELETE | `/api/globals/{slug}/schedule` | Rules | AnonymousWrites | no | Global |
| GET | `/api/{collection}` | Rules | CredentialOnly | yes | Collection |
| POST | `/api/{collection}` | Rules | AnonymousWrites | yes | Collection |
| POST | `/api/publish-batch` | Rules | AnonymousWrites | no | Document |
| POST | `/api/upload-instructions` | Rules | AnonymousWrites | no | Collection |
| POST | `/api/{collection}/upload-instructions` | Rules | AnonymousWrites | no | Collection |
| GET | `/api/{collection}/trash` | Rules | CredentialOnly | yes | Collection |
| DELETE | `/api/{collection}/trash` | Rules | AnonymousWrites | no | Collection |
| DELETE | `/api/{collection}/trash/{id}` | Rules | AnonymousWrites | no | Trashed |
| GET | `/api/{collection}/access` | Rules | CredentialOnly | no | Collection |
| GET | `/api/{collection}/file/{filename}` | Rules | CredentialOnly | yes | File |
| POST | `/api/{collection}/trash/{id}/restore` | Rules | AnonymousWrites | yes | Trashed |
| GET | `/api/{collection}/{id}` | Rules | CredentialOnly | yes | Document |
| PATCH | `/api/{collection}/{id}` | Rules | AnonymousWrites | yes | Document |
| DELETE | `/api/{collection}/{id}` | Rules | AnonymousWrites | no | Document |
| GET | `/api/{collection}/{id}/references` | Rules | CredentialOnly | yes | Document |
| POST | `/api/{collection}/{id}/publish` | Rules | AnonymousWrites | yes | Document |
| POST | `/api/{collection}/{id}/unpublish` | Rules | AnonymousWrites | yes | Document |
| GET | `/api/{collection}/{id}/versions` | Rules | CredentialOnly | yes | Document |
| GET | `/api/{collection}/{id}/versions/{vid}` | Rules | CredentialOnly | yes | Document, Version |
| POST | `/api/{collection}/{id}/versions/{vid}/restore` | Rules | AnonymousWrites | yes | Document, Version |
| GET | `/api/{collection}/{id}/diff` | Rules | CredentialOnly | yes | Document |
| GET | `/api/{collection}/{id}/access` | Rules | CredentialOnly | no | Document |
| POST | `/api/{collection}/{id}/preview` | SignedIn | AnonymousWrites | no | Document |
| POST | `/api/{collection}/{id}/share` | SignedIn | AnonymousWrites | no | Document |
| DELETE | `/api/{collection}/{id}/share` | SignedIn | AnonymousWrites | no | Document |
| GET | `/api/{collection}/{id}/share` | SignedIn | CredentialOnly | no | Document |
| DELETE | `/api/{collection}/{id}/share/{share}` | SignedIn | AnonymousWrites | no | Document, Share |
| POST | `/api/{collection}/{id}/live-preview` | SignedIn | AnonymousWrites | yes | Document |
| PUT | `/api/{collection}/{id}/schedule` | Rules | AnonymousWrites | no | Document |
| GET | `/api/{collection}/{id}/schedule` | Rules | CredentialOnly | no | Document |
| DELETE | `/api/{collection}/{id}/schedule` | Rules | AnonymousWrites | no | Document |
| GET | `/api/setup` | Public | CredentialOnly | no |  |
| POST | `/api/setup` | Public | Exempt | yes |  |
| POST | `/api/auth/login` | Public | Exempt | yes |  |
| POST | `/api/auth/logout` | SignedIn | Exempt | no |  |
| GET | `/api/auth/me` | SignedIn | CredentialOnly | yes |  |
| GET | `/api/auth/sessions` | SignedIn | CredentialOnly | no |  |
| DELETE | `/api/auth/sessions/{id}` | SignedIn | AnonymousWrites | no | Session |
| POST | `/api/auth/password` | SignedIn | AnonymousWrites | no |  |
| GET | `/api/auth/keys` | SignedIn | CredentialOnly | no |  |
| POST | `/api/auth/keys` | SignedIn | AnonymousWrites | no |  |
| DELETE | `/api/auth/keys/{id}` | SignedIn | AnonymousWrites | no | Key |
| POST | `/api/auth/keys/{id}/rotate` | SignedIn | AnonymousWrites | no | Key |
| GET | `/api/users` | Users | CredentialOnly | yes |  |
| POST | `/api/users` | Users | AnonymousWrites | yes |  |
| GET | `/api/users/access` | Rules | CredentialOnly | no |  |
| GET | `/api/users/{id}` | SignedIn | CredentialOnly | yes | User |
| PATCH | `/api/users/{id}` | SignedIn | AnonymousWrites | yes | User |
| DELETE | `/api/users/{id}` | Users | AnonymousWrites | no | User |
| GET | `/api/admin/roles` | SignedIn | CredentialOnly | no |  |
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
