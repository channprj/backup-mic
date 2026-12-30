import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import completeFixture from "../../../../contracts/fixtures/backup-complete.json";
import { appSnapshotSchema, type AppSnapshot, type Storage } from "../contracts";
import { StorageRows } from "../StorageRows";

const complete = appSnapshotSchema.parse(completeFixture);

function withStorage(storage: Partial<Storage>, change: Partial<AppSnapshot> = {}): AppSnapshot {
  return { ...complete, storage: { ...complete.storage!, ...storage }, ...change };
}

function renderRows(snapshot: AppSnapshot) {
  const actions = { onOpen: vi.fn(), onChoose: vi.fn(), onOpenPrivacySettings: vi.fn() };
  return { actions, ...render(<StorageRows snapshot={snapshot} pending={false} {...actions} />) };
}

describe("StorageRows", () => {
  it("shows the free space and what the folder holds", () => {
    const { container, actions } = renderRows(complete);
    expect(container).toHaveTextContent("512 GB 사용 가능 · 녹음 312개(48.2 GB)");
    fireEvent.click(screen.getByRole("button", { name: "백업 폴더 열기" }));
    expect(actions.onOpen).toHaveBeenCalledOnce();
    fireEvent.click(screen.getByRole("button", { name: "백업 폴더 변경" }));
    expect(actions.onChoose).toHaveBeenCalledOnce();
  });

  it("leaves out numbers it does not have", () => {
    const { container } = renderRows(
      withStorage({ free_bytes: null, recording_count: 0, recording_bytes: 0 }),
    );
    expect(screen.getByText("사용 가능")).toBeInTheDocument();
    expect(container).not.toHaveTextContent("녹음 0개");
  });

  it.each([
    ["a named disk", "Archive", true, "Archive 디스크를 연결하면 이어서 백업합니다"],
    ["a disk without a name", null, true, "백업 디스크를 연결하면 이어서 백업합니다"],
    ["manual backup", "Archive", false, "Archive 디스크를 연결하면 백업할 수 있습니다"],
  ])("waits for %s", (_, volume_name, automatic_backup, line) => {
    renderRows(
      withStorage(
        { status: "volume_missing", volume_name, free_bytes: null },
        { settings: { ...complete.settings, automatic_backup } },
      ),
    );
    expect(screen.getByText(line)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /열기$/ })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "백업 폴더 변경" })).toBeEnabled();
  });

  it("promises to go on when a backup already waits for a recorder", () => {
    renderRows(
      withStorage(
        { status: "volume_missing", volume_name: "Archive", free_bytes: null },
        {
          settings: { ...complete.settings, automatic_backup: false },
          phase: "detecting",
          message_code: "waiting_for_device",
        },
      ),
    );
    expect(screen.getByText("Archive 디스크를 연결하면 이어서 백업합니다")).toBeInTheDocument();
  });

  it("keeps the keyboard focus while the folder is chosen, and chooses once", () => {
    const onChoose = vi.fn();
    const element = (pending: boolean) => (
      <StorageRows
        snapshot={complete}
        pending={pending}
        onChoose={onChoose}
        onOpenPrivacySettings={vi.fn()}
      />
    );
    const { rerender } = render(element(false));
    const choose = screen.getByRole("button", { name: "백업 폴더 변경" });
    choose.focus();
    rerender(element(true));
    expect(choose).toHaveFocus();
    expect(choose).toBeEnabled();
    fireEvent.click(choose);
    expect(onChoose).not.toHaveBeenCalled();
  });

  it("offers to pick a missing folder again", () => {
    const { actions } = renderRows(withStorage({ status: "folder_missing", free_bytes: null }));
    expect(screen.getByText("백업 폴더를 찾을 수 없습니다")).toBeInTheDocument();
    fireEvent.click(screen.getByText("폴더 다시 지정…"));
    expect(actions.onChoose).toHaveBeenCalledOnce();
  });

  it("offers System Settings for a folder without permission", () => {
    const { actions } = renderRows(withStorage({ status: "permission_denied", free_bytes: null }));
    expect(screen.getByText("이 폴더에 접근할 권한이 없습니다")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "시스템 설정 열기" }));
    expect(actions.onOpenPrivacySettings).toHaveBeenCalledOnce();
  });

  it("warns that a cloud folder uploads the recordings", () => {
    const { rerender } = renderRows(withStorage({ cloud: "icloud" }));
    const show = (snapshot: AppSnapshot) =>
      rerender(
        <StorageRows
          snapshot={snapshot}
          pending={false}
          onChoose={vi.fn()}
          onOpenPrivacySettings={vi.fn()}
        />,
      );
    expect(screen.getByText(/^iCloud와 동기화되는 폴더입니다/)).toBeInTheDocument();
    show(withStorage({ cloud: "other" }));
    expect(screen.getByText(/^클라우드와 동기화되는 폴더입니다/)).toBeInTheDocument();
    show(complete);
    expect(screen.queryByText(/동기화되는 폴더/)).not.toBeInTheDocument();
  });

  it("previews the next file with the first rule in use and the chosen format", () => {
    const [dji, zoom] = complete.backup_rules;
    const preview = (change: Partial<AppSnapshot>) => {
      const { unmount } = renderRows({ ...complete, ...change });
      const text = screen
        .queryByText("다음 녹음은 이렇게 저장합니다")
        ?.closest("[data-slot=field]")
        ?.querySelector("code")?.textContent;
      unmount();
      return text;
    };
    expect(preview({})).toMatch(/^DJI Mic Mini 2S\/\d{4}\/.+\.m4a$/);
    expect(preview({ settings: { ...complete.settings, m4a_conversion: false } })).toMatch(
      /\.wav$/i,
    );
    expect(preview({ backup_rules: [{ ...dji, enabled: false }, zoom] })).toMatch(/^Zoom H1n\//);
    expect(preview({ backup_rules: [{ ...dji, archived: true }] })).toBeUndefined();
    expect(preview({ destination_display: null, storage: null })).toBeUndefined();
  });
});
