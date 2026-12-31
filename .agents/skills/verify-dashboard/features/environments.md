# Environments: switcher and New environment

An Environment is its Namespace on the Servers, `{project}--{environment}`, and a Project is the Environments that share its name. Nothing is stored: the switcher lists what the Servers run, once this visit is connected.

- Switcher: `button "Environment: production"` lists the Project's Environments the Servers run, plus the one open, then `option "New environment"`. `button "Project: shop"` lists the Projects, then `option "All projects"`. Before Connect, both offer **Connect to your servers to list projects**.
- **New environment** asks a name and opens the empty canvas; the first Service staged and deployed there starts it. **New project** (`/cloud/<org>/new`) does the same for a Project's production Environment.
- Code: `dashboard/src/components/shell/create-environment-dialog.tsx`, `dashboard/src/components/shell/environment-breadcrumbs.tsx`, `dashboard/src/modules/live-cluster/places.ts`.
