import "@tanstack/react-start/server-only";
import {
  orgInviteLs,
  orgLeave,
  orgMemberInvite,
  orgMemberRemove,
  orgMemberRole,
  orgMembers,
} from "#/modules/organization/members.commands.server";
import { approvalApprove, approvalDeny, approvalLs, approvalShow } from "#/modules/proposals/proposals.commands.server";
import { webTrafficUse } from "#/modules/ingress/doors.commands.server";
import { clusterRename } from "#/modules/cluster-name/cluster-name.commands.server";
import { clusterShow } from "#/modules/ingress/cluster-show.commands.server";
import { privateAccessUse } from "#/modules/private-access/private-access.commands.server";
import { serverUpgradePolicySet, serverUpgradePolicyShow } from "#/modules/server-upgrade/server-upgrade.commands.server";
import { uptimeCommand } from "#/modules/uptime/uptime.commands.server";

/** Every command Cloud publishes to `ployz` and the sidebar, in manifest order. Publishing one is adding it here. */
export const COMMANDS = [
  serverUpgradePolicyShow,
  serverUpgradePolicySet,
  clusterShow,
  clusterRename,
  webTrafficUse,
  privateAccessUse,
  orgMembers,
  orgMemberInvite,
  orgMemberRole,
  orgMemberRemove,
  orgInviteLs,
  uptimeCommand,
  approvalLs,
  approvalShow,
  approvalDeny,
] as const;

export const RUNNABLE = [...COMMANDS, orgLeave, approvalApprove] as const;
