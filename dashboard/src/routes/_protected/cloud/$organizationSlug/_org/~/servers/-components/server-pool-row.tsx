import { useState } from "react";
import { SettingsRow } from "#/components/settings/settings-section";
import { ConfirmableInput } from "#/components/store-write/confirmable-input";
import { SelectItem, SelectSeparator } from "#/components/ui/select";
import { PoolSelect } from "#/modules/service-placement/PoolSelect";
import { HintLabel } from "#/modules/service-placement/HintLabel";
import { usePlacementPreview } from "#/modules/service-placement/service-placement.store";

const NEW_POOL = "new pool";
const POOL_NAME = /^[a-z0-9][a-z0-9-]{0,31}$/;

/** A Server's pool: General takes any Service, a pooled Server only those whose Replicas name its pool. */
export function ServerPoolRow({ organizationSlug, server, servers, disabled }: {
  organizationSlug: string;
  server: string;
  servers: readonly string[];
  disabled: boolean;
}) {
  const preview = usePlacementPreview(organizationSlug);
  const [naming, setNaming] = useState(false);
  const [draft, setDraft] = useState("");
  const pool = preview.poolOf(server);
  const pools = [...new Set(servers.map(preview.poolOf).filter(Boolean))].sort();
  const stop = () => {
    setNaming(false);
    setDraft("");
  };
  const name = draft.trim();
  return (
    <SettingsRow label={<HintLabel label="Pool" hint="A pooled Server only runs services whose Replicas name its pool. General runs the rest." />}
      commit={naming ? "confirm" : "change"}
      control={naming ? (
        <ConfirmableInput aria-label="New pool" placeholder="burst" autoFocus commit="check" value={draft}
          onValueChange={setDraft} isDirty={name !== ""}
          error={name !== "" && !POOL_NAME.test(name) ? "Lowercase letters, digits and hyphens." : null}
          onConfirm={() => {
            if (!POOL_NAME.test(name)) return;
            preview.setPool(server, name);
            stop();
          }}
          onCancel={stop}
          onBlur={() => { if (draft === "") stop(); }} />
      ) : (
        <PoolSelect label="Pool" pools={pools} value={pool} disabled={disabled}
          onChange={(next) => (next === NEW_POOL ? setNaming(true) : preview.setPool(server, next))}
          footer={<><SelectSeparator /><SelectItem value={NEW_POOL} label="New pool…">New pool…</SelectItem></>} />
      )} />
  );
}
