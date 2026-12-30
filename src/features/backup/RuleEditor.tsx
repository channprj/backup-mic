import { useEffect, useId, useMemo, useRef, useState, type ComponentProps } from "react";
import { ArrowDownIcon, CircleAlertIcon, PlusIcon, Trash2Icon, UsbIcon } from "lucide-react";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldError,
  FieldLabel,
  FieldLegend,
  FieldSet,
} from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { NativeSelect, NativeSelectOption } from "@/components/ui/native-select";
import { Spinner } from "@/components/ui/spinner";
import { Switch } from "@/components/ui/switch";
import { enter } from "@/lib/utils";
import type { BackupRule, BackupRuleDraft, RuleTestResult } from "./contracts";
import { EditorDialog } from "./EditorDialog";
import type { ActionError } from "./format";

export interface RuleEditorProps {
  open: boolean;
  rule: BackupRule | null;
  initialDraft?: BackupRuleDraft;
  artifactFormat: "wav" | "m4a";
  connectedVolumeNames: string[];
  /** Names other rules use; Rust refuses a second one. */
  takenNames: string[];
  busy: boolean;
  /** Why the last save failed. */
  failure?: ActionError | null;
  onOpenLogs?: () => void;
  onCancel: () => void;
  onSave: (draft: BackupRuleDraft) => Promise<void>;
  onTest: (draft: BackupRuleDraft) => Promise<RuleTestResult>;
}

type PatternKey = "required_path_globs" | "backup_file_globs" | "session_directory_globs";

const patternLabels: Record<PatternKey, string> = {
  required_path_globs: "필수 경로 glob",
  backup_file_globs: "백업 파일 glob",
  session_directory_globs: "세션 폴더 glob",
};

const dateFolderLayouts: Array<{
  value: BackupRuleDraft["date_folder_layout"];
  label: string;
}> = [
  { value: "year_month_day", label: "YYYY/MM/DD/" },
  { value: "year_month", label: "YYYY/MM/" },
  { value: "compact_date", label: "YYMMDD/" },
];

function newDraft(): BackupRuleDraft {
  return {
    id: null,
    name: "",
    archive_directory_name: "",
    enabled: true,
    volume_name_glob: "*",
    required_path_globs: [],
    backup_file_globs: ["*.WAV"],
    session_directory_globs: [],
    filename_prefix: "",
    filename_suffix: "",
    date_folder_layout: "year_month_day",
  };
}

function draftFromRule(rule: BackupRule): BackupRuleDraft {
  return {
    id: rule.id,
    name: rule.name,
    archive_directory_name: rule.archive_directory_name,
    enabled: rule.enabled,
    volume_name_glob: rule.volume_name_glob,
    required_path_globs: [...rule.required_path_globs],
    backup_file_globs: [...rule.backup_file_globs],
    session_directory_globs: [...rule.session_directory_globs],
    filename_prefix: rule.filename_prefix,
    filename_suffix: rule.filename_suffix,
    date_folder_layout: rule.date_folder_layout,
  };
}

function pad2(value: number) {
  return String(value).padStart(2, "0");
}

export function formatRulePreview(
  draft: BackupRuleDraft,
  djiProfile: boolean,
  artifactFormat: "wav" | "m4a",
  date = new Date(),
) {
  const year = String(date.getFullYear());
  const month = pad2(date.getMonth() + 1);
  const day = pad2(date.getDate());
  const yymmdd = `${year.slice(-2)}${month}${day}`;
  const yyyymmdd = `${year}${month}${day}`;
  const source = djiProfile ? `TX01_MIC001_${yyyymmdd}_120000.WAV` : "ZOOM0001.WAV";
  const sourceStem = djiProfile ? `T01_MIC001_${yyyymmdd}_120000` : "ZOOM0001";
  const folders = {
    year_month_day: `${year}/${month}/${day}`,
    year_month: `${year}/${month}`,
    compact_date: yymmdd,
  }[draft.date_folder_layout];
  const directory = draft.archive_directory_name.trim() || "녹음기";
  const fileName = `${yymmdd}-${draft.filename_prefix}${sourceStem}${draft.filename_suffix}.${artifactFormat}`;

  return { source, result: `${directory}/${folders}/${fileName}` };
}

