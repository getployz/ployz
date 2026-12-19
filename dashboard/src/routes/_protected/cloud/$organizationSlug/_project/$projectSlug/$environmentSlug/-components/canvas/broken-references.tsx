import { AlertTriangleIcon } from "lucide-react";
import { Item, ItemActions, ItemContent, ItemGroup, ItemTitle } from "#/components/ui/item";
import { brokenAt, brokenWhy } from "#/modules/config-store/store-broken";
import { type BrokenReference } from "#/modules/config-store/store-view-types";

/** Details' list after the changes: each reference the changes leave broken, and why. */
export function BrokenReferences({ broken }: { broken: readonly BrokenReference[] }) {
  return (
    <ItemGroup role="group" aria-label="Broken references">
      {broken.map((reference) => (
        <Item key={`${brokenAt(reference)}:${reference.reads}`} variant="outline" size="sm">
          <ItemContent className="min-w-0">
            <ItemTitle>{brokenAt(reference)}</ItemTitle>
          </ItemContent>
          <ItemActions className="flex items-center gap-1 text-xs text-destructive">
            <AlertTriangleIcon className="size-3" />Broken reference: {brokenWhy(reference)}
          </ItemActions>
        </Item>
      ))}
    </ItemGroup>
  );
}
