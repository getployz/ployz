#!/usr/bin/env python3
import ast
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DOCS = "docs/user"
NEW_PAGE_CEILING = 16_000
UNSERVED = {"README.md", "STYLE.md"}
GENERATED = "reference/"
CEILINGS = {
    "account/account.md": 1247,
    "account/agent-sidebar.md": 2740,
    "account/connect-an-agent.md": 5290,
    "account/deploy-with-ai-agents.md": 1952,
    "account/notifications.md": 5998,
    "account/organizations.md": 13175,
    "account/permissions.md": 5118,
    "account/security.md": 6276,
    "account/try-without-an-account.md": 5408,
    "builds/build-resources-and-cache.md": 4280,
    "builds/overview.md": 1300,
    "cli/overview.md": 39256,
    "cli/ployz-ts.md": 2130,
    "cli/templates.md": 1761,
    "deploy/deployments.md": 5252,
    "deploy/docker-image.md": 4330,
    "deploy/follow-a-deployment.md": 2291,
    "deploy/github.md": 5400,
    "deploy/history-and-rollback.md": 2295,
    "deploy/zero-downtime.md": 6778,
    "environments/environments.md": 2486,
    "environments/preview-environments.md": 740,
    "getting-started/introduction.md": 3058,
    "getting-started/quick-start.md": 2555,
    "getting-started/the-basics.md": 2475,
    "observe/activity.md": 2330,
    "observe/analytics.md": 6025,
    "observe/logs.md": 10734,
    "observe/metrics.md": 6154,
    "observe/uptime.md": 670,
    "production-checklist.md": 3195,
    "self-hosting.md": 1788,
    "servers/add-a-server.md": 31914,
    "servers/devices-and-keys.md": 9642,
    "servers/manage-servers.md": 6590,
    "servers/recovery-code.md": 13337,
    "servers/remove-a-server.md": 6235,
    "servers/upgrade-servers.md": 6668,
    "services/backups.md": 4839,
    "services/cloudflare-tunnel.md": 4134,
    "services/configs.md": 1554,
    "services/databases.md": 4846,
    "services/domains.md": 5132,
    "services/move-copy-or-restore-a-volume.md": 3272,
    "services/private-networking.md": 12992,
    "services/regions.md": 1197,
    "services/scaling.md": 9134,
    "services/services.md": 6073,
    "services/variables.md": 3288,
    "services/volumes.md": 8000,
    "troubleshooting/app-not-reachable.md": 17735,
    "troubleshooting/deployments.md": 18151,
    "troubleshooting/servers.md": 36352,
    "troubleshooting/trace.md": 5328,
    "troubleshooting/volumes.md": 4563,
}


def pages(root: Path) -> dict[str, int]:
    out = subprocess.run(["git", "ls-files", "-z", f"{DOCS}/*.md"], cwd=root, capture_output=True, check=True).stdout
    paths = [p for p in out.decode().split("\0") if p and (root / p).is_file()]
    return {p.removeprefix(f"{DOCS}/"): (root / p).stat().st_size for p in paths}


def ceilings_at(root: Path, rev: str) -> dict[str, int]:
    source = subprocess.run(["git", "show", f"{rev}:scripts/docs-size.py"], cwd=root, capture_output=True, text=True,
                            check=True).stdout
    for node in ast.parse(source).body:
        if isinstance(node, ast.Assign) and any(isinstance(t, ast.Name) and t.id == "CEILINGS" for t in node.targets):
            return ast.literal_eval(node.value)
    return {}


def raises(base: dict[str, int], ceilings: dict[str, int]) -> list[str]:
    moved = max((base[page] for page in set(base) - set(ceilings)), default=0)
    return [f"scripts/docs-size.py: `{page}` ceiling rises from {base.get(page, NEW_PAGE_CEILING)} to {ceiling}, over "
            f"the {NEW_PAGE_CEILING}-byte budget; a page over its budget can only shrink, so rewrite the paragraph "
            f"you touched instead, see {DOCS}/STYLE.md"
            for page, ceiling in sorted(ceilings.items())
            if ceiling > max(base.get(page, NEW_PAGE_CEILING), NEW_PAGE_CEILING) and (page in base or ceiling > moved)]


def check(root: Path, ceilings: dict[str, int] = CEILINGS, base: dict[str, int] | None = None) -> list[str]:
    sizes = {page: size for page, size in pages(root).items() if page not in UNSERVED and not page.startswith(GENERATED)}
    problems = [f"{DOCS}/{page}: {size} bytes, over its {ceilings.get(page, NEW_PAGE_CEILING)}-byte ceiling; "
                f"rewrite or delete instead of adding, see {DOCS}/STYLE.md"
                for page, size in sorted(sizes.items()) if size > ceilings.get(page, NEW_PAGE_CEILING)]
    problems += [f"scripts/docs-size.py: `{page}` is no page; drop its ceiling" for page in sorted(set(ceilings) - set(sizes))]
    problems += raises(base, ceilings) if base is not None else []
    return problems


if __name__ == "__main__":
    found = check(ROOT, base=ceilings_at(ROOT, sys.argv[1]) if len(sys.argv) > 1 else None)
    print("\n".join(found))
    sys.exit(1 if found else 0)
