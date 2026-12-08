import { useRef, useState } from "react";
import { useSuspenseQuery } from "@tanstack/react-query";
import { LinkIcon, MailIcon, UserIcon } from "lucide-react";
import { CopyButton } from "#/components/copy-button";
import { SettingsEmpty, SettingsList, SettingsListItem } from "#/components/settings/settings-list";
import { SettingsAddButton, SettingsFoot, SettingsSection } from "#/components/settings/settings-section";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "#/components/ui/alert-dialog";
import { Button } from "#/components/ui/button";
import { Dialog, DialogClose, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Field, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";
import { useExclusiveMutation } from "#/hooks/use-exclusive-mutation";
import { distinctNames } from "#/lib/distinct-names";
import { toErrorMessage } from "#/lib/error-message";
import { inviteMemberServerFn } from "#/modules/organization/members.functions";
import { organizationMembersQueryOptions, useMemberWrites } from "#/modules/organization/members.queries";
import { useSignAfterRemoval } from "#/modules/key-removal/use-sign-key-removal";
import { KeyRemovalsSection } from "#/routes/_protected/cloud/$organizationSlug/_org/-components/key-removals-section";
import { useOrganizationName } from "#/modules/organization/organization-state.queries";
import { assignableRoles, can, type InviteRole, type MemberRole } from "#/modules/organization/permissions";
import { calendarDay, useTimeZone } from "#/utils/time-zone";

const ROLE_LABELS = { owner: "Owner", admin: "Admin", member: "Member" } satisfies Record<MemberRole, string>;

type Pending = { kind: "remove"; email: string; name: string } | { kind: "leave" } | null;

export function MembersSettings({ organizationSlug }: { organizationSlug: string }) {
  const { data } = useSuspenseQuery(organizationMembersQueryOptions(organizationSlug));
  const organizationName = useOrganizationName(organizationSlug);
  const timeZone = useTimeZone();
  const day = calendarDay(timeZone);
  const [inviting, setInviting] = useState(false);
  const [confirming, setConfirming] = useState<Pending>(null);
  const { setRole, remove, revokeInvite: revoke, leave, refresh } = useMemberWrites(organizationSlug);
  const signAfterRemoval = useSignAfterRemoval(organizationSlug);

  const yourRole = data.members.find((row) => row.you)?.role ?? null;
  const manager = yourRole !== null && can(yourRole, "members:manage");
  const roles = yourRole === null ? [] : assignableRoles(yourRole);
  const memberNames = distinctNames(data.members.map((row) => [row.name, row.email]));

  return (
    <div className="flex flex-col gap-6">
      <SettingsSection id="members" title="Members">
        <SettingsList label="Members">
          {data.members.map((row, index) => {
            const editable = manager && !row.you && roles.includes(row.role);
            const name = memberNames[index] ?? row.name;
            return (
              <SettingsListItem
                key={row.email}
                media={<UserIcon />}
                label={<>{row.name}{row.you ? <span className="text-muted-foreground"> (you)</span> : null}</>}
                hint={`${row.email} · Joined ${day.format(new Date(row.joined_at))}`}
                commit={editable ? "change" : "none"}
                actions={(
                  <>
                    {editable ? (
                      <Select
                        value={row.role}
                        onValueChange={(next) => {
                          const role = roles.find((candidate) => candidate === next);
                          if (role && role !== row.role) setRole.mutate({ member: row.email, role });
                        }}
                      >
                        <SelectTrigger size="sm" className="w-32" aria-label={`Role of ${name}`}>
                          <SelectValue>{ROLE_LABELS[row.role]}</SelectValue>
                        </SelectTrigger>
                        <SelectContent>
                          <SelectGroup>
                            {roles.map((role) => <SelectItem key={role} value={role} label={ROLE_LABELS[role]}>{ROLE_LABELS[role]}</SelectItem>)}
                          </SelectGroup>
                        </SelectContent>
                      </Select>
                    ) : <span className="text-sm text-muted-foreground">{ROLE_LABELS[row.role]}</span>}
                    {row.you ? (
                      <Button variant="ghost" size="sm" onClick={() => setConfirming({ kind: "leave" })}>Leave</Button>
                    ) : editable ? (
                      <Button variant="ghost" size="sm" aria-label={`Remove ${name}`} onClick={() => setConfirming({ kind: "remove", email: row.email, name })}>Remove</Button>
                    ) : null}
                  </>
                )}
              />
            );
          })}
        </SettingsList>
      </SettingsSection>
      <KeyRemovalsSection organizationSlug={organizationSlug} />
      <PendingInvites invites={data.invites} timeZone={timeZone} manager={manager} onRevoke={(invite) => revoke.mutate(invite)} onInvite={() => setInviting(true)} />
      {inviting ? <InviteDialog organizationName={organizationName} mail={data.mail} invite={(input) => inviteMemberServerFn({ data: { organizationSlug, ...input } })} onInvited={refresh} onOpenChange={setInviting} /> : null}
      <AlertDialog
        open={confirming !== null}
        onOpenChange={(open) => {
          if (open) return;
          setConfirming(null);
          leave.reset();
        }}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{confirming?.kind === "remove" ? `Remove ${confirming.name}?` : `Leave ${organizationName}?`}</AlertDialogTitle>
            <AlertDialogDescription>
              {confirming?.kind === "remove"
                ? "They lose dashboard access, their CI keys stop working, and their devices lose access to its servers."
                : "You lose dashboard access, your CI keys stop working, and your devices lose access to its servers. Someone must invite you to come back."}
            </AlertDialogDescription>
          </AlertDialogHeader>
          {confirming?.kind === "leave" && leave.error ? (
            <p role="alert" className="text-sm text-destructive">{toErrorMessage(leave.error, "Couldn't leave the organization.")}</p>
          ) : null}
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              disabled={leave.isPending}
              onClick={() => {
                if (confirming?.kind !== "remove") return leave.mutate();
                const { email } = confirming;
                remove.mutate(email, { onSuccess: () => void signAfterRemoval(email).catch(() => undefined) });
                setConfirming(null);
              }}
            >
              {leave.isPending ? <Spinner data-icon="inline-start" /> : null}
              {confirming?.kind === "remove" ? "Remove" : "Leave"}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}

type PendingInvite = { id: string; email: string | null; role: InviteRole; invited_by: string; expires_at: string };

/** `timeZone` is the viewer's (`useTimeZone`), so the server render and the browser agree on each expiry's day. */
export function PendingInvites({ invites, timeZone, manager, onRevoke, onInvite }: {
  invites: readonly PendingInvite[];
  timeZone: string;
  manager: boolean;
  onRevoke: (invite: string) => void;
  onInvite: () => void;
}) {
  const day = calendarDay(timeZone);
  const revokeButtons = useRef(new Map<string, HTMLButtonElement>());
  const inviteButton = useRef<HTMLButtonElement>(null);
  const revokeNames = distinctNames(invites.map((invite) =>
    [invite.email ?? `link expiring ${day.format(new Date(invite.expires_at))}`, `from ${invite.invited_by}`, ROLE_LABELS[invite.role]]));
  // The invite below takes the revoked one's place, so focus moves to it, or up, or to Invite when none is left.
  function revoke(id: string) {
    const index = invites.findIndex((row) => row.id === id);
    const next = invites[index + 1] ?? invites[index - 1];
    onRevoke(id);
    (next ? revokeButtons.current.get(next.id) : inviteButton.current)?.focus();
  }

  return (
    <SettingsSection id="invites" title="Pending invites">
      {invites.length > 0 ? (
        <SettingsList label="Pending invites">
          {invites.map((invite, index) => (
            <SettingsListItem
              key={invite.id}
              media={invite.email ? <MailIcon /> : <LinkIcon />}
              label={invite.email ?? "Anyone with the link"}
              hint={`From ${invite.invited_by} · ${ROLE_LABELS[invite.role]} · expires ${day.format(new Date(invite.expires_at))}`}
              commit="change"
              actions={manager ? (
                <Button variant="ghost" size="sm" onClick={() => revoke(invite.id)}
                  aria-label={`Revoke ${revokeNames[index]}`}
                  ref={(button) => {
                    if (button) revokeButtons.current.set(invite.id, button);
                    return () => { revokeButtons.current.delete(invite.id); };
                  }}>
                  Revoke
                </Button>
              ) : undefined}
            />
          ))}
        </SettingsList>
      ) : (
        <SettingsEmpty title="No pending invites">An invite is a link that lets one person join.</SettingsEmpty>
      )}
      {manager ? (
        <SettingsFoot>
          <SettingsAddButton ref={inviteButton} onClick={onInvite}>Invite</SettingsAddButton>
        </SettingsFoot>
      ) : null}
    </SettingsSection>
  );
}

type InviteInput = { email: string | null; role: InviteRole };
type Invited = Awaited<ReturnType<typeof inviteMemberServerFn>>;

export function InviteDialog({ organizationName, mail, invite: send, onInvited, onOpenChange }: {
  organizationName: string;
  mail: boolean;
  invite: (input: InviteInput) => Promise<Invited>;
  onInvited: () => void;
  onOpenChange: (open: boolean) => void;
}) {
  const [email, setEmail] = useState("");
  const [role, setRole] = useState<InviteRole>("member");
  const invite = useExclusiveMutation({
    mutationFn: () => send({ email: email.trim() || null, role }),
    onSuccess: onInvited,
  });

  return (
    <Dialog open onOpenChange={onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Invite to {organizationName}</DialogTitle>
          <DialogDescription>
            {invite.data
              ? invite.data.message?.replace(invite.data.link, "").trim()
              : !email.trim()
                ? "Anyone with the link can join, once."
                : mail
                  ? "Ployz emails the link to this address. Anyone with the link can join, once."
                  : "The email only labels the invite. Anyone with the link can join, once."}
          </DialogDescription>
        </DialogHeader>
        {invite.data ? (
          <div className="flex items-center gap-2">
            <Input readOnly aria-label="Invite link" className="ph-no-capture font-mono text-xs" value={invite.data.link} onFocus={(event) => event.target.select()} />
            <CopyButton value={invite.data.link} label="Copy link" autoFocus />
          </div>
        ) : (
          <form
            id="invite-form"
            onSubmit={(event) => {
              event.preventDefault();
              invite.mutate();
            }}
          >
            <FieldGroup>
              <Field>
                <FieldLabel htmlFor="invite-email">Email (optional)</FieldLabel>
                <Input id="invite-email" type="email" autoComplete="off" placeholder="bob@example.com" value={email} onChange={(event) => setEmail(event.target.value)} autoFocus />
              </Field>
              <Field>
                <FieldLabel htmlFor="invite-role">Role</FieldLabel>
                <Select value={role} onValueChange={(next) => setRole(next === "admin" ? "admin" : "member")}>
                  <SelectTrigger id="invite-role" className="w-full">
                    <SelectValue>{role === "admin" ? "Admin" : "Member"}</SelectValue>
                  </SelectTrigger>
                  <SelectContent>
                    <SelectGroup>
                      <SelectItem value="member" label="Member">Member</SelectItem>
                      <SelectItem value="admin" label="Admin">Admin</SelectItem>
                    </SelectGroup>
                  </SelectContent>
                </Select>
              </Field>
              {invite.error ? <p role="alert" className="text-sm text-destructive">{toErrorMessage(invite.error, "Couldn't make the invite.")}</p> : null}
            </FieldGroup>
          </form>
        )}
        <DialogFooter>
          {invite.data ? (
            <DialogClose render={<Button />}>Done</DialogClose>
          ) : (
            <>
              <DialogClose render={<Button variant="outline" />}>Cancel</DialogClose>
              <Button type="submit" form="invite-form" disabled={invite.isPending}>
                {invite.isPending ? <Spinner data-icon="inline-start" /> : null}
                Make link
              </Button>
            </>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
