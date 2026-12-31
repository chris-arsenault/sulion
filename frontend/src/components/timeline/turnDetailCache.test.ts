import { describe, expect, it } from "vitest";
import type { TimelineAssistantItem, TimelineItem } from "../../api/types";
import { createItemGrouper, groupItems } from "./turnDetailCache";

function assistant(offset: number, ...entries: Array<string | { tool: string }>): TimelineItem {
  const items: TimelineAssistantItem[] = entries.map((entry) =>
    typeof entry === "string" ? { kind: "text", text: entry } : { kind: "tool", pair_id: entry.tool },
  );
  return { offset, kind: "assistant", items, thinking: [] };
}

function system(offset: number): TimelineItem {
  return { offset, kind: "system", subtype: "note", text: "note", is_meta: false };
}

describe("groupItems", () => {
  it("bounds text-only groups and preserves full groups across later batches", () => {
    const group = createItemGrouper();
    const items = Array.from({ length: 1024 }, (_, i) => assistant(i, `message ${i}`));
    const first = group(items);
    expect(first).toHaveLength(16);
    const next = group([...items, assistant(1024, "next")]);
    expect(next).toHaveLength(17);
    for (let i = 0; i < first.length; i++) expect(next[i]).toBe(first[i]);
  });
  it("retains closed block identities and only joins the trailing block on append", () => {
    const group = createItemGrouper();
    const first = [assistant(1, "closed", { tool: "a" }), assistant(2, "open")];
    const before = group(first);
    const tail = assistant(3, "tail");
    const after = group([...first, tail]);
    expect(after[0]).toBe(before[0]);
    expect(after[1]).toBe(before[1]);
    expect(after[2]).not.toBe(before[2]);
    expect(after).toEqual(groupItems([...first, assistant(3, "tail")]));
    expect(group([...first, tail])).toBe(after);
  });
  it("joins assistant text until a call, then lists the calls as rows", () => {
    const blocks = groupItems([
      assistant(1, "one"),
      assistant(2, "two", { tool: "a" }, { tool: "b" }),
      assistant(3, "three"),
      system(4),
      assistant(5, "four"),
    ]);
    expect(blocks).toEqual([
      {
        kind: "assistant",
        items: [
          { kind: "text", text: "one" },
          { kind: "text", text: "two" },
          { kind: "tool", pair_id: "a" },
          { kind: "tool", pair_id: "b" },
        ],
      },
      { kind: "tool", pair_id: "a" },
      { kind: "tool", pair_id: "b" },
      { kind: "assistant", items: [{ kind: "text", text: "three" }] },
      { kind: "system", subtype: "note", text: "note", is_meta: false },
      { kind: "assistant", items: [{ kind: "text", text: "four" }] },
    ]);
  });

  it("carries reply times across tools and streamed batches, including missing timestamps", () => {
    const group = createItemGrouper();
    const time = "2026-12-30T17:11:22Z";
    const initial = [{ ...assistant(1, "one", { tool: "a" }), timestamp: time }, system(2)];
    group(initial);
    const reply = { ...assistant(3, "two"), timestamp: "2026-12-30T17:12:00Z" };
    const updated = [...initial, reply];
    expect(group(updated).at(-1)).toMatchObject({ items: [{ previousTimestamp: time }] });
    const next = [...updated, assistant(4, "no time"), { ...reply, offset: 5 }];
    expect(group(next)).toEqual(groupItems(next));
    expect(group(next).at(-1)).toMatchObject({ items: [{ previousTimestamp: time }, {}, { previousTimestamp: undefined }] });
  });

  it("leaves out a block that only made calls", () => {
    expect(groupItems([assistant(1, { tool: "a" })])).toEqual([{ kind: "tool", pair_id: "a" }]);
  });

  it("retains a mixed event's blocks when the next streamed event arrives", () => {
    const group = createItemGrouper();
    const mixed: TimelineItem = { offset: 1, kind: "assistant", items: [
      { kind: "text", text: "starting" },
      { kind: "tool", pair_id: "a" },
      { kind: "thinking", text: "next step" },
    ] };
    const first = group([mixed]);
    expect(first.map((block) => block.kind)).toEqual(["assistant", "tool", "assistant"]);
    const next = group([mixed, assistant(2, "reply")]);
    expect(next).toHaveLength(4);
    first.forEach((block, index) => expect(next[index]).toBe(block));
  });
});
