import type { KeyMember } from "@ployz/sdk";
import { expect, test, vi } from "vitest";
import { openServers, ReaderRefused } from "./servers.ts";

const MEMBERS = ["a", "b"].map((letter) => ({ id: letter.repeat(32), public_key: letter }) as unknown as KeyMember);
const listed = MEMBERS.map((member, at) => ({ machine: { ...member, name: `machine-${at + 1}`, runtime: { management_identity: member.id } } }));
/** Why the second Server turns the page away. */
let refusal: Error;

vi.mock("./settings.ts", () => ({ SETTINGS: { relay: "https://relay.example" } }));
vi.mock("@ployz/sdk/authority", () => ({
  managementCapability: (identity: string) => identity,
  sealClusterProof: (_cluster: string, _secret: Uint8Array, nonce: Uint8Array) => Buffer.from(nonce).toString("base64"),
}));
vi.mock("@ployz/sdk/browser", () => ({
  connect: async ({ capability }: { capability: string }) => ({
    call: async (command: string, { proof }: { proof?: string }) => {
      if (capability === MEMBERS[1]?.id) throw refusal;
      return command === "prove_cluster" ? { nonce: proof } : { machines: listed };
    },
    close: async () => {},
  }),
}));

const home = { cluster: "", servers: [{ identity: MEMBERS[0]!.id, name: "what Cloud calls it" }], members: [] };
const open = () => openServers(home as never, new Uint8Array(32));

test("a Server that turns down the reading key is named, never counted as one that didn't answer", async () => {
  refusal = Object.assign(new Error("no"), { code: "unauthenticated" });
  const refused = await open().then(() => null, (error: unknown) => error);
  expect(refused).toBeInstanceOf(ReaderRefused);
  expect(refused).toMatchObject({ names: ["machine-2"], members: MEMBERS });
});

test("a Server that can't be reached stays listed without a connection", async () => {
  refusal = new Error("offline");
  expect((await open()).map(({ name, machine }) => [name, machine !== null])).toEqual([["machine-1", true], ["machine-2", false]]);
});
