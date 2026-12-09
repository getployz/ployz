/** Names recorded tapes in `golden/` still call, though no current tool has them. */
export const LEGACY_TAPE_TOOLS = {
  set: "T2, T7 and T10 tapes write Settings with it; service_update replaced it.",
  service_rm: "S1 and T15 tapes remove a Service with it; service_remove replaced it.",
} as const satisfies Record<string, string>;

export const TAPE_WRITES = new Set(["set", "service_add", "service_rm", "volume_add", "discard", "domain_set"]);

export const ACTS = new Set([
  "service_action", "server_drain", "server_upgrade", "server_clean", "volume_mirror",
  "volume_move", "volume_release", "volume_restore", "environment_remove", "project_remove", "server_remove",
  "server_set", "volume_backup",
]);

export const STORE_WRITES = new Set([
  ...TAPE_WRITES, "deploy", "project_create", "service_update", "service_rename", "service_remove", "volume_update",
  "volume_remove", "domain_remove", "config_write", "config_remove", "config_rename", "project_rename", "history",
  "deployment_cancel", "deployment_start", "environment_create", "environment_setup",
  "region_rename", "preview", "template_install",
]);

/** Tools that only read unless their input sets this field. */
export const WRITES_WITH = { github: "build_order" } as const satisfies Record<string, string>;
