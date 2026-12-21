---
title: Regions
description: Give your servers a region, and a name that shows in Ployz Cloud.
---

A region is a label you give your servers, such as `fsn` for Falkenstein or `syd` for Sydney. A
server with no region is in `default`.

A service runs on any of your servers that takes services. To keep it in one region, open it,
pick the region under **Region**, and deploy; for counts in several, use
`ployz set 'web.replicas={"fsn":2}'`. A whole environment's region isn't in this release.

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
