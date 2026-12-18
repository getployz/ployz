// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { NotificationSettings } from "#/modules/notifications/notification-types";
import { NotificationsSection } from "./notifications-section";

const settings = (mailOn: boolean, shippingOn = true): NotificationSettings => ({
  mailOn,
  shippingOn,
  channels: {
    uptime: "none",
    "deploy-failed": "email",
    "upgrade-failed": "email",
    crash: "email",
    "server-offline": "email",
    "domain-attention": "email",
    "volume-space": "email",
    "server-disk-space": "email",
  },
  inApp: {
    uptime: true,
    "deploy-failed": false,
    "upgrade-failed": true,
    crash: true,
    "server-offline": true,
    "domain-attention": true,
    "volume-space": true,
    "server-disk-space": true,
  },
});

const toggle = (name: string) => screen.getByRole("switch", { name });
const disabled = (name: string) => toggle(name).hasAttribute("data-disabled");

function show(value: NotificationSettings) {
  const onInAppChange = vi.fn();
  const onChannelChange = vi.fn();
  render(<NotificationsSection settings={value} onInAppChange={onInAppChange} onChannelChange={onChannelChange} />);
  return { onInAppChange, onChannelChange };
}

describe("NotificationsSection", () => {
  afterEach(() => {
    cleanup();
    document.body.replaceChildren();
  });

  it("saves In-app and Email separately, for their type only", () => {
    const { onInAppChange, onChannelChange } = show(settings(true));

    fireEvent.click(toggle("Failed GitHub deploys: In-app"));
    expect(onInAppChange).toHaveBeenCalledExactlyOnceWith({ type: "deploy-failed", inApp: true });
    expect(onChannelChange).not.toHaveBeenCalled();

    fireEvent.click(toggle("Failed GitHub deploys: Email"));
    expect(onChannelChange).toHaveBeenCalledExactlyOnceWith({ type: "deploy-failed", channel: "none" });

    fireEvent.click(toggle("Uptime incidents: Email"));
    expect(onChannelChange).toHaveBeenLastCalledWith({ type: "uptime", channel: "email" });

    fireEvent.click(toggle("Server disk space: Email"));
    expect(onChannelChange).toHaveBeenLastCalledWith({ type: "server-disk-space", channel: "none" });

    expect(toggle("Domains needing attention: In-app")).toBeTruthy();
    expect(screen.queryByRole("switch", { name: "Domains needing attention: Email" })).toBeNull();
  });

  it("disables only Email, and says why, when this Cloud has no Mailer", () => {
    const { onInAppChange } = show(settings(false));

    expect(disabled("Uptime incidents: Email")).toBe(true);
    expect(disabled("Crashed services: Email")).toBe(true);
    expect(disabled("Uptime incidents: In-app")).toBe(false);
    fireEvent.click(toggle("Uptime incidents: In-app"));
    expect(onInAppChange).toHaveBeenCalledExactlyOnceWith({ type: "uptime", inApp: false });
    expect(screen.getByText(/Email isn't set up on this Cloud/u)).toBeTruthy();
    expect(screen.getByRole("link", { name: "Set up email" }).getAttribute("href")).toMatch(/^https?:\/\//);
  });

  it("keeps the crash and disk rows, still changeable, and says to set up log shipping when this Cloud keeps no logs", () => {
    show(settings(true, false));

    expect(disabled("Crashed services: Email")).toBe(false);
    expect(disabled("Crashed services: In-app")).toBe(false);
    expect(screen.getByText(/Crash notifications need Cloud log shipping/u)).toBeTruthy();
    expect(screen.getByText(/Disk space notifications need Cloud log shipping/u)).toBeTruthy();
    expect(disabled("Server disk space: Email")).toBe(false);
    for (const link of screen.getAllByRole("link", { name: "Set up log shipping" })) expect(link.getAttribute("href")).toMatch(/^https?:\/\//);
    expect(screen.queryByText("When a service exits with an error or runs out of memory.")).toBeNull();
    expect(screen.getByText("When a check goes down, and when it recovers.")).toBeTruthy();
  });
});
