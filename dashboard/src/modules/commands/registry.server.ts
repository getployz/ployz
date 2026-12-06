import "@tanstack/react-start/server-only";
import {
  orgInviteLs,
  orgInviteRevoke,
  orgLeave,
  orgMemberInvite,
  orgMemberLs,
  orgMemberRm,
  orgMemberRole,
} from "#/modules/organization/members.commands.server";
import { approvalApprove, approvalDeny, approvalLs, approvalShow } from "#/modules/proposals/proposals.commands.server";
import { webTrafficUse } from "#/modules/ingress/doors.commands.server";
import { clusterRename } from "#/modules/cluster-name/cluster-name.commands.server";
import { privateAccessUse } from "#/modules/private-access/private-access.commands.server";
import { serverUpgradePolicySet, serverUpgradePolicyShow } from "#/modules/server-upgrade/server-upgrade.commands.server";
import { uptimeCheck, uptimeShow } from "#/modules/uptime/uptime.commands.server";

/** Every command Cloud publishes to `ployz` and the sidebar, in manifest order. Publishing one is adding it here. */
export const COMMANDS = [
  serverUpgradePolicyShow,
  serverUpgradePolicySet,
  clusterRename,
  webTrafficUse,
  privateAccessUse,
  orgMemberLs,
  orgMemberInvite,
  orgMemberRole,
  orgMemberRm,
  orgInviteLs,
  orgInviteRevoke,
  uptimeShow,
  uptimeCheck,
  approvalLs,
  approvalShow,
  approvalDeny,
] as const;

/**
 * What Cloud runs: every published command, plus the ones `ployz` compiles in: `org_leave`, because leaving switches the
 * device, and `approval_approve`, because the device signs the approval.
 */
export const RUNNABLE = [...COMMANDS, orgLeave, approvalApprove] as const;
