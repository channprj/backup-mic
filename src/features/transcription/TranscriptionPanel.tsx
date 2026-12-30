import { useState } from "react";
import { PlayIcon, SquareIcon } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Progress } from "@/components/ui/progress";
import { Skeleton } from "@/components/ui/skeleton";
import { Spinner } from "@/components/ui/spinner";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import { cn, enter } from "@/lib/utils";
import { SnapshotUnavailable } from "../backup/FailureAlert";
import { errorCopy, formatTime } from "../backup/format";
import {
  SettingChoiceRow,
  SettingField,
  SettingRow,
  SettingsPane,
  SettingsSection,
} from "../backup/SettingsControls";
import { transcriptionClient, type TranscriptionActions } from "./client";
import type { TranscriptFormats, TranscriptionSnapshot } from "./contracts";
import { DictionarySection } from "./DictionarySection";
import { FolderSetting } from "./FolderSetting";
import { ModelSection } from "./ModelSection";
import {
  formatChoices,
  isWhisper,
  jobSummary,
  languageChoices,
  modelLanguages,
} from "./options";
import { TranslationSection } from "./TranslationSection";
import { useTranscriptionPersistence, type RowState } from "./useTranscriptionPersistence";
import { useTranscriptionSnapshot } from "./useTranscriptionSnapshot";
import { WhisperOptionsSection } from "./WhisperOptionsSection";

/** Loads the transcription view for the settings window's transcribe tab. */
export function TranscriptionPanel({ onOpenLogs }: { onOpenLogs?: () => void }) {
  const { snapshot, loading, errorCode, refresh } = useTranscriptionSnapshot();

  if (loading) {
    return (
      <div className="flex flex-col gap-5 p-5" aria-busy="true">
        <Skeleton className="h-44 w-full rounded-xl" />
        <Skeleton className="h-64 w-full rounded-xl" />
      </div>
    );
  }

  if (!snapshot) {
    return (
      <div className="flex flex-col gap-4 p-5">
        <SnapshotUnavailable errorCode={errorCode} onRetry={() => void refresh()} />
      </div>
    );
  }

  return (
    <TranscriptionView snapshot={snapshot} actions={transcriptionClient} onOpenLogs={onOpenLogs} />
  );
}

export function TranscriptionView({
  snapshot,
  actions,
  onOpenLogs,
}: {
  snapshot: TranscriptionSnapshot;
  actions: TranscriptionActions;
  onOpenLogs?: () => void;
}) {
  const persistence = useTranscriptionPersistence(snapshot, actions);
  const { view, pending, rowState } = persistence;
  const [editingDictionary, setEditingDictionary] = useState(false);
  const onServer = view.selected_model.source === "server";
  const { language } = view.whisper;
  const languages = modelLanguages(view);
  const isSupported = (code: string) =>
    code === "auto" || languages === null || languages.includes(code);
  const failure =
    persistence.actionError ??
    (view.error
      ? { messageCode: view.error.message_code, ...errorCopy(view.error.message_code) }
      : null);

  return (
    <SettingsPane failure={editingDictionary ? null : failure} onOpenLogs={onOpenLogs}>
      <SettingsSection
        id="transcription-title"
        title="전사"
        description={
          onServer
            ? `백업한 녹음과 사전 단어를 ${view.server_model.host}로 보내 전사합니다. 전사를 끄면 보내지 않습니다.`
            : `백업한 녹음을 이 Mac의 ${isWhisper(view) ? "Whisper" : view.selected_model.label}로 전사합니다. 녹음은 외부로 보내지 않습니다.`
        }
      >
        <SettingRow
          id="transcription-enabled"
          label="백업 후 자동 전사"
          description="다른 작업을 방해하지 않도록 낮은 우선순위로 천천히 전사합니다."
          checked={view.enabled}
          pending={pending.has("enabled")}
          onChange={(enabled) => void persistence.setEnabled(enabled)}
        />
        <JobRow
          view={view}
          pending={pending.has("queue")}
          onRun={() => void persistence.transcribeNow()}
          onCancel={() => void persistence.cancelTranscription()}
        />
        <SettingRow
          id="transcription-existing"
          label="이전에 백업한 녹음도 전사"
          description="전사를 켜기 전에 백업된 녹음까지 오래된 순서로 전사합니다."
          checked={view.include_existing_recordings}
          {...rowState("options", "include_existing_recordings")}
          onChange={(include) =>
            void persistence.saveOptions({ include_existing_recordings: include })
          }
        />
        <SettingChoiceRow
          id="transcription-language"
          label="언어"
          description={
            !isSupported(language)
              ? `고른 언어(${languageChoices.find(({ value }) => value === language)?.label ?? language})는 이 모델이 지원하지 않아 자동으로 감지합니다.`
              : onServer
                ? "자동 감지는 서버가 녹음을 듣고 언어를 판단합니다."
                : view.selected_model.source === "cohere"
                  ? "자동 감지는 모델이 녹음을 들으며 언어를 판단합니다."
                  : "자동 감지는 녹음 앞부분으로 언어를 판단합니다."
          }
          value={isSupported(language) ? language : "auto"}
          choices={languageChoices.filter(({ value }) => isSupported(value))}
          {...rowState("options", "language")}
          onChange={(next) => void persistence.saveOptions({ whisper: { language: next } })}
        />
        <FormatsRow
          formats={view.formats}
          {...rowState("options", "formats")}
          onChange={(formats) => void persistence.saveOptions({ formats })}
        />
        <FolderSetting
          folder="output"
          label="전사 결과 폴더"
          description={
            view.output_directory_is_default
              ? "백업 폴더 안에 같은 하위 폴더 구조로 저장합니다."
              : "백업 폴더와 같은 하위 폴더 구조로 저장합니다."
          }
          display={view.output_directory_display}
          isDefault={view.output_directory_is_default}
          persistence={persistence}
        />
      </SettingsSection>

      <ModelSection persistence={persistence} />

      <DictionarySection
        enabled={view.dictionary_enabled}
        entries={view.dictionary}
        busy={pending.has("dictionary")}
        row={rowState("dictionary", "enabled")}
        failure={persistence.actionError}
        onOpenLogs={onOpenLogs}
        onEditingChange={(editing) => {
          persistence.clearError();
          setEditingDictionary(editing);
        }}
        onSave={persistence.saveDictionary}
      />

      <TranslationSection
        translation={view.translation}
        row={(field) => rowState("translation", field)}
        onSave={(change) => void persistence.saveTranslation(change)}
      />

      {isWhisper(view) ? (
        <WhisperOptionsSection
          whisper={view.whisper}
          row={(field) => rowState("options", field)}
          onChange={(whisper) => void persistence.saveOptions({ whisper })}
          onReset={() => void persistence.resetWhisperOptions()}
        />
      ) : null}
    </SettingsPane>
  );
}

