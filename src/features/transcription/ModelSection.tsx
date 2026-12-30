import { useState, type ReactNode } from "react";
import { CloudUploadIcon, DownloadIcon, FileUpIcon, LaptopIcon, SquareIcon } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Field, FieldContent, FieldDescription, FieldLabel } from "@/components/ui/field";
import { Progress } from "@/components/ui/progress";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { Spinner } from "@/components/ui/spinner";
import { errorCopy, formatBytes } from "../backup/format";
import { FoldedRows, SettingField, SettingsSection } from "../backup/SettingsControls";
import type { LocalModel, TranscriptionSnapshot, WhisperModel } from "./contracts";
import { FolderSetting } from "./FolderSetting";
import { cohereModelId, isWhisper, lightModelId, serverLanguages, suggestedModelId } from "./options";
import { ServerConnection } from "./ServerConnection";
import type { useTranscriptionPersistence } from "./useTranscriptionPersistence";

/** The radio value of a model file the user picked; catalog ids never contain a slash. */
const customModel = "custom/file";

const onThisMac = (
  <Badge variant="outline">
    <LaptopIcon aria-hidden="true" />
    이 Mac에서만
  </Badge>
);

/** What a model that runs on this Mac is good for, and what it needs before it can be used. */
function localModelDetail({ id, byte_count, languages, installed }: LocalModel) {
  if (byte_count === null && !installed) return errorCopy("bundled_model_unavailable").detail;
  return [
    byte_count === null ? "기본 모델 · 바로 사용" : null,
    id === cohereModelId ? "더 정확함" : null,
    `${languages.length}개 언어`,
    byte_count === null ? null : `${formatBytes(byte_count)}${installed ? "" : " 다운로드 필요"}`,
  ]
    .filter(Boolean)
    .join(" · ");
}

function whisperModelDetail(model: WhisperModel, selected: boolean) {
  return [
    "Whisper",
    formatBytes(model.byte_count),
    model.english_only ? "영어 전용" : "다국어",
    model.quantized ? "양자화" : null,
    selected && !model.installed ? "다운로드 필요" : null,
  ]
    .filter(Boolean)
    .join(" · ");
}

/**
 * Which model transcribes, where the recordings go for it, and what is on disk.
 *
 * Whisper has many sizes, so it stays folded until one of them is used. Then the ones that matter
 * are listed: the selected one, the two suggestions, and whatever is installed or on its way.
 */
export function ModelSection({
  persistence,
}: {
  persistence: ReturnType<typeof useTranscriptionPersistence>;
}) {
  const { view, pending } = persistence;
  const saving = pending.get("model");
  const selected = view.selected_model;
  const server = view.server_model;
  const whisperInUse = isWhisper(view);
  const inShortList = (model: WhisperModel) =>
    model.id === view.download?.model_id ||
    (whisperInUse &&
      (model.installed ||
        model.id === selected.id ||
        model.id === suggestedModelId ||
        model.id === lightModelId));
  // While every model is in view, choosing one must not move its row away from the pointer.
  const [heldList, setHeldList] = useState<ReadonlySet<string> | null>(null);
  const isListed = (model: WhisperModel) => heldList?.has(model.id) ?? inShortList(model);
  const others = view.models.filter((model) => !isListed(model));

  const download = (model: LocalModel | WhisperModel) => ({
    model,
    download: view.download,
    saving: saving === model.id,
    downloadPending: pending.get("download") ?? null,
    onDownload: () => void persistence.download(model.id),
    onCancel: () => void persistence.cancelDownload(),
  });
  const row = (model: WhisperModel) => {
    const isSelected = selected.source === "catalog" && selected.id === model.id;
    return (
      <ModelRow
        key={model.id}
        {...download(model)}
        selected={isSelected}
        badge={model.id === lightModelId ? "메모리 절약" : undefined}
        detail={whisperModelDetail(model, isSelected)}
      />
    );
  };

  const whisperFiles = (
    <>
      <SettingField
        label="모델 파일 직접 선택"
        description="이미 가지고 있는 whisper.cpp ggml 모델(.bin)을 사용합니다."
        pending={saving === "file"}
      >
        <Button
          variant="outline"
          disabled={saving !== undefined}
          onClick={() => void persistence.chooseCustomModel()}
        >
          <FileUpIcon />
          파일 선택…
        </Button>
      </SettingField>
      <FolderSetting
        folder="models"
        label="모델 폴더"
        description="내려받은 모델을 저장하고 찾는 폴더입니다."
        display={view.models_directory_display}
        isDefault={view.models_directory_is_default}
        locked={view.download !== null}
        persistence={persistence}
      />
    </>
  );

  return (
    <SettingsSection
      id="transcription-model-title"
      title="전사 모델"
      description="서버 모델만 녹음을 밖으로 보냅니다. 나머지는 이 Mac에서 전사할 때만 메모리에 올립니다."
    >
      <RadioGroup
        className="gap-0 divide-y"
        aria-label="전사 모델"
        value={
          saving && saving !== "file"
            ? saving
            : selected.source === "custom"
              ? customModel
              : (selected.id ?? "")
        }
        onValueChange={(id) => void persistence.selectModel(id)}
      >
        {view.local_models.map((model) => (
          <ModelRow
            key={model.id}
            {...download(model)}
            selected={selected.id === model.id}
            badge={onThisMac}
            badgeLabel="이 Mac에서만"
            detail={localModelDetail(model)}
          />
        ))}
        <ModelField
          value={server.id}
          label={server.label}
          badge={
            <Badge variant="outline">
              <CloudUploadIcon aria-hidden="true" />
              서버
            </Badge>
          }
          badgeLabel="서버"
          saving={saving === server.id}
          description={`녹음을 ${server.host}로 보냄 · 빠름 · ${serverLanguages.length}개 언어`}
        />
        <ServerConnection persistence={persistence} />
        {selected.source === "custom" ? (
          <ModelField
            value={customModel}
            label={selected.label}
            description={selected.file_display}
          >
            <Badge variant={selected.ready ? "secondary" : "outline"}>
              {selected.ready ? "준비됨" : "파일 없음"}
            </Badge>
          </ModelField>
        ) : null}
        {view.models.filter(isListed).map(row)}
        {others.length > 0 || !whisperInUse ? (
          <FoldedRows
            label={
              whisperInUse
                ? `다른 Whisper 모델 ${others.length}개 보기`
                : "Whisper 모델과 모델 폴더 보기"
            }
            openLabel={whisperInUse ? "다른 Whisper 모델 접기" : "Whisper 모델과 모델 폴더 접기"}
            onOpenChange={(open) =>
              setHeldList(
                open ? new Set(view.models.filter(inShortList).map(({ id }) => id)) : null,
              )
            }
          >
            {others.map(row)}
            {whisperInUse ? null : whisperFiles}
          </FoldedRows>
        ) : null}
      </RadioGroup>
      {whisperInUse ? whisperFiles : null}
    </SettingsSection>
  );
}

