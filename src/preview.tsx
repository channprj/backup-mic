import { StrictMode, useMemo, useState } from "react";
import { createRoot } from "react-dom/client";
import completeFixture from "../contracts/fixtures/backup-complete.json";
import copyingFixture from "../contracts/fixtures/backup-copying.json";
import errorFixture from "../contracts/fixtures/error-destination-full.json";
import transcriptionFixture from "../contracts/fixtures/transcription-snapshot.json";
import "./index.css";
import { BackupPopover } from "./features/backup/BackupPopover";
import { SettingsView } from "./features/backup/SettingsApp";
import type { BackupActions } from "./features/backup/client";
import { appSnapshotSchema, type AppSnapshot } from "./features/backup/contracts";
import { TranscriptionView } from "./features/transcription/TranscriptionPanel";
import type { TranscriptionActions } from "./features/transcription/client";
import {
  transcriptionSnapshotSchema,
  type TranscriptionSnapshot,
} from "./features/transcription/contracts";

const complete = appSnapshotSchema.parse(completeFixture);
const copying = appSnapshotSchema.parse(copyingFixture);
const failure = appSnapshotSchema.parse(errorFixture);
const setup = appSnapshotSchema.parse({
  ...completeFixture,
  phase: "idle",
  setup_state: "needs_destination",
});

/** The backup folder in the given state, with nothing running. */
function withStorage(
  storage: Partial<NonNullable<AppSnapshot["storage"]>>,
  change: Partial<AppSnapshot> = {},
): AppSnapshot {
  return appSnapshotSchema.parse({
    ...completeFixture,
    phase: "idle",
    message_code: "idle",
    storage: { ...completeFixture.storage, ...storage },
    ...change,
  });
}

const onArchive = { destination_display: "/Volumes/Archive/Backup Mic" };
const diskMissing = withStorage(
  { status: "volume_missing", volume_name: "Archive", free_bytes: null },
  onArchive,
);
const folderChange = withStorage(
  {},
  {
    folder_change: {
      destination_display: "/Volumes/Archive/Backup Mic",
      recording_count: 312,
      recording_bytes: 48_200_000_000,
      missing_count: 40,
    },
  },
);

const previews: Record<string, AppSnapshot> = {
  complete,
  copying,
  error: failure,
  setup,
  "setup-review": withStorage({ cloud: "icloud" }, { setup_state: "needs_settings_review" }),
  "setup-no-access": withStorage(
    { status: "permission_denied", free_bytes: null },
    { setup_state: "needs_settings_review" },
  ),
  "disk-missing": diskMissing,
  "disk-missing-manual": {
    ...diskMissing,
    settings: { ...diskMissing.settings, automatic_backup: false },
  },
  "folder-missing": withStorage({ status: "folder_missing", free_bytes: null }),
  "no-access": withStorage({ status: "permission_denied", free_bytes: null }),
  icloud: withStorage({ cloud: "icloud" }),
  cloud: withStorage({ cloud: "other" }),
  "folder-change": folderChange,
};

const whisper = transcriptionSnapshotSchema.parse(transcriptionFixture);

/** The server model at rest, with its key and its queue in the given state. */
function onServer(
  key: TranscriptionSnapshot["server_model"]["key"] = "saved",
  job: Partial<TranscriptionSnapshot["job"]> = {
    phase: "idle",
    current_item: null,
    percent: 0,
    queued_count: 0,
  },
): TranscriptionSnapshot {
  const { id, label, account } = whisper.server_model;
  return {
    ...whisper,
    selected_model: { source: "server", id, label, file_display: null, ready: key === "saved" },
    server_model: { ...whisper.server_model, key, account: key === "saved" ? account : null },
    download: null,
    job: { ...whisper.job, failed_count: 0, ...job },
    error: null,
  };
}

/** A model on this Mac besides Whisper, at rest and without a server connection. */
function onThisMac(
  source: "tiny_asr" | "cohere",
  installed = true,
  change: Partial<TranscriptionSnapshot> = {},
): TranscriptionSnapshot {
  const idle = onServer("missing");
  const model = whisper.local_models[source === "tiny_asr" ? 0 : 1];
  return {
    ...idle,
    local_models: whisper.local_models.map((other) =>
      other === model ? { ...other, installed } : other,
    ),
    selected_model: {
      source,
      id: model.id,
      label: model.label,
      file_display: null,
      ready: installed,
    },
    ...change,
  };
}

const signInError = (message_code: string) => ({
  error: { code: "adapter", message_code, retryable: true, source_id: null, source_label: null },
});

const waiting = { current_item: null, percent: 0, queued_count: 3 };

