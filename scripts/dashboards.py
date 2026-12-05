"""Refresh the community dashboards pinned in tachyon-cms/tachyoncms.

Two issues, each found by a hidden marker in its body: every open issue
across the org where we'd like a hand, and every open pull request from
someone outside the project. A run edits the same issue each time and only
opens one when it's missing.

Needs the gh CLI, authenticated (GH_TOKEN in Actions). Reads public data
across the org and needs issues: write on the dashboard repo only.

    python3 scripts/dashboards.py [--dry-run]
    python3 scripts/dashboards.py --self-test
"""

import argparse
import json
import subprocess
import sys
from datetime import datetime, timezone

ORG = "tachyon-cms"
DASHBOARD_REPO = "tachyon-cms/tachyoncms"
# Who may own a dashboard issue. Anyone can paste a marker into an issue.
BOARD_OWNERS = {"jamesconwaydev", "github-actions[bot]"}
MAINTAINER_ROLES = {"OWNER", "MEMBER", "COLLABORATOR"}
# The first label that matches decides the section, so an issue shows once.
KINDS = [
    ("good first issue", "🌱 Good first issues"),
    ("writers wanted", "✍️ Writers wanted"),
    ("help wanted", "🤝 Help wanted"),
]
CONTRIBUTING = "https://github.com/tachyon-cms/tachyoncms/blob/main/CONTRIBUTING.md"
BODY_LIMIT = 65000  # GitHub refuses issue bodies over 65536 characters.

HELP_MARKER = "<!-- tachyon-dashboard:help-wanted -->"
PRS_MARKER = "<!-- tachyon-dashboard:community-prs -->"
HELP_TITLE = "🙋 Help wanted across TachyonCMS"
PRS_TITLE = "🔀 Community pull requests"

ISSUES_QUERY = """
query($q: String!, $after: String) {
  search(query: $q, type: ISSUE, first: 100, after: $after) {
    pageInfo { hasNextPage endCursor }
    nodes { ... on Issue {
      number title url createdAt
      repository { name }
      labels(first: 20) { nodes { name } }
      assignees(first: 1) { nodes { login } }
      closedByPullRequestsReferences(first: 1, includeClosedPrs: false) { nodes { number } }
    } }
  }
}"""

PRS_QUERY = """
query($q: String!, $after: String) {
  search(query: $q, type: ISSUE, first: 100, after: $after) {
    pageInfo { hasNextPage endCursor }
    nodes { ... on PullRequest {
      number title url createdAt updatedAt isDraft reviewDecision authorAssociation
      author { login __typename }
      repository { name }
    } }
  }
}"""


def gh(*args):
    return subprocess.run(["gh", *args], check=True, capture_output=True, text=True).stdout


def search(query, q):
    nodes, after = [], None
    while True:
        args = ["api", "graphql", "-f", f"query={query}", "-f", f"q={q}"]
        if after:
            args += ["-f", f"after={after}"]
        page = json.loads(gh(*args))["data"]["search"]
        nodes += [n for n in page["nodes"] if n]
        if not page["pageInfo"]["hasNextPage"]:
            return nodes
        after = page["pageInfo"]["endCursor"]


def age(stamp, now):
    days = (now - datetime.fromisoformat(stamp.replace("Z", "+00:00"))).days
    return f"{days}d"


def cell(text):
    return text.replace("|", "\\|").replace("\n", " ")


def taken(issue):
    """Assigned, or an open pull request says it closes the issue. We assign
    whoever says they're taking one, so a claim shows up as an assignee."""
    return bool(issue["assignees"]["nodes"] or issue["closedByPullRequestsReferences"]["nodes"])


def help_body(issues, now):
    sections = {label: [] for label, _ in KINDS}
    for issue in issues:
        names = {l["name"] for l in issue["labels"]["nodes"]}
        for label, _ in KINDS:
            if label in names:
                sections[label].append(issue)
                break
    free = sum(1 for i in issues if not taken(i))
    out = [
        HELP_MARKER,
        f"# {HELP_TITLE}",
        "",
        f"_Snapshot taken {now:%Y-%m-%d %H:%M} UTC. This issue updates itself every hour, "
        "so please don't edit it by hand._",
        "",
        "Every open issue across TachyonCMS where we'd love a hand, in one place. Find one "
        "marked **free**, say on the issue that you're taking it, and it's yours. A question "
        "first is fine too.",
        "",
        f"New here? The [contributing guide]({CONTRIBUTING}) covers setup, tests and how review "
        "works. Writers wanted issues need no code at all: if a docs page confused you, you're "
        "exactly who we want fixing it.",
        "",
        "**Taken** means someone is assigned or has an open pull request linked. If one has "
        "gone quiet for a few weeks, ask on the issue.",
        "",
        f"{free} of {len(issues)} are free right now.",
    ]
    for label, heading in KINDS:
        rows = sorted(sections[label], key=lambda i: (taken(i), i["createdAt"]))
        if not rows:
            continue
        out += ["", f"## {heading} ({len(rows)})", "", "| Issue | Repo | Age | Status |", "|---|---|---|---|"]
        for i in rows:
            status = "taken" if taken(i) else "**free**"
            out.append(f"| [{cell(i['title'])}]({i['url']}) | `{i['repository']['name']}` | "
                       f"{age(i['createdAt'], now)} | {status} |")
    return fit("\n".join(out) + "\n")


