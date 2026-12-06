import "@tanstack/react-start/server-only";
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
import { clusterDomain } from "#/modules/cluster-domain/cluster-domain.commands.server";
import { privateAccessUse } from "#/modules/private-access/private-access.commands.server";
import { serverUpgradePolicySet, serverUpgradePolicyShow } from "#/modules/server-upgrade/server-upgrade.commands.server";
import { uptimeCommand } from "#/modules/uptime/uptime.commands.server";
import { orgAsks } from "#/modules/policy/asks.commands.server";
import { trashLs, trashRestore } from "#/modules/config-store/trash.commands.server";

/** Every command Cloud publishes to `ployz` and the sidebar, in manifest order. Publishing one is adding it here. */
export const COMMANDS = [
  serverUpgradePolicyShow,
  serverUpgradePolicySet,
  clusterRename,
  clusterDomain,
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
  uptimeCommand,
] as const;

/** What Cloud runs: every published command, plus `org_leave`, which `ployz` compiles in because leaving switches the device. */
export const RUNNABLE = [...COMMANDS, orgLeave] as const;
