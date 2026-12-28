// Optional: node ui/settings.test.cjs. Runs the actual page script without WebView2.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");
const pageHtml = fs.readFileSync(`${__dirname}/settings.html`, "utf8");
const script = pageHtml.match(/<script>([\s\S]*?)<\/script>/)[1];
// A real DOM returns null for unknown ids; faking them hides null-deref bugs
// (commented-out markup does not count: browsers do not see those ids).
const realIds = new Set([...pageHtml.replace(/<!--[\s\S]*?-->/g, "").matchAll(/id="([^"]+)"/g)].map((m) => m[1]));

function page(language, langcode) {
  const elements = new Map();
  function element(id) {
    if (!realIds.has(id)) return null;
    if (!elements.has(id)) {
      let value = "";
      const el = { checked: false, disabled: false, required: false, children: [],
        appendChild(child) { this.children.push(child); },
        reportValidity() { return !this.required || this.value.trim() !== ""; } };
      Object.defineProperty(el, "value", { get: () => value, set: (v) => {
        value = String(v);
        if (id === "language" && !el.children.some((o) => o.value === value)) value = "";
      } });
      elements.set(id, el);
    }
    return elements.get(id);
  }
  const sent = [];
  const window = { __CONFIG__: { idle_minutes: 120, warning_seconds: 60, poll_seconds: 15,
    action: "sleep", autostart: true, language,
    guards: { cpu_above_percent: 20, audio_playing: false, fullscreen: true, processes: [] } },
    __REVISION__: 7, __LANGS__: [{ code: "en", name: "English" }, { code: "ru", name: "Russian" }, { code: "ar", name: "العربية" }],
    __I18N__: { number_required: "number required" },
    __LANGCODE__: langcode || "en",
    ipc: { postMessage: (msg) => sent.push(JSON.parse(msg)) } };
  const document = { getElementById: element, querySelectorAll: () => [], querySelector: () => null, createElement: () => ({}), documentElement: {} };
  vm.runInNewContext(script, { window, document }, { timeout: 1000 });
  return { element, window, document, sent, save: () => element("save").onclick() };
}

for (const alias of ["RU", "ru-RU", "ru_RU", "AUTO", "en-US", "unknown"]) {
  const p = page(alias);
  assert.notEqual(p.element("language").value, "");
  p.save();
  assert.equal(p.sent[0].config.language, alias);
  assert.equal(p.sent[0].config.guards.fullscreen, true);
  assert.equal(p.sent[0].revision, 7);
}
const languageChange = page("ru_RU");
languageChange.element("language").value = "en";
languageChange.save();
assert.equal(languageChange.sent[0].config.language, "en");
assert.equal(languageChange.sent[0].config.guards.fullscreen, true);
for (const key of ["idle_minutes", "warning_seconds", "poll_seconds", "cpu_above_percent"]) {
  for (const blank of ["", "   "]) {
    const p = page("auto");
    p.element(key).value = blank;
    p.save();
    assert.equal(p.sent.length, 0, `${key}: blank must not send IPC`);
  }
}
for (const key of ["warning_seconds", "cpu_above_percent"]) {
  const p = page("auto");
  p.element(key).value = "0";
  p.save();
  assert.equal(p.sent.length, 1);
  assert.equal(key === "cpu_above_percent" ? p.sent[0].config.guards[key] : p.sent[0].config[key], 0);
  assert.equal(p.element("save").disabled, true);
  p.window.showResult(true, "applied");
  assert.equal(p.element("save").disabled, false);
}
// RTL: the page mirrors for Arabic and keeps LTR for everything else.
assert.equal(page("auto", "ar").document.documentElement.dir, "rtl");
assert.equal(page("auto", "ar").document.documentElement.lang, "ar");
for (const code of ["en", "ru", "es", "fr", "zh"]) {
  assert.equal(page("auto", code).document.documentElement.dir, "ltr");
}
// A language change pushed from Rust re-renders labels and flips direction.
const live = page("auto", "en");
live.window.__applyI18n({ number_required: "número requerido", language_auto: "Automático (sistema)" }, "es");
assert.equal(live.document.documentElement.lang, "es");
assert.equal(live.document.documentElement.dir, "ltr");
assert.equal(live.window.__I18N__.number_required, "número requerido");
live.window.__applyI18n({}, "ar");
assert.equal(live.document.documentElement.dir, "rtl");
// An externally changed config file is pushed into the open page by Rust.
const pushed = page("auto");
pushed.window.__applyConfig({ idle_minutes: 30, language: "fr",
  guards: { cpu_above_percent: 5, audio_playing: true, fullscreen: false, processes: ["game.exe"] } }, 8);
assert.equal(pushed.element("idle_minutes").value, "30");
assert.equal(pushed.element("fullscreen").checked, false);
assert.equal(pushed.element("processes").value, "game.exe");
assert.equal(pushed.window.__REVISION__, 8);
pushed.save();
assert.equal(pushed.sent[0].config.idle_minutes, 30);
assert.equal(pushed.sent[0].config.language, "fr");
assert.equal(pushed.sent[0].revision, 8);
// The picker adds a running program once, keeping what was typed.
const picked = page("auto");
picked.element("processes").value = "Steam.exe";
for (const name of ["steam.exe", "code.exe"]) {
  picked.element("process_pick").value = name;
  picked.element("process_pick").onchange();
}
assert.equal(picked.element("processes").value, "Steam.exe\ncode.exe");
console.log("Settings actual-script regression checks passed.");
