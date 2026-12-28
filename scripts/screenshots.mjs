// Takes the screenshots of docs/screenshots from the real interface, served here with made-up
// content: no vault is opened. Needs `npm run build` first, and Microsoft Edge.
//
//   node scripts/screenshots.mjs [folder] [name…]
import { spawn } from "node:child_process";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { extname, join, resolve } from "node:path";

const ROOT = resolve(import.meta.dirname, "..");
const EDGE = "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe";
const SIZE = { width: 1416, height: 808, deviceScaleFactor: 1, mobile: false };
const PHONE = { width: 393, height: 800, deviceScaleFactor: 2, mobile: true };
const DAY = 86_400;
const NOW = Date.UTC(2026, 11, 20, 12) / 1000;
const TYPES = { ".html": "text/html", ".css": "text/css", ".js": "text/javascript" };

const SKIES = {
  "kirkjufell.jpg": ["#141c46", "#2a3056", "#12152a", "#f2d488", 0.78],
  "northern-lights.jpg": ["#04131f", "#1e3f4d", "#0a1a22", "#7fe3b5", 0.7],
  "reykjavik-night.jpg": ["#190f2b", "#4b3a70", "#1a1330", "#ffa9c6", 0.2],
  "sunset.jpg": ["#e98080", "#7a3a49", "#3a1c25", "#ffe2bd", 0.5],
  "jokulsarlon.jpg": ["#86aecb", "#6d9fb8", "#eaf2f9", "#ffffff", 0.28],
  "skogafoss.jpg": ["#88ab98", "#4c7a5c", "#2d4c3a", "#eaf4ee", 0.22],
  "geysir.jpg": ["#a4afba", "#8a8f77", "#5a5d49", "#ffffff", 0.38],
  "vik-beach.jpg": ["#b3aca2", "#3a3a3c", "#1f1f21", "#efe9e0", 0.74],
  "mount-fuji.jpg": ["#96b5da", "#5c80a6", "#2c4a6b", "#ffffff", 0.68],
  "asakusa.jpg": ["#e27eae", "#76406a", "#3a2036", "#ffc4c0", 0.5],
};

function landscape(name) {
  const [sky, hills, ground, sun, at] = SKIES[name] ?? SKIES["sunset.jpg"];
  return `<svg xmlns="http://www.w3.org/2000/svg" width="1600" height="1200" viewBox="0 0 160 120">
<rect width="160" height="120" fill="${sky}"/><circle cx="${String(at * 160)}" cy="38" r="17" fill="${sun}" opacity=".25"/>
<circle cx="${String(at * 160)}" cy="38" r="9" fill="${sun}"/>
<path d="M0 88 L38 52 L62 70 L96 36 L132 66 L160 50 V120 H0Z" fill="${hills}"/>
<path d="M0 100 L54 88 L108 98 L160 86 V120 H0Z" fill="${ground}"/></svg>`;
}

const folder = (id, parent, name) => ({ kind: "folder", id, parent, name, modified: NOW });
const file = (id, parent, name, mime, size, days = 100) => ({
  kind: "file",
  id,
  parent,
  name,
  mime,
  size,
  modified: NOW - days * DAY,
  taken: null,
});
const photo = (id, parent, name, days) =>
  file(id, parent, name, "image/jpeg", 1_800_000 + days * 9000, days);

