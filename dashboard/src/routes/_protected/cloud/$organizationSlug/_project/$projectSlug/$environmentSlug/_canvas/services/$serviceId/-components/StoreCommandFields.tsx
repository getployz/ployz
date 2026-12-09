import { useState } from "react";
import { XIcon } from "lucide-react";
import type { ServiceListing } from "@ployz/sdk";
import { Button } from "#/components/ui/button";
import { Combobox, ComboboxChip, ComboboxChips, ComboboxChipsInput, ComboboxContent, ComboboxEmpty, ComboboxItem, ComboboxList, ComboboxValue, useComboboxAnchor } from "#/components/ui/combobox";
import { SettingsRow } from "#/components/settings/settings-section";
import { scalarSetting, settingError } from "#/modules/config-store/catalog";
import { commandOf, commandText as shown, isArgs, splitArgs } from "#/modules/config-store/command-args";
import { changedProps, settingText } from "#/modules/config-store/store-services";
import { ENTRYPOINT_MODE, NeedsShell, SHELL_MODE } from "./CommandPrefix";
import { ServiceCommandField } from "./ServiceCommandField";
import { SettingsDisclosure } from "./settings-disclosure";
import type { StoreService } from "./StoreServiceDrawer";

/**
 * The start command. On an image or a Dockerfile its prefix picks whether it goes to the image's entrypoint or
 * replaces it; Railpack's images run it in a shell either way.
 */
export function StoreStartCommand({ state, railpack }: { state: StoreService; railpack: boolean }) {
  const row = state.rows.get("startCommand");
  if (!row) return null;
  const setting = scalarSetting("startCommand");
  const replaces = state.rows.get("replaceEntrypoint")?.value === true;
  return (
    <ServiceCommandField label={setting.title} placeholder="Image default"
      value={shown(commandOf(row.value))}
      {...changedProps(state.changes.get("startCommand"), (value) => shown(commandOf(value)) ?? "")}
      mode={railpack ? undefined : { ...ENTRYPOINT_MODE, on: !replaces, onChange: (on) => state.set("replaceEntrypoint", !on) }}
      modeChanged={state.changes.has("replaceEntrypoint")}
      validate={(raw) => settingError(setting, raw)}
      onCommit={(value) => state.set("startCommand", value)} />
  );
}

/** The pre-deploy command in its group. Its prefix runs it in a shell or directly. */
export function StorePreDeployCommand({ state, groupLabel }: { state: StoreService; groupLabel: string }) {
  const row = state.rows.get("preDeployCommand");
  const [directDraft, setDirectDraft] = useState(false);
  if (!row) return null;
  const setting = scalarSetting("preDeployCommand");
  const value = commandOf(row.value);
  const direct = value === null ? directDraft : isArgs(value);
  const save = (text: string | null, asArgs: boolean) => state.set("preDeployCommand", text === null ? null : asArgs ? splitArgs(text) : text);
  const runDirect = (next: boolean) => {
    setDirectDraft(next);
    if (value !== null && next !== direct) void save(shown(value), next);
  };
  return (
    <ServiceCommandField label={setting.title} groupLabel={groupLabel} placeholder="None"
      value={shown(value)}
      {...changedProps(state.changes.get("preDeployCommand"), (before) => shown(commandOf(before)) ?? "")}
      mode={{ ...SHELL_MODE, on: !direct, onChange: (on) => runDirect(!on) }}
      validate={(raw) => direct && splitArgs(raw).length === 0 ? "Enter a command." : settingError(setting, raw)}
      onCommit={(text) => save(text, direct)}>
      {(text) => <NeedsShell text={text} direct={direct} onShell={() => runDirect(false)} />}
    </ServiceCommandField>
  );
}

/** The Services this one waits for before it starts, by their private names, behind its `+ Start after`. */
export function StoreStartAfter({ state, services }: { state: StoreService; services: readonly ServiceListing[] }) {
  const anchor = useComboboxAnchor();
  const row = state.rows.get("after");
  if (!row) return null;
  const after = Array.isArray(row.value) ? row.value.map(settingText) : [];
  const names = new Map(services.filter((other) => other.id !== state.service.id).map((other) => [other.private_dns, other.name]));
  const change = state.changes.get("after");
  const save = (next: readonly string[]) => state.set("after", next.length ? [...next].sort() : null);
  return (
    <SettingsDisclosure label="Start after" addLabel="Start after" configured={after.length > 0}>
      {(close) => (
        <SettingsRow label="Start after" commit="change" control={
          <div className="flex items-center gap-1">
            <Combobox multiple items={[...names.keys()]} value={after} itemToStringLabel={(name: string) => names.get(name) ?? name}
              onValueChange={(next: string[]) => void save(next)}>
              <ComboboxChips ref={anchor} className="min-w-56" data-changed={change ? true : undefined}
                title={change ? `Deployed: ${Array.isArray(change.before) && change.before.length ? change.before.map(settingText).join(", ") : "none"}` : undefined}>
                <ComboboxValue>
                  {(selected: string[]) => <>
                    {selected.map((name) => <ComboboxChip key={name}>{names.get(name) ?? name}</ComboboxChip>)}
                    <ComboboxChipsInput aria-label="Start after" placeholder={selected.length ? undefined : "Services"} />
                  </>}
                </ComboboxValue>
              </ComboboxChips>
              <ComboboxContent anchor={anchor}>
                <ComboboxEmpty>No other services.</ComboboxEmpty>
                <ComboboxList>
                  {(name: string) => <ComboboxItem key={name} value={name}>{names.get(name) ?? name}</ComboboxItem>}
                </ComboboxList>
              </ComboboxContent>
            </Combobox>
            <Button type="button" variant="ghost" size="icon-sm" aria-label="Remove start after"
              onClick={() => after.length ? void save([]) : close()}>
              <XIcon />
            </Button>
          </div>
        } />
      )}
    </SettingsDisclosure>
  );
}
