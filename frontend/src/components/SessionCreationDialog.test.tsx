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
        createSession={createSession}
        onCreated={vi.fn()}
        onClose={onClose}
      />,
    );
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "alpha Repository" }));
    await user.selectOptions(screen.getByLabelText("workspace mode"), "main");
    await user.type(
      screen.getByLabelText("working directory"),
      "/tmp/alpha/src",
    );
    await user.selectOptions(screen.getByLabelText("launch agent"), "fugu");
    await user.click(screen.getByRole("button", { name: "Spawn" }));
    expect(createSession).toHaveBeenCalledTimes(1);
    expect(createSession).toHaveBeenCalledWith({
      repo: "alpha",
      workspace_mode: "main",
      working_dir: "/tmp/alpha/src",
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
      (screen.getByLabelText("working directory") as HTMLInputElement).value,
    ).toBe("/tmp/alpha/src");
    expect(
      (screen.getByLabelText("launch agent") as HTMLSelectElement).value,
    ).toBe("fugu");
    expect(createSession).toHaveBeenCalledTimes(1);
    expect(
      (screen.getByRole("button", { name: "Spawn" }) as HTMLButtonElement)
        .disabled,
    ).toBe(false);
    await user.click(screen.getByLabelText("working directory"));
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
        createSession={vi.fn()}
        onCreated={vi.fn()}
        onClose={vi.fn()}
      />,
    );
    const user = userEvent.setup();
    const collection = screen
      .getByRole("button", { name: "Platform Collection" })
      .closest("li") as HTMLElement;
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

    await user.click(screen.getByRole("button", { name: "Expand Platform" }));
    expect(
      within(collection)
        .getAllByRole("button", { name: /Repository$/ })
        .map((button) => button.textContent),
    ).toEqual(["alphaRepository", "betaRepository"]);
    await user.click(screen.getByRole("button", { name: "Collapse Platform" }));
    expect(screen.queryByRole("button", { name: "alpha Repository" })).toBeNull();
    expect(
      screen.getByRole("button", { name: "Expand Platform" }).getAttribute(
        "aria-expanded",
      ),
    ).toBe("false");

    const search = screen.getByRole("searchbox", { name: "Search repositories" });
    await user.type(search, "bet");
    expect(screen.getByRole("button", { name: "beta Repository" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "alpha Repository" })).toBeNull();
    expect(screen.queryByText("Ungrouped")).toBeNull();
    await user.clear(search);
    expect(screen.queryByRole("button", { name: "beta Repository" })).toBeNull();
  });

  it("disables unavailable repositories", () => {
    render(
      <SessionCreationDialog
        repos={[{ name: "missing", path: "/tmp/missing", exists: false }]}
        metaRepos={[]}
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