const VAULT = [
  folder("music", null, "Music"),
  folder("paper", null, "Paperwork"),
  folder("travel", null, "Travel"),
  folder("ice", "travel", "Iceland 2026"),
  folder("jap", "travel", "Japan 2025"),
  ...Object.keys(SKIES)
    .slice(0, 8)
    .map((name, index) => photo(`i${String(index)}`, "ice", name, 120 + index * 3)),
  photo("j0", "jap", "mount-fuji.jpg", 420),
  photo("j1", "jap", "asakusa.jpg", 424),
  file("n1", "ice", "itinerary.md", "text/markdown", 874),
  file("n2", "ice", "checklist.txt", "text/plain", 98),
  file("t1", "paper", "tax-return-2025.pdf", "application/pdf", 340_000),
];
const FAMILY = [
  folder("album", null, "Summer album"),
  photo("f0", null, "sunset.jpg", 12),
  photo("f1", null, "jokulsarlon.jpg", 12),
  photo("f2", null, "skogafoss.jpg", 11),
  file("f3", null, "house-insurance.pdf", "application/pdf", 512_000, 40),
  file("f4", null, "shopping.txt", "text/plain", 120, 1),
];
const TEXTS = {
  n1: "# Iceland, ring road, 6 days\n\nA loose plan for the south coast. **Book the glacier walk early.**\n\n## Route\n\n- Reykjavik\n- Vik\n- Jokulsarlon\n",
  n2: "[x] passports\n[x] power adapter\n[ ] crampons\n[ ] SIM card\n[x] insurance\n",
  f4: "Milk\nBread\nTomatoes\nCoffee\n",
};
const login = (id, title, username, extra = {}) => ({
  id,
  title,
  username,
  website: `https://${title.toLowerCase().replaceAll(" ", "")}.example`,
  holds: ["password", "username", "website"],
  passwordAt: (NOW - 30 * DAY) * 1000,
  weak: false,
  reused: false,
  ...extra,
});
const PEOPLE = [
  { id: "a", name: "Ana", role: "owner", isMe: true, isFounder: true },
  { id: "b", name: "Marc", role: "editor", isMe: false, isFounder: false },
  { id: "c", name: "Lina", role: "viewer", isMe: false, isFounder: false },
];
const MINUTE = 60_000;
const deed = (who, action, subject, count, minutes) => ({
  who,
  isMe: who === "Ana",
  action,
  subject,
  count,
  at: Date.UTC(2026, 11, 20, 18) - minutes * MINUTE,
});
const DEEDS = [
  deed("Marc", "added", "sunset.jpg", 3, 0),
  deed("Ana", "renamed", "shopping.txt", 1, 95),
  deed("Marc", "trashed", "old-list.txt", 1, 180),
  deed("Ana", "letIn", "Lina", 1, 1500),
  deed("Ana", "letIn", "Marc", 1, 3000),
  deed("Ana", "namedFolder", "Family", 1, 3010),
];
const IDLE = {
  running: false,
  totalFiles: 0,
  doneFiles: 0,
  totalBytes: 0,
  doneBytes: 0,
  current: null,
  failures: [],
  cancelled: false,
  duplicates: 0,
  skipped: 0,
  repaired: 0,
};
const LOOK = Object.fromEntries(
  ["scene", "accent", "shape", "icons", "folders", "typeface", "density"].map((key) => [
    key,
    "theme",
  ]),
);
const SYNC = {
  on: true,
  syncing: false,
  arrivals: 0,
  filesLeft: 0,
  receiving: { active: false, filesLeft: 0, bytesTotal: 0, bytesLeft: 0 },
  sending: { active: false, filesLeft: 0, bytesTotal: 0, bytesLeft: 0 },
  lastSyncs: [],
  pairing: { state: "idle" },
};

