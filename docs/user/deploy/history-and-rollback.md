---
title: History and rollback
description: See the versions your servers keep, roll a service back to one, and follow what each deploy did.
---

Your servers keep the last 10 versions of each service they ran, each with the signature that
approved it, and a record of each deploy. Once new copies replace a service's old ones, servers
stop accepting every version the old ones ran, so a rollback needs your approval. It works even
with Cloud down.

## See a service's history

Open the environment's **History** in the sidebar. Each service shows:

- **Versions**: each signed version your servers keep, with its digest, image and when it was
  signed. **Running** marks the version that runs now.
- **Deploys**: what each server started or refused, newest first, with when and which version.

The page reads straight from your servers, so a server that's off doesn't show what only it
kept. A service whose copies run different versions says so.

From the CLI, `ployz history` lists the versions and `ployz deployment ls` lists the deploys, each
with the services it started and on which servers. `ployz deployment show ID` shows how each copy
of one deploy ended.

## Roll back a service

1. In **History**, click **Roll back to this** beside the version you want back. That stages the
   changes from what runs now to that version.
2. Click **Review and deploy**, then **Deploy** in the bottom bar.
3. Approve with your passkey.

From the CLI, `ployz history restore web 3f9a2c1d7b40` stages the same rollback, by the version
`ployz history` shows, and `ployz deploy` ships it.

The rollback brings back that version's settings, its image included, as the digest it ran then.
It lasts until a deploy changes that service again, and every deploy moves a tag to its newest
image. To keep it, set the image back where it comes from too.

## When a version can't come back

- **Only the last 10.** Deploy an older one again as a new change.
- **Removing a device.** A version only that device signed stops counting: servers refuse to start
  it again until a person deploys it again.
- **Sealed values.** A version carries its sealed values as your servers sealed them, so a
  rollback brings back the old value too. Set it again after you roll back if you rotated it.

Next: [follow a deployment](follow-a-deployment.md).
