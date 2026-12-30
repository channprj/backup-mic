import { useState } from "react";
import { FilePenLineIcon, PlusIcon, XIcon } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldError,
  FieldLabel,
} from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Switch } from "@/components/ui/switch";
import { Textarea } from "@/components/ui/textarea";
import { cn } from "@/lib/utils";
import { EditorDialog } from "../backup/EditorDialog";
import type { ActionError } from "../backup/format";
import { SettingRow, SettingsSection } from "../backup/SettingsControls";
import type { DictionaryEntry } from "./contracts";
import {
  DictionaryTextError,
  formatDictionaryText,
  nextDictionaryEntryId,
  parseDictionaryAliases,
  parseDictionaryText,
} from "./dictionary";
import type { RowState } from "./useTranscriptionPersistence";

type Editor = "entry" | "text";

const newEntry: DictionaryEntry = { id: "", term: "", aliases: [], enabled: true };

/**
 * The transcription dictionary, edited the way WakeNote edits its shared Dictionary: entries
 * show as chips that open an editor, and the whole list can be edited as text in the same
 * `Canonical term = aliases` format.
 */
export function DictionarySection({
  enabled,
  use,
  entries,
  busy,
  row,
  failure,
  onOpenLogs,
  onEditingChange,
  onSave,
}: {
  enabled: boolean;
  /** What switching it on does. */
  use: string;
  entries: DictionaryEntry[];
  busy: boolean;
  /** The switch's own state. */
  row: RowState;
  /** Why the last save failed; an open editor shows it. */
  failure: ActionError | null;
  onOpenLogs?: () => void;
  onEditingChange: (editing: boolean) => void;
  onSave: (enabled: boolean, entries: DictionaryEntry[]) => Promise<boolean>;
}) {
  const [open, setOpen] = useState<Editor | null>(null);
  // Counts editing sessions, so each one starts from the entry it was opened with.
  const [session, setSession] = useState(0);
  const [entry, setEntry] = useState<DictionaryEntry>(newEntry);

  function edit(editor: Editor, target: DictionaryEntry = newEntry) {
    setEntry(target);
    setSession((current) => current + 1);
    setOpen(editor);
    onEditingChange(true);
  }

  function close() {
    setOpen(null);
    onEditingChange(false);
  }

  async function save(next: DictionaryEntry[]) {
    if (await onSave(enabled, next)) close();
  }

  return (
    <SettingsSection
      id="dictionary-title"
      title="사전"
      description="자주 나오는 이름과 용어를 정식 표기로 맞춥니다. WakeNote 사전과 같은 형식입니다."
      action={
        <>
          <Button variant="ghost" size="sm" disabled={busy} onClick={() => edit("text")}>
            <FilePenLineIcon />
            텍스트로 편집
          </Button>
          <Button variant="outline" size="sm" disabled={busy} onClick={() => edit("entry")}>
            <PlusIcon />
            단어 추가
          </Button>
        </>
      }
    >
      <SettingRow
        id="dictionary-enabled"
        label="사전 사용"
        description={use}
        checked={enabled}
        {...row}
        onChange={(next) => void onSave(next, entries)}
      />
      <div className="px-4 py-3">
        {entries.length > 0 ? (
          <ul className="flex flex-wrap gap-1.5" aria-label={`사전 단어 ${entries.length}개`}>
            {entries.map((item) => (
              <DictionaryChip
                key={item.id}
                entry={item}
                disabled={busy}
                onEdit={() => edit("entry", item)}
                onDelete={() =>
                  void onSave(
                    enabled,
                    entries.filter((candidate) => candidate.id !== item.id),
                  )
                }
              />
            ))}
          </ul>
        ) : (
          <p className="text-xs text-muted-foreground">아직 등록한 단어가 없습니다.</p>
        )}
      </div>

      <EntryEditor
        key={`entry-${session}`}
        open={open === "entry"}
        entry={entry}
        entries={entries}
        busy={busy}
        failure={failure}
        onOpenLogs={onOpenLogs}
        onClose={close}
        onSave={(next) => void save(next)}
      />
      <TextEditor
        key={`text-${session}`}
        open={open === "text"}
        entries={entries}
        busy={busy}
        failure={failure}
        onOpenLogs={onOpenLogs}
        onClose={close}
        onSave={(next) => void save(next)}
      />
    </SettingsSection>
  );
}

function DictionaryChip({
  entry,
  disabled,
  onEdit,
  onDelete,
}: {
  entry: DictionaryEntry;
  disabled: boolean;
  onEdit: () => void;
  onDelete: () => void;
}) {
  const button =
    "h-6 rounded-full outline-none transition-colors hover:bg-foreground/10 focus-visible:ring-[3px] focus-visible:ring-ring/50 focus-visible:ring-inset disabled:pointer-events-none";
  return (
    <li>
      <Badge
        variant={entry.enabled ? "secondary" : "outline"}
        className={cn("gap-0 p-0", entry.enabled || "border-dashed text-muted-foreground")}
      >
        <button
          type="button"
          className={cn(button, "pr-1.5 pl-2.5")}
          aria-label={`${entry.term} 편집`}
          title={entry.aliases.length ? `별칭: ${entry.aliases.join(", ")}` : undefined}
          disabled={disabled}
          onClick={onEdit}
        >
          {entry.term}
          {entry.aliases.length ? (
            <span className="ml-1 text-muted-foreground tabular-nums">+{entry.aliases.length}</span>
          ) : null}
        </button>
        <button
          type="button"
          className={cn(button, "flex w-6 items-center justify-center text-muted-foreground")}
          aria-label={`${entry.term} 삭제`}
          title="삭제"
          disabled={disabled}
          onClick={onDelete}
        >
          <XIcon className="size-3" aria-hidden="true" />
        </button>
      </Badge>
    </li>
  );
}

