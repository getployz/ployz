---
name: ployz
description: Deploy and operate apps on Ployz servers with the `ployz` CLI: sign in, add servers, add Services and change their Settings, review and deploy, read logs. Relevant whenever a task mentions Ployz or the `ployz` command.
---

# Ployz CLI

This file tracks the latest Ployz release. The installed CLI is the source of truth for exact syntax:

- `ployz --help` and `ployz COMMAND --help` list the commands and their flags.
- `ployz schema --json` lists every command and Setting.
- `ployz explain SERVICE.SETTING` describes one Setting, with an example.
- Pass `--json` to every command you parse. stdout is then one JSON object, nothing prompts, and a failure carries the command to run next; see Output and errors.
- Pass `--why "<goal>"` to every command, as in `ployz --json --why "check the web deploy finished" ps`. Without it, a coding agent's command exits 2 and does nothing. Say the goal in general terms and name people by role, not by name: the reason goes to Ployz with the command name and how long it took, never its arguments or output.
- `ployz mcp` serves the Ployz tools over MCP: reads, staged edits, review and deploy, Servers and Volumes. Ployz Cloud does not support `service_logs` yet. Its instructions list what it leaves to the terminal. Register it with `claude mcp add -s user ployz -- ployz mcp` or `codex mcp add ployz -- ployz mcp`, then ask the user to run `ployz login --agent --env ENV` once. It acts as this computer's agent login, never the user's own, and an agent login can't answer approvals. Run other `ployz` commands with `PLOYZ_LOGIN=agent` to act as the agent too. A tool marked destructive can remove something live. When Ployz needs a person's yes, the tool returns a link for the user to approve, or says where a person does it; no tool takes an approval.

## Where commands act

- Commands act on your only Project and its default Environment. With more than one, pass `--project my-app --env production`, set `PLOYZ_PROJECT` and `PLOYZ_ENV`, or run `ployz link --project my-app --env production` once in the app's directory.
- `ployz status` shows who is signed in, where commands act, and what is staged, deploying or needs attention.
- `ployz login` signs in through the browser. With `--json` it prints the approval URL and code at once; show them to the user, then run `ployz login --wait`.
- `PLOYZ_KEY` (a CI key, or a sandbox's key) authenticates without `ployz login`.
- `ployz server add root@HOST` that starts a new Cluster first asks whether it trusts the user's passkeys. Under `--json` or with no terminal it stops with exit 4 before enrolling anything, listing each passkey with its check code, account and when it was added. Ask the user which to trust, then rerun with `--trust-passkey CODE` for each one, or with `--no-passkeys`. A passkey added later is approved on every Server with `ployz device approve CODE`, run on a computer the Servers trust.

## Deploy and change Services

- `ployz up` deploys the current directory: it creates and links a Project if needed, uploads, builds and deploys. In a Git checkout it uploads only the files Git keeps, tracked or not, so files Git ignores such as `.env` and `node_modules` stay home. Outside a Git checkout it uploads every file, so move secrets out first. In CI, always pass `--project`, or it creates a new Project named after the checkout.
- `ployz get SERVICE --json` shows every Setting of a Service, including unset ones with their defaults.
- `ployz set SERVICE.SETTING=VALUE` stages an edit; `ployz diff` shows what is staged, `ployz deploy` ships it and `ployz deploy --skip-deploy` saves it for the next deploy.
- Reach another Service by reference, so Ployz knows the two are linked: `ployz set 'web.env.API_URL=http://${{ api.PLOYZ_PRIVATE_DOMAIN }}:${{ api.PORT }}'`. Single-quote it: in double quotes the shell rejects `${{`. A typed `api.internal` comes back in `typed_addresses` with the reference to set instead.
- `ployz diff --json` carries a `version`; `ployz deploy --expect-version VERSION` deploys exactly that review or refuses with `conflict`.
- A destructive command without its confirmation fails with `confirmation_required` (a person at a terminal is asked instead), naming what goes; `details.retry` is the exact command that confirms it.
- A deploy, `up` or `deployment redeploy` that needs a person's yes stops with exit 4. Run it with `--approve link` (or set `PLOYZ_APPROVE=link`): it prints a link, waits for the user to approve it in Ployz Cloud, then deploys. Show the user the link. With `--no-wait` it prints the link and exits 4 at once; `details.next` is `ployz approval wait ID`, which waits for the approval and follows the deploy. Never approve it yourself. Through `ployz mcp`, a deploy comes back with a link the user approves in Ployz Cloud, and other removals say where a person does them. A denial comes back with their reason when they gave one, so don't retry it unless they ask.
- `ployz logs SERVICE` reads what Docker still holds on each Server. To search older lines, `ployz logs SERVICE --history --grep TEXT --since 2d` asks Ployz Cloud's log history instead, which keeps up to 30 days; it needs a CLI signed in to Cloud.

## Output and errors

- With `--json`, stdout carries one JSON object and nothing prompts. A failure is `{"error": {code, message, cause, details}}`. `cause` lists every underlying error, outermost first, and is empty when there are none; human output shows only the last, deepest one. Each of these is present only when it applies: `details.next`, the command to run next; `details.retry`, the corrected command; `details.did_you_mean`, the closest valid name; `details.valid_children`, every valid name.
- Exit codes: 0 success, 1 failure, 2 usage (a command-line mistake or an ambiguous name), 3 partial, 4 needs a yes nobody gave (a missing confirmation, or an approval link not approved yet or denied), 5 not allowed (role, token or protection).
- Nothing prompts or waits for a person when a coding agent runs `ployz`, or when there's no terminal: a yes-or-no question fails with exit 4 and `details.retry`, a deploy waiting on a passkey and `ployz github connect` return their link at once, and `server rm` follows Cloud's removal for one minute at most. `details.retry` adds `--yes`, which is the user's yes to give: show them what it does and let them run it.
