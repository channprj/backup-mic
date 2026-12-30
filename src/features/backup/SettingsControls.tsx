import { useState, type ComponentProps, type ReactNode } from "react";
import { FolderOpenIcon, RotateCcwIcon } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldLabel,
  FieldTitle,
} from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { NativeSelect, NativeSelectOption } from "@/components/ui/native-select";
import { Spinner } from "@/components/ui/spinner";
import { Switch } from "@/components/ui/switch";
import { cn, enter } from "@/lib/utils";
import { FailureAlert } from "./FailureAlert";
import type { ActionError } from "./format";

/**
 * The presets the settings window offers.
 *
 * Rust accepts a whole range, so these are suggestions rather than the validation boundary —
 * which is why `SettingChoiceRow` has to cope with a stored value that is not in the list.
 */
export const freeSpaceReserveChoices = [5, 10, 20, 50, 100].map((gibibytes) => ({
  value: gibibytes,
  label: `${gibibytes} GiB`,
}));

export const rescanIntervalChoices: ReadonlyArray<{ value: number; label: string }> = [
  { value: 5, label: "5초" },
  { value: 15, label: "15초" },
  { value: 30, label: "30초" },
  { value: 60, label: "1분" },
  { value: 300, label: "5분" },
];

/** A tab's scrolling content, with a failure pinned above it so it is seen from any position. */
export function SettingsPane({
  failure,
  onOpenLogs,
  children,
}: {
  failure: ActionError | null;
  onOpenLogs?: () => void;
  children: ReactNode;
}) {
  return (
    <>
      {failure ? (
        <div className="px-5 pt-4">
          <FailureAlert failure={failure} onOpenLogs={onOpenLogs} />
        </div>
      ) : null}
      <div className="min-h-0 flex-1 overflow-y-auto overscroll-contain">
        <div className="flex flex-col gap-7 px-5 pt-5 pb-7">{children}</div>
      </div>
    </>
  );
}

/** A titled group of rows. Every settings screen is a stack of these. */
export function SettingsSection({
  id,
  title,
  description,
  action,
  children,
}: {
  id: string;
  title: string;
  description?: ReactNode;
  action?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section aria-labelledby={id} className="flex flex-col gap-2.5">
      <div className="flex items-end justify-between gap-4 pl-1">
        <div className="flex min-w-0 flex-col gap-0.5">
          <h2 id={id} className="font-semibold">
            {title}
          </h2>
          {description ? <p className="text-xs text-muted-foreground">{description}</p> : null}
        </div>
        {action ? <div className="flex shrink-0 items-center gap-2">{action}</div> : null}
      </div>
      <Card className="gap-0 divide-y overflow-hidden py-0">{children}</Card>
    </section>
  );
}

const descriptionId = (id: string) => `${id}-description`;

/** One setting: what it is on the left, its control on the right. */
export function SettingField({
  id,
  label,
  description,
  pending = false,
  children,
}: {
  /** The control's id. Leave it out for a row whose controls name themselves. */
  id?: string;
  label: ReactNode;
  description?: ReactNode;
  pending?: boolean;
  children?: ReactNode;
}) {
  return (
    <Field
      orientation="horizontal"
      className="gap-4 px-4 py-3 has-[>[data-slot=field-content]]:items-center"
    >
      <FieldContent className="min-w-0 gap-0.5">
        {id ? <FieldLabel htmlFor={id}>{label}</FieldLabel> : <FieldTitle>{label}</FieldTitle>}
        {description ? (
          <FieldDescription id={id ? descriptionId(id) : undefined}>{description}</FieldDescription>
        ) : null}
      </FieldContent>
      <div className="flex shrink-0 items-center gap-2">
        {pending ? (
          <Spinner className="text-muted-foreground" aria-label={`${label} 저장 중`} />
        ) : null}
        {children}
      </div>
    </Field>
  );
}

/** A line under the rows it explains, such as when a change takes effect. */
export function SettingNote({
  tone = "muted",
  children,
}: {
  tone?: "muted" | "success" | "warning";
  children: ReactNode;
}) {
  return (
    <p
      role="status"
      className={cn(
        "px-4 py-2.5 text-xs",
        enter,
        {
          muted: "text-muted-foreground",
          success: "text-success",
          warning: "text-warning",
        }[tone],
      )}
    >
      {children}
    </p>
  );
}

interface RowProps<Value> {
  id: string;
  label: string;
  description?: ReactNode;
  value: Value;
  pending: boolean;
  onChange: (value: Value) => void;
}

export function SettingRow({
  id,
  label,
  description,
  checked,
  pending,
  disabled = pending,
  onChange,
}: Omit<RowProps<boolean>, "value"> & { checked: boolean; disabled?: boolean }) {
  return (
    <SettingField id={id} label={label} description={description} pending={pending}>
      <Switch
        id={id}
        aria-describedby={description ? descriptionId(id) : undefined}
        checked={checked}
        disabled={disabled}
        onCheckedChange={onChange}
      />
    </SettingField>
  );
}

/**
 * A settings row whose value is one of a few.
 *
 * A value the app is storing but does not offer — the accepted range is wider than the preset
 * list, and another build may have written something else — is shown as an extra option, so the
 * control never silently misreports what is in effect.
 */
