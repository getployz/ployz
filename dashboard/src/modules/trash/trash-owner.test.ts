import type { TrashEntry } from "@ployz/sdk";
import { describe, expect, it } from "vitest";
import {
  classifyTrashEntry,
  defaultRestoredTrashName,
  guardRestoreEntryMessage,
  restoresWithScopeDeploy,
  restoreTrashBound,
  trashEntryTitle,
  type TrashOwnershipContext,
} from "./trash-owner";
import { type OwnedNamespace, type Trashed } from "#/modules/config-store/store-view-types";

const makeEntry = (overrides: Partial<TrashEntry> = {}): TrashEntry => ({
  id: "a".repeat(26),
  place: "root",
  name: "shop-prod_vol-v1",
  trashed_at: 1_795_000_000,
  expires_at: 1_795_604_800,
  used_bytes: 2_000_000_000,
  ...overrides,
});

const baseNamespaces: readonly OwnedNamespace[] = [
  { namespace: "shop-prod", project: "shop", environment: "production" },
  { namespace: "blog-prod", project: "blog", environment: "production", trashed: true },
  { namespace: "api-staging", project: "api", environment: "staging", trashed: true },
];

const baseTrashed: readonly Pick<Trashed, "project" | "environment">[] = [
  { project: "blog", environment: null },
  { project: "api", environment: "staging" },
];

const baseContext: TrashOwnershipContext = {
  namespaces: baseNamespaces,
  trashed: baseTrashed,
  volumesByNamespace: new Map([
    [
      "shop-prod",
      {
        volumes: [{ id: "v1", name: "pg-data", origin: "orig-1" }],
        everBorn: [
          { id: "v1", name: "pg-data", origin: "orig-1" },
          { id: "v2", name: "uploads", origin: "orig-2" },
        ],
      },
    ],
    [
      "blog-prod",
      {
        volumes: [{ id: "vb1", name: "blog-db", origin: "orig-b1" }],
        everBorn: [],
      },
    ],
  ]),
};

describe("classifyTrashEntry", () => {
  it("classifies a live environment entry with an existing volume", () => {
    expect(classifyTrashEntry(makeEntry(), baseContext)).toEqual({
      kind: "live_environment",
      project: "shop",
      environment: "production",
      volumeName: "pg-data",
      volumeExists: true,
    });
  });

  it("classifies a deleted volume in a live environment using ever_born", () => {
    expect(classifyTrashEntry(makeEntry({ name: "shop-prod_vol-v2" }), baseContext)).toEqual({
      kind: "live_environment",
      project: "shop",
      environment: "production",
      volumeName: "uploads",
      volumeExists: false,
    });
  });

  it("classifies a whole-project trashed scope with environment: null", () => {
    expect(classifyTrashEntry(makeEntry({ name: "blog-prod_vol-vb1" }), baseContext)).toEqual({
      kind: "trashed_scope",
      project: "blog",
      environment: null,
      targetEnvironment: "production",
      volumeName: "blog-db",
      volumeExists: true,
    });
  });

  it("classifies an environment-only trashed scope with environment set", () => {
    expect(classifyTrashEntry(makeEntry({ name: "api-staging_vol-va1" }), baseContext)).toEqual({
      kind: "trashed_scope",
      project: "api",
      environment: "staging",
      targetEnvironment: "staging",
      volumeName: null,
      volumeExists: false,
    });
  });

  it("classifies an unknown namespace or non-standard docker volume name as deleted_project", () => {
    expect(classifyTrashEntry(makeEntry({ name: "gone-prod_vol-x1" }), baseContext)).toEqual({
      kind: "deleted_project",
      namespace: "gone-prod",
    });
    expect(classifyTrashEntry(makeEntry({ name: "stray-volume" }), baseContext)).toEqual({
      kind: "deleted_project",
      namespace: "stray-volume",
    });
  });
});

describe("trashEntryTitle", () => {
  it("returns the human volume name without machine-name styling when known", () => {
    expect(
      trashEntryTitle(makeEntry(), {
        kind: "live_environment",
        project: "shop",
        environment: "production",
        volumeName: "pg-data",
        volumeExists: true,
      }),
    ).toEqual({ title: "pg-data", isMachineName: false });
  });

  it("falls back to the raw docker volume name marked as machine name", () => {
    expect(
      trashEntryTitle(makeEntry({ name: "gone-prod_vol-x1" }), {
        kind: "deleted_project",
        namespace: "gone-prod",
      }),
    ).toEqual({ title: "gone-prod_vol-x1", isMachineName: true });
  });
});

