import type { EnvValue, PatchEdit, RequestedServiceSpec, ResolvedServiceSpec } from "@ployz/sdk";
import type { StageAction } from "#/modules/drafts/drafts.server";

/** One change to a running Service, by its name; the Servers' live specs supply everything else. */
export type Intent =
  | { readonly service: string; readonly set: "image"; readonly to: string }
  | { readonly service: string; readonly set: "command"; readonly to: ReadonlyArray<string> }
  | { readonly service: string; readonly set: "var"; readonly key: string; readonly to: EnvValue | null }
  | { readonly service: string; readonly set: "replicas"; readonly to: number }
  | { readonly service: string; readonly set: "remove" };

/** A Service as the Servers run it: its ID, and the spec of one copy, which every edit's `from` is read off. */
type LiveService = { readonly serviceId: string; readonly spec: ResolvedServiceSpec };

export type Resolved = { readonly ok: true; readonly action: StageAction } | { readonly ok: false; readonly why: string };

/**
 * The live Services by name. A name the Servers run under two Service IDs is ambiguous, and copies whose specs differ
 * leave the choice to `overlayPatch`, which names the mix as a conflict: the first copy's values are only the `from`.
 */
export const liveServices = (specs: ReadonlyArray<ResolvedServiceSpec>) => {
  const byName = new Map<string, LiveService | "ambiguous">();
  for (const spec of specs) {
    const seen = byName.get(spec.name);
    if (seen === undefined) byName.set(spec.name, { serviceId: spec.service_id, spec });
    else if (seen !== "ambiguous" && seen.serviceId !== spec.service_id) byName.set(spec.name, "ambiguous");
  }
  return byName;
};

export const editOf = (intent: Exclude<Intent, { set: "remove" }>, spec: ResolvedServiceSpec | RequestedServiceSpec): { edit: PatchEdit } | { why: string } => {
  const { container } = spec;
  switch (intent.set) {
    case "image": return { edit: { image: { from: container.image, to: intent.to } } };
    case "command": return { edit: { command: { from: container.command, to: [...intent.to] } } };
    case "var": return { edit: { var: { key: intent.key, from: container.environment[intent.key] ?? null, to: intent.to } } };
    case "replicas":
      // A count alone can't say which region gains or loses a copy.
      if ((spec.rows ?? []).length > 0 || Object.keys(spec.regions ?? {}).length > 0) return { why: "it places its copies per region; change them with ployz" };
      return { edit: { replicas: { from: { mode: spec.mode }, to: { mode: { mode: "replicated", replicas: intent.to } } } } };
  }
};

/** The stage action `intent` is against the Servers' live specs, or why it can't be one. */
export const resolveIntent = (live: ReturnType<typeof liveServices>, intent: Intent): Resolved => {
  const service = live.get(intent.service);
  if (service === undefined) return { ok: false, why: `no Server runs ${intent.service}` };
  if (service === "ambiguous") return { ok: false, why: `${intent.service} runs under two Service IDs` };
  if (intent.set === "remove") return { ok: true, action: { remove: { service_id: service.serviceId, name: intent.service } } };
  const edited = editOf(intent, service.spec);
  return "why" in edited
    ? { ok: false, why: edited.why }
    : { ok: true, action: { stage: { service_id: service.serviceId, name: intent.service, edit: edited.edit } } };
};
