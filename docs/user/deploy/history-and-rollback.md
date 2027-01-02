---
title: History and rollback
description: See the versions your servers keep, roll a service back to one, and follow what each deploy did.
---

Your servers keep the last 10 versions of each service you approved, what the last 10 pushes ran,
and a record of each deploy. Once new copies replace a service's old ones, servers stop accepting
the versions those ran, so a rollback needs approval. It works without Cloud.

## See a service's history

Open the environment's **History** in the sidebar. Each service shows:

- **Versions**: each version your servers keep, by its commit or digest, with its image and when
  it was signed or a push ran it. **Running** marks the version that runs now.
- **Deploys**: what each server started or refused, newest first.

A server that's off doesn't show what only it kept.

From the CLI, `ployz history` lists the versions and `ployz deployment ls` lists the deploys, each
with the services it started and on which servers. `ployz deployment show ID` shows how each copy
of one deploy ended.

## Roll back a service

1. In **History**, click **Roll back to this** beside the version you want. That stages it.
2. Click **Review and deploy**, then **Deploy** in the bottom bar. If settings change too, you
   see them first.
3. Approve with your passkey.

From the CLI, `ployz history restore web 3f9a2c1d7b40` stages the same rollback, by the version
`ployz history` shows, and `ployz deploy` ships it.

It restores the version's settings and image, but keeps today's replicas unless the
version splits them by region. A push that's still building leaves it alone; the next one ships.
Each deploy moves a tag to its newest image, so set an older one at its source.

## When a version can't come back

- **Only the last 10.** Deploy an older one again as a new change.
- **Its build is gone.** A server short of disk space keeps 3 old versions' images, then only the
  previous one. See [disk space](../builds/build-resources-and-cache.md#free-up-disk-space).
- **Removing a device.** A version only that device signed stops counting: servers refuse to start
  it again until a person deploys it again.
- **Sealed values.** A version carries its sealed values as your servers sealed them, so a
  rollback brings back the old value too. Set it again after you roll back if you rotated it.

Next: [follow a deployment](follow-a-deployment.md).
