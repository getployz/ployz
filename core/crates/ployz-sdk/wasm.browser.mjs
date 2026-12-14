import init from './generated/config-wasm.mjs';
import { warmWasm } from './warm.mjs';

if (!(await warmWasm())) await init();

export * from './generated/config-wasm.mjs';
