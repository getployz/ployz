# Set up Ployz

These steps install the Ployz CLI, sign you in to Ployz Cloud and give your coding agent the
Ployz tools. Run them in order. Each step is safe to run again.

## 1. Install the CLI

```sh
curl -fsSL https://ployz.sh | sh
```

This installs `ployz` to `/usr/local/bin`. If that directory isn't writable, the script runs
`sudo`, which may ask the user for a password. To install without `sudo`, use a directory on
the user's `PATH` instead:

```sh
mkdir -p ~/.local/bin
curl -fsSL https://ployz.sh | INSTALL_BIN_DIR="$HOME/.local/bin" sh
```

Check it with `ployz --version`.

Pass `--why "<goal>"` to every other `ployz` command you run: a coding agent's command without it
exits 2 and does nothing. `ployz --help` lists the commands. You don't need `--json`: Ployz
recognizes a coding agent and answers in JSON on every command that takes `--json`, one object
per result and one per line for a stream. A command line Ployz can't parse is still refused in
text.

## 2. Sign in

```sh
ployz login --json --why "sign the user in to Ployz"
```

If the result has `"status": "signed_in"`, the user is already signed in; go to step 3.
Otherwise it has a `url` and a `code`. Show both to the user and ask them to open the link,
check that the code matches, and click **Approve**. Then wait for the approval:

```sh
ployz login --wait --why "wait for the user to approve the sign-in"
```

If the user has no Ployz account, or isn't there to approve, start in a sandbox instead. One call
gives you a key and an organization of your own, with no sign-in.

```sh
curl -fsS -X POST https://ployz.dev/api/agent/signup
```

Put the `key` from the reply before every `ployz` command, as in
`PLOYZ_KEY=<key> ployz deploy`. A command with the key acts in the sandbox. Set it on each
command, because a shell you open later doesn't keep an `export`. With root SSH to the user's
server, also set `PLOYZ_CONNECT=ssh://root@HOST`, add the server from this computer with
`ployz server add root@HOST --accept-new-host-key`, and deploy with `ployz deploy --yes`: the server trusts this
computer's device, which signs your deploys. Give the user the `claimUrl`.
They open it and sign in with GitHub to keep what you built. Ployz starts removing the sandbox and
its projects 24 hours after the call unless someone keeps it. Custom domains, CI keys, invites,
billing and GitHub wait for a claim. Once they keep it, run `ployz login` without `PLOYZ_KEY`,
give them the link to approve, then `ployz login --wait`. Check that `ployz status` names them and
the kept organization. If it names someone else, run `ployz logout` and sign in again for them to
approve; if only the organization differs, run `ployz org use <organization>`. Your deploys then run as
theirs and ask nobody. Leave `PLOYZ_KEY` off from then on. Ask them for the `ployz device approve …` command
**Account** shows beside their passkey, and run it with `--yes`, so their servers trust them too. See
https://ployz.dev/docs/account/try-without-an-account.

In a sandbox, `ployz login --agent` waits for a claim, because it makes a token. In step 3, skip it
and register `ployz mcp` with the sandbox key instead. If `ployz` is already registered, remove
it first with `claude mcp remove -s user ployz`.

```sh
claude mcp add -s user ployz -e PLOYZ_KEY=<key> -- ployz mcp
```

In Codex, run `codex mcp add ployz --env PLOYZ_KEY=<key> -- ployz mcp` instead, after
`codex mcp remove ployz` if it is already registered.

## 3. Add the Ployz tools

`ployz mcp` serves the Ployz tools over MCP. Register it with the agent you are running in:

```sh
claude mcp add -s user ployz -- ployz mcp
```

In Codex, run `codex mcp add ployz -- ployz mcp` instead. If the server is already registered,
leave it as it is.

Then ask the user to give `ployz mcp` an agent login, from their own terminal, for the
environments you may deploy to. It doesn't use the sign-in from step 2, and its tools fail until
there is one:

```sh
ployz login --agent --env staging
```

It asks the user to confirm the agent's key, so you can't run it for them.

An agent app that can't run `ployz` on this computer can use the Ployz tools from Ployz Cloud
instead. Add `https://ployz.dev/mcp` as a remote MCP server, for example
`claude mcp add --transport http ployz https://ployz.dev/mcp`. The app opens the browser for the
user to sign in and pick an organization. This works on ployz.dev only, not on a Self-hosted
Cloud.

## 4. Finish

Tell the user:

> Ployz is set up. The CLI is installed, the Ployz tools are registered, and you're signed in.
> Restart or reload your agent so it picks up the tools.

Leave out any step that didn't succeed, with what went wrong.

In a sandbox, the user isn't signed in. Replace "and you're signed in" with "and I'm working in a
sandbox", and give them the `claimUrl` to open within 24 hours.
