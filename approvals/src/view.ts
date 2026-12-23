import type { Deploy, ServiceChange } from "./deploy.ts";
import type { Refusal } from "./refusal.ts";
import type { Detail, Row, Text } from "./rows.ts";

type Child = Node | string | false | null;
type Props = Readonly<Record<string, string | true>>;

/** An element with text children. Nothing on this page parses a string as HTML. */
export function el<Tag extends keyof HTMLElementTagNameMap>(tag: Tag, props: Props = {}, ...children: readonly Child[]): HTMLElementTagNameMap[Tag] {
  const node = document.createElement(tag);
  for (const [name, value] of Object.entries(props)) node.setAttribute(name, value === true ? "" : value);
  node.append(...children.filter((child) => child !== null && child !== false));
  return node;
}

export function show(cluster: string | null, ...children: readonly Child[]) {
  const header = el("header", {}, el("span", {}, "Ployz approvals"), cluster !== null && el("span", { class: "muted" }, cluster));
  document.getElementById("app")?.replaceChildren(header, el("main", {}, ...children.filter((child) => child !== null && child !== false)));
}

export const waiting = (cluster: string | null, title: string, what: string) => show(cluster, el("h1", {}, title), el("p", { class: "muted", role: "status" }, what));

export function refused(cluster: string | null, { title, reasons, next, setup }: Refusal) {
  show(cluster,
    el("h1", {}, title),
    el("section", { class: "check stop" }, ...reasons.map((reason) => el("p", {}, reason)), el("p", {}, "Nothing was signed.")),
    el("p", {}, next),
    setup && el("a", { href: "#/setup" }, "Add a Cluster"));
}

/** How much of what two values share stands beside the part that differs. */
const BESIDE = 60;

/** `from` and `to`, each long stretch they share counted instead of written, so the part that changes is what shows. */
function apart(from: string, to: string): Child[][] {
  const [was, now] = [[...from], [...to]];
  const most = Math.min(was.length, now.length);
  let head = 0;
  while (head < most && was[head] === now[head]) head += 1;
  let tail = 0;
  while (tail < most - head && was.at(-1 - tail) === now.at(-1 - tail)) tail += 1;
  const same = (count: number) => count > 0 && el("i", { class: "same" }, `${count} characters stay the same`);
  const [before, after] = [head, tail].map((shared) => shared > BESIDE * 2 ? shared - BESIDE : 0) as [number, number];
  return [was, now].map((text) => [same(before), text.slice(before, text.length - after).join(""), same(after)]);
}

/** `text` as a value in its own letters, or this page's words in the page's. */
const written = (tag: "del" | "span", text: Text, parts: readonly Child[]) =>
  typeof text === "string" ? el(tag, { class: "value" }, ...parts) : el(tag, { class: "said" }, text.said);

function detailLine({ label, key, from, to }: Detail): HTMLElement {
  const [was, now] = typeof from === "string" && typeof to === "string" ? apart(from, to) : [from, to].map((text) => typeof text === "string" ? [text] : []);
  return el("div", { class: "change" },
    label !== undefined && el("span", { class: "muted" }, `${label} `),
    key !== undefined && el("span", { class: "value muted" }, `${key} `),
    from !== undefined && written("del", from, was ?? []), from !== undefined && " → ", written("span", to, now ?? []));
}

function row({ what, name, details, note, weight }: Row, service: string | null): HTMLElement {
  return el("li", {},
    el("div", { class: "what" }, service !== null && el("span", { class: "muted" }, `${service} · `), name ? el("code", {}, what) : what),
    ...details.map(detailLine),
    note !== null && el("p", { class: weight === "check" ? "note" : "muted small" }, note));
}

const ORDER = ["program", "setting"] as const;

