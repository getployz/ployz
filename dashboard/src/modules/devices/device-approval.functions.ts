import { createServerFn } from "@tanstack/react-start";
import { Schema } from "effect";
import { DEVICE_KEY } from "#/modules/devices/device-code";
import { approveDevice, deviceApproval } from "#/modules/devices/device-approval.server";
import { authenticated, runActor, strictValidator } from "#/server/tanstack";

const OrganizationSlug = Schema.String.check(Schema.isTrimmed(), Schema.isNonEmpty());
const Code = Schema.String.check(Schema.isPattern(/^[a-z2-7]{10}$/));

export const deviceApprovalServerFn = createServerFn({ method: "GET" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({ organizationSlug: OrganizationSlug, code: Code })))
  .handler(({ context, data }) => runActor(context, deviceApproval(context.actor, data)));

/** The passkey-answered step as JSON text; each Server parses and checks all of it before it trusts the Device. */
export const approveDeviceServerFn = createServerFn({ method: "POST" })
  .middleware(authenticated)
  .validator(strictValidator(Schema.Struct({
    organizationSlug: OrganizationSlug,
    code: Code,
    key: Schema.String.check(Schema.isPattern(DEVICE_KEY)),
    approval: Schema.String.check(Schema.isMaxLength(64_000)),
  })))
  .handler(({ context, data }) => runActor(context, approveDevice(context.actor, data)));