/** What the server answers, by path; `shot` may lock the vault or choose another theme. */
function answers(shot) {
  return {
    "/api/status": {
      vaultPath: "C:\\Users\\Ana\\Documents\\Fortress Vault",
      defaultLocation: "C:\\Users\\Ana\\Documents",
      initialized: true,
      unlocked: shot.locked !== true,
      showing: false,
      minPasswordLength: 10,
      hasRecoveryKey: true,
      recoveryKeyUnconfirmed: false,
      staleBackup: null,
      rekeyPending: false,
      lastBackup: NOW - 3 * DAY,
      backupFolder: "E:\\Backup",
      holdsFiles: true,
      logFormat: true,
      oneDriveFolders: [],
    },
    "/api/preferences": {
      theme: shot.theme ?? "graphite",
      viewMode: shot.view ?? "grid",
      contentProtection: true,
      autoLockMinutes: 5,
      sort: { key: "name", direction: "ascending" },
      checkUpdates: true,
      animatedBackground: false,
      look: LOOK,
      importExplained: true,
    },
    "/api/update": { state: "upToDate" },
    "/api/nodes": VAULT,
    "/api/marks": {
      ice: { starred: true, tags: ["trips"], color: "blue" },
      t1: { starred: true, tags: ["taxes"], color: null },
    },
    "/api/sync": SYNC,
    "/api/shared": [
      {
        id: "fam",
        name: "Family",
        state: "open",
        role: "owner",
        arrivals: 0,
        filesLeft: 0,
      },
      {
        id: "club",
        name: "Climbing club",
        state: "open",
        role: "viewer",
        arrivals: 0,
        filesLeft: 0,
      },
    ],
    "/api/shared/fam/nodes": FAMILY,
    "/api/shared/club/nodes": [],
    "/api/shared/fam/people": PEOPLE,
    "/api/shared/fam/activity": DEEDS,
    "/api/shared/fam/invite": { code: "demo" },
    "/api/shared/fam/sync": { ...SYNC, pairing: shot.pairing ?? SYNC.pairing },
    "/api/shared/join": { number: "284 913" },
    "/api/join": { state: "waiting" },
    "/api/join/cancel": { state: "idle" },
    "/api/handoff": null,
    "/api/explorer-menu": { enabled: true },
    "/api/reauth": { hello: true, fresh: false },
    "/api/recent-shortcuts": { count: 0 },
    "/api/devices": { devices: [], canManage: true, relay: null },
    "/api/logins": [
      login("l1", "Bank", "ana.ruiz"),
      login("l2", "Mail", "ana@mail.example", { holds: ["password", "username", "otp"] }),
      login("l3", "Train Tickets", "ana", { weak: true }),
      login("l4", "Photo Prints", "ana", { reused: true }),
    ],
    "/api/rekey": IDLE,
  };
}

async function page(shot) {
  const html = await readFile(join(ROOT, "web/index.html"), "utf8");
  const look = Object.keys(LOOK).map((key) => `data-look-${key}="theme"`);
  const tag = `<html lang="en" data-theme="${shot.theme ?? "graphite"}" ${look.join(" ")} data-version="1.5.0"${shot.phone === true ? ' data-platform="android"' : ""}>`;
  return html.replace(/<html[^>]*>/u, tag);
}

async function answer(path, method, shot) {
  if (path === "/") return ["text/html", await page(shot)];
  const [, kind, id] = /\/(thumbs|files)\/([^/]+)$/u.exec(path) ?? [];
  const node = [...VAULT, ...FAMILY].find((item) => item.id === id);
  if (kind !== undefined && node?.mime === "image/jpeg") {
    return ["image/svg+xml", landscape(node.name)];
  }
  if (kind === "files" && TEXTS[id] !== undefined) return ["text/plain", TEXTS[id]];
  if (path.startsWith("/api/")) {
    const body = answers(shot)[path];
    if (body !== undefined) return ["application/json", JSON.stringify(body)];
    return method === "GET" ? null : ["application/json", "{}"];
  }
  const directory = extname(path) === ".js" ? "web/dist" : "web";
  const name = extname(path) === ".js" ? path.split("/").pop() : path;
  return [TYPES[extname(path)] ?? "image/svg+xml", await readFile(join(ROOT, directory, name))];
}

const click = (selector) => `document.querySelector(${JSON.stringify(selector)}).click()`;
const named = (selector, text) =>
  `[...document.querySelectorAll(${JSON.stringify(selector)})].find((item) => item.textContent.includes(${JSON.stringify(text)}))`;
const ICELAND = [
  `${named(".folder-row", "Travel")}.click()`,
  `${named(".folder-row", "Iceland")}.click()`,
];
const touch = (target, type, init) =>
  `${target}.dispatchEvent(new PointerEvent("${type}", { bubbles: true, pointerType: "touch", ${init ?? ""} }))`;
