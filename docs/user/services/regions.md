---
title: Regions
description: Give your servers a region, and a name that shows in Ployz Cloud.
---

A region is a label you give your servers, such as `fsn` for Falkenstein or `syd` for Sydney. A
server with no region is in `default`.

Keeping an environment, or a service's replicas, in chosen regions isn't available in this release.
A service you deploy now runs on any of your servers that takes services. A service whose signed
version already names a region, from an earlier release, keeps running in it.

## Give a server a region

```sh
ployz server set web-1 --region fsn
```

Choose any short name made of letters, digits, hyphens, underscores and dots. Servers with the
same name are in the same region. Upper and lower case are the same, so `FSN` is `fsn`.

## Name your regions

On the **Servers** page, click **Name regions**, give each region a display name, such as
`Falkenstein` for `fsn`, and click **Save names**. The server list shows each server's region by
its name.

Names show only in Ployz Cloud. Your servers place services by the region key, and nothing you
sign carries a name, so renaming a region changes nothing that runs.

Next: [run more replicas](scaling.md).
