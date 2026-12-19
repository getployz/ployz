import { placeOf } from "@ployz/sdk/config";
import { useMemo } from "react";
import { useLiveCluster, useLiveNamespaces } from "./live-cluster-provider";

/** A Project as the Servers say it: each Environment one of its Namespaces runs a Service in. */
export type LiveProject = { readonly name: string; readonly environments: ReadonlyArray<string> };

/** Projects derived from the Namespaces the Servers run, each with its Environments: nothing is stored. */
export function projectsOf(namespaces: ReadonlyArray<string>): LiveProject[] {
  const projects = new Map<string, Set<string>>();
  for (const namespace of namespaces) {
    const place = placeOf(namespace);
    if (place.kind !== "environment") continue;
    projects.set(place.project, (projects.get(place.project) ?? new Set()).add(place.environment));
  }
  return [...projects].map(([name, environments]) => ({ name, environments: [...environments].sort(byProduction) }))
    .sort((left, right) => left.name.localeCompare(right.name));
}

/** `production` first, then by name. */
const byProduction = (left: string, right: string) =>
  left === "production" ? -1 : right === "production" ? 1 : left.localeCompare(right);

/** The Projects this browser reads from the Servers, once this visit connects. */
export function useLivePlaces() {
  const { state, connect } = useLiveCluster();
  const read = useLiveNamespaces();
  const projects = useMemo(() => projectsOf(read.data?.namespaces ?? []), [read.data]);
  return { connected: state.kind === "open", connect, projects, isPending: state.kind === "open" && read.data === undefined, complete: read.data?.complete ?? false };
}
