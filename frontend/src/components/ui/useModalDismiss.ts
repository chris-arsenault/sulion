import { useEffect, type RefObject } from "react";
import type { Maybe } from "../../lib/types";

export const MODAL_DISMISS_KEYS = "Control+Shift+X Meta+Shift+X";

function topModal() {
  let top: Maybe<HTMLElement>;
  let topLayer = -Infinity;

  for (const modal of document.querySelectorAll<HTMLElement>('[aria-modal="true"]')) {
    // Each dialog's backdrop owns its stacking level. DOM order breaks ties.
    const layer = Number(getComputedStyle(modal.parentElement!).zIndex) || 0;
    if (layer >= topLayer) {
      top = modal;
      topLayer = layer;
    }
  }

  return top;
}

export function useModalDismiss(
  surfaceRef: RefObject<HTMLDivElement | null>,
  onClose?: () => void,
) {
  useEffect(() => {
    if (!onClose) return;

    const onKey = (event: KeyboardEvent) => {
      if (
        event.isComposing ||
        !(event.ctrlKey || event.metaKey) ||
        event.altKey ||
        !event.shiftKey ||
        event.key.toLowerCase() !== "x"
      ) return;

      if (topModal() !== surfaceRef.current) return;

      // Consume the shortcut before a terminal hosted in the modal can see it.
      event.preventDefault();
      event.stopImmediatePropagation();
      if (!event.repeat) onClose();
    };

    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [surfaceRef, onClose]);
}
