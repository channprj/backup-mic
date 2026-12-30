import { CircleAlertIcon, FileTextIcon, RefreshCwIcon } from "lucide-react";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { enter } from "@/lib/utils";
import { errorCopy, type ActionError } from "./format";

/** A failure in plain words, with the code support needs and a way to the log. */
export function FailureAlert({
  failure,
  busy = false,
  onOpenLogs,
}: {
  failure: ActionError;
  busy?: boolean;
  /** Left out while there is no log to open. */
  onOpenLogs?: () => void;
}) {
  return (
    <Alert variant="destructive" className={enter}>
      <CircleAlertIcon aria-hidden="true" />
      <AlertTitle className="line-clamp-none">{failure.title}</AlertTitle>
      <AlertDescription>
        <p className="text-foreground">{failure.detail}</p>
        <p className="text-xs text-muted-foreground select-text">
          오류 코드: {failure.messageCode}
        </p>
        {onOpenLogs ? (
          <Button
            variant="outline"
            size="sm"
            className="mt-1.5 text-foreground"
            aria-label="오류 로그 열기"
            disabled={busy}
            onClick={onOpenLogs}
          >
            <FileTextIcon />
            로그 열기
          </Button>
        ) : null}
      </AlertDescription>
    </Alert>
  );
}

/** Shown in place of a screen whose state could not be loaded. */
export function SnapshotUnavailable({
  errorCode,
  onRetry,
}: {
  errorCode: string | null;
  onRetry: () => void;
}) {
  const messageCode = errorCode ?? "snapshot_unavailable";
  return (
    <>
      <FailureAlert failure={{ messageCode, ...errorCopy(messageCode) }} />
      <Button onClick={onRetry}>
        <RefreshCwIcon />
        다시 불러오기
      </Button>
    </>
  );
}
