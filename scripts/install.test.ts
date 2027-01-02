// Runs install.sh for macOS and Linux against a stand-in for GitHub's split repos.
// On a Mac it uses the real disk image tools, elsewhere fakes of them.
// Run: HEXU_BINARY=<hexu-cli checkout>/target/debug/hexu node --test scripts/install.test.ts
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { chmodSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, readlinkSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";

const SCRIPT = join(import.meta.dirname, "..", "install.sh");
const IS_MAC = process.platform === "darwin";
const HOST = IS_MAC && process.arch === "x64" ? "darwin-x64" : "darwin-arm64";
const HEXU = `hexu-${HOST}`;
const SERVER = `hexu-server-${HOST}`;
const LEGACY_PASEO = `hexud-${HOST}`;
const DMG = "hexu-ui-macos.dmg";
const CLI_REPO = "/hexuai/hexu-cli";
const UI_REPO = "/hexuai/hexu-ui";
const PACKAGES_REPO = "/hexuai/hexu";
const SERVER_REPO = "/hexuai/hexu-server";
const realBackend = process.env.HEXU_E2E_BACKEND;

type ApiRelease = { tag_name: string; draft?: boolean; prerelease?: boolean; assets: Array<{ name: string }> };

const root = mkdtempSync(join(tmpdir(), "install-test-"));
const files = new Map<string, Buffer>();
const tagsByRepo = new Map<string, string[]>();
const latestByRepo = new Map<string, string>();
const apiReleasesByRepo = new Map<string, ApiRelease[] | null>();
let broken = "";
let brokenStatus = 500;
/** Downloads that drop the connection this many more times. */
const flaky = new Map<string, number>();

const server = createServer((request, response) => {
  const path = request.url!;
  if (broken !== "" && path.includes(broken)) return response.writeHead(brokenStatus).end();
  const drops = flaky.get(path) ?? 0;
  if (request.method === "GET" && drops > 0) {
    flaky.set(path, drops - 1);
    return request.socket.destroy();
  }

  for (const repo of [CLI_REPO, UI_REPO, PACKAGES_REPO, SERVER_REPO]) {
    if (path.startsWith(`/repos${repo}/releases`)) {
      const list = apiReleasesByRepo.get(repo) ?? null;
      if (list === null) return response.writeHead(404).end();
      return response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(list));
    }
    if (path === `${repo}/releases/latest`) {
      const latest = latestByRepo.get(repo);
      if (latest === undefined) return response.writeHead(404).end();
      // "" is a repository without releases, which GitHub redirects to its release list.
      const page = latest === "" ? "releases" : `releases/tag/${latest}`;
      return response.writeHead(302, { location: `http://${request.headers.host}${repo}/${page}` }).end();
    }
    if (path === `${repo}/releases.atom`) {
      const tags = tagsByRepo.get(repo) ?? [];
      const link = (tag: string) => `  <link rel="alternate" type="text/html" href="https://github.com${repo}/releases/tag/${tag}"/>\n`;
      return response.end(`<feed>\n${tags.map(link).join("")}</feed>\n`);
    }
  }

  const body = files.get(path);
  return body === undefined ? response.writeHead(404).end() : response.end(body);
});

function program(path: string, text: string): void {
  writeFileSync(path, `#!/bin/sh\n${text}\n`);
  chmodSync(path, 0o755);
}

/** An image of an app that prints `version`. The fake tools take a tar file for one. */
function image(version: string, status = 0): Buffer {
  const folder = mkdtempSync(join(root, "image-"));
  const bin = join(folder, "disk", "hexu.app", "Contents", "MacOS");
  mkdirSync(bin, { recursive: true });
  program(join(bin, "hexu-ui"), `echo ${version}; exit ${status}`);
  const file = join(folder, DMG);
  if (IS_MAC) execFileSync("hdiutil", ["create", "-quiet", "-srcfolder", join(folder, "disk"), "-format", "ULFO", file]);
  else execFileSync("tar", ["-cf", file, "-C", join(folder, "disk"), "."]);
  return readFileSync(file);
}

function repoForAsset(name: string): string {
  if (name.startsWith("hexu-ui-")) return UI_REPO;
  if (name.startsWith("hexu-server-") || name.startsWith("hexud-")) return SERVER_REPO;
  return CLI_REPO;
}

function releaseIn(
  repo: string,
  tag: string,
  assets: Record<string, Buffer | string>,
  opts: { makeLatest?: boolean; draft?: boolean; prerelease?: boolean } = {},
): void {
  const isLatest = opts.makeLatest ?? true;
  if (!opts.draft && !opts.prerelease) {
    const list = tagsByRepo.get(repo) ?? [];
    list.unshift(tag);
    tagsByRepo.set(repo, list);
  }
  if (isLatest) latestByRepo.set(repo, tag);
  for (const [name, content] of Object.entries(assets)) {
    const bytes = Buffer.from(content);
    const sum = createHash("sha256").update(bytes).digest("hex");
    files.set(`${repo}/releases/download/${tag}/${name}`, bytes);
    files.set(`${repo}/releases/download/${tag}/${name}.sha256`, Buffer.from(`${sum}  ${name}\n`));
  }
  const api = apiReleasesByRepo.get(repo);
  if (api !== null && api !== undefined) {
    api.unshift({
      tag_name: tag,
      draft: opts.draft ?? false,
      prerelease: opts.prerelease ?? false,
      assets: Object.keys(assets).flatMap((name) => [{ name }, { name: `${name}.sha256` }]),
    });
  }
}

/** Convenience helper routing each asset to its corresponding split repository. */
function release(
  tag: string,
  assets: Record<string, Buffer | string>,
  opts: { makeLatest?: boolean; draft?: boolean; prerelease?: boolean } = {},
): void {
  const grouped = new Map<string, Record<string, Buffer | string>>();
  for (const [name, content] of Object.entries(assets)) {
    const repo = repoForAsset(name);
    const bucket = grouped.get(repo) ?? {};
    bucket[name] = content;
    grouped.set(repo, bucket);
  }
  for (const [repo, bucket] of grouped.entries()) {
    releaseIn(repo, tag, bucket, opts);
  }
}

/** A hexu that writes down its arguments. */
const hexu = (tag: string) => `#!/bin/sh\necho "${tag} $1 \${2##*/}" >> "$HEXU_PREFIX/calls"\n`;

function reset(enableApi = false): void {
  files.clear();
  tagsByRepo.clear();
  latestByRepo.clear();
  apiReleasesByRepo.clear();
  broken = "";
  brokenStatus = 500;
  flaky.clear();
  for (const repo of [CLI_REPO, UI_REPO, PACKAGES_REPO, SERVER_REPO]) {
    tagsByRepo.set(repo, []);
    apiReleasesByRepo.set(repo, enableApi ? [] : null);
  }
}

type InstallFixture = {
  existing?: "home" | "system" | "none";
  writableSystemApps?: boolean;
  interruptedHomeApp?: string;
  linux?: boolean;
  env?: Record<string, string>;
};

