import { useMemo } from "react";
import { Tooltip } from "../ui";
import type { Turn } from "./grouping";

const clock = new Intl.DateTimeFormat(undefined, {
  hour: "2-digit", minute: "2-digit", second: "2-digit", hourCycle: "h23",
});
const full = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "medium" });

function duration(ms: number): string {
  if (ms < 1000) return `${ms}ms`;
  if (ms < 59_950) return `${(ms / 1000).toFixed(1)}s`;
  const seconds = Math.round(ms / 1000);
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor(seconds / 60) % 60;
  return [
    hours && `${hours}h`,
    (hours || minutes) && `${minutes}m`,
    seconds % 60 && `${String(seconds % 60).padStart(2, "0")}s`,
  ].filter(Boolean).join(" ");
}

export function MessageTime({ timestamp, start }: { timestamp: string; start: string }) {
  const value = Date.parse(timestamp);
  if (!Number.isFinite(value)) return null;
  const elapsed = value - Date.parse(start);
  return (
    <time className="td__message-time tabular" dateTime={timestamp}>
      {clock.format(value)}{elapsed >= 0 && ` · +${duration(elapsed)}`}
    </time>
  );
}

function HeaderTime({ label, timestamp }: { label: string; timestamp: string }) {
  const value = Date.parse(timestamp);
  if (!Number.isFinite(value)) return null;
  return (
    <Tooltip label={full.format(value)}>
      <span>{label} <time dateTime={timestamp}>{clock.format(value)}</time></span>
    </Tooltip>
  );
}

export function TurnTiming({ turn }: { turn: Turn }) {
  const lastReply = useMemo(() => {
    for (let i = turn.items.length - 1; i >= 0; i--) {
      const item = turn.items[i];
      if (item.kind === "assistant" && item.items.some((part) => part.kind === "text")) {
        return item.timestamp;
      }
    }
  }, [turn.items]);

  return (
    <div className="td__timing tabular">
      <HeaderTime label="Started" timestamp={turn.start_timestamp} />
      {turn.duration_ms > 0 && <span>Duration <span>{duration(turn.duration_ms)}</span></span>}
      {lastReply && <HeaderTime label="Last reply" timestamp={lastReply} />}
    </div>
  );
}
