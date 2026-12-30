import { useRef } from "react";

/**
 * Puts keyboard focus back where it was when a dialog closes.
 *
 * Radix only does this for a dialog opened by its own trigger element, and here dialogs are opened
 * from state.
 */
export function useReturnFocus() {
  const opener = useRef<Element | null>(null);
  return {
    // Runs before focus moves into the dialog.
    onOpenAutoFocus: () => {
      opener.current = document.activeElement;
    },
    onCloseAutoFocus: (event: Event) => {
      event.preventDefault();
      if (opener.current instanceof HTMLElement) opener.current.focus();
    },
  };
}
