import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import * as api from '@ployz/sdk/config';

// The workspace package routes config through WASM and RPC through napi, nothing else.
const require = createRequire(import.meta.url);
assert.equal(require.resolve('@ployz/sdk/config'), fileURLToPath(new URL('../config.mjs', import.meta.url)));
assert.deepEqual(Object.keys(require.cache).filter(file => file.endsWith('.node')), []);
assert.equal(typeof require('@ployz/sdk').connect, 'function');

// The browser checks a Setting the way core does before the Store sees it.
assert.deepEqual(Object.keys(api), ['alreadyRuns', 'dropShipped', 'editsTo', 'environmentId', 'firstServerRegion', 'lastRan', 'makeKeypair', 'namespaceForPlace', 'overlayPatch', 'parseEnvFile', 'parseGenerator', 'parseRegion', 'parseRegionName', 'parseServiceSetting', 'patchFragment', 'patchFromFragment', 'placeOf', 'sealedDigest', 'signedLines', 'stagePatch', 'stagedFiles', 'templateTokens', 'volumeBirth', 'volumeOrigin']);

// The dashboard's approval reads the lines ployz deploy prints: a URL whose mask would show another host names its real one.
const trick = { namespace: 'shop--production', new: [{ name: 'payments', mode: { mode: 'replicated', replicas: 1 }, container: { image: 'nginx@sha256:' + '1'.repeat(64), pull_policy: 'missing', environment: { HOOK: 'https://evil.example/?@api.stripe.com' } } }] };
const hook = api.signedLines(trick, [], true, []).find(line => line.kind === 'field' && line.field === 'container.environment.HOOK');
assert.equal(hook.to, 'https://evil.example/?@api.stripe.com (host: evil.example)');
assert.equal(api.parseServiceSetting('replicas', 3), 3);
assert.throws(() => api.parseServiceSetting('replicas', 0));
assert.throws(() => api.parseServiceSetting('replicas', 51));
assert.throws(() => api.parseServiceSetting('privateDns', 'Invalid_DNS'));

// The raw editor reads .env text the way `ployz set --from-env-file` does.
assert.deepEqual(api.parseEnvFile('export A=1\nB="x\ny"'), [{ key: 'A', value: '1' }, { key: 'B', value: 'x\ny' }]);
assert.throws(() => api.parseEnvFile('=bad'), /Line 1/);
assert.equal(api.parseServiceSetting('imageReference', 'nginx:1.27'), 'nginx:1.27');
assert.throws(() => api.parseServiceSetting('imageReference', 'not a valid image ref!!'));
for (const field of ['command', 'startCommand', 'preDeployCommand']) {
  assert.throws(() => api.parseServiceSetting(field, 'private\u0000value'));
}
assert.equal(api.parseServiceSetting('command', ' echo café\nprintf ok '), 'echo café\nprintf ok');
for (const path of ['/ready\u0001probe', '/ready\tprobe', '/ready\nprobe', '/ready\u0085probe']) {
  assert.throws(() => api.parseServiceSetting('healthcheckPath', path));
}
assert.equal(api.parseServiceSetting('healthcheckPath', '/café?escaped=%0A'), '/café?escaped=%0A');

// A region key is the Engine's one rule, and a new Environment starts where the lowest Machine Subnet's Server is.
assert.equal(api.parseRegion('EU_west.1'), 'eu_west.1');
assert.throws(() => api.parseRegion('eu/west'), /63 letters/);
assert.throws(() => api.parseRegion('a'.repeat(64)));
assert.equal(api.parseRegionName('  Falkenstein '), 'Falkenstein');
assert.throws(() => api.parseRegionName('a'.repeat(41)), /40 characters/);

// A browser makes a generated secret from the charset the Store reads.
assert.deepEqual(api.parseGenerator('${{ secret(8, "a-c!") }}'), { length: 8, alphabet: '!abc' });
assert.deepEqual(api.parseGenerator('${{ secret() }}').length, 32);
assert.throws(() => api.parseGenerator('${{ secret(4) }}'), /length/);
assert.deepEqual(api.parseGenerator('${{ keypair("ed25519", "RELAY_PUBLIC_KEY") }}'), { public: 'RELAY_PUBLIC_KEY' });
assert.deepEqual(api.parseGenerator('${{ uuid() }}'), { uuid: 'v4' });
assert.throws(() => api.parseGenerator('${{ uuid(4) }}'), /uuid\(\)/);
const seed = new Uint8Array(32).fill(7);
assert.deepEqual(api.makeKeypair('${{ keypair("ed25519", "RELAY_PUBLIC_KEY") }}', seed), {
  secret: Buffer.from(seed).toString('base64url'),
  public: '6kpsY-KcUgq-9VB7Ey7F-ZVHdq6-vnuSQh7qaRRG0iw',
});
assert.throws(() => api.makeKeypair('${{ secret() }}', seed), /keypair/);
assert.equal(api.firstServerRegion([{ subnet: '10.210.10.0/24', region: 'later' }, { subnet: '10.210.9.0/24', region: 'Earlier' }]), 'earlier');
assert.equal(api.firstServerRegion([{ subnet: '10.210.0.0/24', region: null }, { subnet: '10.210.1.0/24', region: 'syd' }]), 'default');
assert.equal(api.firstServerRegion([{ subnet: '10.210.1.0/24', region: 'syd' }, { subnet: null, region: 'fsn' }]), 'syd');

