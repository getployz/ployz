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
    "account/connect-an-agent.md": 5317,
    "account/deploy-with-ai-agents.md": 1918,
    "account/notifications.md": 7411,
    "account/organizations.md": 15559,
    "account/permissions.md": 6924,
    "account/security.md": 6316,
    "account/try-without-an-account.md": 5562,
    "builds/build-resources-and-cache.md": 6763,
    "builds/overview.md": 4637,
    "builds/railpack-and-dockerfiles.md": 8343,
    "builds/where-builds-run.md": 2786,
    "cli/overview.md": 41517,
    "cli/ployz-ts.md": 2161,
    "cli/templates.md": 4819,
    "deploy/deployments.md": 4853,
    "deploy/docker-image.md": 8786,
    "deploy/follow-a-deployment.md": 5292,
    "deploy/github.md": 10000,
    "deploy/history-and-rollback.md": 1786,
    "deploy/zero-downtime.md": 8486,
    "environments/environments.md": 12472,
    "environments/preview-environments.md": 9000,
    "getting-started/introduction.md": 3251,
    "getting-started/quick-start.md": 5625,
    "getting-started/the-basics.md": 2821,
    "observe/activity.md": 2330,
    "observe/analytics.md": 6050,
    "observe/logs.md": 11675,
    "observe/metrics.md": 8994,
    "observe/uptime.md": 4637,
    "production-checklist.md": 4112,
    "self-hosting.md": 1788,
    "servers/add-a-server.md": 34723,
    "servers/devices-and-keys.md": 11838,
    "servers/manage-servers.md": 11489,
    "servers/recovery-code.md": 13467,
    "servers/remove-a-server.md": 7180,
    "servers/upgrade-servers.md": 9329,
    "services/backups.md": 5986,
    "services/cloudflare-tunnel.md": 11019,
    "services/configs.md": 6342,
    "services/databases.md": 6573,
    "services/domains.md": 14650,
    "services/move-copy-or-restore-a-volume.md": 8693,
    "services/private-networking.md": 16182,
    "services/regions.md": 16208,
    "services/scaling.md": 16090,
    "services/services.md": 9436,
    "services/variables.md": 17001,
    "services/volumes.md": 12932,
    "troubleshooting/app-not-reachable.md": 18126,
    "troubleshooting/builds.md": 12516,
    "troubleshooting/deployments.md": 22300,
    "troubleshooting/servers.md": 36518,
    "troubleshooting/trace.md": 5328,
    "troubleshooting/volumes.md": 15650,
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
