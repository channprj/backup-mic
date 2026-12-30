import { useState, type ReactNode } from "react";
import { DownloadIcon, FileUpIcon, SquareIcon } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Field, FieldContent, FieldDescription, FieldLabel } from "@/components/ui/field";
import { Progress } from "@/components/ui/progress";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { Spinner } from "@/components/ui/spinner";
import { formatBytes } from "../backup/format";
import { FoldedRows, SettingField, SettingsSection } from "../backup/SettingsControls";
import type { TranscriptionSnapshot, WhisperModel } from "./contracts";
import { FolderSetting } from "./FolderSetting";
import { lightModelId, suggestedModelId } from "./options";
import { ServerKeyRow } from "./ServerKeyRow";
import type { useTranscriptionPersistence } from "./useTranscriptionPersistence";

/** The radio value of a model file the user picked; catalog ids never contain a slash. */
const customModel = "custom/file";

/**
 * Which model transcribes, and what is on disk.
 *
 * Whisper has many sizes, so only the ones that matter now are listed: the selected one, the
 * two suggestions, and whatever is installed or on its way. The rest are one click away.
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
  const onServer = selected.source === "server";
  const inShortList = (model: WhisperModel) =>
    model.installed ||
    model.id === selected.id ||
    model.id === view.download?.model_id ||
    model.id === suggestedModelId ||
    model.id === lightModelId;
  // While every model is in view, choosing one must not move its row away from the pointer.
  const [heldList, setHeldList] = useState<ReadonlySet<string> | null>(null);
  const isListed = (model: WhisperModel) => heldList?.has(model.id) ?? inShortList(model);
  const others = view.models.filter((model) => !isListed(model));

  const row = (model: WhisperModel) => (
    <ModelRow
      key={model.id}
      model={model}
      selected={selected.source === "catalog" && selected.id === model.id}
      download={view.download}
      saving={saving === model.id}
      downloadPending={pending.get("download") ?? null}
      onDownload={() => void persistence.download(model.id)}
      onCancel={() => void persistence.cancelDownload()}
    />
  );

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
      description="Whisper는 이 Mac에서 전사합니다. 전사할 때만 메모리에 올리며, 용량이 큰 모델일수록 더 씁니다."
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
        <ModelField
          value={server.id}
          label={server.label}
          badge="기본값"
          saving={saving === server.id}
          description={`${server.host} 서버에서 전사해 메모리를 거의 쓰지 않습니다.`}
        >
          {onServer ? null : (
            <Badge variant={server.key === "saved" ? "secondary" : "outline"}>
              {server.key === "saved" ? "준비됨" : "키 필요"}
            </Badge>
          )}
        </ModelField>
        {onServer ? <ServerKeyRow persistence={persistence} /> : null}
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
        {others.length > 0 || onServer ? (
          <FoldedRows
            label={onServer ? "Whisper 모델과 폴더 더 보기" : `다른 모델 ${others.length}개 보기`}
            openLabel={onServer ? "Whisper 모델과 폴더 접기" : "다른 모델 접기"}
            onOpenChange={(open) =>
              setHeldList(
                open ? new Set(view.models.filter(inShortList).map(({ id }) => id)) : null,
              )
            }
          >
            {others.map(row)}
            {onServer ? whisperFiles : null}
          </FoldedRows>
        ) : null}
      </RadioGroup>
      {onServer ? null : whisperFiles}
    </SettingsSection>
  );
}

function ModelRow({
  model,
  selected,
  saving,
  download,
  downloadPending,
  onDownload,
  onCancel,
}: {
  model: WhisperModel;
  selected: boolean;
  saving: boolean;
  download: TranscriptionSnapshot["download"];
  /** The model whose download is being started or stopped. */
  downloadPending: string | null;
  onDownload: () => void;
  onCancel: () => void;
}) {
  const received = download?.model_id === model.id ? download.received_bytes : null;
  const percent =
    received === null || !download
      ? null
      : Math.min(100, Math.floor((received / download.total_bytes) * 100));
  return (
    <ModelField
      value={model.id}
      label={model.label}
      badge={model.id === lightModelId ? "메모리 절약" : undefined}
      saving={saving}
      description={
        percent !== null && received !== null
          ? `${formatBytes(received)} / ${formatBytes(model.byte_count)} · ${percent}%`
          : [
              "Whisper",
              formatBytes(model.byte_count),
              model.english_only ? "영어 전용" : "다국어",
              model.quantized ? "양자화" : null,
              selected && !model.installed ? "다운로드 필요" : null,
            ]
              .filter(Boolean)
              .join(" · ")
      }
      progress={
        percent === null ? null : (
          <Progress
            className="mt-1.5 h-1"
            value={percent}
            aria-label={`${model.label} 다운로드 ${percent}%`}
          />
        )
      }
    >
      {model.installed ? (
        <Badge variant="secondary">설치됨</Badge>
      ) : percent !== null ? (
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
  saving = false,
  description,
  progress,
  children,
}: {
  value: string;
  label: string;
  badge?: string;
  saving?: boolean;
  description: string | null;
  progress?: ReactNode;
  children: ReactNode;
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
        aria-label={badge ? `${label}, ${badge}` : label}
        aria-describedby={`${id}-detail`}
      />
      <FieldContent className="min-w-0 gap-0.5">
        <FieldLabel htmlFor={id}>
          {label}
          {badge ? <Badge variant="secondary">{badge}</Badge> : null}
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
