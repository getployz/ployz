import type { EnrollmentIdentity } from "#/modules/machines/enrollment";
import { Conflict } from "#/server/public-error";

/**
 * Every way Cloud refuses a step of enrolling a Server, by the stable reason it names in `Ployz-Refusal-Reason`, and
 * the sentence a person reads. The CLI prints the sentence and carries the reason in `--json`. Add a reason rather than
 * change what one means: CLIs in the field and scripts branch on it.
 */
export const ENROLLMENT_REFUSALS = {
  removal_pending: "Ployz Cloud is still disconnecting from your Servers. Try again in a minute, or use Forget Servers.",
  attempt_replaced: "Ployz Cloud's connection to your Servers changed while this Server was joining. Run the join command again.",
  servers_unreachable: "This Organization's Servers can't be reached. If they were deleted, run `ployz server forget` "
    + "or use Forget Servers in the dashboard.",
  already_joined: "This host already joined the Cluster, as a Server that doesn't match this add. To add it again, "
    + "run ployz-uninstall on it and remove the old Server.",
  allocation_conflict: "This Server clashes with another Server, or with an earlier try that used other options, or your "
    + "Cluster has no free addresses. Check `ployz server ls`, then add it again with the options you used before.",
  join_already_admitted: "This Server's join was already let in. Check it with `ployz server ls` before you add it again.",
  forgotten: "This Server was forgotten, so it can't join again as it is. Add it with `ployz server add --reset`, and "
    + "reinstall it first if it never finished joining.",
  cannot_keep_doors: "This Server's Ployz can't keep the Cluster's Doors. Upgrade ployz on it and rerun the join command.",
  cannot_read_logins: "This Cluster has a registry login that this Server's Ployz can't read. Upgrade ployz on it and "
    + "rerun the join command.",
  identity_conflict: "The Cluster already lists a Server with this one's ID or address under another key. Find it in "
    + "`ployz server ls`, remove it with `ployz server rm`, then add this Server again.",
  other_server: "This join command belongs to another Server. Make a new one with `ployz server add --command`.",
  connection_changed: "This Server's connection to Ployz Cloud changed while Cloud checked it. Run the join command again.",
  not_connected: "Ployz Cloud has no connection to this Server yet. Run the join command again.",
  identity_changed: "This Server's management key changed since it started joining. Remove it with `ployz server rm`, "
    + "then add it again.",
  cluster_not_fresh: "This Server is already in a Cluster with other Servers, or something other than Ployz Cloud "
    + "manages it. An Organization's first Server starts a new Cluster: run `ployz server add --command` for a new "
    + "token, and add a Server that isn't in a Cluster.",
  founded_elsewhere: "Another Server already started your Organization's Cluster. Make a new join command with "
    + "`ployz server add --command` and run it on this Server.",
  other_organization: "This Server's Cluster is already connected to another Organization in Ployz Cloud. Contact "
    + "Ployz support to move it.",
  sealing_key_changed: "Your Organization already holds a Sealing Key from another Cluster. Contact Ployz support.",
  sealing_key_not_awaited: "This command names a Sealing Key your Organization doesn't hold, so nothing was given up. "
    + "Copy the current command from Start over in Ployz Cloud.",
  no_founding: "This Server has no unfinished start of a Cluster to let go of.",
  founding_moved_on: "Your Organization's first Server has moved on. Reset it in Ployz Cloud.",
} as const;

export type EnrollmentRefusal = keyof typeof ENROLLMENT_REFUSALS | "approval_required";

/** The refusal `reason` names, written for the person enrolling. */
export const refuse = (reason: keyof typeof ENROLLMENT_REFUSALS) =>
  new Conflict({ message: ENROLLMENT_REFUSALS[reason], userFacing: true, reason });

/**
 * How a person approves a join that waits for them, as `approval_required` says it. A Server whose install command named
 * a key takes only that key's approval, so the sentence names it and the one way to use it.
 */
export const approveWith = (firstKey: EnrollmentIdentity["firstKey"], code: string) => {
  if (firstKey?.kind === "passkey") {
    return `This Server needs your approval to join. Choose Approve on the Servers page in Ployz Cloud, using passkey ${firstKey.code}. Then run the join command again.`;
  }
  if (firstKey?.kind === "device") {
    return `This Server needs your approval to join. On the computer with device ${firstKey.code}, run \`ployz device approve --join ${code}\`. Then run the join command again.`;
  }
  return `This Server needs a person to approve its join. Approve it with your passkey on the Servers page in Ployz Cloud, or on an approved device run \`ployz device approve --join ${code}\`. Then run the join command again.`;
};
