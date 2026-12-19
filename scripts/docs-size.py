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
    "account/agent-sidebar.md": 2792,
    "account/connect-an-agent.md": 5260,
    "account/deploy-with-ai-agents.md": 1918,
    "account/notifications.md": 7411,
    "account/organizations.md": 13496,
    "account/permissions.md": 6876,
    "account/security.md": 6316,
    "account/try-without-an-account.md": 5408,
    "builds/build-resources-and-cache.md": 6763,
    "builds/overview.md": 4637,
    "builds/railpack-and-dockerfiles.md": 8271,
    "builds/where-builds-run.md": 2786,
    "cli/overview.md": 40619,
    "cli/ployz-ts.md": 2161,
    "cli/templates.md": 1667,
    "deploy/deployments.md": 4853,
    "deploy/docker-image.md": 8834,
    "deploy/follow-a-deployment.md": 5292,
    "deploy/github.md": 10000,
    "deploy/history-and-rollback.md": 1786,
    "deploy/zero-downtime.md": 8480,
    "environments/environments.md": 2205,
    "environments/preview-environments.md": 625,
    "getting-started/introduction.md": 3247,
    "getting-started/quick-start.md": 5332,
    "getting-started/the-basics.md": 2860,
    "observe/activity.md": 2330,
    "observe/analytics.md": 6050,
    "observe/logs.md": 11530,
    "observe/metrics.md": 8994,
    "observe/uptime.md": 4410,
    "production-checklist.md": 4112,
    "self-hosting.md": 1788,
    "servers/add-a-server.md": 32018,
    "servers/devices-and-keys.md": 10060,
    "servers/manage-servers.md": 11176,
    "servers/recovery-code.md": 13337,
    "servers/remove-a-server.md": 6274,
    "servers/upgrade-servers.md": 9329,
    "services/backups.md": 4658,
    "services/cloudflare-tunnel.md": 4134,
    "services/configs.md": 5588,
    "services/databases.md": 5569,
    "services/domains.md": 13401,
    "services/move-copy-or-restore-a-volume.md": 2919,
    "services/private-networking.md": 16182,
    "services/regions.md": 14238,
    "services/scaling.md": 14397,
    "services/services.md": 9161,
    "services/variables.md": 15542,
    "services/volumes.md": 10252,
    "troubleshooting/app-not-reachable.md": 18042,
    "troubleshooting/builds.md": 12480,
    "troubleshooting/deployments.md": 22183,
    "troubleshooting/servers.md": 36373,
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
