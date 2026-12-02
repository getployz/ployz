# Ployz Cloud CLI outputs: key

Captured by cloud/run.sh against a seeded local Ployz Cloud (dashboard verify), signed in as ada@example.com unless noted. Cloud URL varies per run.

## key (keys live on Servers; the seed's one Server never answers)

### key ls

```console
$ ployz key ls
# exit 1
```

stderr:
```
error: Server 0123456789abcdef0123456789abcdef couldn't give this command access: invalid management connections
```

### key ls --json

```console
$ ployz key ls --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"unavailable","details":{"refused":[{"machine_id":"0123456789abcdef0123456789abcdef","message":"invalid management connections"}],"unreachable":[]},"message":"Server 0123456789abcdef0123456789abcdef couldn't give this command access: invalid management connections"}}
```

### key add --ci without --env

```console
$ ployz key add --ci --name ci
# exit 2
```

stderr:
```
error: Name at least one environment the key may deploy to with --env. Nothing changed.
```

### key add --ci, more than one Project

```console
$ ployz key add --ci --env production --name ci
# exit 2
```

stderr:
```
error: Name a Project: this Organization has more than one
next: ployz link --project PROJECT --env production
```

### key add --ci --project shop

```console
$ ployz key add --ci --env production --name ci --project shop
# exit 1
```

stderr:
```
error: Server 0123456789abcdef0123456789abcdef couldn't give this command access: invalid management connections
```

### key add --ci --project shop --json

```console
$ ployz key add --ci --env production --name ci --project shop --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"unavailable","details":{"refused":[{"machine_id":"0123456789abcdef0123456789abcdef","message":"invalid management connections"}],"unreachable":[]},"message":"Server 0123456789abcdef0123456789abcdef couldn't give this command access: invalid management connections"}}
```

### key rm, not a key code

```console
$ ployz key rm ci
# exit 2
```

stderr:
```
error: invalid Device code: 10 base32 characters
```

### key rm, unknown code

```console
$ ployz key rm aaaaaaaaaa
# exit 1
```

stderr:
```
error: Server 0123456789abcdef0123456789abcdef couldn't give this command access: invalid management connections
```

### key rm, unknown code --json

```console
$ ployz key rm aaaaaaaaaa --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"unavailable","details":{"refused":[{"machine_id":"0123456789abcdef0123456789abcdef","message":"invalid management connections"}],"unreachable":[]},"message":"Server 0123456789abcdef0123456789abcdef couldn't give this command access: invalid management connections"}}
```

