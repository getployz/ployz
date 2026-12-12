import { assert, it } from "@effect/vitest";
import type { ConfigCommand, JsonValue, SealingTargetsQuery } from "@ployz/sdk";
import { createHash, generateKeyPairSync } from "node:crypto";
import { sql } from "drizzle-orm";
import { Effect, Schema } from "effect";
import { viewOf } from "#/modules/config-store/store.contract";
import { cloudStore } from "#/modules/config-store/store-sdk.server";
import { mintOrganizationTokenUnchecked } from "#/modules/identity/organization-token.server";
import { recordSealingPublicKey } from "#/modules/sealing/sealing-key.server";
import { handleConfigRequest } from "#/routes/api/config/-config.handler";
import { AuthLive } from "#/modules/identity/auth.server";
import { Database } from "#/server/database.server";
import { OPERATION_MOVED } from "#/modules/operations/gate.server";
import { sealedSecret } from "#/test/sealed-secret";
import { acmeWeb, enrollStoreServer, seedStoreGitService, seedStoreOrganization, storeTestCloudWith } from "#/test/store-cloud";
import { approveSigned } from "#/test/passkey-approval";

const ORGANIZATION = "00000000-0000-4000-8000-000000005e01";
const PROJECT = "00000000-0000-4000-8000-000000005e02";
const ENVIRONMENT = "00000000-0000-4000-8000-000000005e03";
const SERVICE = "00000000-0000-4000-8000-000000005e04";
const here = { project: null, environment: null };
const DEPLOYMENT = "00000000-0000-4000-8000-000000005e05";
const PAIRING_SECRET = "ppair_fixture_store";
const PUBLIC_KEY = `${"A".repeat(43)}=`;
const UPDATE = "curl -fsSL https://ployz.sh | sh";

/** What `/api/config/sealing` answers, and how a write is refused. */
const Answer = Schema.Union([
  Schema.Struct({ state: Schema.Literal("no_server") }),
  Schema.Struct({
    state: Schema.Literal("ready"),
    publicKey: Schema.String,
    targets: Schema.Struct({
      view: Schema.String,
      target: Schema.String,
      organization: Schema.String,
      environment: Schema.Struct({ id: Schema.String, project: Schema.String, name: Schema.String }),
      services: Schema.Array(Schema.Struct({ name: Schema.String, service: Schema.String, image: Schema.NullOr(Schema.String) })),
    }),
  }),
  Schema.Struct({ error: Schema.Struct({ code: Schema.String, message: Schema.String, details: Schema.Unknown }) }),
  Schema.Struct({ written: Schema.String, staged: Schema.Array(Schema.String) }),
  Schema.Struct({ created: Schema.Boolean }),
]);
/** Checks the fields the tests read and keeps the rest, so whole-reply assertions still see every field. */
const decodeAnswer = (text: string) => Schema.decodeUnknownSync(Answer)(JSON.parse(text), { onExcessProperty: "preserve" });

/** What the CLI sends, plus one body no operation takes. */
type Body = ConfigCommand | SealingTargetsQuery | { readonly query: "environment" };

const set = (key: string, value: JsonValue): ConfigCommand => ({
  command: "edit", environment: here, expect: null, changes: [{ op: "set", path: `web.env.${key}`, value }],
});

