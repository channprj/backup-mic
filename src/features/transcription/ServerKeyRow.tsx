import { useEffect, useRef, useState } from "react";
import { Trash2Icon } from "lucide-react";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  AlertDialogTrigger,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { Field, FieldDescription, FieldError, FieldLabel } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Spinner } from "@/components/ui/spinner";
import { enter } from "@/lib/utils";
import { SettingField, SettingNote } from "../backup/SettingsControls";
import { serverKeyPattern } from "./contracts";
import type { useTranscriptionPersistence } from "./useTranscriptionPersistence";

/** The server's API key: whether one is saved, and the ways to enter, replace, or delete it. */
export function ServerKeyRow({
  persistence,
}: {
  persistence: ReturnType<typeof useTranscriptionPersistence>;
}) {
  const { host, key: keyState } = persistence.view.server_model;
  const pending = persistence.pending.has("server_key");
  const [draft, setDraft] = useState("");
  const [malformed, setMalformed] = useState(false);
  const [replacing, setReplacing] = useState(false);
  const replaceButton = useRef<HTMLButtonElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const moveFocus = useRef(false);

  // The control that was pressed leaves with its row, and focus would go with it. Only then: a
  // refusal reported by the queue must not take focus from whatever the user is doing.
  useEffect(() => {
    if (!moveFocus.current || pending) return;
    moveFocus.current = false;
    (replaceButton.current ?? input.current)?.focus();
  });

  function closeForm() {
    setDraft("");
    setMalformed(false);
    setReplacing(false);
    moveFocus.current = true;
  }

  async function save() {
    const key = draft.trim();
    if (!serverKeyPattern.test(key)) {
      setMalformed(true);
    } else if (await persistence.saveServerKey(key)) {
      closeForm();
    }
  }

  // Indented to line up with the name of the model it belongs to. A key being typed stays in view
  // while the old one is tried again.
  if (keyState === "saved" && !replacing && draft === "") {
    return (
      <div className={`pl-7 ${enter}`}>
        <SettingField label="API 키" description="이 Mac의 키체인에 저장되어 있습니다.">
          <Button
            ref={replaceButton}
            variant="outline"
            size="sm"
            aria-label="API 키 교체"
            disabled={pending}
            onClick={() => setReplacing(true)}
          >
            교체
          </Button>
          <AlertDialog>
            <AlertDialogTrigger asChild>
              <Button variant="ghost" size="sm" aria-label="API 키 삭제" disabled={pending}>
                {pending ? <Spinner /> : <Trash2Icon />}
                삭제
              </Button>
            </AlertDialogTrigger>
            <AlertDialogContent>
              <AlertDialogHeader>
                <AlertDialogTitle>API 키를 삭제할까요?</AlertDialogTitle>
                <AlertDialogDescription>
                  이 Mac의 키체인에서 키를 지웁니다. 새 키를 저장하거나 Whisper 모델을 고를 때까지
                  전사가 멈춥니다.
                </AlertDialogDescription>
              </AlertDialogHeader>
              <AlertDialogFooter>
                <AlertDialogCancel>취소</AlertDialogCancel>
                <AlertDialogAction
                  variant="destructive"
                  onClick={() => {
                    moveFocus.current = true;
                    void persistence.deleteServerKey();
                  }}
                >
                  키 삭제
                </AlertDialogAction>
              </AlertDialogFooter>
            </AlertDialogContent>
          </AlertDialog>
        </SettingField>
      </div>
    );
  }

  return (
    <div className={`pl-7 ${enter}`}>
      {keyState === "rejected" ? (
        <SettingNote tone="warning">
          서버가 키를 거부했습니다. {host}에서 확인하고 새 키를 저장해 주세요.
        </SettingNote>
      ) : null}
      <form
        noValidate
        onSubmit={(event) => {
          event.preventDefault();
          void save();
        }}
      >
        <Field className="gap-2 px-4 py-3">
          <FieldLabel htmlFor="server-key">{replacing ? "새 API 키" : "API 키"}</FieldLabel>
          <div className="flex items-center gap-2">
            <Input
              ref={input}
              id="server-key"
              type="password"
              autoComplete="off"
              autoFocus={replacing}
              aria-describedby="server-key-description"
              aria-invalid={malformed}
              readOnly={pending}
              value={draft}
              onChange={(event) => {
                setDraft(event.currentTarget.value);
                setMalformed(false);
              }}
            />
            {keyState === "saved" ? (
              <Button
                type="button"
                variant="ghost"
                disabled={pending}
                onClick={() => {
                  closeForm();
                  persistence.clearError();
                }}
              >
                취소
              </Button>
            ) : null}
            <Button type="submit" disabled={pending || draft.trim() === ""}>
              {pending ? <Spinner /> : null}
              {pending ? "확인 중" : "저장"}
            </Button>
          </div>
          {malformed ? (
            <FieldError id="server-key-description">
              API 키 형식이 아닙니다. 키를 처음부터 끝까지 다시 복사해 붙여 넣어 주세요.
            </FieldError>
          ) : (
            <FieldDescription id="server-key-description">
              {host}에서 만든 키입니다. 이 Mac의 키체인에만 저장합니다.
            </FieldDescription>
          )}
        </Field>
      </form>
    </div>
  );
}