/** What `?transcription=` starts from; anything else is the committed fixture, on Whisper. */
const transcriptionPreviews: Record<string, TranscriptionSnapshot> = {
  server: onServer(),
  "server-no-key": onServer("missing", { ...waiting, phase: "waiting_for_key" }),
  "server-rejected-key": onServer("rejected", { ...waiting, phase: "waiting_for_key" }),
  "server-waiting": onServer("saved", { ...waiting, phase: "waiting_for_server" }),
  "server-transcribing": onServer("saved", {}),
  "server-other-language": {
    ...onServer(),
    whisper: { ...whisper.whisper, language: "th" },
  },
  "server-own-key": {
    ...onServer(),
    server_model: { ...whisper.server_model, account: null },
  },
  tiny: onThisMac("tiny_asr"),
  "tiny-missing": onThisMac("tiny_asr", false, signInError("bundled_model_unavailable")),
  "tiny-other-language": onThisMac("tiny_asr", true, {
    whisper: { ...whisper.whisper, language: "fr" },
  }),
  "tiny-connected": onThisMac("tiny_asr", true, { server_model: whisper.server_model }),
  "signing-in": onThisMac("tiny_asr", true, {
    server_model: { ...onServer("missing").server_model, signing_in: true },
  }),
  "sign-in-pending": onThisMac("tiny_asr", true, signInError("server_sign_in_pending")),
  cohere: onThisMac("cohere"),
  "cohere-needed": onThisMac("cohere", false, {
    job: { ...whisper.job, ...waiting, failed_count: 0, phase: "waiting_for_model" },
  }),
  "cohere-downloading": onThisMac("cohere", false, {
    job: { ...whisper.job, ...waiting, failed_count: 0, phase: "waiting_for_model" },
    download: {
      model_id: "cohere-transcribe-2-q4",
      received_bytes: 540_000_000,
      total_bytes: 1_404_711_296,
    },
  }),
};

function Preview() {
  const initial = new URLSearchParams(window.location.search).get("state") ?? "complete";
  const [snapshot, setSnapshot] = useState(previews[initial] ?? complete);
  const settingsWindow =
    initial === "rules" || new URLSearchParams(window.location.search).get("window") === "settings";
  const actions = useMemo<BackupActions>(
    () => {
      const withSetting = <Key extends keyof AppSnapshot["settings"]>(
        key: Key,
        value: AppSnapshot["settings"][Key],
      ): AppSnapshot => {
        const next: AppSnapshot = {
          ...snapshot,
          revision: snapshot.revision + 1,
          artifact_format:
            key === "m4a_conversion" ? (value ? "m4a" : "wav") : snapshot.artifact_format,
          retirement_mode:
            key === "automatic_trash"
              ? value
                ? "automatic"
                : "manual"
              : snapshot.retirement_mode,
          settings: { ...snapshot.settings, [key]: value },
        };
        setSnapshot(next);
        return next;
      };
      return {
      backupNow: async () => setSnapshot(copying),
      cancelBackup: async () => {
        setSnapshot((current) => ({
          ...current,
          revision: current.revision + 1,
          phase: "idle",
          message_code: "operation_cancelled",
          current_stage: null,
          failure_stage: null,
          error: null,
        }));
      },
      chooseDestination: async () => {
        const next: AppSnapshot = {
          ...snapshot,
          revision: snapshot.revision + 1,
          destination_display: "~/Documents/Backup Mic",
          storage: complete.storage,
          folder_change: null,
          setup_state:
            snapshot.setup_state === "needs_destination"
              ? "needs_settings_review"
              : snapshot.setup_state,
        };
        setSnapshot(next);
        return next;
      },
      confirmFolderChange: async (answer) => {
        const change = snapshot.folder_change;
        // The app looks through the picked folder, so the dialog is seen checking it.
        await new Promise((resolve) => setTimeout(resolve, 800));
        const next: AppSnapshot = {
          ...snapshot,
          revision: snapshot.revision + 1,
          ...(answer === "new_only" && change
            ? { destination_display: change.destination_display, folder_change: null }
            : { folder_change: change && { ...change, missing_count: 12 } }),
        };
        setSnapshot(next);
        return next;
      },
      cancelFolderChange: async () => {
        const next = { ...snapshot, revision: snapshot.revision + 1, folder_change: null };
        setSnapshot(next);
        return next;
      },
      openPrivacySettings: async () => undefined,
      completeInitialSetup: async () => {
        const next: AppSnapshot = {
          ...snapshot,
          revision: snapshot.revision + 1,
          setup_state: "ready",
        };
        setSnapshot(next);
        return next;
      },
      saveBackupRule: async () => snapshot,
      archiveBackupRule: async () => snapshot,
      restoreDjiRule: async () => snapshot,
      testBackupRule: async () => ({
        matched_volumes: [],
        matched_file_count: 0,
        conflict_rule_names: [],
      }),
      prepareTrash: async (sourceId) => ({
        proposal_id: "550e8400-e29b-41d4-a716-446655440000",
        source_id: sourceId,
        source_label:
          snapshot.sources.find(({ source_id }) => source_id === sourceId)?.volume_name ??
          "External Recorder",
        session_count: 1,
        file_count: 9,
        byte_count: 99_000_000,
        destination_summary: "Backup Mic 백업 폴더",
        expires_at: new Date(Date.now() + 5 * 60 * 1_000).toISOString(),
      }),
      confirmTrash: async () => snapshot,
      setAutostart: async (enabled) => withSetting("autostart", enabled),
      showSettings: async () => undefined,
      setAutomaticBackup: async (enabled) => withSetting("automatic_backup", enabled),
      setM4aConversion: async (enabled) => withSetting("m4a_conversion", enabled),
      setAutomaticTrash: async (enabled) => withSetting("automatic_trash", enabled),
      setFreeSpaceReserve: async (gibibytes) =>
        withSetting("free_space_reserve_gib", gibibytes),
      setRescanInterval: async (seconds) => withSetting("rescan_interval_seconds", seconds),
      openDestination: async () => undefined,
      openLogs: async () => undefined,
      quitApp: async () => undefined,
    };
    },
    [snapshot],
  );

  return settingsWindow ? (
    <SettingsView
      snapshot={snapshot}
      actions={actions}
      transcription={<TranscriptionPreview />}
      initialTab={
        new URLSearchParams(window.location.search).get("tab") === "transcription"
          ? "transcription"
          : "backup"
      }
    />
  ) : (
    <BackupPopover snapshot={snapshot} actions={actions} />
  );
}

