#!/usr/bin/env python3
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ROOT_BUDGET = 5_000
DESCRIPTION_BUDGET = 1_024
GRANDFATHERED_DESCRIPTION_CEILINGS = {
    "verify-acme-issuance": 1427,
    "verify-approval-binding": 1613,
    "verify-bridge-notes": 1170,
    "verify-caddy-load": 1291,
    "verify-drain-copy": 1093,
    "verify-machine-order": 1077,
    "verify-pool-ownership": 1637,
    "verify-published-acks": 1493,
    "verify-region-placement": 1119,
    "verify-retired-fence": 1149,
    "verify-upgrade-attempt": 1565,
    "verify-volume-delete": 1035,
}
USER_DOCS = ["docs/user/*.md"]
STABLE_ONLY_COMMANDS = {"volume failover", "volume start-anyway"}
DOC_GLOBS = ["AGENTS.md", "**/AGENTS.md", "**/CLAUDE.md", "**/CODING_STANDARDS.md", "**/DESIGN.md",
             ".agents/**/*.md", ".claude/**/*.md"]
EXT = "rs|ts|tsx|js|mjs|cjs|md|json|ya?ml|toml|sh|py|sql|css|html|txt|lock"
PATH = re.compile(rf"`((?:\.{{1,2}}/|[\w.-]+/)[\w./$~@#+-]*\.(?:{EXT})|[\w.-]+/[\w./$~@#+-]+/)`")
SYMBOL = re.compile(r"`([a-z][a-z0-9]*(?:[A-Z][a-z0-9]+)+|[a-z][a-z0-9]*(?:_[a-z0-9]+)+|[A-Z][a-z0-9]+(?:[A-Z][a-z0-9]*)+"
                    r"|[A-Z]\w+::[a-z_]\w*)(?:\(\)(?:\.\w+)?)?`")
CODE_EXT = "rs|ts|tsx|js|mjs|cjs|py|sh|sql|css"
BARE_FILE = re.compile(rf"`([\w-]+(?:\.[\w-]+)*\.(?:{CODE_EXT}))`")
COMMENT = re.compile(r"^\s*(?://|/\*|\*(?:\s|/|$)|#(?:\s|$)|--\s)|\s//\s.*$")
SKILL_SCRATCH_TEST_PREFIX = "scratch_"
FOREIGN = {"consumeOne", "createSession", "redeemDeviceCode", "parent_not_active", "preview_evaluate", "t3_thread_send",
           "spa_write_cachefile", "ployz.sh"}
REMOVED_MAY_RETURN = {
    "approval_ls": "#5479", "config_write": "#5483", "copies_left_pending": "#5483", "copies_not_serving": "#5483",
    "delete_now": "#5528", "deployment_cancel": "#5483", "deployment_list": "#5483", "deployment_show": "#5483",
    "deployment_start": "#5483", "domain_check": "#5483", "domain_remove": "#5483", "domain_set": "#5483",
    "environment_create": "#5483", "environment_protect": "#5483", "environment_remove": "#5483",
    "environment_setup": "#5483", "environment_show": "#5483", "no_server_answers": "#5483", "node_outcomes": "#5483",
    "organization_rules": "#5136", "project_create": "#5483", "project_remove": "#5483", "project_rename": "#5483",
    "region_list": "#5483", "region_rename": "#5483", "routes_not_acked": "#5483", "routes_stale_address": "#5483",
    "server_add": "#5483", "server_show": "#5483", "service_action": "#5483", "service_add": "#5483",
    "service_remove": "#5483", "service_rename": "#5483", "service_show": "#5483", "service_update": "#5483",
    "skip_deploy": "#5483", "this_server": "#5483", "until_minutes": "#5483", "volume_add": "#5483",
    "volume_mirror": "#5483", "volume_move": "#5483", "volume_remove": "#5483", "volume_restore": "#5483",
    "volume_show": "#5483", "volume_update": "#5483", "waiting_on": "#5528", "AwaitableQuery": "#5528",
    "ClusterQuery": "#5528", "useStoreWriter": "#5528", "store.route-data.ts": "#5528",
    "uptime.route-data.ts": "#5528", "seed-sealed.ts": "#5479", "SetVolumeCopy": "#5454",
    "VolumeInOtherRegion": "#4374", "operations.server.ts": "#5479",
}
LINK = re.compile(r"\]\(([^)#\s]+)(?:#[^)]*)?\)")
CODE = re.compile(r"```.*?```|`[^`\n]+`", re.S)
CALL = re.compile(r"(?:^[ \t>]*|[`$|&;(] ?|sudo |[A-Za-z]+: |[A-Z_]+=\S+ )ployz(?: +--json| +--(?:why|context|connect)[ =](?:'[^']*'|\S+))*"
                  r"((?: +[a-z][a-z0-9-]*(?=$|[\s`\"),;]))+)", re.M)
