import { useMemo, useState, type ReactNode } from "react";
import { brokenVariables } from "#/modules/config-store/store-broken";
import { serviceSettingRows } from "#/modules/config-store/store-services";
import { serviceVariables, storeManagedExports, storeReferenceTargets, storeVariableWriter } from "#/modules/config-store/store-variables";
import { variableReferrers } from "#/modules/variables/variable-template";
import { useStoreWriter, type Write } from "#/modules/config-store/store-write";
import { useSealing } from "#/modules/sealing/use-sealing";
import { Link, useLoaderData } from "@tanstack/react-router";
import { ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { BracesIcon } from "lucide-react";
import { Button } from "#/components/ui/button";
import { buttonVariants } from "#/components/ui/button-variants";
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "#/components/ui/empty";
import { Separator } from "#/components/ui/separator";
import type { SealedControls, VariableAddInput } from "./variables/variable-types";
import { VariablesPanel } from "./variables/variables-panel";
import type { PlainVariableRecord, VariableRecord, VariableWriter } from "#/modules/variables/variables";
import type { ReferenceTarget } from "#/modules/variables/variable-autocomplete";
import type { RawEditorDiff } from "#/modules/variables/variable-raw-editor";
import { ServiceVariablesRawEditor } from "./ServiceVariablesRawEditor";
import { type BrokenReference, type DomainRow, type EnvironmentRef, type EnvironmentView, type ServiceListing } from "#/modules/config-store/store-view-types";

const LINK = buttonVariants({ variant: "link", size: "sm", className: "h-auto p-0" });

/** A Config Store Service's variables: each edit is one optimistic write of `SERVICE.env.KEY`; a secret never reads back. */
export function StoreServiceVariablesTab({ organizationSlug, environment, service, services, settings, changes, broken, domains = [] }: {
  organizationSlug: string;
  environment: EnvironmentRef;
  service: ServiceListing;
  services: readonly ServiceListing[];
  /** The Environment's Settings, with this tab's pending edits over them. */
  settings: EnvironmentView;
  /** What the next Deploy changes in it, by Setting. */
  changes: ReadonlyMap<string, unknown>;
  /** The Environment's broken references (`DiffView.broken`). */
  broken: readonly BrokenReference[];
  /** The Environment's public domains, used for `PLOYZ_PUBLIC_DOMAIN`. */
  domains?: readonly DomainRow[];
}) {
  const store = useStoreWriter(organizationSlug);
  const sealing = useSealing(organizationSlug);
  const { environmentId } = useLoaderData({ from: ENVIRONMENT_ROUTE_FROM });
  const rows = serviceSettingRows(settings, service.name);
  const variables = serviceVariables(rows, service.id, changes, brokenVariables(broken, service.name));
  const writer = storeVariableWriter(store, environment, service.name, variables,
    { prepare: sealing.prepare, target: { environment: environmentId, service: service.id } });
  const referrers = useMemo(() => variableReferrers(settings), [settings]);
  const valueTargets = useMemo(() => storeReferenceTargets(settings, services, service.id, domains), [settings, services, service.id, domains]);
  const serviceNames = useMemo(() => services.map((listed) => listed.name), [services]);
  const managedExports = useMemo(() => storeManagedExports(service, settings.environment, domains), [service, settings.environment, domains]);

  return (
    <ServiceVariablesView
      variables={variables}
      writer={writer}
      managed={<ManagedVariables managed={managedExports} />}
      valueTargets={valueTargets}
      serviceNames={serviceNames}
      sealing={{
        state: sealing.state,
        addServer: <Link to="/cloud/$organizationSlug/~/servers" params={{ organizationSlug }} className={LINK}>Add server</Link>,
      }}
      onCreateVariable={({ key, value, sealed, exported }) => writer.create(key, value, sealed, exported)}
      onSealVariable={(variable) => writer.seal(variable.key, variable.value.value)}
      onSetExported={(variable, exported) => writer.export(variable.key, exported)}
      onApplyRaw={({ creates, updates, deletes }) => writer.replace([...creates, ...updates], deletes)}
      onRename={(variable, to, updateReferences) => writer.rename(variable.key, to, updateReferences)}
      referrersOf={(variable) => referrers(service.name, variable.key)}
    />
  );
}

/** A Service's variables tab: its variables, the raw editor and the variables Ployz adds. */
function ServiceVariablesView({
  variables, writer, managed, valueTargets, serviceNames, onCreateVariable, onSealVariable, onSetExported, onApplyRaw, onRename, referrersOf, sealing,
}: {
  variables: VariableRecord[];
  writer: VariableWriter;
  /** The variables Ployz adds. */
  managed: ReactNode;
  valueTargets: ReferenceTarget[];
  serviceNames: readonly string[];
  onCreateVariable: (input: VariableAddInput) => Write;
  onSealVariable: (variable: PlainVariableRecord) => Write;
  onSetExported: (variable: VariableRecord, exported: boolean) => void;
  onApplyRaw: (diff: RawEditorDiff) => Write;
  onRename: (variable: VariableRecord, to: string, updateReferences: boolean) => void;
  referrersOf: (variable: VariableRecord) => readonly string[];
  sealing: SealedControls;
}) {
  const [rawEditorOpen, setRawEditorOpen] = useState(false);
  return (
    <div className="mx-auto w-full max-w-2xl">
      <VariablesPanel
        variables={variables}
        collection={writer}
        sealing={sealing}
        countNoun="Service Variable"
        onCreateVariable={onCreateVariable}
        onSealVariable={onSealVariable}
        onSetExported={onSetExported}
        onRename={onRename}
        referrersOf={referrersOf}
        valueTargets={valueTargets}
        serviceNames={serviceNames}
        headerActions={
          <Button
            type="button"
            variant="ghost"
            onClick={() => setRawEditorOpen(true)}
          >
            <BracesIcon data-icon="inline-start" />
            Raw editor
          </Button>
        }
        renderAfterList={() => <><Separator />{managed}</>}
        emptyState={
          <Empty>
            <EmptyHeader>
              <EmptyTitle>No variables yet</EmptyTitle>
              <EmptyDescription>
                Add variables one by one or paste them into the{" "}
                <button
                  type="button"
                  className="underline underline-offset-4"
                  onClick={() => setRawEditorOpen(true)}
                >
                  raw editor
                </button>
              </EmptyDescription>
            </EmptyHeader>
          </Empty>
        }
      />

      <ServiceVariablesRawEditor
        open={rawEditorOpen}
        onOpenChange={setRawEditorOpen}
        onApply={onApplyRaw}
        variables={variables}
        valueTargets={valueTargets}
        sealing={sealing.state}
      />
    </div>
  );
}

/** None of them is a secret, so each shows its value. */
function ManagedVariables({ managed }: { managed: readonly { key: string; value: string }[] }) {
  return (
    <section>
      <h2 className="font-medium">{managed.length} Ployz reference defaults</h2>
      <div className="pt-2">
        <p className="text-sm text-muted-foreground">Available in {"${{ }}"} references. Variables you set take precedence.</p>
        <div className="mt-4">
          {managed.map((variable) => (
            <div key={variable.key} className="grid grid-cols-2 items-center gap-3 border-b py-2 last:border-b-0">
              <div className="min-w-0 truncate font-mono text-sm" title={variable.key}>{variable.key}</div>
              <div className="min-w-0 truncate font-mono text-sm text-muted-foreground" title={variable.value}>{variable.value}</div>
            </div>
          ))}
        </div>
      </div>
    </section>
  );
}
