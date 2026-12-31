// Vite and TanStack Start walk server-fn deps with browser export conditions.
// This file must not import node: builtins or the native binding.
let loading;

function connectWasm() {
  return loading ??= import('./generated/connect-wasm.mjs')
    .then(async (wasm) => {
      await wasm.default();
      return wasm;
    })
    .catch((error) => {
      loading = undefined;
      throw error;
    });
}

export async function connect({ capability, relay }) {
  const wasm = await connectWasm();
  return new Machine(await wasm.connect(capability, relay));
}

function release(frames) {
  frames.cancel();
  frames.free();
}

async function openedBefore(signal, opening) {
  if (signal === undefined) return opening;
  let abort;
  const aborted = new Promise((resolve) => {
    abort = () => resolve(undefined);
    if (signal.aborted) abort();
    else signal.addEventListener('abort', abort, { once: true });
  });
  try {
    const frames = await Promise.race([aborted, opening]);
    if (frames === undefined) opening.then(release, () => {});
    return frames;
  } finally {
    signal.removeEventListener('abort', abort);
  }
}

class Machine {
  #inner;

  constructor(inner) {
    this.#inner = inner;
  }

  call(command, payload) {
    return this.#inner.call(command, payload);
  }

  async *stream(command, payload, { signal } = {}) {
    const frames = await openedBefore(signal, this.#inner.stream(command, payload));
    if (frames === undefined) return;
    const cancel = () => frames.cancel();
    signal?.addEventListener('abort', cancel, { once: true });
    try {
      for (;;) {
        if (signal?.aborted) return;
        const frame = await frames.next();
        if (frame === undefined) return;
        yield frame;
      }
    } finally {
      signal?.removeEventListener('abort', cancel);
      release(frames);
    }
  }

  async close() {
    await this.#inner.close();
    this.#inner.free();
  }
}

function fail() {
  throw new Error(
    "@ployz/sdk only runs on Node.js. Import it from server code, not the browser.",
  );
}

export const Client = fail;
export const RpcError = fail;

export const allocateEnrollment = fail;
export const setVolumeCopyRefusal = fail;
export const machineUpgradeAttemptId = fail;
export const ployzVersion = fail;
export const agentTools = fail;
export const agentStart = fail;
export const agentResume = fail;
export const agentCloudCall = fail;
