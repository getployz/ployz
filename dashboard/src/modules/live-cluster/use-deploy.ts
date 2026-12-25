import type { Patch } from "@ployz/sdk";
import { useIsMutating, useMutation, useQueryClient } from "@tanstack/react-query";
import { useMatch, useNavigate, useParams } from "@tanstack/react-router";
import { useEffect, useState } from "react";
import { toast } from "sonner";
import { ENVIRONMENT_INDEX_ROUTE_TO, ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { toErrorMessage } from "#/lib/error-message";
import { approve } from "#/modules/passkeys/passkey-approval";
import { problemOf } from "#/modules/passkeys/passkey-statement";
import { inspectorExit } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/CanvasInspectorHeader";
import { type Checked, checkedOf, firstCopiesOf, needsLook, type Pinned, pinSpecs, type Review, reviewOf, signVersions } from "./deploy-plan";
import { stagedCount } from "./environment-model";
import type { Fleet, LiveNamespace } from "./live-cluster";
import { handOffDeployServerFn } from "./live-cluster.functions";
import { lastKnownQuery } from "./live-cluster.queries";
import { useFleet, useLiveCluster } from "./live-cluster-provider";
import { stagingQueryOptions, tagPinsQueryOptions } from "./staging.queries";
import { stagingKey, useStaging } from "./use-staging";

/** Whether a passkey prompt may open now: Safari allows one only soon after a click. */
const clickStillCounts = () => navigator.userActivation?.isActive !== false;

/** A part of staging to sign alone, and staging's own copy of it. */
export type Part = { readonly signs: Patch; readonly staged: Patch };

/**
 * The one Deploy of an Environment. It asks for the passkey at once, or opens Details when there is something to see
 * first, and hands what was signed to Cloud to roll out. It signs only what a settled Fleet runs.
 */
export function useDeploy(namespace: string, read: (LiveNamespace & { readonly fleet: Fleet }) | undefined) {
  const live = read?.fleet.settled === true ? read : undefined;
  const { organizationSlug, sealed } = useLiveCluster();
  const fleet = useFleet();
  const { staging, patch } = useStaging(namespace);
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const params = useParams({ from: ENVIRONMENT_ROUTE_FROM });
  const detailsOpen = useMatch({
    from: "/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/_canvas/",
    shouldThrow: false,
    select: ({ search }) => search.details === true,
  }) ?? false;
  const [part, setPart] = useState<Part | null>(null);
  const [looks, setLooks] = useState(0);
  const saving = useIsMutating({ mutationKey: stagingKey(namespace) }) > 0;
  const mutationKey = ["deploy", namespace];
  const pending = useIsMutating({ mutationKey }) > 0;
  const count = stagedCount(patch);

  const review = (of: Part | null = part) => live === undefined ? null : reviewOf(of ?? { signs: patch, staged: patch }, live, sealed);

  const check = async (asked: Review): Promise<Checked> => {
    const { prepared, silent } = asked;
    if (prepared.kind !== "ready") return checkedOf(asked, { ok: true, specs: [], pins: [] }, []);
    const [pinned, known] = await Promise.all([
      queryClient.fetchQuery(tagPinsQueryOptions(organizationSlug, prepared.tags)).then(
        (pins) => pinSpecs(prepared.specs, pins),
        (error): Pinned => ({ ok: false, why: toErrorMessage(error, "Couldn't read each image's digest.") }),
      ),
      silent.length === 0 ? [] : queryClient.fetchQuery(lastKnownQuery(fleet, silent)),
    ]);
    return checkedOf(asked, pinned, known);
  };

  const deploy = useMutation({
    mutationKey,
    /** `seen` is what Details showed beside `asked`. Without it, Details opens for anything worth a look. */
    mutationFn: async ({ asked, seen }: { asked: Review; seen?: Checked }) => {
      const checked = seen ?? await check(asked);
      const { prepared } = asked;
      if (prepared.kind !== "ready" || !checked.pinned.ok || (seen === undefined && needsLook(asked, checked))) return "look";
      const { specs } = checked.pinned;
      const cluster = fleet?.cluster;
      if (cluster === null || cluster === undefined) throw new Error("The server this browser entered by holds no Sealing Key, which a version signs for.");
      const versions = specs.length === 0 ? [] : await signVersions({ cluster, namespace, specs }, (bundle) => approve({
        purpose: "workflow",
        card: clickStillCounts() ? "skipped" : "shown",
        answer: (sign) => sign(bundle),
      }));
      await handOffDeployServerFn({ data: {
        organizationSlug, namespace, key: crypto.randomUUID().replaceAll("-", ""), plan: JSON.stringify({ specs, versions }),
        removals: [...prepared.removals], firstCopies: firstCopiesOf(namespace, prepared.specs, asked.running), shipped: JSON.stringify(asked.staged),
      } });
      return "handed";
    },
    onSuccess: (outcome, { seen }) => {
      if (outcome === "look") {
        setLooks((count) => count + 1);
        return void openDetails();
      }
      toast.success("Deploying. It finishes even if you close this tab.");
      void queryClient.invalidateQueries({ queryKey: ["live-namespace", namespace] });
      void queryClient.invalidateQueries({ queryKey: stagingQueryOptions(organizationSlug, namespace).queryKey });
      if (seen !== undefined) void navigate(inspectorExit(params));
    },
  });
  const { mutate, reset } = deploy;
  /** One Deploy at a time, though a second click lands before the button is drawn disabled. */
  const deploying = () => queryClient.isMutating({ mutationKey }) > 0;
  const openDetails = () => navigate({ to: ENVIRONMENT_INDEX_ROUTE_TO, params, search: { details: true }, resetScroll: false });

  const gone = staging.data !== undefined && count === 0;
  useEffect(() => {
    if (!gone) return;
    reset();
    if (detailsOpen) void navigate(inspectorExit(params));
  }, [gone, reset, detailsOpen, navigate, params]);

  const problem = deploy.isError ? problemOf(deploy.error, (error) => toErrorMessage(error, "The deploy didn't start.")) : null;
  const promptClosed = problem?.passkey === "unanswered";
  return {
    detailsOpen: detailsOpen && !gone && staging.data !== undefined && live !== undefined,
    connecting: live === undefined,
    /** Counts each time Deploy asked for a look, so Details never keeps what it showed before. */
    looks,
    pending,
    saving,
    problem: promptClosed ? null : problem,
    review,
    silent: live?.unanswered.map(({ name }) => name) ?? [],
    check,
    /** Read the staged tags as a person reaches for Deploy, so the passkey prompt follows the click. */
    warm: () => {
      void import("@ployz/sdk/authority");
      const prepared = review(null)?.prepared;
      if (prepared?.kind === "ready") void queryClient.prefetchQuery(tagPinsQueryOptions(organizationSlug, prepared.tags));
    },
    start: (of: Part | null = null) => {
      if (deploying()) return;
      const asked = review(of);
      setPart(of);
      if (asked !== null) mutate({ asked });
    },
    sign: (asked: Review, seen: Checked) => {
      if (!deploying()) mutate({ asked, seen });
    },
    openDetails: () => {
      setPart(null);
      reset();
      void openDetails();
    },
  };
}

export type Deploy = ReturnType<typeof useDeploy>;
