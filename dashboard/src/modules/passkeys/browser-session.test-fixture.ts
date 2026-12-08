import type { HeldSession, SessionStore } from "./browser-session";

export function memorySessions(cloudNow: () => Promise<number> = async () => Date.now()): SessionStore & { readonly held: Map<string, HeldSession> } {
  const held = new Map<string, HeldSession>();
  return {
    held,
    cloudNow,
    get: async (id) => held.get(id),
    all: async () => [...held.values()],
    put: async (session) => void held.set(session.id, session),
    delete: async (id) => void held.delete(id),
    clear: async () => held.clear(),
  };
}