export function SettingChoiceRow<Value extends string | number>({
  id,
  label,
  description,
  value,
  choices,
  pending,
  onChange,
}: RowProps<Value> & { choices: ReadonlyArray<{ value: Value; label: string }> }) {
  const options = choices.some((choice) => choice.value === value)
    ? choices
    : [...choices, { value, label: String(value) }];
  return (
    <SettingField id={id} label={label} description={description} pending={pending}>
      <NativeSelect
        id={id}
        aria-describedby={descriptionId(id)}
        value={value}
        disabled={pending}
        onChange={(event) => {
          const chosen = options.find((choice) => String(choice.value) === event.target.value);
          if (chosen) onChange(chosen.value);
        }}
      >
        {options.map((choice) => (
          <NativeSelectOption key={choice.value} value={choice.value}>
            {choice.label}
          </NativeSelectOption>
        ))}
      </NativeSelect>
    </SettingField>
  );
}

/**
 * A field that saves when it loses focus or Enter is pressed.
 *
 * `normalize` returns the text to save, or null for text Rust would refuse, which puts the stored
 * value back.
 */
function CommittedInput({
  value,
  normalize,
  onCommit,
  ...props
}: Omit<ComponentProps<typeof Input>, "value" | "onChange" | "onFocus" | "onBlur" | "onKeyDown"> & {
  value: string;
  normalize: (draft: string) => string | null;
  onCommit: (value: string) => void;
}) {
  const [draft, setDraft] = useState<string | null>(null);
  return (
    <Input
      {...props}
      value={draft ?? value}
      onFocus={() => setDraft(value)}
      onChange={(event) => setDraft(event.currentTarget.value)}
      onBlur={() => {
        const next = draft === null ? null : normalize(draft);
        setDraft(null);
        if (next !== null && next !== value) onCommit(next);
      }}
      onKeyDown={(event) => {
        if (event.key === "Enter") event.currentTarget.blur();
      }}
    />
  );
}

/** A short text the user types, such as an address or a model name. */
export function TextInputRow({
  id,
  label,
  description,
  value,
  placeholder,
  pending,
  isValid,
  onChange,
}: RowProps<string> & { placeholder?: string; isValid: (value: string) => boolean }) {
  return (
    <SettingField id={id} label={label} description={description} pending={pending}>
      <CommittedInput
        id={id}
        className="w-52"
        aria-describedby={descriptionId(id)}
        spellCheck={false}
        autoCapitalize="off"
        autoCorrect="off"
        placeholder={placeholder}
        value={value}
        disabled={pending}
        normalize={(draft) => (isValid(draft.trim()) ? draft.trim() : null)}
        onCommit={onChange}
      />
    </SettingField>
  );
}

/** A number the user types, saved only inside the range Rust accepts. */
export function NumberRow({
  id,
  label,
  description,
  value,
  min,
  max,
  step,
  pending,
  onChange,
}: RowProps<number> & { min: number; max: number; step: number }) {
  return (
    <SettingField id={id} label={label} description={description} pending={pending}>
      <CommittedInput
        id={id}
        type="number"
        inputMode="decimal"
        className="w-20 tabular-nums"
        aria-describedby={descriptionId(id)}
        min={min}
        max={max}
        step={step}
        value={String(value)}
        disabled={pending}
        normalize={(draft) => {
          const parsed = Number(draft);
          if (draft.trim() === "" || !(parsed >= min && parsed <= max)) return null;
          return String(step >= 1 ? Math.round(parsed) : Math.round(parsed * 100) / 100);
        }}
        onCommit={(draft) => onChange(Number(draft))}
      />
    </SettingField>
  );
}

/** A folder the app uses: where it is, and the ways to open, change, or reset it. */
export function FolderRow({
  label,
  description,
  display,
  pending,
  locked = pending,
  onOpen,
  onReset,
  onChoose,
}: {
  label: string;
  description?: string;
  display: string | null;
  pending: boolean;
  /** Set while the folder must not change, for example while something is written into it. */
  locked?: boolean;
  onOpen?: () => void;
  /** Left out while the folder is already the default one. */
  onReset?: () => void;
  onChoose: () => void;
}) {
  return (
    <SettingField
      label={label}
      description={
        <>
          <span className="block text-foreground select-text">{display ?? "설정되지 않음"}</span>
          {description}
        </>
      }
      pending={pending}
    >
      <div className="flex items-center gap-0.5">
        {onOpen ? (
          <Button
            variant="ghost"
            size="icon"
            aria-label={`${label} 열기`}
            title={`${label} 열기`}
            disabled={pending || !display}
            onClick={onOpen}
          >
            <FolderOpenIcon />
          </Button>
        ) : null}
        {onReset ? (
          <Button
            variant="ghost"
            size="icon"
            aria-label={`${label} 기본값으로`}
            title="기본 폴더로 되돌리기"
            disabled={locked}
            onClick={onReset}
          >
            <RotateCcwIcon />
          </Button>
        ) : null}
      </div>
      <Button variant="outline" aria-label={`${label} 변경`} disabled={locked} onClick={onChoose}>
        변경…
      </Button>
    </SettingField>
  );
}
