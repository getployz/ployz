import { replaceEqualDeep } from "@tanstack/react-query";
import { useLayoutEffect, useMemo, useRef } from "react";

/**
 * `next` with every node equal to the one before it kept as that same object, and the same list when none changed.
 * React Flow draws a node again only when its object changes, so a rebuild for one dragged card redraws that card.
 */
export function keepUnchanged<N extends { id: string }>(previous: N[], next: N[]): N[] {
  const before = new Map(previous.map((node) => [node.id, node]));
  const kept = next.map((node) => {
    const old = before.get(node.id);
    return old === undefined ? node : replaceEqualDeep(old, node);
  });
  return kept.length === previous.length && kept.every((node, index) => node === previous[index]) ? previous : kept;
}

export function useUnchangedNodes<N extends { id: string }>(next: N[]): N[] {
  const last = useRef<N[]>([]);
  const kept = useMemo(() => keepUnchanged(last.current, next), [next]);
  useLayoutEffect(() => { last.current = kept; });
  return kept;
}
