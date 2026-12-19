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
import { privateAccessUse } from "#/modules/private-access/private-access.commands.server";
import { serverTrashEmpty, serverTrashLs, serverTrashRestore } from "#/modules/trash/trash.commands.server";
import { serverJoins } from "#/modules/machines/add-server/passkey-join.commands.server";
import { uptimeCommand } from "#/modules/uptime/uptime.commands.server";
import { analyticsGoalAdd, analyticsGoalRm, analyticsOn, analyticsShow } from "#/modules/web-analytics/analytics.commands.server";

/** Every command Cloud publishes to `ployz` and the sidebar, in manifest order. Publishing one is adding it here. */
export const COMMANDS = [
  privateAccessUse,
  orgMembers,
  orgMemberInvite,
  orgMemberRole,
  orgMemberRemove,
  orgInviteLs,
  orgRename,
  orgTokenLs,
  orgTokenRm,
  accountNotifications,
  accountSessionLs,
  accountSessionRm,
  accountAgentLs,
  accountAgentRm,
  uptimeCommand,
  analyticsShow,
  analyticsOn,
  analyticsGoalAdd,
  analyticsGoalRm,
] as const;

const COMPILED_IN = [orgLeave, serverTrashLs, serverTrashRestore, serverTrashEmpty, serverJoins] as const;

export const RUNNABLE = [...COMMANDS, ...COMPILED_IN] as const;
