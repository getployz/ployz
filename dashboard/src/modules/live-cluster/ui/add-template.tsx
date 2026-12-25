import type { Patch, SealedIdentity } from "@ployz/sdk";
import { environmentId, sealedDigest, volumeBirth } from "@ployz/sdk/config";
import { useState } from "react";
import { toast } from "sonner";
import { Button } from "#/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Field, FieldContent, FieldDescription, FieldError, FieldLabel, FieldSet, FieldLegend, FieldTitle } from "#/components/ui/field";
import { RadioGroup, RadioGroupItem } from "#/components/ui/radio-group";
import { Spinner } from "#/components/ui/spinner";
import { toErrorMessage } from "#/lib/error-message";
import type { LiveNamespace } from "../live-cluster";
import { useFleet, useLiveCluster } from "../live-cluster-provider";
import { useStaging } from "../use-staging";
import { generatedSecret, install, keepsData, TEMPLATES, type Template } from "../templates";
import { DeployDialog } from "./deploy-bar";

/**
 * Services from the catalog, staged as new ones. Secrets are made and sealed here. A template that keeps data makes
 * its Volumes first, in a Deploy the passkey signs, on the Server the person picks, as `ployz volume add` does.
 */
export function AddTemplate({ namespace, live, taken }: { namespace: string; live: LiveNamespace; taken: ReadonlySet<string> }) {
  const { sealed } = useLiveCluster();
  const fleet = useFleet();
  const { patch, stage } = useStaging(namespace);
  const [open, setOpen] = useState(false);
  const [picked, setPicked] = useState<Template["id"]>(TEMPLATES[0]?.id ?? "");
  const [server, setServer] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [making, setMaking] = useState<{ readonly signs: Patch; readonly staged: Patch } | null>(null);
  const template = TEMPLATES.find((entry) => entry.id === picked);
  const servers = fleet?.reached ?? [];
  const home = server ?? (servers.length === 1 ? servers[0]?.id ?? null : null);

  const submit = () => {
    if (template === undefined) return;
    const staged = new Set((patch.new ?? []).map((spec) => spec.name));
    const clash = template.services.find((service) => taken.has(service.name) || staged.has(service.name));
    if (clash !== undefined) return setProblem(`${clash.name} is already a service here.`);
    const held = template.services.find((service) => service.volume !== undefined
      && live.volumes.some((volume) => volume.id.name === `${namespace}_${service.volume?.name}`));
    if (held?.volume !== undefined) return setProblem(`Volume ${held.volume.name} already holds data here.`);
    if (keepsData(template) && home === null) return setProblem("Pick the server that keeps its data.");
    const cluster = fleet?.cluster;
    if (template.secrets.length > 0 && (cluster === null || cluster === undefined)) {
      return setProblem("The server this browser entered by holds no Sealing Key to seal a secret to.");
    }
    void (async () => {
      try {
        const { sealValue } = await import("@ployz/sdk/authority");
        const secrets = Object.fromEntries(template.secrets.map((secret) => [secret, generatedSecret()]));
        const specs = install(template, secrets, {
          identity: (): SealedIdentity => ({ organization: "standalone", environment: environmentId(namespace), service: crypto.randomUUID() }),
          seal: (identity, key, plaintext) => {
            const value = sealValue(cluster ?? "", identity, key, plaintext).value;
            sealed.add(sealedDigest(value));
            return value;
          },
          birth: (name) => volumeBirth({
            namespace, name, first_on: home ?? "", made_at: Date.now(), seed: crypto.getRandomValues(new Uint8Array(16)),
          }),
        });
        const saved = await stage.mutateAsync(specs.map((spec) => ({ put_new: { spec } })));
        const mounting = new Set(template.services.filter((service) => service.volume !== undefined).map((service) => service.name));
        setOpen(false);
        if (mounting.size === 0) return toast.success(`${template.name} is staged. Deploy starts it.`);
        // Only the Services that mount a new Volume start now, each Volume on the server its birth names. They are the
        // specs made here, never Cloud's copy of them.
        setMaking({
          signs: { namespace, new: specs.filter((spec) => mounting.has(spec.name)) },
          // Staging's copy of the same drafts, which leave staging once they run.
          staged: { namespace, new: (saved.patch.new ?? []).filter((spec) => mounting.has(spec.name)) },
        });
      } catch (error) {
        setProblem(toErrorMessage(error, "It wasn't staged."));
      }
    })();
  };

  return (
    <>
      <Button variant="outline" size="sm" onClick={() => { setProblem(null); setOpen(true); }}>Add from template</Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Add from template</DialogTitle>
            <DialogDescription>Passwords are made and sealed in this browser. Ployz Cloud never sees them.</DialogDescription>
          </DialogHeader>
          <form id="add-template" className="flex max-h-[60vh] flex-col gap-4 overflow-y-auto" onSubmit={(event) => { event.preventDefault(); submit(); }}>
            <FieldSet>
              <FieldLegend variant="label">Template</FieldLegend>
              <RadioGroup value={picked} onValueChange={(next) => { setPicked(String(next)); setProblem(null); }}>
                {TEMPLATES.map((entry) => (
                  <FieldLabel key={entry.id} htmlFor={`template-${entry.id}`}>
                    <Field orientation="horizontal">
                      <FieldContent>
                        <FieldTitle>{entry.name}</FieldTitle>
                        <FieldDescription>
                          {entry.summary} Adds {entry.services.map((service) => service.name).join(" and ")}
                          {keepsData(entry) ? ", keeping its data on a volume" : ""}.
                        </FieldDescription>
                      </FieldContent>
                      <RadioGroupItem id={`template-${entry.id}`} value={entry.id} />
                    </Field>
                  </FieldLabel>
                ))}
              </RadioGroup>
            </FieldSet>
            {template !== undefined && keepsData(template) && servers.length > 1 ? (
              <FieldSet>
                <FieldLegend variant="label">Keep its data on</FieldLegend>
                <RadioGroup value={home ?? ""} onValueChange={(next) => { setServer(String(next)); setProblem(null); }}>
                  {servers.map((entry) => (
                    <Field key={entry.id} orientation="horizontal">
                      <RadioGroupItem id={`home-${entry.id}`} value={entry.id} />
                      <FieldLabel htmlFor={`home-${entry.id}`} className="font-normal">{entry.name}</FieldLabel>
                    </Field>
                  ))}
                </RadioGroup>
              </FieldSet>
            ) : null}
            {problem !== null ? <FieldError>{problem}</FieldError> : null}
          </form>
          <DialogFooter>
            <Button variant="outline" onClick={() => setOpen(false)}>Cancel</Button>
            <Button type="submit" form="add-template" disabled={stage.isPending}>
              {stage.isPending ? <Spinner data-icon="inline-start" /> : null}
              {template !== undefined && keepsData(template) ? "Stage and make its volume" : "Stage"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
      {making !== null ? <DeployDialog namespace={namespace} live={live} only={making.signs} shipped={making.staged} onClose={() => setMaking(null)} /> : null}
    </>
  );
}
