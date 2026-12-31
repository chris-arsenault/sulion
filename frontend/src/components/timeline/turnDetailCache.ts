import type { TimelineAssistantItem, TimelineChunk, TimelineItem } from "../../api/types";

/** A rendered block of a turn: an item, or the row of one tool call. */
export type AssistantPart = TimelineAssistantItem & { timestamp?: string; previousTimestamp?: string };
export type TurnBlock =
  | (Exclude<TimelineChunk, { kind: "assistant" }> & { timestamp?: string })
  | { kind: "assistant"; items: AssistantPart[] }
  | { kind: "tool"; pair_id: string };

const blockKeys = new WeakMap<TurnBlock, string>();
const MAX_ASSISTANT_ITEMS = 64;
export function blockKey(index: number, block: TurnBlock): string {
  return block.kind === "tool" ? `tool:${block.pair_id}` : blockKeys.get(block) ?? `block:${index}`;
}

/** Retain closed blocks when immutable items append. Only the trailing,
 * unfinished assistant block can join the next batch. */
export function createItemGrouper() {
  let previous: TimelineItem[] = [];
  let blocks: TurnBlock[] = [];
  let tailStart = 0;
  let tailBlock = 0;
  return (items: TimelineItem[]): TurnBlock[] => {
    if (items === previous) return blocks;
    const append = items.length >= previous.length && previous.every((item, i) => items[i] === item);
    if (append && items.length === previous.length) return blocks;
    const start = append ? tailStart : 0;
    const prefix = append ? blocks.slice(0, tailBlock) : [];
    const next = groupItemsWithTail(items.slice(start), previousReplyTime(items, start));
    blocks = [...prefix, ...next.blocks];
    tailStart = start + next.tailStart;
    tailBlock = blocks.length - (tailStart < items.length ? 1 : 0);
    previous = items;
    return blocks;
  };
}

export function groupItems(items: TimelineItem[]): TurnBlock[] {
  return groupItemsWithTail(items).blocks;
}

/** An appended block can follow any number of tools or thinking events. */
export function previousReplyTime(items: TimelineItem[], start = items.length) {
  for (let i = start - 1; i >= 0; i--) {
    const item = items[i];
    if (item.kind === "assistant" && item.items.some((entry) => entry.kind === "text")) {
      return item.timestamp;
    }
  }
}

/** Group consecutive prose, closing it at tool calls and at the event limit. */
function groupItemsWithTail(items: TimelineItem[], previousTimestamp?: string) {
  const blocks: TurnBlock[] = [];
  let parts: AssistantPart[] = [];
  let calls: string[] = [];
  let openKey = "";
  let openStart = 0;
  let openCount = 0;
  const close = () => {
    if (parts.length > calls.length) {
      const block = { kind: "assistant", items: parts } as const;
      blockKeys.set(block, openKey);
      blocks.push(block);
    }
    for (const pair_id of calls) blocks.push({ kind: "tool", pair_id });
    parts = [];
    calls = [];
    openCount = 0;
  };
  for (const [index, item] of items.entries()) {
    if (item.kind !== "assistant") {
      close();
      const { offset: _offset, ...chunk } = item;
      blockKeys.set(chunk, `item:${_offset}`);
      blocks.push(chunk);
      continue;
    }
    const entries = item.thinking?.length
      ? [...item.thinking.map((text) => ({ kind: "thinking" as const, text })), ...item.items]
      : item.items;
    let hadCalls = false;
    let firstText = true;
    for (const [partIndex, entry] of entries.entries()) {
      if (entry.kind !== "tool" && calls.length > 0) close();
      if (parts.length === 0) {
        openStart = index;
        openKey = `item:${item.offset}:${partIndex}`;
      }
      // Multiple text parts can belong to a single message.
      if (entry.kind === "text" && firstText) {
        parts.push({ ...entry, timestamp: item.timestamp, previousTimestamp });
        previousTimestamp = item.timestamp;
        firstText = false;
      } else {
        parts.push(entry);
      }
      if (entry.kind === "tool") {
        calls.push(entry.pair_id);
        hadCalls = true;
      }
    }
    openCount += 1;
    if (hadCalls || openCount >= MAX_ASSISTANT_ITEMS) close();
  }
  const tailStart = parts.length > 0 ? openStart : items.length;
  close();
  return { blocks, tailStart };
}
