# Feature map

Each file covers one area of the dashboard: what is in it, how a user reaches it, the accessible names to drive it with, and its traps. The handles were recorded against the seed. If a name in a file no longer matches `snapshot -i`, the UI changed: fix the file in the same PR.

| Area | Seeded entry point |
| --- | --- |
| [Canvas and service inspector](canvas-and-inspector.md) | `/cloud/ada/shop/production` |
| [Unpublished changes and Deploy](changes-and-deploy.md) | `/cloud/ada/shop/production`, the **Details** button |
| [Environments: New environment, Copied from and Sync](environments.md) | the `button "Environment: production"` menu → **New environment**; `/cloud/ada/shop/fix-api` |
| [Organization: projects, servers and settings](organization.md) | `/cloud/ada/~` |

Not mapped yet: an Environment's Logs, Analytics and History pages (`ENV/logs.tsx`, `ENV/analytics.tsx`, `ENV/history.tsx`), the Project Settings page beyond its Environments sheet (`ENV/settings/`), Previews (`ENV/previews/`), Server detail (`~/servers/$serverId`), the Servers sub-pages (`~/servers/public-networking/`, `private-networking.tsx`, `builds.tsx`), Activity (`~/activity`), proposal approval (`approve.$proposalId`) and the **Agent** panel. Read their source before driving them.

Paths below shorten `dashboard/src/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/` to `ENV/`.
