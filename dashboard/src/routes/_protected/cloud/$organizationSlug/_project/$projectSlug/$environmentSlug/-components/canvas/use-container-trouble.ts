import { useQuery } from "@tanstack/react-query";
import { useCallback, useEffect, useState } from "react";
import type { EnvironmentMarkers, MetricRead } from "#/modules/metrics/metrics";
import { type Marker, serviceMetrics } from "#/modules/metrics/metrics-model";
import { environmentMarkersQueryOptions } from "#/modules/metrics/metrics.queries";
import { containerTrouble, LOOP_QUIET_MS, TROUBLE_WINDOW_MS } from "./node-status";

const NO_NAMES: ReadonlyMap<string, string> = new Map();
const NO_MARKERS: readonly Marker[] = [];
const NO_HISTORY = { stepMs: 0, points: [], servers: [] };
const markersOf = (read: MetricRead<EnvironmentMarkers>, service: string) =>
  serviceMetrics(read.type === "history" ? { ...read, history: read.history[service] ?? NO_HISTORY } : read, NO_NAMES).markers;

/**
 * An OOM kill in the last hour or a crash-looping replica of a Service, or null. Never suspends: loading, a failed read,
 * or Cloud keeping no metrics leave the card as it was. Expiry runs against the clock, not the
 * read, so a marker expires on time while refetches fail and the last read stays cached.
 */
export function useContainerTrouble(scope: { organizationSlug: string; environmentId: string }, service: string) {
  const select = useCallback((read: MetricRead<EnvironmentMarkers>) => markersOf(read, service), [service]);
  const { data: markers = NO_MARKERS, dataUpdatedAt } = useQuery({ ...environmentMarkersQueryOptions(scope), select });
  const [tick, setTick] = useState(Date.now);
  // The timer only wakes for the next expiry, so a read that lands in between brings the clock up to date.
  const now = Math.max(tick, dataUpdatedAt);
  useEffect(() => {
    const expiries = markers.flatMap((marker) => [marker.at + LOOP_QUIET_MS, marker.at + TROUBLE_WINDOW_MS]).filter((expiry) => expiry > now);
    if (expiries.length === 0) return;
    const timer = setTimeout(() => setTick(Date.now()), Math.min(...expiries) - now);
    return () => clearTimeout(timer);
  }, [markers, now]);
  return containerTrouble(markers, now);
}
