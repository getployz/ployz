// A WebAuthn virtual authenticator on the verify browser's tab, so passkey prompts answer at once with user
// verification. Chrome drops it when this DevTools session detaches, so passkey.sh keeps this running until down.sh.
// Usage: node scripts/verify/authenticator.mjs <browser websocket from `agent-browser get cdp-url`> <dashboard origin> <ready file>
import { writeFileSync } from "node:fs";

const [url, origin, ready] = process.argv.slice(2);
const socket = new WebSocket(url);
let next = 0;
const waiting = new Map();
const send = (method, params = {}, sessionId) => new Promise((resolve, reject) => {
  const id = ++next;
  waiting.set(id, { resolve, reject });
  socket.send(JSON.stringify({ id, method, params, ...(sessionId ? { sessionId } : {}) }));
});
socket.addEventListener("message", (event) => {
  const message = JSON.parse(event.data);
  const pending = waiting.get(message.id);
  if (pending === undefined) return;
  waiting.delete(message.id);
  if (message.error) pending.reject(new Error(`${message.error.message} (${message.error.code})`));
  else pending.resolve(message.result);
});
socket.addEventListener("close", () => process.exit(1));
socket.addEventListener("open", async () => {
  try {
    const { targetInfos } = await send("Target.getTargets");
    const page = targetInfos.find((target) => target.type === "page" && target.url.startsWith(origin));
    if (page === undefined) throw new Error(`no tab has ${origin} open`);
    const { sessionId } = await send("Target.attachToTarget", { targetId: page.targetId, flatten: true }, undefined);
    await send("WebAuthn.enable", { enableUI: false }, sessionId);
    const { authenticatorId } = await send("WebAuthn.addVirtualAuthenticator", {
      options: {
        protocol: "ctap2", transport: "internal", hasResidentKey: true, hasUserVerification: true,
        isUserVerified: true, automaticPresenceSimulation: true,
      },
    }, sessionId);
    writeFileSync(ready, `${authenticatorId}\n`);
    // How many passkeys it holds, kept current beside `ready` so passkey.sh can tell an add that never reached it.
    setInterval(() => {
      send("WebAuthn.getCredentials", { authenticatorId }, sessionId)
        .then(({ credentials }) => writeFileSync(`${ready}.credentials`, `${credentials.length}\n`))
        .catch((error) => console.error(`authenticator: ${error.message}`));
    }, 500);
  } catch (error) {
    console.error(`authenticator: ${error.message}`);
    process.exit(1);
  }
});
