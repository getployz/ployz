import "@tanstack/react-start/server-only";
import type { JsonValue } from "@ployz/sdk";
import { Effect, Schema } from "effect";
import { refused } from "#/lib/refusal";
import { defineCommand } from "#/modules/commands/define";
import type { OperationAsked } from "#/modules/operations/asked";
import type { Database } from "#/server/database.server";
import { StoreRefused } from "#/lib/refusal";
import type { Caller } from "#/modules/identity/actor";
import { callerOrganizations } from "#/modules/identity/caller.server";
import { emailInvite } from "#/modules/organization/invitation-mail.server";
import { createInvite, INVITE_DAYS, listPendingInvites, revokeInvite } from "#/modules/organization/invitation.server";
import { decide } from "#/modules/policy/decide";
import { hasKeyRemoval } from "#/modules/key-removal/key-removal.server";
import { isLastOwner, listMembers, OWN, OWNERLESS, removeMembership, setMemberRole } from "#/modules/organization/membership.server";
import { InviteRole, MemberRole, refusalFor } from "#/modules/organization/permissions";
import { AppConfig } from "#/server/config.server";
import { type Conflict, NotFound } from "#/server/public-error";

const MemberSelector = Schema.NonEmptyString.annotate({ description: "The member's email, e.g. bob@example.com, or their name if no other member shares it" });

const Member = Schema.Struct({
  name: Schema.String,
  email: Schema.String,
  role: MemberRole,
  joined_at: Schema.String,
  you: Schema.Boolean,
});

const Invite = Schema.Struct({
  id: Schema.String,
  email: Schema.NullOr(Schema.String),
  role: InviteRole,
  invited_by: Schema.String,
  expires_at: Schema.String,
});

const Invited = Schema.Struct({
  id: Schema.String,
  email: Schema.NullOr(Schema.String),
  role: InviteRole,
  link: Schema.String,
  expires_at: Schema.String,
  emailed_to: Schema.NullOr(Schema.String),
});

/** One address, so a mailed invite has exactly one recipient. */
const InviteEmail = Schema.String.check(Schema.isPattern(/^[^\s@]+@[^\s@]+\.[^\s@]+$/u, {
  message: "Enter one email address, like bob@example.com",
}));

const Changed = Schema.Struct({ email: Schema.String, role: MemberRole });
const Removed = Schema.Struct({ email: Schema.String });
const Revoked = Schema.Struct({ id: Schema.String, email: Schema.NullOr(Schema.String) });
const Left = Schema.Struct({ organization: Schema.String });

const conflictRefused = (conflict: Conflict) => Effect.succeed(refused("conflict", conflict.message));

const refuse = (code: string, message: string, details: JsonValue = null) => new StoreRefused({ code, message, details });

/**
 * The member `selector` names, by email when it holds an `@` and by name otherwise. Refuses `forbidden` unless the
 * caller manages members, and unless they are an owner when `touchesOwner` says the change makes or removes one.
 */
const managed = Effect.fn("Members.managed")(function* (caller: Caller, selector: string, touchesOwner: (role: MemberRole) => boolean) {
  if (decide({ role: caller.role, support: null }, "members:manage").effect !== "allow") return yield* refuse("forbidden", refusalFor("members:manage"));
  const members = yield* listMembers(caller.organization.id);
  const wanted = selector.trim().toLowerCase();
  const named = members.filter((row) => (wanted.includes("@") ? row.email : row.name.trim()).toLowerCase() === wanted);
  const [only, ...rest] = named;
  if (only === undefined) return yield* refuse("not_found", `No member of ${caller.organization.slug} is ${selector}.`);
  if (rest.length > 0) {
    return yield* refuse("ambiguous", `${named.length} members are named ${selector}: ${named.map((row) => row.email).join(", ")}. Pick one by email.`, { candidates: named.map((row) => row.email) });
  }
  if (touchesOwner(only.role) && caller.role !== "owner") return yield* refuse("forbidden", OWN);
  return { ...only, lastOwner: isLastOwner(members, only.userId) };
});