describe("defaultRestoredTrashName", () => {
  it("uses the known volume name when untaken and appends -restored suffixes on clash", () => {
    const owner = {
      kind: "live_environment" as const,
      project: "shop",
      environment: "production",
      volumeName: "pg-data",
      volumeExists: false,
    };
    expect(defaultRestoredTrashName(makeEntry(), owner, new Set())).toBe("pg-data");
    expect(defaultRestoredTrashName(makeEntry(), owner, new Set(["pg-data"]))).toBe("pg-data-restored");
    expect(defaultRestoredTrashName(makeEntry(), owner, new Set(["pg-data", "pg-data-restored"]))).toBe("pg-data-restored-2");
  });

  it("sanitizes unknown docker volume names and avoids raw UUID defaults", () => {
    const owner = { kind: "deleted_project" as const, namespace: "gone" };
    expect(defaultRestoredTrashName(makeEntry({ name: "gone_vol-PG_Data!" }), owner, new Set())).toBe("pg-data-restored");
    const uuidOwner = { kind: "deleted_project" as const, namespace: "trash-demo-production" };
    expect(
      defaultRestoredTrashName(
        makeEntry({ name: "trash-demo-production_vol-253d557b-b005-4c2e-a344-592bb3ce339c" }),
        uuidOwner,
        new Set(),
      ),
    ).toBe("trash-demo-production-restored");
  });
});

describe("restoreTrashBound", () => {
  it("prefers bound_bytes, falls back to 5 GB or used_bytes, and respects minimum bound", () => {
    expect(restoreTrashBound({ bound_bytes: 10_000_000_000, used_bytes: 2_000_000_000 })).toBe(10_000_000_000);
    expect(restoreTrashBound({ used_bytes: 2_000_000_000 })).toBe(5_000_000_000);
    expect(restoreTrashBound({ used_bytes: 8_000_000_000 })).toBe(8_000_000_000);
    expect(restoreTrashBound({ bound_bytes: 500, used_bytes: 100 })).toBe(1_000_000);
  });
});

describe("guardRestoreEntryMessage", () => {
  it("allows in-place restore only when the volume still exists in a live environment", () => {
    expect(
      guardRestoreEntryMessage("shop-prod_vol-v1", {
        kind: "live_environment",
        project: "shop",
        environment: "production",
        volumeName: "pg-data",
        volumeExists: true,
      }),
    ).toBeNull();
  });

  it("refuses in-place restore for volumes Cloud can't place, trashed scopes, and unknown projects", () => {
    expect(
      guardRestoreEntryMessage("shop-prod_vol-v2", {
        kind: "live_environment",
        project: "shop",
        environment: "production",
        volumeName: "uploads",
        volumeExists: false,
      }),
    ).toContain("whether uploads still belongs to a Volume in shop/production");

    expect(
      guardRestoreEntryMessage("blog-prod_vol-vb1", {
        kind: "trashed_scope",
        project: "blog",
        environment: null,
        targetEnvironment: "production",
        volumeName: "blog-db",
        volumeExists: true,
      }),
    ).toContain("belongs to blog, which is in Trash");

    expect(
      guardRestoreEntryMessage("gone-prod_vol-x1", {
        kind: "deleted_project",
        namespace: "gone-prod",
      }),
    ).toContain("belongs to a project Cloud doesn't know");
  });
});

describe("restoresWithScopeDeploy", () => {
  it("is true only for a root copy whose volume still exists in a trashed scope", () => {
    const existing = {
      kind: "trashed_scope" as const,
      project: "blog",
      environment: null,
      targetEnvironment: "production",
      volumeName: "blog-db",
      volumeExists: true,
    };
    expect(restoresWithScopeDeploy({ entry: { place: "root" }, owner: existing })).toBe(true);
    expect(restoresWithScopeDeploy({ entry: { place: "slot" }, owner: existing })).toBe(false);
    expect(restoresWithScopeDeploy({ entry: { place: "copy" }, owner: existing })).toBe(false);
    expect(restoresWithScopeDeploy({ entry: { place: "root" }, owner: { ...existing, volumeExists: false } })).toBe(false);
    expect(
      restoresWithScopeDeploy({
        entry: { place: "root" },
        owner: { kind: "deleted_project", namespace: "gone" },
      }),
    ).toBe(false);
  });
});
