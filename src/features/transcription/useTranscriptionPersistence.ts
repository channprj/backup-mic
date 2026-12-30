import { useEffect, useState } from "react";
import { describeError, type ActionError } from "../backup/format";
import type { TranscriptionActions } from "./client";
import type {
  DictionaryEntry,
  TranscriptionOptions,
  TranscriptionSnapshot,
  TranslationSettings,
  WhisperOptions,
} from "./contracts";
import { defaultWhisperOptions } from "./options";

/** The parts of the view a pending write can cover; each disables its own controls. */
export type PendingKey =
  | "enabled"
  | "options"
  | "dictionary"
  | "translation"
  | "model"
  | "server_key"
  | "output_folder"
  | "models_folder"
  | "download"
  | "queue";

/** Whether a row is the one being saved, or has to wait for another one. */
export type RowState = { pending: boolean; disabled: boolean };

type OptionsChange = Partial<Omit<TranscriptionOptions, "whisper">> & {
  whisper?: Partial<WhisperOptions>;
};

type EditableFields = Pick<
  TranscriptionSnapshot,
  | "enabled"
  | "include_existing_recordings"
  | "formats"
  | "whisper"
  | "dictionary_enabled"
  | "dictionary"
  | "translation"
>;

/**
 * Owns the transcribe tab's view of Rust state and every write it can make.
 *
 * The same contract as the backup settings: a control moves immediately, settles on the
 * snapshot Rust returns, and goes back to its previous value when the write fails. The view only
 * moves forward by revision, so a slow reply cannot overwrite a newer event.
 */
export function useTranscriptionPersistence(
  snapshot: TranscriptionSnapshot,
  actions: TranscriptionActions,
) {
  const [view, setView] = useState(snapshot);
  // Each running write, with the control that started it.
  const [pending, setPending] = useState<ReadonlyMap<PendingKey, string>>(new Map());
  const [actionError, setActionError] = useState<ActionError | null>(null);

  useEffect(() => {
    setView((current) => (snapshot.revision > current.revision ? snapshot : current));
  }, [snapshot]);

  function markPending(key: PendingKey, control: string | null) {
    setPending((current) => {
      const next = new Map(current);
      if (control === null) next.delete(key);
      else next.set(key, control);
      return next;
    });
  }

  /** Settings written in one call lock together, but only the changed one shows it is saving. */
  function rowState(key: PendingKey, control: string): RowState {
    const saving = pending.get(key);
    return { pending: saving === control, disabled: saving !== undefined && saving !== control };
  }

  /** Resolves to whether Rust accepted the write, so an editor knows to close. */
  async function run(
    key: PendingKey,
    title: string,
    operation: () => Promise<TranscriptionSnapshot | void>,
    patch?: Partial<EditableFields>,
    control: string = key,
  ): Promise<boolean> {
    if (pending.has(key)) return false;
    const previous: Partial<EditableFields> = {};
    for (const field of Object.keys(patch ?? {}) as (keyof EditableFields)[]) {
      Object.assign(previous, { [field]: view[field] });
    }
    setActionError(null);
    markPending(key, control);
    if (patch) setView((current) => ({ ...current, ...patch }));
    try {
      const persisted = await operation();
      if (persisted) {
        setView((current) => (persisted.revision < current.revision ? current : persisted));
      }
      return true;
    } catch (error) {
      if (patch) setView((current) => ({ ...current, ...previous }));
      setActionError(describeError(error, { fallback: "setting_save_failed", title }));
      return false;
    } finally {
      markPending(key, null);
    }
  }

  function writeOptions(change: OptionsChange, control: string) {
    const options: TranscriptionOptions = {
      include_existing_recordings: view.include_existing_recordings,
      formats: view.formats,
      ...change,
      whisper: { ...view.whisper, ...change.whisper },
    };
    return run(
      "options",
      "전사 옵션을 저장하지 못했습니다",
      () => actions.saveTranscriptionOptions(options),
      options,
      control,
    );
  }

  return {
    view,
    pending,
    rowState,
    actionError,
    clearError: () => setActionError(null),
    setEnabled: (enabled: boolean) =>
      run(
        "enabled",
        "전사 설정을 저장하지 못했습니다",
        () => actions.setTranscriptionEnabled(enabled),
        { enabled },
      ),
    /** Saves one option; its name is the control that shows the save. */
    saveOptions: (change: OptionsChange) =>
      writeOptions(change, Object.keys(change.whisper ?? change)[0]),
    /** The language stays: it is chosen apart from these options and the server uses it too. */
    resetWhisperOptions: () =>
      writeOptions(
        { whisper: { ...defaultWhisperOptions, language: view.whisper.language } },
        "reset",
      ),
    saveDictionary: (enabled: boolean, entries: DictionaryEntry[]) =>
      run(
        "dictionary",
        "사전을 저장하지 못했습니다",
        () => actions.saveTranscriptionDictionary({ enabled, entries }),
        { dictionary_enabled: enabled, dictionary: entries },
        enabled === view.dictionary_enabled ? "entries" : "enabled",
      ),
    saveTranslation: (change: Partial<TranslationSettings>) => {
      const translation = { ...view.translation, ...change };
      return run(
        "translation",
        "번역 설정을 저장하지 못했습니다",
        () => actions.saveTranslationSettings(translation),
        { translation },
        Object.keys(change)[0],
      );
    },
    selectModel: (modelId: string) =>
      run(
        "model",
        "모델을 선택하지 못했습니다",
        () =>
          modelId === view.server_model.id
            ? actions.selectServerModel()
            : view.local_models.some(({ id }) => id === modelId)
              ? actions.selectLocalModel(modelId)
              : actions.selectWhisperModel(modelId),
        undefined,
        modelId,
      ),
    saveServerKey: (key: string) =>
      run("server_key", "API 키를 저장하지 못했습니다", () => actions.saveServerKey(key)),
    signInToServer: () =>
      run("server_key", "로그인을 시작하지 못했습니다", () => actions.signInToServer()),
    cancelServerSignIn: () =>
      run("server_key", "로그인을 취소하지 못했습니다", () => actions.cancelServerSignIn()),
    disconnectServer: () =>
      run("server_key", "서버 연결을 해제하지 못했습니다", () => actions.deleteServerKey()),
    chooseCustomModel: () =>
      run(
        "model",
        "모델 파일을 선택하지 못했습니다",
        () => actions.chooseCustomWhisperModel(),
        undefined,
        "file",
      ),
    chooseFolder: (folder: "output" | "models") =>
      run(`${folder}_folder`, "폴더를 변경하지 못했습니다", () =>
        actions.chooseTranscriptionFolder(folder),
      ),
    resetFolder: (folder: "output" | "models") =>
      run(`${folder}_folder`, "폴더를 되돌리지 못했습니다", () =>
        actions.resetTranscriptionFolder(folder),
      ),
    openFolder: (folder: "output" | "models") =>
      run(`${folder}_folder`, "폴더를 열지 못했습니다", () =>
        actions.openTranscriptionFolder(folder),
      ),
    download: (modelId: string) =>
      run(
        "download",
        "모델을 다운로드하지 못했습니다",
        () => actions.downloadModel(modelId),
        undefined,
        modelId,
      ),
    cancelDownload: () =>
      run("download", "다운로드를 중단하지 못했습니다", () => actions.cancelModelDownload()),
    transcribeNow: () => run("queue", "전사를 시작하지 못했습니다", () => actions.transcribeNow()),
    cancelTranscription: () =>
      run("queue", "전사를 중단하지 못했습니다", () => actions.cancelTranscription()),
  };
}
