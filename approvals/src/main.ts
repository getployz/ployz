/**
 * The approval page. It takes a request from Cloud as a wish, reads the Servers itself, shows what the wish would
 * change, and signs a statement it built from what it read. Cloud's own words are never signed.
 *
 * ```text
 *   Cloud ── a request ─▶ page ◀── what runs now ── Servers that prove the pinned Cluster key
 *                           │
 *                 the page's own statement ─▶ passkey ─▶ Cloud carries it ─▶ Servers check it
 * ```
 */
import "./style.css";
import { browserKey, deviceCheckCode, passkeyCheckCode, passkeyDeviceStep, passkeyPasskeyStep, passkeyReaderStep, patchVersions } from "@ployz/sdk/authority";
import { toBase64 } from "./bytes.ts";
import { fetchRequest, sendAnswer, sendReader } from "./cloud.ts";
import { placeName, readDeploy } from "./deploy.ts";
import { cluster as knownCluster, dropReader, keepReader, reader, type Cluster } from "./kept.ts";
import { sign } from "./passkey.ts";
import { Refusal } from "./refusal.ts";
import { parseRequest, type ApprovalRequest, type DeployRequest, type TrustRequest } from "./request.ts";
import { closeServers, openServers, ReaderRefused, readLive, type Server } from "./servers.ts";
import { SETTINGS } from "./settings.ts";
import { setup } from "./setup.ts";
import { plain } from "./text.ts";
import { deploy, el, passkeyButton, refused, show, waiting } from "./view.ts";

const MINUTE_MS = 60_000;
const DAY_MS = 24 * 60 * MINUTE_MS;
/** How long the Servers take an answer for. */
const WINDOW_MS = 10 * MINUTE_MS;
const READER_MS = 29 * DAY_MS;
/** How long what the person read stays true enough to sign. */
const FRESH_MS = 5 * MINUTE_MS;

function terms() {
  const issued_at = Date.now();
  return { operation: crypto.randomUUID().replaceAll("-", ""), issued_at, expires_at: issued_at + WINDOW_MS };
}

function closing(...text: readonly string[]) {
  return el("p", { class: "muted small" }, ...text);
}

const done = (cluster: Cluster, title: string, next: string, refusal: string | null) => show(cluster.name,
  el("h1", {}, refusal === null ? title : "Signed, but refused"),
  refusal !== null && el("section", { class: "check stop" }, el("p", {}, `Ployz Cloud says: ${plain(refusal)}`)),
  el("p", {}, next));

/** Asks to read the Servers. `refused` holds the ones that don't let this page, once another Server listed them all. */
function unlockScreen(id: string, request: ApprovalRequest, cluster: Cluster, refused: ReaderRefused | null = null) {
  const closed = new Intl.ListFormat("en").format(refused?.names ?? []);
  show(cluster.name,
    el("h1", {}, `Let this page read ${cluster.name}`),
    closed !== "" && el("p", { class: "note" }, `${closed} ${refused?.names.length === 1 ? "doesn't" : "don't"} let this page read yet.`),
    el("p", {}, "It compares each request with what your Servers run now. It can't change anything, and it lasts 29 days in this browser."),
    passkeyButton("Use your passkey", async () => {
      const secret = crypto.getRandomValues(new Uint8Array(32));
      const until = Date.now() + READER_MS;
      const draft = passkeyReaderStep({ cluster: cluster.key, key: browserKey(secret), key_expires_at: until, members: refused?.members ?? request.members, ...terms() });
      const refusal = await sendReader(id, { body: draft.step, signatures: [], proposal: await sign(draft.bundle) });
      if (refusal !== null) throw new Error(`Ployz Cloud says your Servers refused: ${plain(refusal)}`);
      keepReader(cluster.key, { secret: toBase64(secret), until });
      await open(id, request, cluster);
    }));
}

async function deployScreen(id: string, request: DeployRequest, cluster: Cluster, servers: readonly Server[]) {
  const live = await readLive(servers);
  const readAt = Date.now();
  const read = readDeploy(request, live);
  show(cluster.name, ...deploy(read, live),
    passkeyButton("Approve this deploy", async () => {
      if (Date.now() - readAt > FRESH_MS) return open(id, request, cluster);
      const draft = patchVersions({ cluster: cluster.key, namespace: read.namespace, specs: read.specs, ...terms() });
      const proposal = await sign(draft.bundle);
      const versions = draft.steps.map(({ body }) => ({ body, signatures: [], proposal }));
      waiting(cluster.name, "Approved", "Handing it to Ployz Cloud…");
      const refusal = await sendAnswer(id, { specs: read.specs, versions, removals: read.removals });
      done(cluster, "Approved", "Follow the deploy in Ployz Cloud.", refusal);
    }),
    closing("Not what you expected? Close this page and nothing happens."));
}

