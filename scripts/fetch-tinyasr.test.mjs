// @vitest-environment node
import { createHash } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath, pathToFileURL } from "node:url";
import { gzipSync } from "node:zlib";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

const script = fileURLToPath(new URL("./fetch-tinyasr.sh", import.meta.url));
const licenses = ["NOTICE.txt", "SileroVAD-LICENSE.txt", "TinyASR-LICENSE.txt"];
const plain = Buffer.from("model bytes");
const packed = gzipSync(plain);
const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");

let root, server, cache, out;

beforeEach(() => {
  root = mkdtempSync(path.join(tmpdir(), "fetch-tinyasr-"));
  server = path.join(root, "server");
  cache = path.join(root, "cache");
  out = path.join(root, "out");
  mkdirSync(server);
  writeFileSync(path.join(server, "m.bin.gz"), packed);
});
afterEach(() => rmSync(root, { recursive: true, force: true }));

// Sources the script and points it at a one-model table and a folder instead of the network.
function run(command, baseUrl = pathToFileURL(server).href) {
  return spawnSync(
    "/bin/bash",
    [
      "-c",
      `set -euo pipefail
source "$1"
BASE_URL="$2" CACHE="$3"
models() { echo "m.bin ${sha256(packed)} ${sha256(plain)}"; }
${command} "$4"`,
      "bash",
      script,
      baseUrl,
      cache,
      out,
    ],
    { encoding: "utf8" },
  );
}

describe("fetch-tinyasr.sh", () => {
  it("puts the unpacked model and the license texts into the folder", () => {
    expect(run("fetch").status).toBe(0);
    expect(readFileSync(path.join(out, "m.bin"))).toEqual(plain);
    expect(readdirSync(out).sort()).toEqual([...licenses, "m.bin"].sort());
    expect(run("check").status).toBe(0);
  });

  it("refuses a download with the wrong hash and keeps none of it", () => {
    writeFileSync(path.join(server, "m.bin.gz"), gzipSync("tampered"));
    const result = run("fetch");
    expect(result.status).not.toBe(0);
    expect(result.stderr).toMatch(/does not match its checksum/);
    expect(readdirSync(cache)).toEqual([]);
    expect(existsSync(path.join(out, "m.bin"))).toBe(false);
  });

  it("fetches a corrupted cache file again", () => {
    mkdirSync(cache);
    writeFileSync(path.join(cache, "m.bin.gz"), "truncated");
    expect(run("fetch").status).toBe(0);
    expect(readFileSync(path.join(cache, "m.bin.gz"))).toEqual(packed);
  });

  it("needs no network once the cache is warm", () => {
    expect(run("fetch").status).toBe(0);
    rmSync(out, { recursive: true });
    const offline = run("fetch", pathToFileURL(path.join(root, "gone")).href);
    expect(offline.status).toBe(0);
    expect(readFileSync(path.join(out, "m.bin"))).toEqual(plain);
  });

  it("checks a folder against the model and license hashes", () => {
    expect(run("fetch").status).toBe(0);
    writeFileSync(path.join(out, "m.bin"), "changed");
    expect(run("check").stderr).toMatch(/m\.bin is missing or does not match/);
    expect(run("fetch").status).toBe(0);
    rmSync(path.join(out, "NOTICE.txt"));
    expect(run("check").stderr).toMatch(/NOTICE\.txt is missing/);
  });

  it("asks for a folder", () => {
    for (const args of [[], ["--check"], ["--bogus"]]) {
      const result = spawnSync("/bin/bash", [script, ...args], {
        encoding: "utf8",
      });
      expect(result.status).toBe(2);
      expect(result.stderr).toMatch(/Usage/);
    }
  });
});
