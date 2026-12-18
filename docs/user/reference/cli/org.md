---
title: ployz org
description: "List, make or switch Organizations"
---

<!-- Generated from `ployz --help`; don't edit. Regenerate with `PLOYZ_BLESS=1 cargo nextest run -p ployz cli::reference`. -->

## ployz org

List, make or switch Organizations

```sh
ployz org [OPTIONS] [COMMAND]
```

## ployz org build-order

Show or set the Organization's Build Order: which Builders a Git Service's build tries, in turn, after its Preferred Builder (SERVICE.preferredBuilder). A change applies to the next build. auto tries GitHub first, skipping it at once where the repository has no ployz-build.yml workflow.

```sh
ployz org build-order [OPTIONS] [order]
```

| Argument | What it does |
| --- | --- |
| `<order>` | The Build Order to set; without it, shows the current one. One of `auto`, `servers-only`, `github-then-servers`, `servers-then-github`, `github-only`. |

Needs `org:settings`. See [builds/where-builds-run.md](../../builds/where-builds-run.md).

## ployz org leave

Leave the Organization you act in. Its last owner cannot leave. A signed-in device moves to another of your Organizations. Asks first; --yes skips that.

```sh
ployz org leave [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `-y, --yes` | Leave without asking. |

```text
Examples:
  ployz org leave
  ployz org leave --yes
```

See [cli/overview.md](../../cli/overview.md).

## ployz org ls

List the Organizations you can act in

```sh
ployz org ls [OPTIONS]
```

## ployz org new

Make an Organization you own. Its slug comes from --slug, else the name; when another Organization has it, Cloud adds a suffix and prints the slug it picked. This device then acts in the new Organization. Your other sign-ins stay where they are.

```sh
ployz org new [OPTIONS] <name>
```

| Argument | What it does |
| --- | --- |
| `<name>` | Its name, up to 64 characters. |
| `--slug <SLUG>` | Its slug, from which its dashboard URL is made; defaults to the name. |

```text
Examples:
  ployz org new "Acme Corp"
  ployz org new "Acme Corp" --slug acme
```

See [account/organizations.md](../../account/organizations.md).

## ployz org rm

Delete the Organization you act in. Remove its Projects first (ployz project rm). Every Server is unpaired: Cloud's key and every device key are cleared on it. A Server that doesn't confirm keeps the Organization, disabled, until the same command confirms it. Asks yes or no first; --yes answers it.

```sh
ployz org rm [OPTIONS] <organization>
```

| Argument | What it does |
| --- | --- |
| `<organization>` | Organization, from ployz org ls. |
| `-y, --yes` | Delete it without asking. |

See [account/organizations.md](../../account/organizations.md).

## ployz org use

Act in another of your Organizations from this device

```sh
ployz org use [OPTIONS] <organization>
```

| Argument | What it does |
| --- | --- |
| `<organization>` | Organization, from ployz org ls. |

See [cli/overview.md](../../cli/overview.md).

## ployz org asks

Show or change what an agent asks a person first across the Organization. An Environment's own setting, from ployz env asks, comes before these

```sh
ployz org asks [OPTIONS]
```

| Argument | What it does |
| --- | --- |
| `--agent-deploys <AGENT_DEPLOYS>` | Whether every deploy an agent makes asks a person first: ask or allow. Leave it out to keep it as it is. One of `ask`, `allow`. |
| `--destructive-deploys <DESTRUCTIVE_DEPLOYS>` | Whether an agent's deploy that removes a Service or deletes Volume data asks a person first: ask or allow. Leave it out to keep it as it is. One of `ask`, `allow`. |
| `--server-removals <SERVER_REMOVALS>` | Whether an agent's Server removal asks a person first: ask or allow. Leave it out to keep it as it is. One of `ask`, `allow`. |

```text
Examples:
  ployz org asks
  ployz org asks --agent-deploys allow
  ployz org asks --server-removals ask