function initialValue(rule: BackupRule | null, initialDraft?: BackupRuleDraft) {
  if (initialDraft) {
    return {
      ...initialDraft,
      required_path_globs: [...initialDraft.required_path_globs],
      backup_file_globs: [...initialDraft.backup_file_globs],
      session_directory_globs: [...initialDraft.session_directory_globs],
    };
  }
  return rule ? draftFromRule(rule) : newDraft();
}

function componentError(value: string, required: boolean) {
  if (required && value.trim().length === 0) return "필수 입력입니다";
  if (!required && value.length === 0) return null;
  if (value.trim().length === 0) return "공백만 입력할 수 없습니다";
  if (Array.from(value).length > 64) return "64자 이하로 입력해 주세요";
  if (value.startsWith(".")) return "점으로 시작할 수 없습니다";
  if (/[\\/\0-\x1f\x7f]/u.test(value)) return "경로 구분자는 사용할 수 없습니다";
  return null;
}

function validGlob(value: string) {
  if (value.trim().length === 0 || Array.from(value).length > 256 || /[\0-\x1f\x7f]/u.test(value)) {
    return false;
  }
  const stack: string[] = [];
  let escaped = false;
  for (const character of value) {
    if (escaped) {
      escaped = false;
      continue;
    }
    if (character === "\\") {
      escaped = true;
    } else if (character === "[" || character === "{") {
      stack.push(character);
    } else if (character === "]") {
      if (stack.pop() !== "[") return false;
    } else if (character === "}") {
      if (stack.pop() !== "{") return false;
    }
  }
  return !escaped && stack.length === 0;
}

const normalizedName = (name: string) => name.normalize("NFKC").toLowerCase().normalize("NFKC");

function validateDraft(draft: BackupRuleDraft, takenNames: string[]) {
  const errors: Record<string, string> = {};
  const fields: Array<[keyof BackupRuleDraft, boolean]> = [
    ["name", true],
    ["archive_directory_name", true],
    ["filename_prefix", false],
    ["filename_suffix", false],
  ];
  for (const [key, required] of fields) {
    const error = componentError(String(draft[key]), required);
    if (error) errors[key] = error;
  }
  if (takenNames.some((name) => normalizedName(name) === normalizedName(draft.name))) {
    errors.name = "같은 이름의 규칙이 이미 있습니다";
  }
  if (!validGlob(draft.volume_name_glob)) {
    errors.volume_name_glob = "올바른 glob 패턴을 입력해 주세요";
  }
  for (const key of Object.keys(patternLabels) as PatternKey[]) {
    const patterns = draft[key];
    if (patterns.length > 32) errors[key] = "패턴은 종류별로 32개까지 추가할 수 있습니다";
    if (key === "backup_file_globs" && patterns.length === 0) {
      errors[key] = "백업 파일 glob을 하나 이상 추가해 주세요";
    } else if (patterns.some((pattern) => !validGlob(pattern))) {
      errors[key] = "올바른 glob 패턴을 입력해 주세요";
    }
  }
  return errors;
}

/**
 * The form for one recorder rule. It reads `rule` and `initialDraft` once, so the caller gives
 * each editing session its own `key`.
 */
