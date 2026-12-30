import type { ReactNode } from "react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Spinner } from "@/components/ui/spinner";
import { FailureAlert } from "./FailureAlert";
import type { ActionError } from "./format";

/**
 * A form that opens over the settings window.
 *
 * What the user typed is only lost on purpose: a click outside does not close it, and nothing
 * closes it while a save is running. The answer to a footer button is shown right above it, so it
 * is seen however far the fields are scrolled.
 */
export function EditorDialog({
  open,
  title,
  description,
  busy,
  notice,
  failure,
  onOpenLogs,
  submitLabel,
  submitDisabled = false,
  extraAction,
  onClose,
  onSubmit,
  children,
}: {
  open: boolean;
  title: string;
  description: ReactNode;
  busy: boolean;
  notice?: ReactNode;
  failure?: ActionError | null;
  onOpenLogs?: () => void;
  submitLabel: string;
  submitDisabled?: boolean;
  extraAction?: ReactNode;
  onClose: () => void;
  onSubmit: () => void;
  children: ReactNode;
}) {
  // The form stays on screen while it fades out, and a second click there would submit it again.
  const locked = busy || !open;
  return (
    <Dialog open={open} onOpenChange={(next) => !next && !busy && onClose()}>
      <DialogContent
        showCloseButton={false}
        className="flex max-h-[calc(100dvh-2rem)] flex-col gap-0 overflow-hidden p-0"
        onInteractOutside={(event) => event.preventDefault()}
      >
        <form
          className="contents"
          noValidate
          onSubmit={(event) => {
            event.preventDefault();
            if (!locked) onSubmit();
          }}
        >
          <DialogHeader className="border-b px-5 py-4">
            <DialogTitle>{title}</DialogTitle>
            <DialogDescription className="text-xs">{description}</DialogDescription>
          </DialogHeader>
          <div className="flex min-h-0 flex-1 flex-col gap-5 overflow-y-auto overscroll-contain px-5 py-4">
            {children}
          </div>
          {notice || failure ? (
            <div className="flex flex-col gap-2 border-t px-5 py-3">
              {failure ? <FailureAlert failure={failure} onOpenLogs={onOpenLogs} /> : null}
              {notice}
            </div>
          ) : null}
          <DialogFooter className="border-t px-5 py-3">
            {extraAction ? <div className="mr-auto">{extraAction}</div> : null}
            <Button type="button" variant="outline" disabled={locked} onClick={onClose}>
              취소
            </Button>
            <Button type="submit" disabled={locked || submitDisabled}>
              {busy ? <Spinner /> : null}
              {submitLabel}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