def community(pr):
    author = pr["author"] or {}
    return (author.get("__typename") != "Bot"
            and pr["authorAssociation"] not in MAINTAINER_ROLES)


def prs_body(prs, now):
    review = {"APPROVED": "approved", "CHANGES_REQUESTED": "changes asked"}
    out = [
        PRS_MARKER,
        f"# {PRS_TITLE}",
        "",
        f"_Snapshot taken {now:%Y-%m-%d %H:%M} UTC. This issue updates itself every hour, "
        "so please don't edit it by hand._",
        "",
        "Every open pull request from someone outside the project, oldest first, so none of "
        "them waits unseen. Thank you, all of you.",
        "",
    ]
    if not prs:
        out.append("None open right now. Yours could be the first on this list.")
    else:
        out += ["| Pull request | Repo | By | Opened | Last update | Review |", "|---|---|---|---|---|---|"]
        for p in sorted(prs, key=lambda p: p["createdAt"]):
            state = "draft" if p["isDraft"] else review.get(p["reviewDecision"], "waiting")
            out.append(f"| [{cell(p['title'])}]({p['url']}) | `{p['repository']['name']}` | "
                       f"@{p['author']['login']} | {age(p['createdAt'], now)} | "
                       f"{age(p['updatedAt'], now)} | {state} |")
    return fit("\n".join(out) + "\n")


def fit(body):
    if len(body) <= BODY_LIMIT:
        return body
    return body[:BODY_LIMIT].rsplit("\n", 1)[0] + "\n\n_Cut short: the full list didn't fit in one issue._\n"


def find_board(marker):
    issues = json.loads(gh("api", "--paginate", "--slurp",
                           f"repos/{DASHBOARD_REPO}/issues?state=open&per_page=100"))
    for page in issues:
        for issue in page:
            if (marker in (issue.get("body") or "")
                    and issue["user"]["login"] in BOARD_OWNERS
                    and "pull_request" not in issue):
                return issue["number"]
    return None


def publish(marker, title, body, dry_run):
    if dry_run:
        print(body)
        return
    number = find_board(marker)
    if number:
        gh("issue", "edit", str(number), "-R", DASHBOARD_REPO, "--body", body)
    else:
        gh("issue", "create", "-R", DASHBOARD_REPO, "--title", title, "--body", body)


def self_test():
    now = datetime(2026, 12, 5, tzinfo=timezone.utc)

    def issue(n, labels, assignee=False, pr=False):
        return {"number": n, "title": f"Issue | {n}", "url": f"u{n}", "createdAt": "2026-12-01T00:00:00Z",
                "repository": {"name": "tachyoncms"},
                "labels": {"nodes": [{"name": l} for l in labels]},
                "assignees": {"nodes": [{"login": "a"}] if assignee else []},
                "closedByPullRequestsReferences": {"nodes": [{"number": 1}] if pr else []}}

    body = help_body([issue(1, ["good first issue", "help wanted"]), issue(2, ["help wanted"], assignee=True),
                      issue(3, ["writers wanted"], pr=True)], now)
    assert body.startswith(HELP_MARKER)
    assert "1 of 3 are free" in body
    assert body.count("[Issue \\| 1]") == 1, "an issue shows in one section only"
    assert "## 🌱 Good first issues (1)" in body and "## 🤝 Help wanted (1)" in body
    assert "| 4d | taken |" in body and "| 4d | **free** |" in body

    pr = {"title": "Fix", "url": "p", "createdAt": "2026-11-25T00:00:00Z", "updatedAt": "2026-12-04T00:00:00Z",
          "isDraft": False, "reviewDecision": None, "authorAssociation": "CONTRIBUTOR",
          "author": {"login": "someone", "__typename": "User"}, "repository": {"name": "website"}}
    bot = dict(pr, author={"login": "dependabot", "__typename": "Bot"}, authorAssociation="NONE")
    ours = dict(pr, authorAssociation="COLLABORATOR")
    assert [community(p) for p in (pr, bot, ours)] == [True, False, False]
    assert "| @someone | 10d | 1d | waiting |" in prs_body([pr], now)
    assert "None open right now" in prs_body([], now)
    assert len(fit("x\n" * 40000)) <= BODY_LIMIT + 80
    print("dashboards self-test: ok")


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--dry-run", action="store_true", help="print the bodies instead of editing issues")
    parser.add_argument("--self-test", action="store_true", help="check the rendering and exit")
    args = parser.parse_args()
    if args.self_test:
        self_test()
        return
    now = datetime.now(timezone.utc)
    seen, issues = set(), []
    for label, _ in KINDS:
        for i in search(ISSUES_QUERY, f'org:{ORG} is:issue is:open label:"{label}"'):
            if i["url"] not in seen:
                seen.add(i["url"])
                issues.append(i)
    prs = [p for p in search(PRS_QUERY, f"org:{ORG} is:pr is:open") if community(p)]
    publish(HELP_MARKER, HELP_TITLE, help_body(issues, now), args.dry_run)
    publish(PRS_MARKER, PRS_TITLE, prs_body(prs, now), args.dry_run)


if __name__ == "__main__":
    sys.exit(main())