/** Runs the script in a new isolated home and system Applications directory. */
async function install(opts: InstallFixture = {}) {
  const existing = opts.existing ?? "home";
  const home = mkdtempSync(join(root, "home "));
  const systemApps = join(home, "system-apps");
  if (opts.writableSystemApps || existing === "system") {
    mkdirSync(systemApps, { recursive: true });
  }
  const seed = (folder: string, name = "hexu.app") => {
    const bundle = join(folder, name);
    mkdirSync(join(bundle, "Contents", "MacOS"), { recursive: true });
    program(join(bundle, "Contents", "MacOS", "hexu-ui"), "echo old");
  };
  if (existing === "home") seed(join(home, "Applications"), opts.interruptedHomeApp);
  if (existing === "system") seed(systemApps);

  const targetFolder =
    existing === "system" || (existing === "none" && opts.writableSystemApps)
      ? systemApps
      : join(home, "Applications");
  const app = join(targetFolder, "hexu.app");

  const env: Record<string, string> = {
    ...(process.env as Record<string, string>),
    DISPLAY: "",
    WAYLAND_DISPLAY: "",
    HOME: home,
    HEXU_PREFIX: join(home, "prefix"),
    HEXU_HOME: join(home, ".hexu"),
    PASEO_HOME: join(home, ".paseo"),
    HEXU_SYSTEM_APPLICATIONS: systemApps,
    HEXU_GITHUB: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
    PATH: `${opts.linux ? `${join(root, "linux-bin")}:` : IS_MAC ? "" : `${join(root, "bin")}:`}${process.env.PATH}`,
    ...opts.env,
  };
  // From standard input, as `curl | sh` does. A child that reads it would eat the script.
  const child = spawn("sh", [], { env, stdio: ["pipe", "pipe", "pipe"] });
  child.stdin.end(readFileSync(SCRIPT));
  let output = "";
  for (const stream of [child.stdout, child.stderr]) stream.on("data", (data) => (output += data));
  const status = await new Promise<number | null>((resolve) => child.on("close", resolve));
  const text = (path: string) => (existsSync(path) ? readFileSync(path, "utf8") : undefined);
  const runVersion = (bundle: string) => {
    const exe = join(bundle, "Contents", "MacOS", "hexu-ui");
    return existsSync(exe) ? execFileSync(exe, { encoding: "utf8" }).trim() : undefined;
  };
  return {
    status,
    output,
    app,
    prefix: env.HEXU_PREFIX,
    version: runVersion(app),
    calls: text(join(home, "prefix", "calls")),
    record: text(join(home, "prefix", "opt", "hexu", "hexu-ui-macos.json")),
    applications: existsSync(targetFolder) ? readdirSync(targetFolder) : [],
    commands: existsSync(join(home, "prefix", "bin")) ? readdirSync(join(home, "prefix", "bin")) : [],
  };
}

before(async () => {
  const bin = join(root, "bin");
  mkdirSync(bin);
  const linuxBin = join(root, "linux-bin");
  mkdirSync(linuxBin);
  program(join(linuxBin, "uname"), 'case "$1" in -s) echo Linux ;; *) echo x86_64 ;; esac');
  program(join(bin, "uname"), 'case "$1" in -s) echo Darwin ;; *) echo arm64 ;; esac');
  // attach: the mount point and the image are the last two arguments.
  program(join(bin, "hdiutil"), 'cat; [ "$1" = attach ] || exit 0\nwhile [ $# -gt 2 ]; do shift; done\ntar -xf "$2" -C "$1"');
  program(join(bin, "ditto"), 'cp -R "$1" "$2"');
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
});

after(() => {
  server.close();
  rmSync(root, { recursive: true, force: true });
});

test("headless install, update, rollback and status with a real daemon", {
  skip: !realBackend,
  timeout: 120_000,
}, async () => {
  assert.ok(realBackend && existsSync(realBackend));
  const binary = process.env.HEXU_BINARY;
  assert.ok(binary && existsSync(binary));
  const home = mkdtempSync(join(root, "headless-"));
  const prefix = join(home, "prefix");
  const paseo = join(home, "daemon");
  const tools = join(home, "bin");
  mkdirSync(tools);
  mkdirSync(paseo);
  const config = join(paseo, "config.json");
  writeFileSync(config, '{"daemon":{"listen":"127.0.0.1:0","relay":{"enabled":false}}}\n');
  program(join(tools, "systemctl"), 'printf "%s\\n" "$*" >> "$HOME/systemctl.calls"; exit 1');
  const env = {
    PATH: `${tools}:${process.env.PATH}`,
    HOME: home,
    HEXU_HOME: join(home, "hexu"),
    HEXU_PREFIX: prefix,
    HEXU_GITHUB: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
    HEXU_E2E_BACKEND: realBackend,
    HEXU_E2E_NODE: process.execPath,
    PASEO_HOME: paseo,
    PASEO_LISTEN: "127.0.0.1:0",
    PASEO_RELAY_ENABLED: "0",
    PASEO_LAN_DISCOVERY: "0",
    PASEO_DICTATION_ENABLED: "0",
    PASEO_VOICE_MODE_ENABLED: "0",
    XDG_CONFIG_HOME: join(home, "config"),
    XDG_DATA_HOME: join(home, "data"),
    XDG_STATE_HOME: join(home, "state"),
    XDG_CACHE_HOME: join(home, "cache"),
    XDG_RUNTIME_DIR: join(home, "run"),
    DBUS_SESSION_BUS_ADDRESS: "unix:path=/nonexistent",
  };
  const run = async (...args: string[]) => {
    const child = spawn(binary, ["--json", ...args], {
      cwd: home, env, stdio: ["ignore", "pipe", "pipe"], timeout: 30_000,
    });
    let stdout = "";
    let stderr = "";
    child.stdout.setEncoding("utf8").on("data", (chunk) => { stdout += chunk; });
    child.stderr.setEncoding("utf8").on("data", (chunk) => { stderr += chunk; });
    const code = await new Promise<number | null>((resolve, reject) => {
      child.once("error", reject);
      child.once("close", resolve);
    });
    assert.equal(code, 0, `hexu ${args.join(" ")}\n${stdout}${stderr}`);
    return JSON.parse(stdout);
  };
  const bundle = (version: string) => `#!/bin/sh
set -eu
case "$1" in --unpack=*) ;; *) exit 1 ;; esac
mkdir "\${1#--unpack=}" && cd "\${1#--unpack=}"
cat > hexud <<'EOF'
#!/bin/sh
exec "$HEXU_E2E_NODE" "$HEXU_E2E_BACKEND" "$@"
EOF
chmod 755 hexud
printf '%s\n' '${JSON.stringify({ version })}' > package.json
`;
  const checkRunning = async (tag: string) => {
    const running = await run("status");
    assert.equal(running.tag, tag);
    assert.equal(running.daemon.status, "healthy");
    assert.ok(running.daemon.pid > 0);
    assert.ok(running.daemon.worker_pid > 0);
    const endpoint = /^127\.0\.0\.1:(\d+)$/.exec(running.daemon.listen);
    assert.ok(endpoint && Number(endpoint[1]) > 1024 && Number(endpoint[1]) !== 6767);
    const health = await fetch(`http://${running.daemon.listen}/api/health`, {
      signal: AbortSignal.timeout(5_000),
    });
    assert.equal(health.status, 200);
    assert.equal((await health.json()).status, "ok");
  };

  const oldTag = "hexu-server-v90.0.1";
  const newTag = "hexu-server-v90.0.2";
  reset(true);
  releaseIn(SERVER_REPO, oldTag, { "hexu-server-linux-x64": bundle("90.0.1") });
  try {
    await run("install");
    assert.equal((await run("status")).daemon.status, "stopped");
    const savedConfig = readFileSync(config);
    assert.equal((await run("migrate", "--fix", "--dry-run")).changed, false);
    assert.deepEqual(readFileSync(config), savedConfig);
    await run("config", "set", "sandbox", "none");
    await run("start");
    await checkRunning(oldTag);
    // This fixture starts a Node supervisor whose executable is outside the installed release.
    await run("stop", "--force");

    releaseIn(SERVER_REPO, newTag, { "hexu-server-linux-x64": bundle("90.0.2") });
    await run("update", "--only-daemon");
    assert.equal((await run("status")).tag, newTag);
    await run("rollback");
    await run("start");
    await checkRunning(oldTag);
    await run("stop", "--force");
    assert.equal((await run("status")).daemon.status, "stopped");
    assert.equal(existsSync(join(home, "config", "systemd", "user", "hexu.service")), false);
    const serviceCalls = join(home, "systemctl.calls");
    if (existsSync(serviceCalls)) {
      assert.doesNotMatch(readFileSync(serviceCalls, "utf8"), /\b(enable|start|restart|stop)\b/);
    }
  } finally {
    await run("stop", "--force").catch(() => {});
  }
});