interface EditorProps {
  open: boolean;
  entries: DictionaryEntry[];
  busy: boolean;
  failure: ActionError | null;
  onOpenLogs?: () => void;
  onClose: () => void;
  onSave: (entries: DictionaryEntry[]) => void;
}

function EntryEditor({
  entry,
  entries,
  onSave,
  ...dialog
}: EditorProps & { entry: DictionaryEntry }) {
  const [term, setTerm] = useState(entry.term);
  const [aliases, setAliases] = useState(entry.aliases.join(", "));
  const [enabled, setEnabled] = useState(entry.enabled);

  function submit() {
    const next: DictionaryEntry = {
      id: entry.id || nextDictionaryEntryId(entries),
      term: term.trim(),
      aliases: parseDictionaryAliases(aliases, term),
      enabled,
    };
    onSave(
      entry.id
        ? entries.map((current) => (current.id === entry.id ? next : current))
        : [...entries, next],
    );
  }

  return (
    <EditorDialog
      {...dialog}
      title={entry.id ? "사전 단어 편집" : "사전 단어 추가"}
      description="적은 별칭만 정식 표기로 바꿉니다."
      submitLabel="저장"
      submitDisabled={!term.trim()}
      onSubmit={submit}
    >
      <Field className="gap-1.5">
        <FieldLabel htmlFor="dictionary-term">정식 표기</FieldLabel>
        <Input
          id="dictionary-term"
          placeholder="Backup Mic"
          aria-describedby="dictionary-term-hint"
          value={term}
          disabled={dialog.busy}
          onChange={(event) => setTerm(event.currentTarget.value)}
        />
        <FieldDescription id="dictionary-term-hint">
          전사 결과에 남길 최종 표기입니다.
        </FieldDescription>
      </Field>
      <Field className="gap-1.5">
        <FieldLabel htmlFor="dictionary-aliases">별칭</FieldLabel>
        <Input
          id="dictionary-aliases"
          placeholder="백업 마이크, backup mike"
          aria-describedby="dictionary-aliases-hint"
          value={aliases}
          disabled={dialog.busy}
          onChange={(event) => setAliases(event.currentTarget.value)}
        />
        <FieldDescription id="dictionary-aliases-hint">
          잘못 들릴 수 있는 표기를 쉼표로 구분해 적습니다.
        </FieldDescription>
      </Field>
      <Field orientation="horizontal" className="gap-4">
        <FieldContent className="gap-0.5">
          <FieldLabel htmlFor="dictionary-entry-enabled">이 단어 사용</FieldLabel>
          <FieldDescription>끄면 단어는 남겨 두고 새 전사에는 적용하지 않습니다.</FieldDescription>
        </FieldContent>
        <Switch
          id="dictionary-entry-enabled"
          checked={enabled}
          disabled={dialog.busy}
          onCheckedChange={setEnabled}
        />
      </Field>
    </EditorDialog>
  );
}

function TextEditor({ entries, onSave, ...dialog }: EditorProps) {
  const [text, setText] = useState(() => formatDictionaryText(entries));
  const [error, setError] = useState<string | null>(null);

  function submit() {
    try {
      onSave(parseDictionaryText(text, entries));
    } catch (caught) {
      setError(caught instanceof DictionaryTextError ? caught.message : "사전을 읽지 못했습니다");
    }
  }

  return (
    <EditorDialog
      {...dialog}
      title="사전 텍스트 편집"
      description={
        <>
          한 줄에 하나씩 <code>정식 표기 = 별칭, 별칭</code> 형식으로 적습니다. 빈 줄과{" "}
          <code>#</code>으로 시작하는 줄은 건너뜁니다.
        </>
      }
      // The text can be longer than the dialog, so the answer goes where it is always in sight.
      notice={error ? <FieldError id="dictionary-text-error">{error}</FieldError> : null}
      submitLabel="적용"
      onSubmit={submit}
    >
      <Field className="gap-1.5" data-invalid={error ? true : undefined}>
        <Textarea
          className="min-h-56 font-mono text-xs leading-relaxed"
          aria-label="사전 텍스트"
          aria-invalid={error ? true : undefined}
          aria-describedby={error ? "dictionary-text-error" : undefined}
          placeholder={"Backup Mic = 백업 마이크, backup mike\nWakeNote"}
          spellCheck={false}
          value={text}
          disabled={dialog.busy}
          onChange={(event) => {
            setText(event.currentTarget.value);
            setError(null);
          }}
        />
      </Field>
    </EditorDialog>
  );
}