/** Shop with Git Service `web`, reached as a CLI token of its owner, or with `kind` an agent token. */
const shop = Effect.fn(function* (kind: "cli" | "agent" = "cli") {
  const userId = yield* seedStoreOrganization(ORGANIZATION);
  const store = yield* seedStoreGitService(ORGANIZATION, { project: PROJECT, environment: ENVIRONMENT, service: SERVICE });
  const { secret } = yield* mintOrganizationTokenUnchecked({
    organizationId: ORGANIZATION, userId, name: "t", kind, expiresAt: new Date(Date.now() + 86_400_000),
  });
  const send = Effect.fn(function* (operation: string, body: Body, approval?: string) {
    const headers = new Headers({ authorization: `Bearer ${secret}`, "content-type": "application/json" });
    if (approval !== undefined) headers.set("x-ployz-approval", approval);
    const response = yield* handleConfigRequest(new Request(`http://localhost:3000/api/config/${operation}`, {
      method: "POST", headers, body: JSON.stringify(body),
    }));
    const text = yield* Effect.promise(() => response.text());
    return { status: response.status, cache: response.headers.get("cache-control"), json: decodeAnswer(text) };
  });
  const serverReported = (publicKey = PUBLIC_KEY) => Effect.gen(function* () {
    yield* enrollStoreServer(ORGANIZATION);
    yield* recordSealingPublicKey(ORGANIZATION, createHash("sha256").update(PAIRING_SECRET).digest("hex"), publicKey);
  });
  /** The default Environment's settings, by path, as the Store shows them. */
  const settings = Effect.promise(async () => {
    const query = { query: "environment", environment: here, path: null, all: false } as const;
    const view = viewOf(await store.read(ORGANIZATION, query), query) ?? assert.fail("no environment view");
    return Object.fromEntries(view.settings.map((setting) => [setting.path, setting.value]));
  });
  const webDeployed = Effect.gen(function* () {
    yield* enrollStoreServer(ORGANIZATION);
    yield* Effect.promise(() => store.write(ORGANIZATION, {
      command: "admit", admit: "deploy", id: DEPLOYMENT, environment: here, services: [], version: null, accept_volume_loss: [],
    }, acmeWeb()));
    const { drizzle } = yield* Database;
    yield* drizzle.execute(sql`update config_deployment set status = 'applied' where id = ${DEPLOYMENT}`);
    yield* drizzle.execute(sql`insert into config_applied (environment_id, node_id, organization_id, deployment_id, node_type, node)
      select environment_id, service->>'id', organization_id, ${DEPLOYMENT}, 'service', service::text
      from config_saved, lateral jsonb_array_elements(intent::jsonb->'services') service where environment_id = ${ENVIRONMENT}`);
  });
  const webDeployedThenRemoved = Effect.gen(function* () {
    yield* webDeployed;
    yield* Effect.promise(() => store.write(ORGANIZATION, { command: "remove_service", environment: here, service: "web" }));
  });
  /** The ids of the Services the Environment's last Save holds. */
  const saved = Effect.gen(function* () {
    const { drizzle } = yield* Database;
    const rows = yield* drizzle.execute<{ id: string }>(sql`select service->>'id' as id
      from config_saved s, lateral jsonb_array_elements(s.intent::jsonb->'services') service
      where s.environment_id = ${ENVIRONMENT} and s.revision = (select max(revision) from config_saved where environment_id = ${ENVIRONMENT})`, "objects");
    return rows.map((row) => row.id);
  });
  /** Put `web` back as Head has it, so the next Save stops nothing. */
  const webKept = Effect.promise(() => store.write(ORGANIZATION, { command: "discard", environment: here, path: "web", target: "head", version: null }));
  return { send, serverReported, settings, webDeployed, webDeployedThenRemoved, webKept, saved, userId };
});

const cloud = storeTestCloudWith(AuthLive);
const edit: Body = { target: "edit", environment: here };

it.live("tells the CLI whether to seal: no server, then ready with where each secret lands", () =>
  Effect.gen(function* () {
    yield* Effect.gen(function* () {
      const { send, serverReported } = yield* shop();
      const waiting = yield* send("sealing", edit);
      assert.deepStrictEqual([waiting.status, waiting.cache, waiting.json], [200, "no-store", { state: "no_server" }]);
      yield* serverReported();
      const ready = yield* send("sealing", edit);
      assert.strictEqual(ready.status, 200);
      if (!("state" in ready.json) || ready.json.state !== "ready") assert.fail(`not ready: ${JSON.stringify(ready.json)}`);
      assert.strictEqual(ready.json.publicKey, PUBLIC_KEY);
      const { targets } = ready.json;
      assert.deepStrictEqual([targets.view, targets.target, targets.organization], ["sealing_targets", "edit", ORGANIZATION]);
      assert.deepStrictEqual([targets.environment.id, targets.environment.project, targets.environment.name], [ENVIRONMENT, "shop", "production"]);
      assert.deepStrictEqual(targets.services, [{ name: "web", service: SERVICE, image: null }]);
      const refused = yield* send("sealing", { query: "environment" });
      assert.deepStrictEqual([refused.status, refused.json], [422, { error: { code: "invalid_argument", message: "Expected a sealing target.", details: null } }]);
    }).pipe(Effect.provide(yield* cloud));
  }), 60_000);