VERB = re.compile(r":\s*Verb\s*=\s*Verb::\w+\(\s*\"([^\"]+)\"")
PUBLISHED = re.compile(r"path: \[[^]]+\]")
GONE = re.compile(r"\"(ployz )?([a-z][a-z-]*( [a-z][a-z-]*)*)( --[a-z-]+)? is gone")
DOCS_LINE = re.compile(r"^- \*\*Docs:\*\* (.*)")
DOCS_REF = re.compile(r"([\w/.-]+\.md)(?:#([\w-]+))?")
REMOVED_DOCS_MAY_RETURN = {
    "account/agent-sidebar.md#approve-or-deny-a-deploy": "#5365",
    "account/agent-sidebar.md#approve-several-steps-at-once": "#5534",
    "account/agent-sidebar.md#what-it-can-do-on-your-servers": "#5534",
    "account/connect-an-agent.md#approve-a-deploy": "#5365",
    "account/permissions.md#give-ci-one-job": "#5534",
    "builds/build-resources-and-cache.md#cap-cpu-memory-and-cache": "#5534",
    "builds/build-resources-and-cache.md#give-builds-more-time": "#5534",
    "cli/overview.md#deploy-from-ci": "#5534",
    "cli/overview.md#deploy-without-a-key": "#5534",
    "cli/overview.md#follow-and-inspect-deployments": "#5534",
    "deploy/deployments.md#after-a-server-upgrade-deploy-each-unsigned-service-once": "#5534",
    "deploy/deployments.md#confirm-a-deploy-that-deletes-data": "#5534",
    "deploy/deployments.md#deploy-from-an-approved-device": "#5534",
    "deploy/deployments.md#deploy-from-ci-with-a-key": "#5534",
    "deploy/deployments.md#save-without-deploying": "#5534",
    "deploy/docker-image.md#deploy-each-new-image-without-a-prompt": "#5041",
    "deploy/github.md#add-a-service-from-a-repository": "#5534",
    "deploy/github.md#approve-a-rule-for-deploys-on-push": "#5534",
    "deploy/github.md#choose-the-git-branch": "#5534",
    "deploy/github.md#deploy-a-monorepo": "#5534",
    "deploy/github.md#deploy-on-push": "#5534",
    "deploy/history-and-rollback.md#forget-older-versions": "#5534",
    "deploy/history-and-rollback.md#redeploy-or-cancel-a-deployment": "#5534",
    "deploy/history-and-rollback.md#undo-or-roll-back-a-saved-version": "#5534",
    "environments/environments.md#bring-productions-changes-into-staging": "#5534",
    "environments/environments.md#change-the-default-environment": "#5534",
    "environments/environments.md#get-a-deleted-one-back": "#5534",
    "environments/environments.md#start-with-an-empty-environment": "#5534",
    "environments/environments.md#sync-the-change-to-production": "#5534",
    "environments/environments.md#test-staging-at-its-own-address": "#5534",
    "environments/preview-environments.md#previews-dont-deploy-in-this-version": "#4756",
    "environments/preview-environments.md#shut-down-a-preview": "#4756",
    "environments/preview-environments.md#turn-on-preview-environments": "#4756",
    "environments/preview-environments.md#what-each-pull-request-gets": "#4756",
    "observe/logs.md#see-a-deployments-logs": "#5534",
    "observe/metrics.md#ask-an-agent": "#5534",
    "observe/metrics.md#spot-trouble-on-the-canvas": "#5534",
    "observe/uptime.md#check-right-after-a-deploy": "#5534",
    "observe/uptime.md#from-the-cli-or-an-agent": "#5534",
    "observe/uptime.md#good-to-know": "#5534",
    "observe/uptime.md#see-a-services-uptime": "#5534",
    "servers/add-a-server.md#choose-a-name-and-cloudflare-tunnel-first": "#5479",
    "servers/devices-and-keys.md#add-a-ci-or-agent-key": "#5534",
    "servers/manage-servers.md#rename-a-region": "#5534",
    "servers/manage-servers.md#services-with-a-volume": "#5534",
    "servers/remove-a-server.md#clean-up-after-a-deleted-environment": "#5534",
    "services/configs.md#mount-it-into-a-service": "#5534",
    "services/configs.md#reference-a-services-variable": "#5534",
    "services/configs.md#set-file-permissions": "#5534",
    "services/domains.md#add-another-generated-domain": "#5534",
    "services/domains.md#check-a-domains-status": "#5534",
    "services/domains.md#move-a-domain-to-another-environment": "#5534",
    "services/move-copy-or-restore-a-volume.md#add-a-mirror": "#5534",
    "services/move-copy-or-restore-a-volume.md#check-on-a-mirror": "#5534",
    "services/move-copy-or-restore-a-volume.md#move-a-volume": "#5534",
    "services/move-copy-or-restore-a-volume.md#remove-a-mirror": "#5534",
    "services/move-copy-or-restore-a-volume.md#restore-a-snapshot": "#5534",
    "services/private-networking.md#change-a-services-private-name": "#5534",
    "services/regions.md#a-new-environments-region": "#5534",
    "services/regions.md#good-to-know": "#5534",
    "services/regions.md#run-a-service-in-more-than-one-region": "#5534",
    "services/regions.md#set-an-environments-region": "#5534",
    "services/regions.md#when-a-volume-is-outside-the-region": "#5534",
    "services/regions.md#when-no-server-is-in-the-region": "#5534",
    "services/scaling.md#move-a-replica": "#5534",
    "services/scaling.md#run-replicas-on-chosen-servers": "#5534",
    "services/scaling.md#steer-where-replicas-go": "#5534",
    "services/services.md#rename-a-service": "#5534",
    "services/variables.md#generate-a-value": "#5534",
    "services/variables.md#paste-many-at-once": "#5534",
    "services/variables.md#reference-another-services-variable": "#5534",
    "services/variables.md#rename-a-variable": "#5534",
    "services/volumes.md#detach-a-volume": "#5534",
    "services/volumes.md#share-a-volume": "#5534",
    "troubleshooting/deployments.md#deploy-says-a-service-must-build-again-from-an-earlier-upload": "#5534",
    "troubleshooting/volumes.md#a-move-says-the-other-server-cant-start-the-service": "#5534",
    "troubleshooting/volumes.md#ployz-keeps-a-copy-that-may-hold-writes-no-other-server-has": "#5534",
}


