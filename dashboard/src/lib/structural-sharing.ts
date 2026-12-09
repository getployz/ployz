import { replaceEqualDeep } from "@tanstack/react-query";
import { useLayoutEffect, useRef } from "react";

/**
 * `value`, keeping every part equal to the last render's as that same object, and the whole object when nothing
 * changed, so a memoized component below renders again only when its data does.
 */
export function useStructurallyShared<T>(value: T): T {
  const last = useRef(value);
  const shared = replaceEqualDeep(last.current, value);
  useLayoutEffect(() => { last.current = shared; });
  return shared;
}