const bare = (code: string) => code.toLowerCase().replace(/[^a-z0-9]/gu, "");

function trustScreen(id: string, { key, label }: TrustRequest, cluster: Cluster, servers: readonly Server[]) {
  const person = "person" in key;
  const code = bare(person ? passkeyCheckCode(key.person.public_key) : deviceCheckCode(key.computer));
  const members = servers.map((server) => server.member);
  const names = new Intl.ListFormat("en").format(servers.map((server) => server.name));
  const typed = el("input", { id: "code", autocomplete: "off", autocapitalize: "none", spellcheck: "false" });
  const wrong = el("p", { class: "note", role: "alert" });
  typed.addEventListener("input", () => {
    const entered = bare(typed.value);
    wrong.textContent = entered.length >= code.length && entered !== code ? "That isn't its code. Don't approve this." : "";
  });
  document.body.classList.add("trust");
  show(cluster.name,
    el("p", { class: "banner" }, "This is not a deploy"),
    el("h1", {}, person ? "Give another person control of your Servers?" : "Give a computer full control of your Servers?"),
    el("ul", { class: "plain" },
      el("li", {}, person ? `They can approve anything you can on ${names}.` : `It can open every secret, read every database and run any command on ${names}.`),
      el("li", {}, "It lasts until you remove it.")),
    person && el("p", {}, "Their passkey says it's for ", el("b", {}, `“${plain(key.person.account)}”`), ". This page can't check that name."),
    label !== null && el("p", {}, "Ployz Cloud calls it ", el("b", {}, `“${plain(label)}”`), ". This page can't check that name."),
    el("label", { for: "code" }, person ? `Ask them to open ${SETTINGS.domain}/#/setup and read out their passkey's code. Type it here` : "Type the code that computer shows"),
    typed, wrong,
    closing("No code to type? Then someone else asked for this. Close this page."),
    passkeyButton(person ? "Give this person control" : "Give full control", async () => {
      const asked = { cluster: cluster.key, members, ...terms() };
      const draft = person ? passkeyPasskeyStep({ ...asked, passkey: key.person }) : passkeyDeviceStep({ ...asked, key: key.computer });
      const refusal = await sendAnswer(id, { step: { body: draft.step, signatures: [], proposal: await sign(draft.bundle) } });
      document.body.classList.remove("trust");
      done(cluster, "Approved", person ? "Ployz Cloud says your Servers trust them now." : "Ployz Cloud says your Servers trust that computer now.", refusal);
    }, () => bare(typed.value) === code));
}

async function open(id: string, request: ApprovalRequest, cluster: Cluster): Promise<void> {
  const secret = reader(cluster.key);
  if (secret === null) return unlockScreen(id, request, cluster);
  waiting(cluster.name, request.kind === "deploy" ? `Deploy to ${placeName(request.patch.namespace)}` : "A key asks for control", "Reading your Servers…");
  let servers: Server[] = [];
  try {
    servers = await openServers(request, secret);
    if (request.kind === "deploy") await deployScreen(id, request, cluster, servers);
    else trustScreen(id, request, cluster, servers);
  } catch (error) {
    if (error instanceof Refusal) return refused(cluster.name, error);
    if (!(error instanceof ReaderRefused)) throw error;
    dropReader(cluster.key);
    unlockScreen(id, request, cluster, error);
  } finally {
    await closeServers(servers);
  }
}

async function start() {
  if (window.top !== window.self) throw new Refusal("This page doesn't work inside another page", ["Another page is showing it."], "Open it in its own tab.");
  if (location.hostname !== SETTINGS.domain) {
    throw new Refusal("This copy is on the wrong domain", [`It was built for ${SETTINGS.domain}.`], `Go to ${SETTINGS.domain} instead.`);
  }
  if (location.hash === "#/setup") return setup();
  const id = /^#\/r\/([0-9a-f]{32})$/u.exec(location.hash)?.[1];
  if (id === undefined) {
    throw new Refusal("Nothing to approve", ["This address names no request."], "Open this page from Ployz Cloud, or add a Cluster to this browser.", true);
  }
  waiting(null, "Ployz approvals", "Reading the request…");
  const request = parseRequest(await fetchRequest(id), SETTINGS.domain);
  const cluster = knownCluster(request.cluster);
  if (cluster === null) {
    throw new Refusal("This browser doesn't know this Cluster",
      ["Ployz Cloud asked about a Cluster you haven't added here."], "If you expected this, add the Cluster from one of its own Servers first.", true);
  }
  await open(id, request, cluster);
}

addEventListener("hashchange", () => location.reload());
start().catch((error: unknown) => refused(null, error instanceof Refusal ? error
  : new Refusal("Something went wrong", [plain(error instanceof Error ? error.message : String(error))], "Reload this page.")));
