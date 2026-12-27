// @vitest-environment jsdom

import type { EnvValue, PatchEdit, RequestedServiceSpec } from "@ployz/sdk";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { Variables } from "./service-inspector";

/** A real 32-byte X25519 public key, standing in for the Cluster's Sealing key. */
const CLUSTER = "3p7bfXt9wbTTW2HC7OQ1Nhm6ahdqYXLnXHLfjXaQHC8=";

function open(environment: Record<string, EnvValue> = {}, cluster: string | null = CLUSTER) {
  const staged: PatchEdit[] = [];
  const spec = { name: "web", mode: { mode: "replicated", replicas: 1 }, container: { image: "nginx", pull_policy: "missing", environment } } as RequestedServiceSpec;
  render(<Variables namespace="shop--production" cluster={cluster} sealed={new Set()} disabled={false} onStage={(edit, also = []) => staged.push(...also, edit)}
    service={{ key: "web", id: "web", name: "web", spec, copies: [], source: null, build: null, edits: [], removing: false, isNew: false, mixed: false }} />);
  return staged;
}

const set = (key: string, value: string) => {
  fireEvent.change(screen.getByLabelText("Variable name"), { target: { value: key } });
  fireEvent.change(screen.getByLabelText("Variable value"), { target: { value } });
  fireEvent.click(screen.getByRole("button", { name: "Set variable" }));
};

const sealedEdit = (key: string, from: string | null) => ({ var: { key, from, to: { sealed: expect.any(String), key } } });

describe("Variables", () => {
  afterEach(cleanup);

  it("seals a new variable the person said nothing about", async () => {
    const staged = open();
    set("API_KEY", "hunter2-secret");
    await waitFor(() => expect(staged).toHaveLength(2));
    expect(staged[1]).toMatchObject(sealedEdit("API_KEY", null));
    expect(JSON.stringify(staged)).not.toContain("hunter2");
  });

  it("stages as text what the person unticks, what is readable already, PORT, and anything when no key can seal it", () => {
    const unticked = open();
    fireEvent.click(screen.getByRole("checkbox"));
    set("LOG_LEVEL", "info");
    expect(unticked).toEqual([{ var: { key: "LOG_LEVEL", from: null, to: "info" } }]);
    cleanup();

    const readable = open({ LOG_LEVEL: "info" });
    set("LOG_LEVEL", "debug");
    expect(readable).toEqual([{ var: { key: "LOG_LEVEL", from: "info", to: "debug" } }]);
    cleanup();

    const port = open();
    set("PORT", "3000");
    expect(port).toEqual([{ var: { key: "PORT", from: null, to: "3000" } }]);
    cleanup();

    const keyless = open({}, null);
    set("API_KEY", "x");
    expect(keyless).toEqual([{ var: { key: "API_KEY", from: null, to: "x" } }]);
  });

  it("keeps the line breaks of a pasted key", () => {
    const staged = open();
    fireEvent.click(screen.getByRole("checkbox"));
    set("TLS_KEY", "-----BEGIN KEY-----\nabcdef\n-----END KEY-----\n");
    expect(staged).toEqual([{ var: { key: "TLS_KEY", from: null, to: "-----BEGIN KEY-----\nabcdef\n-----END KEY-----\n" } }]);
  });

  it("seals an indented JSON key", async () => {
    const staged = open();
    set("GCP_KEY", '{\n  "type": "service_account",\n  "private_key": "-----BEGIN KEY-----\\nabc\\n"\n}\n');
    await waitFor(() => expect(staged).toHaveLength(2));
    expect(staged[1]).toMatchObject(sealedEdit("GCP_KEY", null));
  });

  it("makes a readable variable secret in one click", async () => {
    const staged = open({ API_KEY: "hunter2-secret", PORT: "3000" });
    expect(screen.queryByRole("button", { name: "Make PORT secret" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Make API_KEY secret" }));
    await waitFor(() => expect(staged).toHaveLength(2));
    expect(staged[1]).toMatchObject(sealedEdit("API_KEY", "hunter2-secret"));
  });

  it("keeps a value that couldn't be sealed in the field, and stages nothing", async () => {
    const staged = open();
    set("GREETING", "${{ web.NAME }}");
    await screen.findByRole("alert");
    expect(staged).toEqual([]);
    expect(screen.getByLabelText<HTMLTextAreaElement>("Variable value").value).toBe("${{ web.NAME }}");
  });
});