def tracked(root: Path, globs: list[str] = DOC_GLOBS) -> list[str]:
    out = subprocess.run(["git", "ls-files", "-z", *globs], cwd=root, capture_output=True, check=True).stdout
    return sorted({p for p in out.decode().split("\0") if p and (root / p).is_file()})


def exists(root: Path, doc: Path, ref: str, files: set[str], dirs: set[str]) -> bool:
    is_dir = ref.endswith("/")
    ref = ref.split("#")[0].rstrip("/")
    if ref.startswith("#/"):
        ref = "dashboard/src/" + ref[2:]
    if re.match(r"[A-Z_]+/", ref) or any(c in ref for c in "$<*{"):
        return True
    if (doc.parent / ref).exists() or re.search(r"(^|/)(\.verify|evidence)/|\.(log|pid|db|jsonl)$", ref):
        return True
    candidates = {(base / ref).resolve().relative_to(root.resolve(), walk_up=True)
                  for base in (doc.parent, root, root / "core", root / "dashboard")}
    while ref.startswith(("./", "../")):
        ref = ref.split("/", 1)[1]
    anchored = ref.split("/")[0] in {p.name for p in root.iterdir()}
    parent = ref.rsplit("/", 1)[0]
    if not anchored and (is_dir or not any(d == parent or d.endswith("/" + parent) for d in dirs)):
        return True
    if any(f == ref or f.endswith("/" + ref) for f in files) or any(d == ref or d.endswith("/" + ref) for d in dirs):
        return True
    # Last, since each asks a new git process.
    return any(subprocess.run(["git", "check-ignore", "-q", "--no-index", str(rel)], cwd=root).returncode == 0
               for rel in candidates if not str(rel).startswith(".."))