test("installs hexu, hexu-server and hexu.app from split repositories", async () => {
  reset(true);
  releaseIn(CLI_REPO, "hexu-v1.1.7", { [HEXU]: hexu("hexu-v1.1.7") });
  releaseIn(SERVER_REPO, "hexu-server-v0.23.2-1", { [SERVER]: "daemon" });
  releaseIn(UI_REPO, "hexu-ui-v1.1.14", { [DMG]: image("one") });
  const done = await install();
  assert.equal(done.status, 0, done.output);
  assert.equal(done.calls, "hexu-v1.1.7 install \n");
  assert.equal(done.version, "one");
  assert.deepEqual(done.applications, ["hexu.app"], "a draft stays");
  assert.deepEqual(done.commands, ["hexu"]);
  const sum = createHash("sha256").update(files.get(`${UI_REPO}/releases/download/hexu-ui-v1.1.14/${DMG}`)!).digest("hex");
  assert.deepEqual(JSON.parse(done.record!), { tag: "hexu-ui-v1.1.14", sha256: sum, path: done.app });
});

/** hexu-ui 1.1.17 with its own packages, and 1.1.18 with programs only. */
function splitUi(): void {
  releaseIn(CLI_REPO, "hexu-v1.1.7", { [HEXU]: hexu("hexu-v1.1.7") });
  releaseIn(SERVER_REPO, "hexu-server-v0.23.2-1", { [SERVER]: "daemon" });
  releaseIn(UI_REPO, "hexu-ui-v1.1.17", { "hexu-ui-linux-x64": "", [DMG]: image("1.1.17") });
  releaseIn(UI_REPO, "hexu-ui-v1.1.18", { "hexu-ui-linux-x64": "" });
  releaseIn(PACKAGES_REPO, "hexu-installer-v9.0.0", { "hexu-installer-windows-x64.exe": "" });
}

for (const api of [true, false]) {
  const how = api ? "with" : "without";

  test(`takes the macOS app from the unified desktop release, ${how} the releases API`, async () => {
    reset(api);
    splitUi();
    releaseIn(PACKAGES_REPO, "hexu-packages-v1.1.18", {
      "hexu-installer-windows-x64.exe": "installer",
      "hexu-ui-linux-x64.AppImage": "appimage",
      "hexu-ui-linux-x64.flatpak": "flatpak",
      [DMG]: image("1.1.18"),
    });
    const done = await install();
    assert.equal(done.status, 0, done.output);
    assert.equal(done.version, "1.1.18");
    assert.match(done.output, /Downloading hexu-ui-macos\.dmg from hexu-packages-v1\.1\.18/);
    const sum = createHash("sha256").update(files.get(`${PACKAGES_REPO}/releases/download/hexu-packages-v1.1.18/${DMG}`)!).digest("hex");
    // hexu-ui knows itself by this tag.
    assert.deepEqual(JSON.parse(done.record!), { tag: "hexu-ui-v1.1.18", sha256: sum, path: done.app });
  });

  test(`takes the macOS app of hexu-ui 1.1.17 until there is a package release, ${how} the releases API`, async () => {
    reset(api);
    splitUi();
    const done = await install();
    assert.equal(done.status, 0, done.output);
    assert.equal(done.version, "1.1.17");
    assert.equal(JSON.parse(done.record!).tag, "hexu-ui-v1.1.17");
  });

  test(`keeps using the older macOS app when only the new checksum exists, ${how} the releases API`, async () => {
    reset(api);
    splitUi();
    const tag = "hexu-packages-v1.1.18";
    releaseIn(PACKAGES_REPO, tag, { "hexu-ui-linux-x64.AppImage": "appimage" }, { makeLatest: false });
    const path = `${PACKAGES_REPO}/releases/download/${tag}/${DMG}`;
    files.set(`${path}.sha256`, Buffer.from(`${"1".repeat(64)}  ${DMG}\n`));
    apiReleasesByRepo.get(PACKAGES_REPO)?.[0].assets.push({ name: `${DMG}.sha256` });

    const done = await install();
    assert.equal(done.status, 0, done.output);
    assert.equal(done.version, "1.1.17");
    assert.equal(JSON.parse(done.record!).tag, "hexu-ui-v1.1.17");
  });
}

test("finds the newer macOS app when only the list of packages is unavailable", async () => {
  reset(true);
  splitUi();
  releaseIn(PACKAGES_REPO, "hexu-packages-v1.1.18", { [DMG]: image("1.1.18") }, { makeLatest: false });
  apiReleasesByRepo.set(PACKAGES_REPO, null);
  const done = await install();
  assert.equal(done.status, 0, done.output);
  assert.equal(done.version, "1.1.18");
});

test("keeps the app if the package does not match its checksum", async () => {
  reset(true);
  splitUi();
  releaseIn(PACKAGES_REPO, "hexu-packages-v1.1.18", { [DMG]: image("1.1.18") }, { makeLatest: false });
  files.set(`${PACKAGES_REPO}/releases/download/hexu-packages-v1.1.18/${DMG}`, Buffer.from("damaged"));
  const done = await install();
  assert.equal(done.status, 1);
  assert.match(done.output, /Could not download hexu-ui-macos\.dmg/);
  assert.equal(done.version, "old");
  assert.equal(done.record, undefined);
});

test("installs into /Applications when writable and falls back to ~/Applications", async () => {
  reset();
  release("v1-1", { [HEXU]: hexu("v1-1"), [DMG]: image("one") });
  const systemDone = await install({ existing: "none", writableSystemApps: true });
  assert.equal(systemDone.status, 0, systemDone.output);
  assert.equal(systemDone.version, "one");
  assert.deepEqual(systemDone.applications, ["hexu.app"]);
  assert.equal(JSON.parse(systemDone.record!).path, systemDone.app);

  const userDone = await install({ existing: "none", writableSystemApps: false });
  assert.equal(userDone.status, 0, userDone.output);
  assert.equal(userDone.version, "one");
  assert.deepEqual(userDone.applications, ["hexu.app"]);
  assert.equal(JSON.parse(userDone.record!).path, userDone.app);
});

test("recovers an interrupted Mac app install in its original folder", async () => {
  reset();
  releaseIn(CLI_REPO, "hexu-v1.0.0", { [HEXU]: hexu("hexu-v1.0.0") });
  for (const name of [".hexu.app.old.42", ".hexu.app.42.old"]) {
    const done = await install({ writableSystemApps: true, interruptedHomeApp: name });
    assert.equal(done.version, "old", done.output);
    assert.deepEqual(done.applications, ["hexu.app"]);
  }
});

