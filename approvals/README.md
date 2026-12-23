# Approval page

A static page where a person reads what a request would change and signs it with a passkey. It's served from a domain of its own, so what a person reads and the passkey they use don't depend on Ployz Cloud.

Cloud says what it would like to change. The page works out the rest itself:

- It reads what runs now from the Servers. Each one first proves it holds the Cluster's key, which the person read from their own Server.
- It builds the statement to sign and shows what changes. It never signs bytes Cloud sent.
- It refuses a request with a field it doesn't know, a change that doesn't fit what runs, or a Cluster this browser hasn't added.
- It compares the specs it would sign with what runs, value by value, and refuses when it has no line for a difference.
- It names a Server that didn't answer, and never calls a Service new while one is silent.

Making a passkey here changes nothing about the passkeys you made on Ployz Cloud's domain. Your Servers keep accepting those until you remove them, so the page adds no protection before then. Ployz Cloud doesn't send anyone to this page yet.

## Build

Build the SDK first with `pnpm sdk` in `dashboard/`. Then, in `approvals/`:

```bash
pnpm install
APPROVALS_DOMAIN=approve.example.net APPROVALS_CLOUD=https://cloud.example.com pnpm build
```

| Setting | Value |
| --- | --- |
| `APPROVALS_DOMAIN` | The page's own domain. Passkeys belong to it, so moving the page means making new ones |
| `APPROVALS_CLOUD` | The https origin of the one Ployz Cloud this copy takes requests from |
| `APPROVALS_RELAY` | The relay it reaches Servers through. `https://relay.ployz.dev` when unset |

Use a domain registered for the page alone. The build refuses a Cloud at the page's domain or under it, because that Cloud could use the page's passkeys.

The same commit, settings and SDK files give the same bytes in `dist/`, so anyone can check a hosted copy against their own build.

## Serve

Serve `dist/` over https from the root of the domain:

- Send every header in `dist/_headers` with every file. Some static hosts read that file themselves.
- Answer 404 for any path that isn't in `dist/`. Never serve `/.well-known/webauthn`, which would let other domains use the page's passkeys.
- Give nobody at Cloud a way to change the files, the domain's DNS or its certificates.

## What Cloud answers

Cloud keeps each request under an unguessable ID of 32 hex digits and opens `https://<domain>/#/r/<id>`. The page sends no cookies. Cloud allows the page's origin and the `content-type` header through CORS.

| Route | Does |
| --- | --- |
| `GET /approval/<id>` | Answers the request, in the form `src/request.ts` reads, or 404 once it's gone |
| `POST /approval/<id>/read-key` | Takes a signed step that lets this browser read the Servers for 29 days. Carries it to them and answers what each said |
| `POST /approval/<id>/answer` | Takes a deploy's specs and signed versions, or a signed key step. Answers `{"refused": "why"}` when it's turned down |

A deploy request holds `{v, kind: "deploy", cluster, servers, members, patch, pins}`, and a trust request `{v, kind: "trust", cluster, servers, members, key}`.
