# Ployz Cloud CLI outputs: auth

Captured by cloud/run.sh against a seeded local Ployz Cloud (dashboard verify), signed in as ada@example.com unless noted. Cloud URL varies per run.

## login from scratch, human (killed after 5s while it waits)

### login, waiting for approval (timed out by the capture)

```console
$ ployz login
# exit 124
```

stderr:
```
Open http://localhost:37769/device?user_code=HLAWHSUB&device=aa5tx5njl3 and confirm the code HLAWHSUB.
Waiting for approval... 
```

### login --wait --json, waiting (timed out by the capture)

```console
$ ployz login --wait --json
# exit 124
```

stdout:
```
{"at":"2026-12-02T08:07:59Z","event":"note","message":"Open http://localhost:37769/device?user_code=HLAWHSUB&device=aa5tx5njl3 and confirm the code HLAWHSUB."}
{"at":"2026-12-02T08:07:59Z","event":"note","message":"Waiting for approval..."}
```

## login: pending, then approved

### login --json (prints page and code at once)

```console
$ ployz login --json
# exit 0
```

stdout:
```
{
  "code": "SCMSCVFF",
  "expires_in": 1800,
  "next": "ployz login --wait",
  "status": "pending",
  "url": "http://localhost:37769/device?user_code=SCMSCVFF&device=zfnrpjd7ch"
}
```

### login again while pending --json (resumes the same code)

```console
$ ployz login --json
# exit 0
```

stdout:
```
{
  "code": "SCMSCVFF",
  "expires_in": 1799,
  "next": "ployz login --wait",
  "status": "pending",
  "url": "http://localhost:37769/device?user_code=SCMSCVFF&device=zfnrpjd7ch"
}
```

### login after approval (human, resumes the pending code)

```console
$ ployz login
# exit 0
```

stdout:
```
Signed in to http://localhost:37769 as ada@example.com in Organization ada.
```

stderr:
```
Open http://localhost:37769/device?user_code=SCMSCVFF&device=zfnrpjd7ch and confirm the code SCMSCVFF.
Waiting for approval... Server 0123456789abcdef0123456789abcdef couldn't give this command access: invalid management connections This computer isn't approved on your servers yet; run ployz login again once one is back.
```

### login when already signed in

```console
$ ployz login
# exit 0
```

stdout:
```
Signed in to http://localhost:37769 as ada@example.com in Organization ada.
```

stderr:
```
Server 0123456789abcdef0123456789abcdef couldn't give this command access: invalid management connections This computer isn't approved on your servers yet; run ployz login again once one is back.
```

### login when already signed in --json

```console
$ ployz login --json
# exit 0
```

stdout:
```
{"at":"2026-12-02T08:08:16Z","event":"note","message":"Signed in to http://localhost:37769 as ada@example.com in Organization ada."}
{"at":"2026-12-02T08:08:16Z","event":"note","message":"Server 0123456789abcdef0123456789abcdef couldn't give this command access: invalid management connections This computer isn't approved on your servers yet; run ployz login again once one is back."}
{"account":{"email":"ada@example.com","id":"1129bda5-bec7-4f60-90ce-5dcd0d8c8f62","name":"Ada Lovelace"},"cloud":"http://localhost:37769","device":{"code":"zfnrpjd7chlkerbofc44","failures":[],"omitted":[],"status":"unreachable"},"organization":{"id":"5e77e9e8-f0c8-42ab-8dba-b022a1c1894c","slug":"ada"},"status":"signed_in"}
```

## status, signed in

### status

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

### status --json

```console
$ ployz status --json
# exit 0
```

stdout:
```
{
  "attention": [
    {
      "message": "Name a Project: this Organization has more than one",
      "next": "ployz link --project PROJECT",
      "reason": "ambiguous"
    }
  ],
  "deploying": [],
  "environment": null,
  "identity": {
    "account": {
      "email": "ada@example.com",
      "id": "1129bda5-bec7-4f60-90ce-5dcd0d8c8f62",
      "name": "Ada Lovelace"
    },
    "cloud": "http://localhost:37769",
    "credential": "device",
    "organization": {
      "id": "5e77e9e8-f0c8-42ab-8dba-b022a1c1894c",
      "slug": "ada"
    }
  },
  "next": "ployz link --project PROJECT",
  "scope": {
    "environment": null,
    "link": null,
    "project": null
  },
  "staged": null
}
```

## logout

### logout

```console
$ ployz logout
# exit 0
```

stdout:
```
Signed out of http://localhost:37769.
```

### logout again

```console
$ ployz logout
# exit 0
```

stdout:
```
Not signed in.
```

### logout --json

```console
$ ployz logout --json
# exit 0
```

stdout:
```
{
  "cloud": "http://localhost:37769",
  "device": "2be56438-ecb7-4d8f-86c4-a8f1cf02a36f",
  "servers": {
    "confirmed": [],
    "unconfirmed": []
  },
  "signed_out": true
}
```

