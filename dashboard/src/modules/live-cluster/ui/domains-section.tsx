import type { PortPublication } from "@ployz/sdk";
import { useLiveQuery } from "@tanstack/react-db";
import { useMutation } from "@tanstack/react-query";
import { useState } from "react";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Input } from "#/components/ui/input";
import { Label } from "#/components/ui/label";
import { Switch } from "#/components/ui/switch";
import { getClusterDomainCollection } from "#/collections/collections";
import { useCollectionScope } from "#/collections/use-collection-scope";
import { Spinner } from "#/components/ui/spinner";
import { toErrorMessage } from "#/lib/error-message";
import { reserveClusterDomainServerFn } from "#/modules/cluster-domain/cluster-domain.functions";
import { type Ingress, type LoginDraft, inheritedLogin, isIngress, newDomain, withDomain, withLoginOptions } from "../domain-login";
import { type CanvasService, stagedValue } from "../environment-model";
import { DomainLogin } from "./domain-login";

/** A hostname as a browser reaches it: lowercase, its labels letters, digits and hyphens, with a dot between them. */
const HOSTNAME = /^(?=.{1,253}$)([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/u;

/** The label a generated domain starts with: the Service, its Environment and its Project, as one DNS label. */
export function generatedLabel(service: string, environment: string, project: string) {
  return `${service}-${environment}-${project}`.toLowerCase().replace(/[^a-z0-9-]+/gu, "-").replace(/-+/gu, "-")
    .replace(/^-|-$/gu, "").slice(0, 63).replace(/-$/u, "");
}

/**
 * A Service's domains: the hostnames its ingress answers, each to a container port, some behind a Ployz login. Each
 * change stages the Service's ports, which a Deploy signs, touching only its own hostname. A generated domain lives
 * under the Organization's cluster domain, which the first one reserves.
 */
export function DomainsSection({ service, place, taken, disabled, onPorts }: {
  service: CanvasService;
  place: { readonly organizationSlug: string; readonly projectSlug: string; readonly environmentSlug: string };
  /** Hostnames another Service here already answers. */
  taken: ReadonlySet<string>;
  disabled: boolean;
  /** Stage `change` to the ports staged when it's sent. */
  onPorts: (change: (ports: ReadonlyArray<PortPublication>) => PortPublication[]) => void;
}) {
  const scope = useCollectionScope();
  const { data: domains } = useLiveQuery(getClusterDomainCollection(place.organizationSlug, scope));
  const clusterDomain = domains?.[0]?.name ?? null;
  const staged = stagedValue(service.edits, "ports");
  const ports = staged?.to ?? service.spec.ports;
  /** What its copies run now. A new Service runs nothing yet. */
  const running = service.isNew ? [] : service.spec.ports;
  const [hostname, setHostname] = useState("");
  const [port, setPort] = useState("80");
  const [problem, setProblem] = useState<string | null>(null);
  /** Whether the next domain requires a login, or null to follow the Service's other domains. */
  const [gated, setGated] = useState<boolean | null>(null);

  const add = (name: string) => {
    const host = name.trim().toLowerCase();
    const containerPort = Number(port);
    if (!HOSTNAME.test(host)) return setProblem("A domain is lowercase letters, digits and hyphens, with a dot between labels.");
    if (!Number.isInteger(containerPort) || containerPort < 1 || containerPort > 65535) return setProblem("A port is a number from 1 to 65535.");
    if (taken.has(host) || ports.some((existing) => isIngress(existing) && existing.hostname === host)) return setProblem(`${host} is already in use here.`);
    setProblem(null);
    setHostname("");
    setGated(null);
    onPorts((latest) => withDomain(latest, host, newDomain(latest, running, host, containerPort, gated)));
  };
  const reserve = useMutation({
    mutationFn: () => clusterDomain !== null ? Promise.resolve({ name: clusterDomain }) : reserveClusterDomainServerFn({ data: { organizationSlug: place.organizationSlug } }),
    onSuccess: ({ name }) => add(`${generatedLabel(service.name, place.environmentSlug, place.projectSlug)}.${name}`),
  });
  const remove = (host: string) => onPorts((latest) => withDomain(latest, host, null));
  const replace = (next: Ingress) => onPorts((latest) => withDomain(latest, next.hostname, next));
  const saveOptions = (host: string, draft: LoginDraft) => onPorts((latest) => withLoginOptions(latest, host, draft));

  const ingress = ports.filter(isIngress);
  return (
    <section className="flex flex-col gap-2">
      <h3 className="flex items-center gap-2 text-sm font-semibold">Domains {staged !== undefined ? <Badge variant="changed">Staged</Badge> : null}</h3>
      {ingress.length === 0 ? <p className="text-sm text-muted-foreground">No domain reaches {service.name}.</p> : (
        <ul className="flex flex-col gap-3">
          {ingress.map((entry) => (
            <li key={entry.hostname} className="flex flex-col gap-1 text-sm">
              <div className="flex items-center gap-2">
                <span className="min-w-0 flex-1 truncate font-mono text-xs">{entry.hostname}</span>
                {entry.mode === "ingress_login" ? <Badge variant="secondary">Login</Badge> : null}
                <span className="font-mono text-xs text-muted-foreground">→ {entry.container_port}</span>
                <Button variant="ghost" size="xs" disabled={disabled} onClick={() => remove(entry.hostname)}>Remove</Button>
              </div>
              <DomainLogin entry={entry} disabled={disabled} onChange={replace} onOptions={(draft) => saveOptions(entry.hostname, draft)} />
            </li>
          ))}
        </ul>
      )}
      <div className="flex flex-col gap-2 rounded-md border p-2">
        <div className="flex gap-2">
          <Input aria-label="Domain" className="font-mono" placeholder="shop.example.com" value={hostname} disabled={disabled}
            onChange={(event) => { setHostname(event.target.value); setProblem(null); }} />
          <Label className="sr-only" htmlFor="domain-port">Container port</Label>
          <Input id="domain-port" aria-label="Container port" className="w-24 font-mono" inputMode="numeric" value={port} disabled={disabled}
            onChange={(event) => setPort(event.target.value)} />
        </div>
        <div className="flex items-center gap-2">
          <Switch id="domain-login" checked={gated ?? inheritedLogin(ports, running) !== null} disabled={disabled} onCheckedChange={setGated} />
          <Label htmlFor="domain-login">Require Ployz login</Label>
        </div>
        <div className="flex justify-end gap-2">
          <Button variant="ghost" size="sm" disabled={disabled || reserve.isPending} onClick={() => reserve.mutate()}>
            {reserve.isPending ? <Spinner data-icon="inline-start" /> : null}
            Generate domain
          </Button>
          <Button variant="outline" size="sm" disabled={disabled || hostname.trim() === ""} onClick={() => add(hostname)}>Add domain</Button>
        </div>
        {problem !== null ? <p role="alert" className="text-sm text-destructive">{problem}</p> : null}
        {reserve.isError ? <p role="alert" className="text-sm text-destructive">{toErrorMessage(reserve.error, "No domain could be reserved.")}</p> : null}
      </div>
    </section>
  );
}
