import type { RuleSummary } from "@ployz/sdk/authority";
import { listNames } from "#/lib/plural";
import type { Prepared } from "../deploy-plan";
import { discardedFrom, type PushReview } from "../push-rules";
import { Warning } from "./signed-lines";

const Mono = ({ children }: { children: string }) => <span className="font-mono text-xs wrap-anywhere">{children}</span>;

/** What the passkey approves of deploy on push: one line for each branch, as `ployz deploy` prints it. */
export function PushLines({ push, landing }: { push: PushReview; landing: Extract<Prepared, { kind: "ready" }> }) {
  if (!push.ok) return <p role="alert" className="text-destructive">{push.why}</p>;
  if (push.summaries.length === 0) return null;
  const { tooOld, silent } = push;
  const added = new Set(landing.turnsOn === null ? landing.added.map(({ spec }) => spec.name) : push.summaries.flatMap(({ services }) => services.map(({ name }) => name)));
  const discarded = discardedFrom(push, landing);
  return (
    <>
      {push.summaries.map((summary) => <PushLine key={JSON.stringify(summary.source)} summary={summary} added={added} discarded={discarded} />)}
      {silent.length > 0 ? <Warning>{listNames([...silent])} didn't answer. Deploy on push changes there once {silent.length === 1 ? "it's" : "they're"} back.</Warning> : null}
      {tooOld.length > 0 ? <Warning>{listNames([...tooOld])} can't deploy on push yet. Upgrade {tooOld.length === 1 ? "it" : "them"}.</Warning> : null}
    </>
  );
}

function PushLine({ summary: { source, ended, services, withdrawn = [] }, added, discarded }: {
  summary: RuleSummary;
  added: ReadonlySet<string>;
  discarded: ReadonlyArray<string>;
}) {
  if (source.kind !== "github") return null;
  const { repository, branch, renamed_from: was } = source;
  if (ended) return <p>Deploy on push ends for <Mono>{`${repository} ${branch}`}</Mono>.</p>;
  const gone = withdrawn.filter((name) => discarded.includes(name));
  return (
    <p>
      Deploy on push: <Mono>{`${repository} ${branch}`}</Mono> → {services.map(({ name }) => name).join(", ")}
      {services.some(({ name }) => added.has(name))
        ? <>. Anyone who can push to <Mono>{branch}</Mono> can ship to {services.length === 1 ? "it" : "them"}.</> : null}
      {was === undefined ? null : <>. <Mono>{repository}</Mono> was <Mono>{was}</Mono> on GitHub.</>}
      {gone.length === 0 ? null : <>. It ends for {listNames(gone)}, which {gone.length === 1 ? "was" : "were"} discarded.</>}
    </p>
  );
}
