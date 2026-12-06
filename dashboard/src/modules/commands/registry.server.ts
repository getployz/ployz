import "@tanstack/react-start/server-only";
import {
  accountAgentLs,
  accountAgentRm,
  accountNotifications,
  accountSessionLs,
  accountSessionRm,
} from "#/modules/account/account.commands.server";
import { orgTokenLs, orgTokenRm } from "#/modules/identity/tokens.commands.server";
import { orgRename } from "#/modules/organization/organization.commands.server";
import {
  orgInviteLs,
  orgLeave,
  orgMemberInvite,
  orgMemberRemove,
  orgMemberRole,
  orgMembers,
} from "#/modules/organization/members.commands.server";
import { webTrafficUse } from "#/modules/ingress/doors.commands.server";
import { clusterRename } from "#/modules/cluster-name/cluster-name.commands.server";
import { clusterShow } from "#/modules/ingress/cluster-show.commands.server";
import { privateAccessUse } from "#/modules/private-access/private-access.commands.server";
import { serverUpgradePolicySet, serverUpgradePolicyShow } from "#/modules/server-upgrade/server-upgrade.commands.server";
import { uptimeCommand } from "#/modules/uptime/uptime.commands.server";
import { orgAsks } from "#/modules/policy/asks.commands.server";
import { trashLs, trashRestore } from "#/modules/config-store/trash.commands.server";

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
  orgAsks,
  trashLs,
  trashRestore,
  orgRename,
  orgTokenLs,
  orgTokenRm,
  accountNotifications,
  accountSessionLs,
  accountSessionRm,
  accountAgentLs,
  accountAgentRm,
  uptimeCommand,
] as const;

/** What Cloud runs: every published command, plus `org_leave`, which `ployz` compiles in because leaving switches the device. */
export const RUNNABLE = [...COMMANDS, orgLeave] as const;