const pendingInvite = Effect.fn("Members.pendingInvite")(function* (caller: Caller, selector: string) {
  if (decide({ role: caller.role, support: null }, "members:manage").effect !== "allow") return yield* refuse("forbidden", refusalFor("members:manage"));
  const wanted = selector.trim();
  const invites = yield* listPendingInvites(caller.organization.id);
  const found = invites.find((row) => row.id === wanted) ?? invites.find((row) => row.email === wanted.toLowerCase());
  if (found === undefined) return yield* new NotFound({ message: `No pending invite matches ${selector}.` });
  return found;
});

export const orgMembers = defineCommand({
  name: "org_members",
  requires: "members:read",
  path: ["org", "member", "ls"],
  about: "List the Organization's members with each one's name, email, role and join date, and which one is you",
  title: "List members",
  examples: ["ployz org member ls"],
  kind: "read",
  agents: true,
  openWorld: false,
  positional: [],
  input: Schema.Struct({}),
  output: Schema.Array(Member),
  render: "table",
  run: (caller) => listMembers(caller.organization.id).pipe(Effect.map((members) => ({
    ok: true,
    output: members.map((row) => ({
      name: row.name,
      email: row.email,
      role: row.role,
      joined_at: row.joinedAt.toISOString(),
      you: row.userId === caller.userId,
    })),
  }) as const)),
});

export const orgMemberInvite = defineCommand({
  name: "org_member_invite",
  requires: "members:manage",
  path: ["org", "member", "invite"],
  about: `Make an invite link that adds whoever opens it as a member. It works once and lasts ${INVITE_DAYS} days`,
  title: "Invite a member",
  examples: ["ployz org member invite bob@example.com", "ployz org member invite bob@example.com --role admin"],
  kind: "write",
  removes: false,
  // Each call without an email makes another link; one for an email with a pending invite is refused.
  idempotent: false,
  gate: "never",
  agents: false,
  // `emailInvite` queues mail to the address the caller gave.
  openWorld: true,
  positional: ["email"],
  input: Schema.Struct({
    email: Schema.optionalKey(InviteEmail.annotate({ description: "Who the link is for, e.g. bob@example.com. Cloud emails it there when email is on. The link works for anyone who has it" })),
    role: Schema.optionalKey(InviteRole.annotate({ description: "The role it grants: admin or member (default member)" })),
  }),
  output: Invited,
  render: "message",
  run: (caller, input) => Effect.gen(function* () {
    if (decide({ ...caller, support: null }, "members:manage").effect !== "allow") return refused("forbidden", refusalFor("members:manage"));
    const config = yield* AppConfig;
    const invite = yield* createInvite(caller.organization.id, caller.userId, { email: input.email ?? null, role: input.role ?? "member" });
    const link = new URL(`/invite/${invite.token}`, config.app.url).toString();
    const emailedTo = yield* emailInvite(invite, caller.organization.id, caller.userId, link);
    return {
      ok: true,
      output: { id: invite.id, email: invite.email, role: invite.role, link, expires_at: invite.expiresAt.toISOString(), emailed_to: emailedTo },
      message: emailedTo === null
        ? `Send this link to the person you're inviting. It works once and lasts ${INVITE_DAYS} days.\n${link}`
        : `Emailed to ${emailedTo}. The link works once and lasts ${INVITE_DAYS} days.\n${link}`,
    } as const;
  }).pipe(Effect.catchTag("Conflict", conflictRefused)),
});

const RoleInput = Schema.Struct({ member: MemberSelector, role: MemberRole.annotate({ description: "The member's new role: owner, admin or member" }) });

// Refused before the gate, so demoting the last owner never asks for an approval it can't use.
const roleTarget = (caller: Caller, input: typeof RoleInput.Type) =>
  managed(caller, input.member, (role) => role === "owner" || input.role === "owner").pipe(
    Effect.flatMap((target) => target.lastOwner && input.role !== "owner" ? Effect.fail(refuse("conflict", OWNERLESS)) : Effect.succeed(target)),
  );

