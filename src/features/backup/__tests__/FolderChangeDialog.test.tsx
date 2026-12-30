import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import completeFixture from "../../../../contracts/fixtures/backup-complete.json";
import { appSnapshotSchema, type AppSnapshot, type FolderChange } from "../contracts";
import { FolderChangeDialog } from "../FolderChangeDialog";

const complete = appSnapshotSchema.parse(completeFixture);
const question: FolderChange = {
  destination_display: "~/Music/Backup Mic",
  recording_count: 312,
  recording_bytes: 48_200_000_000,
  missing_count: 40,
};
const asking = (change: Partial<FolderChange> = {}): AppSnapshot => ({
  ...complete,
  folder_change: { ...question, ...change },
});

function renderDialog(snapshot = asking()) {
  const onConfirm = vi.fn().mockResolvedValue(true);
  const onCancel = vi.fn();
  const element = (next: AppSnapshot, props = {}) => (
    <FolderChangeDialog
      snapshot={next}
      busy={false}
      failure={null}
      onConfirm={onConfirm}
      onCancel={onCancel}
      {...props}
    />
  );
  const { rerender } = render(element(snapshot));
  return {
    onConfirm,
    onCancel,
    update: (next: AppSnapshot, props = {}) => rerender(element(next, props)),
  };
}

const newOnly = () => screen.getByRole("radio", { name: "새 녹음부터 여기에" });
const checkAgain = () => screen.getByRole("radio", { name: "이미 옮겼어요" });
const confirm = () => fireEvent.click(screen.getByRole("button", { name: "바꾸기" }));

describe("FolderChangeDialog", () => {
  it("asks only when the snapshot does, and keeps the old recordings where they are by default", () => {
    const { onConfirm, update } = renderDialog(complete);
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();

    update(asking());
    const dialog = screen.getByRole("alertdialog", { name: "백업 폴더를 바꿀까요?" });
    expect(dialog).toHaveTextContent("녹음 312개(48.2 GB) 중 40개가 새 폴더에 없습니다.");
    expect(within(dialog).getByText("~/Music/Backup Mic")).toBeInTheDocument();
    expect(newOnly()).toBeChecked();
    expect(newOnly()).toHaveAccessibleDescription("기존 녹음은 지금 폴더에 그대로 둡니다.");
    confirm();
    expect(onConfirm).toHaveBeenCalledExactlyOnceWith("new_only");
  });

  it("does not say the old recordings stay in a folder that is gone", () => {
    renderDialog({
      ...asking(),
      storage: { ...complete.storage!, status: "volume_missing", free_bytes: null },
    });
    expect(newOnly()).toHaveAccessibleDescription(
      "기존 녹음은 이전 폴더에 있는 것으로 기억합니다.",
    );
  });

  it("says that recordings are backed up again when their folder no longer exists", () => {
    const { onConfirm } = renderDialog({
      ...asking(),
      storage: { ...complete.storage!, status: "folder_missing", free_bytes: null },
    });
    const again = screen.getByRole("radio", { name: "이 폴더에 새로 백업" });
    expect(again).toBeChecked();
    expect(again).toHaveAccessibleDescription(
      "이전 폴더가 없으므로 녹음기에 남은 녹음은 여기에 다시 백업합니다.",
    );
    confirm();
    expect(onConfirm).toHaveBeenCalledExactlyOnceWith("new_only");
  });

  it("shows only what failed about its own answer", async () => {
    const failure = {
      title: "설정을 저장하지 못했습니다",
      detail: "다시 시도해 주세요.",
      messageCode: "setting_save_failed",
    };
    const { onConfirm, update } = renderDialog(complete);
    onConfirm.mockResolvedValue(false);
    update(asking(), { failure });
    expect(screen.queryByText(failure.title)).not.toBeInTheDocument();
    confirm();
    expect(await screen.findByText(failure.title)).toBeInTheDocument();

    update(complete);
    update(asking(), { failure });
    expect(screen.queryByText(failure.title), "another question").not.toBeInTheDocument();
  });

  it("stays open after another check and says how many are still missing", async () => {
    const { onConfirm, update } = renderDialog();
    fireEvent.click(checkAgain());
    confirm();
    expect(onConfirm).toHaveBeenCalledExactlyOnceWith("check_again");
    update(asking({ missing_count: 3 }));
    await waitFor(() =>
      expect(checkAgain()).toHaveAccessibleDescription(
        "아직 3개가 없습니다. 모두 옮긴 뒤 다시 확인해 주세요.",
      ),
    );
    expect(checkAgain()).toBeChecked();

    update(complete);
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
  });

  it("does not claim a check that failed", async () => {
    const { onConfirm, update } = renderDialog();
    onConfirm.mockResolvedValue(false);
    fireEvent.click(checkAgain());
    confirm();
    update(asking(), {
      failure: {
        title: "백업 폴더를 변경하지 못했습니다",
        detail: "다시 시도해 주세요.",
        messageCode: "operation_busy",
      },
    });
    const alert = await screen.findByText("백업 폴더를 변경하지 못했습니다");
    expect(screen.getByRole("alertdialog")).toContainElement(alert);
    expect(checkAgain()).toHaveAccessibleDescription("새 폴더에 모두 있는지 다시 확인합니다.");
  });

  it("follows a snapshot that changes the numbers or asks about another folder", () => {
    const { update } = renderDialog();
    fireEvent.click(checkAgain());
    update(asking({ missing_count: 12 }));
    expect(screen.getByRole("alertdialog")).toHaveTextContent("12개가 새 폴더에 없습니다");
    expect(checkAgain()).toBeChecked();

    update(asking({ destination_display: "~/Movies/Backup Mic" }));
    expect(screen.getByText("~/Movies/Backup Mic")).toBeInTheDocument();
    expect(newOnly(), "another folder is asked about from the start").toBeChecked();
  });

  it("cancels with the button and with Escape", () => {
    const { onCancel } = renderDialog();
    fireEvent.click(screen.getByRole("button", { name: "취소" }));
    expect(onCancel).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(screen.getByRole("alertdialog"), { key: "Escape" });
    expect(onCancel).toHaveBeenCalledTimes(2);
  });

  it("answers once while the app is still working on it", () => {
    const { onConfirm, onCancel, update } = renderDialog();
    update(asking(), { busy: true });
    const button = screen.getByRole("button", { name: /바꾸기/ });
    expect(button).toHaveAttribute("aria-busy", "true");
    fireEvent.click(button);
    fireEvent.keyDown(screen.getByRole("alertdialog"), { key: "Escape" });
    expect(screen.getByRole("button", { name: "취소" })).toBeDisabled();
    expect(onConfirm).not.toHaveBeenCalled();
    expect(onCancel).not.toHaveBeenCalled();
  });
});