it.live("a value the CLI sealed is saved and its plain text is refused unread, with the update to run", () =>
  Effect.gen(function* () {
    yield* Effect.gen(function* () {
      const { send, serverReported, settings } = yield* shop();
      yield* serverReported();
      const saved = yield* send("write", set("TOKEN", sealedSecret({ environment: ENVIRONMENT, service: SERVICE }, "TOKEN")));
      assert.deepStrictEqual([saved.status, "staged" in saved.json && saved.json.staged], [200, ["web.env.TOKEN"]]);
      const refused = yield* send("write", set("OTHER", { secret: "plain-s3cr3t" }));
      assert.deepStrictEqual([refused.status, refused.json], [501, {
        error: { code: "unsupported", message: "OTHER: update ployz to set a Sealed value.", details: { variable: "OTHER", next: UPDATE, follow_up: { kind: "update_client", beta: false } } },
      }]);
      const after = yield* settings;
      assert.deepStrictEqual(after["web.env.TOKEN"], { secret: true });
      assert.notProperty(after, "web.env.OTHER");
      assert.notInclude(JSON.stringify(after), "plain-s3cr3t");
    }).pipe(Effect.provide(yield* cloud));
  }), 60_000);

it.live("a generated secret waits for a Server, then is sealed to the Cluster's key", () =>
  Effect.gen(function* () {
    yield* Effect.gen(function* () {
      const { send, serverReported, settings } = yield* shop();
      const generate = set("PASSWORD", { secret: { generate: true } });
      const waiting = yield* send("write", generate);
      assert.deepStrictEqual([waiting.status, "staged" in waiting.json && waiting.json.staged], [200, ["web.env.PASSWORD"]]);
      assert.deepStrictEqual((yield* settings)["web.env.PASSWORD"], { secret: true });

      const jwk = generateKeyPairSync("x25519").publicKey.export({ format: "jwk" });
      yield* serverReported(Buffer.from(jwk.x ?? "", "base64url").toString("base64"));
      const remade = yield* send("write", generate);
      assert.deepStrictEqual([remade.status, remade.json], [422, {
        error: { code: "invalid_argument", message: "web.PASSWORD has no value yet. Deploy from the dashboard to make it.", details: { variable: "web.PASSWORD" } },
      }]);
      const saved = yield* send("write", set("TOKEN", { secret: { generate: true } }));
      assert.deepStrictEqual([saved.status, "staged" in saved.json && saved.json.staged], [200, ["web.env.TOKEN"]]);
      assert.deepStrictEqual((yield* settings)["web.env.TOKEN"], { secret: true });
    }).pipe(Effect.provide(yield* cloud));
  }), 60_000);

const save: ConfigCommand = { command: "publish", environment: here, version: null, accept_volume_loss: [] };

const proposalOf = (answer: { readonly json: unknown }) =>
  Schema.decodeUnknownSync(Schema.Struct({ error: Schema.Struct({ details: Schema.Struct({ proposal_id: Schema.String }) }) }))(answer.json).error.details.proposal_id;

// Catches an agent token running a Save that stops web by sending a digest, and a person's `ployz` being asked
// Cloud's yes again, which an older ployz still answers with a digest.
it.live("an agent's Save that stops a Service waits in a proposal whatever it carries, and a person's runs at once", () =>
  Effect.gen(function* () {
    yield* Effect.gen(function* () {
      const { send, webDeployedThenRemoved, saved, userId } = yield* shop("agent");
      yield* webDeployedThenRemoved;
      const asked = yield* send("write", save);
      assert.deepStrictEqual([asked.status, "error" in asked.json && asked.json.error.code], [409, "conflict"]);
      const carried = yield* send("write", save, "1:2:0.1:feedface");
      assert.deepStrictEqual([carried.status, proposalOf(carried)], [409, proposalOf(asked)]);
      assert.deepStrictEqual(yield* saved, [SERVICE], "nothing the agent sent was saved");

      const { secret } = yield* mintOrganizationTokenUnchecked({
        organizationId: ORGANIZATION, userId, name: "person", kind: "cli", expiresAt: new Date(Date.now() + 86_400_000),
      });
      const headers = new Headers({ authorization: `Bearer ${secret}`, "content-type": "application/json", "x-ployz-approval": "1:2:0.1:feedface" });
      const response = yield* handleConfigRequest(new Request("http://localhost:3000/api/config/write", { method: "POST", headers, body: JSON.stringify(save) }));
      assert.strictEqual(response.status, 200, yield* Effect.promise(() => response.text()));
      assert.deepStrictEqual(yield* saved, [], "the person's save stops web");
    }).pipe(Effect.provide(yield* cloud));
  }), 60_000);

