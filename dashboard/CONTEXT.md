# Ployz Cloud

Terms below name ideas the code has no identifier for. Every other domain term is a type or symbol; read its doc comment.

## Language

**Manual Founding Reset**:
An operator-confirmed abandonment of a pending Founding Claim after endpoint access has been revoked. An absent Connection Candidate, failed connection, or timeout is not evidence permitting reset.
_Avoid_: Automatic reclaim, founder failover, token reset

**Cloud Lens**:
Cloud's role after bootstrap is to host the Organization's Config Store and to observe, display, and request operations against the Organization Cluster. Cloud is not the source of runtime truth and must not be the only authority needed to recover the cluster.
_Avoid_: Cloud control plane, cloud authority, hosted source of truth

**Target Node List**:
The Environment Nodes a Deployment covers, each marked changed, removed or needing a build against Applied State. It is provisional while the attempt is queued and freezes with the Attempt Target when the attempt starts.
_Avoid_: Attempt nodes, deployment diff, queued node preview

**Deployment Requirement**:
The caller-selected failure policy for updating one Service in an Attempt Target: required or opportunistic; manual Deploy makes every included Service update required. An opportunistic failure preserves or attempts to restore the prior working version and allows deployment work to continue only when that version is retained or recovery succeeds; a required failure or failed recovery cancels later phases.
_Avoid_: Healthcheck policy, application version constraint, optional service, independent deployment

**Opportunistic Update**:
An approved pending update to an opted-in Service included alongside another Service's Git-triggered deployment, where the triggering Service is required. An eligible pending revision is attempted once per new triggering deployment, even if an earlier attempt failed and recovered; pending updates do not start background retry loops.
_Avoid_: Optimistic UI update, background updater

**Cloud Deployment Stage**:
The current progress of a Deployment. Durable statuses are queued, planning, and deploying before a terminal outcome. Image Builds start when the attempt is dispatched and are progress within any non-terminal status; they never hold the Environment execution slot. Image delivery is progress within deploying; that status owns the Environment execution slot until cleanup completes or the outcome is recorded as unknown. Image Cleanup runs after the terminal outcome releases the slot and never changes the status. It is distinct from a runtime Phase, which groups dependency-ordered services inside a Deploy Plan.
_Avoid_: Phase, prepared, build status

**Cloud Collector**:
The OpenTelemetry Collector inside Cloud that takes a Machine's logs, metrics and traces after Cloud's web service has verified the Machine's token. It stamps every record with the Organization that verification found, whatever labels the sender put on it, and writes to Cloud's ClickHouse. The `OrgId` column is the only tenancy: attribute maps hold what the sender put, except the stamped keys on a record's resource, scope and own attributes, so a reader filters on `OrgId` and never on an attribute. It answers a Machine only once the batch is on its own disk, and keeps it there until ClickHouse has written it; when that queue is full it answers with a refusal and the Machine retries. No Machine reaches it directly, and without it Cloud keeps no observe data.
_Avoid_: ingest gateway, telemetry proxy

**Deployment Logs**:
The user-facing output for a Deployment: its lifecycle events together with output from the Service Containers and Hook Containers created by that attempt. Container output comes from each Server's Log Store, so it outlives the containers until it ages out; a Server that doesn't answer is named rather than silently left out. Availability of container output is distinct from retention of the attempt’s lifecycle history.
_Avoid_: Deploy Progress alone, Build Logs