def symbols_in_code(root: Path, names: set[str]) -> set[str]:
    if not names:
        return set()
    found = set()
    words = {n.split("::")[-1] for n in names}
    pattern = "|".join(sorted(re.escape(w) for w in words))
    out = subprocess.run(["git", "grep", "-hwE", pattern, "--", "core", "dashboard", "minter", "scripts", ".agents",
                          ":!*.md", ":!**/docs/**", ":!scripts/*agent-docs.py"], cwd=root, capture_output=True, text=True).stdout
    present = {w for line in out.splitlines() if not COMMENT.match(line)
               for w in re.findall(r"\w+", COMMENT.sub("", line)) if w in words}
    for n in names:
        if n.split("::")[-1] in present:
            found.add(n)
    return found


def command_paths(root: Path) -> set[str]:
    def grep(pattern: re.Pattern, *paths: str) -> list[str]:
        return subprocess.run(["git", "grep", "-hoE", pattern.pattern, "--", *paths], cwd=root,
                              capture_output=True, text=True).stdout.splitlines()
    verbs = root / "core/crates/ployz/src/handlers/verbs.rs"
    found = set(VERB.findall(verbs.read_text())) if verbs.exists() else set()
    found.add("help")
    found |= {" ".join(re.findall(r'"([^"]+)"', line)) for line in grep(PUBLISHED, "dashboard/src/*.commands.server.ts")}
    gone = {GONE.search(line).group(2) for line in grep(GONE, "core/crates/*.rs", ":!*test*")}
    live_roots = {path.split()[0] for path in found}
    return found | {path for path in gone if path.split()[0] in live_roots}


def unknown_calls(text: str, paths: set[str]) -> list[str]:
    groups = {" ".join(p.split()[:i]) for p in paths for i in range(1, len(p.split()))}
    bad = {}
    for code in CODE.finditer(text):
        for call in CALL.finditer(code.group()):
            parent = ""
            for word in call.group(1).split():
                path = f"{parent} {word}".strip()
                if path in paths:
                    break
                if path in groups:
                    parent = path
                    continue
                line = text.count("\n", 0, code.start() + call.start()) + 1
                children = sorted({p.split()[len(parent.split())] for p in paths | groups if p.startswith(f"{parent} ")})
                takes = f"; `ployz {parent}` takes {', '.join(children)}" if parent else ""
                bad[line, path] = f"{line}: `ployz {path}` is not a command{takes}"
                break
    return list(bad.values())


def anchors(text: str) -> set[str]:
    slugs: list[str] = []
    seen: dict[str, int] = {}
    for heading in re.findall(r"^#+\s+(.*)", re.sub(r"```.*?```", "", text, flags=re.S), re.M):
        slug = re.sub(r"[^\w\- ]", "", re.sub(r"[`*_]", "", heading.strip().lower())).replace(" ", "-")
        seen[slug] = seen.get(slug, -1) + 1
        slugs.append(f"{slug}-{seen[slug]}" if seen[slug] else slug)
    return set(slugs)


def docs_refs(root: Path, removed: dict[str, str]) -> list[str]:
    problems, named, back = [], set(), set()
    for rel in tracked(root, [".agents/feature-map/*.md"]):
        for n, line in enumerate((root / rel).read_text().splitlines(), 1):
            m = DOCS_LINE.match(line)
            for page, anchor in DOCS_REF.findall(m.group(1)) if m else []:
                ref = f"{page}#{anchor}" if anchor else page
                named.add(ref)
                doc = next((d for d in (root / "docs/user" / page, root / page) if d.is_file()), None)
                if doc and (not anchor or anchor in anchors(doc.read_text())):
                    back.add(ref)
                elif ref not in removed:
                    problems.append(f"{rel}:{n}: `{ref}` is no docs/user page or heading; point it at where the section "
                                    f"moved, or if its feature was removed and may return, add it to "
                                    f"REMOVED_DOCS_MAY_RETURN in scripts/agent-docs.py with the removing PR")
    for ref in sorted(set(removed) & (back | (set(removed) - named))):
        problems.append(f"scripts/agent-docs.py: `{ref}` is back in docs/user or no feature map names it; drop it from "
                        f"REMOVED_DOCS_MAY_RETURN")
    return problems


def frontmatter(text: str) -> dict[str, str]:
    m = re.match(r"---\n(.*?)\n---\n", text, re.S)
    fields = {}
    key = None
    for line in (m.group(1).splitlines() if m else []):
        if key and line[:1].isspace():
            fields[key] = f"{fields[key]} {line.strip()}".strip().strip("'\"")
            continue
        key, _, v = line.partition(":")
        key = key.strip()
        fields[key] = re.sub(r"^[>|][-+]?$", "", v.strip()).strip("'\"")
    return fields


