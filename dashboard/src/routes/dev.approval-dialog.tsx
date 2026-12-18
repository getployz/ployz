import { createFileRoute, notFound } from "@tanstack/react-router";
import { Schema } from "effect";
import { NEW_SERVICE, NEW_SOURCE, PICKED, SEALED_ELSEWHERE, SENTRY, THREE_SERVICES, UPDATE } from "#/modules/deploy-approval/approval-dialog.verify-fixture";
import { RiskyLines } from "#/modules/deploy-approval/change-rows";
import { ChangeList } from "#/modules/deploy-approval/change-summary";

const DRAFTS = { new: NEW_SERVICE, source: NEW_SOURCE, update: UPDATE, sealed: SEALED_ELSEWHERE, many: THREE_SERVICES, pick: null, away: UPDATE, sentry: SENTRY };
const Case = Schema.Literals(["new", "source", "update", "sealed", "many", "pick", "away", "sentry"]);

export const Route = createFileRoute("/dev/approval-dialog")({
  beforeLoad: () => {
    if (!import.meta.env.DEV) throw notFound();
  },
  validateSearch: Schema.toStandardSchemaV1(Schema.Struct({ case: Schema.optional(Case) })),
  head: () => ({ meta: [{ title: "Approval dialog" }] }),
  component: ApprovalDialogGallery,
});

function ApprovalDialogGallery() {
  const shown = Route.useSearch().case ?? "new";
  const draft = DRAFTS[shown];
  const names = new Map([["bbfa50ed-4439-4583-816a-a4131eb8e1f0", "postgres"]]);
  const picks = draft === null ? PICKED : [];
  return (
    <div className="mx-auto flex max-w-md flex-col gap-6 p-6">
      <div className="rounded-xl border px-4 pt-3 pb-4">
        <RiskyLines draft={draft} names={names} picks={picks} extra={[]} />
      </div>
      <ChangeList draft={draft} names={names} picks={picks} />
    </div>
  );
}