const phoneTab = (name) => click(`[data-tab="${name}"]`);
const PHONE_ICELAND = ["Travel", "Iceland"].map((name) =>
  touch(named("#grid .tile", name), "click"),
);
const IN_FAMILY = `${named("#shared-nav .nav-row", "Family")}.click()`;
const type = (selector, text) =>
  `(() => { const field = document.querySelector(${JSON.stringify(selector)}); field.value = ${JSON.stringify(text)}; field.dispatchEvent(new Event("input", { bubbles: true })); })()`;

/** Each picture: what the server says, then the steps that lead to it. */
const SHOTS = {
  library: { steps: ICELAND },
  list: { view: "list", steps: ICELAND },
  photos: { steps: [`${named(".folder-row", "Photos")}.click()`] },
  viewer: {
    steps: [
      ...ICELAND,
      `${named("#grid .tile", "kirkjufell")}.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }))`,
    ],
  },
  "context-menu": {
    steps: [
      ...ICELAND,
      `${named("#grid .tile", "geysir")}.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: 760, clientY: 180 }))`,
    ],
  },
  shared: { steps: [IN_FAMILY] },
  people: { steps: [IN_FAMILY, click("#people-button")] },
  activity: { steps: [IN_FAMILY, click("#people-button"), click("#people-activity")] },
  invite: {
    pairing: { state: "waiting", secondsLeft: 600 },
    steps: [IN_FAMILY, click("#people-button"), click("#people-invite-button")],
  },
  "invite-code": {
    pairing: { state: "asking", name: "Paul" },
    steps: [IN_FAMILY, click("#people-button"), click("#people-invite-button")],
  },
  "shared-new": {
    steps: [click("#shared-add"), `${named(".menu-item", "New Shared")}.click()`],
  },
  "shared-join": {
    steps: [
      click("#shared-add"),
      `${named(".menu-item", "Join")}.click()`,
      type("#join-shared-code", "demo"),
      type("#join-shared-me", "Paul"),
      click("#join-shared-submit"),
    ],
  },
  passwords: {
    steps: [click("#passwords-button"), `${named("#logins-list button", "Bank")}.click()`],
  },
  palette: {
    steps: [
      `document.dispatchEvent(new KeyboardEvent("keydown", { key: " ", ctrlKey: true, bubbles: true }))`,
      type("#palette-input", "ice"),
    ],
  },
  settings: { steps: [click("#settings-button")] },
  paper: { theme: "paper", steps: ICELAND },
  lock: { locked: true, steps: [] },
  "phone-lock": { phone: true, locked: true, steps: [] },
  "phone-files": { phone: true, steps: [] },
  "phone-folder": { phone: true, steps: PHONE_ICELAND },
  "phone-list": { phone: true, view: "list", steps: PHONE_ICELAND },
  "phone-photos": { phone: true, steps: [phoneTab("photos")] },
  "phone-selection": {
    phone: true,
    steps: [
      ...PHONE_ICELAND,
      touch(named("#grid .tile", "geysir"), "contextmenu"),
      touch(named("#grid .tile", "sunset"), "click"),
    ],
  },
  "phone-viewer": {
    phone: true,
    steps: [...PHONE_ICELAND, touch(named("#grid .tile", "kirkjufell"), "click")],
  },
  "phone-import": { phone: true, steps: [click("#import-button")] },
  "phone-browse": { phone: true, steps: [phoneTab("browse")] },
  "phone-passwords": { phone: true, steps: [phoneTab("passwords")] },
  "phone-login": {
    phone: true,
    steps: [phoneTab("passwords"), `${named("#logins-list button", "Bank")}.click()`],
  },
  "phone-settings": { phone: true, steps: [phoneTab("browse"), click("#settings-button")] },
  "phone-appearance": {
    phone: true,
    steps: [phoneTab("browse"), click("#settings-button"), click("#settings-tab-appearance")],
  },
  "phone-people": { phone: true, steps: [IN_FAMILY, click("#people-button")] },
};

const wait = (milliseconds) => new Promise((done) => setTimeout(done, milliseconds));

/** A tab of Edge, driven over its debugging port. */
class Tab {
  #socket;
  #next = 0;
  #pending = new Map();
  errors = [];

