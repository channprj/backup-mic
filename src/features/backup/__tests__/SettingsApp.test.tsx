import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { ReactNode } from "react";
import { describe, expect, it, vi } from "vitest";
import packageManifest from "../../../../package.json";
import completeFixture from "../../../../contracts/fixtures/backup-complete.json";
import { SettingsView } from "../SettingsApp";
import { appSnapshotSchema, type AppSnapshot } from "../contracts";

const complete = appSnapshotSchema.parse(completeFixture);

function renderSettings(snapshot: AppSnapshot = complete, transcription?: ReactNode) {
  const actions = {
    backupNow: vi.fn().mockResolvedValue(undefined),
    cancelBackup: vi.fn().mockResolvedValue(undefined),
    chooseDestination: vi.fn().mockResolvedValue(complete),
    confirmFolderChange: vi.fn().mockResolvedValue(complete),
    cancelFolderChange: vi.fn().mockResolvedValue(complete),
    openPrivacySettings: vi.fn().mockResolvedValue(undefined),
    completeInitialSetup: vi.fn().mockResolvedValue(complete),
    saveBackupRule: vi.fn().mockResolvedValue(complete),
    archiveBackupRule: vi.fn().mockResolvedValue(complete),
    restoreDjiRule: vi.fn().mockResolvedValue(complete),
    testBackupRule: vi.fn().mockResolvedValue({
      matched_volumes: [],
      matched_file_count: 0,
      conflict_rule_names: [],
    }),
    prepareTrash: vi.fn(),
    confirmTrash: vi.fn(),
    setAutostart: vi.fn().mockResolvedValue(complete),
    showSettings: vi.fn().mockResolvedValue(undefined),
    setAutomaticBackup: vi.fn().mockResolvedValue(complete),
    setM4aConversion: vi.fn().mockResolvedValue(complete),
    setAutomaticTrash: vi.fn().mockResolvedValue({
      ...complete,
      revision: complete.revision + 1,
      retirement_mode: "automatic",
      settings: { ...complete.settings, automatic_trash: true },
    }),
    setFreeSpaceReserve: vi.fn().mockResolvedValue(complete),
    setRescanInterval: vi.fn().mockResolvedValue(complete),
    openDestination: vi.fn().mockResolvedValue(undefined),
    openLogs: vi.fn().mockResolvedValue(undefined),
    quitApp: vi.fn().mockResolvedValue(undefined),
  };
  return {
    actions,
    ...render(
      <SettingsView snapshot={snapshot} actions={actions} transcription={transcription} />,
    ),
  };
}