function ModelRow({
  model,
  detail,
  badge,
  badgeLabel,
  selected,
  saving,
  download,
  downloadPending,
  onDownload,
  onCancel,
}: {
  model: LocalModel | WhisperModel;
  detail: string;
  badge?: ReactNode;
  badgeLabel?: string;
  selected: boolean;
  saving: boolean;
  download: TranscriptionSnapshot["download"];
  /** The model whose download is being started or stopped. */
  downloadPending: string | null;
  onDownload: () => void;
  onCancel: () => void;
}) {
  const running = download?.model_id === model.id ? download : null;
  const percent =
    running && Math.min(100, Math.floor((running.received_bytes / running.total_bytes) * 100));
  return (
    <ModelField
      value={model.id}
      label={model.label}
      badge={badge}
      badgeLabel={badgeLabel}
      saving={saving}
      description={
        running
          ? `${formatBytes(running.received_bytes)} / ${formatBytes(running.total_bytes)} · ${percent}%`
          : detail
      }
      progress={
        running ? (
          <Progress
            className="mt-1.5 h-1"
            value={percent}
            aria-label={`${model.label} 다운로드 ${percent}%`}
          />
        ) : null
      }
    >
      {model.byte_count === null ? (
        <Badge variant={model.installed ? "secondary" : "outline"}>
          {model.installed ? "내장" : "파일 없음"}
        </Badge>
      ) : model.installed ? (
        <Badge variant="secondary">설치됨</Badge>
      ) : running ? (
        <Button
          variant="outline"
          size="sm"
          aria-label={`${model.label} 다운로드 중단`}
          disabled={downloadPending !== null}
          onClick={onCancel}
        >
          {downloadPending ? <Spinner /> : <SquareIcon />}
          중단
        </Button>
      ) : (
        <Button
          variant={selected ? "default" : "outline"}
          size="sm"
          aria-label={`${model.label} 다운로드`}
          disabled={download !== null || downloadPending !== null}
          onClick={onDownload}
        >
          {downloadPending === model.id ? <Spinner /> : <DownloadIcon />}
          다운로드
        </Button>
      )}
    </ModelField>
  );
}

function ModelField({
  value,
  label,
  badge,
  badgeLabel = typeof badge === "string" ? badge : undefined,
  saving = false,
  description,
  progress,
  children,
}: {
  value: string;
  label: string;
  badge?: ReactNode;
  /** What the badge says, for the radio button's name. */
  badgeLabel?: string;
  saving?: boolean;
  description: string | null;
  progress?: ReactNode;
  children?: ReactNode;
}) {
  const id = `transcription-model-${value.replace("/", "-")}`;
  return (
    <Field
      orientation="horizontal"
      className="px-4 py-2.5 has-[>[data-slot=field-content]]:items-center"
    >
      <RadioGroupItem
        value={value}
        id={id}
        aria-label={badgeLabel ? `${label}, ${badgeLabel}` : label}
        aria-describedby={`${id}-detail`}
      />
      <FieldContent className="min-w-0 gap-0.5">
        <FieldLabel htmlFor={id}>
          {label}
          {typeof badge === "string" ? <Badge variant="secondary">{badge}</Badge> : badge}
        </FieldLabel>
        <FieldDescription id={`${id}-detail`} className="tabular-nums">
          {description}
        </FieldDescription>
        {progress}
      </FieldContent>
      {saving ? (
        <Spinner className="text-muted-foreground" aria-label={`${label} 선택 중`} />
      ) : null}
      {children}
    </Field>
  );
}
