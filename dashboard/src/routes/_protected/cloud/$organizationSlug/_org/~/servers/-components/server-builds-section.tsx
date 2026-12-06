import { Link } from "@tanstack/react-router";
import { SettingsField, SettingsGroup } from "#/components/settings/settings-group";
import { SettingsSection } from "#/components/settings/settings-section";
import { Spinner } from "#/components/ui/spinner";
import { Select, SelectContent, SelectGroup, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Switch } from "#/components/ui/switch";
import type { RuntimeMachineRecord } from "#/modules/runtime/runtime.collection";
import type { BuildConcurrencyChange } from "#/modules/machines/server-policy";
import { useServerPolicy } from "#/modules/machines/server-policy.hooks";
import type { RoleGate } from "#/modules/organization/members.queries";
import { PolicyStalled } from "./policy-stalled";

const BUILD_CONCURRENCY_CHOICES = [1, 2, 4, 8];

/** One Server's part in builds: whether it takes them, and how many at once. Where builds run first is org-wide. */
export function ServerBuildsSection({ machine, organizationSlug, gate }: { machine: RuntimeMachineRecord; organizationSlug: string; gate: RoleGate }) {
  const policy = useServerPolicy(machine, organizationSlug, "build settings");
  const concurrency = useServerPolicy(machine, organizationSlug, "builds at once");
  const choices = [
    ...new Set([
      ...BUILD_CONCURRENCY_CHOICES,
      ...(concurrency.concurrency === "automatic" ? [] : [concurrency.concurrency]),
    ]),
  ].sort((left, right) => left - right);
  const label = (value: BuildConcurrencyChange) =>
    value !== "automatic" ? String(value) : concurrency.automatic === null ? "Auto" : `Auto (${concurrency.automatic})`;

  return (
    <SettingsSection id="server-builds" title="Builds" description={<>
      Which builders go first is set in{" "}
      <Link className="underline underline-offset-4" to="/cloud/$organizationSlug/~/settings" params={{ organizationSlug }} search={{ section: "builds" }}>Organization › Builds</Link>.
    </>}>
      <SettingsGroup
        label="Run builds here"
        hint={machine.building ? "Building now" : undefined}
        commit="change"
        control={(
          <Switch
            aria-label="Run builds here"
            checked={policy.acceptsBuilds}
            disabled={!gate.allowed}
            pending={policy.applying}
            title={gate.reason}
            onCheckedChange={(acceptsBuilds) => policy.request({ acceptsBuilds })}
          />
        )}
      >
        {policy.acceptsBuilds ? (
          <SettingsField
            label="Builds at once"
            commit="change"
            control={(
              <Select
                disabled={!gate.allowed || concurrency.applying}
                value={String(concurrency.concurrency)}
                onValueChange={(value) => {
                  if (value === "automatic") concurrency.request({ buildConcurrency: "automatic" });
                  else if (value) concurrency.request({ buildConcurrency: Number(value) });
                }}
              >
                <SelectTrigger aria-label="Builds at once" title={gate.reason}>
                  <SelectValue>{label(concurrency.concurrency)}</SelectValue>
                  {concurrency.applying ? <Spinner className="ml-auto" /> : null}
                </SelectTrigger>
                <SelectContent>
                  <SelectGroup>
                    <SelectItem value="automatic" label={label("automatic")}>{label("automatic")}</SelectItem>
                    {choices.map((choice) => (
                      <SelectItem key={choice} value={String(choice)} label={String(choice)}>{choice}</SelectItem>
                    ))}
                  </SelectGroup>
                </SelectContent>
              </Select>
            )}
          />
        ) : null}
        {policy.stalled ? <div className="px-3 py-1"><PolicyStalled machine={machine} onRetry={policy.retry} /></div> : null}
        {concurrency.stalled ? <div className="px-3 py-1"><PolicyStalled machine={machine} onRetry={concurrency.retry} /></div> : null}
      </SettingsGroup>
    </SettingsSection>
  );
}
