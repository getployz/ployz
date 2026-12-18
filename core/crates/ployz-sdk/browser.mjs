// Vite and TanStack Start walk server-fn deps with browser export conditions.
// This file must not import node: builtins or the native binding.
let loading;

// The client is about 1 MB, so it loads on the first connect, not with this file.
function connectWasm() {
  return loading ??= import('./generated/connect-wasm.mjs').then(
    async (wasm) => {
      await wasm.default();
      return wasm;
    },
    (error) => {
      loading = undefined;
      throw error;
    },
  );
}

export async function connect({ capability, relay }) {
  const wasm = await connectWasm();
  return new Machine(await wasm.connect(capability, relay));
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
    const frames = await this.#inner.stream(command, payload);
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
      frames.cancel();
      frames.free();
    }
  }

  close() {
    return this.#inner.close();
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
