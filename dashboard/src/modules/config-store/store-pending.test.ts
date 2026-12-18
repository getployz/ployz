import { expect, it } from "vitest";
import { asTestDouble } from "#/lib/test-double";
import { serviceSettingRows } from "./store-services";
import { busyIn, marksOf, showPending } from "./store-pending";
import { type ConfigView, type SettingDefault } from "#/modules/config-store/store-view-types";

const environment = { project: "shop", environment: "production" };

it("echoes a literal set and unset from an edit, marks a renamed variable by its old path, and leaves patches to the Store's rows", () => {
  expect(marksOf({ command: "edit", environment, expect: 2, changes: [
    { op: "set", path: "web.replicas", value: 3 },
    { op: "unset", path: "web.startCommand" },
    { op: "rename", path: "web.env.API_URL", to: "PUBLIC_API_URL" },
  ] })).toEqual([
    { mark: "value", environment, path: "web.replicas", value: 3 },
    { mark: "unset", environment, path: "web.startCommand" },
    { mark: "renamed", environment, node: "variable", from: "web.env.API_URL", to: "PUBLIC_API_URL" },
  ]);
});

it("marks a Discard's clicked line as leaving and the Environment as discarding", () => {
  expect(marksOf({ command: "discard", environment, path: "web.replicas", version: "4:2:1.0" })).toEqual([
    { mark: "leaving", environment, scope: { path: "web.replicas", target: "head" } },
    { mark: "busy", environment, why: "discarding" },
  ]);
  expect(marksOf({ command: "discard", environment, path: null, target: "saved", version: null })[0])
    .toEqual({ mark: "leaving", environment, scope: { path: null, target: "saved" } });
});

it("marks a removed node as leaving, a created node as arriving, and a rename by its labels", () => {
  expect(marksOf({ command: "remove_service", environment, service: "web" }))
    .toEqual([{ mark: "leaving", environment, scope: { node: "service", name: "web" } }]);
  expect(marksOf({ command: "create_service", environment, id: "svc_1", name: "api" }))
    .toEqual([{ mark: "arriving", environment, node: "service", id: "svc_1", name: "api" }]);
  expect(marksOf({ command: "rename_service", environment, service: "web", name: "site" }))
    .toEqual([{ mark: "renamed", environment, node: "service", from: "web", to: "site" }]);
  expect(marksOf({ command: "rename_project", project: "shop", name: "store" }))
    .toEqual([{ mark: "project_renamed", from: "shop", to: "store" }]);
});

it("marks a Save, a Deploy and both sides of a Sync as busy, a Cancel by its Deployment, and a Batch as the marks of its commands", () => {
  expect(marksOf({ command: "publish", environment, version: null })).toEqual([{ mark: "busy", environment, why: "saving" }]);
  const into = { project: "shop", environment: "staging" };
  expect(marksOf({ command: "sync", from: environment, into, rows: [] }))
    .toEqual([{ mark: "busy", environment, why: "syncing" }, { mark: "busy", environment: into, why: "syncing" }]);
  expect(marksOf({ command: "admit", admit: "deploy", id: "dep_1", environment })).toEqual([{ mark: "busy", environment, why: "deploying" }]);
  expect(marksOf({ command: "cancel", deployment: "dep_1" })).toEqual([{ mark: "cancel", deployment: "dep_1" }]);
  expect(marksOf({ command: "batch", environment, commands: [
    { command: "create_service", environment, id: "svc_1", name: "api" },
    { command: "edit", environment, expect: null, changes: [{ op: "set", path: "api.replicas", value: 2 }] },
  ] })).toEqual([
    { mark: "arriving", environment, node: "service", id: "svc_1", name: "api" },
    { mark: "value", environment, path: "api.replicas", value: 2 },
  ]);
});

it("names a pending domain by the literal it sends, and none when the Store names it", () => {
  expect(marksOf({ command: "add_domain", environment, service: "web", hostname: "shop.example.com", port: null }))
    .toEqual([{ mark: "domain", environment, service: "web", name: "shop.example.com" }]);
  expect(marksOf({ command: "add_domain", environment, service: "web", hostname: null, port: null }))
    .toEqual([{ mark: "domain", environment, service: "web", name: null }]);
});