// Catches an agent's Save that stops web running unseen, or running a plan that moved after the person saw it.
it.live("an agent's Save that stops a Service runs as the agent's member once approved, and only the plan the card showed", () =>
  Effect.gen(function* () {
    yield* Effect.gen(function* () {
      const { send, webDeployedThenRemoved, webKept, saved, userId } = yield* shop("agent");
      const person = { userId, organization: { id: ORGANIZATION, slug: "shop" } };
      yield* webDeployedThenRemoved;
      const moved = proposalOf(yield* send("write", save));
      assert.strictEqual(proposalOf(yield* send("write", save)), moved, "asking again finds the proposal still waiting");
      // Kept and removed again: the same loss, at a version the card never showed.
      yield* webKept;
      assert.strictEqual((yield* send("write", { command: "remove_service", environment: here, service: "web" })).status, 200);
      const halted = yield* approveSigned(person, moved);
      assert.deepStrictEqual(halted, { ok: false, message: `It didn't run: ${OPERATION_MOVED}` });
      assert.deepStrictEqual(yield* saved, [SERVICE], "a plan that moved since it was shown saves nothing");

      const shown = proposalOf(yield* send("write", save));
      assert.notStrictEqual(shown, moved);
      const approved = yield* approveSigned(person, shown);
      assert.deepInclude(approved.ok ? approved.proposal.progress[0] : assert.fail(JSON.stringify(approved)), { state: "done" });
      assert.deepStrictEqual(yield* saved, [], "the approved Save stops web");
    }).pipe(Effect.provide(yield* cloud));
  }), 60_000);

it.live("an agent's removal of a deployed Project waits in a proposal, and its approval removes the Project", () =>
  Effect.gen(function* () {
    yield* Effect.gen(function* () {
      const { send, webDeployed, userId } = yield* shop("agent");
      yield* webDeployed;
      const { drizzle } = yield* Database;
      yield* drizzle.execute(sql`update config_deployment set started = extract(epoch from now())::bigint where id = ${DEPLOYMENT}`);
      const removal = { command: "remove", project: "shop", environment: null, version: null, accept_volume_loss: {}, every_copy: {} } satisfies ConfigCommand;
      const unconfirmed = yield* send("write", removal);
      const version = Schema.decodeUnknownSync(Schema.Struct({ error: Schema.Struct({ code: Schema.Literal("confirmation_required"), details: Schema.Struct({ version: Schema.String }) }) }))(unconfirmed.json).error.details.version;
      const asked = yield* send("write", { ...removal, version });
      assert.strictEqual(asked.status, 409);
      assert.match("error" in asked.json ? asked.json.error.message : "", /^Waiting for approval at .+\. Nothing ran yet\.$/);
      const [row] = yield* drizzle.execute<{ environment_id: string | null; title: string }>(sql`select environment_id, steps->0->>'title' as title from operation_proposals where id = ${proposalOf(asked)}`, "objects");
      assert.deepStrictEqual(row, { environment_id: null, title: "Remove shop" });

      const approved = yield* approveSigned({ userId, organization: { id: ORGANIZATION, slug: "shop" } }, proposalOf(asked));
      assert.isTrue(approved.ok, JSON.stringify(approved));
      const [marked] = yield* drizzle.execute<{ state: string }>(sql`select state from config_removal_mark where project_id = ${PROJECT}`, "objects");
      assert.isDefined(marked, "the approved removal marks the Project");
    }).pipe(Effect.provide(yield* cloud));
  }), 60_000);

it.live("an agent can't delete a Project in Trash for good", () =>
  Effect.gen(function* () {
    yield* Effect.gen(function* () {
      const { send } = yield* shop("agent");
      const store = yield* cloudStore;
      yield* Effect.promise(() => store.write(ORGANIZATION, { command: "remove", project: "shop", environment: null, version: null }, { ...acmeWeb(), trash: 3600 }));
      const trash = { query: "trash" } as const;
      const inTrash = Effect.promise(async () => viewOf(await store.read(ORGANIZATION, trash), trash)?.entries.map((entry) => entry.project));
      assert.deepStrictEqual(yield* inTrash, ["shop"]);
      const refused = yield* send("write", { command: "delete_now", project: "shop", environment: null });
      assert.deepStrictEqual([refused.status, "error" in refused.json && refused.json.error.code], [403, "forbidden"]);
      assert.deepStrictEqual(yield* inTrash, ["shop"]);
    }).pipe(Effect.provide(yield* cloud));
  }), 60_000);
