// browser.mjs against a stand-in for the generated WASM client, which only a browser loads.
import assert from 'node:assert/strict';
import { copyFile, mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { pathToFileURL } from 'node:url';

const fake = `
export default async function init() {
  globalThis.wasmInits = (globalThis.wasmInits ?? 0) + 1;
  if (globalThis.wasmInits === 1) throw new Error('the WASM fetch failed');
}
export async function connect() {
  const inner = { freed: 0, async close() {}, free() { inner.freed += 1; }, stream: () => new Promise((open) => { inner.open = open; }) };
  globalThis.inner = inner;
  return inner;
}
`;

async function browserModule() {
  const dir = await mkdtemp(join(tmpdir(), 'ployz-browser-'));
  await mkdir(join(dir, 'generated'));
  await copyFile(new URL('../browser.mjs', import.meta.url), join(dir, 'browser.mjs'));
  await writeFile(join(dir, 'generated', 'connect-wasm.mjs'), fake);
  return import(pathToFileURL(join(dir, 'browser.mjs')).href);
}

test('a failed WASM load is retried on the next connect, and close frees the client', async () => {
  const { connect } = await browserModule();
  await assert.rejects(connect({ capability: 'ployz1:x' }), /the WASM fetch failed/);
  const machine = await connect({ capability: 'ployz1:x' });
  assert.equal(globalThis.wasmInits, 2);
  await machine.close();
  assert.equal(globalThis.inner.freed, 1);
});

test('an abort ends a stream its Server never opened, and frees it if it opens later', { timeout: 5_000 }, async () => {
  const { connect } = await browserModule();
  globalThis.wasmInits = 1;
  const machine = await connect({ capability: 'ployz1:x' });
  const stop = new AbortController();
  const read = machine.stream('runtime_changes', {}, { signal: stop.signal }).next();
  stop.abort();
  assert.deepEqual(await read, { value: undefined, done: true });
  let freed = 0;
  globalThis.inner.open({ cancel() {}, free() { freed += 1; } });
  await new Promise(setImmediate);
  assert.equal(freed, 1);
});