it("names a pending Unicode domain in punycode, as the Store names it", () => {
  expect(marksOf({ command: "add_domain", environment, service: "web", hostname: "пример.рф", port: null }))
    .toEqual([{ mark: "domain", environment, service: "web", name: "xn--e1afmkfd.xn--p1ai" }]);
  expect(marksOf({ command: "add_domain", environment, service: "web", hostname: "BÜCHER.example.com", port: null }))
    .toEqual([{ mark: "domain", environment, service: "web", name: "xn--bcher-kva.example.com" }]);
});

it("shows an unset row at its default and leaves a renamed variable's rows to the Store's answer", () => {
  const view = { view: "environment" as const, environment: { id: "env", project: "shop", name: "production", revision: 3 }, settings: [
    { path: "web.source", value: { github: "acme/web" }, default: null, apply: "staged" as const },
    { path: "web.env.API_URL", value: "https://api", default: null, apply: "staged" as const },
    { path: "web.env.API_URL.exported", value: true, default: false, apply: "staged" as const },
  ] };
  const marks = marksOf({ command: "edit", environment, expect: 3, changes: [
    { op: "unset", path: "web.source" },
    { op: "rename", path: "web.env.API_URL", to: "PUBLIC_API_URL" },
  ] });
  expect(showPending(view, marks).settings.map(({ path, value }) => ({ path, value }))).toEqual([
    { path: "web.source", value: null },
    { path: "web.env.API_URL", value: "https://api" },
    { path: "web.env.API_URL.exported", value: true },
  ]);
});

it("reports a Deploy as pending while an older Discard in the Environment still is", () => {
  const marks = [
    ...marksOf({ command: "discard", environment, path: "web.replicas", version: "4:2:1.0" }),
    ...marksOf({ command: "admit", admit: "deploy", id: "dep_1", environment }),
  ];
  expect(busyIn(marks, environment)).toEqual(new Set(["discarding", "deploying"]));
  expect(busyIn(marks, { project: "shop", environment: "staging" })).toEqual(new Set());
});

