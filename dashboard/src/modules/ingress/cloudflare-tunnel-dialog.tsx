import { useId, useState } from "react";
import { Button } from "#/components/ui/button";
import { Combobox, ComboboxContent, ComboboxEmpty, ComboboxInput, ComboboxItem, ComboboxList } from "#/components/ui/combobox";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Field, FieldDescription, FieldError, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";
import { toErrorMessage } from "#/lib/error-message";
import { CloudflareTokenHelp } from "#/modules/ingress/cloudflare-token-help";
import { apiTokenProblem, normalizeZone, zoneProblem } from "#/modules/ingress/cloudflare.zone";
import { listCloudflareZonesServerFn } from "#/modules/ingress/doors.functions";

/** The dialog's steps. A step that waits on Cloudflare or Ployz Cloud can't be left until it answers. */
type Step =
  | { readonly at: "token" }
  | { readonly at: "zone"; readonly zones: readonly string[] };

/**
 * Cloudflare Tunnel, one step at a time: a token, then the zone it can see. Whoever opens it decides what the zone is
 * for: before the first Server, `onZone` checks the token and saves the plan; after, it sets the tunnel up on the
 * Servers. A refusal stays in the dialog with the token, so Try again needs nothing re-entered.
 */
export function CloudflareTunnelDialog({ organizationSlug, open, onOpenChange, submitLabel, onZone }: {
  organizationSlug: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  submitLabel: string;
  onZone: (choice: { readonly token: string; readonly zone: string }) => Promise<void>;
}) {
  const tokenId = useId();
  const zoneId = useId();
  const [token, setToken] = useState("");
  const [zone, setZone] = useState("");
  const [step, setStep] = useState<Step>({ at: "token" });
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const [tokenProblem, setTokenProblem] = useState<string | null>(null);
  const problem = step.at === "zone" && zone !== "" ? zoneProblem(zone, step.zones) : null;

  const reset = () => {
    setToken("");
    setZone("");
    setStep({ at: "token" });
    setRefusal(null);
    setTokenProblem(null);
  };
  const run = async (work: () => Promise<void>, fallback: string) => {
    setBusy(true);
    setRefusal(null);
    try {
      await work();
    } catch (error) {
      setRefusal(toErrorMessage(error, fallback));
    } finally {
      setBusy(false);
    }
  };
  const findZones = () => run(async () => {
    const found = await listCloudflareZonesServerFn({ data: { organizationSlug, token: token.trim() } });
    if (zone === "" && found.zones.length === 1) setZone(found.zones[0] ?? "");
    setStep({ at: "zone", zones: found.zones });
  }, "Cloudflare didn't answer. Try again.");
  const submit = () => run(async () => {
    await onZone({ token: token.trim(), zone: normalizeZone(zone) });
    reset();
    onOpenChange(false);
  }, "Ployz Cloud didn't answer. Try again.");

  return (
    <Dialog open={open} onOpenChange={(next) => {
      if (busy) return;
      if (!next) reset();
      onOpenChange(next);
    }}>
      <DialogContent className="sm:max-w-lg">
        <form className="flex min-w-0 flex-col gap-4" onSubmit={(event) => {
          event.preventDefault();
          if (busy) return;
          if (step.at === "token" && token.trim() !== "") {
            const malformed = apiTokenProblem(token);
            setTokenProblem(malformed);
            if (malformed === null) void findZones();
          }
          if (step.at === "zone" && zone !== "" && problem === null) void submit();
        }}>
          <DialogHeader>
            <DialogTitle>Cloudflare Tunnel</DialogTitle>
            <DialogDescription>Visitors arrive through Cloudflare, and your servers open no ports. Your domain's DNS must be on Cloudflare.</DialogDescription>
          </DialogHeader>
          <Field>
            <FieldLabel htmlFor={tokenId}>Cloudflare API token</FieldLabel>
            <Input id={tokenId} type="password" value={token} autoFocus autoComplete="off" spellCheck={false} className="font-mono"
              disabled={step.at !== "token" || busy} aria-invalid={tokenProblem !== null}
              onChange={(event) => { setToken(event.target.value); setTokenProblem(null); }} />
            {tokenProblem === null ? null : <FieldError>{tokenProblem}</FieldError>}
            <FieldDescription><CloudflareTokenHelp /></FieldDescription>
          </Field>
          {step.at === "zone" ? (
            <Field>
              <FieldLabel htmlFor={zoneId}>Zone</FieldLabel>
              <ZonePicker id={zoneId} zones={step.zones} zone={zone} disabled={busy || step.zones.length === 0} invalid={problem !== null} onZone={setZone} />
              <FieldDescription className={problem === null ? undefined : "text-destructive"}>
                {problem ?? (step.zones.length === 0
                  ? "This token can't see any zones. Give it access to your domain's zone."
                  : <>Apps get addresses like <span className="font-mono break-all">web-production.{zone === "" ? "example.com" : normalizeZone(zone)}</span>.</>)}
              </FieldDescription>
            </Field>
          ) : null}
          {refusal === null ? null : <p role="alert" className="text-sm text-destructive">{refusal}</p>}
          <DialogFooter>
            {step.at === "zone" ? (
              <Button type="button" variant="ghost" disabled={busy} onClick={() => { setStep({ at: "token" }); setRefusal(null); }}>Back</Button>
            ) : null}
            {step.at === "token" ? (
              <Button type="submit" disabled={busy || token.trim() === ""}>{busy ? <Spinner data-icon="inline-start" /> : null}Find zones</Button>
            ) : (
              <Button type="submit" disabled={busy || zone === "" || problem !== null}>{busy ? <Spinner data-icon="inline-start" /> : null}{submitLabel}</Button>
            )}
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

const SEARCHABLE_ZONES = 8;

export function ZonePicker({ id, zones, zone, disabled, invalid, onZone }: {
  id: string;
  zones: readonly string[];
  zone: string;
  disabled: boolean;
  invalid: boolean;
  onZone: (zone: string) => void;
}) {
  if (zones.length > SEARCHABLE_ZONES) {
    return (
      <Combobox items={[...zones]} value={zone === "" ? null : zone} disabled={disabled} autoHighlight
        onValueChange={(next: string | null) => onZone(next ?? "")}>
        <ComboboxInput id={id} placeholder="Pick a zone" autoFocus spellCheck={false} className="font-mono"
          disabled={disabled} aria-invalid={invalid || undefined} />
        <ComboboxContent>
          <ComboboxEmpty>No zone matches.</ComboboxEmpty>
          <ComboboxList>
            {(name: string) => <ComboboxItem key={name} value={name} className="font-mono">{name}</ComboboxItem>}
          </ComboboxList>
        </ComboboxContent>
      </Combobox>
    );
  }
  return (
    <Select value={zone === "" ? null : zone} disabled={disabled} onValueChange={(next) => onZone(next ?? "")}>
      <SelectTrigger id={id} autoFocus className="w-full font-mono" aria-invalid={invalid || undefined}>
        <SelectValue placeholder="Pick a zone" />
      </SelectTrigger>
      <SelectContent>
        <SelectGroup>
          {zones.map((name) => <SelectItem key={name} value={name} label={name} className="font-mono">{name}</SelectItem>)}
        </SelectGroup>
      </SelectContent>
    </Select>
  );
}
