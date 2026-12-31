# Security Policy

## Supported versions

TachyonCMS is pre-alpha. Until 1.0, security fixes land on `main` and ship in the next 0.x release. Older 0.x releases don't get backported fixes, so upgrade to the latest.

| Version | Supported |
|---|---|
| Latest 0.x release | Yes |
| `main` | Yes |
| Older 0.x releases | No |

How TachyonCMS protects your content, and what it doesn't protect yet, is written up in the [security model](https://docs.tachyoncms.com/security-model).

## What you trust when you run TachyonCMS

An Admin passes every access rule, so a rule can't lock everyone out. That
also means an Admin account, or an Admin's API key with the `admin` scope,
is the whole CMS. Keep Admins few, and give CI and scripts a key scoped to
what they do.

`tachyon content push` acts as the account behind its token. Run it from
CI with publishing allowed and anyone who can merge to that branch can
publish. Protect the branch the way you'd protect the CMS.

A live preview share link lets anyone who has it read one draft until it
expires. Send it the way you'd send the draft itself.

Pasting an upload from a URL refuses private and metadata addresses.
A collection's `skipSafeFetch` turns that check off, but only once you set
`[uploads] allow_skip_safe_fetch = true` on the host; without it the option is
ignored and a schema that sets it is refused. It's for development only. Behind
a proxy, list it in `trusted_proxies`, and nothing else: a connection from a
listed address can claim to be any client.

The [security model](https://docs.tachyoncms.com/security-model) covers the
rest, including what you're responsible for when you deploy it.

## Threat model and route inventory

The [threat model](security/threat-model.md) maps every trust boundary and
entry point to the threats against it, and names the file and test that
guard each one, or says why there isn't one yet. The
[route inventory](security/routes.md) lists every route with who may call
it, the rate limit it falls under, and whether it can return document data.
[security/README.md](security/README.md) says what else the folder holds.

## Reporting a vulnerability

Please don't report security issues in public issues, discussions or pull requests.

Report them privately through [GitHub's private vulnerability reporting](https://github.com/tachyon-cms/tachyoncms/security/advisories/new). If you can't use GitHub, email [security@tachyoncms.com](mailto:security@tachyoncms.com).

It helps to include:

- what an attacker could do, and what they need first (an account, network access, a particular config)
- steps or a request that reproduces it
- the commit or version you tested

## What happens next

- We'll acknowledge your report within 3 working days.
- We'll confirm whether it's a vulnerability and agree a fix timeline with you, usually within 14 days.
- We'll credit you in the advisory unless you'd rather stay anonymous.

Please give us a reasonable chance to ship a fix before you disclose publicly. We'll keep you updated the whole way.
