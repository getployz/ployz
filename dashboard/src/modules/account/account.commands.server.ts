import "@tanstack/react-start/server-only";
import { Effect, Schema } from "effect";
import { Uuid } from "#/lib/schema";
import { refused } from "#/lib/refusal";
import { disconnectAgent, listAccountSessions, listConnectedAgents, revokeAccountSession } from "#/modules/account/account.server";
import { deviceLabel } from "#/modules/account/device-label";
import { defineCommand } from "#/modules/commands/define";
import { NOTIFICATION_CHANNELS } from "#/modules/notifications/notification-types";
import { getNotificationSettings, setNotificationChannel } from "#/modules/notifications/preferences.server";

const Channel = Schema.Literals(NOTIFICATION_CHANNELS);

const channelFlag = (about: string) =>
  Schema.optionalKey(Channel.annotate({ description: `${about}: email or none. Leave it out to keep it as it is` }));

const Notifications = Schema.Struct({
  uptime: Channel, deploys: Channel, upgrades: Channel, crashes: Channel, offline: Channel, volumes: Channel, disks: Channel,
});

const Session = Schema.Struct({
  id: Schema.String,
  device: Schema.String,
  ip_address: Schema.NullOr(Schema.String),
  last_active_at: Schema.String,
  this_device: Schema.Boolean,
});

const ConnectedAgent = Schema.Struct({
  id: Schema.String,
  name: Schema.String,
  organization: Schema.String,
  allowed_at: Schema.String,
});

export const accountNotifications = defineCommand({
  name: "account_notifications",
  personOnly: true,
  requires: "org:read",
  path: ["account", "notifications"],
  about: "Show or change which emails Ployz Cloud sends you. Your choices apply in every Organization you belong to",
  title: "Change your email notifications",
  examples: ["ployz account notifications", "ployz account notifications --crashes none", "ployz account notifications --deploys email"],
  kind: "write",
  removes: false,
  idempotent: true,
  gate: "never",
  agents: false,
  openWorld: false,
  positional: [],
  input: Schema.Struct({
    uptime: channelFlag("Uptime incidents: when a check goes down, and when it recovers"),
    deploys: channelFlag("Failed GitHub deploys"),
    upgrades: channelFlag("Failed automatic Server upgrades"),
    crashes: channelFlag("Crashed Services"),
    offline: channelFlag("Offline Servers"),
    volumes: channelFlag("Volumes past 90% full"),
    disks: channelFlag("Server disks past 90% full"),
  }),
  output: Notifications,
  render: "record",
  run: (caller, input) => Effect.gen(function* () {
    const asked = [
      ["uptime", input.uptime], ["deploy-failed", input.deploys], ["upgrade-failed", input.upgrades], ["crash", input.crashes],
      ["server-offline", input.offline], ["volume-space", input.volumes], ["server-disk-space", input.disks],
    ] as const;
    const changes = asked.flatMap(([type, channel]) => channel === undefined ? [] : [[type, channel] as const]);
    if (changes.length > 0) {
      const { mailOn } = yield* getNotificationSettings(caller);
      if (!mailOn) return refused("unavailable", "Email isn't set up on this Cloud. No changes made.");
      for (const [type, channel] of changes) yield* setNotificationChannel(caller.userId, type, channel);
    }
    const { channels } = yield* getNotificationSettings(caller);
    return {
      ok: true,
      output: {
        uptime: channels.uptime, deploys: channels["deploy-failed"], upgrades: channels["upgrade-failed"], crashes: channels.crash,
        offline: channels["server-offline"], volumes: channels["volume-space"], disks: channels["server-disk-space"],
      },
    } as const;
  }),
});

