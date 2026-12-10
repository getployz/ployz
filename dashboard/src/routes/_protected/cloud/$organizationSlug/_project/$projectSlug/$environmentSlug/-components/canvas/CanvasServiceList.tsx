import { NodeContextMenu } from "./NodeContextMenu";
import { StoreServiceCard } from "./StoreServiceNode";
import { StoreVolumeCard } from "./StoreVolumeNode";
import { StoreConfigCard } from "./StoreConfigNode";
import { ServiceTrays } from "./VolumeTray";
import type { StoreCanvas } from "./types";
import { PendingCard } from "./canvas-node-types";
import { useCanvasInspectorSelection } from "../useCanvasInspectorSelection";

export function CanvasNodeList({
  store,
  selectedNodeId: explicitSelectedNodeId,
}: {
  store: Pick<StoreCanvas, "services" | "unmountedVolumes" | "unmountedConfigs"> & Partial<Pick<StoreCanvas, "arriving">>;
  selectedNodeId?: string | null;
}) {
  const { selectedNodeId: routeSelectedNodeId } = useCanvasInspectorSelection();
  const selectedNodeId = explicitSelectedNodeId !== undefined ? explicitSelectedNodeId : routeSelectedNodeId;
  const { services, unmountedVolumes, unmountedConfigs } = store;
  return (
    <NodeContextMenu nodes={store} className="canvas-node-list absolute inset-0 overflow-y-auto px-4 pb-4 pt-16 min-[861px]:hidden">
      <div className="flex flex-col gap-3">
        {services.map((service) => (
          <div key={service.service.id}>
            <StoreServiceCard {...service} selected={service.service.id === selectedNodeId} compact className="block" />
            {service.trays.length > 0 || service.configTrays.length > 0 ? (
              <ServiceTrays trays={service.trays} configTrays={service.configTrays} selectedNodeId={selectedNodeId} />
            ) : null}
          </div>
        ))}
        {unmountedVolumes.map((volume) => (
          <StoreVolumeCard key={volume.id} volume={volume} selected={volume.id === selectedNodeId} className="block" />
        ))}
        {unmountedConfigs.map((config) => (
          <StoreConfigCard key={config.id} config={config} selected={config.id === selectedNodeId} className="block" />
        ))}
        {(store.arriving ?? []).map((arriving) => <PendingCard key={arriving.id} name={arriving.name} className="block" />)}
      </div>
    </NodeContextMenu>
  );
}
