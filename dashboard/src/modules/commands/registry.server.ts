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
import { privateAccessUse } from "#/modules/private-access/private-access.commands.server";
import { serverUpgradePolicySet, serverUpgradePolicyShow } from "#/modules/server-upgrade/server-upgrade.commands.server";
import { uptimeCommand } from "#/modules/uptime/uptime.commands.server";
import { serverTrashEmpty, serverTrashLs, serverTrashRestore } from "#/modules/trash/trash.commands.server";
import { serverJoins } from "#/modules/machines/add-server/passkey-join.commands.server";

/** Every command Cloud publishes to `ployz` and the sidebar, in manifest order. Publishing one is adding it here. */
export const COMMANDS = [
  serverUpgradePolicyShow,
  serverUpgradePolicySet,
  clusterRename,
  webTrafficUse,
  privateAccessUse,
  orgMembers,
  orgMemberInvite,
  orgMemberRole,
  orgMemberRemove,
  orgInviteLs,
  uptimeCommand,
] as const;

const COMPILED_IN = [orgLeave, serverTrashLs, serverTrashRestore, serverTrashEmpty, serverJoins] as const;

export const RUNNABLE = [...COMMANDS, ...COMPILED_IN] as const;