test("replaces an app in /Applications and takes its folder over ~/Applications", async () => {
  reset();
  release("v1-1", { [HEXU]: hexu("v1-1"), [DMG]: image("two") });
  const done = await install({ existing: "system" });
  assert.equal(done.status, 0, done.output);
  assert.equal(done.version, "two");
  assert.deepEqual(done.applications, ["hexu.app"]);
  assert.equal(JSON.parse(done.record!).path, done.app);
});

test("takes older macOS files via Atom when latest lacks them and prefers hexu-server with hexud fallback", async () => {
  reset();
  releaseIn(CLI_REPO, "hexu-v1.1.1", { [HEXU]: hexu("hexu-v1.1.1") });
  releaseIn(CLI_REPO, "hexu-v1.1.2", { [HEXU]: hexu("hexu-v1.1.2") });
  releaseIn(CLI_REPO, "hexu-v1.1.3", { "hexu-linux-x64": "" });
  tagsByRepo.get(CLI_REPO)!.unshift("hexu-v1.1.4"); // newer than latest is not installed

  releaseIn(SERVER_REPO, "v0.23.2-hexu-1", { [LEGACY_PASEO]: "legacy-daemon" });
  releaseIn(SERVER_REPO, "hexu-server-v0.23.2-1", { [SERVER]: "new-daemon" });
  releaseIn(SERVER_REPO, "hexu-server-v0.23.2-2", { "hexu-server-linux-x64": "" });

  releaseIn(UI_REPO, "hexu-ui-v1.1.1", { [DMG]: image("one") });
  releaseIn(UI_REPO, "hexu-ui-v1.1.2", { "hexu-ui-linux-x64": "" });

  const done = await install();
  assert.equal(done.status, 0, done.output);
  assert.equal(done.calls, `hexu-v1.1.2 install ${SERVER}\n`);
  assert.equal(done.version, "one");
  assert.equal(JSON.parse(done.record!).tag, "hexu-ui-v1.1.1");

  // Also verify graceful fallback to legacy hexud-<host> when hexu-server-<host> is absent.
  reset();
  releaseIn(CLI_REPO, "hexu-v1.1.2", { [HEXU]: hexu("hexu-v1.1.2") });
  releaseIn(SERVER_REPO, "v0.23.2-hexu-1", { [LEGACY_PASEO]: "legacy-daemon" });
  releaseIn(SERVER_REPO, "v0.23.2-hexu-2", { "hexud-linux-x64": "" });
  releaseIn(UI_REPO, "hexu-ui-v1.1.1", { [DMG]: image("legacy-ok") });
  const fallback = await install();
  assert.equal(fallback.status, 0, fallback.output);
  assert.equal(fallback.calls, `hexu-v1.1.2 install ${LEGACY_PASEO}\n`);
  assert.equal(fallback.version, "legacy-ok");
});

test("installs the daemon and fails if no release has hexu-ui", async () => {
  reset();
  releaseIn(CLI_REPO, "hexu-v1.0.0", { [HEXU]: hexu("hexu-v1.0.0") });
  releaseIn(SERVER_REPO, "hexu-server-v0.23.2-1", { [SERVER]: "daemon" });
  const done = await install({ existing: "none" });
  assert.equal(done.status, 1);
  assert.match(done.output, /hexu\.app could not be installed\.\n$/);
  assert.equal(done.calls, "hexu-v1.0.0 install \n");
  assert.equal(done.version, undefined);
});

test("keeps the old app if the new one is damaged or does not start", async () => {
  reset();
  release("v1-1", { [HEXU]: hexu("v1-1"), [DMG]: image("one", 1) });
  let done = await install();
  assert.equal(done.status, 1);
  assert.match(done.output, /does not start on this Mac/);
  assert.equal(done.version, "old");
  assert.deepEqual(done.applications, ["hexu.app"], "a draft stays");

  files.set(`${UI_REPO}/releases/download/v1-1/${DMG}`, Buffer.from("damaged"));
  done = await install();
  assert.equal(done.status, 1);
  assert.equal(done.version, "old");
  assert.equal(done.record, undefined);
  assert.equal(done.calls, "v1-1 install --output\n");
});

test("does not take a server error for a missing file", async () => {
  reset();
  releaseIn(CLI_REPO, "v1-1", { [HEXU]: hexu("v1-1") });
  releaseIn(CLI_REPO, "v1-2", { [HEXU]: hexu("v1-2") });
  broken = `v1-2/${HEXU}.sha256`;
  const done = await install();
  assert.equal(done.status, 1);
  assert.match(done.output, /HTTP 500/);
  assert.equal(done.calls, undefined);
});

test("says that nothing is there for macOS", async () => {
  reset();
  releaseIn(CLI_REPO, "hexu-v1.0.0", { "hexu-linux-x64": "" });
  const done = await install();
  assert.equal(done.status, 1);
  assert.match(done.output, new RegExp(`No release has ${HEXU} yet`));
});

test("resolves decoupled hexu-ui-v* release alongside hexu-server-v* release on macOS", async () => {
  reset(true);
  releaseIn(CLI_REPO, "hexu-v1.1.7", { [HEXU]: hexu("hexu-v1.1.7") });
  releaseIn(SERVER_REPO, "hexu-server-v0.23.2-1", { [SERVER]: "daemon" });
  releaseIn(UI_REPO, "v0.23.0-hexu-12", { [DMG]: image("0.23.0-hexu-12") });
  releaseIn(UI_REPO, "hexu-ui-v1.0.0", { [DMG]: image("1.0.0") }, { makeLatest: false });
  releaseIn(UI_REPO, "hexu-ui-v1.0.1", { "hexu-ui-linux-x64": "linux-only" }, { makeLatest: false });
  releaseIn(UI_REPO, "hexu-ui-v1.0.2", { [DMG]: image("draft-ui") }, { makeLatest: false, draft: true });
  releaseIn(UI_REPO, "hexu-ui-v1.0.2-rc1", { [DMG]: image("pre-ui") }, { makeLatest: false, prerelease: true });

  const done = await install();
  assert.equal(done.status, 0, done.output);
  assert.equal(done.calls, "hexu-v1.1.7 install \n");
  assert.equal(done.version, "1.0.0");
  assert.equal(JSON.parse(done.record!).tag, "hexu-ui-v1.0.0");
});

test("falls back cleanly to /releases/latest when the releases API is unavailable", async () => {
  reset(true);
  releaseIn(CLI_REPO, "hexu-v1.1.7", { [HEXU]: hexu("hexu-v1.1.7") });
  releaseIn(SERVER_REPO, "v0.23.0-hexu-12", { [LEGACY_PASEO]: "daemon" });
  releaseIn(UI_REPO, "v0.23.0-hexu-12", { [DMG]: image("0.23.0-hexu-12") });
  releaseIn(UI_REPO, "hexu-ui-v1.0.0", { [DMG]: image("1.0.0") }, { makeLatest: false });
  for (const repo of [CLI_REPO, UI_REPO, PACKAGES_REPO, SERVER_REPO]) {
    apiReleasesByRepo.set(repo, null); // Simulate GitHub API 404/unavailable.
  }

  const done = await install();
  assert.equal(done.status, 0, done.output);
  assert.equal(done.calls, "hexu-v1.1.7 install \n");
  assert.equal(done.version, "0.23.0-hexu-12");
  assert.equal(JSON.parse(done.record!).tag, "v0.23.0-hexu-12");
});

