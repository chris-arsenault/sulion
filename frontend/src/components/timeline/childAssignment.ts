import type { TimelineToolPair } from "../../api/types";

export function isChildAssignment(pair: TimelineToolPair) {
  return (pair.operation_type ?? pair.name) === "task" || !!pair.subagent;
}

export function assignmentTitle(pair: TimelineToolPair): string {
  const input = pair.input as Record<string, unknown> | null;
  for (const name of [input?.task_name, input?.description, pair.subagent?.title, input?.agent]) {
    if (typeof name === "string" && name.trim()) return name;
  }
  return pair.id;
}

export function childActivity(pair: TimelineToolPair): string {
  const child = pair.subagent;
  if (!child) return "Child telemetry unavailable";
  return child.latest_operation ?? `${child.event_count} child events`;
}
