import { afterEach, describe, expect, it, vi } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { DevelopmentServers } from "./DevelopmentServers";
import { appStatePayload, jsonResponse } from "../test/appState";

describe("Development servers", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("opens a named preview and sends commands for the selected server and PTY", async () => {
    const user = userEvent.setup();
    const server = {
      id: "first",
      pty: "owner",
      repo: "app",
      port: 32123,
      managed: true,
      name: "app",
      path: "/",
      url: "https://app.dev.local.ahara.io/",
      status: "ready",
    };
    const commands: unknown[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (_url: string, init: RequestInit) => {
        if (_url === "/api/app-state") return jsonResponse(appStatePayload({}));
        const body = JSON.parse(String(init.body));
        if (body.action === "list")
          return jsonResponse({
            proxy: true,
            servers: [
              server,
              {
                ...server,
                id: "second",
                managed: false,
                path: "/api",
                url: server.url + "api",
              },
            ],
          });
        commands.push(body);
        return jsonResponse({ logs: "Server listening" });
      }),
    );
    render(<DevelopmentServers active />);
    await user.click(screen.getByText("Development servers"));
    const web = within(await screen.findByRole("region", { name: "app/" }));
    expect(web.getByRole("link").getAttribute("href")).toBe(server.url);
    await user.click(web.getByText("Logs"));
    await web.findByText("Server listening");
    const api = within(screen.getByRole("region", { name: "app/api" }));
    expect(api.queryByText("Stop")).toBeNull();
    await user.click(api.getByText("Unregister"));
    expect(commands).toEqual([
      { action: "logs", id: "first", pty: "owner" },
      { action: "unregister", id: "second", pty: "owner" },
    ]);
  });
});
