import { useState } from "react";
import { PlayIcon, SquareIcon } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Progress } from "@/components/ui/progress";
import { Skeleton } from "@/components/ui/skeleton";
import { Spinner } from "@/components/ui/spinner";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import { enter } from "@/lib/utils";
import { SnapshotUnavailable } from "../backup/FailureAlert";
import { errorCopy, formatTime } from "../backup/format";
import {
  SettingField,
  SettingRow,
  SettingsPane,
  SettingsSection,
} from "../backup/SettingsControls";
import { transcriptionClient, type TranscriptionActions } from "./client";
import type { TranscriptFormats, TranscriptionSnapshot, WhisperOptions } from "./contracts";
import { DictionarySection } from "./DictionarySection";
import { FolderSetting } from "./FolderSetting";
import { ModelSection } from "./ModelSection";
import { defaultWhisperOptions, formatChoices, jobSummary } from "./options";
import { TranslationSection } from "./TranslationSection";
import { useTranscriptionPersistence } from "./useTranscriptionPersistence";
import { useTranscriptionSnapshot } from "./useTranscriptionSnapshot";
import { WhisperOptionsSection } from "./WhisperOptionsSection";

/** Loads the transcription view for the settings window's transcribe tab. */
export function TranscriptionPanel() {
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

  return <TranscriptionView snapshot={snapshot} actions={transcriptionClient} />;
}

export function TranscriptionView({
  snapshot,
  actions,
}: {
  snapshot: TranscriptionSnapshot;
  actions: TranscriptionActions;
}) {
  const persistence = useTranscriptionPersistence(snapshot, actions);
  const { view, pending } = persistence;
  const optionsPending = pending.has("options");
  const [editingDictionary, setEditingDictionary] = useState(false);
  const failure =
    persistence.actionError ??
    (view.error
      ? { messageCode: view.error.message_code, ...errorCopy(view.error.message_code) }
      : null);

  return (
    <SettingsPane failure={editingDictionary ? null : failure}>
      <SettingsSection
        id="transcription-title"
        title="전사"
        description="백업한 녹음을 이 Mac의 Whisper로 전사합니다. 녹음은 외부로 보내지 않습니다."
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
          pending={optionsPending}
          onChange={(include) =>
            void persistence.saveOptions({ include_existing_recordings: include })
          }
        />
        <FormatsRow
          formats={view.formats}
          pending={optionsPending}
          onChange={(formats) => void persistence.saveOptions({ formats })}
        />
        <FolderSetting
          folder="output"
          label="전사 결과 폴더"
          description="백업 폴더와 같은 하위 폴더 구조로 저장합니다."
          display={view.output_directory_display}
          isDefault={view.output_directory_is_default}
          persistence={persistence}
        />
      </SettingsSection>

      <ModelSection persistence={persistence} />

      <DictionarySection
        enabled={view.dictionary_enabled}
        entries={view.dictionary}
        pending={pending.has("dictionary")}
        failure={persistence.actionError}
        onEditingChange={(editing) => {
          persistence.clearError();
          setEditingDictionary(editing);
        }}
        onSave={persistence.saveDictionary}
      />

      <TranslationSection
        translation={view.translation}
        pending={pending.has("translation")}
        onSave={(translation) => void persistence.saveTranslation(translation)}
      />

      <WhisperOptionsSection
        whisper={view.whisper}
        pending={optionsPending}
        onChange={(change: Partial<WhisperOptions>) =>
          void persistence.saveOptions({ whisper: { ...view.whisper, ...change } })
        }
        onReset={() => void persistence.saveOptions({ whisper: { ...defaultWhisperOptions } })}
      />
    </SettingsPane>
  );
}

function FormatsRow({
  formats,
  pending,
  onChange,
}: {
  formats: TranscriptFormats;
  pending: boolean;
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
        disabled={pending}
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
            <span className="font-semibold text-primary tabular-nums">{job.percent}%</span>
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
        <div className={`px-4 pb-3.5 ${enter}`}>
          <Progress value={job.percent} aria-label={`전사 진행률 ${job.percent}%`} />
        </div>
      ) : null}
    </div>
  );
}