export const orgMemberRole = defineCommand({
  name: "org_member_role",
  requires: "members:manage",
  path: ["org", "member", "role"],
  about: "Change a member's role in the Organization. It takes effect at once. Only an owner can make or remove an owner, and the last owner stays one.",
  title: "Change a member's role",
  examples: ["ployz org member role bob@example.com admin", "ployz org member role Bob member"],
  kind: "write",
  removes: false,
  // Setting the role a member already holds writes the same row.
  idempotent: true,
  gate: {
    gate: "ask",
    agentsPropose: true,
    asked: (caller, input) => roleTarget(caller, input).pipe(Effect.map((target) => ({
      subject: `member:${target.userId}`,
      action: "member.role",
      verb: "set",
      name: `${target.email} to ${input.role}`,
      preview: { email: target.email, from: target.role, to: input.role },
      effects: target.role === input.role ? [] : [{ kind: "changes_role", name: `${target.email} from ${target.role} to ${input.role}`, node: target.userId, path: `members/${target.userId}` }],
    }))),
  },
  agents: true,
  openWorld: false,
  positional: ["member", "role"],
  input: RoleInput,
  output: Changed,
  render: "message",
  run: (caller, input) => Effect.gen(function* () {
    const target = yield* roleTarget(caller, input);
    yield* setMemberRole(caller.organization.id, target.userId, input.role, caller.userId);
    return { ok: true, output: { email: target.email, role: input.role }, message: `${target.email} is now ${input.role}.` } as const;
  }).pipe(Effect.catchTag("Conflict", conflictRefused)),
});

// Refused before the gate, so removing the last owner never asks for an approval it can't use.
const rmTarget = (caller: Caller, member: string) => managed(caller, member, (role) => role === "owner").pipe(
  Effect.flatMap((target) => target.lastOwner ? Effect.fail(refuse("conflict", OWNERLESS)) : Effect.succeed(target)),
);

const RemoveInput = Schema.Struct({
  member: Schema.optionalKey(MemberSelector),
  invite: Schema.optionalKey(Schema.NonEmptyString.annotate({ description: "A pending invite to revoke instead, by its ID from the list of invites or by the email it names, e.g. bob@example.com. Give this or member, not both" })),
});

type Removing = { readonly member: string; readonly invite?: never } | { readonly invite: string; readonly member?: never };

const removing = (input: typeof RemoveInput.Type): Effect.Effect<Removing, StoreRefused> => {
  if (input.member !== undefined && input.invite === undefined) return Effect.succeed({ member: input.member });
  if (input.invite !== undefined && input.member === undefined) return Effect.succeed({ invite: input.invite });
  return Effect.fail(refuse("invalid_argument", "Name the member to remove or the invite to revoke, not both."));
};

