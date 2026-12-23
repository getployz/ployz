import { auto_deploy_rule_end_body, browser_key, bundle_challenge, seal_cluster_proof, management_capability, passkey_client_step, patch_versions, bucket_record_body, commit_approval_body, copy_step, device_check_code, device_code, install_key, login_approval_body, mirror_stop_step, passkey_check_code, passkey_code, passkey_device_step, passkey_join_step, passkey_passkey_step, passkey_removal_steps, patch_volumes, recover_body, preview_rule_body, private_access_approval_body, recovery_declaration_body, removal_approval_body, seal_login, seal_platform, seal_value, sealed_value_problem, reopens as reopens_branch, source_need, trash_approval_body, trash_into_approval_body, version_steps } from '#wasm';

export function autoDeployRuleEndBody(view, terms) {
  return JSON.parse(auto_deploy_rule_end_body(JSON.stringify({ view, rule: terms.rule, issued_at: terms.issued_at, signer: terms.signer })));
}

export function previewRuleBody(view, terms) {
  return JSON.parse(preview_rule_body(JSON.stringify({ view, terms })));
}

export function previewRuleEndBody(view, terms) {
  const rules = view.rule === null || view.rule === undefined ? [] : [view.rule];
  const rule = rules.length === 0 ? null : JSON.parse(rules[0].body).rule;
  return JSON.parse(auto_deploy_rule_end_body(JSON.stringify({ view: { ...view, rules }, rule, issued_at: terms.issued_at, signer: terms.signer })));
}

export function commitApprovalBody(approval) {
  return commit_approval_body(JSON.stringify(approval));
}

export function privateAccessApprovalBody(terms) {
  return private_access_approval_body(JSON.stringify(terms));
}

export function trashApprovalBody(terms) {
  return trash_approval_body(JSON.stringify(terms));
}

export function trashIntoApprovalBody(terms) {
  return trash_into_approval_body(JSON.stringify(terms));
}

export function removalApprovalBody(terms) {
  return removal_approval_body(JSON.stringify(terms));
}

export function loginApprovalBody(terms) {
  return login_approval_body(JSON.stringify(terms));
}

export function mirrorStopStep(terms) {
  return JSON.parse(mirror_stop_step(JSON.stringify(terms), JSON.stringify("passkey")));
}

export function copyStep(terms) {
  return JSON.parse(copy_step(JSON.stringify(terms), JSON.stringify("passkey")));
}

export function recoveryDeclarationBody(declaration) {
  return recovery_declaration_body(JSON.stringify(declaration));
}

export function recoverBody(recover) {
  return recover_body(JSON.stringify(recover));
}

export function bucketRecordBody(record) {
  return bucket_record_body(JSON.stringify(record));
}

export function passkeyJoinStep(join, operation, issuedAt, expiresAt) {
  return JSON.parse(passkey_join_step(JSON.stringify({ join, operation, issued_at: issuedAt, expires_at: expiresAt })));
}

export function passkeyDeviceStep(asked) {
  return JSON.parse(passkey_device_step(JSON.stringify(asked)));
}

export function passkeyPasskeyStep(asked) {
  return JSON.parse(passkey_passkey_step(JSON.stringify(asked)));
}

export function passkeyRemovalSteps(asked) {
  return JSON.parse(passkey_removal_steps(JSON.stringify(asked)));
}

export function versionSteps(asked) {
  return JSON.parse(version_steps(JSON.stringify(asked)));
}

export function sourceNeed(view) {
  return JSON.parse(source_need(JSON.stringify(view)));
}

export function reopens(view, building) {
  return JSON.parse(reopens_branch(JSON.stringify(view), JSON.stringify(building)));
}

export function installKey(passkey) {
  return install_key(JSON.stringify(passkey));
}

// A JS string may hold a lone surrogate, which no Rust string can: UTF-8 would seal U+FFFD in its place.
export function sealedValueProblem(key, value) {
  return value.isWellFormed() ? sealed_value_problem(key, value) ?? null : "A value can't hold an unpaired surrogate.";
}

export function sealValue(recipient, identity, key, plaintext) {
  return JSON.parse(seal_value(JSON.stringify({ recipient, identity, key, plaintext })));
}

export function sealPlatform(cluster, purpose, plaintext) {
  return seal_platform(JSON.stringify({ cluster, purpose, plaintext }));
}

export function sealLogin(cluster, host, login) {
  return JSON.parse(seal_login(JSON.stringify({ cluster, host, login })));
}

export function deviceCode(key) {
  return device_code(key);
}

export function deviceCheckCode(key) {
  return device_check_code(key);
}

export function passkeyCode(key) {
  return passkey_code(JSON.stringify(key));
}

export function passkeyCheckCode(key) {
  return passkey_check_code(JSON.stringify(key));
}

export function patchVersions(asked) {
  return JSON.parse(patch_versions(JSON.stringify(asked)));
}

export function patchVolumes(asked) {
  return JSON.parse(patch_volumes(JSON.stringify(asked)));
}

export function browserKey(secret) {
  return JSON.parse(browser_key(secret));
}

export function sealClusterProof(cluster, secret, nonce) {
  return seal_cluster_proof(cluster, secret, nonce);
}

export function managementCapability(identity, secret) {
  return management_capability(identity, secret);
}

const clientStep = asked => JSON.parse(passkey_client_step(JSON.stringify(asked)));

export function passkeyBrowserStep({ scope, ...asked }) {
  return clientStep({ ...asked, access: { kind: 'browser', scope } });
}

export function passkeyReaderStep(asked) {
  return clientStep({ ...asked, access: { kind: 'visitor' } });
}

export function bundleChallenge(bundle) {
  return bundle_challenge(bundle);
}
