// @vitest-environment node
import { once } from "node:events";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { spawn } from "node:child_process";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const script = fileURLToPath(
  new URL("./stop-local-apps.sh", import.meta.url),
);

describe.skipIf(process.platform !== "darwin")("stop-local-apps.sh", () => {
  it("stops the helpers of the installed app and no other copy", async () => {
    const root = mkdtempSync(path.join(tmpdir(), "stop-local-apps-"));
    const bin = path.join(root, "Backup Mic.app", "Contents", "MacOS");
    // Stand-ins that only look like these programs in the process list.
    const pretend = (program, args = []) =>
      spawn("/bin/sleep", [...args, "30"], { argv0: program, stdio: "ignore" });
    const cohere = pretend(path.join(bin, "cohere-helper"));
    const whisper = pretend(path.join(bin, "backup-mic"), ["1"]);
    const other = pretend(path.join(root, "elsewhere", "cohere-helper"));
    try {
      const stopped = [once(cohere, "exit"), once(whisper, "exit")];
      const run = spawn("/bin/bash", [
        script,
        "com.example.stop-test",
        "com.example.stop-test-legacy",
        path.join(bin, "backup-mic"),
        path.join(root, "legacy"),
      ]);
      const [status] = await once(run, "exit");
      expect(status).toBe(0);
      for (const [, signal] of await Promise.all(stopped)) {
        expect(signal).toBe("SIGTERM");
      }
      expect(other.exitCode).toBeNull();
      expect(other.signalCode).toBeNull();
    } finally {
      for (const child of [cohere, whisper, other]) child.kill("SIGKILL");
      rmSync(root, { recursive: true, force: true });
    }
  }, 20_000);
});
