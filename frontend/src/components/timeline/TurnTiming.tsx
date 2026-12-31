import {
  FloatingPortal, autoUpdate, flip, offset, shift, useClick, useDismiss,
  useFloating, useFocus, useHover, useInteractions, useRole,
} from "@floating-ui/react";
import { createContext, useContext, useMemo, useRef, useState, type ReactNode, type RefObject } from "react";
import { Icon } from "../../icons";
import { Tooltip } from "../ui";
import type { Turn } from "./grouping";
import { previousReplyTime } from "./turnDetailCache";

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

const date = new Intl.DateTimeFormat(undefined, { dateStyle: "long" });
const localTime = new Intl.DateTimeFormat(undefined, {
  hour: "2-digit", minute: "2-digit", second: "2-digit", hourCycle: "h23", timeZoneName: "short",
});

const PinnedClock = createContext<RefObject<Element | null> | null>(null);

export function MessageClockGroup({ children }: { children: ReactNode }) {
  const pinned = useRef<Element | null>(null);
  return <PinnedClock.Provider value={pinned}>{children}</PinnedClock.Provider>;
}

interface MessageTimeProps {
  timestamp: string;
  start: string;
  previous?: string;
}

export function MessageTime(props: MessageTimeProps) {
  const value = Date.parse(props.timestamp);
  if (!Number.isFinite(value)) return null;
  return <MessageClock {...props} value={value} />;
}

function MessageClock({ timestamp, start, previous, value }: MessageTimeProps & { value: number }) {
  const [open, setOpen] = useState(false);
  const pinned = useContext(PinnedClock);
  const { refs, context, floatingStyles } = useFloating({
    open,
    onOpenChange(next, _event, reason) {
      // Moving down the gutter should leave a pinned message in place.
      if (next && reason === "hover" && pinned?.current?.isConnected) return;
      if (pinned && next && reason === "click") pinned.current = refs.domReference.current;
      if (pinned && !next && pinned.current === refs.domReference.current) pinned.current = null;
      setOpen(next);
    },
    placement: "bottom-start",
    strategy: "fixed",
    middleware: [offset({ mainAxis: 6, crossAxis: 14 }), flip({ padding: 8 }), shift({ padding: 8 })],
    whileElementsMounted: autoUpdate,
  });
  const hover = useHover(context, { mouseOnly: true, move: false, delay: { open: 150, close: 100 } });
  const click = useClick(context, { stickIfOpen: true });
  const focus = useFocus(context);
  const dismiss = useDismiss(context, { ancestorScroll: true });
  const role = useRole(context, { role: "tooltip" });
  const { getReferenceProps, getFloatingProps } = useInteractions([hover, click, focus, dismiss, role]);
  const elapsed = value - Date.parse(start);
  const gap = previous ? value - Date.parse(previous) : NaN;
  return (
    <>
      <button
        ref={refs.setReference}
        className="td__message-clock"
        type="button"
        aria-label="Message details"
        aria-expanded={open}
        {...getReferenceProps()}
      >
        <Icon name="clock" size={12} />
      </button>
      {open && (
        <FloatingPortal>
          <div
            ref={refs.setFloating}
            className="td__message-details"
            // eslint-disable-next-line local/no-inline-styles -- Floating UI positions the card beside its clock.
            style={floatingStyles}
            {...getFloatingProps()}
          >
            <time dateTime={timestamp}>
              <strong className="tabular">{localTime.format(value)}</strong>
              <span>{date.format(value)}</span>
            </time>
            <dl>
              {elapsed >= 0 && <><dt>Since turn started</dt><dd>{duration(elapsed)}</dd></>}
              {gap >= 0 && <><dt>Since previous message</dt><dd>{duration(gap)}</dd></>}
              <dt>Message type</dt><dd>Assistant</dd>
            </dl>
          </div>
        </FloatingPortal>
      )}
    </>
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
  const lastReply = useMemo(() => previousReplyTime(turn.items), [turn.items]);

  return (
    <div className="td__timing tabular">
      <HeaderTime label="Started" timestamp={turn.start_timestamp} />
      {turn.duration_ms > 0 && <span>Duration <span>{duration(turn.duration_ms)}</span></span>}
      {lastReply && <HeaderTime label="Last reply" timestamp={lastReply} />}
    </div>
  );
}
