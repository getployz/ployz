import type { Patch, RequestedServiceSpec } from "@ployz/sdk";
import { useIsMutating, useMutation, useQueryClient } from "@tanstack/react-query";
import { useMatch, useNavigate, useParams } from "@tanstack/react-router";
import { useEffect, useState } from "react";
import { toast } from "sonner";
import { ENVIRONMENT_INDEX_ROUTE_TO, ENVIRONMENT_ROUTE_FROM } from "#/lib/environment-routes";
import { toErrorMessage } from "#/lib/error-message";
import { approve } from "#/modules/passkeys/passkey-approval";
import { problemOf } from "#/modules/passkeys/passkey-statement";
import { inspectorExit } from "#/routes/_protected/cloud/$organizationSlug/_project/$projectSlug/$environmentSlug/-components/CanvasInspectorHeader";
import {
  bringsBackSettings, type Checked, checkedOf, firstBuildsOf, firstCopiesOf, needsLook, type Part, type Pinned, pinSpecs, type Review, reviewOf, rollbacksToCheck,
  shippedNow, signDeploy, stillAsShown, type TurnsOn,
} from "./deploy-plan";
import { stagedCount } from "./environment-model";
import type { LiveNamespace } from "./live-cluster";
import { handOffDeployServerFn } from "./live-cluster.functions";
import { branchRulesQuery, heldRulesQuery, lastKnownQuery, liveNamespaceQuery, repositoryNamesQuery, serviceVersionsQuery } from "./live-cluster.queries";
import { useLiveCluster } from "./live-cluster-provider";
import { discardedFrom, NO_RULES, type PushReview, reviewPush } from "./push-rules";
import { firstBuildsQueryOptions, stagingQueryOptions, tagPinsQueryOptions } from "./staging.queries";
import { deployKey, stagingKey, useSigning, useStaging } from "./use-staging";

/** Whether a passkey prompt may open now: Safari allows one only soon after a click. */
const clickStillCounts = () => navigator.userActivation?.isActive !== false;

/**
 * The one Deploy of an Environment. It asks for the passkey at once, or opens Details when there is something to see
 * first, and hands what was signed to Cloud to roll out. It signs only what a settled Fleet runs.
 */