def check(root: Path, removed: dict[str, str] = REMOVED_MAY_RETURN,
          removed_docs: dict[str, str] = REMOVED_DOCS_MAY_RETURN) -> list[str]:
    problems = []
    docs = tracked(root)
    files = {f for f in subprocess.run(["git", "ls-files", "-z"], cwd=root, capture_output=True, check=True).stdout.decode().split("\0")
             if f and (root / f).exists()}
    dirs = {str(Path(f).parents[i]) for f in files if f for i in range(len(Path(f).parents) - 1)}
    symbol_refs: dict[str, list[str]] = {}
    named: set[str] = set()
    known = command_paths(root)
    for rel in docs:
        doc = root / rel
        text = doc.read_text()
        problems += [f"{rel}:{bad}" for bad in unknown_calls(text, known)]
        bare = re.sub(r"```.*?```", "", text, flags=re.S)
        for n, line in enumerate(bare.splitlines(), 1):
            for ref in LINK.findall(line):
                if "://" not in ref and not ref.startswith(("mailto:", "~", "/")) and not (doc.parent / ref).exists():
                    problems.append(f"{rel}: `{ref}` does not exist")
            for ref in PATH.findall(line):
                if "://" in ref or ref.startswith(("mailto:", "~", "/")):
                    continue
                if not exists(root, doc, ref, files, dirs):
                    problems.append(f"{rel}: `{ref}` does not exist")
            for name in BARE_FILE.findall(line):
                named.add(name)
                if name not in FOREIGN | set(removed) and not any(f == name or f.endswith("/" + name) for f in files):
                    problems.append(f"{rel}: `{name}` does not exist; fix the name, or if its code was removed and may "
                                    f"return, add it to REMOVED_MAY_RETURN in scripts/agent-docs.py with the removing PR")
            for sym in SYMBOL.findall(line):
                named.add(sym)
                if sym.startswith(SKILL_SCRATCH_TEST_PREFIX) or sym in FOREIGN:
                    continue
                symbol_refs.setdefault(sym, []).append(rel)
    for rel in tracked(root, USER_DOCS):
        problems += [f"{rel}:{bad}" for bad in unknown_calls((root / rel).read_text(), known | STABLE_ONLY_COMMANDS)]
    in_code = symbols_in_code(root, set(symbol_refs))
    for sym in sorted(set(symbol_refs) - in_code - set(removed)):
        for rel in sorted(set(symbol_refs[sym])):
            problems.append(f"{rel}: `{sym}` names no symbol in code; fix the name, or if its code was removed and may "
                            f"return, add it to REMOVED_MAY_RETURN in scripts/agent-docs.py with the removing PR")
    in_code |= {n for n in removed if any(f == n or f.endswith("/" + n) for f in files)}
    for name in sorted(set(removed) & (in_code | (set(removed) - named))):
        problems.append(f"scripts/agent-docs.py: `{name}` is back in code or no doc names it; drop it from REMOVED_MAY_RETURN")

    agents = root / "AGENTS.md"
    if agents.exists() and len(agents.read_bytes()) > ROOT_BUDGET:
        problems.append(f"AGENTS.md: {len(agents.read_bytes())} bytes, over the {ROOT_BUDGET}-byte budget for always-loaded text")

    for skills in [root / ".agents/skills", root / ".claude/skills"]:
        for entry in sorted(skills.iterdir()) if skills.is_dir() else []:
            skill = entry / "SKILL.md"
            if not skill.exists():
                problems.append(f"{entry.relative_to(root)}: no SKILL.md (dangling or empty skill)")
                continue
            meta = frontmatter(skill.read_text())
            if meta.get("name") != entry.name:
                problems.append(f"{skill.relative_to(root)}: name {meta.get('name')!r} differs from its folder")
            budget = GRANDFATHERED_DESCRIPTION_CEILINGS.get(entry.name, DESCRIPTION_BUDGET)
            if len(meta.get("description", "")) > budget:
                problems.append(f"{skill.relative_to(root)}: description is {len(meta['description'])} chars, over "
                                f"{budget}; it loads into every session")

    return problems + docs_refs(root, removed_docs)


if __name__ == "__main__":
    found = check(ROOT)
    print("\n".join(found))
    sys.exit(1 if found else 0)
