import { replaceEqualDeep } from "@tanstack/react-query";
import { useLayoutEffect, useMemo, useRef } from "react";

export function keepUnchanged<N extends { id: string }>(previous: N[], next: N[]): N[] {
  const before = new Map(previous.map((node) => [node.id, node]));
  const kept = next.map((node) => {
    const old = before.get(node.id);
    return old === undefined ? node : replaceEqualDeep(old, node);
  });
  return kept.length === previous.length && kept.every((node, index) => node === previous[index]) ? previous : kept;
}

export function useUnchangedNodes<N extends { id: string }>(next: N[]): N[] {
  const last = useRef<N[] | null>(null);
  const kept = useMemo(() => (last.current === null ? next : keepUnchanged(last.current, next)), [next]);
  useLayoutEffect(() => { last.current = kept; });
  return kept;
}
