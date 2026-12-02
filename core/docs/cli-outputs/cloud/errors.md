# Ployz Cloud CLI outputs: errors

Captured by cloud/run.sh against a seeded local Ployz Cloud (dashboard verify), signed in as ada@example.com unless noted. Cloud URL varies per run.

## Not signed in (fresh HOME, PLOYZ_CLOUD_URL set)

### not signed in: status

```console
$ ployz status
# exit 0
```

stdout:
```
signed in as = no one
```

stderr:
```
next: ployz login
```

### not signed in: status --json

```console
$ ployz status --json
# exit 0
```

stdout:
```
{
  "attention": [],
  "deploying": [],
  "environment": null,
  "identity": null,
  "next": "ployz login",
  "scope": {
    "environment": null,
    "link": null,
    "project": null
  },
  "staged": null
}
```

### not signed in: key ls

```console
$ ployz key ls
# exit 1
```

stderr:
```
error: Not signed in to Cloud.
next: ployz login
```

### not signed in: key ls --json

```console
$ ployz key ls --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"unauthenticated","details":{"next":"ployz login"},"message":"Not signed in to Cloud."}}
```

### not signed in: org ls

```console
$ ployz org ls
# exit 1
```

stderr:
```
error: Not signed in to Cloud.
next: ployz login
```

### not signed in: org ls --json

```console
$ ployz org ls --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"unauthenticated","details":{"next":"ployz login"},"message":"Not signed in to Cloud."}}
```

### not signed in: github ls

```console
$ ployz github ls
# exit 1
```

stderr:
```
error: Not signed in to Cloud.
next: ployz login
```

### not signed in: github ls --json

```console
$ ployz github ls --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"unauthenticated","details":{"next":"ployz login"},"message":"Not signed in to Cloud."}}
```

### not signed in: domain ls

```console
$ ployz domain ls
# exit 1
```

stderr:
```
error: Not signed in to Cloud.
next: ployz login
```

### not signed in: domain ls --json

```console
$ ployz domain ls --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"unauthenticated","details":{"next":"ployz login"},"message":"Not signed in to Cloud."}}
```

### not signed in: deployment ls

```console
$ ployz deployment ls
# exit 1
```

stderr:
```
error: Not signed in to Cloud.
next: ployz login
```

### not signed in: deployment ls --json

```console
$ ployz deployment ls --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"unauthenticated","details":{"next":"ployz login"},"message":"Not signed in to Cloud."}}
```

### not signed in: deploy --plan

```console
$ ployz deploy --plan
# exit 1
```

stderr:
```
error: Not signed in to Cloud.
next: ployz login
```

### not signed in: deploy --plan --json

```console
$ ployz deploy --plan --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"unauthenticated","details":{"next":"ployz login"},"message":"Not signed in to Cloud."}}
```

### not signed in: logs

```console
$ ployz logs
# exit 1
```

stderr:
```
error: Not signed in to Cloud.
next: ployz login
```

### not signed in: logs --json

```console
$ ployz logs --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"unauthenticated","details":{"next":"ployz login"},"message":"Not signed in to Cloud."}}
```

### not signed in: ps

```console
$ ployz ps
# exit 1
```

stderr:
```
error: Not signed in to Cloud.
next: ployz login
```

### not signed in: ps --json

```console
$ ployz ps --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"unauthenticated","details":{"next":"ployz login"},"message":"Not signed in to Cloud."}}
```

### not signed in: cloud reset -y

```console
$ ployz cloud reset -y
# exit 1
```

stderr:
```
error: Not signed in to Cloud.
next: ployz login
```

### not signed in: cloud reset -y --json

```console
$ ployz cloud reset -y --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"unauthenticated","details":{"next":"ployz login"},"message":"Not signed in to Cloud."}}
```

### logout when not signed in

```console
$ ployz logout
# exit 0
```

stdout:
```
Not signed in.
```

### logout when not signed in --json

```console
$ ployz logout --json
# exit 0
```

stdout:
```
{
  "cloud": null,
  "device": null,
  "servers": null,
  "signed_out": false
}
```

## Unreachable Cloud

### login, Cloud unreachable

```console
$ ployz login
# exit 1
```

stderr:
```
error: Could not reach Cloud at http://127.0.0.1:9.
  cause: Connection refused (os error 111)
```

### login, Cloud unreachable --json

```console
$ ployz login --json
# exit 1
```

stdout:
```
{"error":{"cause":["error sending request","client error (Connect)","tcp connect error","Connection refused (os error 111)"],"code":"unavailable","details":null,"message":"Could not reach Cloud at http://127.0.0.1:9."}}
```

### key ls, key against unreachable Cloud

```console
$ ployz key ls
# exit 1
```