describe("SettingsView", () => {
  it("shows the current backup folder and confirms only a persisted change", async () => {
    const { actions } = renderSettings();
    expect(screen.getByText("~/Documents/Backup Mic")).toBeInTheDocument();
    expect(screen.queryByText("선택한 백업 폴더")).not.toBeInTheDocument();

    actions.chooseDestination.mockResolvedValueOnce({
      ...complete,
      revision: complete.revision + 1,
      destination_display: "/Volumes/Archive/Backup Mic",
    });
    fireEvent.click(screen.getByRole("button", { name: "백업 폴더 변경" }));

    expect(await screen.findByText("/Volumes/Archive/Backup Mic")).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("백업 폴더를 변경했습니다.");
  });

  it("keeps the current path and never reports success after cancellation or failure", async () => {
    const { actions } = renderSettings();
    fireEvent.click(screen.getByRole("button", { name: "백업 폴더 변경" }));
    await waitFor(() => expect(actions.chooseDestination).toHaveBeenCalledOnce());
    expect(screen.getByText("~/Documents/Backup Mic")).toBeInTheDocument();
    expect(screen.queryByRole("status")).not.toBeInTheDocument();

    actions.chooseDestination.mockRejectedValueOnce({ message_code: "destination_invalid" });
    fireEvent.click(screen.getByRole("button", { name: "백업 폴더 변경" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("백업 폴더");
    expect(screen.getByText("~/Documents/Backup Mic")).toBeInTheDocument();
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
  });

  it("requires a confirmation alert before enabling automatic Trash", async () => {
    const { actions } = renderSettings();
    fireEvent.click(screen.getByRole("switch", { name: "백업 후 휴지통으로 이동" }));
    expect(screen.getByRole("alertdialog")).toHaveTextContent("자동 휴지통 이동을 켤까요?");
    expect(actions.setAutomaticTrash).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "확인하고 켜기" }));
    await waitFor(() => expect(actions.setAutomaticTrash).toHaveBeenCalledWith(true, true));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
  });

  it("restores a failed switch and renders an inline error", async () => {
    const { actions } = renderSettings();
    actions.setAutomaticBackup.mockRejectedValue({ message_code: "ledger_operation_failed" });
    const toggle = screen.getByRole("switch", { name: "자동으로 백업" });
    expect(toggle).toBeChecked();
    fireEvent.click(toggle);
    expect(toggle).not.toBeChecked();

    await waitFor(() => expect(toggle).toBeChecked());
    expect(screen.getByRole("alert")).toHaveTextContent("설정을 저장하지 못했습니다");
  });

  it("clears a failed-setting alert after a successful retry and keeps the persisted value", async () => {
    const { actions } = renderSettings();
    actions.setAutomaticBackup
      .mockRejectedValueOnce({ message_code: "settings_persist_failed" })
      .mockResolvedValueOnce({
        ...complete,
        revision: complete.revision + 1,
        settings: { ...complete.settings, automatic_backup: false },
      });
    const toggle = screen.getByRole("switch", { name: "자동으로 백업" });

    fireEvent.click(toggle);
    await waitFor(() => expect(screen.getByRole("alert")).toBeInTheDocument());
    expect(toggle).toBeChecked();

    fireEvent.click(toggle);
    await waitFor(() => expect(screen.queryByRole("alert")).not.toBeInTheDocument());
    expect(toggle).not.toBeChecked();
  });

  it("scrolls the rows inside the window and keeps a failure out of the scroll area", async () => {
    const { actions } = renderSettings();
    actions.setAutomaticBackup.mockRejectedValue({ message_code: "ledger_operation_failed" });
    const row = screen.getByRole("switch", { name: "자동으로 백업" });
    const scrollArea = row.closest<HTMLElement>(".overflow-y-auto");
    expect(scrollArea).toHaveClass("min-h-0", "flex-1");

    fireEvent.click(row);
    expect(scrollArea).not.toContainElement(await screen.findByRole("alert"));
  });

  it("opens the current log and keeps controls keyboard reachable", () => {
    const { actions } = renderSettings();
    const openLogs = screen.getByRole("button", { name: "로그 열기" });
    expect(openLogs).not.toHaveAttribute("tabindex", "-1");
    expect(screen.getByRole("switch", { name: "WAV 백업 후 M4A로 변환" })).not.toHaveAttribute(
      "tabindex",
      "-1",
    );
    fireEvent.click(openLogs);
    expect(actions.openLogs).toHaveBeenCalledOnce();
  });

  it("preserves another optimistic switch while concurrent commands settle", async () => {
    const { actions } = renderSettings();
    let finishAutomatic!: (snapshot: typeof complete) => void;
    let finishM4a!: (snapshot: typeof complete) => void;
    actions.setAutomaticBackup.mockReturnValue(
      new Promise((resolve) => {
        finishAutomatic = resolve;
      }),
    );
    actions.setM4aConversion.mockReturnValue(
      new Promise((resolve) => {
        finishM4a = resolve;
      }),
    );
    const automatic = screen.getByRole("switch", { name: "자동으로 백업" });
    const m4a = screen.getByRole("switch", { name: "WAV 백업 후 M4A로 변환" });

    fireEvent.click(automatic);
    fireEvent.click(m4a);
    expect(automatic).not.toBeChecked();
    expect(m4a).not.toBeChecked();

    act(() =>
      finishAutomatic({
        ...complete,
        revision: complete.revision + 1,
        settings: { ...complete.settings, automatic_backup: false },
      }),
    );
    await waitFor(() => expect(automatic).not.toBeChecked());
    expect(m4a).not.toBeChecked();

    act(() =>
      finishM4a({
        ...complete,
        revision: complete.revision + 2,
        artifact_format: "wav",
        settings: {
          ...complete.settings,
          automatic_backup: false,
          m4a_conversion: false,
        },
      }),
    );
    await waitFor(() => expect(m4a).not.toBeChecked());
  });

  it("describes the 128kbps backup-folder conversion and next-run behavior", () => {
    const { actions, unmount } = renderSettings();
    const switchControl = screen.getByRole("switch", { name: "WAV 백업 후 M4A로 변환" });
    expect(switchControl.closest('[data-slot="field"]')).toHaveTextContent("AAC-LC 128kbps");
    expect(switchControl.closest('[data-slot="field"]')).toHaveTextContent("백업 폴더");
    unmount();

    render(<SettingsView snapshot={{ ...complete, setting_applies_next_run: true }} actions={actions} />);
    expect(screen.getByText("다음 백업부터 적용됩니다.")).toBeInTheDocument();
  });

  it("opens a duplicate as a new editable rule and replaces the snapshot after save", async () => {
    const { actions } = renderSettings();
    const zoomRule = complete.backup_rules.find(({ name }) => name === "Zoom H1n");
    expect(zoomRule).toBeDefined();

    fireEvent.click(screen.getByRole("button", { name: "Zoom H1n 복제" }));
    expect(screen.getByRole("heading", { name: "녹음기 규칙 추가" })).toBeInTheDocument();
    expect(screen.getByLabelText("규칙 이름")).toHaveValue("Zoom H1n 복사본");
    expect(screen.getByLabelText("보관 폴더 이름")).toBeEnabled();

    fireEvent.click(screen.getByRole("button", { name: "규칙 저장" }));
    await waitFor(() => expect(actions.saveBackupRule).toHaveBeenCalledOnce());
    expect(actions.saveBackupRule.mock.calls[0][0]).toMatchObject({
      id: null,
      enabled: true,
      name: "Zoom H1n 복사본",
      archive_directory_name: "Zoom H1n 복사본",
    });
    await waitFor(() =>
      expect(screen.queryByRole("heading", { name: "녹음기 규칙 추가" })).not.toBeInTheDocument(),
    );
  });

  it("keeps the rule form open and explains a save Rust refused", async () => {
    const { actions } = renderSettings();
    actions.saveBackupRule.mockRejectedValueOnce({ message_code: "ledger_operation_failed" });
    fireEvent.click(screen.getByRole("button", { name: "Zoom H1n 편집" }));
    fireEvent.change(screen.getByLabelText("파일명 프리픽스"), { target: { value: "field-" } });
    fireEvent.click(screen.getByRole("button", { name: "규칙 저장" }));

    const dialog = within(screen.getByRole("dialog", { name: "녹음기 규칙 편집" }));
    expect(await dialog.findByRole("alert")).toHaveTextContent("규칙을 저장하지 못했습니다");
    expect(dialog.getByLabelText("파일명 프리픽스")).toHaveValue("field-");

    fireEvent.click(dialog.getByRole("button", { name: "취소" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Zoom H1n 편집" }));
    expect(screen.getByLabelText("파일명 프리픽스"), "an abandoned edit is gone").toHaveValue(
      complete.backup_rules.find(({ name }) => name === "Zoom H1n")?.filename_prefix,
    );
  });

  it("shows a test result even after a save was refused", async () => {
    const { actions } = renderSettings();
    actions.saveBackupRule.mockRejectedValueOnce({ message_code: "invalid_rule" });
    fireEvent.click(screen.getByRole("button", { name: "Zoom H1n 편집" }));
    fireEvent.click(screen.getByRole("button", { name: "규칙 저장" }));
    const dialog = within(screen.getByRole("dialog", { name: "녹음기 규칙 편집" }));
    expect(await dialog.findByRole("alert")).toHaveTextContent("같은 이름의 규칙이 있는지");

    fireEvent.click(dialog.getByRole("button", { name: "연결된 녹음기로 테스트" }));
    expect(await dialog.findByText("연결된 녹음기 테스트 결과")).toBeInTheDocument();
    expect(dialog.queryByText("규칙을 저장하지 못했습니다")).not.toBeInTheDocument();
  });

  it("refuses a second rule with the same name and puts focus on it", () => {
    const { actions } = renderSettings();
    fireEvent.click(screen.getByRole("button", { name: "Zoom H1n 복제" }));
    const name = screen.getByLabelText("규칙 이름");
    fireEvent.change(name, { target: { value: "zoom h1n" } });
    fireEvent.click(screen.getByRole("button", { name: "규칙 저장" }));
    expect(screen.getByText("같은 이름의 규칙이 이미 있습니다")).toBeInTheDocument();
    expect(name).toHaveFocus();
    expect(actions.saveBackupRule).not.toHaveBeenCalled();
  });

  it("returns focus to the button that opened a dialog", async () => {
    renderSettings();
    const open = screen.getByRole("button", { name: "Zoom H1n 편집" });
    open.focus();
    fireEvent.click(open);
    fireEvent.click(screen.getByRole("button", { name: "취소" }));
    await waitFor(() => expect(open).toHaveFocus());

    const trash = screen.getByRole("switch", { name: "백업 후 휴지통으로 이동" });
    trash.focus();
    fireEvent.click(trash);
    fireEvent.click(within(screen.getByRole("alertdialog")).getByRole("button", { name: "취소" }));
    await waitFor(() => expect(trash).toHaveFocus());
  });

  it("says originals stay put when conversion is off but automatic Trash is on", () => {
    renderSettings({
      ...complete,
      settings: { ...complete.settings, automatic_trash: true, m4a_conversion: false },
    });
    expect(
      screen.getByText("M4A 변환이 꺼져 있어 원본은 녹음기에 그대로 둡니다."),
    ).toBeInTheDocument();
  });

  it("saves a chosen free space reserve and shows what the ledger returned", async () => {
    const { actions } = renderSettings();
    const reserve = screen.getByLabelText("백업 폴더에 남길 여유 공간");
    expect(reserve).toHaveValue("10");

    actions.setFreeSpaceReserve.mockResolvedValueOnce({
      ...complete,
      revision: complete.revision + 1,
      settings: { ...complete.settings, free_space_reserve_gib: 50 },
    });
    fireEvent.change(reserve, { target: { value: "50" } });

    await waitFor(() => expect(actions.setFreeSpaceReserve).toHaveBeenCalledWith(50));
    await waitFor(() =>
      expect(screen.getByLabelText("백업 폴더에 남길 여유 공간")).toHaveValue("50"),
    );
  });

  it("saves a chosen rescan interval", async () => {
    const { actions } = renderSettings();
    const interval = screen.getByLabelText("연결된 녹음기 확인 주기");
    expect(interval).toHaveValue("15");

    actions.setRescanInterval.mockResolvedValueOnce({
      ...complete,
      revision: complete.revision + 1,
      settings: { ...complete.settings, rescan_interval_seconds: 300 },
    });
    fireEvent.change(interval, { target: { value: "300" } });

    await waitFor(() => expect(actions.setRescanInterval).toHaveBeenCalledWith(300));
    await waitFor(() =>
      expect(screen.getByLabelText("연결된 녹음기 확인 주기")).toHaveValue("300"),
    );
  });

  it("restores the previous choice when Rust refuses the value", async () => {
    const { actions } = renderSettings();
    actions.setRescanInterval.mockRejectedValueOnce({ message_code: "invalid_request" });
    const interval = screen.getByLabelText("연결된 녹음기 확인 주기");

    fireEvent.change(interval, { target: { value: "60" } });

    expect(await screen.findByRole("alert")).toHaveTextContent("설정을 저장하지 못했습니다");
    await waitFor(() =>
      expect(screen.getByLabelText("연결된 녹음기 확인 주기")).toHaveValue("15"),
    );
  });

  it("offers a stored value the preset list does not contain", () => {
    // Rust accepts the whole range, so a value outside the offered presets must still show as
    // itself rather than being silently reported as one of the presets.
    renderSettings({
      ...complete,
      settings: { ...complete.settings, rescan_interval_seconds: 47 },
    });
    expect(screen.getByLabelText("연결된 녹음기 확인 주기")).toHaveValue("47");
  });

  it("shows the version the manifest actually declares", () => {
    // The header used to carry a hand-typed version that drifted two releases behind the app.
    renderSettings();
    expect(screen.getByText(`v${packageManifest.version}`)).toBeInTheDocument();
  });

  it("keeps the archive directory editable after evidence exists", () => {
    renderSettings();
    fireEvent.click(screen.getByRole("button", { name: "DJI Mic Mini 2S 편집" }));
    expect(screen.getByLabelText("보관 폴더 이름")).toBeEnabled();
    expect(
      screen.getByText(
        "보관 폴더나 날짜 구조를 바꾸면 검증된 기존 파일도 다음 백업 전에 새 구조로 안전하게 정리됩니다.",
      ),
    ).toBeInTheDocument();
  });

  it("switches between the backup and transcribe tabs without losing either", async () => {
    renderSettings(complete, <p>전사 탭 내용</p>);
    const backupTab = screen.getByRole("tab", { name: "백업" });
    const transcriptionTab = screen.getByRole("tab", { name: "전사" });
    expect(backupTab).toHaveAttribute("aria-selected", "true");
    expect(screen.queryByText("전사 탭 내용")).not.toBeInTheDocument();

    fireEvent.mouseDown(transcriptionTab, { button: 0 });
    expect(transcriptionTab).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("tabpanel", { name: "전사" })).toHaveTextContent("전사 탭 내용");
    expect(screen.queryByRole("switch", { name: "자동으로 백업" })).not.toBeInTheDocument();

    transcriptionTab.focus();
    fireEvent.keyDown(transcriptionTab, { key: "ArrowLeft" });
    await waitFor(() => expect(backupTab).toHaveFocus());
    expect(backupTab).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("switch", { name: "자동으로 백업" })).toBeInTheDocument();
    expect(
      screen.getByText("전사 탭 내용"),
      "the transcribe tab stays mounted once visited",
    ).not.toBeVisible();
  });

  it("answers a folder change in its dialog and closes when the folder is adopted", async () => {
    const asking: AppSnapshot = {
      ...complete,
      folder_change: {
        destination_display: "~/Music/Backup Mic",
        recording_count: 312,
        recording_bytes: 48_200_000_000,
        missing_count: 40,
      },
    };
    const { actions } = renderSettings();
    actions.chooseDestination.mockResolvedValueOnce({ ...asking, revision: complete.revision + 1 });
    fireEvent.click(screen.getByRole("button", { name: "백업 폴더 변경" }));
    const dialog = await screen.findByRole("alertdialog", { name: "백업 폴더를 바꿀까요?" });
    expect(screen.queryByText("백업 폴더를 변경했습니다.")).not.toBeInTheDocument();

    actions.confirmFolderChange.mockRejectedValueOnce({ message_code: "operation_busy" });
    fireEvent.click(within(dialog).getByRole("button", { name: "바꾸기" }));
    await waitFor(() => expect(within(dialog).getByRole("alert")).toBeInTheDocument());
    expect(
      screen.getAllByRole("alert", { hidden: true }),
      "the window behind does not repeat it",
    ).toHaveLength(1);

    actions.confirmFolderChange.mockResolvedValueOnce({
      ...asking,
      revision: complete.revision + 2,
      folder_change: { ...asking.folder_change!, missing_count: 3 },
    });
    fireEvent.click(within(dialog).getByRole("radio", { name: "이미 옮겼어요" }));
    fireEvent.click(within(dialog).getByRole("button", { name: "바꾸기" }));
    expect(await within(dialog).findByText(/아직 3개가 없습니다/)).toBeInTheDocument();
    expect(actions.confirmFolderChange).toHaveBeenLastCalledWith("check_again");

    actions.confirmFolderChange.mockResolvedValueOnce({
      ...complete,
      revision: complete.revision + 3,
      destination_display: "~/Music/Backup Mic",
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "바꾸기" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    expect(screen.getByRole("status")).toHaveTextContent("백업 폴더를 변경했습니다.");
  });

  it("keeps the old folder when the change is cancelled", async () => {
    const { actions } = renderSettings({
      ...complete,
      folder_change: {
        destination_display: "~/Music/Backup Mic",
        recording_count: 312,
        recording_bytes: 48_200_000_000,
        missing_count: 40,
      },
    });
    actions.cancelFolderChange.mockResolvedValueOnce({
      ...complete,
      revision: complete.revision + 1,
    });
    fireEvent.keyDown(screen.getByRole("alertdialog"), { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    expect(actions.cancelFolderChange).toHaveBeenCalledOnce();
    expect(actions.confirmFolderChange).not.toHaveBeenCalled();
    expect(screen.getByText("~/Documents/Backup Mic")).toBeInTheDocument();
  });

  it("explains System Settings that did not open", async () => {
    const { actions } = renderSettings({
      ...complete,
      storage: { ...complete.storage!, status: "permission_denied", free_bytes: null },
    });
    actions.openPrivacySettings.mockRejectedValueOnce({ message_code: "unknown" });
    fireEvent.click(screen.getByRole("button", { name: "시스템 설정 열기" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("시스템 설정을 열지 못했습니다");
  });
});
