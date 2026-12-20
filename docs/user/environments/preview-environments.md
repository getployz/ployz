---
title: Preview environments
description: Test a pull request in an environment of its own.
---

Preview environments, a copy of your app for each pull request, aren't available in this release.
To test a branch before it reaches production, give it an environment of its own:

1. [Create an environment](environments.md#create-staging), like `staging`, with the services
   you need.
2. Stage the image your branch built: `ployz set --env staging web.image=ghcr.io/acme/web:my-branch`.
3. Deploy it with `ployz deploy --env staging`, and try your app there.

Next: [get ready for production](../production-checklist.md).
