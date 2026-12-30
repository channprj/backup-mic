import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import completeFixture from "../../../../contracts/fixtures/backup-complete.json";
import copyingFixture from "../../../../contracts/fixtures/backup-copying.json";
import errorFixture from "../../../../contracts/fixtures/error-destination-full.json";
import { BackupPopover } from "../BackupPopover";
import { appSnapshotSchema, type TrashProposalSummary } from "../contracts";

const complete = appSnapshotSchema.parse(completeFixture);
const copying = appSnapshotSchema.parse(copyingFixture);
const error = appSnapshotSchema.parse(errorFixture);
const emptyProgress = {
  percent: 0,
  copied_bytes: 0,
  bytes_requiring_copy: 0,
  verified_files: 0,
  total_files: 0,
};
const manualIdle = appSnapshotSchema.parse({
  ...complete,
  phase: "idle",
  message_code: "device_detected",
  overall_progress: emptyProgress,
  current_stage: null,
  failure_stage: null,
  settings: { ...complete.settings, automatic_backup: false },
  sources: complete.sources.map((source) => ({
    ...source,
    phase: "idle",
    progress: emptyProgress,
    retirement_outcome: "inactive",
    deletion_ready: false,
  })),
  error: null,
});

function commandR(target: Window | HTMLElement = window) {
  const event = new KeyboardEvent("keydown", {
    key: "r",
    metaKey: true,
    bubbles: true,
    cancelable: true,
  });
  target.dispatchEvent(event);
  return event;
}

function renderPopover(snapshot = complete) {
  const actions = {
    backupNow: vi.fn().mockResolvedValue(undefined),
    cancelBackup: vi.fn().mockResolvedValue(undefined),
    chooseDestination: vi.fn().mockResolvedValue(snapshot),
    confirmFolderChange: vi.fn().mockResolvedValue(snapshot),
    cancelFolderChange: vi.fn().mockResolvedValue(snapshot),
    openPrivacySettings: vi.fn().mockResolvedValue(undefined),
    completeInitialSetup: vi.fn().mockResolvedValue(snapshot),
    saveBackupRule: vi.fn().mockResolvedValue(snapshot),
    archiveBackupRule: vi.fn().mockResolvedValue(snapshot),
    restoreDjiRule: vi.fn().mockResolvedValue(snapshot),
    testBackupRule: vi.fn().mockResolvedValue({
      matched_volumes: [],
      matched_file_count: 0,
      conflict_rule_names: [],
    }),
    prepareTrash: vi.fn().mockResolvedValue({
      proposal_id: "550e8400-e29b-41d4-a716-446655440000",
      source_id: "11111111-1111-4111-8111-111111111111",
      source_label: "MIC_TX",
      session_count: 1,
      file_count: 9,
      byte_count: 99_000_000,
      destination_summary: "Backup Mic 백업 폴더",
      expires_at: new Date(Date.now() + 5 * 60 * 1_000).toISOString(),
    } satisfies TrashProposalSummary),
    confirmTrash: vi.fn().mockResolvedValue(snapshot),
    setAutostart: vi.fn().mockResolvedValue(snapshot),
    showSettings: vi.fn().mockResolvedValue(undefined),
    setAutomaticBackup: vi.fn().mockResolvedValue(snapshot),
    setM4aConversion: vi.fn().mockResolvedValue(snapshot),
    setAutomaticTrash: vi.fn().mockResolvedValue(snapshot),
    setFreeSpaceReserve: vi.fn().mockResolvedValue(snapshot),
    setRescanInterval: vi.fn().mockResolvedValue(snapshot),
    openDestination: vi.fn().mockResolvedValue(undefined),
    openLogs: vi.fn().mockResolvedValue(undefined),
    quitApp: vi.fn().mockResolvedValue(undefined),
  };
  const view = render(<BackupPopover snapshot={snapshot} actions={actions} />);
  return { actions, ...view };
}