export function useDeploy(namespace: string, read: LiveNamespace | undefined) {
  const live = read?.fleet.settled === true ? read : undefined;
  const { organizationSlug, sealed } = useLiveCluster();
  const fleet = live?.fleet ?? null;
  const { staging, toDeploy: patch, sources } = useStaging(namespace);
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
  const mutationKey = deployKey(namespace);
  const pending = useSigning(namespace);
  const count = stagedCount(patch);

  const reviewOver = (of: Part, read: LiveNamespace) => reviewOf(of, read, sealed, sources, staging.data);
  const review = (of: Part | null = part) => live === undefined ? null : reviewOver(of ?? { signs: patch, staged: patch }, live);
  const readNow = () => queryClient.fetchQuery({ ...liveNamespaceQuery(fleet, namespace), staleTime: 0 });
  const overWhatJustLanded = async (asked: Review) => asked.prepared.kind === "conflicts" ? reviewOver(asked, await readNow()) : asked;

  /** What `specs`, landed beside the rest of `asked`, sign for deploy on push, by the rules the Servers hold now. */
  const checkPush = async ({ prepared }: Review, specs: ReadonlyArray<RequestedServiceSpec>): Promise<PushReview> => {
    if (prepared.kind !== "ready" || live === undefined) return NO_RULES;
    try {
      const rules = await queryClient.fetchQuery(heldRulesQuery(fleet));
      const [staging, repositories] = rules.held.length === 0 ? [{}, []] : await Promise.all([
        queryClient.fetchQuery({ ...stagingQueryOptions(organizationSlug, namespace), staleTime: 0 }).then((inbox) => inbox.patch),
        queryClient.fetchQuery(repositoryNamesQuery(organizationSlug)),
      ]);
      const reviewed = (now: LiveNamespace) => reviewPush(now, { ...prepared, namespace, specs, staging, repositories }, rules);
      const push = await reviewed(live);
      return discardedFrom(push, prepared).length === 0 ? push : await reviewed(await readNow());
    } catch (error) {
      return { ok: false, why: toErrorMessage(error, "Couldn't read which branches deploy on push.") };
    }
  };

  const settingsBack = async (signs: Patch) => {
    const names = await Promise.all(rollbacksToCheck(signs).map(async (rollback) => {
      const running = live?.installed.find((spec) => spec.service_id === rollback.id);
      if (running === undefined) return [];
      return bringsBackSettings(rollback, running, await queryClient.fetchQuery(serviceVersionsQuery(fleet, rollback.id))) ? [rollback.name] : [];
    }));
    return names.flat();
  };

  const check = async (asked: Review): Promise<Checked> => {
    const { prepared, silent, signs } = asked;
    if (prepared.kind !== "ready") return checkedOf(asked, { ok: true, specs: [], pins: [] }, [], NO_RULES);
    const [pinned, known, back] = await Promise.all([
      queryClient.fetchQuery(tagPinsQueryOptions(organizationSlug, prepared.tags)).then(
        (pins) => pinSpecs(prepared.specs, pins),
        (error): Pinned => ({ ok: false, why: toErrorMessage(error, "Couldn't read each image's digest.") }),
      ),
      silent.length === 0 ? [] : queryClient.fetchQuery(lastKnownQuery(fleet, silent)),
      settingsBack(signs),
    ]);
    return checkedOf(asked, pinned, known, await checkPush(asked, pinned.ok ? pinned.specs : []), back);
  };

  const deploy = useMutation({
    mutationKey,
    /** `seen` is what Details showed beside `asked`. Without it, Details opens for anything worth a look. */
    mutationFn: async ({ asked: clicked, seen }: { asked: Review; seen?: Checked }) => {
      const asked = seen === undefined ? await overWhatJustLanded(clicked) : clicked;
      const checked = seen ?? await check(asked);
      const { prepared } = asked;
      if (prepared.kind !== "ready" || !checked.pinned.ok || (seen === undefined && needsLook(asked, checked))) return "look";
      const { specs } = checked.pinned;
      const push = seen === undefined ? checked.push : await checkPush(asked, specs);
      const now = seen === undefined ? asked : review(asked);
      if (!push.ok || now === null || !stillAsShown(asked, checked, now, push)) return "look";
      const cluster = fleet?.cluster;
      if (cluster === null || cluster === undefined) throw new Error("The server this browser entered by holds no Sealing Key, which a version signs for.");
      const signed = await signDeploy({ cluster, namespace, specs, rules: push.asked }, (bundle) => approve({
        purpose: "workflow",
        card: clickStillCounts() ? "skipped" : "shown",
        answer: (sign) => sign(bundle),
      }));
      const { waits } = await handOffDeployServerFn({ data: {
        organizationSlug, namespace, key: crypto.randomUUID().replaceAll("-", ""), plan: JSON.stringify({ specs, ...signed }),
        removals: [...prepared.removals], firstCopies: firstCopiesOf(namespace, prepared.specs, asked.running),
        shipped: JSON.stringify(shippedNow(asked.staged, prepared.added)), builds: firstBuildsOf(prepared, push.summaries),
      } });
      return waits ? "waits" : "runs";
    },
    onSuccess: (outcome, { asked, seen }) => {
      if (outcome === "look") {
        setLooks((count) => count + 1);
        return void openDetails();
      }
      toast.success(`${outcome === "waits" ? "Deploying once the deploy before it ends" : "Deploying"}. It finishes even if you close this tab.`);
      void queryClient.invalidateQueries({ queryKey: ["live-namespace", namespace] });
      void queryClient.invalidateQueries({ queryKey: stagingQueryOptions(organizationSlug, namespace).queryKey });
      void queryClient.invalidateQueries({ queryKey: firstBuildsQueryOptions(organizationSlug, namespace, true).queryKey });
      if (asked.prepared.kind === "ready" && asked.prepared.turnsOn !== null) void queryClient.invalidateQueries({ queryKey: branchRulesQuery(fleet, namespace).queryKey });
      setPart(null);
      if (seen !== undefined) void navigate(inspectorExit(params));
    },
  });
  const { mutate, reset } = deploy;
  /** One Deploy at a time, though a second click lands before the button is drawn disabled. */
  const deploying = () => queryClient.isMutating({ mutationKey }) > 0;
  const openDetails = () => navigate({ to: ENVIRONMENT_INDEX_ROUTE_TO, params, search: { details: true }, resetScroll: false });

  const gone = staging.data !== undefined && count === 0 && part?.turnsOn === undefined;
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
      void queryClient.prefetchQuery(heldRulesQuery(fleet));
      void queryClient.prefetchQuery(repositoryNamesQuery(organizationSlug));
      for (const { id } of rollbacksToCheck(patch)) void queryClient.prefetchQuery(serviceVersionsQuery(fleet, id));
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
    turnOn: (turnsOn: TurnsOn) => {
      setPart({ signs: { namespace }, staged: { namespace }, turnsOn });
      setLooks((count) => count + 1);
      reset();
      void openDetails();
    },
    openDetails: () => {
      setPart(null);
      reset();
      void openDetails();
    },
  };
}

export type Deploy = ReturnType<typeof useDeploy>;
