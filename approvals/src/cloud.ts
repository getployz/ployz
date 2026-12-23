import type { KeyTrustAnswer, RequestedServiceSpec, Signed } from "@ployz/sdk";
import { Refusal } from "./refusal.ts";
import { SETTINGS } from "./settings.ts";

/** What the page hands back: signed statements Cloud carries to the Servers and can't change. */
export type Answer =
  | { readonly specs: readonly RequestedServiceSpec[]; readonly versions: readonly Signed[]; readonly removals: readonly string[] }
  | { readonly step: Signed };

const at = (id: string, path = "") => `${SETTINGS.cloud}/approval/${id}${path}`;

/** The request Cloud holds under `id`, still unread: `parseRequest` reads it. */
export async function fetchRequest(id: string): Promise<unknown> {
  const response = await fetch(at(id), { credentials: "omit" }).catch(() => null);
  if (response === null) throw new Refusal("Ployz Cloud didn't answer", ["The request couldn't be fetched."], "Check your connection, then reload this page.");
  if (!response.ok) throw new Refusal("This request is gone", ["It ran out, or someone already answered it."], "Go back to Ployz Cloud and ask again.");
  return response.json();
}

async function post(id: string, path: string, body: unknown): Promise<unknown> {
  const response = await fetch(at(id, path), {
    method: "POST", credentials: "omit", headers: { "content-type": "application/json" }, body: JSON.stringify(body),
  }).catch(() => null);
  if (!response?.ok) throw new Error("You signed it, but Ployz Cloud didn't take it. Try again.");
  return response.json();
}

/** Why Cloud or the Servers turned `answer` down, or null when they took it. */
export async function sendAnswer(id: string, answer: Answer): Promise<string | null> {
  return refusalIn(await post(id, "/answer", answer));
}

export async function sendReader(id: string, step: Signed): Promise<string | null> {
  return refusalIn(await post(id, "/read-key", step));
}

/** A key's answers come one per Server, and one Server that took it is enough: the rest take it when they next answer. */
function refusalIn(answer: unknown): string | null {
  if (Array.isArray(answer)) {
    const answers = answer as readonly KeyTrustAnswer[];
    if (answers.some((entry) => entry.answer === "set")) return null;
    const refused = answers.find((entry) => entry.answer === "refused");
    return refused?.reason ?? "No Server took it.";
  }
  if (typeof answer === "object" && answer !== null && "refused" in answer) return String(answer.refused);
  return null;
}