/** One Service's changes that need no check. `alone` leaves out its name, which the line at the top already said. */
function service({ name, rows }: ServiceChange, alone: boolean): HTMLElement {
  const inOrder = ORDER.flatMap((weight) => rows.filter((entry) => entry.weight === weight));
  return el("section", {},
    !alone && el("h2", {}, name),
    inOrder.length > 0 && el("ul", {}, ...inOrder.map((entry) => row(entry, null))),
    rows.some((entry) => entry.weight === "unsigned") && el("div", { class: "unsigned" },
      el("p", { class: "muted small" }, "Your passkey doesn't cover these. Ployz Cloud can change them without you."),
      el("ul", {}, ...rows.filter((entry) => entry.weight === "unsigned").map((entry) => row(entry, null)))));
}

function exactly({ exact, files }: Deploy): HTMLElement {
  return el("details", {},
    el("summary", {}, "Everything you sign"),
    el("pre", {}, exact.join("\n")),
    ...files.flatMap((file) => [el("h3", {}, `${file.service} · ${file.name}`), el("pre", {}, file.lines.join("\n"))]));
}

/** A deploy as a person reads it: how much changes, then what to check, then the rest by Service. */
export function deploy(read: Deploy, servers: { readonly answered: readonly string[]; readonly silent: readonly string[] }): Child[] {
  const checks = read.services.flatMap((entry) => entry.rows.filter((line) => line.weight === "check").map((line) => ({ line, service: entry.name })));
  const names = new Intl.ListFormat("en");
  return [
    el("h1", {}, `Deploy to ${read.place}`),
    el("p", { class: "lead" }, ...read.services.flatMap((entry, at) => [at > 0 && el("br"), el("b", {}, entry.name), ` · ${entry.summary}`])),
    (checks.length > 0 || read.removals.length > 0) && el("section", { class: "check", "aria-labelledby": "check" },
      el("h2", { id: "check" }, "Check these first"),
      el("ul", {},
        ...checks.map(({ line, service: on }) => row(line, on)),
        read.removals.length > 0 && el("li", { class: "unsigned" }, el("div", { class: "what" }, `Removes ${names.format(read.removals)}`),
          el("p", { class: "note" }, "Your passkey doesn't cover this. Ployz Cloud can do it without you.")))),
    servers.silent.length > 0 && el("p", { class: "note" }, `${names.format(servers.silent)} didn't answer, so this may miss what runs there.`),
    ...read.services.filter((entry) => entry.rows.some((line) => line.weight !== "check")).map((entry) => service(entry, read.services.length === 1)),
    read.unchanged.length > 0 && el("p", { class: "muted small beside" }, `Nothing here changes ${names.format(read.unchanged)}.`),
    exactly(read),
    el("p", { class: "muted small" }, `Compared with what ${names.format(servers.answered)} ${servers.answered.length === 1 ? "runs" : "run"} now.`),
  ];
}

const STILL_MS = 1200;

/**
 * The one button that asks for a passkey. It works only once this page has been in front of the person, unmoved, for a
 * moment, so a click meant for something else lands on nothing.
 */
export function passkeyButton(label: string, press: () => Promise<void>, ready: () => boolean = () => true): HTMLElement {
  const button = el("button", { type: "button", class: "approve", disabled: true }, label);
  const trouble = el("p", { class: "note", role: "alert" });
  let seen = 0;
  let last = performance.now();
  let busy = false;
  const timer = setInterval(() => {
    if (!button.isConnected) return clearInterval(timer);
    const now = performance.now();
    seen = document.visibilityState === "visible" && document.hasFocus() ? seen + now - last : 0;
    last = now;
    button.disabled = busy || seen < STILL_MS || !ready();
  }, 100);
  button.addEventListener("click", async (event) => {
    if (!event.isTrusted || button.disabled || busy) return;
    busy = true;
    button.disabled = true;
    trouble.textContent = "";
    try {
      await press();
    } catch (error) {
      trouble.textContent = error instanceof DOMException && error.name === "NotAllowedError" ? "Your passkey didn't answer. Try again."
        : error instanceof Error ? error.message : "That didn't work. Try again.";
    } finally {
      busy = false;
    }
  });
  return el("footer", {}, trouble, button);
}