function FormatsRow({
  formats,
  pending,
  disabled,
  onChange,
}: RowState & {
  formats: TranscriptFormats;
  onChange: (formats: TranscriptFormats) => void;
}) {
  return (
    <SettingField
      label="저장 형식"
      description="하나 이상 고르세요. 이미 있는 전사 파일은 덮어쓰지 않습니다."
      pending={pending}
    >
      <ToggleGroup
        type="multiple"
        variant="outline"
        aria-label="저장 형식"
        value={formatChoices.filter(({ key }) => formats[key]).map(({ key }) => key)}
        disabled={disabled}
        onValueChange={(keys) => {
          if (keys.length === 0) return;
          onChange({
            txt: keys.includes("txt"),
            srt: keys.includes("srt"),
            vtt: keys.includes("vtt"),
            json: keys.includes("json"),
          });
        }}
      >
        {formatChoices.map((choice) => (
          <ToggleGroupItem
            key={choice.key}
            value={choice.key}
            title={choice.description}
            aria-label={`${choice.label}: ${choice.description}`}
          >
            {choice.label}
          </ToggleGroupItem>
        ))}
      </ToggleGroup>
    </SettingField>
  );
}

function JobRow({
  view,
  pending,
  onRun,
  onCancel,
}: {
  view: TranscriptionSnapshot;
  pending: boolean;
  onRun: () => void;
  onCancel: () => void;
}) {
  const { job } = view;
  const transcribing = job.phase === "transcribing";
  // Decoding and loading the model come first and can take minutes on a busy Mac.
  const preparing = job.percent === 0;
  const lastCompleted = formatTime(job.last_completed_at);
  const waiting = transcribing ? Math.max(job.queued_count - 1, 0) : 0;
  const counts = [
    waiting > 0 ? `대기 ${waiting}개` : null,
    `완료 ${job.completed_count}개`,
    job.failed_count > 0 ? `실패 ${job.failed_count}개` : null,
    lastCompleted ? `마지막 완료 ${lastCompleted}` : null,
  ].filter(Boolean);
  return (
    <div aria-live="polite">
      <SettingField
        label={jobSummary(view)}
        description={<span className="tabular-nums">{counts.join(" · ")}</span>}
      >
        {transcribing ? (
          <>
            <span
              className={cn(
                "font-semibold tabular-nums",
                preparing ? "text-muted-foreground" : "text-primary",
              )}
              aria-live="off"
            >
              {preparing ? "준비 중" : `${job.percent}%`}
            </span>
            <Button variant="outline" aria-label="중단" disabled={pending} onClick={onCancel}>
              {pending ? <Spinner /> : <SquareIcon />}
              중단
            </Button>
          </>
        ) : (
          <Button variant="outline" disabled={pending || !view.enabled} onClick={onRun}>
            {pending ? <Spinner /> : <PlayIcon />}
            지금 전사
          </Button>
        )}
      </SettingField>
      {transcribing ? (
        <div className={`px-4 pb-3.5 ${enter}`} aria-live="off">
          <Progress value={preparing ? undefined : job.percent} aria-label="전사 진행률" />
        </div>
      ) : null}
    </div>
  );
}
