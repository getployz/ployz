import { Globe, Lock, Plus, X } from "lucide-react";
import { useState } from "react";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Input } from "#/components/ui/input";
import { Popover, PopoverContent, PopoverTrigger } from "#/components/ui/popover";
import { ToggleGroup, ToggleGroupItem } from "#/components/ui/toggle-group";
import { type Access, type Login, type LoginChange, type LoginDraft, loginEdits, makePrivate } from "../domain-login";

const PUBLIC: LoginChange = () => null;

/** Who can open a Service, one setting every domain follows, with the paths left open and the header the app gets. */
export function ServiceAccess({ name, access, disabled, onChange }: {
  name: string;
  access: Access;
  disabled: boolean;
  onChange: (change: LoginChange) => void;
}) {
  const value = access.kind === "anyone" ? ["anyone"] : access.kind === "organization" ? ["organization"] : [];
  return (
    <div className="flex flex-col gap-3 rounded-lg border bg-muted/30 p-3">
      <div className="flex flex-wrap items-center gap-3">
        <div className="flex min-w-0 flex-1 flex-col gap-0.5">
          <span className="text-sm font-medium">Who can open {name}</span>
          <span className="text-xs text-muted-foreground">Every domain below follows this.</span>
        </div>
        <ToggleGroup variant="outline" size="sm" spacing={0} aria-label={`Who can open ${name}`} value={value} disabled={disabled}
          onValueChange={([next]) => { if (next !== undefined) onChange(next === "organization" ? makePrivate(access) : PUBLIC); }}>
          <ToggleGroupItem value="anyone"><Globe />Anyone</ToggleGroupItem>
          <ToggleGroupItem value="organization"><Lock />Your organization</ToggleGroupItem>
        </ToggleGroup>
      </div>
      {access.kind === "mixed" ? (
        <div className="flex flex-wrap items-center gap-2">
          {access.login === null ? <p className="flex-1 text-xs text-muted-foreground">Domains ask for sign-in on different paths.</p> : (
            <>
              <p className="flex-1 text-xs text-muted-foreground">Some domains are open to anyone and some aren't.</p>
              <Button variant="outline" size="xs" disabled={disabled} onClick={() => onChange(makePrivate(access))}>Make all private</Button>
            </>
          )}
        </div>
      ) : access.kind === "organization" ? <LoginPaths login={access.login} disabled={disabled} onChange={onChange} /> : null}
    </div>
  );
}

function LoginPaths({ login, disabled, onChange }: { login: Login; disabled: boolean; onChange: (change: LoginChange) => void }) {
  const open = login.open ?? [];
  const only = login.only ?? [];
  return (
    <>
      {only.length > 0 ? (
        <div className="flex flex-wrap items-center gap-1.5">
          <span className="text-xs text-muted-foreground">Sign-in needed only on:</span>
          {only.map((path) => <Badge key={path} variant="secondary" className="font-mono">{path}</Badge>)}
          <span className="text-xs text-muted-foreground">Set from the CLI.</span>
        </div>
      ) : null}
      <div className="flex flex-wrap items-center gap-1.5">
        <span className="text-xs text-muted-foreground">Open to anyone:</span>
        {open.length === 0 ? <span className="text-xs text-muted-foreground">Nothing</span>
          : open.map((path) => <Badge key={path} variant="secondary" className="font-mono">{path}</Badge>)}
        <OpenPathsPopover login={login} disabled={disabled} onChange={onChange} />
      </div>
    </>
  );
}

/** Edits a copy of the open paths and header, and stages the difference once when it closes. */
function OpenPathsPopover({ login, disabled, onChange }: { login: Login; disabled: boolean; onChange: (change: LoginChange) => void }) {
  const [draft, setDraft] = useState<LoginDraft | null>(null);
  return (
    <Popover open={draft !== null} onOpenChange={(open) => {
      if (open) return setDraft({ open: login.open ?? [], header: login.user_header ?? "" });
      const change = draft === null ? null : loginEdits(login, draft);
      setDraft(null);
      if (change !== null) onChange(change);
    }}>
      <PopoverTrigger render={<Button variant="link" size="xs" disabled={disabled}>Edit</Button>} />
      <PopoverContent align="start" className="w-96">
        {draft === null ? null : <OpenPathsEditor draft={draft} onDraft={setDraft} />}
      </PopoverContent>
    </Popover>
  );
}

function OpenPathsEditor({ draft, onDraft }: { draft: LoginDraft; onDraft: (draft: LoginDraft) => void }) {
  const [path, setPath] = useState("");
  return (
    <div className="flex flex-col gap-4">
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
      <div className="flex flex-col gap-2">
        <p className="text-sm font-medium">Tell your app who signed in</p>
        <Input aria-label="Header" className="font-mono" placeholder="X-WEBAUTH-USER" value={draft.header}
          onChange={(event) => onDraft({ ...draft, header: event.target.value })} />
        <p className="text-xs text-muted-foreground">Your app gets the visitor's email in this header. Leave it empty to send nothing.</p>
      </div>
    </div>
  );
}
