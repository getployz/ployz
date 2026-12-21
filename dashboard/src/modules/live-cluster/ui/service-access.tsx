import type { PortPublication } from "@ployz/sdk";
import { Globe, Lock, Plus, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Input } from "#/components/ui/input";
import { Popover, PopoverContent, PopoverTrigger } from "#/components/ui/popover";
import { ToggleGroup, ToggleGroupItem } from "#/components/ui/toggle-group";
import { type Ingress, type Login, type LoginChange, type LoginDraft, access, loginDraft, loginEdits, makePrivate, withAccess } from "../domain-login";

type PortsChange = (ports: ReadonlyArray<PortPublication>) => PortPublication[];

/**
 * Who can open a Service whose domains are `ports`, one setting every domain follows, with the paths left open and the
 * header the app gets. Each change applies to the ports staged when it's sent.
 */
export function ServiceAccess({ name, ports, disabled, onPorts }: {
  name: string;
  ports: ReadonlyArray<Ingress>;
  disabled: boolean;
  onPorts: (change: PortsChange, onRefused?: () => void) => void;
}) {
  const now = access(ports);
  const onChange = (change: LoginChange, onRefused: () => void) => onPorts((latest) => withAccess(latest, change), onRefused);
  const value = now.kind === "anyone" ? ["anyone"] : now.kind === "organization" ? ["organization"] : [];
  return (
    <div className="flex flex-col gap-3 rounded-lg border bg-muted/30 p-3">
      <div className="flex flex-wrap items-center gap-3">
        <div className="flex min-w-0 flex-1 flex-col gap-0.5">
          <span className="text-sm font-medium">Who can open {name}</span>
          <span className="text-xs text-muted-foreground">Every domain below follows this.</span>
        </div>
        <ToggleGroup variant="outline" size="sm" spacing={0} aria-label={`Who can open ${name}`} value={value} disabled={disabled}
          onValueChange={([next]) => { if (next !== undefined) onPorts(next === "organization" ? makePrivate : (latest) => withAccess(latest, () => null)); }}>
          <ToggleGroupItem value="anyone"><Globe />Anyone</ToggleGroupItem>
          <ToggleGroupItem value="organization"><Lock />Your organization</ToggleGroupItem>
        </ToggleGroup>
      </div>
      {now.kind === "mixed" ? (
        <div className="flex flex-wrap items-center gap-2">
          <p className="flex-1 text-xs text-muted-foreground">
            {ports.every((port) => port.mode === "ingress_login") ? "Domains ask for sign-in differently." : "Some domains are open to anyone."}
          </p>
          <Button variant="outline" size="xs" disabled={disabled} onClick={() => onPorts(makePrivate)}>Make all private</Button>
        </div>
      ) : now.kind === "organization" ? <LoginPaths login={now.login} disabled={disabled} onChange={onChange} /> : null}
    </div>
  );
}

function LoginPaths({ login, disabled, onChange }: { login: Login; disabled: boolean; onChange: (change: LoginChange, onRefused: () => void) => void }) {
  const only = login.only ?? [];
  const [label, paths] = only.length > 0 ? ["Sign-in needed only on:", only] : ["Open to anyone:", login.open ?? []];
  return (
    <div className="flex flex-wrap items-center gap-1.5">
      <span className="text-xs text-muted-foreground">{label}</span>
      {paths.length === 0 ? <span className="text-xs text-muted-foreground">Nothing</span>
        : paths.map((path) => <Badge key={path} variant="secondary" className="font-mono">{path}</Badge>)}
      <LoginPopover login={login} disabled={disabled} onChange={onChange} />
    </div>
  );
}

/**
 * Edits a copy of the login's open paths and header, and stages what changed once: when it closes, or when it goes
 * away still open, as it does when another tab's edit redraws the inspector.
 */
function LoginPopover({ login, disabled, onChange }: { login: Login; disabled: boolean; onChange: (change: LoginChange, onRefused: () => void) => void }) {
  const [draft, setDraft] = useState<LoginDraft | null>(null);
  const editing = useRef<LoginDraft | null>(null);
  const stage = useRef(onChange);
  useEffect(() => { stage.current = onChange; });
  const edit = (next: LoginDraft | null) => {
    editing.current = next;
    setDraft(next);
  };
  const finish = () => {
    const left = editing.current;
    const change = left === null ? null : loginEdits(left);
    edit(null);
    if (change !== null) stage.current(change, () => edit(left));
  };
  useEffect(() => finish, []);
  return (
    <Popover open={draft !== null} onOpenChange={(open) => open ? edit(loginDraft(login)) : finish()}>
      <PopoverTrigger render={<Button variant="link" size="xs" disabled={disabled}>Edit</Button>} />
      <PopoverContent align="start" className="w-96">
        {draft === null ? null : <LoginEditor draft={draft} onDraft={edit} />}
      </PopoverContent>
    </Popover>
  );
}

function LoginEditor({ draft, onDraft }: { draft: LoginDraft; onDraft: (draft: LoginDraft) => void }) {
  const only = draft.was.only ?? [];
  return (
    <div className="flex flex-col gap-4">
      {only.length > 0 ? (
        <div className="flex flex-col gap-2">
          <p className="text-sm font-medium">Sign-in needed only on</p>
          <div className="flex flex-wrap items-center gap-1.5">
            {only.map((path) => <Badge key={path} variant="secondary" className="font-mono">{path}</Badge>)}
          </div>
          <p className="text-xs text-muted-foreground">Set outside the dashboard.</p>
        </div>
      ) : <OpenPaths draft={draft} onDraft={onDraft} />}
      <div className="flex flex-col gap-2">
        <p className="text-sm font-medium">Tell your app who signed in</p>
        <Input aria-label="Header" className="font-mono" placeholder="X-WEBAUTH-USER" value={draft.header}
          onChange={(event) => onDraft({ ...draft, header: event.target.value })} />
        <p className="text-xs text-muted-foreground">Your app gets the visitor's email in this header. Leave it empty to send nothing.</p>
      </div>
    </div>
  );
}

function OpenPaths({ draft, onDraft }: { draft: LoginDraft; onDraft: (draft: LoginDraft) => void }) {
  const [path, setPath] = useState("");
  return (
    <div className="flex flex-col gap-2">
      <p className="text-sm font-medium">Open to anyone</p>
      <p className="text-xs text-muted-foreground">Paths visitors reach without signing in, like a health check or a webhook.</p>
      {draft.open.length === 0 ? null : (
        <div className="flex flex-wrap items-center gap-1.5">
          {draft.open.map((one) => (
            <Badge key={one} variant="secondary" className="font-mono"
              render={<button type="button" aria-label={`Remove ${one}`} onClick={() => onDraft({ ...draft, open: draft.open.filter((other) => other !== one) })} />}>
              {one}<X aria-hidden />
            </Badge>
          ))}
        </div>
      )}
      <form className="flex gap-2" onSubmit={(event) => {
        event.preventDefault();
        const next = path.trim();
        if (next === "") return;
        if (!draft.open.includes(next)) onDraft({ ...draft, open: [...draft.open, next] });
        setPath("");
      }}>
        <Input aria-label="Path open to anyone" className="font-mono" placeholder="/webhook/*" value={path}
          onChange={(event) => setPath(event.target.value)} />
        <Button type="submit" variant="outline" disabled={path.trim() === ""}><Plus data-icon="inline-start" />Add</Button>
      </form>
    </div>
  );
}
