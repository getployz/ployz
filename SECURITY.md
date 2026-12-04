# Security Policy

## Supported versions

| Version | Supported | Status |
| ------- | --------- | ------ |
| 0.4.x   | ✅        | Active development and security updates |
| < 0.4   | ❌        | End of life, no security updates |

We fix security issues in the latest 0.4 release and ship the fix as a new release. Upgrade to get it.

## Reporting a vulnerability

1. **Don't** disclose it publicly, and don't open a public issue or pull request.
2. Report it privately through GitHub: **Security → Report a vulnerability** on this repository. Or email `security@ployz.dev`.
3. Include:
   - what the vulnerability is, and which version or commit you tested;
   - the steps to reproduce it;
   - the role or credential the attacker starts with (see below), and what they end up able to do.

We'll confirm we've received it, keep you updated while we fix it, and credit you in the release notes unless you'd rather we didn't.

## How Ployz is built, and what we protect

Ployz runs your workloads on **your own Servers**. **Ployz Cloud** stores your configuration, runs the dashboard and coordinates deploys. It is not trusted to decide what your Servers run.

The property everything else rests on:

> **Ployz Cloud, or anyone holding only a Cloud credential, can't make your Servers read your secrets or Volumes, or reach the host, unless a key your Servers trust signed that change or a rule that covers it.**

Your Servers trust two kinds of key: a **Device** (the key on a computer you approved with `ployz device approve`) and the keys you chose when you set the cluster up. A passkey approves changes in the dashboard. A CI key is trusted only to ship a new image of a version a trusted key already signed. Everything else (agent tokens, Cloud sessions) acts in Cloud and needs a trusted signer's approval to reach your Servers.

## Who can already do what

The severity of a report depends on which of these boundaries it crosses.

- **Root on a Server**: full control of that Server, and of every secret and Volume in the cluster, because each Server holds the cluster's sealing key. It can also approve a Device on the other Servers.
- **An approved Device** (a person's CLI, or an agent running it): full access on every Server it's approved on. It signs deploys, exec, Volume changes and host access unattended.
- **Organization owner or admin**: full control of the Organization in Cloud, including Protected environments, members, keys and permission rules. Combined with a passkey or Device, that means full control of the Organization's Servers.
- **Member**: can change and deploy what the Organization's permission rules allow. In a Protected environment, a member's deploys, stops and restarts wait for an owner or admin.
- **CI key**: deploys to the environments it's bound to. On your Servers, it can only change the image of a version a trusted key already signed. It can't remove Services, Volumes or data.
- **Agents**: a remote agent (the MCP connector, the dashboard's agent panel) holds no trusted key, so it proposes and a person approves. An agent running your CLI on your computer acts as you.
- **Your repository, Dockerfile and build recipe**: Ployz builds and runs what they say. Anyone who can change them is trusted for the deploys that use them.

## In scope

- Someone who isn't signed in reads or changes data, or runs code.
- **Ployz Cloud, or a Cloud-only credential (session, agent token), gets a Server to run a workload that opens a secret or Volume or reaches the host, without a trusted signature for that change.** This is the one we most want to hear about.
- A CI key changes anything beyond the image of a signed version, or removes something.
- A member gets past a Protected environment's approval, or past a permission rule.
- A user of one Organization reads or changes another Organization's resources.
- A container reaches another Organization's containers or Servers, or the Ployz daemon's own API, without a credential.
- A removed Device, key or member keeps working after removal.
- A webhook, callback or claim link works without its secret or signature.

## Low severity (still welcome)

We'd still like these, and we fix them. They rate low because the attacker already has the same power through normal features:

- An attack that needs root on a Server, an approved Device, or an owner or admin role.
- An attack that needs a malicious repository, Dockerfile or image that someone with deploy rights chose to deploy.
- Traffic between containers of the **same** Organization on its own private network, including preview environments of that Organization's own repositories.

If you can reach one of these with less privilege, it's in scope at a higher severity.

## Out of scope

- Versions before 0.4.
- Reports based only on automated scanner output, with no working attack.
- Self-hosted Ployz Cloud deployments the reporter misconfigured.
- The intended behaviour listed below.

## Intended behaviour (not a vulnerability)

- **An approved Device has full access.** There's no partial Device. Approving a computer, including one an agent drives, gives it everything on those Servers. Remove it with `ployz device rm`.
- **Agent detection is a convenience, not a boundary.** Permission rules for agents running on your own computer rely on detecting the agent harness, and an agent can hide that. Rules for remote agents and CI keys are enforced by credential.
- **Root on one Server reaches the whole cluster.** Each Server holds the cluster's sealing key and can relay a Device approval to the other Servers.
- **A Git Service's image is whatever your own Server, or GitHub Actions in your repository, builds from the signed commit and recipe.** Floating base-image tags and package registries are trusted at build time.
- **Approving is your call.** If you sign or approve a change that runs hostile code, Ployz runs it.

## Severity

Rate a report by the real privilege the attack needs. If it needs root on a Server, a Device, or the owner or admin role, use `PR:H`. Use `S:C` only when the impact reaches another Organization, Ployz Cloud itself, or a Server the attacker doesn't control.
