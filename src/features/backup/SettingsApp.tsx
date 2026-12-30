import { useState, type ReactNode } from "react";
import { FileTextIcon } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { TranscriptionPanel } from "../transcription/TranscriptionPanel";
import { AutomaticTrashDialog } from "./AutomaticTrashDialog";
import { backupClient, type BackupActions } from "./client";
import type { AppSnapshot, BackupRule, BackupRuleDraft } from "./contracts";
import { SnapshotUnavailable } from "./FailureAlert";
import { FolderChangeDialog } from "./FolderChangeDialog";
import { retirementOutcomeLabel } from "./format";
import { RuleEditor } from "./RuleEditor";
import { RuleList, duplicateRuleDraft } from "./RuleList";
import {
  SettingChoiceRow,
  SettingField,
  SettingNote,
  SettingRow,
  SettingsPane,
  SettingsSection,
  freeSpaceReserveChoices,
  rescanIntervalChoices,
} from "./SettingsControls";
import { StorageRows } from "./StorageRows";
import { useBackupSnapshot } from "./useBackupSnapshot";
import { useSettingsPersistence } from "./useSettingsPersistence";

export function SettingsApp() {
  const { snapshot, loading, errorCode, refresh } = useBackupSnapshot();

  if (loading) {
    return (
      <main className="flex h-dvh flex-col gap-5 p-5" aria-label="Backup Mic 설정" aria-busy="true">
        <Skeleton className="h-8 w-40" />
        <Skeleton className="h-44 w-full rounded-xl" />
        <Skeleton className="h-64 w-full rounded-xl" />
      </main>
    );
  }

  if (!snapshot) {
    return (
      <main className="flex h-dvh flex-col justify-center gap-4 p-5" aria-label="Backup Mic 설정">
        <SnapshotUnavailable errorCode={errorCode} onRetry={() => void refresh()} />
      </main>
    );
  }

  return (
    <SettingsView
      snapshot={snapshot}
      actions={backupClient}
      transcription={
        <TranscriptionPanel
          onOpenLogs={
            snapshot.current_log_available ? () => void backupClient.openLogs() : undefined
          }
        />
      }
    />
  );
}

export type SettingsTabValue = "backup" | "transcription";

export function SettingsView({
  snapshot,
  actions,
  transcription = null,
  initialTab = "backup",
}: {
  snapshot: AppSnapshot;
  actions: BackupActions;
  /** The transcribe tab's content; it loads its own state, so it mounts on first visit. */
  transcription?: ReactNode;
  initialTab?: SettingsTabValue;
}) {
  const [tab, setTab] = useState<string>(initialTab);
  const [visited, setVisited] = useState<ReadonlySet<string>>(() => new Set([initialTab]));

  // A visited tab stays mounted, hidden, so what the user was doing in it is still there.
  const panel = (value: SettingsTabValue) =>
    ({
      value,
      forceMount: visited.has(value) || undefined,
      hidden: tab !== value,
      // Its controls take focus themselves, so the panel is not a stop of its own.
      tabIndex: -1,
      className:
        "flex min-h-0 flex-col data-[state=active]:animate-in data-[state=active]:fade-in-0 data-[state=active]:duration-200",
    }) as const;

  return (
    <main className="h-dvh" aria-label="Backup Mic 설정">
      <h1 className="sr-only">설정</h1>
      <Tabs
        className="h-full gap-0"
        value={tab}
        onValueChange={(next) => {
          setTab(next);
          setVisited((current) => new Set(current).add(next));
        }}
      >
        <header className="flex items-center justify-between border-b px-5 py-2.5">
          <TabsList aria-label="설정 분류">
            <TabsTrigger value="backup" className="px-5">
              백업
            </TabsTrigger>
            <TabsTrigger value="transcription" className="px-5">
              전사
            </TabsTrigger>
          </TabsList>
          <span className="text-xs text-muted-foreground tabular-nums select-text">
            v{__APP_VERSION__}
          </span>
        </header>
        <TabsContent {...panel("backup")}>
          <BackupSettings snapshot={snapshot} actions={actions} />
        </TabsContent>
        <TabsContent {...panel("transcription")}>{transcription}</TabsContent>
      </Tabs>
    </main>
  );
}