```

Needs `environments:approvals`.

## ployz org rename

Change the Organization's display name. Its slug, and so its URL, stays the same

```sh
ployz org rename [OPTIONS] <NAME>
```

| Argument | What it does |
| --- | --- |
| `<NAME>` | The new display name, up to 64 characters. |

```text
Examples:
  ployz org rename "Acme Corp"
```

Needs `org:settings`.

## ployz org invite

Commands: ls

```sh
ployz org invite [OPTIONS] [COMMAND]
```

## ployz org invite ls

List the Organization's pending invites with each one's ID, the email it names if any, the role it grants, who made it and when it expires

```sh
ployz org invite ls [OPTIONS]
```

```text
Examples:
  ployz org invite ls
```

Needs `members:manage`.

## ployz org member

Commands: ls, invite, role, rm

```sh
ployz org member [OPTIONS] [COMMAND]
```

## ployz org member ls

List the Organization's members with each one's name, email, role and join date, and which one is you

```sh
ployz org member ls [OPTIONS]
```

```text
Examples:
  ployz org member ls
```

Needs `members:read`.

## ployz org member invite

Make an invite link that adds whoever opens it as a member. It works once and lasts 7 days

```sh
ployz org member invite [OPTIONS] [EMAIL]
```

| Argument | What it does |
| --- | --- |
| `<EMAIL>` | Who the link is for, e.g. bob@example.com. Cloud emails it there when email is on. The link works for anyone who has it. |
| `--role <ROLE>` | The role it grants: admin or member (default member). One of `admin`, `member`. |

```text
Examples:
  ployz org member invite bob@example.com
  ployz org member invite bob@example.com --role admin
```

Needs `members:manage`.

## ployz org member role

Change a member's role in the Organization. It takes effect at once. Only an owner can make or remove an owner, and the last owner stays one.

```sh
ployz org member role [OPTIONS] <MEMBER> <ROLE>
```

| Argument | What it does |
| --- | --- |
| `<MEMBER>` | The member's email, e.g. bob@example.com, or their name if no other member shares it. |
| `<ROLE>` | The member's new role: owner, admin or member. One of `owner`, `admin`, `member`. |
| `-y, --yes` | Go ahead without asking. |

```text
Examples:
  ployz org member role bob@example.com admin
  ployz org member role Bob member
```

Needs `members:manage`.

## ployz org member rm

Remove a member from the Organization, or revoke a pending invite. Removing a member permanently deletes their Organization Tokens and agent connections there and ends their devices' access to its Servers through Ployz Cloud. Their passkeys and devices stay trusted on its Servers until you remove them with ployz device rm --left. A revoked invite's link stops working at once; inviting again makes a new link.

```sh
ployz org member rm [OPTIONS] [MEMBER]
```

| Argument | What it does |
| --- | --- |
| `<MEMBER>` | The member's email, e.g. bob@example.com, or their name if no other member shares it. |
| `--invite <INVITE>` | A pending invite to revoke instead, by its ID from the list of invites or by the email it names, e.g. bob@example.com. Give this or member, not both. |
| `-y, --yes` | Go ahead without asking. |

```text
Examples:
  ployz org member rm bob@example.com
  ployz org member rm Bob
  ployz org member rm --invite bob@example.com
```

Needs `members:manage`.

## ployz org token

Commands: ls, rm

```sh
ployz org token [OPTIONS] [COMMAND]
```

## ployz org token ls

List the Organization's Cloud tokens, CI keys' and agent logins', with each one's scope, owner and expiry. Owners and admins see every member's; others see their own

```sh
ployz org token ls [OPTIONS]
```

```text
Examples:
  ployz org token ls
```

Needs `org:read`.

## ployz org token rm

Revoke a Cloud token by ID. Whatever uses it, a CI job or an agent, is cut off at once

```sh
ployz org token rm [OPTIONS] <TOKEN>
```

| Argument | What it does |
| --- | --- |
| `<TOKEN>` | The token's ID, from ployz org token ls. |

```text
Examples:
  ployz org token rm 0b5d6c1e-1f0e-4a8e-9a43-3f4b7c2d9e10
```

Needs `org:read`.
