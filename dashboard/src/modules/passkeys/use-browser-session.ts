import { useEffect, useState } from "react";
import { useRouter } from "@tanstack/react-router";
import { forgetExpiredSessions, forgetIfSessionOver, type HeldSession, liveSessionIn, onSessionChange, SERVER_CLOCK_AHEAD_MARGIN_MS, type SessionOwner } from "./browser-session";

function signedIn(router: ReturnType<typeof useRouter> | null): string | undefined {
  return router?.state.matches.find((match) => match.routeId === "__root__")?.loaderData?.session?.user.id;
}

export function useSessionOwner(organization: string | undefined): SessionOwner | null {
  const user = signedIn(useRouter({ warn: false }));
  return user === undefined || organization === undefined ? null : { user, organization };
}

export function useBrowserSession(owner: SessionOwner | null): HeldSession | null {
  const [session, setSession] = useState<HeldSession | null>(null);
  const user = owner?.user;
  const organization = owner?.organization;
  useEffect(() => {
    const whose = user === undefined || organization === undefined ? null : { user, organization };
    let mounted = true;
    let ending: ReturnType<typeof setTimeout> | undefined;
    const read = async () => {
      await forgetExpiredSessions();
      const live = await liveSessionIn(whose);
      if (!mounted) return;
      setSession(live);
      clearTimeout(ending);
      if (live !== null) ending = setTimeout(() => void read(), live.expiresAt - SERVER_CLOCK_AHEAD_MARGIN_MS - Date.now());
    };
    void read();
    const stop = onSessionChange(() => void read());
    return () => {
      mounted = false;
      clearTimeout(ending);
      stop();
    };
  }, [user, organization]);
  return session;
}

export function useForgetOverSession(organization: string, problem: string | undefined) {
  const user = signedIn(useRouter({ warn: false }));
  useEffect(() => {
    if (user !== undefined && problem !== undefined) void forgetIfSessionOver({ user, organization }, problem);
  }, [user, organization, problem]);
}
