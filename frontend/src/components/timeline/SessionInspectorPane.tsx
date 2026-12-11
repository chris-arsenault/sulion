// Ticket #28. Shows the selected turn's full detail in a pane to the
// right of the timeline list. On narrow viewports it renders as an
// overlay modal instead (driven by a useMediaQuery hook in the parent
// TimelinePane).

import { useRef } from "react";
import { createPortal } from "react-dom";

import type { ToolPair, Turn } from "./grouping";
import { Icon } from "../../icons";
import { MODAL_DISMISS_KEYS, useModalDismiss } from "../ui/useModalDismiss";
import type { FileLinkTarget } from "./markdownLinks";
import { TurnDetail } from "./TurnDetail";
import "./SessionInspectorPane.css";

interface Props {
  turn: Turn | null;
  loading?: boolean;
  showThinking: boolean;
  /** Render flag from the hidden "user" speaker chip: the prompt body
   * is replaced with a "hidden by filter" label, never mistaken for an
   * orphan turn. */
  hideUserPrompt?: boolean;
  onOpenSubagent?: (pair: ToolPair) => void;
  /** Reads the turn's current digest for "copy as markdown". */
  loadMarkdown?: () => Promise<string>;
  /** When true, render as a full-screen overlay modal with a backdrop;
   * when false, render as an inline pane. */
  asOverlay: boolean;
  onClose?: () => void;
  /** Optional: id of the tool call to focus within the selected turn.
   * TurnDetail expands that tool, collapses siblings, and marks it. */
  focusPairId?: string | null;
  /** Changes on every focus request so rebases can fire. */
  focusKey?: string | null;
  /** Repo the turn's relative markdown links open files from. */
  fileTarget?: FileLinkTarget | null;
}

export function SessionInspectorPane({
  turn,
  loading = false,
  showThinking,
  hideUserPrompt = false,
  onOpenSubagent,
  loadMarkdown,
  asOverlay,
  onClose,
  focusPairId,
  focusKey,
  fileTarget = null,
}: Props) {
  const dialogRef = useRef<HTMLDivElement>(null);
  useModalDismiss(dialogRef, asOverlay && (turn || loading) ? onClose : undefined);

  const body = turn ? (
    <TurnDetail
      turn={turn}
      showThinking={showThinking}
      hideUserPrompt={hideUserPrompt}
      onOpenSubagent={onOpenSubagent}
      loadMarkdown={loadMarkdown}
      focusPairId={focusPairId ?? null}
      focusKey={focusKey ?? null}
      fileTarget={fileTarget}
    />
  ) : loading ? (
    <div className="sip__empty">
      <p>Loading turn detail...</p>
    </div>
  ) : (
    <div className="sip__empty">
      <p>Select a turn from the timeline to see its detail here.</p>
    </div>
  );

  if (asOverlay) {
    // Only render the modal when a turn is selected. On narrow viewports
    // we use selection presence as the "is modal open" signal.
    if (!turn && !loading) return null;
    return createPortal(
      <div
        className="sip__overlay-backdrop"
        data-testid="inspector-overlay"
      >
        <button
          type="button"
          className="sip__overlay-dismiss"
          aria-label="Dismiss turn detail"
          onClick={onClose}
        />
        <div
          ref={dialogRef}
          className="sip__overlay-content"
          role="dialog"
          aria-modal="true"
        >
          <div className="sip__overlay-header">
            <span className="sip__overlay-title">Turn detail</span>
            <button
              type="button"
              className="sip__overlay-close"
              onClick={onClose}
              aria-label="Close turn detail"
              aria-keyshortcuts={onClose ? MODAL_DISMISS_KEYS : undefined}
            >
              <Icon name="x" size={14} />
            </button>
          </div>
          {body}
        </div>
      </div>,
      document.body,
    );
  }

  return (
    <aside className="sip" data-testid="inspector-pane">
      {body}
    </aside>
  );
}
