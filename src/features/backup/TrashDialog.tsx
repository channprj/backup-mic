import { useState } from "react";
import { CircleAlertIcon, Trash2Icon } from "lucide-react";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Spinner } from "@/components/ui/spinner";
import { enter } from "@/lib/utils";
import type { TrashProposalSummary } from "./contracts";
import { formatBytes } from "./format";
import { Fact } from "./PopoverStatus";

interface TrashDialogProps {
  proposal: TrashProposalSummary | null;
  busy: boolean;
  error: string | null;
  onOpenChange: (open: boolean) => void;
  onConfirm: (proposalId: string) => Promise<void>;
}

export function TrashDialog({ proposal, busy, error, onOpenChange, onConfirm }: TrashDialogProps) {
  // The dialog fades out after the proposal is gone, and it keeps its text while it does.
  const [shown, setShown] = useState(proposal);
  if (proposal && proposal !== shown) setShown(proposal);

  return (
    <AlertDialog open={proposal !== null} onOpenChange={onOpenChange}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>{shown?.source_label} 원본을 휴지통으로 이동할까요?</AlertDialogTitle>
          <AlertDialogDescription>
            이동하기 직전에 녹음기와 백업 결과 전체가 그대로인지 다시 검사합니다. 하나라도 달라지면
            이동하지 않으며, 휴지통이 비워지기 전에는 복구할 수 있습니다.
          </AlertDialogDescription>
        </AlertDialogHeader>
        {shown ? (
          <dl
            className="grid grid-cols-3 gap-3 rounded-lg bg-foreground/5 px-3.5 py-3"
            aria-label="휴지통 이동 대상"
          >
            <Fact label="세션" value={`${shown.session_count}개 세션`} />
            <Fact label="녹음" value={`${shown.file_count}개 파일`} />
            <Fact label="원본 용량" value={formatBytes(shown.byte_count)} />
          </dl>
        ) : null}
        {error ? (
          <Alert variant="destructive" className={enter}>
            <CircleAlertIcon aria-hidden="true" />
            <AlertDescription className="text-foreground">{error}</AlertDescription>
          </Alert>
        ) : null}
        <AlertDialogFooter>
          <AlertDialogCancel disabled={busy}>원본 유지</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            disabled={busy || !proposal}
            onClick={(event) => {
              event.preventDefault();
              if (proposal) void onConfirm(proposal.proposal_id);
            }}
          >
            {busy ? <Spinner /> : <Trash2Icon />}
            검증 후 휴지통으로 이동
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
