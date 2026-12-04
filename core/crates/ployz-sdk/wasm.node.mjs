import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { initSync } from './generated/config-wasm.mjs';

initSync({ module: readFileSync(fileURLToPath(import.meta.resolve('./generated/config_wasm_bg.wasm'))) });

export * from './generated/config-wasm.mjs';
