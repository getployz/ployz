import type { ServerListState } from "#/modules/machines/server-status";

/** What the Servers page shows. */
export type ServersPageState =
  | { readonly kind: "loading" }
  | { readonly kind: "unreachable" }
  | { readonly kind: "first-run" }
  | { readonly kind: "fleet"; readonly stale: boolean };

export function serversPageState({ list, servers }: { list: ServerListState; servers: number }): ServersPageState {
  if (list === "loading" || list === "unreachable") return { kind: list };
  if (servers === 0) return { kind: "first-run" };
  return { kind: "fleet", stale: list === "stale" };
}
