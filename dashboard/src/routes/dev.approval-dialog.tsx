import { createFileRoute, notFound } from "@tanstack/react-router";
import { Schema } from "effect";
import { NEW_SERVICE, NEW_SOURCE, PICKED, SEALED_ELSEWHERE, THREE_SERVICES, UPDATE } from "#/modules/deploy-approval/approval-dialog.verify-fixture";
import { DeployDialog } from "#/modules/deploy-approval/deploy-sheet";

const DRAFTS = { new: NEW_SERVICE, source: NEW_SOURCE, update: UPDATE, sealed: SEALED_ELSEWHERE, many: THREE_SERVICES, pick: null };
const Case = Schema.Literals(["new", "source", "update", "sealed", "many", "pick"]);

export const Route = createFileRoute("/dev/approval-dialog")({
  beforeLoad: () => {
    if (!import.meta.env.DEV) throw notFound();
  },
  validateSearch: Schema.toStandardSchemaV1(Schema.Struct({ case: Schema.optional(Case) })),
  head: () => ({ meta: [{ title: "Approval dialog" }] }),
  component: ApprovalDialogGallery,
});

function ApprovalDialogGallery() {
  const draft = DRAFTS[Route.useSearch().case ?? "new"];
  return (
    <DeployDialog
      ask={{
        draft,
        namespace: "little-finch-production",
        services: draft?.summaries.map((summary) => summary.service) ?? [],
        names: new Map([["bbfa50ed-4439-4583-816a-a4131eb8e1f0", "postgres"]]),
        picks: draft === null ? PICKED : [],
      }}
      problem={null}
      busy={false}
      stuck={false}
      action="Deploy"
      onApprove={() => undefined}
      onCancel={() => undefined}
    />
  );
}
