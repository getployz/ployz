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
assert.deepEqual(Object.keys(api), ['environmentId', 'firstServerRegion', 'makeKeypair', 'namespaceForPlace', 'parseEnvFile', 'parseGenerator', 'parseRegion', 'parseRegionName', 'parseServiceSetting', 'placeOf', 'templateTokens']);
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