describe("BackupPopover", () => {
  it("renders all fifty recent activities in the snapshot's newest-first order", () => {
    const snapshot = appSnapshotSchema.parse({
      ...complete,
      recent_activity: Array.from({ length: 50 }, (_, index) => ({
        occurred_at: `2026-08-09T00:00:${String(54 - index).padStart(2, "0")}Z`,
        code: "device_detected",
        source_id: null,
        source_label: `Recorder ${54 - index}`,
        count_value: null,
        byte_value: null,
        severity: "info",
      })),
    });
    renderPopover(snapshot);

    const feed = within(screen.getByRole("region", { name: "최근 활동" }));
    expect(feed.getByText("50")).toBeInTheDocument();
    const entries = feed.getAllByRole("listitem");
    expect(entries).toHaveLength(50);
    entries.forEach((entry, index) => {
      expect(entry).toHaveTextContent(`Recorder ${54 - index}`);
    });
  });

  it("blocks every backup surface except Quit until setup review is complete", () => {
    renderPopover({ ...complete, setup_state: "needs_destination" });

    expect(screen.getByRole("heading", { name: "백업 폴더를 확인해 주세요" })).toBeInTheDocument();
    expect(screen.queryByRole("status", { name: /녹음기 연결됨/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "설정" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "지금 백업" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "백업 폴더" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "로그 열기" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "앱 종료" })).toBeEnabled();
  });

  it("shows a mounted recorder as ready for a manual rescan", () => {
    renderPopover(manualIdle);

    expect(screen.getByText("녹음기 연결됨")).toBeInTheDocument();
    expect(screen.getByText("지금 백업을 눌러 새 녹음을 확인하세요.")).toBeInTheDocument();
    expect(screen.queryByText("녹음기를 확인하는 중")).not.toBeInTheDocument();
  });

  it("rescans and backs up from the header refresh button", async () => {
    const { actions } = renderPopover(manualIdle);

    fireEvent.click(screen.getByRole("button", { name: "녹음기 다시 확인 및 백업" }));

    await waitFor(() => expect(actions.backupNow).toHaveBeenCalledOnce());
  });

  it("captures Command-R and starts one manual rescan", async () => {
    const { actions } = renderPopover(manualIdle);

    const event = commandR();

    expect(event.defaultPrevented).toBe(true);
    await waitFor(() => expect(actions.backupNow).toHaveBeenCalledOnce());
  });

  it("serializes header, footer, and shortcut rescan requests", async () => {
    let finish!: () => void;
    const deferred = new Promise<void>((resolve) => {
      finish = resolve;
    });
    const { actions } = renderPopover(manualIdle);
    actions.backupNow.mockReturnValue(deferred);

    fireEvent.click(screen.getByRole("button", { name: "녹음기 다시 확인 및 백업" }));
    commandR();
    fireEvent.click(screen.getByRole("button", { name: "지금 백업" }));

    expect(actions.backupNow).toHaveBeenCalledTimes(1);
    finish();
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "녹음기 다시 확인 및 백업" })).toBeEnabled(),
    );
  });

  it("prevents Command-R reload without starting a duplicate active backup", () => {
    const { actions } = renderPopover(copying);

    const event = commandR();

    expect(event.defaultPrevented).toBe(true);
    expect(actions.backupNow).not.toHaveBeenCalled();
  });

  it("cancels an active scan once and stays pending until the snapshot settles", async () => {
    let finish!: () => void;
    const deferred = new Promise<void>((resolve) => {
      finish = resolve;
    });
    const scanning = {
      ...copying,
      phase: "scanning" as const,
      current_stage: null,
    };
    const { actions, rerender } = renderPopover(scanning);
    actions.cancelBackup.mockReturnValue(deferred);

    const cancel = screen.getByRole("button", { name: "백업 취소" });
    expect(screen.queryByRole("button", { name: "지금 백업" })).not.toBeInTheDocument();
    fireEvent.click(cancel);
    fireEvent.click(cancel);

    expect(actions.cancelBackup).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "백업 취소" })).toHaveTextContent("취소 중…");
    expect(screen.getByRole("button", { name: "백업 취소" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "녹음기 다시 확인 및 백업" })).toBeDisabled();

    finish();
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "백업 취소" })).toHaveTextContent("취소 중…"),
    );
    rerender(<BackupPopover snapshot={manualIdle} actions={actions} />);
    expect(screen.queryByRole("button", { name: "백업 취소" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "지금 백업" })).toBeEnabled();
  });

  it("leaves Command-R untouched while editing text", () => {
    const { actions } = renderPopover(manualIdle);
    const input = document.createElement("input");
    document.body.append(input);

    const event = commandR(input);

    expect(event.defaultPrevented).toBe(false);
    expect(actions.backupNow).not.toHaveBeenCalled();
    input.remove();
  });

  it("prevents setup-time Command-R reload without starting backup", () => {
    const { actions } = renderPopover({
      ...complete,
      setup_state: "needs_destination",
    });

    const event = commandR();

    expect(event.defaultPrevented).toBe(true);
    expect(actions.backupNow).not.toHaveBeenCalled();
  });

  it("renders zero, one, and three recorder sources without a fixed denominator", () => {
    const zero = renderPopover({
      ...complete,
      phase: "idle",
      sources: [],
    });
    expect(screen.getByRole("status", { name: "0개 녹음기 연결됨" })).toHaveTextContent(
      "연결된 녹음기 없음",
    );
    expect(screen.queryByText("/2")).not.toBeInTheDocument();
    zero.unmount();

    const third = {
      ...complete.sources[1],
      source_id: "44444444-4444-4444-8444-444444444444",
      rule_name: "Sony PCM-A10",
      volume_name: "PCMRECORDER",
    };
    renderPopover({ ...complete, sources: [...complete.sources, third] });
    expect(screen.getByRole("status", { name: "3개 녹음기 연결됨" })).toHaveTextContent("3개");
    expect(screen.getByText("PCMRECORDER")).toBeInTheDocument();
    expect(screen.getByText(/Sony PCM-A10/)).toBeInTheDocument();
  });

  it("shows accessible overall and per-recorder copy progress", () => {
    renderPopover(copying);
    expect(screen.getByText("녹음을 복사하고 확인하는 중")).toBeInTheDocument();
    expect(screen.getByText("완료될 때까지 녹음기를 연결해 두세요.")).toBeInTheDocument();
    expect(screen.getByText("52.4 MB / 105 MB")).toBeInTheDocument();
    expect(screen.queryByText("원본은 그대로 유지됩니다")).not.toBeInTheDocument();
    expect(screen.getByRole("progressbar", { name: "전체 백업 진행률" })).toHaveAttribute(
      "aria-valuenow",
      "42",
    );
    expect(screen.getByText("MIC_TX")).toBeInTheDocument();
    expect(screen.getByRole("status", { name: "1개 녹음기 연결됨" })).toBeInTheDocument();
    expect(screen.getByLabelText("백업 단계")).toHaveTextContent(
      /^전체 WAV 복사와 검증128kbps M4A 변환과 검증$/,
    );
  });

  it.each([
    ["copy", "source_verification", "전체 WAV 복사와 검증"],
    ["conversion", "artifact_verification", "128kbps M4A 변환과 검증"],
  ] as const)("keeps the title and step still while files alternate %s and %s", (work, check, step) => {
    const shown = [work, check].map((current_stage) => {
      const { unmount } = renderPopover({ ...copying, current_stage });
      expect(screen.getByText(step)).toHaveAttribute("aria-current", "step");
      const text = document.body.textContent;
      unmount();
      return text;
    });
    expect(shown[0]).toBe(shown[1]);
  });

  it("announces the title but not the numbers that keep changing", () => {
    renderPopover(copying);
    const announced = (text: string) =>
      screen.getByText(text).closest("[aria-live]")?.getAttribute("aria-live");
    expect(announced("녹음을 복사하고 확인하는 중")).toBe("polite");
    expect(announced("42%")).toBe("off");
    expect(announced("52.4 MB / 105 MB")).toBe("off");
  });

  const ticks = () =>
    within(screen.getByLabelText("백업 단계"))
      .getAllByRole("listitem")
      .map((step) => step.querySelector(".lucide-check") !== null);
  const finishing = {
    ...copying,
    phase: "verifying" as const,
    current_stage: null,
    overall_progress: {
      ...copying.overall_progress,
      verified_files: copying.overall_progress.total_files,
    },
  };

  it("ticks the finished steps while the backup is being recorded", () => {
    const { unmount } = renderPopover(finishing);
    expect(screen.getByText("백업을 마무리하는 중")).toBeInTheDocument();
    expect(ticks()).toEqual([true, true]);
    unmount();

    // The Trash follows only when a recorder is ready for it; here it was never reached.
    renderPopover({ ...finishing, retirement_mode: "automatic" });
    expect(ticks()).toEqual([true, true, false, false]);
  });

  it("ticks nothing that a recorder missed", () => {
    renderPopover({
      ...finishing,
      sources: [{ ...copying.sources[0], phase: "partial_failure", progress: emptyProgress }],
    });
    expect(ticks()).toEqual([false, false]);
  });

  it("keeps one title and step while several recorders take turns", () => {
    const second = { ...copying.sources[0], source_id: "2nd", volume_name: "ZOOM_TEST" };
    const shown = (["copy", "conversion", "copy", "conversion"] as const).map(
      (current_stage, index) => {
        const { unmount } = renderPopover({
          ...copying,
          current_stage,
          overall_progress: {
            ...copying.overall_progress,
            verified_files: [0, 3, 3, 6][index],
            total_files: 6,
          },
          sources: [copying.sources[0], second],
        });
        expect(screen.getByText("녹음기를 차례로 백업하는 중")).toBeInTheDocument();
        const steps = screen.getByLabelText("백업 단계").innerHTML;
        unmount();
        return steps;
      },
    );
    expect(new Set(shown).size).toBe(1);
  });

  it("says which recorder failed and which one waits while another is backed up", () => {
    renderPopover({
      ...copying,
      sources: [
        { ...copying.sources[0], phase: "partial_failure", progress: emptyProgress },
        { ...copying.sources[0], source_id: "2nd", volume_name: "ZOOM_TEST" },
        { ...copying.sources[0], source_id: "3rd", phase: "scanning", progress: emptyProgress },
      ],
    });
    expect(screen.getByText("DJI Mic Mini 2S · 확인 필요")).toBeInTheDocument();
    expect(screen.getByText("DJI Mic Mini 2S · 차례를 기다리는 중")).toBeInTheDocument();
    expect(screen.queryByRole("progressbar", { name: "MIC_TX 백업 진행률" })).toBeNull();
    expect(screen.getByRole("progressbar", { name: "ZOOM_TEST 백업 진행률" })).toBeInTheDocument();
  });

  it("keeps counting when a recorder is plugged in during a backup", () => {
    renderPopover({ ...copying, phase: "detecting", current_stage: "conversion" });
    expect(screen.getByText("M4A로 변환하고 확인하는 중")).toBeInTheDocument();
    expect(screen.getByRole("progressbar", { name: "전체 백업 진행률" })).toHaveAttribute(
      "aria-valuenow",
      "42",
    );
  });

  it("lists only the steps the current settings will run", () => {
    const { unmount } = renderPopover({ ...copying, retirement_mode: "automatic" });
    expect(screen.getByLabelText("백업 단계")).toHaveTextContent(/원본 재검증휴지통 이동$/);
    unmount();

    // Originals only leave the recorder once their M4A is verified.
    renderPopover({ ...copying, artifact_format: "wav", retirement_mode: "automatic" });
    expect(screen.getByLabelText("백업 단계")).toHaveTextContent(/^전체 WAV 복사와 검증$/);
  });

  it("counts a single recorder once, and shows no count while files are being found", () => {
    const { unmount } = renderPopover(copying);
    const recorder = () => within(screen.getByRole("region", { name: "녹음기 상태" }));
    expect(recorder().getByText("DJI Mic Mini 2S · 백업 중")).toBeInTheDocument();
    expect(recorder().queryByText(/\/6개/)).not.toBeInTheDocument();
    unmount();

    // The last run's progress stays until this one starts copying.
    const finished = { ...copying.sources[0].progress, percent: 100, verified_files: 6 };
    renderPopover({
      ...copying,
      phase: "scanning",
      current_stage: null,
      sources: [{ ...copying.sources[0], phase: "scanning", progress: finished }],
    });
    expect(recorder().getByText("DJI Mic Mini 2S · 확인 중")).toBeInTheDocument();
    expect(recorder().queryByText(/개$/)).not.toBeInTheDocument();
  });

  it("does not promise an automatic backup that is switched off", () => {
    renderPopover({ ...manualIdle, sources: [] });
    expect(screen.getByText("녹음기를 연결한 뒤 지금 백업을 눌러 주세요.")).toBeInTheDocument();
    expect(screen.queryByText(/자동으로 백업합니다/)).not.toBeInTheDocument();
  });

  it("keeps the rows of a full activity log in place when a new entry pushes one out", () => {
    const entries = Array.from({ length: 51 }, (_, index) => ({
      occurred_at: `2026-08-09T00:00:${String(index).padStart(2, "0")}Z`,
      code: "device_detected",
      source_id: null,
      source_label: `Recorder ${index}`,
      count_value: null,
      byte_value: null,
      severity: "info" as const,
    })).reverse();
    const { actions, rerender } = renderPopover({
      ...complete,
      recent_activity: entries.slice(1),
    });
    const row = screen.getByText(/^Recorder 30 /).closest("li");
    rerender(
      <BackupPopover
        snapshot={{ ...complete, recent_activity: entries.slice(0, 50) }}
        actions={actions}
      />,
    );
    expect(screen.getByText(/^Recorder 50 /)).toBeInTheDocument();
    expect(screen.getByText(/^Recorder 30 /).closest("li")).toBe(row);
  });

  it("gives each recorder its own bar only when several are being backed up", () => {
    const { unmount } = renderPopover(copying);
    expect(screen.getAllByRole("progressbar")).toHaveLength(1);
    unmount();

    renderPopover({
      ...copying,
      sources: [
        copying.sources[0],
        { ...copying.sources[0], source_id: "2nd", volume_name: "ZOOM_TEST" },
      ],
    });
    expect(screen.getByRole("progressbar", { name: "MIC_TX 백업 진행률" })).toBeInTheDocument();
    expect(screen.getByRole("progressbar", { name: "ZOOM_TEST 백업 진행률" })).toBeInTheDocument();
  });

  it("describes the scan as finding files that need backup", () => {
    renderPopover({
      ...copying,
      phase: "scanning",
      current_stage: null,
    });

    expect(screen.getByText("백업할 파일을 찾는 중")).toBeInTheDocument();
    expect(screen.getByText("확인 중")).toBeInTheDocument();
    expect(screen.getByRole("progressbar", { name: "백업 파일 검색 상태" })).not.toHaveAttribute(
      "aria-valuenow",
    );
    expect(screen.queryByText("백업 중")).not.toBeInTheDocument();
    expect(screen.queryByText("원본은 그대로 유지됩니다")).not.toBeInTheDocument();
  });

  it("presents a disconnected manual request as cancellable waiting instead of an error", () => {
    renderPopover({
      ...manualIdle,
      phase: "detecting",
      message_code: "waiting_for_device",
      sources: manualIdle.sources.map((source) => ({
        ...source,
        mounted: false,
      })),
    });

    expect(screen.getByText("녹음기 연결을 기다리는 중")).toBeInTheDocument();
    expect(screen.getByText("대기 중")).toBeInTheDocument();
    expect(
      screen.getByText("녹음기를 연결하면 백업을 자동으로 시작합니다."),
    ).toBeInTheDocument();
    expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "백업 취소" })).toBeEnabled();
    expect(screen.queryByLabelText("백업 단계")).not.toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.queryByText(/원본은 변경되지 않았습니다/)).not.toBeInTheDocument();
  });

  it("explains that disabling conversion retains external-disk originals", () => {
    renderPopover({
      ...complete,
      artifact_format: "wav",
      settings: { ...complete.settings, m4a_conversion: false },
    });
    expect(screen.getByText("M4A 변환이 꺼져 있어 원본은 녹음기에 그대로 둡니다.")).toBeInTheDocument();
  });

  it("shows the failed revalidation stage, safe support code, and current log action", () => {
    renderPopover({
      ...error,
      message_code: "session_contains_unverified_file",
      failure_stage: "source_revalidation",
      error: {
        code: "session_contains_unverified_file",
        message_code: "session_contains_unverified_file",
        retryable: true,
        source_id: "11111111-1111-4111-8111-111111111111",
        source_label: "MIC_TX",
      },
    });
    const alert = screen.getByRole("alert");
    expect(alert).toHaveTextContent("세션에 검증되지 않은 파일이 있습니다");
    expect(alert).toHaveTextContent("오류 코드: session_contains_unverified_file");
    expect(screen.getByRole("button", { name: "오류 로그 열기" })).toBeEnabled();
  });

  it("identifies the recorder that failed even when another source completed", () => {
    renderPopover({
      ...complete,
      phase: "partial_failure",
      message_code: "partial_failure",
      sources: complete.sources.map((source, index) =>
        index === 0
          ? {
              ...source,
              phase: "partial_failure" as const,
              error: {
                code: "source_changed",
                message_code: "source_changed",
                retryable: true,
                source_id: source.source_id,
                source_label: source.volume_name,
              },
            }
          : source,
      ),
      error: {
        code: "source_changed",
        message_code: "source_changed",
        retryable: true,
        source_id: complete.sources[0].source_id,
        source_label: complete.sources[0].volume_name,
      },
    });

    expect(screen.getByText("MIC_TX")).toBeInTheDocument();
    expect(screen.getByText(/녹음이 변경됐습니다 · 오류 코드: source_changed/)).toBeInTheDocument();
    expect(screen.getByText(/Zoom H1n · 검증 완료/)).toBeInTheDocument();
  });

  it("opens the settings window and the current log through narrow commands", async () => {
    const { actions } = renderPopover();
    fireEvent.click(screen.getByRole("button", { name: "설정" }));
    await waitFor(() => expect(actions.showSettings).toHaveBeenCalledOnce());
    await waitFor(() => expect(screen.getByRole("button", { name: "로그 열기" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "로그 열기" }));
    expect(actions.openLogs).toHaveBeenCalledOnce();
  });

  it("replaces progress with a verified summary after completion", () => {
    renderPopover(complete);
    expect(screen.getByText("백업 검증 완료")).toBeInTheDocument();
    expect(screen.getByText("11개")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "MIC_TX 휴지통으로 이동" })).toBeEnabled();
  });

  it("never offers source retirement for an error or partial result", () => {
    renderPopover(error);
    expect(screen.getByRole("alert")).toHaveTextContent("저장 공간");
    expect(screen.queryByText(/휴지통 이동 준비/)).not.toBeInTheDocument();
  });

  it("confirms Trash movement with the opaque proposal ID only", async () => {
    const { actions } = renderPopover(complete);
    fireEvent.click(screen.getByRole("button", { name: "MIC_TX 휴지통으로 이동" }));
    expect(await screen.findByText("MIC_TX 원본을 휴지통으로 이동할까요?")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "검증 후 휴지통으로 이동" }));
    await waitFor(() => {
      expect(actions.confirmTrash).toHaveBeenCalledWith(
        "550e8400-e29b-41d4-a716-446655440000",
      );
    });
  });

  it("serializes repeated deletion confirmation clicks", async () => {
    let finish!: (value: typeof complete) => void;
    const deferred = new Promise<typeof complete>((resolve) => {
      finish = resolve;
    });
    const { actions } = renderPopover(complete);
    actions.confirmTrash.mockReturnValue(deferred);

    fireEvent.click(screen.getByRole("button", { name: "MIC_TX 휴지통으로 이동" }));
    const confirm = await screen.findByRole("button", { name: "검증 후 휴지통으로 이동" });
    fireEvent.click(confirm);
    fireEvent.click(confirm);
    expect(actions.confirmTrash).toHaveBeenCalledTimes(1);

    finish(complete);
    await waitFor(() => {
      expect(
        screen.queryByText("MIC_TX 원본을 휴지통으로 이동할까요?"),
      ).not.toBeInTheDocument();
    });
  });

  it("dismisses a proposal when Rust revokes deletion readiness", async () => {
    const { actions, rerender } = renderPopover(complete);
    fireEvent.click(screen.getByRole("button", { name: "MIC_TX 휴지통으로 이동" }));
    expect(await screen.findByText("MIC_TX 원본을 휴지통으로 이동할까요?")).toBeInTheDocument();

    const revoked = {
      ...complete,
      revision: complete.revision + 1,
      sources: complete.sources.map((source) =>
        source.source_id === "11111111-1111-4111-8111-111111111111"
          ? { ...source, deletion_ready: false, retirement_outcome: "refused" as const }
          : source,
      ),
    };
    rerender(<BackupPopover snapshot={revoked} actions={actions} />);

    await waitFor(() => {
      expect(
        screen.queryByText("MIC_TX 원본을 휴지통으로 이동할까요?"),
      ).not.toBeInTheDocument();
    });
  });

  const unusable = (status: "volume_missing" | "folder_missing" | "permission_denied") => ({
    ...manualIdle,
    settings: { ...manualIdle.settings, automatic_backup: true },
    storage: { ...complete.storage!, status, volume_name: "Archive", free_bytes: null },
  });

  it.each([
    ["volume_missing", "Archive 디스크를 기다리는 중", "디스크 연결 후 백업", null],
    ["folder_missing", "백업 폴더를 찾을 수 없습니다", "폴더 지정 후 백업", "폴더 다시 지정…"],
    [
      "permission_denied",
      "백업 폴더에 접근할 권한이 없습니다",
      "권한 허용 후 백업",
      "시스템 설정 열기",
    ],
  ] as const)("explains %s where a backup would start", async (status, title, label, action) => {
    const { actions } = renderPopover(unusable(status));
    expect(screen.getByText(title)).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: label })).toBeDisabled();
    expect(screen.queryByRole("button", { name: "지금 백업" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "녹음기 다시 확인 및 백업" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "백업 폴더" })).toBeDisabled();
    expect(commandR().defaultPrevented).toBe(true);
    expect(actions.backupNow).not.toHaveBeenCalled();

    if (!action) return;
    fireEvent.click(screen.getByRole("button", { name: action }));
    await waitFor(() =>
      expect(
        status === "folder_missing" ? actions.chooseDestination : actions.openPrivacySettings,
      ).toHaveBeenCalledOnce(),
    );
  });

  it("says once why the folder cannot be used, but still shows any other failure", () => {
    const failedWith = (message_code: string) => ({
      ...error,
      storage: unusable("folder_missing").storage,
      message_code,
      error: { ...error.error!, message_code },
    });
    const same = renderPopover(failedWith("destination_folder_missing"));
    expect(screen.getAllByText("백업 폴더를 찾을 수 없습니다")).toHaveLength(1);
    same.unmount();

    renderPopover(failedWith("hash_mismatch"));
    expect(screen.getByText("백업 폴더를 찾을 수 없습니다")).toBeInTheDocument();
    expect(screen.getByText("백업 검증이 일치하지 않습니다")).toBeInTheDocument();
  });

  it("offers no Trash while the backups cannot be read again", () => {
    const usable = renderPopover();
    expect(screen.getAllByRole("button", { name: /휴지통/ })).not.toHaveLength(0);
    usable.unmount();

    renderPopover({ ...complete, storage: unusable("volume_missing").storage });
    expect(screen.queryByRole("button", { name: /휴지통/ })).not.toBeInTheDocument();
  });

  it("explains the folder instead of waiting for a recorder, and still lets a running backup end", () => {
    const { storage } = unusable("volume_missing");
    const waiting = renderPopover({
      ...manualIdle,
      phase: "detecting",
      message_code: "waiting_for_device",
      storage,
    });
    expect(screen.queryByText("녹음기 연결을 기다리는 중")).not.toBeInTheDocument();
    expect(screen.getByText("Archive 디스크를 기다리는 중")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "백업 취소" })).toBeEnabled();
    waiting.unmount();

    renderPopover({ ...copying, storage });
    expect(screen.queryByText("Archive 디스크를 기다리는 중")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "백업 취소" })).toBeEnabled();
  });

  it("asks about a folder change in the popover as well", async () => {
    const { actions } = renderPopover({
      ...complete,
      folder_change: {
        destination_display: "~/Music/Backup Mic",
        recording_count: 312,
        recording_bytes: 48_200_000_000,
        missing_count: 40,
      },
    });
    const dialog = screen.getByRole("alertdialog", { name: "백업 폴더를 바꿀까요?" });
    actions.confirmFolderChange.mockRejectedValueOnce({ message_code: "operation_busy" });
    fireEvent.click(within(dialog).getByRole("button", { name: "바꾸기" }));
    expect(actions.confirmFolderChange).toHaveBeenCalledExactlyOnceWith("new_only");
    await waitFor(() => expect(within(dialog).getByRole("alert")).toBeInTheDocument());
    fireEvent.click(within(dialog).getByRole("button", { name: "취소" }));
    await waitFor(() => expect(actions.cancelFolderChange).toHaveBeenCalledOnce());
  });
});
