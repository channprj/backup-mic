import { useId, useState } from "react";
import { CircleAlertIcon } from "lucide-react";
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
import { Field, FieldContent, FieldDescription, FieldLabel, FieldTitle } from "@/components/ui/field";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { Spinner } from "@/components/ui/spinner";
import type { AppSnapshot, FolderChange, FolderChangeAnswer, Storage } from "./contracts";
import { FailureAlert } from "./FailureAlert";
import { formatBytes, type ActionError } from "./format";

interface FolderChangeDialogProps {
  snapshot: AppSnapshot;
  busy: boolean;
  failure: ActionError | null;
  /** Resolves to whether the app could answer; whether the folder changed is in the snapshot. */
  onConfirm: (answer: FolderChangeAnswer) => Promise<boolean>;
  onCancel: () => void;
}

/** Asks what happens to the recordings a newly picked backup folder does not have. */
export function FolderChangeDialog({
  snapshot,
  busy,
  failure,
  onConfirm,
  onCancel,
}: FolderChangeDialogProps) {
  const open = snapshot.folder_change !== null;
  // The dialog fades out after the question is settled, and it keeps its text while it does.
  const [shown, setShown] = useState(snapshot);
  if (open && snapshot !== shown) setShown(snapshot);
  // What failed before the question was asked is about something else.
  const [answered, setAnswered] = useState(false);
  if (!open && answered) setAnswered(false);

  function cancel() {
    setAnswered(true);
    onCancel();
  }

  return (
    <AlertDialog open={open} onOpenChange={(next) => !next && !busy && cancel()}>
      <AlertDialogContent className="max-h-[calc(100dvh-2rem)] overflow-y-auto">
        {shown.folder_change ? (
          // Another folder is another question, so its answer starts over.
          <FolderChangeForm
            key={shown.folder_change.destination_display}
            change={shown.folder_change}
            open={open}
            currentStatus={shown.storage?.status}
            busy={busy}
            failure={answered ? failure : null}
            onConfirm={(answer) => {
              setAnswered(true);
              return onConfirm(answer);
            }}
          />
        ) : null}
      </AlertDialogContent>
    </AlertDialog>
  );
}

function FolderChangeForm({
  change,
  open,
  currentStatus,
  busy,
  failure,
  onConfirm,
}: Pick<FolderChangeDialogProps, "busy" | "failure" | "onConfirm"> & {
  change: FolderChange;
  open: boolean;
  currentStatus: Storage["status"] | undefined;
}) {
  const id = useId();
  const [answer, setAnswer] = useState<FolderChangeAnswer>("new_only");
  const [checked, setChecked] = useState(false);
  const count = (value: number) => `${value.toLocaleString("ko-KR")}개`;

  async function confirm() {
    if (busy || !open) return;
    setChecked((await onConfirm(answer)) && answer === "check_again");
  }

  const choices: Array<{ value: FolderChangeAnswer; label: string; detail: string }> = [
    currentStatus === "folder_missing"
      ? {
          value: "new_only",
          label: "이 폴더에 새로 백업",
          detail: "이전 폴더가 없으므로 녹음기에 남은 녹음은 여기에 다시 백업합니다.",
        }
      : {
          value: "new_only",
          label: "새 녹음부터 여기에",
          detail:
            currentStatus === "available"
              ? "기존 녹음은 지금 폴더에 그대로 둡니다."
              : "기존 녹음은 이전 폴더에 있는 것으로 기억합니다.",
        },
    {
      value: "check_again",
      label: "이미 옮겼어요",
      detail: checked
        ? `아직 ${count(change.missing_count)}가 없습니다. 모두 옮긴 뒤 다시 확인해 주세요.`
        : "새 폴더에 모두 있는지 다시 확인합니다.",
    },
  ];

  return (
    <>
      <AlertDialogHeader>
        <AlertDialogTitle>백업 폴더를 바꿀까요?</AlertDialogTitle>
        <AlertDialogDescription className="tabular-nums">
          지금 폴더의 녹음 {count(change.recording_count)}({formatBytes(change.recording_bytes)}) 중{" "}
          {count(change.missing_count)}가 새 폴더에 없습니다.
        </AlertDialogDescription>
      </AlertDialogHeader>
      <div className="flex flex-col gap-0.5 rounded-lg bg-foreground/5 px-3.5 py-2.5">
        <span className="text-xs text-muted-foreground">새 폴더</span>
        <span className="select-text">{change.destination_display}</span>
      </div>
      <RadioGroup
        className="gap-2"
        aria-label="기존 녹음"
        value={answer}
        onValueChange={(value) => setAnswer(value as FolderChangeAnswer)}
      >
        {choices.map(({ value, label, detail }) => (
          <FieldLabel key={value} htmlFor={`${id}-${value}`} className="transition-colors">
            <Field orientation="horizontal" className="px-3.5 py-2.5!">
              <RadioGroupItem
                id={`${id}-${value}`}
                value={value}
                aria-label={label}
                aria-describedby={`${id}-${value}-detail`}
              />
              <FieldContent className="gap-0.5">
                <FieldTitle>{label}</FieldTitle>
                <FieldDescription
                  id={`${id}-${value}-detail`}
                  role={value === "check_again" ? "status" : undefined}
                  className={
                    checked && value === "check_again"
                      ? "flex items-start gap-1.5 text-warning tabular-nums"
                      : undefined
                  }
                >
                  {checked && value === "check_again" ? (
                    <CircleAlertIcon className="mt-px size-3.5 shrink-0" aria-hidden="true" />
                  ) : null}
                  {detail}
                </FieldDescription>
              </FieldContent>
            </Field>
          </FieldLabel>
        ))}
      </RadioGroup>
      {failure ? <FailureAlert failure={failure} /> : null}
      <AlertDialogFooter>
        <AlertDialogCancel disabled={busy}>취소</AlertDialogCancel>
        {/* It stays enabled while busy: the answer may keep the dialog open, and a disabled button
            would have lost the keyboard focus by then. */}
        <AlertDialogAction
          aria-busy={busy}
          onClick={(event) => {
            event.preventDefault();
            void confirm();
          }}
        >
          {/* The spinner covers the label, so the buttons keep their size and place. */}
          {busy ? (
            <span className="absolute">
              <Spinner />
            </span>
          ) : null}
          <span className={busy ? "opacity-0" : undefined}>바꾸기</span>
        </AlertDialogAction>
      </AlertDialogFooter>
    </>
  );
}
