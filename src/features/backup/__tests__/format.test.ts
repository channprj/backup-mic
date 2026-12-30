import { describe, expect, it } from "vitest";
import completeFixture from "../../../../contracts/fixtures/backup-complete.json";
import { appSnapshotSchema } from "../contracts";
import {
  activeTitle,
  activityLabel,
  errorCopy,
  formatBytes,
  isWaitingForDevice,
} from "../format";

const complete = appSnapshotSchema.parse(completeFixture);
const waiting = appSnapshotSchema.parse({
  ...complete,
  phase: "detecting",
  message_code: "waiting_for_device",
  current_stage: null,
  error: null,
});

describe("waiting-for-recorder copy", () => {
  it("distinguishes a queued manual backup from ordinary device detection", () => {
    expect(isWaitingForDevice(waiting)).toBe(true);
    expect(activeTitle(waiting)).toBe("녹음기 연결을 기다리는 중");
    expect(isWaitingForDevice({ ...waiting, message_code: "device_detected" })).toBe(false);
  });

  it("keeps a genuine device removal error concise", () => {
    expect(errorCopy("device_removed")).toEqual({
      title: "녹음기 연결이 끊겼습니다",
      detail: "녹음기를 다시 연결해 주세요.",
    });
  });
});

describe("formatBytes", () => {
  it.each([
    [0, "0 B"],
    [999, "999 B"],
    [1000, "1 KB"],
    [52_428_800, "52.4 MB"],
    [512_000_000_000, "512 GB"],
    [1_404_711_296, "1.4 GB"],
    [2_000_000_000_000, "2 TB"],
    [5_000_000_000_000_000, "5,000 TB"],
  ])("shows %i bytes as Finder does", (bytes, text) => {
    expect(formatBytes(bytes).replace(/\u00a0/g, " ")).toBe(text);
  });
});

describe("message copy", () => {
  it("has words of its own for every reason a folder, a model or a sign-in can give", () => {
    const unknown = errorCopy("not_a_code").title;
    for (const code of [
      "destination_volume_missing",
      "destination_folder_missing",
      "destination_permission_denied",
      "server_sign_in_pending",
      "server_sign_in_blocked",
      "server_sign_in_timed_out",
      "server_sign_in_failed",
      "server_key_not_revoked",
      "bundled_model_unavailable",
    ]) {
      expect(errorCopy(code).title, code).not.toBe(unknown);
    }
  });

  it("says that a moved folder was followed", () => {
    expect(activityLabel("destination_followed", null)).toBe("옮긴 백업 폴더를 따라갔습니다");
  });
});
