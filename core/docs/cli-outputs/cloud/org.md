# Ployz Cloud CLI outputs: org

Captured by cloud/run.sh against a seeded local Ployz Cloud (dashboard verify), signed in as ada@example.com unless noted. Cloud URL varies per run.

## org ls / use (second Organization babbage, owned by Ada)

### org ls

```console
$ ployz org ls
# exit 0
```

stdout:
```
ORGANIZATION	NAME	CURRENT
ada	Ada Lovelace's Projects	current
babbage	Babbage Labs	-
```

### org ls --json

```console
$ ployz org ls --json
# exit 0
```

stdout:
```
{
  "organizations": [
    {
      "current": true,
      "id": "5e77e9e8-f0c8-42ab-8dba-b022a1c1894c",
      "name": "Ada Lovelace's Projects",
      "slug": "ada"
    },
    {
      "current": false,
      "id": "b2899719-1de8-4dd6-9de6-f35246bdfd72",
      "name": "Babbage Labs",
      "slug": "babbage"
    }
  ]
}
```

### org (bare)

```console
$ ployz org
# exit 0
```

stdout:
```
List, make or switch Organizations

Usage: ployz org [OPTIONS] [COMMAND]

Commands:
  build-order  Show or set which Builders build Git Services, in turn
  leave        Leave the Organization you act in; this device moves to another of yours
  ls           List the Organizations you can act in
  new          Make an Organization you own; this device moves to it
  rm           Delete the Organization you act in, once it has no Project
  use          Act in another of your Organizations from this device
  member       Commands: ls, invite, role, rm
  invite       Commands: ls, revoke
  help         Print this message or the help of the given subcommand(s)

Options:
      --json                   Print the result as one JSON object on stdout; streams print one per line. A coding agent gets JSON without asking
      --connect <connect>      Reach the Servers through this connection instead of Cloud or a context [env: PLOYZ_CONNECT]
      --ssh-timeout <SECONDS>  SSH setup timeout in seconds [default: 20]
  -c, --context <context>      Act through this local context instead of the current one
      --color <WHEN>           When to color output; overrides NO_COLOR and CLICOLOR [default: auto] [possible values: auto, always, never]
      --why <REASON>           Why you are running this: the goal the command serves. Required when a coding agent runs ployz
  -h, --help                   Print help (see more with '--help')

```

### org use babbage

```console
$ ployz org use babbage
# exit 0
```

stdout:
```
This device now acts in Organization babbage.
```

### org use ada --json

```console
$ ployz org use ada --json
# exit 0
```

stdout:
```
{
  "organization": {
    "id": "5e77e9e8-f0c8-42ab-8dba-b022a1c1894c",
    "slug": "ada"
  }
}
```

### org use unknown

```console
$ ployz org use nope
# exit 1
```

stderr:
```
error: no Organization nope of yours
next: ployz org ls
```

### org use unknown --json

```console
$ ployz org use nope --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"not_found","details":{"next":"ployz org ls"},"message":"no Organization nope of yours"}}
```

## org build-order

### org build-order (show)

```console
$ ployz org build-order
# exit 0
```

stdout:
```
Auto: builds try GitHub, then your servers.
```

### org build-order --json

```console
$ ployz org build-order --json
# exit 0
```

stdout:
```
{
  "build_order": null,
  "builders": [
    "github",
    "servers"
  ]
}
```

### org build-order servers-only

```console
$ ployz org build-order servers-only
# exit 0
```

stdout:
```
Builds try your servers from the next build on.
```

### org build-order auto --json

```console
$ ployz org build-order auto --json
# exit 0
```

stdout:
```
{
  "build_order": null,
  "builders": [
    "github",
    "servers"
  ],
  "immediate": true
}
```

## org rm

### org rm ada without --yes

```console
$ ployz org rm ada
# exit 1
```

stderr:
```
error: This Organization still has Projects (blog, shop). Remove them first
```

### org rm ada --yes (has Projects)

```console
$ ployz org rm ada --yes
# exit 1
```

stderr:
```
error: This Organization still has Projects (blog, shop). Remove them first
```

### org rm ada --yes --json (has Projects)

```console
$ ployz org rm ada --yes --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"conflict","details":{"follow_up":{"environment":null,"kind":"remove","project":"blog"},"next":{"input":{"project":"blog"},"tool":"remove"},"projects":["blog","shop"]},"message":"This Organization still has Projects (blog, shop). Remove them first"}}
```

### org rm babbage while acting in ada

```console
$ ployz org rm babbage --yes
# exit 2
```

stderr:
```
error: This credential acts in Organization ada, not babbage. No changes made.
next: ployz org use babbage
```

### org rm babbage --yes (empty, acting in it)

```console
$ ployz org rm babbage --yes
# exit 0
```

stdout:
```
Removed Organization babbage.
```

stderr:
```
This device now acts in Organization ada.
```

### org ls after removal

```console
$ ployz org ls
# exit 0
```

stdout:
```
ORGANIZATION	NAME	CURRENT
ada	Ada Lovelace's Projects	current
```

### status after removing the acting Organization

```console
$ ployz status
# exit 0
```

stdout:
```
cloud = http://localhost:37769
organization = ada
signed in as = ada@example.com
needs attention = Name a Project: this Organization has more than one
```

stderr:
```
next: ployz link --project PROJECT
```