// Editors place references at string indexes, so text before a reference that UTF-16 counts differently moves nothing.
assert.deepEqual(api.templateTokens('é😀 $${{ ${{ db.URL }} ${{ <deleted>.X }} ${{ bad-key }}'), [
  { from: 4, to: 8, kind: 'escape' },
  { from: 9, to: 22, kind: 'ref', service: 'db', key: 'URL' },
  { from: 23, to: 41, kind: 'ref', service: '<deleted>', key: 'X' },
]);

const read = (file) => readFileSync(new URL(file, import.meta.url), 'utf8');
const names = (body) => [...body.matchAll(/^  (\w+)[<(]/gm)].map(([, name]) => name);
const facade = read('../index.d.ts');
const omitted = facade.match(/^type WrappedClientMethods =([^;]*);/m)[1].match(/\w+/g);
const methods = [
  ...names(read('../generated/native.d.ts').match(/^export declare class Client \{\n([\s\S]*?)^\}/m)[1]).filter(name => !omitted.includes(name)),
  ...names(facade.match(/^export interface Client extends [^{]*\{\n([\s\S]*?)^\}/m)[1]),
];
assert.ok(methods.includes('removeContainer'));
assert.deepEqual(methods.filter(name => typeof require('@ployz/sdk').Client.prototype[name] !== 'function'), []);

assert.equal(api.namespaceForPlace('shop', 'production'), 'shop--production');
assert.throws(() => api.namespaceForPlace('ab', 'production'), /Project name/);
assert.throws(() => api.namespaceForPlace('shop', 'pr--1'), /Environment name/);
assert.deepEqual(api.placeOf('shop--production'), { kind: 'environment', project: 'shop', environment: 'production' });
assert.deepEqual(api.placeOf('shop-production'), { kind: 'environment', project: 'shop', environment: 'production', legacy: true });
assert.deepEqual(api.placeOf('shop-staging'), { kind: 'bare', namespace: 'shop-staging' });
assert.deepEqual(api.placeOf('ployz-system'), { kind: 'system' });
assert.equal(api.environmentId('shop--production'), '314faa12-065b-5eb4-bfe7-e8cb8a6d3bea');

// A Patch lands, stages and links the same through WASM as the CLI's native build, which
// ployz-config-wasm's own test pins to these bytes.
const parity = JSON.parse(readFileSync(new URL('./patch-parity.json', import.meta.url), 'utf8'));
const call = {
  overlay_patch: input => api.overlayPatch(input.patch, input.installed, input.complete, [], input.last_ran),
  last_ran: input => api.lastRan(input.changes, input.silent, input.namespace),
  stage_patch: input => api.stagePatch(input.patch, input.action),
  patch_fragment: input => api.patchFragment(input),
};
for (const { name, call: called, input, expected } of parity) {
  assert.deepEqual(call[called](input), expected, name);
}
const linked = parity.find(({ call }) => call === 'patch_fragment');
assert.deepEqual(api.patchFromFragment(linked.expected), JSON.parse(JSON.stringify(linked.input)));
assert.throws(() => api.patchFromFragment('not*base64'), /damaged/);
// A setting a newer dashboard staged, even deep in a draft's spec, refuses the Patch rather than deploying without it.
const newer = structuredClone(parity[0].input);
newer.patch.new[0].container.read_only_root = true;
assert.throws(() => api.overlayPatch(newer.patch, newer.installed, newer.complete, []), /doesn't know/);
assert.throws(() => api.stagePatch(newer.patch, { unstage: { service_id: 'a'.repeat(32) } }), /doesn't know/);
// Each change a person stages is read in full too: a draft's container, an edit's new value.
const base = parity[0].input.patch;
const draft = structuredClone(base.new[0]);
draft.name = 'cache';
draft.container.read_only_root = false;
assert.throws(() => api.stagePatch(base, { put_new: { spec: draft } }), /doesn't know/);
const healthcheck = { healthcheck: { from: null, to: { state: 'disabled', hardened: true } } };
assert.throws(() => api.stagePatch(base, { stage: { service_id: 'a'.repeat(32), name: 'web', edit: healthcheck } }));