it("projects pending staged edits onto CanvasView settings, diff, and services while preserving untouched sub-views and compact defaults", () => {
  const env = { id: "env", project: "shop", name: "production", revision: 3 };
  const defaults: SettingDefault[] = [
    { setting: "replicas", default: 1, apply: "staged" },
    { setting: "privateDns", default: null, apply: "staged", default_is_service_name: true },
    { setting: "autoDeploy", default: true, apply: "immediate" },
  ];
  const otherService = { id: "api-id", name: "api", private_dns: "api", source: "image" as const, change: null };
  const canvas: Extract<ConfigView, { view: "canvas" }> = asTestDouble<Extract<ConfigView, { view: "canvas" }>>()({
    view: "canvas",
    environment: env,
    saved: 1,
    settings: { environment: env, settings: [{ path: "web.image", value: "nginx:1", default: null, apply: "staged" }] },
    services: {
      environment: env,
      services: [
        { id: "web-id", name: "web", private_dns: "web", source: "image", change: null },
        otherService,
      ],
    },
    diff: { environment: env, version: "1", saved: 1, holds_staged: true, total_count: 0, changes: [] },
    volumes: { environment: env, volumes: [], ever_born: [] },
    configs: { environment: env, configs: [] },
    namespace: { environment: env, namespace: "shop-prod", services: {} },
    rule: { environment: env, namespace: "shop-prod", rules: [], sources: [], images: [], target: [], changed: [], held: [], volumes: {} },
    service_defaults: defaults,
  });

  const setMarks = marksOf({ command: "edit", environment, expect: 3, changes: [{ op: "set", path: "web.replicas", value: 4 }] });
  const overlaid = showPending(canvas, setMarks);
  expect(overlaid.volumes).toBe(canvas.volumes);
  expect(overlaid.configs).toBe(canvas.configs);
  expect(overlaid.services.services[0]?.change).toBe("update");
  // Untouched sibling service preserves object identity for structural sharing.
  expect(overlaid.services.services[1]).toBe(canvas.services.services[1]);
  expect(overlaid.diff.total_count).toBe(1);
  expect(overlaid.diff.holds_staged).toBe(false);
  expect(overlaid.diff.changes).toEqual([
    expect.objectContaining({
      type: "service",
      id: "web-id",
      name: "web",
      lifecycle: "update",
      settings: [
        expect.objectContaining({ path: "web.replicas", kind: "update", before: 1, after: 4 }),
      ],
    }),
  ]);
  expect(serviceSettingRows(overlaid.settings, "web").get("replicas")).toEqual({ path: "web.replicas", value: 4, default: 1, apply: "staged" });
  expect(serviceSettingRows(overlaid.settings, "web").get("privateDns")?.value).toBe("web");

  // Reverting back to default via unset clears the optimistic diff and service badge.
  const unsetMarks = marksOf({ command: "edit", environment, expect: 3, changes: [
    { op: "set", path: "web.replicas", value: 4 },
    { op: "unset", path: "web.replicas" },
  ] });
  const reverted = showPending(canvas, unsetMarks);
  expect(reverted.diff).toBe(canvas.diff);
  expect(reverted.services).toBe(canvas.services);
  expect(serviceSettingRows(reverted.settings, "web").get("replicas")).toEqual({ path: "web.replicas", value: 1, default: 1, apply: "staged" });

  // Immediate settings (like autoDeploy) do not stage a diff change or flip service.change.
  const immediateMarks = marksOf({ command: "edit", environment, expect: 3, changes: [{ op: "set", path: "web.autoDeploy", value: false }] });
  const immediate = showPending(canvas, immediateMarks);
  expect(immediate.diff).toBe(canvas.diff);
  expect(immediate.services).toBe(canvas.services);
  expect(serviceSettingRows(immediate.settings, "web").get("autoDeploy")?.value).toBe(false);

  // Adding a new environment variable marks the service and adds one staged diff row (ignoring default exported: false).
  const envMarks = marksOf({ command: "edit", environment, expect: 3, changes: [
    { op: "set", path: "web.env.API_KEY", value: "abc" },
    { op: "set", path: "web.env.API_KEY.exported", value: false },
  ] });
  const withEnv = showPending(canvas, envMarks);
  expect(withEnv.diff.total_count).toBe(1);
  expect(withEnv.diff.changes[0]?.settings).toEqual([
    expect.objectContaining({ path: "web.env.API_KEY", kind: "add", before: null, after: "abc" }),
  ]);
});

it("drops a staged diff row and clears service.change when a pending edit reverts back to the deployed baseline", () => {
  const env = { id: "env", project: "shop", name: "production", revision: 4 };
  const canvas: Extract<ConfigView, { view: "canvas" }> = asTestDouble<Extract<ConfigView, { view: "canvas" }>>()({
    view: "canvas",
    environment: env,
    saved: 1,
    settings: { environment: env, settings: [{ path: "web.replicas", value: 3, default: 1, apply: "staged" }] },
    services: { environment: env, services: [{ id: "web-id", name: "web", private_dns: "web", source: "image", change: "update" }] },
    diff: {
      environment: env,
      version: "4:1:0",
      saved: 1,
      holds_staged: false,
      total_count: 1,
      draft_count: 1,
      changes: [{
        type: "service",
        id: "web-id",
        name: "web",
        row: "r1",
        lifecycle: "update",
        comparison: "head",
        data: null,
        restarts: [],
        settings: [{ path: "web.replicas", kind: "update", before: 1, after: 3, canRestore: true, row: null }],
      }],
    },
    volumes: { environment: env, volumes: [], ever_born: [] },
    configs: { environment: env, configs: [] },
    namespace: { environment: env, namespace: "shop-prod", services: {} },
    rule: { environment: env, namespace: "shop-prod", rules: [], sources: [], images: [], target: [], changed: [], held: [], volumes: {} },
    service_defaults: [{ setting: "replicas", default: 1, apply: "staged" }],
  });

  const revertMarks = marksOf({ command: "edit", environment, expect: 4, changes: [{ op: "set", path: "web.replicas", value: 1 }] });
  const reverted = showPending(canvas, revertMarks);
  expect(reverted.diff.changes).toEqual([]);
  expect(reverted.diff.total_count).toBe(0);
  expect(reverted.diff.draft_count).toBe(0);
  expect(reverted.diff.holds_staged).toBe(true);
  expect(reverted.services.services[0]?.change).toBeNull();
});
