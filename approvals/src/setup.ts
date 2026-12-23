import { clusters, codes, keepCluster, keepCode } from "./kept.ts";
import { make } from "./passkey.ts";
import { isClusterKey } from "./request.ts";
import { plain } from "./text.ts";
import { el, show } from "./view.ts";

const NAME_LENGTH = 40;

function field(id: string, label: string, props: Readonly<Record<string, string>> = {}) {
  const input = el("input", { id, autocomplete: "off", spellcheck: "false", ...props });
  return { input, nodes: [el("label", { for: id }, label), input] };
}

function command(text: string) {
  const line = el("pre", { class: "command" }, text);
  const copy = el("button", { type: "button", class: "quiet" }, "Copy");
  copy.addEventListener("click", async () => {
    await navigator.clipboard.writeText(line.textContent ?? "");
    copy.textContent = "Copied";
  });
  return el("div", {}, line, copy);
}

function passkeySection() {
  const account = field("account", "Your email", { type: "email", autocomplete: "username" });
  const trouble = el("p", { class: "note", role: "alert" });
  const after = el("div");
  const known = el("div");
  const list = () => known.replaceChildren(...codes().flatMap(([account, code]) => [
    el("p", {}, "To let someone who runs these Servers approve ", el("b", {}, plain(account)), ", read them this code:"), el("pre", {}, code)]));
  const button = el("button", { type: "button" }, "Make a passkey");
  button.addEventListener("click", async () => {
    trouble.textContent = "";
    const name = account.input.value.trim();
    if (name === "") {
      trouble.textContent = "Type your email first. Your passkey is saved under it.";
      return;
    }
    try {
      const { install, code } = await make(name);
      keepCode(name, code);
      list();
      after.replaceChildren(el("p", {}, "Run this on each of your Servers, so they take this passkey:"), command(`sudo ployz key add ${install}`));
    } catch (error) {
      trouble.textContent = error instanceof DOMException && error.name === "NotAllowedError" ? "No passkey was made. Try again."
        : error instanceof Error ? error.message : "No passkey was made. Try again.";
    }
  });
  list();
  return el("section", {}, el("h2", {}, "Make your passkey"), ...account.nodes, trouble, button, after, known);
}

function clusterSection() {
  const key = field("cluster", "Its Sealing Key");
  const name = field("name", "Your name for it", { placeholder: "Home lab", maxlength: String(NAME_LENGTH) });
  const trouble = el("p", { class: "note", role: "alert" });
  const known = el("ul", { class: "plain" });
  const list = () => known.replaceChildren(...clusters().map((cluster) => el("li", {}, plain(cluster.name))));
  const button = el("button", { type: "button" }, "Add Cluster");
  button.addEventListener("click", () => {
    const cluster = { key: key.input.value.trim(), name: plain(name.input.value.trim()) };
    trouble.textContent = !isClusterKey(cluster.key) ? "A Sealing Key is 44 characters and ends in =." : cluster.name === "" ? "Give it a name you'll recognise." : "";
    if (trouble.textContent !== "") return;
    keepCluster(cluster);
    key.input.value = "";
    name.input.value = "";
    list();
  });
  list();
  return el("section", {},
    el("h2", {}, "Add your Cluster"),
    el("p", {}, "Read its key from one of your Servers over SSH, never from Ployz Cloud:"),
    command("ployz device pin --connect ssh://root@your-server"),
    ...key.nodes, ...name.nodes, trouble, button,
    known);
}

/** Where a person makes their passkey and pins their Clusters. Every value here is made on this page or typed from a Server. */
export function setup() {
  show(null, el("h1", {}, "Set up approvals"), passkeySection(), clusterSection());
}
