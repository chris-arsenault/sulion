import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, it, vi } from "vitest";
import { ToolOutcomes } from "./ToolOutcomes";
import { getToolOutcomes } from "../api/client";
import { requestBody } from "../state/turnBodies";

vi.mock("../api/client", () => ({ getToolOutcomes: vi.fn() }));
vi.mock("../state/turnBodies", () => ({ requestBody: vi.fn() }));

it("opens the exact retained call behind an outcome count", async () => {
  vi.mocked(getToolOutcomes).mockResolvedValue([
    {
      tool: "exec",
      outcome: "Plan command rejected",
      calls: 2,
      tool_total: 17,
      examples: [
        {
          session: "abc",
          turn: 12,
          number: 2,
          pair: "plan-call",
          pty: null,
          command: "sulion plan patch ... | head",
          exit_code: "0",
        },
      ],
    },
  ]);
  vi.mocked(requestBody).mockResolvedValue({
    id: "plan-call",
    generation: "a",
    body_version: 1,
    input: {},
    result: { is_error: false, content: "sulion plan: invalid phase" },
  });
  render(<ToolOutcomes />);
  const user = userEvent.setup();
  await user.click(screen.getByRole("button", { name: "Load retained calls" }));
  await user.click(await screen.findByText(/2 of 17/));
  await user.click(
    screen.getByRole("button", { name: "Read call and result" }),
  );
  expect(requestBody).toHaveBeenCalledWith(
    "abc",
    12,
    "plan-call",
    expect.any(AbortSignal),
  );
  expect(await screen.findByText(/sulion plan: invalid phase/)).toBeDefined();
});