export function RuleEditor({
  open,
  rule,
  initialDraft,
  artifactFormat,
  connectedVolumeNames,
  takenNames,
  busy,
  failure,
  onOpenLogs,
  onCancel,
  onSave,
  onTest,
}: RuleEditorProps) {
  const [draft, setDraft] = useState(() => initialValue(rule, initialDraft));
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [testResult, setTestResult] = useState<RuleTestResult | null>(null);
  const [testError, setTestError] = useState(false);
  const [testing, setTesting] = useState(false);
  const formId = useId();
  const volumeListId = `${formId}-volumes`;
  const fields = useRef<HTMLDivElement>(null);

  // A refused save may be about a field that is scrolled out of sight.
  useEffect(() => {
    fields.current
      ?.querySelector("[data-invalid=true]")
      ?.querySelector<HTMLElement>("input, button")
      ?.focus();
  }, [errors]);

  const preview = useMemo(
    () => formatRulePreview(draft, Boolean(rule?.is_dji_preset), artifactFormat),
    [artifactFormat, draft, rule?.is_dji_preset],
  );

  function updateName(name: string) {
    setDraft((current) => ({
      ...current,
      name,
      // The folder follows the name until the user gives it one of its own.
      archive_directory_name:
        current.archive_directory_name === "" || current.archive_directory_name === current.name
          ? name
          : current.archive_directory_name,
    }));
  }

  function updatePattern(key: PatternKey, index: number, value: string) {
    setDraft((current) => ({
      ...current,
      [key]: current[key].map((pattern, patternIndex) =>
        patternIndex === index ? value : pattern,
      ),
    }));
  }

  function addPattern(key: PatternKey) {
    setDraft((current) =>
      current[key].length >= 32 ? current : { ...current, [key]: [...current[key], ""] },
    );
  }

  function removePattern(key: PatternKey, index: number) {
    setDraft((current) => ({
      ...current,
      [key]: current[key].filter((_, patternIndex) => patternIndex !== index),
    }));
  }

  function validatedDraft() {
    const nextErrors = validateDraft(draft, takenNames);
    setErrors(nextErrors);
    return Object.keys(nextErrors).length === 0 ? draft : null;
  }

  async function runTest() {
    const valid = validatedDraft();
    if (!valid || testing || busy) return;
    setTesting(true);
    setTestResult(null);
    setTestError(false);
    try {
      setTestResult(await onTest(valid));
    } catch {
      setTestError(true);
    } finally {
      setTesting(false);
    }
  }

  function save() {
    const valid = validatedDraft();
    if (!valid || busy) return;
    setTestResult(null);
    setTestError(false);
    void onSave(valid);
  }

  const text = (
    key:
      | "name"
      | "archive_directory_name"
      | "volume_name_glob"
      | "filename_prefix"
      | "filename_suffix",
  ) => ({
    id: `${formId}-${key}`,
    value: draft[key],
    error: errors[key],
    disabled: busy,
    onChange: (value: string) =>
      key === "name" ? updateName(value) : setDraft((current) => ({ ...current, [key]: value })),
  });

  const notice = testResult ? (
    <Alert className={enter}>
      <UsbIcon aria-hidden="true" />
      <AlertTitle>연결된 녹음기 테스트 결과</AlertTitle>
      <AlertDescription>
        {testResult.matched_volumes.length > 0 ? (
          <p>
            {testResult.matched_volumes.join(", ")} · {testResult.matched_file_count}개 파일
          </p>
        ) : (
          <p>현재 일치하는 녹음기가 없습니다.</p>
        )}
        {testResult.conflict_rule_names.length > 0 ? (
          <p>충돌 규칙: {testResult.conflict_rule_names.join(", ")}</p>
        ) : null}
      </AlertDescription>
    </Alert>
  ) : testError ? (
    <Alert variant="destructive" className={enter}>
      <CircleAlertIcon aria-hidden="true" />
      <AlertTitle>규칙을 테스트하지 못했습니다</AlertTitle>
      <AlertDescription className="text-foreground">
        입력한 규칙을 확인한 뒤 다시 시도해 주세요.
      </AlertDescription>
    </Alert>
  ) : null;

  return (
    <EditorDialog
      open={open}
      title={rule ? "녹음기 규칙 편집" : "녹음기 규칙 추가"}
      description="녹음기와 파일을 찾는 glob 규칙을 직접 입력합니다."
      busy={busy}
      notice={notice}
      failure={failure}
      onOpenLogs={onOpenLogs}
      submitLabel="규칙 저장"
      submitDisabled={testing}
      extraAction={
        <Button
          type="button"
          variant="ghost"
          disabled={busy || testing}
          onClick={() => void runTest()}
        >
          {testing ? <Spinner /> : <UsbIcon />}
          연결된 녹음기로 테스트
        </Button>
      }
      onClose={onCancel}
      onSubmit={save}
    >
      <div ref={fields} className="contents">
        <div className="grid grid-cols-2 items-start gap-x-4 gap-y-5">
          <TextField label="규칙 이름" {...text("name")} />
          <TextField label="디스크 이름 glob" list={volumeListId} {...text("volume_name_glob")} />
          <datalist id={volumeListId}>
            {connectedVolumeNames.map((name) => (
              <option key={name} value={name} />
            ))}
          </datalist>
          <TextField label="보관 폴더 이름" {...text("archive_directory_name")} />
          <Field className="gap-1.5">
            <FieldLabel htmlFor={`${formId}-layout`}>날짜 폴더 구조</FieldLabel>
            <NativeSelect
              id={`${formId}-layout`}
              className="w-full"
              value={draft.date_folder_layout}
              disabled={busy}
              onChange={(event) => {
                const layout = event.currentTarget.value as BackupRuleDraft["date_folder_layout"];
                setDraft((current) => ({ ...current, date_folder_layout: layout }));
              }}
            >
              {dateFolderLayouts.map(({ value, label }) => (
                <NativeSelectOption key={value} value={value}>
                  {label}
                </NativeSelectOption>
              ))}
            </NativeSelect>
          </Field>
          {rule?.archive_directory_locked ? (
            <FieldDescription className="col-span-2 -mt-2">
              보관 폴더나 날짜 구조를 바꾸면 검증된 기존 파일도 다음 백업 전에 새 구조로 안전하게
              정리됩니다.
            </FieldDescription>
          ) : null}
          <TextField label="파일명 프리픽스" {...text("filename_prefix")} />
          <TextField label="파일명 서픽스" {...text("filename_suffix")} />
        </div>

        <div
          className="flex flex-col gap-1 rounded-lg bg-foreground/5 px-3.5 py-3"
          aria-live="polite"
        >
          <span className="text-xs text-muted-foreground">파일 경로 미리보기</span>
          <code className="text-xs">{preview.source}</code>
          <ArrowDownIcon className="size-3.5 text-muted-foreground" aria-hidden="true" />
          <code className="text-xs font-medium">{preview.result}</code>
        </div>

        {(Object.keys(patternLabels) as PatternKey[]).map((key) => (
          <FieldSet key={key} className="gap-2" data-invalid={errors[key] ? true : undefined}>
            <FieldLegend variant="label" className="mb-2">
              {patternLabels[key]}
            </FieldLegend>
            {draft[key].map((pattern, index) => (
              <div className="flex items-center gap-1.5" key={`${key}-${index}`}>
                <Input
                  className="font-mono"
                  aria-label={`${patternLabels[key]} ${index + 1}`}
                  spellCheck={false}
                  value={pattern}
                  disabled={busy}
                  aria-invalid={Boolean(errors[key])}
                  onChange={(event) => updatePattern(key, index, event.currentTarget.value)}
                />
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  aria-label={`${patternLabels[key]} ${index + 1} 제거`}
                  title="제거"
                  disabled={busy}
                  onClick={() => removePattern(key, index)}
                >
                  <Trash2Icon />
                </Button>
              </div>
            ))}
            <FieldError>{errors[key]}</FieldError>
            <Button
              type="button"
              variant="outline"
              size="sm"
              className="self-start"
              disabled={busy || draft[key].length >= 32}
              onClick={() => addPattern(key)}
            >
              <PlusIcon />
              {patternLabels[key].replace(" glob", "")} 추가
            </Button>
          </FieldSet>
        ))}
      </div>

      <Field orientation="horizontal" className="gap-4">
        <FieldContent className="gap-0.5">
          <FieldLabel htmlFor={`${formId}-enabled`}>규칙 사용</FieldLabel>
          <FieldDescription>
            끄면 규칙은 남겨 두고 새 녹음기에는 적용하지 않습니다.
          </FieldDescription>
        </FieldContent>
        <Switch
          id={`${formId}-enabled`}
          checked={draft.enabled}
          disabled={busy}
          onCheckedChange={(enabled) => setDraft((current) => ({ ...current, enabled }))}
        />
      </Field>
    </EditorDialog>
  );
}

function TextField({
  label,
  error,
  onChange,
  ...props
}: Omit<ComponentProps<typeof Input>, "onChange"> & {
  id: string;
  label: string;
  error?: string;
  onChange: (value: string) => void;
}) {
  const errorId = `${props.id}-error`;
  return (
    <Field className="gap-1.5" data-invalid={error ? true : undefined}>
      <FieldLabel htmlFor={props.id}>{label}</FieldLabel>
      <Input
        {...props}
        aria-invalid={Boolean(error)}
        aria-describedby={error ? errorId : undefined}
        onChange={(event) => onChange(event.currentTarget.value)}
      />
      <FieldError id={errorId}>{error}</FieldError>
    </Field>
  );
}
