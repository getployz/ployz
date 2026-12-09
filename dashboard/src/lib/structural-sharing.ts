import { replaceEqualDeep } from "@tanstack/react-query";
import { useLayoutEffect, useRef } from "react";

export function useStructurallyShared<T>(value: T): T {
  const last = useRef(value);
  const shared = replaceEqualDeep(last.current, value);
  useLayoutEffect(() => { last.current = shared; });
  return shared;
}
