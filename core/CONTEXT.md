# Ployz

Terms below name ideas the code has no identifier for. Every other domain term is a type or symbol; read its doc comment.

## Language

**Disabled Healthcheck**:
An explicit Healthcheck that turns probing off. It is not an absent Healthcheck.
_Avoid_: inherited healthcheck, missing healthcheck

**Environment Resource**:
A non-Service Environment Node with stable identity and type-owned configuration and lifecycle behavior. Volumes and Configs are the current Environment Resource types; effects on a Service's container template remain Service-owned.
_Avoid_: Generic canvas item, Service subtype

**Service Metadata**:
A Service's name. Renaming it is a staged change to its slug in Working State, shipped by the next Deploy like any other; Private DNS stays as it was, so other Services keep reaching it. Private DNS changes only when set itself, also staged, and no two Services share a name or Private DNS name. References target IDs; managed `PLOYZ_SERVICE_NAME` exports the stable Private DNS name.
_Avoid_: Deployable name, DNS alias

**Attempt Target**:
The immutable complete runtime target frozen when a Deployment starts. One compiler materializes Derived Service Configuration from Saved State, then combines it with trigger-specific source revisions and required or opportunistic deployment requirements.
_Avoid_: Saved state, deploy preview, mutable queued request

**Environment Publication Review**:
Authority to publish the current Working State revision against one exact Saved State basis; later Working State edits invalidate that review. It always names the reviewed Working fingerprint, the Saved revision observed by the reviewer (or that no Saved State existed), and the complete destructive Service and Volume set, including Volume evidence; the set is explicit even when empty. It carries that destructive set as Destructive Effects, each naming the node and the row it changes, and the Approval digest over them. Publish and manual Deploy supply this authority. Automated deployment triggers consume existing Saved State. Publication conflicts when its Saved basis is no longer latest; commands never silently rebase onto another user's revision.
_Avoid_: Optional destructive callback, deploy-only review, implicit safe publisher

**Saved State Command**:
One atomic mutation of Saved State that names the exact Saved revision it was constructed from. The Saved State aggregate serializes commands per Environment and refuses a stale basis. Save adds at most one immutable revision; Discard and History actions never mutate Saved State.
_Avoid_: Latest-state mutation, automatic rebase, loop of Saved writes

**Derived Service Configuration**:
The disposable compiler output produced from a complete Saved State authoring graph. It resolves attached Volumes into each Service's environment, mounts, and variable producer index, and carries each Service's Config Mounts. It belongs to an Attempt Target and is never independently edited or read as Saved authority.
At runtime lowering, Core supplies `PORT=8080` only when resolved authored variables omit `PORT`. The built-in `PORT` reference default uses the same value; authored variables override reference defaults. Built-in reference values do not by themselves add environment entries to containers. Generated and custom domains with a null target port follow this container `PORT`; explicit targets override routing only. HTTP healthchecks probe the port every route resolves to; with no routes, or routes on different ports, the container `PORT`. Invalid authored values are not replaced by the default and fail lowering when a port is required.
Authoring and runtime both require 1–50 replicas; zero is refused by the Setting validator.
_Avoid_: Saved Service config, copied consumer snapshot, second source of truth

**Destructive Change**:
Removal of a Service, deletion or detachment of a Volume, or removal of a domain, each one that Applied State holds or the Deployment in flight puts in place. Each is one Destructive Effect. Ordinary Service updates, image rolls, variable changes, replica changes, container replacements, and Setting edits are not destructive; replicas stay 1–50, so no replica change stops a Service.
_Avoid_: Every container replacement, implicit Volume deletion

**Operator Allocation History**:
An operator’s saved Machine assignments, including enrollments not yet visible in a Cluster Observation. It coordinates that operator’s enrollment attempts, not independent operators, and is not Cluster truth.
_Avoid_: allocator role, global reservation, Cluster IPAM

**Public Ingress**:
The public HTTP request path from DNS resolution through a Machine's Ingress Proxy to a Serving Container. It is a diagnostic boundary, not a single process or globally authoritative edge.
_Avoid_: Edge

**Published Ingress Configuration**:
A validated routing configuration made available to a Machine's Ingress Proxy. Publication records the daemon's completed handoff; it does not claim that the Ingress Proxy has adopted the configuration or successfully served traffic from it.
_Avoid_: Activated configuration, accepted configuration

**Internal DNS Answer**:
An observer-local, TTL-zero A answer derived from Serving Containers and optionally filtered by this Machine's Membership Observations. It is not persisted or Cluster truth even though the DNS response is authoritative for the `.internal` zone.
_Avoid_: Service registry record, Cluster-wide endpoint set

**Nearest DNS Selector**:
An Internal DNS selector that orders addresses from the observing Machine's subnet before other addresses. It expresses subnet locality, not measured reachability or latency.
_Avoid_: closest Machine, available endpoint

**Machine-Service DNS Selector**:
An Internal DNS selector that names one Machine ID together with one Qualified Service or Service Name. It is not a Service identity.
_Avoid_: machine-qualified service name, replica address
