import {
  act,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import type { MetaRepoView, RepoView, SessionView } from "../api/types";
import { SessionCreationDialog } from "./SessionCreationDialog";

const TREE_REPOS: RepoView[] = [
  { name: "alpha", path: "/tmp/alpha" },
  { name: "beta", path: "/tmp/beta" },
  { name: "gamma", path: "/tmp/gamma" },
];
const TREE_META_REPOS: MetaRepoView[] = [
  {
    id: "meta-1",
    name: "Platform",
    primary_repo_name: "alpha",
    members: [
      { repo_name: "beta", exists: true },
      { repo_name: "alpha", exists: true },
    ],
    created_at: "2026-01-01T00:00:00Z",
    updated_at: "2026-01-01T00:00:00Z",
  },
];

describe("SessionCreationDialog", () => {
  it("retains launch choices after failure and prevents duplicate launches while pending", async () => {
    let rejectLaunch: (reason: Error) => void = () => {};
    const createSession = vi.fn(
      () =>
        new Promise<SessionView>((_resolve, reject) => {
          rejectLaunch = reject;
        }),
    );
    const onClose = vi.fn();
    render(
      <SessionCreationDialog
        repos={[{ name: "alpha", path: "/tmp/alpha" }]}
        metaRepos={[]}
        sessions={[]}
        createSession={createSession}
        onCreated={vi.fn()}
        onClose={onClose}
      />,
    );
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "alpha Repository" }));
    expect(
      (
        screen.getByRole("checkbox", {
          name: "Isolated worktree",
        }) as HTMLInputElement
      ).checked,
    ).toBe(false);
    expect(
      (screen.getByRole("radio", { name: "Antigravity" }) as HTMLInputElement).checked,
    ).toBe(true);
    await user.click(
      screen.getByRole("checkbox", { name: "Isolated worktree" }),
    );
    await user.click(screen.getByRole("radio", { name: "Fugu" }));
    await user.click(screen.getByRole("button", { name: "Spawn" }));
    expect(createSession).toHaveBeenCalledTimes(1);
    expect(createSession).toHaveBeenCalledWith({
      repo: "alpha",
      workspace_mode: "isolated",
      launch_agent: "fugu",
    });
    expect(
      (screen.getByRole("button", { name: "Starting…" }) as HTMLButtonElement)
        .disabled,
    ).toBe(true);
    await user.click(screen.getByRole("button", { name: "Starting…" }));
    await user.keyboard("{Control>}{Shift>}X{/Shift}{/Control}");
    expect(onClose).not.toHaveBeenCalled();
    await act(async () => rejectLaunch(new Error("Node unavailable")));
    await waitFor(() =>
      expect(screen.getByRole("alert").textContent).toBe("Node unavailable"),
    );
    expect(
      (
        screen.getByRole("checkbox", {
          name: "Isolated worktree",
        }) as HTMLInputElement
      ).checked,
    ).toBe(true);
    expect(
      (screen.getByRole("radio", { name: "Fugu" }) as HTMLInputElement).checked,
    ).toBe(true);
    expect(createSession).toHaveBeenCalledTimes(1);
    expect(
      (screen.getByRole("button", { name: "Spawn" }) as HTMLButtonElement)
        .disabled,
    ).toBe(false);
    screen.getByRole("radio", { name: "Fugu" }).focus();
    await user.keyboard("{Escape}");
    expect(onClose).not.toHaveBeenCalled();
    await user.keyboard("{Control>}{Shift>}X{/Shift}{/Control}");
    expect(onClose).toHaveBeenCalledOnce();
  });

  it("starts collections collapsed and temporarily reveals search matches", async () => {
    render(
      <SessionCreationDialog
        repos={TREE_REPOS}
        metaRepos={TREE_META_REPOS}
        sessions={[]}
        createSession={vi.fn()}
        onCreated={vi.fn()}
        onClose={vi.fn()}
      />,
    );
    const user = userEvent.setup();
    const toggle = screen.getByRole("button", { name: /^Platform/ });
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    const collection = toggle.closest("li") as HTMLElement;
    expect(
      within(collection).queryAllByRole("button", { name: /Repository$/ }),
    ).toHaveLength(0);
    const ungrouped = screen
      .getByText("Ungrouped")
      .closest("li") as HTMLElement;
    expect(
      within(ungrouped)
        .getAllByRole("button", { name: /Repository$/ })
        .map((button) => button.textContent),
    ).toEqual(["gammaRepository"]);

    await user.click(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(
      within(collection)
        .getAllByRole("button", { name: /Repository$/ })
        .map((button) => button.textContent),
    ).toEqual(["alphaRepository", "betaRepository"]);
    await user.click(toggle);
    expect(screen.queryByRole("button", { name: "alpha Repository" })).toBeNull();
    expect(toggle.getAttribute("aria-expanded")).toBe("false");

    await user.click(
      screen.getByRole("button", { name: "New session in Platform" }),
    );
    expect(screen.getByRole("group", { name: "Agent" })).toBeTruthy();
    expect(screen.queryByRole("checkbox")).toBeNull();
    await user.click(screen.getByRole("button", { name: "Back" }));

    const search = screen.getByRole("searchbox", { name: "Search repositories" });
    await user.type(search, "bet");
    expect(screen.getByRole("button", { name: "beta Repository" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "alpha Repository" })).toBeNull();
    expect(screen.queryByText("Ungrouped")).toBeNull();
    await user.clear(search);
    expect(screen.queryByRole("button", { name: "beta Repository" })).toBeNull();
  });

  it("lists recently launched repositories and collections first", async () => {
    const session = (
      id: string,
      repo: string,
      day: string,
      meta_repo: SessionView["meta_repo"] = null,
    ) =>
      ({
        id,
        repo,
        meta_repo,
        created_at: `2026-01-${day}T00:00:00Z`,
      }) as SessionView;
    render(
      <SessionCreationDialog
        repos={[
          ...TREE_REPOS,
          { name: "missing", path: "/tmp/missing", exists: false },
        ]}
        metaRepos={TREE_META_REPOS}
        sessions={[
          session("1", "gamma", "01"),
          session("2", "beta", "03"),
          session("3", "gamma", "02"),
          session("4", "alpha", "04", { id: "meta-1", name: "Platform" }),
          session("5", "missing", "05"),
          session("6", "deleted", "06"),
        ]}
        createSession={vi.fn()}
        onCreated={vi.fn()}
        onClose={vi.fn()}
      />,
    );
    const user = userEvent.setup();
    const recent = screen.getByRole("list", { name: "Recent" });
    expect(
      within(recent)
        .getAllByRole("button")
        .map((button) => button.textContent),
    ).toEqual(["PlatformCollection", "betaRepository", "gammaRepository"]);

    const search = screen.getByRole("searchbox", { name: "Search repositories" });
    await user.type(search, "beta");
    expect(screen.queryByRole("list", { name: "Recent" })).toBeNull();
    await user.clear(search);
    await user.click(screen.getByRole("button", { name: "beta Repository" }));
    expect(screen.getByRole("group", { name: "Agent" })).toBeTruthy();
  });

  it("disables unavailable repositories", () => {
    render(
      <SessionCreationDialog
        repos={[{ name: "missing", path: "/tmp/missing", exists: false }]}
        metaRepos={[]}
        sessions={[]}
        createSession={vi.fn()}
        onCreated={vi.fn()}
        onClose={vi.fn()}
      />,
    );
    expect(
      (
        screen.getByRole("button", {
          name: /missing Repository/,
        }) as HTMLButtonElement
      ).disabled,
    ).toBe(true);
  });
});
