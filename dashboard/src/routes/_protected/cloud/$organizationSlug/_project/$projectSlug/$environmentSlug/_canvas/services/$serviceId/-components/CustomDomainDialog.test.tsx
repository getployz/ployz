// @vitest-environment jsdom

import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { CustomDomainDialog } from "./CustomDomainDialog";

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  document.body.style.removeProperty("overflow");
});

describe("CustomDomainDialog", () => {
  it("saves a blank target as following PORT rather than freezing the hint", async () => {
    const onSubmit = vi.fn();
    render(
      <CustomDomainDialog
        defaultTargetPort={3000}
        onClose={vi.fn()}
        onSubmit={onSubmit}
      />
    );
    fireEvent.change(screen.getByLabelText("Domain"), {
      target: { value: "api.example.com" },
    });
    const save = screen.getByRole("button", { name: "Save route" });
    await waitFor(() => expect(save.hasAttribute("disabled")).toBe(false));
    fireEvent.click(save);
    await waitFor(() =>
      expect(onSubmit).toHaveBeenCalledWith(
        expect.objectContaining({ targetPort: null })
      )
    );
  });

  it("saves a hostname typed in any case as the lowercase name", async () => {
    const onSubmit = vi.fn();
    render(
      <CustomDomainDialog
        defaultTargetPort={3000}
        onClose={vi.fn()}
        onSubmit={onSubmit}
      />
    );
    fireEvent.change(screen.getByLabelText("Domain"), {
      target: { value: " Acme.COM " },
    });
    const save = screen.getByRole("button", { name: "Save route" });
    await waitFor(() => expect(save.hasAttribute("disabled")).toBe(false));
    fireEvent.click(save);
    await waitFor(() =>
      expect(onSubmit).toHaveBeenCalledWith(
        expect.objectContaining({ hostname: "acme.com" })
      )
    );
  });

  it.each(["Пример.рф", "\u1E9E.de", "\u212Acme.com"])("leaves %s to the Store as typed", async (value) => {
    const onSubmit = vi.fn();
    render(
      <CustomDomainDialog
        defaultTargetPort={3000}
        onClose={vi.fn()}
        onSubmit={onSubmit}
      />
    );
    fireEvent.change(screen.getByLabelText("Domain"), {
      target: { value: ` ${value} ` },
    });
    const save = screen.getByRole("button", { name: "Save route" });
    await waitFor(() => expect(save.hasAttribute("disabled")).toBe(false));
    fireEvent.click(save);
    await waitFor(() =>
      expect(onSubmit).toHaveBeenCalledWith(
        expect.objectContaining({ hostname: value })
      )
    );
  });

  it.each(["has space.com", "under_score.com", "*.example.com", "a.com/x", "user@a.com", "api.example.com\u0000", "\u1E9E.de/x", "\u1E9Ede"])(
    "refuses %s",
    async (value) => {
      render(
        <CustomDomainDialog
          defaultTargetPort={3000}
          onClose={vi.fn()}
          onSubmit={vi.fn()}
        />
      );
      const save = screen.getByRole("button", { name: "Save route" });
      fireEvent.change(screen.getByLabelText("Domain"), {
        target: { value: "acme.com" },
      });
      await waitFor(() => expect(save.hasAttribute("disabled")).toBe(false));
      fireEvent.change(screen.getByLabelText("Domain"), {
        target: { value },
      });
      await waitFor(() => expect(save.hasAttribute("disabled")).toBe(true));
    }
  );

  it("refuses a domain this service already has, in any case", async () => {
    const onSubmit = vi.fn();
    render(
      <CustomDomainDialog
        takenHostnames={["soak-dash.example.com"]}
        defaultTargetPort={3000}
        onClose={vi.fn()}
        onSubmit={onSubmit}
      />
    );
    const input = screen.getByLabelText("Domain");
    fireEvent.change(input, { target: { value: "Soak-Dash.example.com" } });
    fireEvent.blur(input);
    expect(await screen.findByText("Already on this service.")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Save route" }).hasAttribute("disabled")).toBe(true);
    expect(onSubmit).not.toHaveBeenCalled();
  });

  it.each(["bücher.example.com", "BÜCHER.example.com"])(
    "refuses %s when the service has it in punycode, as the Store keeps it",
    async (value) => {
      render(
        <CustomDomainDialog
          takenHostnames={["xn--bcher-kva.example.com"]}
          defaultTargetPort={3000}
          onClose={vi.fn()}
          onSubmit={vi.fn()}
        />
      );
      const input = screen.getByLabelText("Domain");
      fireEvent.change(input, { target: { value } });
      fireEvent.blur(input);
      expect(await screen.findByText("Already on this service.")).toBeTruthy();
    }
  );

  it("enables saving a corrected port without requiring blur", async () => {
    const onSubmit = vi.fn();
    render(
      <CustomDomainDialog
        route={{
          hostname: "api.example.com",
          targetPort: 8080,
        }}
        defaultTargetPort={8080}
        onClose={vi.fn()}
        onSubmit={onSubmit}
      />
    );
    const port = screen.getByLabelText("Target port");
    const save = screen.getByRole("button", { name: "Save route" });
    fireEvent.focus(port);
    fireEvent.change(port, { target: { value: "70000" } });
    await waitFor(() => expect(save.hasAttribute("disabled")).toBe(true));
    expect(screen.queryByText("Enter a port between 1 and 65535.")).toBeNull();
    fireEvent.change(port, { target: { value: "3000" } });
    await waitFor(() => expect(save.hasAttribute("disabled")).toBe(false));
    fireEvent.click(save);
    await waitFor(() =>
      expect(onSubmit).toHaveBeenCalledWith(
        expect.objectContaining({ targetPort: 3000 })
      )
    );
  });

  it("keeps a login someone else turned on while the dialog was open when only the port changes", async () => {
    const onSubmit = vi.fn();
    const dialog = (login: { userHeader?: string } | null) => (
      <CustomDomainDialog route={{ hostname: "api.example.com", targetPort: 8080 }} login={login} hostnameFixed
        defaultTargetPort={8080} onClose={vi.fn()} onSubmit={onSubmit} />
    );
    const { rerender } = render(dialog(null));
    rerender(dialog({}));
    fireEvent.change(screen.getByLabelText("Target port"), { target: { value: "3000" } });
    const save = screen.getByRole("button", { name: "Save route" });
    await waitFor(() => expect(save.hasAttribute("disabled")).toBe(false));
    fireEvent.click(save);
    await waitFor(() =>
      expect(onSubmit).toHaveBeenCalledWith(expect.objectContaining({ targetPort: 3000, login: { kind: "keep" } }))
    );
  });

  it.each([
    ["starts behind it", false, { kind: "set", login: { userHeader: "X-Other" } }],
    ["keeps it public when turned off", true, { kind: "remove" }],
  ])("given a login another domain gained while it was open, a new domain %s", async (_, turnOff, login) => {
    const onSubmit = vi.fn();
    const dialog = (loginFrom: { hostname: string; login: { userHeader: string } } | null) => (
      <CustomDomainDialog defaultTargetPort={8080} loginFrom={loginFrom} onClose={vi.fn()} onSubmit={onSubmit} />
    );
    const { rerender } = render(dialog(null));
    fireEvent.change(screen.getByLabelText("Domain"), { target: { value: "hooks.example.com" } });
    rerender(dialog({ hostname: "acme.com", login: { userHeader: "X-User" } }));
    if (turnOff) fireEvent.click(screen.getByRole("switch", { name: "Require Ployz login" }));
    rerender(dialog({ hostname: "acme.com", login: { userHeader: "X-Other" } }));
    const save = screen.getByRole("button", { name: "Save route" });
    await waitFor(() => expect(save.hasAttribute("disabled")).toBe(false));
    fireEvent.click(save);
    await waitFor(() =>
      expect(onSubmit).toHaveBeenCalledWith(expect.objectContaining({ hostname: "hooks.example.com", login })),
    );
  });

  it("closes as soon as the route is submitted", async () => {
    const onClose = vi.fn();
    const onSubmit = vi.fn();

    render(
      <CustomDomainDialog
        defaultTargetPort={8080}
        onClose={onClose}
        onSubmit={onSubmit}
      />
    );

    fireEvent.change(screen.getByLabelText("Domain"), {
      target: { value: "api.example.com" },
    });
    fireEvent.change(screen.getByLabelText("Target port"), {
      target: { value: "3000" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Save route" }));

    await waitFor(() => expect(onClose).toHaveBeenCalledOnce());
    expect(onSubmit).toHaveBeenCalledWith(
      expect.objectContaining({
        hostname: "api.example.com",
        targetPort: 3000,
      })
    );
  });
});
