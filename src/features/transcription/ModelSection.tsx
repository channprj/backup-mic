import { useState, type ReactNode } from "react";
import { ChevronDownIcon, DownloadIcon, FileUpIcon } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { Field, FieldContent, FieldDescription, FieldLabel } from "@/components/ui/field";
import { Progress } from "@/components/ui/progress";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { cn } from "@/lib/utils";
import { formatBytes } from "../backup/format";
import { SettingField, SettingsSection } from "../backup/SettingsControls";
import type { TranscriptionSnapshot, WhisperModel } from "./contracts";
import { FolderSetting } from "./FolderSetting";
import { defaultModelId, lightModelId } from "./options";
import type { useTranscriptionPersistence } from "./useTranscriptionPersistence";

/** The radio value of a model file the user picked; catalog ids never contain a slash. */
const customModel = "custom/file";

/**
 * Which model transcribes, and what is on disk.
 *
 * The catalog has many sizes, so only the ones that matter now are listed: the selected one, the
 * two suggestions, and whatever is installed or on its way. The rest are one click away.
 */
export function ModelSection({
  persistence,
}: {
  persistence: ReturnType<typeof useTranscriptionPersistence>;
}) {
  const { view, pending } = persistence;
  const selected = view.selected_model;
  const [expanded, setExpanded] = useState(false);
  const isListed = (model: WhisperModel) =>
    model.installed ||
    model.id === selected.id ||
    model.id === view.download?.model_id ||
    model.id === defaultModelId ||
    model.id === lightModelId;
  const others = view.models.filter((model) => !isListed(model));

  const row = (model: WhisperModel) => (
    <ModelRow
      key={model.id}
      model={model}
      selected={selected.source === "catalog" && selected.id === model.id}
      download={view.download}
      downloadPending={pending.has("download")}
      onDownload={() => void persistence.download(model.id)}
      onCancel={() => void persistence.cancelDownload()}
    />
  );

  return (
    <SettingsSection
      id="whisper-model-title"
      title="Whisper 모델"
      description="전사할 때만 메모리에 올리고 끝나면 비웁니다. 용량이 큰 모델일수록 메모리를 더 씁니다."
    >
      <RadioGroup
        className="gap-0 divide-y"
        aria-label="Whisper 모델"
        value={selected.source === "custom" ? customModel : (selected.id ?? "")}
        disabled={pending.has("model")}
        onValueChange={(id) => void persistence.selectModel(id)}
      >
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
        {others.length > 0 ? (
          <Collapsible open={expanded} onOpenChange={setExpanded}>
            <CollapsibleTrigger asChild>
              <Button
                variant="ghost"
                className="h-10 w-full justify-between rounded-none px-4 has-[>svg]:px-4 font-normal text-muted-foreground active:scale-100"
              >
                {expanded ? "다른 모델 접기" : `다른 모델 ${others.length}개 보기`}
                <ChevronDownIcon
                  className={cn("transition-transform duration-200", expanded && "rotate-180")}
                />
              </Button>
            </CollapsibleTrigger>
            <CollapsibleContent className="overflow-hidden data-[state=closed]:animate-collapsible-up data-[state=open]:animate-collapsible-down">
              <div className="divide-y border-t">{others.map(row)}</div>
            </CollapsibleContent>
          </Collapsible>
        ) : null}
      </RadioGroup>
      <SettingField
        label="모델 파일 직접 선택"
        description="이미 가지고 있는 whisper.cpp ggml 모델(.bin)을 사용합니다."
        pending={pending.has("model")}
      >
        <Button
          variant="outline"
          disabled={pending.has("model")}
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
    </SettingsSection>
  );
}

function ModelRow({
  model,
  selected,
  download,
  downloadPending,
  onDownload,
  onCancel,
}: {
  model: WhisperModel;
  selected: boolean;
  download: TranscriptionSnapshot["download"];
  downloadPending: boolean;
  onDownload: () => void;
  onCancel: () => void;
}) {
  const received = download?.model_id === model.id ? download.received_bytes : null;
  const percent =
    received === null || !download
      ? null
      : Math.min(100, Math.floor((received / download.total_bytes) * 100));
  const label = `${model.label}${model.id === defaultModelId ? " (기본값)" : ""}`;
  return (
    <ModelField
      value={model.id}
      label={label}
      hint={model.id === lightModelId ? "메모리 절약" : undefined}
      description={
        percent !== null && received !== null
          ? `${formatBytes(received)} / ${formatBytes(model.byte_count)} · ${percent}%`
          : [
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
          disabled={downloadPending}
          onClick={onCancel}
        >
          중단
        </Button>
      ) : (
        <Button
          variant={selected ? "default" : "outline"}
          size="sm"
          aria-label={`${model.label} 다운로드`}
          disabled={download !== null || downloadPending}
          onClick={onDownload}
        >
          <DownloadIcon />
          다운로드
        </Button>
      )}
    </ModelField>
  );
}

function ModelField({
  value,
  label,
  hint,
  description,
  progress,
  children,
}: {
  value: string;
  label: string;
  hint?: string;
  description: string;
  progress?: ReactNode;
  children: ReactNode;
}) {
  const id = `whisper-model-${value.replace("/", "-")}`;
  return (
    <Field
      orientation="horizontal"
      className="px-4 py-2.5 has-[>[data-slot=field-content]]:items-center"
    >
      <RadioGroupItem value={value} id={id} aria-label={label} aria-describedby={`${id}-detail`} />
      <FieldContent className="min-w-0 gap-0.5">
        <FieldLabel htmlFor={id}>
          {label}
          {hint ? <span className="font-normal text-success">{hint}</span> : null}
        </FieldLabel>
        <FieldDescription id={`${id}-detail`} className="tabular-nums">
          {description}
        </FieldDescription>
        {progress}
      </FieldContent>
      {children}
    </Field>
  );
}
