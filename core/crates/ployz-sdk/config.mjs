import { config_request } from '#wasm';

const request = input => JSON.parse(config_request(JSON.stringify(input)));
export const parseServiceSetting = (field, value) => request({ operation: 'parse_setting', value: { field, value } });
export const parseEnvFile = text => request({ operation: 'parse_env_file', text });
export const parseRegion = value => request({ operation: 'parse_region', value });
export const firstServerRegion = servers => request({ operation: 'first_server_region', servers });
export const parseRegionName = value => request({ operation: 'parse_region_name', value });
export const parseGenerator = value => request({ operation: 'parse_generator', value });
export const makeKeypair = (value, seed) => request({ operation: 'make_keypair', value, seed: Array.from(seed) });
export const templateTokens = text => request({ operation: 'template_tokens', text });
export const namespaceForPlace = (project, environment) => request({ operation: 'namespace_for_place', project, environment });
export const placeOf = namespace => request({ operation: 'place_of', namespace });
export const environmentId = namespace => request({ operation: 'environment_id', namespace });