export const orgMemberRemove = defineCommand({
  name: "org_member_remove",
  requires: "members:manage",
  path: ["org", "member", "rm"],
  about: "Remove a member from the Organization, or revoke a pending invite. Removing a member permanently deletes their Organization Tokens and agent connections there and ends their devices' access to its Servers through Ployz Cloud. Their passkeys and devices stay trusted on its Servers until you remove them with ployz device rm --left. A revoked invite's link stops working at once; inviting again makes a new link.",
  title: "Remove a member or invite",
  examples: ["ployz org member rm bob@example.com", "ployz org member rm Bob", "ployz org member rm --invite bob@example.com"],
  kind: "write",
  removes: true,
  idempotent: true,
  gate: {
    gate: "ask",
    agentsPropose: true,
    asked: (caller, input) => Effect.gen(function* (): Effect.fn.Return<OperationAsked, Effect.Error<ReturnType<typeof rmTarget>> | StoreRefused | NotFound, Database> {
      const target = yield* removing(input);
      if (target.member !== undefined) {
        const member = yield* rmTarget(caller, target.member);
        return {
          subject: `member:${member.userId}`,
          action: "member.remove",
          verb: "remove",
          name: member.email,
          preview: { email: member.email, role: member.role },
          effects: [{ kind: "removes_member", name: member.email, node: member.userId, path: `members/${member.userId}` }],
        };
      }
      const invite = yield* pendingInvite(caller, target.invite);
      const name = invite.email ?? `${invite.role} link`;
      return {
        subject: `invite:${invite.id}`,
        action: "invite.revoke",
        verb: "remove",
        name,
        preview: { id: invite.id, email: invite.email, role: invite.role },
        effects: [{ kind: "revokes_invite", name, node: invite.id, path: `invites/${invite.id}` }],
      };
    }),
  },
  agents: true,
  openWorld: false,
  positional: ["member"],
  input: RemoveInput,
  output: Schema.Union([Removed, Revoked]),
  render: "message",
  run: (caller, input) => Effect.gen(function* () {
    const target = yield* removing(input);
    if (target.member !== undefined) {
      const member = yield* rmTarget(caller, target.member);
      yield* removeMembership(caller.organization.id, member.userId, caller.userId);
      const keys = (yield* hasKeyRemoval(caller.organization.id, member.userId)) ? " Remove their keys from your servers with ployz device rm --left." : "";
      return { ok: true, output: { email: member.email }, message: `${member.email} is no longer a member of ${caller.organization.slug}.${keys}` } as const;
    }
    const invite = yield* pendingInvite(caller, target.invite);
    const revoked = yield* revokeInvite(caller.organization.id, invite.id);
    return { ok: true, output: revoked, message: `Revoked the invite${revoked.email === null ? "" : ` for ${revoked.email}`}. Its link no longer works.` } as const;
  }).pipe(Effect.catchTag("Conflict", conflictRefused)),
});

export const orgInviteLs = defineCommand({
  name: "org_invite_ls",
  requires: "members:manage",
  path: ["org", "invite", "ls"],
  about: "List the Organization's pending invites with each one's ID, the email it names if any, the role it grants, who made it and when it expires",
  title: "List pending invites",
  examples: ["ployz org invite ls"],
  kind: "read",
  agents: false,
  openWorld: false,
  positional: [],
  input: Schema.Struct({}),
  output: Schema.Array(Invite),
  render: "table",
  run: (caller) => decide({ ...caller, support: null }, "members:manage").effect !== "allow" ? Effect.succeed(refused("forbidden", refusalFor("members:manage"))) : listPendingInvites(caller.organization.id).pipe(Effect.map((invites) => ({
    ok: true,
    output: invites.map((row) => ({
      id: row.id,
      email: row.email,
      role: row.role,
      invited_by: row.invitedBy,
      expires_at: row.expiresAt.toISOString(),
    })),
  }) as const)),
});

export const orgLeave = defineCommand({
  name: "org_leave",
  personOnly: true,
  requires: "org:read",
  path: ["org", "leave"],
  about: "Leave the Organization. Fails if you are its last owner",
  title: "Leave the Organization",
  examples: ["ployz org leave"],
  kind: "write",
  removes: true,
  // Once left, the same call finds no membership and is refused.
  idempotent: true,
  gate: "never",
  agents: false,
  openWorld: false,
  positional: [],
  input: Schema.Struct({ organization: Schema.NonEmptyString.annotate({ description: "The Organization to leave, by ID" }) }),
  output: Left,
  render: "message",
  // Leaves the Organization the input names, never the session's active one: a browser moves every session of the
  // user, so the active one can differ from the Organization `ployz` confirmed.
  run: (caller, input) => Effect.gen(function* () {
    const leaving = (yield* callerOrganizations(caller)).find((row) => row.id === input.organization);
    if (leaving === undefined) return refused("not_found", "You are not a member of that Organization. Nothing changed.");
    yield* removeMembership(leaving.id, caller.userId, caller.userId);
    return { ok: true, output: { organization: leaving.slug }, message: `You left ${leaving.slug}.` } as const;
  }).pipe(Effect.catchTag("Conflict", conflictRefused)),
});