test("uses the previous macOS server when the latest release only has its checksum", async () => {
  reset();
  const older = "hexu-server-v1.0.3";
  const latest = "hexu-server-v1.0.5";
  releaseIn(CLI_REPO, "hexu-v1.1.16", { [HEXU]: hexu("hexu-v1.1.16") });
  releaseIn(UI_REPO, "hexu-ui-v1.1.18", { [DMG]: image("1.1.18") });
  releaseIn(SERVER_REPO, older, { [SERVER]: "daemon" });
  releaseIn(SERVER_REPO, latest, { [`${SERVER}.sha256`]: `${"a".repeat(64)}  ${SERVER}\n` });

  const done = await install();
  assert.equal(done.status, 0, done.output);
  assert.ok(done.output.includes(`Downloading ${SERVER} from ${older}`), done.output);
});

test("installs newer decoupled hexu-ui-v* binary on Linux x64 from hexuai/hexu-ui", async () => {
  if (IS_MAC) return;
  reset(true);
  const linuxHexu = `#!/bin/sh
mkdir -p "$HEXU_PREFIX/opt/hexu/paseo-0.23.0/bin" "$HEXU_PREFIX/bin"
ln -sfn paseo-0.23.0 "$HEXU_PREFIX/opt/hexu/current"
printf '#!/bin/sh\\necho hexu-ui-old\\n' > "$HEXU_PREFIX/opt/hexu/current/hexu-ui"
chmod 755 "$HEXU_PREFIX/opt/hexu/current/hexu-ui"
printf 'v0.23.0-hexu-12\\n' > "$HEXU_PREFIX/opt/hexu/current/.hexu-ui-tag"
ln -sfn "$HEXU_PREFIX/opt/hexu/current/hexu-ui" "$HEXU_PREFIX/bin/hexu-ui"
echo "hexu-v1.1.7 $1" >> "$HEXU_PREFIX/calls"
`;
  const linuxUiNew = `#!/bin/sh
if [ "$1" = "--version" ]; then echo "hexu-ui 1.0.1"; exit 0; fi
if [ "$1" = "desktop-files" ]; then exit 0; fi
echo "hexu-ui-1.0.1"
`;
  releaseIn(CLI_REPO, "hexu-v1.1.7", { "hexu-linux-x64": linuxHexu });
  releaseIn(UI_REPO, "v0.23.0-hexu-12", { "hexu-ui-linux-x64": "#!/bin/sh\necho old\n" });
  releaseIn(UI_REPO, "hexu-ui-v1.0.0", { "hexu-ui-linux-x64": "#!/bin/sh\necho 1.0.0\n" }, { makeLatest: false });
  releaseIn(UI_REPO, "hexu-ui-v1.0.1", { "hexu-ui-linux-x64": linuxUiNew }, { makeLatest: false });

  const done = await install({ linux: true, existing: "none" });
  assert.equal(done.status, 0, done.output);
  assert.equal(done.calls, "hexu-v1.1.7 install\n");
  assert.equal(
    readFileSync(join(done.prefix, "opt", "hexu", "current", ".hexu-ui-tag"), "utf8").trim(),
    "hexu-ui-v1.0.1",
  );
  assert.equal(
    execFileSync(join(done.prefix, "bin", "hexu-ui"), ["--version"], { encoding: "utf8" }).trim(),
    "hexu-ui 1.0.1",
  );
});

test("installs the Linux CLI, UI and skills when no daemon release is published", async () => {
  reset(true);
  releaseIn(CLI_REPO, "hexu-v1.1.7", {
    "hexu-linux-x64": `#!/bin/sh
case "$*" in
  "install --output text") echo "hexu: no release found for linux-x64" >&2; exit 1 ;;
  "skills install --all --output text") echo "skills install --all" > "$HEXU_PREFIX/calls" ;;
  *) exit 1 ;;
esac
`,
  });
  releaseIn(UI_REPO, "hexu-ui-v1.0.1", { "hexu-ui-linux-x64": "#!/bin/sh\necho hexu-ui 1.0.1\n" });

  const done = await install({ linux: true, existing: "none" });
  assert.equal(done.status, 0, done.output);
  assert.match(done.output, /hexu-server is not published for linux-x64 yet/);
  assert.deepEqual(done.commands, ["hexu", "hexu-ui"]);
  assert.equal(done.calls, "skills install --all\n");
  assert.equal(
    execFileSync(join(done.prefix, "bin", "hexu-ui"), ["--version"], { encoding: "utf8" }).trim(),
    "hexu-ui 1.0.1",
  );
  assert.equal(
    readFileSync(join(done.prefix, "opt", "hexu", "hexu-ui", ".hexu-ui-tag"), "utf8").trim(),
    "hexu-ui-v1.0.1",
  );
  assert.equal(existsSync(join(done.prefix, "opt", "hexu", "current")), false);
});