export const accountSessionLs = defineCommand({
  name: "account_session_ls",
  personOnly: true,
  requires: "org:read",
  path: ["account", "session", "ls"],
  about: "List every browser and computer where you're signed in, most recently active first",
  title: "List your sessions",
  examples: ["ployz account session ls"],
  kind: "read",
  agents: false,
  openWorld: false,
  positional: [],
  input: Schema.Struct({}),
  output: Schema.Array(Session),
  render: "table",
  run: (caller) => listAccountSessions(caller).pipe(Effect.map((sessions) => ({
    ok: true,
    output: sessions.map((row) => ({
      id: row.id,
      device: deviceLabel(row),
      ip_address: row.ipAddress,
      last_active_at: row.lastActiveAt,
      this_device: row.id === caller.credential.id,
    })),
  }) as const)),
});

export const accountSessionRm = defineCommand({
  name: "account_session_rm",
  personOnly: true,
  requires: "org:read",
  path: ["account", "session", "rm"],
  about: "Sign out one of your sessions at once. A signed-out CLI also loses its access to your Servers",
  title: "Sign out a session",
  examples: ["ployz account session rm 0b5d6c1e-1f0e-4a8e-9a43-3f4b7c2d9e10"],
  kind: "write",
  removes: true,
  idempotent: true,
  gate: "never",
  agents: false,
  openWorld: false,
  positional: ["session"],
  input: Schema.Struct({ session: Uuid.annotate({ description: "The session's ID, from ployz account session ls" }) }),
  output: Schema.Struct({ id: Schema.String, device: Schema.String }),
  render: "message",
  run: (caller, input) => Effect.gen(function* () {
    if (input.session === caller.credential.id) return refused("invalid_argument", "That's this device. Run `ployz logout` to sign it out. No changes made.");
    const ending = (yield* listAccountSessions(caller)).find((row) => row.id === input.session);
    if (ending === undefined) return refused("not_found", "No such session. Nothing changed.");
    yield* revokeAccountSession(caller, ending.id);
    const device = deviceLabel(ending);
    return { ok: true, output: { id: ending.id, device }, message: `Signed out ${device}.` } as const;
  }),
});

export const accountAgentLs = defineCommand({
  name: "account_agent_ls",
  personOnly: true,
  requires: "org:read",
  path: ["account", "agent", "ls"],
  about: "List the agents you connected to Ployz Cloud that can still use it, newest first",
  title: "List your connected agents",
  examples: ["ployz account agent ls"],
  kind: "read",
  agents: false,
  openWorld: false,
  positional: [],
  input: Schema.Struct({}),
  output: Schema.Array(ConnectedAgent),
  render: "table",
  run: (caller) => listConnectedAgents(caller).pipe(Effect.map((agents) => ({
    ok: true,
    output: agents.map((row) => ({ id: row.id, name: row.name ?? "Unnamed agent", organization: row.organization, allowed_at: row.allowedAt })),
  }) as const)),
});

export const accountAgentRm = defineCommand({
  name: "account_agent_rm",
  personOnly: true,
  requires: "org:read",
  path: ["account", "agent", "rm"],
  about: "Disconnect one of your connected agents. It stops at once",
  title: "Disconnect an agent",
  examples: ["ployz account agent rm 0b5d6c1e-1f0e-4a8e-9a43-3f4b7c2d9e10"],
  kind: "write",
  removes: true,
  idempotent: true,
  gate: "never",
  agents: false,
  openWorld: false,
  positional: ["agent"],
  input: Schema.Struct({ agent: Uuid.annotate({ description: "The agent's ID, from ployz account agent ls" }) }),
  output: Schema.Struct({ id: Schema.String, name: Schema.String }),
  render: "message",
  run: (caller, input) => Effect.gen(function* () {
    const agent = (yield* listConnectedAgents(caller)).find((row) => row.id === input.agent);
    if (agent === undefined) return refused("not_found", "No such connected agent. Nothing changed.");
    yield* disconnectAgent(caller, agent.id);
    const name = agent.name ?? "Unnamed agent";
    return { ok: true, output: { id: agent.id, name }, message: `Disconnected ${name}.` } as const;
  }),
});