/** The transcribe tab over one of its previews, with every write applied locally. */
function TranscriptionPreview() {
  const initial = new URLSearchParams(window.location.search).get("transcription") ?? "whisper";
  const [snapshot, setSnapshot] = useState(transcriptionPreviews[initial] ?? whisper);
  const actions = useMemo<TranscriptionActions>(() => {
    const apply = async (change: Partial<TranscriptionSnapshot>) => {
      const next = { ...snapshot, ...change, revision: snapshot.revision + 1 };
      setSnapshot(next);
      return next;
    };
    return {
      getTranscriptionSnapshot: async () => snapshot,
      setTranscriptionEnabled: (enabled) => apply({ enabled }),
      saveTranscriptionOptions: (options) => apply(options),
      saveTranscriptionDictionary: ({ enabled, entries }) =>
        apply({ dictionary_enabled: enabled, dictionary: entries }),
      saveTranslationSettings: (translation) => apply({ translation }),
      selectServerModel: () =>
        apply({ selected_model: onServer(snapshot.server_model.key).selected_model }),
      selectLocalModel: (id) => {
        const model = snapshot.local_models.find((local) => local.id === id)!;
        return apply({
          selected_model: {
            source: model.byte_count === null ? "tiny_asr" : "cohere",
            id,
            label: model.label,
            file_display: null,
            ready: model.installed,
          },
        });
      },
      signInToServer: () =>
        apply({ server_model: { ...snapshot.server_model, signing_in: true }, error: null }),
      cancelServerSignIn: () =>
        apply({ server_model: { ...snapshot.server_model, signing_in: false } }),
      saveServerKey: async () => {
        // Rust asks the server first, so the row is seen checking the key.
        await new Promise((resolve) => setTimeout(resolve, 1_500));
        return apply({ server_model: { ...snapshot.server_model, key: "saved" } });
      },
      deleteServerKey: () =>
        apply({ server_model: { ...snapshot.server_model, key: "missing", account: null } }),
      selectWhisperModel: (id) =>
        apply({
          selected_model: {
            ...snapshot.selected_model,
            source: "catalog",
            id,
            label: snapshot.models.find((model) => model.id === id)?.label ?? id,
            ready: snapshot.models.some((model) => model.id === id && model.installed),
          },
        }),
      chooseCustomWhisperModel: async () => snapshot,
      chooseTranscriptionFolder: async () => snapshot,
      resetTranscriptionFolder: async () => snapshot,
      openTranscriptionFolder: async () => undefined,
      downloadModel: (id) =>
        apply({
          download: {
            model_id: id,
            received_bytes: 0,
            total_bytes:
              [...snapshot.models, ...snapshot.local_models].find((model) => model.id === id)
                ?.byte_count ?? 1,
          },
        }),
      cancelModelDownload: () => apply({ download: null }),
      transcribeNow: async () => snapshot,
      cancelTranscription: () =>
        apply({ job: { ...snapshot.job, phase: "idle", current_item: null, percent: 0 } }),
    };
  }, [snapshot]);
  return <TranscriptionView snapshot={snapshot} actions={actions} />;
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <Preview />
  </StrictMode>,
);
