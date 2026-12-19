---
title: History and rollback
description: See the versions your servers keep, roll a service back to one, and follow what each deploy did.
---

Your servers keep the last 10 versions of each service they ran, each with the signature that
approved it, and a record of each deploy. That history lives on your servers, not in Ployz Cloud,
so you can roll back even when Cloud is down.

<!-- TODO(PR-19): reconcile labels, menus and the flow below with the browser-direct dashboard's Versions view. -->

## See a service's versions

Open a service, then **Versions**. Each row is a version a server ran: its image or commit, who
signed it and when. **Live** marks the version that runs now. The list comes straight from your
servers, so a server that's off doesn't show the versions only it kept.

## Roll back a service

1. In **Versions**, open the **⋮** of the version you want back and choose **Roll back**.
2. Review the staged change in the bottom bar.
3. Click **Deploy** and approve with your passkey.

The rollback runs that version's image by the digest it ran then, so every server runs the same
image even after the tag moved. It lasts until your next deploy or push changes that service
again. To keep it, revert the commit in Git or set the image back.

## When a version can't come back

- **Only the last 10.** An older version is gone from your servers. Deploy it again as a new
  change.
- **Removing a device.** A version only that device signed stops counting: servers refuse to start
  it again until a person deploys it again.
- **Sealed values.** A version carries its sealed values as your servers sealed them, so a
  rollback brings back the old value too. Set it again after you roll back if you rotated it.

Next: [deploy on push](github.md#deploy-on-push).
