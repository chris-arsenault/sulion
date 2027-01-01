import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { PlanTreeNode } from "../api/types";
import { PlanTree } from "./PlanTree";

function hierarchy(): PlanTreeNode[] {
  return Array.from({ length: 9 }, (_, depth) => ({
    id: `node-${depth}`,
    title: `Depth ${depth}`,
    depth,
    parent_id: depth ? `node-${depth - 1}` : null,
    root_id: "node-0",
    position: 1,
    repo_name: "atlas",
    state: "in_progress",
    size: null,
    assigned_role: null,
    is_leaf: depth === 8,
    total_leaves: 1,
    done_leaves: 0,
    blocked_leaves: 0,
    open_questions: 0,
    dependency_count: 0,
    active_worker: null,
    attached_pty_ids: [],
    updated_at: "2026-11-06T00:00:00Z",
  }));
}

function blockedNodeList(): PlanTreeNode[] {
  return [
    {
      ...hierarchy()[0]!,
      state: "blocked",
      total_leaves: 5,
      done_leaves: 2,
      blocked_leaves: 1,
      open_questions: 3,
      active_worker: {
        pty_id: "pty-9",
        role: "implementer",
        agent: "claude",
        state: "live",
        workspace_id: "ws-1",
        branch_name: "plan/node-0",
        session_uuid: null,
        started_at: "2026-11-06T00:00:00Z",
      },
    },
  ];
}

describe("PlanTree", () => {
  afterEach(cleanup);

  it("keeps all nine levels, closed ancestors, and selected closed nodes in context", () => {
    const nodes = hierarchy();
    nodes[0]!.state = "done";
    nodes[8]!.state = "canceled";
    const { rerender } = render(
      <PlanTree
        nodes={nodes}
        selectedNodeId="node-8"
        showClosed={false}
        onOpenNode={vi.fn()}
      />,
    );
    const leaf = screen.getByRole("treeitem", { name: "Depth 8" });
    expect(leaf.getAttribute("aria-level")).toBe("9");
    expect(leaf.getAttribute("aria-selected")).toBe("true");
    expect(screen.getAllByRole("treeitem")).toHaveLength(9);
    expect(
      leaf.closest('[role="group"]')?.parentElement?.getAttribute("aria-label"),
    ).toBe("Depth 7");
    rerender(
      <PlanTree
        nodes={nodes}
        selectedNodeId={undefined}
        showClosed={false}
        onOpenNode={vi.fn()}
      />,
    );
    expect(screen.queryByRole("treeitem", { name: "Depth 8" })).toBeNull();
    rerender(
      <PlanTree
        nodes={nodes}
        selectedNodeId={undefined}
        showClosed
        onOpenNode={vi.fn()}
      />,
    );
    expect(screen.getAllByRole("treeitem")).toHaveLength(9);
  });

  it("collapses branches independently of selection and reveals a newly selected path", async () => {
    const nodes = hierarchy();
    const onOpen = vi.fn();
    const { rerender } = render(
      <PlanTree
        nodes={nodes}
        selectedNodeId="node-0"
        showClosed={false}
        onOpenNode={onOpen}
      />,
    );
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Collapse Depth 0" }));
    expect(screen.getAllByRole("treeitem")).toHaveLength(1);
    expect(onOpen).not.toHaveBeenCalled();
    rerender(
      <PlanTree
        nodes={nodes}
        selectedNodeId="node-8"
        showClosed={false}
        onOpenNode={onOpen}
      />,
    );
    await waitFor(() =>
      expect(screen.getAllByRole("treeitem")).toHaveLength(9),
    );
    await user.click(screen.getByRole("button", { name: "Collapse all" }));
    expect(screen.getAllByRole("treeitem")).toHaveLength(1);
    await user.click(screen.getByRole("button", { name: "Expand all" }));
    expect(
      screen
        .getByRole("treeitem", { name: "Depth 8" })
        .getAttribute("aria-selected"),
    ).toBe("true");
  });

  it("searches collapsed branches with ancestor context and restores expansion after clearing", async () => {
    const nodes = hierarchy();
    nodes.push({
      ...nodes[0]!,
      id: "unrelated",
      root_id: "unrelated",
      title: "Other delivery",
      position: 2,
    });
    render(
      <PlanTree
        nodes={nodes}
        selectedNodeId={undefined}
        showClosed={false}
        onOpenNode={vi.fn()}
      />,
    );
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Collapse all" }));
    await user.type(screen.getByRole("searchbox"), "Depth 8");
    expect(screen.getAllByRole("treeitem")).toHaveLength(9);
    expect(
      screen.queryByRole("treeitem", { name: "Other delivery" }),
    ).toBeNull();
    await user.clear(screen.getByRole("searchbox"));
    expect(screen.getAllByRole("treeitem")).toHaveLength(2);
    await user.type(screen.getByRole("searchbox"), "absent");
    expect(screen.getByText("No matching plans.")).toBeDefined();
  });

  it("moves keyboard focus through visible nodes and opens only the chosen node", async () => {
    const onOpen = vi.fn();
    render(
      <PlanTree
        nodes={hierarchy()}
        selectedNodeId="node-0"
        showClosed={false}
        onOpenNode={onOpen}
      />,
    );
    const user = userEvent.setup();
    act(() => screen.getByRole("treeitem", { name: "Depth 0" }).focus());
    await user.keyboard("{ArrowRight}{ArrowDown}");
    expect(document.activeElement?.getAttribute("aria-label")).toBe("Depth 2");
    await user.keyboard("{End}{Enter}");
    expect(onOpen.mock.calls).toEqual([["node-8"]]);
    await user.keyboard("{ArrowLeft}");
    expect(document.activeElement?.getAttribute("aria-label")).toBe("Depth 7");
    await user.keyboard("{ArrowLeft}");
    expect(screen.queryByRole("treeitem", { name: "Depth 8" })).toBeNull();
    await user.keyboard("{ArrowRight}{Home}{ArrowLeft}");
    expect(screen.getAllByRole("treeitem")).toHaveLength(1);
    expect(screen.getByRole("treeitem").tabIndex).toBe(0);
  });

  it("renders state badges, leaf progress, open questions, and active workers", () => {
    render(
      <PlanTree
        nodes={blockedNodeList()}
        variant="sidebar"
        onOpenNode={vi.fn()}
      />,
    );
    expect(screen.getByText("blocked")).toBeDefined();
    expect(screen.getByText("2/5 leaves")).toBeDefined();
    expect(screen.getByText("1 blocked")).toBeDefined();
    expect(screen.getByText("3 questions")).toBeDefined();
    expect(screen.getByText("implementer")).toBeDefined();
    const progress = screen.getByRole("progressbar") as HTMLProgressElement;
    expect(progress.value).toBe(2);
    expect(progress.max).toBe(5);
  });
});
