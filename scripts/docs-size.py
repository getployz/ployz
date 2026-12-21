#!/usr/bin/env python3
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
    "account/notifications.md": 7159,
    "account/organizations.md": 13177,
    "account/permissions.md": 5213,
    "account/security.md": 6276,
    "account/try-without-an-account.md": 5408,
    "builds/build-resources-and-cache.md": 4572,
    "builds/overview.md": 709,
    "cli/overview.md": 40092,
    "cli/ployz-ts.md": 2161,
    "cli/templates.md": 1761,
    "deploy/deployments.md": 5268,
    "deploy/docker-image.md": 4331,
    "deploy/follow-a-deployment.md": 2291,
    "deploy/github.md": 3480,
    "deploy/history-and-rollback.md": 2295,
    "deploy/zero-downtime.md": 6778,
    "environments/environments.md": 2492,
    "environments/preview-environments.md": 625,
    "getting-started/introduction.md": 3201,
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
    "servers/devices-and-keys.md": 9748,
    "servers/manage-servers.md": 6912,
    "servers/recovery-code.md": 13337,
    "servers/remove-a-server.md": 6235,
    "servers/upgrade-servers.md": 9329,
    "services/backups.md": 4654,
    "services/cloudflare-tunnel.md": 4134,
    "services/configs.md": 1554,
    "services/databases.md": 4846,
    "services/domains.md": 5134,
    "services/move-copy-or-restore-a-volume.md": 2919,
    "services/private-networking.md": 13013,
    "services/regions.md": 1197,
    "services/scaling.md": 9134,
    "services/services.md": 6105,
    "services/variables.md": 3288,
    "services/volumes.md": 7534,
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


def check(root: Path, ceilings: dict[str, int] = CEILINGS) -> list[str]:
    sizes = {page: size for page, size in pages(root).items() if page not in UNSERVED and not page.startswith(GENERATED)}
    problems = [f"{DOCS}/{page}: {size} bytes, over its {ceilings.get(page, NEW_PAGE_CEILING)}-byte ceiling; "
                f"rewrite or delete instead of adding, see {DOCS}/STYLE.md"
                for page, size in sorted(sizes.items()) if size > ceilings.get(page, NEW_PAGE_CEILING)]
    problems += [f"scripts/docs-size.py: `{page}` is no page; drop its ceiling" for page in sorted(set(ceilings) - set(sizes))]
    return problems


if __name__ == "__main__":
    found = check(ROOT)
    print("\n".join(found))
    sys.exit(1 if found else 0)
