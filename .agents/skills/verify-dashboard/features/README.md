# Feature map

Each file covers one area of the dashboard: what is in it, how a user reaches it, the accessible names to drive it with, and its traps. The handles were recorded against the seed. If a name in a file no longer matches `snapshot -i`, the UI changed: fix the file in the same PR.

| Area | Seeded entry point |
| --- | --- |
| [Canvas and service inspector](canvas-and-inspector.md) | `/cloud/ada/shop/production` |
| [Staged changes, Deploy and History](changes-and-deploy.md) | `/cloud/ada/shop/production`, the bottom bar, **History** |
| [Environments: switcher and New environment](environments.md) | the `button "Environment: production"` menu → **New environment** |
| [Organization: projects, servers and settings](organization.md) | `/cloud/ada/~` |

Not mapped yet: an Environment's Logs and Analytics pages (`ENV/logs.tsx`, `ENV/analytics.tsx`), the Project Settings page beyond its Environments sheet (`ENV/settings/`), Previews (`ENV/previews/`), Server detail (`~/servers/$serverId`), the Servers sub-pages (`~/servers/public-networking/`, `builds.tsx`; `private-networking.tsx` only for its private addresses), Activity (`~/activity`), proposal approval (`approve.$proposalId`) and the **Agent** panel. Read their source before driving them.

Paths below shorten `dashboard/src/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/` to `ENV/`.