test("Linux installer preserves other daemon install failures", async () => {
  reset(true);
  releaseIn(CLI_REPO, "hexu-v1.1.7", {
    "hexu-linux-x64": "#!/bin/sh\necho 'hexu: invalid checksum for hexu-server-linux-x64' >&2\nexit 7\n",
  });
  releaseIn(UI_REPO, "hexu-ui-v1.0.1", { "hexu-ui-linux-x64": "#!/bin/sh\necho hexu-ui 1.0.1\n" });

  const done = await install({ linux: true, existing: "none" });
  assert.equal(done.status, 7, done.output);
  assert.match(done.output, /invalid checksum/);
  assert.match(done.output, /To retry the server installation:/);
  assert.match(done.output, /^  HEXU_PREFIX=.*\/hexu' install$/m);
  assert.deepEqual(done.commands, ["hexu"]);
});

/** A macOS CLI whose `install` fails with `$DAEMON_ERROR`, beside releases without a daemon for macOS. */
function macWithoutDaemon(): void {
  reset(true);
  const cli = `#!/bin/sh
case "$*" in
  "install --output text") printf 'hexu: %s\\n' "$DAEMON_ERROR" >&2; exit 3 ;;
  "skills install --all --output text") echo "skills install --all" >> "$HEXU_PREFIX/calls" ;;
  *) exit 1 ;;
esac
`;
  releaseIn(CLI_REPO, "hexu-v1.1.7", { [HEXU]: cli });
  releaseIn(SERVER_REPO, "hexu-server-v0.23.2-1", { "hexu-server-linux-x64": "daemon" });
  releaseIn(UI_REPO, "hexu-ui-v1.1.14", { [DMG]: image("one") });
}

const github = () => `http://127.0.0.1:${(server.address() as AddressInfo).port}`;

test("installs the macOS CLI, app and skills when no daemon release is published", async () => {
  macWithoutDaemon();
  for (const error of [
    `no release found for ${HOST}`,
    `${github()}${SERVER_REPO}/releases/latest does not exist`,
    `${github()}${SERVER_REPO}/releases/download/hexu-server-v0.23.2-1/${LEGACY_PASEO}.sha256 does not exist`,
    `no release found for hexuai/hexu-server\nsee: ${github()}${SERVER_REPO}/releases`,
  ]) {
    const done = await install({ existing: "none", env: { DAEMON_ERROR: error } });
    assert.equal(done.status, 0, done.output);
    assert.match(done.output, new RegExp(`hexu-server is not published for ${HOST} yet`));
    assert.equal(done.version, "one");
    assert.deepEqual(done.commands, ["hexu"]);
    assert.equal(done.calls, "skills install --all\n");
    assert.match(done.output, /Open hexu\.app to connect to another computer/);
    assert.match(done.output, /Once hexu-server is published, run:/);
    assert.match(done.output, /^  HEXU_PREFIX=.*\/hexu' install$/m);
    assert.doesNotMatch(done.output, /setup starts the daemon/);
  }
});

test("macOS installer preserves other daemon install failures", async () => {
  macWithoutDaemon();
  const done = await install({ existing: "none", env: { DAEMON_ERROR: "cannot reach github.com" } });
  assert.equal(done.status, 3, done.output);
  assert.match(done.output, /cannot reach github\.com/);
  assert.match(done.output, /To retry the server installation:/);
  assert.match(done.output, /^  HEXU_PREFIX=.*\/hexu' install$/m);
  assert.equal(done.calls, undefined);
});

test("does not claim a daemon when neither it nor the macOS app is installed", async () => {
  macWithoutDaemon();
  broken = `${DMG}.sha256`;
  const done = await install({ existing: "none", env: { DAEMON_ERROR: `no release found for ${HOST}` } });
  assert.equal(done.status, 1, done.output);
  assert.match(done.output, /The hexu command is installed\.\nhexu\.app could not be installed\./);
});

/** A Linux CLI that records its calls, and a UI that answers `--version`. */
function linuxRelease(ui = "#!/bin/sh\necho hexu-ui 1.0.1\n"): void {
  reset(true);
  // Like `hexu install`, it leaves a current release for the desktop client to go into.
  const cli = `#!/bin/sh\necho "hexu-v1.1.7 $1" >> "$HEXU_PREFIX/calls"\nmkdir -p "$HEXU_PREFIX/opt/hexu/current"\n`;
  releaseIn(CLI_REPO, "hexu-v1.1.7", { "hexu-linux-x64": cli });
  releaseIn(UI_REPO, "hexu-ui-v1.0.1", { "hexu-ui-linux-x64": ui });
}

test("retries a download that breaks off", async () => {
  if (IS_MAC) return;
  linuxRelease();
  flaky.set(`${CLI_REPO}/releases/download/hexu-v1.1.7/hexu-linux-x64`, 2);
  const done = await install({ linux: true, existing: "none" });
  assert.equal(done.status, 0, done.output);
  assert.match(done.output, /failed, trying again/);
  assert.equal(done.calls, "hexu-v1.1.7 install\n");
});

test("says how to retry when a download keeps failing, and installs nothing", async () => {
  if (IS_MAC) return;
  linuxRelease();
  flaky.set(`${CLI_REPO}/releases/download/hexu-v1.1.7/hexu-linux-x64`, 99);
  const done = await install({ linux: true, existing: "none" });
  assert.notEqual(done.status, 0);
  assert.match(done.output, /Could not download hexu-linux-x64.*run the installer again/);
  assert.deepEqual(done.commands, []);
});

test("tells an unreachable GitHub apart from a missing release", async () => {
  if (IS_MAC) return;
  reset();
  const done = await install({ linux: true, env: { HEXU_GITHUB: "http://127.0.0.1:1" } });
  assert.notEqual(done.status, 0);
  assert.match(done.output, /Could not reach http:\/\/127\.0\.0\.1:1\. Check your internet connection or proxy/);
  assert.doesNotMatch(done.output, /No release/);
});

test("names rate limiting", async () => {
  if (IS_MAC) return;
  linuxRelease();
  broken = "hexu-linux-x64.sha256";
  brokenStatus = 429;
  const done = await install({ linux: true, existing: "none" });
  assert.notEqual(done.status, 0);
  assert.match(done.output, /GitHub is limiting requests.*HTTP 429/);
});

test("ends with headless or desktop next steps", async () => {
  if (IS_MAC) return;
  linuxRelease();
  const headless = await install({ linux: true, existing: "none" });
  assert.match(headless.output, /Next steps:\n {2}hexu start/);
  assert.match(headless.output, /^  hexu pair --relay +enable relay and show a QR code$/m);
  assert.doesNotMatch(headless.output, /Run hexu-ui/);

  const desktop = await install({ linux: true, existing: "none", env: { DISPLAY: ":0" } });
  assert.match(desktop.output, /Next steps:\n {2}Run hexu-ui/);
});

test("prints runnable setup and retry commands for a custom prefix", async () => {
  if (IS_MAC) return;
  const prefix = join(root, "Hexu's files $(printf wrong)");
  const env = { HEXU_PREFIX: prefix };
  linuxRelease();
  const installed = await install({ linux: true, existing: "none", env });
  assert.equal(installed.status, 0, installed.output);
  const setup = installed.output.match(/^  export (?:PATH|HEXU_PREFIX)=.*$/gm);
  assert.equal(setup?.length, 2, installed.output);
  assert.equal(
    execFileSync("sh", ["-c", `${setup!.join("\n")}\nprintf '%s\\n' "$HEXU_PREFIX" "$(command -v hexu)"`], { encoding: "utf8" }),
    `${prefix}\n${join(prefix, "bin", "hexu")}\n`,
  );

  reset(true);
  releaseIn(CLI_REPO, "hexu-v1.1.8", {
    "hexu-linux-x64": `#!/bin/sh
if [ "$#" -gt 1 ]; then exit 7; fi
printf '%s\\n' "$1" "$HEXU_PREFIX"
`,
  });
  const failed = await install({ linux: true, existing: "none", env });
  assert.equal(failed.status, 7, failed.output);
  const retry = failed.output.match(/^  HEXU_PREFIX=.* install$/m);
  assert.ok(retry, failed.output);
  assert.equal(execFileSync("sh", ["-c", retry[0]], { encoding: "utf8" }), `install\n${prefix}\n`);
});

test("warns when the Linux desktop client does not run and keeps the rest", async () => {
  if (IS_MAC) return;
  linuxRelease("#!/bin/sh\nexit 127\n");
  const done = await install({ linux: true, existing: "none", env: { DISPLAY: ":0" } });
  assert.equal(done.status, 0, done.output);
  assert.match(done.output, /hexu-ui hexu-ui-v1\.0\.1 does not run on this system/);
  assert.deepEqual(done.commands, ["hexu"]);
  assert.match(done.output, /Next steps:\n {2}hexu start/);
});

test("points Windows shells to the installer", async () => {
  if (IS_MAC) return;
  const bin = join(root, "windows-bin");
  mkdirSync(bin, { recursive: true });
  program(join(bin, "uname"), 'case "$1" in -s) echo MINGW64_NT-10.0 ;; *) echo x86_64 ;; esac');
  const done = await install({ env: { PATH: `${bin}:${process.env.PATH}` } });
  assert.equal(done.status, 1);
  assert.match(done.output, /hexu-installer-windows-x64\.exe/);
});

test("macOS install.sh leaves existing Paseo.app and LaunchAgents untouched", async () => {
  reset();
  release("v1-1", { [HEXU]: hexu("v1-1"), [SERVER]: "daemon", [DMG]: image("one") });
  const home = mkdtempSync(join(root, "home-mac-existing-"));
  const appsDir = join(home, "Applications");
  const paseoAppExe = join(appsDir, "Paseo.app", "Contents", "MacOS", "Paseo");
  const launchAgentsDir = join(home, "Library", "LaunchAgents");
  const launchAgentPlist = join(launchAgentsDir, "sh.paseo.daemon.plist");
  mkdirSync(join(appsDir, "Paseo.app", "Contents", "MacOS"), { recursive: true });
  mkdirSync(launchAgentsDir, { recursive: true });
  const origPaseoApp = Buffer.from("#!/bin/sh\necho regular-paseo-app\n");
  const origPlist = Buffer.from("<plist><dict><key>Label</key><string>sh.paseo.daemon</string></dict></plist>\n");
  writeFileSync(paseoAppExe, origPaseoApp);
  chmodSync(paseoAppExe, 0o755);
  writeFileSync(launchAgentPlist, origPlist);

  const env = {
    ...process.env,
    HOME: home,
    HEXU_PREFIX: join(home, ".local"),
    HEXU_SYSTEM_APPLICATIONS: join(home, "nonexistent-system-apps"),
    HEXU_GITHUB: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
    PATH: `${IS_MAC ? "" : `${join(root, "bin")}:`}${process.env.PATH}`,
  };
  const child = spawn("sh", [], { env, stdio: ["pipe", "pipe", "pipe"] });
  child.stdin.end(readFileSync(SCRIPT));
  let output = "";
  for (const stream of [child.stdout, child.stderr]) stream.on("data", (data) => (output += data));
  const status = await new Promise<number | null>((resolve) => child.on("close", resolve));
  assert.equal(status, 0, output);
  assert.equal(Buffer.compare(readFileSync(paseoAppExe), origPaseoApp), 0);
  assert.equal(Buffer.compare(readFileSync(launchAgentPlist), origPlist), 0);
  assert.equal(existsSync(join(appsDir, "hexu.app", "Contents", "MacOS", "hexu-ui")), true);
});

test("install.sh + hexu install preserves an existing regular Paseo install byte-for-byte while installing side-by-side", async (t) => {
  if (process.platform === "win32") return;
  const realHost =
    process.platform === "darwin"
      ? process.arch === "x64"
        ? "darwin-x64"
        : "darwin-arm64"
      : process.platform === "linux" && process.arch === "x64"
        ? "linux-x64"
        : "";
  if (realHost === "") return;

  const binaryPath = process.env.HEXU_BINARY ?? join(import.meta.dirname, "..", "builds", `hexu-${realHost}`);
  if (!existsSync(binaryPath)) {
    assert.ok(!process.env.HEXU_BINARY, `${binaryPath} does not exist`);
    return t.skip("set HEXU_BINARY to a hexu executable");
  }
  const hexuBinary = readFileSync(binaryPath);
  const makeMockServer = (ver: string, innerBin = "hexu-server") =>
    [
      "#!/bin/sh",
      'case "$1" in --unpack=*) ;; *) exit 1 ;; esac',
      'mkdir "${1#--unpack=}" && cd "${1#--unpack=}" || exit 1',
      `printf '#!/bin/sh\\necho ${innerBin}-${ver}\\n' > ${innerBin}`,
      `chmod 755 ${innerBin}`,
      'printf \'{"version":"0.23.2"}\' > package.json',
      "mkdir -p plugins/sortie plugins/alias",
      'printf \'{"id":"sortie"}\' > plugins/sortie/paseo-plugin.json',
      `printf 'sortie-${ver}\\n' > plugins/sortie/index.server.ts`,
      'printf \'{"id":"alias"}\' > plugins/alias/paseo-plugin.json',
      `printf 'alias-${ver}\\n' > plugins/alias/index.server.ts`,
      "",
    ].join("\n");
  const mockLinuxUi = [
    "#!/bin/sh",
    'case "$1" in',
    '  --version) echo "hexu-ui 0.23.0"; exit 0 ;;',
    "  desktop-files)",
    '    printf \'[Desktop Entry]\\nName=hexu\\nExec=hexu-ui\\nIcon=hexu\\n\' > "$2/hexu.desktop"',
    '    : > "$2/hexu.png"',
    '    if [ "$#" -eq 4 ]; then',
    '      mkdir -p "$4/applications"',
    '      cp "$2/hexu.desktop" "$4/applications/hexu.desktop"',
    "    fi",
    "    exit 0 ;;",
    "  *) exit 1 ;;",
    "esac",
    "",
  ].join("\n");

  const runRealInstallSh = async (home: string) => {
    const prefix = join(home, ".local");
    const env = {
      ...process.env,
      HOME: home,
      XDG_CONFIG_HOME: join(home, ".config"),
      HEXU_HOME: join(home, ".hexu"),
      HEXU_PREFIX: prefix,
      PASEO_HOME: join(home, ".paseo"),
      HEXU_SYSTEM_APPLICATIONS: join(home, "nonexistent-system-apps"),
      HEXU_GITHUB: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
    };
    const child = spawn("sh", [], { env, stdio: ["pipe", "pipe", "pipe"] });
    child.stdin.end(readFileSync(SCRIPT));
    let output = "";
    for (const stream of [child.stdout, child.stderr]) stream.on("data", (data) => (output += data));
    const status = await new Promise<number | null>((resolve) => child.on("close", resolve));
    return { status, output, prefix };
  };

  reset();
  releaseIn(CLI_REPO, "hexu-v1.1.7", { [`hexu-${realHost}`]: hexuBinary });
  releaseIn(SERVER_REPO, "hexu-server-v0.23.2-1", { [`hexu-server-${realHost}`]: makeMockServer("v1") });
  if (realHost === "linux-x64") releaseIn(UI_REPO, "hexu-ui-v1.1.14", { "hexu-ui-linux-x64": mockLinuxUi });
  if (IS_MAC) releaseIn(UI_REPO, "hexu-ui-v1.1.14", { [DMG]: image("v1") });

  // Linux can install the CLI, UI and embedded skills without a matching daemon asset.
  if (realHost === "linux-x64") {
    const missingDaemonTag = latestByRepo.get(SERVER_REPO)!;
    latestByRepo.delete(SERVER_REPO);
    for (const missing of ["no release", "empty repository", "other platforms only"]) {
      if (missing === "empty repository") latestByRepo.set(SERVER_REPO, "");
      if (missing === "other platforms only") {
        releaseIn(SERVER_REPO, "hexu-server-v0.23.3", { "hexu-server-windows-x64.exe": "other host" });
      }
      const partialHome = mkdtempSync(join(root, "real-partial-"));
      const partial = await runRealInstallSh(partialHome);
      assert.equal(partial.status, 0, partial.output);
      assert.match(partial.output, /hexu-server is not published for linux-x64 yet/);
      assert.doesNotMatch(partial.output, /^\{"installed":/m);
      assert.deepEqual(readdirSync(join(partial.prefix, "bin")), ["hexu", "hexu-ui"]);
      assert.equal(existsSync(join(partial.prefix, "share", "applications", "hexu.desktop")), true);
      assert.equal(existsSync(join(partialHome, ".agents", "skills", "hexu", "SKILL.md")), true);
    }
    latestByRepo.set(SERVER_REPO, missingDaemonTag);
  }

  // 1. Existing regular Paseo installation: every existing file stays byte-for-byte untouched.
  const existingHome = mkdtempSync(join(root, "real-existing-"));
  const existingBin = join(existingHome, ".local", "bin", "paseo");
  const existingConfig = join(existingHome, ".paseo", "config.json");
  const existingDb = join(existingHome, ".paseo", "paseo.db");
  const existingService = join(existingHome, ".config", "systemd", "user", "paseo.service");
  const existingDesktop = join(existingHome, ".local", "share", "applications", "paseo.desktop");

  mkdirSync(join(existingHome, ".local", "bin"), { recursive: true });
  mkdirSync(join(existingHome, ".paseo"), { recursive: true });
  mkdirSync(join(existingHome, ".config", "systemd", "user"), { recursive: true });
  mkdirSync(join(existingHome, ".local", "share", "applications"), { recursive: true });

  const origBin = Buffer.from("#!/bin/sh\necho regular-paseo\n");
  const origConfig = Buffer.from('{\n  "version": 1,\n  "daemon": { "listen": "127.0.0.1:6767" }\n}\n');
  const origDb = Buffer.from("SQLite format 3\0regular-paseo-db");
  const origService = Buffer.from("[Unit]\nDescription=Regular Paseo\n[Service]\nExecStart=/usr/bin/paseo daemon run\n");
  const origDesktop = Buffer.from("[Desktop Entry]\nName=Paseo\nExec=paseo\n");

  writeFileSync(existingBin, origBin);
  chmodSync(existingBin, 0o755);
  writeFileSync(existingConfig, origConfig);
  writeFileSync(existingDb, origDb);
  writeFileSync(existingService, origService);
  writeFileSync(existingDesktop, origDesktop);

  const existingDone = await runRealInstallSh(existingHome);
  assert.equal(existingDone.status, 0, existingDone.output);
  assert.equal(Buffer.compare(readFileSync(existingBin), origBin), 0, "~/.local/bin/paseo must stay untouched");
  assert.equal(lstatSync(existingBin).isSymbolicLink(), false);
  assert.equal(Buffer.compare(readFileSync(existingConfig), origConfig), 0, "~/.paseo/config.json must stay untouched");
  assert.equal(Buffer.compare(readFileSync(existingDb), origDb), 0, "~/.paseo/paseo.db must stay untouched");
  assert.equal(Buffer.compare(readFileSync(existingService), origService), 0, "paseo.service must stay untouched");
  assert.equal(Buffer.compare(readFileSync(existingDesktop), origDesktop), 0, "paseo.desktop must stay untouched");
  assert.equal(existsSync(join(existingHome, ".paseo", "plugins")), false, "~/.paseo/plugins must not be created");
  assert.match(existingDone.output, /existing Paseo installation detected/);
  assert.match(existingDone.output, /hexu migrate/);
  assert.match(existingDone.output, /hexu plugins sync/);

  // Side-by-side hexu binaries installed cleanly.
  const existingServer = join(existingHome, ".hexu", "server", "paseo");
  assert.equal(readlinkSync(existingServer), join(existingHome, ".paseo"));
  assert.equal(existsSync(join(existingDone.prefix, "bin", "hexu")), true);
  assert.equal(existsSync(join(existingDone.prefix, "bin", "hexu-server")), true);
  assert.equal(existsSync(join(existingDone.prefix, "bin", "hexud")), false);
  if (realHost === "linux-x64") {
    assert.equal(existsSync(join(existingDone.prefix, "bin", "hexu-ui")), true);
    assert.equal(existsSync(join(existingDone.prefix, "share", "applications", "hexu.desktop")), true);
  }

  // 2. Fresh home: install.sh seeds bundled plugins normally.
  const freshHome = mkdtempSync(join(root, "real-fresh-"));
  const freshDone = await runRealInstallSh(freshHome);
  assert.equal(freshDone.status, 0, freshDone.output);
  const freshServer = join(freshHome, ".hexu", "server", "paseo");
  assert.equal(lstatSync(freshServer).isDirectory(), true);
  assert.equal(readlinkSync(join(freshHome, ".paseo")), freshServer, "a later Paseo shares the home");
  assert.equal(readFileSync(join(freshServer, "plugins", "sortie", "index.server.ts"), "utf8"), "sortie-v1\n");
  assert.equal(existsSync(join(freshServer, "plugins", ".hexu-seeded.json")), true);
  const freshConfig = JSON.parse(readFileSync(join(freshHome, ".paseo", "config.json"), "utf8"));
  assert.equal(freshConfig.plugins.sortie.path, join(freshServer, "plugins", "sortie"));

  // 3. Already hexu-seeded home: subsequent release updates bundled plugins normally.
  releaseIn(SERVER_REPO, "hexu-server-v0.23.2-2", { [`hexu-server-${realHost}`]: makeMockServer("v2") });
  const updateDone = await runRealInstallSh(freshHome);
  assert.equal(updateDone.status, 0, updateDone.output);
  assert.equal(readFileSync(join(freshServer, "plugins", "sortie", "index.server.ts"), "utf8"), "sortie-v2\n");

  // 4. A fresh install can use the legacy build. The installed gateway stays on the newer track.
  reset(true);
  releaseIn(CLI_REPO, "hexu-v1.0.0", { [`hexu-${realHost}`]: hexuBinary });
  releaseIn(CLI_REPO, "hexu-v1.0.1", { "hexu-windows-x64.exe": "other host" }, { makeLatest: false });
  releaseIn(CLI_REPO, "hexu-v2.0.0", { [`hexu-${realHost}`]: "draft" }, { makeLatest: false, draft: true });
  releaseIn(SERVER_REPO, "v0.23.2-hexu-1", { [`hexud-${realHost}`]: makeMockServer("v3", "hexud") });
  releaseIn(UI_REPO, "hexu-ui-v1.0.0", IS_MAC ? { [DMG]: image("1.0.0") } : { "hexu-ui-linux-x64": mockLinuxUi });
  const retained = await runRealInstallSh(existingHome);
  assert.equal(retained.status, 0, retained.output);
  const retainedTag = join(retained.prefix, "opt", "hexu", "current", ".hexu-tag");
  assert.equal(readFileSync(retainedTag, "utf8").trim(), "hexu-server-v0.23.2-1");

  const split = await runRealInstallSh(mkdtempSync(join(root, "real-split-")));
  assert.equal(split.status, 0, split.output);
  assert.match(split.output, /Downloading hexu-.* from hexu-v1\.0\.0/);
  const opt = join(split.prefix, "opt", "hexu");
  assert.equal(readFileSync(join(opt, "current", ".hexu-tag"), "utf8").trim(), "v0.23.2-hexu-1");
  const uiTag = IS_MAC
    ? JSON.parse(readFileSync(join(opt, "hexu-ui-macos.json"), "utf8")).tag
    : readFileSync(join(opt, "current", ".hexu-ui-tag"), "utf8").trim();
  assert.equal(uiTag, "hexu-ui-v1.0.0");

  // 5. A temporary gap in platform builds leaves the installed gateway active.
  reset(true);
  releaseIn(CLI_REPO, "hexu-v1.0.0", { [`hexu-${realHost}`]: hexuBinary });
  releaseIn(SERVER_REPO, "hexu-server-v0.23.3", { "hexu-server-windows-x64.exe": "other host" });
  releaseIn(UI_REPO, "hexu-ui-v1.1.14", IS_MAC ? { [DMG]: image("v1") } : { "hexu-ui-linux-x64": mockLinuxUi });
  const current = join(updateDone.prefix, "opt", "hexu", "current");
  const activeRelease = readlinkSync(current);
  const gateway = join(current, "hexu-server");
  const activeGateway = readFileSync(gateway);
  const activeInode = lstatSync(gateway).ino;
  const noPlatformBuild = await runRealInstallSh(freshHome);
  assert.equal(noPlatformBuild.status, 0, noPlatformBuild.output);
  assert.match(noPlatformBuild.output, /Keeping installed gateway hexu-server-v0\.23\.2-2/);
  assert.doesNotMatch(noPlatformBuild.output, /connect to another computer|Once hexu-server is published/);
  assert.match(noPlatformBuild.output, /start the daemon on this computer|setup starts the daemon/);
  assert.doesNotMatch(noPlatformBuild.output, /^\{"installed":/m);
  assert.equal(readlinkSync(current), activeRelease);
  assert.deepEqual(readFileSync(gateway), activeGateway);
  assert.equal(lstatSync(gateway).ino, activeInode);

  assert.deepEqual(readFileSync(existingBin), origBin);
  assert.deepEqual(readFileSync(existingConfig), origConfig);
  assert.deepEqual(readFileSync(existingDb), origDb);
  assert.equal(existsSync(join(existingHome, ".paseo", "plugins")), false);
});