  static async open(port) {
    const url = `http://127.0.0.1:${String(port)}/json/list`;
    for (let attempt = 0; attempt < 100; attempt += 1) {
      try {
        const tab = (await (await fetch(url)).json()).find((item) => item.type === "page");
        if (tab !== undefined) return await new Tab().connect(tab.webSocketDebuggerUrl);
      } catch (error) {
        if (!(error instanceof TypeError)) throw error;
      }
      await wait(100);
    }
    throw new Error("Edge did not start.");
  }

  async connect(url) {
    this.#socket = new WebSocket(url);
    await new Promise((done) => this.#socket.addEventListener("open", done, { once: true }));
    this.#socket.addEventListener("message", (event) => {
      this.#receive(JSON.parse(event.data));
    });
    await this.send("Page.enable");
    await this.send("Runtime.enable");
    return this;
  }

  #receive(message) {
    if (message.method === "Runtime.exceptionThrown") {
      this.errors.push(message.params.exceptionDetails.exception?.description ?? "An exception");
    }
    this.#pending.get(message.id)?.(message.result ?? message.error);
    this.#pending.delete(message.id);
  }

  send(method, params = {}) {
    this.#next += 1;
    const id = this.#next;
    this.#socket.send(JSON.stringify({ id, method, params }));
    return new Promise((done) => this.#pending.set(id, done));
  }

  async run(expression) {
    const { exceptionDetails } = await this.send("Runtime.evaluate", { expression });
    if (exceptionDetails !== undefined) {
      this.errors.push(`${expression}: ${exceptionDetails.exception?.description ?? "failed"}`);
    }
  }

  /** Until the page lists the vault, or asks for its password. */
  async loaded() {
    const expression = `document.querySelector("#grid .tile") !== null || document.querySelector("#lock")?.hidden === false`;
    for (let attempt = 0; attempt < 100; attempt += 1) {
      await wait(100);
      const { result } = await this.send("Runtime.evaluate", { expression });
      if (result?.value === true) return;
    }
    throw new Error("The page did not load.");
  }

  close() {
    this.#socket.close();
  }
}

let current = {};
const server = createServer((request, response) => {
  const { pathname } = new URL(request.url, "http://localhost");
  answer(pathname, request.method, current)
    .then((found) => {
      response.writeHead(found === null ? 404 : 200, {
        "Content-Type": found?.[0] ?? "text/plain",
      });
      response.end(found?.[1]);
    })
    .catch((error) => {
      response.writeHead(404).end(String(error));
    });
});

const [target = join(ROOT, "docs/screenshots"), ...wanted] = process.argv.slice(2);
await mkdir(target, { recursive: true });
await new Promise((done) => server.listen(0, "127.0.0.1", done));
const address = `http://127.0.0.1:${String(server.address().port)}/`;
const profile = await mkdtemp(join(tmpdir(), "fortress-shots-"));
const debugPort = 20_000 + Math.floor(Math.random() * 20_000);
const edge = spawn(EDGE, [
  "--headless=new",
  `--remote-debugging-port=${String(debugPort)}`,
  `--user-data-dir=${profile}`,
  "--no-first-run",
  "about:blank",
]);
const tab = await Tab.open(debugPort);
for (const [name, shot] of Object.entries(SHOTS)) {
  if (wanted.length > 0 && !wanted.includes(name)) continue;
  current = shot;
  await tab.send("Emulation.setDeviceMetricsOverride", shot.phone === true ? PHONE : SIZE);
  await tab.send("Page.navigate", { url: address });
  await tab.loaded();
  for (const step of shot.steps) {
    await tab.run(step);
    await wait(350);
  }
  await wait(400);
  const { data } = await tab.send("Page.captureScreenshot", { format: "png" });
  await writeFile(join(target, `${name}.png`), Buffer.from(data, "base64"));
}
for (const error of tab.errors) console.log(error);
await tab.send("Browser.close");
tab.close();
await new Promise((done) => (edge.exitCode === null ? edge.once("exit", done) : done()));
server.close();
await rm(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
process.exitCode = tab.errors.length > 0 ? 1 : 0;
