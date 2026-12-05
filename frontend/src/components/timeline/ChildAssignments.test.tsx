import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, it, vi } from "vitest";
import { itemsOf, makeSubagent, makeTurn, toolChunk } from "./test-helpers";
import { TurnDetail } from "./TurnDetail";

it("opens the assigned child and recovers a returned table", async () => {
  const open = vi.fn();
  const calls = ["parser", "storage"].map((name) => ({
    id: name,
    name: "spawn_agent",
    operation_type: "task",
    is_pending: false,
    is_error: false,
    file_touches: [],
    input: { task_name: name, message: "Trace " + name },
    subagent: makeSubagent({
      title: name,
      latest_operation: "read " + name + ".rs",
    }),
  }));
  const turn = makeTurn({
    tool_pairs: calls,
    items: itemsOf(
      toolChunk("parser"),
      toolChunk("storage"),
      {
        kind: "agent_message",
        author: "/root/parser",
        recipient: "/root",
        message_type: "FINAL_ANSWER",
        text: "| Source | Line |\n|---|---|\n| parser.rs | 18 |",
      },
    ),
  });
  render(<TurnDetail turn={turn} onOpenSubagent={open} showThinking />);
  const user = userEvent.setup();
  const row = within(screen.getAllByTestId("tool-pair-row")[1]!);
  expect(row.getByText("storage")).toBeDefined();
  expect(row.getByText("read storage.rs")).toBeDefined();
  expect(screen.getByText("Trace storage")).toBeDefined();
  await user.click(row.getByRole("button", { name: /view agent log/i }));
  expect(open).toHaveBeenCalledWith(calls[1]);
  await user.click(screen.getByText("Agent reply").closest("summary")!);
  expect(screen.getByRole("cell", { name: "parser.rs" })).toBeDefined();
});
