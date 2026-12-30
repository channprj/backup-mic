import { useEffect, useRef, useState, type ComponentProps, type ReactNode } from "react";
import { ChevronDownIcon, FolderOpenIcon, RotateCcwIcon } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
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
  label: `${gibibytes} GB`,
}));

export const rescanIntervalChoices: ReadonlyArray<{ value: number; label: string }> = [
  { value: 5, label: "5초" },
  { value: 15, label: "15초" },
  { value: 30, label: "30초" },
  { value: 60, label: "1분" },
  { value: 300, label: "5분" },
];

/**
 * A tab's scrolling content, with a failure pinned below it. It is seen from any scroll position
 * there, as in a dialog, and the rows do not move away from the pointer when it appears.
 */
export function SettingsPane({
  failure,
  onOpenLogs,
  children,
}: {
  failure: ActionError | null;
  onOpenLogs?: () => void;
  children: ReactNode;
}) {
  const used = useRef<Element | null>(null);
  // The alert takes room from the rows, and must not cover the one it is about.
  const failed = failure !== null;
  useEffect(() => {
    if (failed) used.current?.scrollIntoView({ block: "nearest" });
  }, [failed]);
  return (
    <>
      <div
        className="min-h-0 flex-1 overflow-y-auto overscroll-contain"
        onClickCapture={(event) => {
          used.current = (event.target as Element).closest("[data-slot=field]");
        }}
      >
        <div className="flex flex-col gap-7 px-5 pt-5 pb-7">{children}</div>
      </div>
      {failure ? (
        <div className="border-t px-5 py-3">
          <FailureAlert failure={failure} onOpenLogs={onOpenLogs} />
        </div>
      ) : null}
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

/** Rows folded away behind a row that opens them. */
export function FoldedRows({
  label,
  openLabel = label,
  onOpenChange,
  children,
}: {
  label: string;
  openLabel?: string;
  onOpenChange?: (open: boolean) => void;
  children: ReactNode;
}) {
  const [open, setOpen] = useState(false);
  // Only a click animates. A tab that is shown again would otherwise replay the opening and lose
  // its scroll position.
  const [animating, setAnimating] = useState(false);
  return (
    <Collapsible
      open={open}
      onOpenChange={(next) => {
        setAnimating(true);
        setOpen(next);
        onOpenChange?.(next);
      }}
    >
      <CollapsibleTrigger asChild>
        <Button
          variant="ghost"
          className="h-10 w-full justify-between rounded-none px-4 has-[>svg]:px-4 focus-visible:ring-inset active:scale-100"
        >
          {open ? openLabel : label}
          <ChevronDownIcon
            className={cn(
              "text-muted-foreground transition-transform duration-200",
              open && "rotate-180",
            )}
          />
        </Button>
      </CollapsibleTrigger>
      <CollapsibleContent
        className={cn(
          "overflow-hidden",
          animating &&
            "data-[state=closed]:animate-collapsible-up data-[state=open]:animate-collapsible-down",
        )}
        onAnimationEnd={(event) => {
          if (event.target === event.currentTarget) setAnimating(false);
        }}
      >
        <div className="divide-y border-t">{children}</div>
      </CollapsibleContent>
    </Collapsible>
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
      <div className="flex shrink-0 items-center gap-2 [&_:disabled]:transition-opacity [&_:disabled]:duration-300">
        {pending ? (
          // Most saves are over before a spinner would be anything but a flicker.
          <span className="fill-mode-backwards animate-in fade-in-0 delay-300 duration-200">
            <Spinner className="text-muted-foreground" aria-label={`${label} 저장 중`} />
          </span>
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
  /** This row is being saved. */
  pending: boolean;
  /** Another setting written in the same call is being saved. The changed control itself stays
      enabled, because disabling it would take keyboard focus away from it. */
  disabled?: boolean;
  onChange: (value: Value) => void;
}

export function SettingRow({
  id,
  label,
  description,
  checked,
  pending,
  disabled = false,
  onChange,
}: Omit<RowProps<boolean>, "value"> & { checked: boolean }) {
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
  disabled = false,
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
        disabled={disabled}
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
  disabled = false,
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
        disabled={disabled}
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
  disabled = false,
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
        disabled={disabled}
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
  action,
  chooseLabel,
  onOpen,
  onReset,
  onChoose,
}: {
  label: string;
  description?: ReactNode;
  display: string | null;
  pending: boolean;
  /** Set while the folder must not change, for example while something is written into it. */
  locked?: boolean;
  /** What else helps while the folder cannot be used. */
  action?: ReactNode;
  /** Replaces "변경…" when choosing a folder is what the user has to do. */
  chooseLabel?: string;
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
      {/* Side by side they would leave no room for the path in the popover. */}
      <div className="flex items-center gap-2 max-[420px]:flex-col max-[420px]:items-stretch">
        {action}
        {/* It stays enabled while the folder is being chosen: a disabled button would have lost the
            keyboard focus by the time the choice is made. */}
        <Button
          variant={chooseLabel ? "default" : "outline"}
          aria-label={chooseLabel ? undefined : `${label} 변경`}
          aria-busy={pending}
          disabled={locked && !pending}
          onClick={() => !pending && onChoose()}
        >
          {chooseLabel ?? "변경…"}
        </Button>
      </div>
    </SettingField>
  );
}
