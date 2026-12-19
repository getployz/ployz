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
    "account/agent-sidebar.md": 14268,
    "account/connect-an-agent.md": 7432,
    "account/deploy-with-ai-agents.md": 2649,
    "account/notifications.md": 7417,
    "account/organizations.md": 16383,
    "account/permissions.md": 8558,
    "account/security.md": 7124,
    "account/try-without-an-account.md": 5565,
    "builds/build-resources-and-cache.md": 6763,
    "builds/overview.md": 4710,
    "builds/railpack-and-dockerfiles.md": 8452,
    "builds/where-builds-run.md": 8684,
    "cli/overview.md": 65674,
    "cli/ployz-ts.md": 4699,
    "cli/templates.md": 5026,
    "deploy/deployments.md": 49288,
    "deploy/docker-image.md": 13858,
    "deploy/github.md": 28530,
    "deploy/history-and-rollback.md": 10006,
    "deploy/zero-downtime.md": 8486,
    "environments/environments.md": 12488,
    "environments/preview-environments.md": 9003,
    "getting-started/introduction.md": 3251,
    "getting-started/quick-start.md": 5625,
    "getting-started/the-basics.md": 3131,
    "observe/activity.md": 2330,
    "observe/analytics.md": 6050,
    "observe/logs.md": 13261,
    "observe/metrics.md": 9027,
    "observe/uptime.md": 4637,
    "production-checklist.md": 4398,
    "self-hosting.md": 22079,
    "servers/add-a-server.md": 34723,
    "servers/devices-and-keys.md": 11786,
    "servers/manage-servers.md": 11256,
    "servers/recovery-code.md": 13503,
    "servers/remove-a-server.md": 7220,
    "servers/upgrade-servers.md": 9568,
    "services/backups.md": 5986,
    "services/cloudflare-tunnel.md": 11019,
    "services/configs.md": 6456,
    "services/databases.md": 7289,
    "services/domains.md": 14862,
    "services/mirror-a-volume.md": 8084,
    "services/move-a-volume.md": 4319,
    "services/private-networking.md": 16778,
    "services/regions.md": 16218,
    "services/restore-a-volume.md": 1845,
    "services/scaling.md": 16359,
    "services/services.md": 9638,
    "services/variables.md": 18286,
    "services/volumes.md": 29653,
    "troubleshooting/app-not-reachable.md": 18154,
    "troubleshooting/builds.md": 12724,
    "troubleshooting/deployments.md": 52788,
    "troubleshooting/servers.md": 62443,
    "troubleshooting/trace.md": 5328,
    "troubleshooting/volumes.md": 15686,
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
