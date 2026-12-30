import { useEffect, useRef, useState } from "react";
import { CircleAlertIcon, Trash2Icon } from "lucide-react";
import googleMark from "@/assets/google-g.png";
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
import { Button } from "@/components/ui/button";
import { Field, FieldDescription, FieldError, FieldLabel } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Spinner } from "@/components/ui/spinner";
import { FoldedRows, SettingField } from "../backup/SettingsControls";
import { serverKeyPattern } from "./contracts";
import type { useTranscriptionPersistence } from "./useTranscriptionPersistence";

/** The colors Google's sign-in branding guidelines set for a light and a dark button. */
const googleButton =
  "border-[#747775] bg-white text-[#1f1f1f] hover:bg-[#f2f2f2] hover:text-[#1f1f1f] dark:border-[#8e918f] dark:bg-[#131314] dark:text-[#e3e3e3] dark:hover:bg-[#2a2a2c] dark:hover:text-[#e3e3e3]";

/** The Mac's connection to the transcription server: signing in, or a key entered by hand. */
export function ServerConnection({
  persistence,
}: {
  persistence: ReturnType<typeof useTranscriptionPersistence>;
}) {
  const { server_model, selected_model } = persistence.view;
  const { host, key: keyState, account, signing_in: signingIn } = server_model;
  const pending = persistence.pending.has("server_key");
  const connected = keyState === "saved" && !signingIn;
  const [draft, setDraft] = useState("");
  const [malformed, setMalformed] = useState(false);
  const [replacing, setReplacing] = useState(false);
  // What the confirmation is about stays while it fades out, when the connection is gone already.
  const [confirmation, setConfirmation] = useState({ open: false, account: false });
  const mainButton = useRef<HTMLButtonElement>(null);
  const replaceButton = useRef<HTMLButtonElement>(null);
  const moveFocus = useRef(false);

  // The pressed control is disabled or gone while its command runs, and focus would go with it.
  // Only then: a change reported by the queue must not take focus from what the user is doing.
  useEffect(() => {
    if (!moveFocus.current || pending) return;
    moveFocus.current = false;
    (replaceButton.current ?? mainButton.current)?.focus();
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

  function press() {
    if (connected) {
      setConfirmation({ open: true, account: account !== null });
      return;
    }
    moveFocus.current = true;
    void (signingIn ? persistence.cancelServerSignIn() : persistence.signInToServer());
  }

  const status = signingIn
    ? { label: "브라우저에서 로그인을 마쳐 주세요", description: "로그인을 마치면 바로 연결합니다." }
    : connected
      ? account
        ? { label: account, description: `${host}에 연결되어 있습니다.` }
        : { label: "API 키", description: "이 Mac의 키체인에 저장되어 있습니다." }
      : keyState === "rejected"
        ? {
            label: "다시 로그인해 주세요",
            description: (
              <span className="flex items-start gap-1.5 text-warning">
                <CircleAlertIcon className="mt-px size-3.5 shrink-0" aria-hidden="true" />
                서버가 저장된 키를 거부했습니다.
              </span>
            ),
          }
        : {
            label: "로그인이 필요합니다",
            description: "로그인하면 녹음을 서버로 보냅니다.",
          };

  const form = (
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
  );

  // Indented to line up with the name of the model it belongs to.
  return (
    <div className="divide-y pl-7">
      <div aria-live="polite">
        <SettingField {...status}>
          {connected && !account && !replacing ? (
            <Button
              ref={replaceButton}
              variant="outline"
              aria-label="API 키 교체"
              disabled={pending}
              onClick={() => setReplacing(true)}
            >
              교체
            </Button>
          ) : null}
          {/* One button for every state, so that it keeps the keyboard focus when a sign-in ends. */}
          <Button
            ref={mainButton}
            variant={connected && !account ? "ghost" : "outline"}
            className={connected || signingIn ? undefined : googleButton}
            aria-label={
              signingIn ? "로그인 취소" : connected && !account ? "API 키 삭제" : undefined
            }
            disabled={pending}
            onClick={(event) => {
              // The second click of a double click would answer the state the first one led to.
              if (event.detail < 2) press();
            }}
          >
            {pending ? <Spinner /> : null}
            {signingIn ? (
              "취소"
            ) : connected ? (
              account ? (
                "연결 해제"
              ) : (
                <>
                  {pending ? null : <Trash2Icon />}
                  삭제
                </>
              )
            ) : (
              <>
                {pending ? null : <img src={googleMark} alt="" className="size-4" />}
                Google 계정으로 로그인
              </>
            )}
          </Button>
        </SettingField>
      </div>
      {replacing ? (
        form
      ) : keyState !== "saved" || draft !== "" ? (
        // A key being typed stays in view while the old one is tried again.
        <FoldedRows label="API 키 직접 입력">{form}</FoldedRows>
      ) : null}

      <AlertDialog
        open={confirmation.open}
        onOpenChange={(open) => setConfirmation((current) => ({ ...current, open }))}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              {confirmation.account ? "서버 연결을 해제할까요?" : "API 키를 삭제할까요?"}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {confirmation.account
                ? "이 Mac에서 연결 정보를 지우고 서버에서도 없앱니다."
                : "이 Mac의 키체인에서 키를 지웁니다."}
              {selected_model.source === "server"
                ? " 다시 연결하거나 다른 모델을 고를 때까지 전사가 멈춥니다."
                : null}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>취소</AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              onClick={() => {
                moveFocus.current = true;
                void persistence.disconnectServer();
              }}
            >
              {confirmation.account ? "연결 해제" : "키 삭제"}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
