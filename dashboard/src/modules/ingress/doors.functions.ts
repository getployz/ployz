import { createServerFn } from "@tanstack/react-start";
import { Effect, Redacted } from "effect";
import { checkCloudflareSetup, listCloudflareZoneNames, openPublicPorts, setUpCloudflare } from "#/modules/ingress/cloudflare.setup.server";
import { CheckCloudflareInput, ListCloudflareZonesInput, RequestSwitchInput, SetUpCloudflareInput, SwitchDoorsInput } from "#/modules/ingress/doors";
import { observeClusterIngress, planDoorsSwitch, prepareSwitchTap, readClusterIngress, requestDoorsSwitch, reviewSwitch } from "#/modules/ingress/doors.server";
import { listPublicAddresses } from "#/modules/ingress/addresses.server";
import { requireOperator } from "#/modules/ingress/doors.access.server";
import { requireAccess } from "#/modules/organization/access.server";
import { authenticated, OrganizationSlugInput, runActor, strictValidator } from "#/server/tanstack";


/** Where the Cluster's names come from and the latest switch, from the database alone. */
export const readClusterIngressServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const { organization } = yield* requireAccess(context.actor, data.organizationSlug, "servers:read");
    return yield* readClusterIngress(organization.id);
  })));

/** What one look at the Servers finds: who takes web traffic, whose connector runs, and the hostnames published. */
export const observeClusterIngressServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const { organization } = yield* requireAccess(context.actor, data.organizationSlug, "servers:read");
    return yield* observeClusterIngress(organization.id);
  })));

export const listPublicAddressesServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const { organization } = yield* requireAccess(context.actor, data.organizationSlug, "servers:read");
    return yield* listPublicAddresses(organization.id);
  })));

export const planDoorsSwitchServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(SwitchDoorsInput))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const { organization } = yield* requireOperator(context.actor, data.organizationSlug);
    return yield* planDoorsSwitch(organization.id, data.to);
  })));

/** The hostnames a switch would move, for the review before the human confirms, and why the list may be short. */
export const reviewDoorsSwitchServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(SwitchDoorsInput))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const { organization } = yield* requireOperator(context.actor, data.organizationSlug);
    return yield* reviewSwitch(organization.id, data.to);
  })));

/** The zones the pasted token can see. The token is used for this call and not kept. */
export const listCloudflareZonesServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(ListCloudflareZonesInput))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    yield* requireOperator(context.actor, data.organizationSlug);
    return { zones: yield* listCloudflareZoneNames(Redacted.make(data.token)) };
  })));

/** Set Cloudflare up with the pasted token: the tunnel, its connector beside the public ports, and one wildcard record. */
export const setUpCloudflareServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(SetUpCloudflareInput))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const { organization } = yield* requireOperator(context.actor, data.organizationSlug);
    return yield* setUpCloudflare(organization.id, { token: Redacted.make(data.token), zone: data.zone });
  })));

/** Whether the pasted token can set Cloudflare up on the zone, asked before the first Server joins. Nothing changes. */
export const checkCloudflareServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(CheckCloudflareInput))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    yield* requireOperator(context.actor, data.organizationSlug);
    return yield* checkCloudflareSetup({ token: Redacted.make(data.token), zone: data.zone });
  })));

/** Open ports 80 and 443 on a Cluster founded closed whose Cloudflare setup never finished. */
export const openPublicPortsServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(OrganizationSlugInput))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const { organization } = yield* requireOperator(context.actor, data.organizationSlug);
    return yield* openPublicPorts(organization.id);
  })));

/** What the switch redeploys, planned under the addresses it moves to, for the person to sign as they confirm it. */
export const prepareSwitchTapServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(SwitchDoorsInput))
  .handler(({ context, data }) => runActor(context, prepareSwitchTap(context.actor, data.organizationSlug, data.to)));

/** Switch the Cluster's web traffic. The human confirmed the review the page showed, and signed what it redeploys. */
export const switchDoorsServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(RequestSwitchInput))
  .handler(({ context, data }) => runActor(context, Effect.gen(function* () {
    const { organization, userId } = yield* requireOperator(context.actor, data.organizationSlug);
    return yield* requestDoorsSwitch({ organizationId: organization.id, userId, to: data.to, signed: data.signed });
  })));