interface RuleSession {
  id: number;
  rule: BackupRule | null;
  draft?: BackupRuleDraft;
}

function BackupSettings({ snapshot, actions }: { snapshot: AppSnapshot; actions: BackupActions }) {
  const [confirmAutomaticTrash, setConfirmAutomaticTrash] = useState(false);
  const [editing, setEditing] = useState(false);
  const [session, setSession] = useState<RuleSession>({ id: 0, rule: null });
  const {
    viewSnapshot,
    pending,
    destinationPending,
    destinationStatus,
    actionError,
    busyRuleId,
    setActionError,
    persistSetting,
    chooseDestination,
    confirmFolderChange,
    cancelFolderChange,
    openPrivacySettings,
    saveRule,
    archiveRule,
    restoreDjiRule,
  } = useSettingsPersistence(snapshot, actions);
  const { settings } = viewSnapshot;
  const openLogs = viewSnapshot.current_log_available ? () => void actions.openLogs() : undefined;

  function edit(rule: BackupRule | null, draft?: BackupRuleDraft) {
    setActionError(null);
    setSession((current) => ({ id: current.id + 1, rule, draft }));
    setEditing(true);
  }

  function closeEditor() {
    setActionError(null);
    setEditing(false);
  }

  const refusal = viewSnapshot.sources
    .map(({ retirement_outcome }) => retirementOutcomeLabel(retirement_outcome))
    .find((outcome) => outcome === "이동 중단됨" || outcome === "일부만 이동됨");

  return (
    <SettingsPane
      failure={editing || viewSnapshot.folder_change ? null : actionError}
      onOpenLogs={openLogs}
    >
      <SettingsSection
        id="storage-title"
        title="저장 위치"
        description="녹음을 백업할 폴더와 디스크에 남겨 둘 공간을 정합니다."
      >
        <StorageRows
          snapshot={viewSnapshot}
          pending={destinationPending}
          onOpen={() => void actions.openDestination()}
          onChoose={() => void chooseDestination()}
          onOpenPrivacySettings={() => void openPrivacySettings()}
        />
        {destinationStatus ? <SettingNote tone="success">{destinationStatus}</SettingNote> : null}
        <SettingChoiceRow
          id="free-space-reserve"
          label="백업 폴더에 남길 여유 공간"
          description="변환 중에는 WAV와 M4A가 함께 존재하므로, 이만큼 남지 않으면 백업을 시작하지 않습니다."
          value={settings.free_space_reserve_gib}
          choices={freeSpaceReserveChoices}
          pending={pending.has("free_space_reserve_gib")}
          onChange={(gibibytes) =>
            void persistSetting("free_space_reserve_gib", gibibytes, () =>
              actions.setFreeSpaceReserve(gibibytes),
            )
          }
        />
      </SettingsSection>

      <SettingsSection
        id="backup-settings-title"
        title="백업"
        description="언제 백업하고 어떤 형식으로 남길지 정합니다."
      >
        <SettingRow
          id="automatic-backup"
          label="자동으로 백업"
          description="연결된 녹음기에 새 녹음이 생기면 자동으로 확인합니다."
          checked={settings.automatic_backup}
          pending={pending.has("automatic_backup")}
          onChange={(enabled) =>
            void persistSetting("automatic_backup", enabled, () =>
              actions.setAutomaticBackup(enabled),
            )
          }
        />
        <SettingChoiceRow
          id="rescan-interval"
          label="연결된 녹음기 확인 주기"
          description="녹음기가 계속 연결되어 있을 때 새 녹음을 확인하는 간격입니다."
          value={settings.rescan_interval_seconds}
          choices={rescanIntervalChoices}
          pending={pending.has("rescan_interval_seconds")}
          onChange={(seconds) =>
            void persistSetting("rescan_interval_seconds", seconds, () =>
              actions.setRescanInterval(seconds),
            )
          }
        />
        <SettingRow
          id="m4a-conversion"
          label="WAV 백업 후 M4A로 변환"
          description="백업 폴더의 WAV를 AAC-LC 128kbps M4A로 변환합니다."
          checked={settings.m4a_conversion}
          pending={pending.has("m4a_conversion")}
          onChange={(enabled) =>
            void persistSetting("m4a_conversion", enabled, () => actions.setM4aConversion(enabled))
          }
        />
        {viewSnapshot.setting_applies_next_run ? (
          <SettingNote>다음 백업부터 적용됩니다.</SettingNote>
        ) : null}
      </SettingsSection>

      <RuleList
        rules={viewSnapshot.backup_rules}
        busyRuleId={busyRuleId}
        onAdd={() => edit(null)}
        onEdit={(rule) => edit(rule)}
        onDuplicate={(rule) => edit(null, duplicateRuleDraft(rule))}
        onArchive={async (ruleId) => {
          await archiveRule(ruleId);
        }}
        onRestoreDji={async () => {
          await restoreDjiRule();
        }}
      />

      <SettingsSection
        id="source-safety-title"
        title="원본 안전"
        description="각 녹음기는 백업과 재검증을 독립적으로 마친 뒤 처리합니다."
      >
        <SettingRow
          id="automatic-trash"
          label="백업 후 휴지통으로 이동"
          description="원본은 macOS 휴지통으로만 이동하며 비워지기 전에는 복구할 수 있습니다."
          checked={settings.automatic_trash}
          pending={pending.has("automatic_trash")}
          onChange={(enabled) => {
            if (enabled) setConfirmAutomaticTrash(true);
            else {
              void persistSetting("automatic_trash", false, () =>
                actions.setAutomaticTrash(false, false),
              );
            }
          }}
        />
        {settings.automatic_trash && !settings.m4a_conversion ? (
          <SettingNote>M4A 변환이 꺼져 있어 원본은 녹음기에 그대로 둡니다.</SettingNote>
        ) : null}
        {refusal ? <SettingNote tone="warning">최근 원본 처리: {refusal}</SettingNote> : null}
      </SettingsSection>

      <SettingsSection
        id="general-settings-title"
        title="일반"
        description="앱을 언제 시작할지 정하고 로그를 확인합니다."
      >
        <SettingRow
          id="autostart"
          label="로그인할 때 시작"
          description="메뉴 막대에서 새 녹음을 계속 확인합니다."
          checked={settings.autostart}
          pending={pending.has("autostart")}
          onChange={(enabled) =>
            void persistSetting("autostart", enabled, () => actions.setAutostart(enabled))
          }
        />
        <SettingField label="로그" description="백업과 검증, 전사, 오류를 남긴 기록입니다.">
          <Button variant="outline" aria-label="로그 열기" disabled={!openLogs} onClick={openLogs}>
            <FileTextIcon />
            로그 열기
          </Button>
        </SettingField>
      </SettingsSection>

      <RuleEditor
        key={session.id}
        open={editing}
        rule={session.rule}
        initialDraft={session.draft}
        artifactFormat={viewSnapshot.settings.m4a_conversion ? "m4a" : "wav"}
        connectedVolumeNames={[
          ...new Set(
            viewSnapshot.sources
              .filter(({ mounted }) => mounted)
              .map(({ volume_name }) => volume_name),
          ),
        ]}
        takenNames={viewSnapshot.backup_rules
          .filter(({ id, archived }) => !archived && id !== session.rule?.id)
          .map(({ name }) => name)}
        busy={busyRuleId !== null}
        failure={actionError}
        onOpenLogs={openLogs}
        onCancel={closeEditor}
        onSave={async (draft) => {
          if (await saveRule(draft)) setEditing(false);
        }}
        onTest={(draft) => {
          setActionError(null);
          return actions.testBackupRule(draft);
        }}
      />

      <FolderChangeDialog
        snapshot={viewSnapshot}
        busy={destinationPending}
        failure={actionError}
        onConfirm={confirmFolderChange}
        onCancel={() => void cancelFolderChange()}
      />

      <AutomaticTrashDialog
        open={confirmAutomaticTrash}
        onOpenChange={setConfirmAutomaticTrash}
        onConfirm={() =>
          void persistSetting("automatic_trash", true, () => actions.setAutomaticTrash(true, true))
        }
      />
    </SettingsPane>
  );
}