stderr:
```
error: PLOYZ_KEY holds a Ployz Cloud token, and those no longer work. Make a CI key with ployz key add --ci --env ENV, and set PLOYZ_KEY to what it prints.
```

### key ls, key against unreachable Cloud --json

```console
$ ployz key ls --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"unauthenticated","details":null,"message":"PLOYZ_KEY holds a Ployz Cloud token, and those no longer work. Make a CI key with ployz key add --ci --env ENV, and set PLOYZ_KEY to what it prints."}}
```

### login --json, URL that is not a Ployz Cloud

```console
$ ployz login --json
# exit 2
```

stdout:
```
{"error":{"cause":[],"code":"invalid_argument","details":null,"message":"Cloud answered HTTP 405"}}
```

## Bad PLOYZ_KEY

### bogus PLOYZ_KEY: status

```console
$ ployz status
# exit 1
```

stderr:
```
error: PLOYZ_KEY holds a Ployz Cloud token, and those no longer work. Make a CI key with ployz key add --ci --env ENV, and set PLOYZ_KEY to what it prints.
```

### bogus PLOYZ_KEY: status --json

```console
$ ployz status --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"unauthenticated","details":null,"message":"PLOYZ_KEY holds a Ployz Cloud token, and those no longer work. Make a CI key with ployz key add --ci --env ENV, and set PLOYZ_KEY to what it prints."}}
```

### bogus PLOYZ_KEY: key ls

```console
$ ployz key ls
# exit 1
```

stderr:
```
error: PLOYZ_KEY holds a Ployz Cloud token, and those no longer work. Make a CI key with ployz key add --ci --env ENV, and set PLOYZ_KEY to what it prints.
```

### bogus PLOYZ_KEY: key ls --json

```console
$ ployz key ls --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"unauthenticated","details":null,"message":"PLOYZ_KEY holds a Ployz Cloud token, and those no longer work. Make a CI key with ployz key add --ci --env ENV, and set PLOYZ_KEY to what it prints."}}
```

### bogus PLOYZ_KEY: org ls

```console
$ ployz org ls
# exit 1
```

stderr:
```
error: PLOYZ_KEY holds a Ployz Cloud token, and those no longer work. Make a CI key with ployz key add --ci --env ENV, and set PLOYZ_KEY to what it prints.
```

### bogus PLOYZ_KEY: org ls --json

```console
$ ployz org ls --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"unauthenticated","details":null,"message":"PLOYZ_KEY holds a Ployz Cloud token, and those no longer work. Make a CI key with ployz key add --ci --env ENV, and set PLOYZ_KEY to what it prints."}}
```

### bogus PLOYZ_KEY: deployment ls

```console
$ ployz deployment ls
# exit 1
```

stderr:
```
error: PLOYZ_KEY holds a Ployz Cloud token, and those no longer work. Make a CI key with ployz key add --ci --env ENV, and set PLOYZ_KEY to what it prints.
```

### bogus PLOYZ_KEY: deployment ls --json

```console
$ ployz deployment ls --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"unauthenticated","details":null,"message":"PLOYZ_KEY holds a Ployz Cloud token, and those no longer work. Make a CI key with ployz key add --ci --env ENV, and set PLOYZ_KEY to what it prints."}}
```

## Usage errors (clap)

### key add without --ci or a key

```console
$ ployz key add
# exit 2
```

stderr:
```
error: the following required arguments were not provided:
  <line|--ci>

Usage: ployz key add <line|--ci>

For more information, try '--help'.
```

### key add without --ci or a key --json

```console
$ ployz key add --json
# exit 2
```

stdout:
```
{"error":{"cause":[],"code":"invalid_argument","details":null,"message":"the following required arguments were not provided:\n  <line|--ci>\n\nUsage: ployz key add --json <line|--ci>\n\nFor more information, try '--help'."}}
```

### org use without a slug

```console
$ ployz org use
# exit 2
```

stderr:
```
error: the following required arguments were not provided:
  <organization>

Usage: ployz org use <organization>

For more information, try '--help'.
```

### unknown subcommand

```console
$ ployz org frobnicate
# exit 2
```

stderr:
```
error: unrecognized subcommand '<WORD>'

Usage: ployz org [OPTIONS] [COMMAND]

For more information, try '--help'.
```

### bad build-order value

```console
$ ployz org build-order sideways
# exit 2
```

stderr:
```
error: invalid value '<VALUE>' for '[order]'
  [possible values: auto, servers-only, github-then-servers, servers-then-github, github-only]

For more information, try '--help'.
```

### domain add without a service

```console
$ ployz domain add
# exit 2
```

stderr:
```
error: the following required arguments were not provided:
  <service>

Usage: ployz domain add <service> [host]

For more information, try '--help'.
```

