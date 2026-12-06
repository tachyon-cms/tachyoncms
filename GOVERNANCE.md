# Governance

## Today

I'm James Conway ([@jamesconwaydev](https://github.com/jamesconwaydev)). I
started TachyonCMS, and while the project is small I make the final call on
decisions. They happen in public: in issues, Discussions and pull requests.

## Commitments that don't change

- **TachyonCMS stays open source.** It's licensed under the MIT License, and
  that won't change.
- **No CLA, ever, and no copyright assignment.** You keep the copyright to
  your work and sign off under the Developer Certificate of Origin. Because
  copyright stays with everyone who contributed, no single person or company
  can take the project closed.
- **Sponsors get visibility, not control.** Every feature lives in the open
  source project. Nobody can pay for a feature that's held back from
  everyone else.

## Who does what

| Role | Who | How |
| --- | --- | --- |
| Final decisions | James Conway ([@jamesconwaydev](https://github.com/jamesconwaydev)) | In public, in issues, Discussions and pull requests |
| Security response | James Conway | Reports through [private vulnerability reporting](https://github.com/tachyon-cms/tachyoncms/security/advisories/new) or security@tachyoncms.com, as [SECURITY.md](SECURITY.md) describes |
| Releases | James Conway | The release workflow builds, signs (cosign, keyless) and attests every release from `main` |
| Second review | Foothills Digital ([@foothillsdigital](https://github.com/foothillsdigital)) | Asked on every pull request by the second-review workflow, and a code owner for the code that signs people in, decides access and builds releases ([CODEOWNERS](.github/CODEOWNERS)) |

## If one of us can't continue

Both maintainers can merge pull requests and triage issues here, and
Foothills Digital is the required reviewer on the `release` and `npm`
environments. Release signing is keyless, through Sigstore, and the npm
packages publish through trusted publishing, so there's no signing key or
npm token to hand over.

Two things still hang off James's account today: ownership of the
[tachyon-cms](https://github.com/tachyon-cms) organization, and the
tachyoncms.com domain. If James stopped, both would have to move to keep
the project and its website running.

## Maintainers

Anyone who contributes steadily and reviews other people's work can be
invited to become a maintainer. With two or more maintainers:

- pull requests need an approving review from a maintainer other than the author
- decisions are made by consensus, falling back to a majority vote of maintainers

The current maintainers are in [MAINTAINERS.md](MAINTAINERS.md).

## Where this is headed

Once TachyonCMS has maintainers from more than one organization, the plan is
to move the project, its trademark and its domains to a neutral foundation.
That way it doesn't depend on any one person or company.
