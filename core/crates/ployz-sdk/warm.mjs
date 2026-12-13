import init from './generated/config-wasm.mjs';

let warming;

// Keep a failed speculative fetch out of the module cache for config and authority.
export function warmWasm() {
  return warming ??= init().then(() => true, () => false);
}
