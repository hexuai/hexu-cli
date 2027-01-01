// Runs install.sh for macOS against a stand-in for GitHub. On a Mac it uses the real disk image
// tools, elsewhere fakes of them. Run: make hexu && node --test scripts/install.test.ts
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { chmodSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";

const SCRIPT = join(import.meta.dirname, "..", "install.sh");
const IS_MAC = process.platform === "darwin";
const HOST = IS_MAC && process.arch === "x64" ? "darwin-x64" : "darwin-arm64";
const HEXU = `hexu-${HOST}`;
const PASEO = `hexud-${HOST}`;
const DMG = "hexu-ui-macos.dmg";
const REPO = "/maci0/hexu";

const root = mkdtempSync(join(tmpdir(), "install-test-"));
const files = new Map<string, Buffer>();
let tags: string[] = [];
let latest = "";
let broken = "";
let apiReleases: Array<{ tag_name: string; draft?: boolean; prerelease?: boolean; assets: Array<{ name: string }> }> | null = null;

const server = createServer((request, response) => {
  const path = request.url!;
  if (broken !== "" && path.includes(broken)) return response.writeHead(500).end();
  if (path.startsWith(`/repos${REPO}/releases`)) {
    if (apiReleases === null) return response.writeHead(404).end();
    return response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(apiReleases));
  }
  if (path === `${REPO}/releases/latest`) {
    return response.writeHead(302, { location: `http://${request.headers.host}${REPO}/releases/tag/${latest}` }).end();
  }
  if (path === `${REPO}/releases.atom`) {
    const link = (tag: string) => `  <link rel="alternate" type="text/html" href="https://github.com${REPO}/releases/tag/${tag}"/>\n`;
    return response.end(`<feed>\n${tags.map(link).join("")}</feed>\n`);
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

function release(
  tag: string,
  assets: Record<string, Buffer | string>,
  opts: { makeLatest?: boolean; draft?: boolean; prerelease?: boolean } = {},
): void {
  const isLatest = opts.makeLatest ?? true;
  if (!opts.draft && !opts.prerelease) tags.unshift(tag);
  if (isLatest) latest = tag;
  for (const [name, content] of Object.entries(assets)) {
    const bytes = Buffer.from(content);
    const sum = createHash("sha256").update(bytes).digest("hex");
    files.set(`${REPO}/releases/download/${tag}/${name}`, bytes);
    files.set(`${REPO}/releases/download/${tag}/${name}.sha256`, Buffer.from(`${sum}  ${name}\n`));
  }
  if (apiReleases !== null) {
    apiReleases.unshift({
      tag_name: tag,
      draft: opts.draft ?? false,
      prerelease: opts.prerelease ?? false,
      assets: Object.keys(assets).flatMap((name) => [{ name }, { name: `${name}.sha256` }]),
    });
  }
}

/** A hexu that writes down its arguments. */
const hexu = (tag: string) => `#!/bin/sh\necho "${tag} $1 \${2##*/}" >> "$HEXU_PREFIX/calls"\n`;

function reset(enableApi = false): void {
  files.clear();
  tags = [];
  broken = "";
  apiReleases = enableApi ? [] : null;
}

type InstallFixture = {
  existing?: "home" | "system" | "none";
  writableSystemApps?: boolean;
};

/** Runs the script in a new isolated home and system Applications directory. */
async function install(opts: InstallFixture = {}) {
  const existing = opts.existing ?? "home";
  const home = mkdtempSync(join(root, "home "));
  const systemApps = join(home, "system-apps");
  if (opts.writableSystemApps || existing === "system") {
    mkdirSync(systemApps, { recursive: true });
  }
  const seed = (folder: string) => {
    const bundle = join(folder, "hexu.app");
    mkdirSync(join(bundle, "Contents", "MacOS"), { recursive: true });
    program(join(bundle, "Contents", "MacOS", "hexu-ui"), "echo old");
  };
  if (existing === "home") seed(join(home, "Applications"));
  if (existing === "system") seed(systemApps);

  const targetFolder =
    existing === "system" || (existing === "none" && opts.writableSystemApps)
      ? systemApps
      : join(home, "Applications");
  const app = join(targetFolder, "hexu.app");

  const env = {
    ...process.env,
    HOME: home,
    HEXU_PREFIX: join(home, "prefix"),
    HEXU_SYSTEM_APPLICATIONS: systemApps,
    HEXU_GITHUB: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
    PATH: `${IS_MAC ? "" : `${join(root, "bin")}:`}${process.env.PATH}`,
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

test("installs hexu, the daemon and hexu.app of the latest release", async () => {
  reset();
  release("v1-1", { [HEXU]: hexu("v1-1"), [PASEO]: "daemon", [DMG]: image("one") });
  const done = await install();
  assert.equal(done.status, 0, done.output);
  assert.equal(done.calls, "v1-1 install \n");
  assert.equal(done.version, "one");
  assert.deepEqual(done.applications, ["hexu.app"], "a draft stays");
  assert.deepEqual(done.commands, ["hexu"]);
  const sum = createHash("sha256").update(files.get(`${REPO}/releases/download/v1-1/${DMG}`)!).digest("hex");
  assert.deepEqual(JSON.parse(done.record!), { tag: "v1-1", sha256: sum, path: done.app });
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

test("replaces an app in /Applications and takes its folder over ~/Applications", async () => {
  reset();
  release("v1-1", { [HEXU]: hexu("v1-1"), [DMG]: image("two") });
  const done = await install({ existing: "system" });
  assert.equal(done.status, 0, done.output);
  assert.equal(done.version, "two");
  assert.deepEqual(done.applications, ["hexu.app"]);
  assert.equal(JSON.parse(done.record!).path, done.app);
});

test("takes the files of an older release while the latest has none for macOS", async () => {
  reset();
  release("v1-1", { [HEXU]: hexu("v1-1"), [PASEO]: "daemon", [DMG]: image("one") });
  release("v1-2", { [HEXU]: hexu("v1-2"), [PASEO]: "daemon" });
  release("v1-3", { "hexu-linux-x64": "" });
  tags.unshift("v1-4"); // a tag newer than the latest release is not one to install
  const done = await install();
  assert.equal(done.status, 0, done.output);
  assert.equal(done.calls, `v1-2 install ${PASEO}\n`);
  assert.equal(done.version, "one");
  assert.equal(JSON.parse(done.record!).tag, "v1-1");
});

test("installs the daemon and fails if no release has hexu-ui", async () => {
  reset();
  release("v1-1", { [HEXU]: hexu("v1-1") });
  const done = await install();
  assert.equal(done.status, 1);
  assert.match(done.output, /hexu\.app is not\n$/);
  assert.equal(done.calls, "v1-1 install \n");
  assert.equal(done.version, "old");
});

test("keeps the old app if the new one is damaged or does not start", async () => {
  reset();
  release("v1-1", { [HEXU]: hexu("v1-1"), [DMG]: image("one", 1) });
  let done = await install();
  assert.equal(done.status, 1);
  assert.match(done.output, /does not start on this Mac/);
  assert.equal(done.version, "old");
  assert.deepEqual(done.applications, ["hexu.app"], "a draft stays");

  files.set(`${REPO}/releases/download/v1-1/${DMG}`, Buffer.from("damaged"));
  done = await install();
  assert.equal(done.status, 1);
  assert.equal(done.version, "old");
  assert.equal(done.record, undefined);
  assert.equal(done.calls, "v1-1 install \n");
});

test("does not take a server error for a missing file", async () => {
  reset();
  release("v1-1", { [HEXU]: hexu("v1-1") });
  release("v1-2", { [HEXU]: hexu("v1-2") });
  broken = `v1-2/${HEXU}.sha256`;
  const done = await install();
  assert.equal(done.status, 1);
  assert.match(done.output, /HTTP 500/);
  assert.equal(done.calls, undefined);
});

test("says that nothing is there for macOS", async () => {
  reset();
  release("v1-1", { "hexu-linux-x64": "" });
  const done = await install();
  assert.equal(done.status, 1);
  assert.match(done.output, new RegExp(`No release has ${HEXU} yet`));
});

test("resolves decoupled hexu-ui-v* release alongside /releases/latest daemon release on macOS", async () => {
  reset(true);
  release("v0.23.0-hexu-12", { [HEXU]: hexu("v0.23.0-hexu-12"), [PASEO]: "daemon", [DMG]: image("0.23.0-hexu-12") });
  release("hexu-ui-v1.0.0", { [DMG]: image("1.0.0") }, { makeLatest: false });
  release("hexu-ui-v1.0.1", { "hexu-ui-linux-x64": "linux-only" }, { makeLatest: false });
  release("hexu-ui-v1.0.2", { [DMG]: image("draft-ui") }, { makeLatest: false, draft: true });
  release("hexu-ui-v1.0.2-rc1", { [DMG]: image("pre-ui") }, { makeLatest: false, prerelease: true });

  const done = await install();
  assert.equal(done.status, 0, done.output);
  assert.equal(done.calls, "v0.23.0-hexu-12 install \n");
  assert.equal(done.version, "1.0.0");
  assert.equal(JSON.parse(done.record!).tag, "hexu-ui-v1.0.0");
});

test("falls back cleanly to /releases/latest when the releases API is unavailable", async () => {
  reset(true);
  release("v0.23.0-hexu-12", { [HEXU]: hexu("v0.23.0-hexu-12"), [PASEO]: "daemon", [DMG]: image("0.23.0-hexu-12") });
  release("hexu-ui-v1.0.0", { [DMG]: image("1.0.0") }, { makeLatest: false });
  apiReleases = null; // Simulate GitHub API 404/unavailable.

  const done = await install();
  assert.equal(done.status, 0, done.output);
  assert.equal(done.calls, "v0.23.0-hexu-12 install \n");
  assert.equal(done.version, "0.23.0-hexu-12");
  assert.equal(JSON.parse(done.record!).tag, "v0.23.0-hexu-12");
});

test("installs newer decoupled hexu-ui-v* binary on Linux x64 when /releases/latest is an older daemon tag", async () => {
  if (IS_MAC) return;
  reset(true);
  const home = mkdtempSync(join(root, "linux-home-"));
  const linuxBin = join(root, "linux-bin");
  mkdirSync(linuxBin, { recursive: true });
  program(join(linuxBin, "uname"), 'case "$1" in -s) echo Linux ;; *) echo x86_64 ;; esac');

  const linuxHexu = `#!/bin/sh
mkdir -p "$HEXU_PREFIX/opt/hexu/paseo-0.23.0/bin" "$HEXU_PREFIX/bin"
ln -sfn paseo-0.23.0 "$HEXU_PREFIX/opt/hexu/current"
printf '#!/bin/sh\\necho hexu-ui-old\\n' > "$HEXU_PREFIX/opt/hexu/current/hexu-ui"
chmod 755 "$HEXU_PREFIX/opt/hexu/current/hexu-ui"
printf 'v0.23.0-hexu-12\\n' > "$HEXU_PREFIX/opt/hexu/current/.hexu-ui-tag"
ln -sfn "$HEXU_PREFIX/opt/hexu/current/hexu-ui" "$HEXU_PREFIX/bin/hexu-ui"
echo "v0.23.0-hexu-12 $1" >> "$HEXU_PREFIX/calls"
`;
  const linuxUiNew = `#!/bin/sh
if [ "$1" = "--version" ]; then echo "hexu-ui 1.0.1"; exit 0; fi
if [ "$1" = "desktop-files" ]; then exit 0; fi
echo "hexu-ui-1.0.1"
`;
  release("v0.23.0-hexu-12", { "hexu-linux-x64": linuxHexu, "hexu-ui-linux-x64": "#!/bin/sh\necho old\n" });
  release("hexu-ui-v1.0.0", { "hexu-ui-linux-x64": "#!/bin/sh\necho 1.0.0\n" }, { makeLatest: false });
  release("hexu-ui-v1.0.1", { "hexu-ui-linux-x64": linuxUiNew }, { makeLatest: false });

  const env = {
    ...process.env,
    HOME: home,
    HEXU_PREFIX: join(home, "prefix"),
    HEXU_GITHUB: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
    PATH: `${linuxBin}:${process.env.PATH}`,
  };
  const child = spawn("sh", [], { env, stdio: ["pipe", "pipe", "pipe"] });
  child.stdin.end(readFileSync(SCRIPT));
  let output = "";
  for (const stream of [child.stdout, child.stderr]) stream.on("data", (data) => (output += data));
  const status = await new Promise<number | null>((resolve) => child.on("close", resolve));
  assert.equal(status, 0, output);
  assert.equal(readFileSync(join(home, "prefix", "calls"), "utf8"), "v0.23.0-hexu-12 install\n");
  assert.equal(
    readFileSync(join(home, "prefix", "opt", "hexu", "current", ".hexu-ui-tag"), "utf8").trim(),
    "hexu-ui-v1.0.1",
  );
  assert.equal(
    execFileSync(join(home, "prefix", "bin", "hexu-ui"), ["--version"], { encoding: "utf8" }).trim(),
    "hexu-ui 1.0.1",
  );
});

test("macOS install.sh leaves existing Paseo.app and LaunchAgents untouched", async () => {
  reset();
  release("v1-1", { [HEXU]: hexu("v1-1"), [PASEO]: "daemon", [DMG]: image("one") });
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

test("install.sh + hexu install preserves an existing regular Paseo install byte-for-byte while installing side-by-side", async () => {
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

  const hexuBinary = readFileSync(process.env.HEXU_BINARY ?? join(import.meta.dirname, "..", "builds", `hexu-${realHost}`));
  const makeMockPaseo = (ver: string) =>
    [
      "#!/bin/sh",
      'case "$1" in --unpack=*) ;; *) exit 1 ;; esac',
      'mkdir "${1#--unpack=}" && cd "${1#--unpack=}" || exit 1',
      `printf '#!/bin/sh\\necho hexud-${ver}\\n' > hexud`,
      "chmod 755 hexud",
      'printf \'{"version":"0.23.0"}\' > package.json',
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
  const assetsV1: Record<string, Buffer | string> = {
    [`hexu-${realHost}`]: hexuBinary,
    [`hexud-${realHost}`]: makeMockPaseo("v1"),
  };
  if (realHost === "linux-x64") assetsV1["hexu-ui-linux-x64"] = mockLinuxUi;
  if (IS_MAC) assetsV1[DMG] = image("v1");
  release("v0.23.0-hexu-1", assetsV1);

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
  assert.equal(existsSync(join(existingDone.prefix, "bin", "hexu")), true);
  assert.equal(existsSync(join(existingDone.prefix, "bin", "hexud")), true);
  if (realHost === "linux-x64") {
    assert.equal(existsSync(join(existingDone.prefix, "bin", "hexu-ui")), true);
    assert.equal(existsSync(join(existingDone.prefix, "share", "applications", "hexu.desktop")), true);
  }

  // 2. Fresh home: install.sh seeds bundled plugins normally.
  const freshHome = mkdtempSync(join(root, "real-fresh-"));
  const freshDone = await runRealInstallSh(freshHome);
  assert.equal(freshDone.status, 0, freshDone.output);
  assert.equal(readFileSync(join(freshHome, ".paseo", "plugins", "sortie", "index.server.ts"), "utf8"), "sortie-v1\n");
  assert.equal(existsSync(join(freshHome, ".paseo", "plugins", ".hexu-seeded.json")), true);
  assert.equal(existsSync(join(freshHome, ".paseo", "config.json")), true);

  // 3. Already hexu-seeded home: subsequent release updates bundled plugins normally.
  const assetsV2: Record<string, Buffer | string> = {
    [`hexu-${realHost}`]: hexuBinary,
    [`hexud-${realHost}`]: makeMockPaseo("v2"),
  };
  if (realHost === "linux-x64") assetsV2["hexu-ui-linux-x64"] = mockLinuxUi;
  if (IS_MAC) assetsV2[DMG] = image("v2");
  release("v0.23.0-hexu-2", assetsV2);

  const updateDone = await runRealInstallSh(freshHome);
  assert.equal(updateDone.status, 0, updateDone.output);
  assert.equal(readFileSync(join(freshHome, ".paseo", "plugins", "sortie", "index.server.ts"), "utf8"), "sortie-v2\n");

  // Independent releases must also preserve an existing regular Paseo installation.
  reset(true);
  release("v0.23.2-hexu-1", {
    [`hexud-${realHost}`]: makeMockPaseo("v3"),
    [`hexu-${realHost}`]: "#!/bin/sh\nexit 1\n",
  });
  release("hexu-v1.0.0", { [`hexu-${realHost}`]: hexuBinary }, { makeLatest: false });
  release("hexu-v1.0.1", { "hexu-windows-x64.exe": "other host" }, { makeLatest: false });
  release("hexu-v2.0.0", { [`hexu-${realHost}`]: "draft" }, { makeLatest: false, draft: true });
  release("hexu-ui-v1.0.0", IS_MAC ? { [DMG]: image("1.0.0") } : { "hexu-ui-linux-x64": mockLinuxUi }, { makeLatest: false });
  const split = await runRealInstallSh(existingHome);
  assert.equal(split.status, 0, split.output);
  assert.match(split.output, /Downloading hexu-.* from hexu-v1\.0\.0/);
  const opt = join(split.prefix, "opt", "hexu");
  assert.equal(readFileSync(join(opt, "current", ".hexu-tag"), "utf8").trim(), "v0.23.2-hexu-1");
  const uiTag = IS_MAC ? JSON.parse(readFileSync(join(opt, "hexu-ui-macos.json"), "utf8")).tag
    : readFileSync(join(opt, "current", ".hexu-ui-tag"), "utf8").trim();
  assert.equal(uiTag, "hexu-ui-v1.0.0");
  assert.deepEqual(readFileSync(existingBin), origBin);
  assert.deepEqual(readFileSync(existingConfig), origConfig);
  assert.deepEqual(readFileSync(existingDb), origDb);
  assert.equal(existsSync(join(existingHome, ".paseo", "plugins")), false);
});
