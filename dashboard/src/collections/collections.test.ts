// @vitest-environment jsdom
import { focusManager, QueryClient } from "@tanstack/react-query";
import { afterEach, describe, expect, it, vi } from "vitest";
import { getCanvasPositionsCollection } from "#/collections/collections";

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  focusManager.setFocused(undefined);
});

describe("API node collections", () => {
  it("isolates node collections by authenticated scope", () => {
    const scope = { queryClient: new QueryClient(), sessionId: "session", userId: "user" };
    const collection = getCanvasPositionsCollection("acme", scope);
    expect(getCanvasPositionsCollection("acme", scope)).toBe(collection);
    expect(getCanvasPositionsCollection("other-org", scope)).not.toBe(collection);
    expect(getCanvasPositionsCollection("acme", { ...scope, sessionId: "other-session" })).not.toBe(collection);
    expect(getCanvasPositionsCollection("acme", { ...scope, userId: "other-user" })).not.toBe(collection);
    expect(getCanvasPositionsCollection("acme", { ...scope, queryClient: new QueryClient() })).not.toBe(collection);
  });
});
