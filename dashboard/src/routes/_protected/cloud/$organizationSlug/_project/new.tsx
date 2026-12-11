import {
  Background,
  BackgroundVariant,
  ReactFlow,
  ReactFlowProvider,
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import { createFileRoute } from "@tanstack/react-router";
import { Schema } from "effect";
import { intentOf, IntentSearch } from "#/modules/onboarding/intent";
import { ServiceCreateCommand } from "./-components/service-create/service-create-command";

export const Route = createFileRoute(
  "/_protected/cloud/$organizationSlug/_project/new",
)({
  staticData: { section: "projects" },
  validateSearch: Schema.toStandardSchemaV1(IntentSearch),
  component: RouteComponent,
});

function RouteComponent() {
  const { organizationSlug } = Route.useParams();
  const intent = intentOf(Route.useSearch());

  return (
    <div className="relative flex h-full items-center justify-center overflow-hidden p-4">
      <div className="pointer-events-none absolute inset-0" aria-hidden="true">
        <ReactFlowProvider>
          <ReactFlow
            nodes={[]}
            edges={[]}
            nodesDraggable={false}
            nodesConnectable={false}
            panOnDrag={false}
            zoomOnScroll={false}
            proOptions={{ hideAttribution: true }}
          >
            <Background variant={BackgroundVariant.Dots} gap={16} size={1} />
          </ReactFlow>
        </ReactFlowProvider>
      </div>
      <div className="relative flex w-full max-w-md flex-col gap-4">
        <h1 className="text-2xl font-semibold">New project</h1>
        <ServiceCreateCommand organizationSlug={organizationSlug} intent={intent} />
      </div>
    </div>
  );
}
