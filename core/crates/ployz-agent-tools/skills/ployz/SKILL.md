---
name: ployz
description: Change and deploy an app with the Ployz tools, and hand a person what waits on them. Use to add or change a Service, Volume, Config or domain, to deploy or roll back, or when a call returns a link to approve.
---

# Change and deploy with Ployz

## Where you work

A Project holds Environments. An Environment holds Services, Volumes and Configs. Name them, never use IDs. A Project named without an Environment means its default Environment.

Start with `environment_show`. It lists every Project and Environment, what is staged and the latest Deployment.

## Stage, review, deploy

1. Stage the change. Configuration edits like `service_add`, `service_update`, `volume_add`, `config_write` and `domain_add` change nothing that runs until you deploy. Read `service_inspect` before you change a Service.
2. Call `review`. It shows each staged change, what the deploy destroys, broken references and the `version` that pins the deploy to this review.
3. Tell the person what will change and what it destroys.
4. Call `deploy` with that `version`, on its own, never beside another call. `services` ships only the ones named. `skip_deploy` saves without deploying.
5. Follow the Deployment until it ends: make the call in `next` when the result has it, otherwise call `deployment_show` with the Deployment number it gives. Never read the latest Deployment instead. A failure names its Server, step and reason.

Call `discard` to drop staged changes. Call `history` to stage a past Saved revision back, or with `undo` only the reverse of what it changed. `service_start`, `service_stop`, `service_restart` and Server and Volume actions aren't staged, and can still wait on a person.

## When a call waits on a person

A deploy, a Service stop or restart, or a Server or Volume action can wait on a person. The result says so and gives a link.

- Give the person the link and say what it approves, like "Deploy shop/production".
- Don't retry the call or work around it. You can't approve anything, and no tool takes an approval.
- They approve it with their passkey, or deny it. It runs as you asked for it.
- Then make the call in `next` when the result has it, like `proposal_status` for a proposal, otherwise `deployment_show` with the Deployment number it gives. Never read the latest Deployment instead. If you can't read how it went, tell the person.
- If what you asked for changed before they approved, nothing runs. Review again and ask again.

Other removals, like removing a Server or an Environment, can be refused instead. Tell the person it needs them and where, as the refusal says: in Ployz Cloud, or the `ployz` command it names.

## Refusals

A refusal carries `retry` (a complete call to repeat) and `next` (the calls to make now). When `writes` is `unknown`, make the `next` call before anything else.

A deploy that would delete a Volume's data is refused with the Volumes it names. Ask the person. Send `accept_volume_loss` only for the Volumes they agreed to lose, with the refusal's `version`.

## Not here

Secrets, tokens, adding a Server, `exec`, live logs and `up` happen in the person's terminal. Name the command, like `printf %s "$VALUE" | ployz set web.env.API_KEY --secret`.
