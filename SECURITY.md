# Security Policy

## Supported versions

| Version | Supported | Status |
| ------- | --------- | ------ |
| 0.4.x   | ✅        | Active development and security updates |
| < 0.4   | ❌        | End of life, no security updates |

We fix security issues in the latest 0.4 release and ship the fix as a new release. Upgrade to get it.

The rules below describe 0.4. Unreleased `main` has no 15-minute dashboard session, so each signature takes the passkey itself, and no Protected environments.

## Reporting a vulnerability

1. **Don't** disclose it publicly, and don't open a public issue or pull request.
2. Report it privately through GitHub: **Security → Report a vulnerability** on this repository. Or email `security@ployz.dev`.
3. Include:
   - what the vulnerability is, and which version or commit you tested;
   - the steps to reproduce it;
   - the role or credential the attacker starts with (see below), and what they end up able to do.

We'll confirm we've received it, keep you updated while we fix it, and credit you in the release notes unless you'd rather we didn't.

## The short version

Ployz runs your apps on **your own Servers**. **Ployz Cloud** holds your settings, runs the dashboard and coordinates deploys, but it can't get your Servers to run anything you didn't sign.

**None of these can get your Servers to run anything without a trusted signature: your passkey, this browser for 15 minutes after you used your passkey, an approved computer, an automatic deploy rule you signed, or root on the Server itself.**

Think of it as three zones:

1. **On your Servers: trusted.** Anyone logged into one of your Servers (root, or a user in its `ployz` group), and any computer you've approved with `ployz device approve`, can do anything across the whole cluster: deploy, read every secret and Volume. We don't try to protect your cluster from people you've let onto it.
2. **Your apps: boxed in.** Your containers run what you deployed. They can talk to your other apps in the same Organization, but they must not get out onto the Server, reach Ployz's own API, or touch another Organization.
3. **Everything outside: not trusted.** The internet, Ployz Cloud itself, other Organizations, and any token or agent that isn't on an approved computer. A CI or agent key is trusted only to roll out a new image, variables and start command of something a person already signed, inside the environments it was given. Volumes, data loss, domains, ports, registry logins and anything else need a person. The promise above is about this zone.

Rule of thumb: **outside getting in is a bug we want to hear about. Inside doing inside things is how it works.**

## Who can already do what

How serious a report is depends on which of these lines it crosses.

- **Logged into a Server** (root or the `ployz` group): everything, on every Server. Each Server holds the cluster's sealing key, so it can read every secret and Volume, and it can approve a device on every other Server.
- **An approved computer** (your CLI, or an agent running it): everything, on every Server it's approved on. There's no partial approval.
- **Organization owner or admin**: full control of the Organization in Cloud (members, keys, permission rules, Protected environments). Signing anything onto your Servers still needs their passkey or an approved computer.
- **Member**: what the Organization's permission rules allow. In a Protected environment, their deploys wait for an owner or admin.
- **Tokens, CI keys and agent keys**: what their rules allow. On your Servers they can only roll out a new image, variables and start command of something a person already signed, inside the environments they were given, and they can't change mounts, domains, ports or registry logins, or delete Services, Volumes or data.
- **Remote agents** (the MCP connector, the dashboard's agent panel): no signing power. They restart, stop and start what you deployed, and drain or upgrade a Server, without asking. A new version waits for a person to deploy it, and so does anything destructive unless you set it to **Allow**. An agent running your CLI on an approved computer is you.
- **Your repository, Dockerfile and build recipe**: Ployz builds and runs what they say. Anyone who can change them is trusted for the deploys that use them.

## In scope

- Someone who isn't signed in reads or changes data, or runs code.
- **Ployz Cloud, or a Cloud-only credential (session, agent token), on its own and at any moment, gets secrets or Volume data out, adds a Server, a Device or a key your Servers accept signatures from, or gets a Server to run a workload without a trusted signature for it.** This is the one we most want to hear about. A dashboard session in the 15 minutes after someone used their passkey counts as that person's signature for what the dashboard signs, except changes to who and what your Servers trust (Servers, devices, keys, Private Access, backups and the Sealing Key's recovery), which take the passkey itself. What a session signed stands after those 15 minutes only if a Server saw it signed within them. Cloud alone doing any of this otherwise, or stretching or widening a session, is in scope.
- A CI or agent key changes anything beyond the image, variables and start command of a signed version, reaches outside its environments, or removes something.
- A member gets past a Protected environment's approval, or past a permission rule.
- A user of one Organization reads or changes another Organization's resources.
- **An app (container) gets out of its box:** onto the Server, into Ployz's own API on any Server, or into another Organization.
- A removed Device, key or member keeps working after removal.
- A webhook, callback or claim link works without its secret or signature.

## Low severity (still welcome)

We'd still like these, and we fix them. They rate low because the attacker already has the same power through normal features:

- An attack that needs someone already logged into a Server (root or the `ployz` group), an approved computer, or an owner or admin role.
- An attack that needs a malicious repository, Dockerfile or image that someone with deploy rights chose to deploy.
- An attack from Ployz Cloud that only works if it waits for a person to deliberately do something rare, such as a Volume restore or a Server removal, then tampers with it. Waiting for routine operations, such as git push deploys or CI rollouts, doesn't count: report those as in scope.

If you can reach one of these with less privilege, it's in scope at a higher severity.

## Out of scope

- Versions before 0.4.
- Reports based only on automated scanner output, with no working attack.
- Self-hosted Ployz Cloud deployments the reporter misconfigured.
- The intended behaviour listed below.

## Intended behaviour (not a vulnerability)

- **An approved Device has full access.** There's no partial Device. Approving a computer, including one an agent drives, gives it everything on those Servers. Remove it with `ployz device rm`.
- **Agent detection is a convenience, not a boundary.** Permission rules for agents running on your own computer rely on detecting the agent harness, and an agent can hide that. Rules for remote agents and CI keys are enforced by credential.
- **Anyone logged into one Server reaches the whole cluster.** That includes root and users in the `ployz` group. Each Server holds the cluster's sealing key and can approve a device on the other Servers. If you don't trust someone with your whole cluster, don't give them a login on any of its Servers.
- **A Git Service's image is whatever your own Server, or GitHub Actions in your repository, builds from the signed commit and recipe.** Floating base-image tags and package registries are trusted at build time.
- **An Organization's containers reach each other.** On its private network, every container can reach the Organization's other services, preview environments included.
- **Approving is your call.** If you sign or approve a change that runs hostile code, Ployz runs it.

## Severity

Rate a report by the real privilege the attack needs. If it needs a login on a Server, an approved computer, or the owner or admin role, use `PR:H`. Use `S:C` only when the impact reaches another Organization, Ployz Cloud itself, or a Server the attacker doesn't control.
