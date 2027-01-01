import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { parseHTML } from "linkedom";
import { act, createElement } from "react";
import { createServer } from "vite";

const fixture = JSON.parse(await readFile(new URL("./fixtures/p26.json", import.meta.url), "utf8"));

function setupDom(t) {
  const { window, document } = parseHTML("<html><body><div id='root'></div></body></html>");
  // React DOM checks for oninput before choosing the native input event path.
  document.oninput = null;
  Object.assign(globalThis, { window, document, IS_REACT_ACT_ENVIRONMENT: true });
  if (!("navigator" in globalThis)) {
    // React DOM reads the global user agent during import, including on Node 20.
    globalThis.navigator = { userAgent: "Node.js" };
    t.after(() => { delete globalThis.navigator; });
  }
  return document;
}

async function renderPage(t, overrides = {}) {
  const { groups } = structuredClone(fixture);
  const document = setupDom(t);
  // LinkeDOM has no native dialog. Focus trapping and Escape are checked in Chromium.
  const dialog = Object.getPrototypeOf(document.createElement("dialog"));
  dialog.showModal = function () { this.setAttribute("open", ""); };
  dialog.close = function () { this.removeAttribute("open"); };
  const vite = await createServer({
    configFile: false,
    server: { middlewareMode: true, hmr: false, ws: false, watch: null },
    optimizeDeps: { noDiscovery: true },
  });
  t.after(() => vite.close());
  const { default: AppPage } = await vite.ssrLoadModule("/src/ui/pages/AppPage.tsx");
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(document.getElementById("root"));
  t.after(async () => {
    await act(async () => root.unmount());
    clearMocks();
  });

  const active = { api: ["dev"], worker: ["dev"] };
  let mcpSettings = { enabled: false, authorization_version: 1, profile: null };
  const calls = [];
  const unexpected = [];
  const summary = { total: 2, success: 2, failed: 0, changed: 2 };
  mockIPC((command, args) => {
    calls.push({ command, args });
    if (overrides[command]) return overrides[command](args);
    const { groupName, envName, oldName, newName } = args ?? {};
    const environments = groups[groupName]?.environments;
    switch (command) {
      case "list_sites": return { sites: [], categories: ["研发工具", "服务器", "协作平台"], cleanup_pending: false };
      case "get_mcp_settings": return mcpSettings;
      case "save_mcp_profile": mcpSettings = { ...mcpSettings, profile: args.profile, authorization_version: mcpSettings.authorization_version + 1 }; return mcpSettings;
      case "set_mcp_enabled": mcpSettings = { ...mcpSettings, enabled: args.enabled, authorization_version: mcpSettings.authorization_version + 1 }; return mcpSettings;
      case "revoke_mcp_profile": mcpSettings = { ...mcpSettings, enabled: false, profile: null, authorization_version: mcpSettings.authorization_version + 1 }; return mcpSettings;
      case "get_mcp_launch_config": return { mcpServers: { clicky: { command: "/tmp/clicky", args: ["--mcp-server", "--profile", "default"] } } };
      case "get_runtime_capabilities": return { apply_scope_hint: "新开进程生效" };
      case "list_groups": return Object.entries(groups).map(([name, group]) => ({
        name, env_count: Object.keys(group.environments).length,
      }));
      case "list_environments": return Object.entries(environments).map(([name, env]) => ({
        name, group: groupName, var_count: Object.keys(env.variables).length,
      }));
      case "get_environment_variables": return environments[envName].variables;
      case "detect_active_environments": return active[groupName] ?? [];
      case "apply_environment":
        active[groupName] = [envName];
        return { group: groupName, environment: envName, summary };
      case "create_group": groups[groupName] = { environments: {} }; return;
      case "rename_group": groups[newName] = groups[oldName]; delete groups[oldName]; return;
      case "delete_group": delete groups[groupName]; return;
      case "save_environment_variables":
        environments[envName] = { variables: args.variables };
        active[groupName] = (active[groupName] ?? []).filter((name) => name !== envName);
        return;
      case "rename_environment": environments[newName] = environments[oldName]; delete environments[oldName]; return;
      case "delete_environment": delete environments[envName]; return;
      default:
        unexpected.push(command);
        throw new Error(`Unexpected IPC ${command}`);
    }
  }, { shouldMockEvents: true });
  t.after(() => assert.deepEqual(unexpected, []));
  await act(async () => root.render(createElement(AppPage)));
  const find = (selector) => document.querySelector(selector);
  const text = (selector) => find(selector).textContent;
  const requests = (name) => calls.filter(({ command }) => command === name).map(({ args }) => args);
  const click = async (name) => {
    const target = [...(find("dialog") ?? document).querySelectorAll("button")].find((button) =>
      button.getAttribute("aria-label") === name || button.textContent === name ||
      button.querySelector("strong")?.textContent === name);
    assert.ok(target && !target.disabled, `Missing or disabled button: ${name}`);
    await act(async () => target.click());
  };
  const edit = async (selector, value) => {
    const input = find(selector);
    // Bypass React's own value tracker, like a native user edit.
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value").set.call(input, value);
    await act(async () => { input.dispatchEvent(new window.Event("input", { bubbles: true })); });
  };
  return { groups, active, overrides, calls, requests, find, text, click, edit };
}

async function renderUpdater(t, { pendingCheck, pendingDownload, pendingInstall, configured = true } = {}) {
  const document = setupDom(t);
  const localStorageDescriptor = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  const storage = new Map();
  Object.defineProperty(globalThis, "localStorage", { configurable: true, value: {
    getItem: (key) => storage.get(key) ?? null,
    setItem: (key, value) => storage.set(key, String(value)),
    removeItem: (key) => storage.delete(key),
  } });
  t.after(() => {
    if (localStorageDescriptor) Object.defineProperty(globalThis, "localStorage", localStorageDescriptor);
    else delete globalThis.localStorage;
  });
  const vite = await createServer({
    configFile: false,
    server: { middlewareMode: true, hmr: false, ws: false, watch: null },
    optimizeDeps: { noDiscovery: true },
  });
  t.after(() => vite.close());
  const { default: UpdatePanel, useUpdater } = await vite.ssrLoadModule("/src/ui/pages/UpdatePanel.tsx");
  const { createRoot } = await import("react-dom/client");
  const root = createRoot(document.getElementById("root"));
  const calls = [];
  let checks = 0;
  let staleInstallUpdate;
  const metadata = (rid, version) => ({ rid, version, currentVersion: "0.1.7", body: "notes", rawJson: {} });
  mockIPC((command, args) => {
    calls.push({ command, args });
    if (command === "updater_configured") return configured;
    if (command === "plugin:app|version") return "0.1.7";
    if (command === "plugin:updater|check") {
      checks += 1;
      return checks === 1 ? metadata(11, "0.1.8") : pendingCheck.promise;
    }
    if (command === "plugin:updater|download") return pendingDownload?.promise ?? 101 + checks;
    if (command === "plugin:updater|install") return pendingInstall?.promise;
    if (command === "plugin:resources|close") return null;
    return null;
  });
  function Harness() {
    const updater = useUpdater(true);
    if (updater.state.ready && !staleInstallUpdate) staleInstallUpdate = updater.installUpdate;
    return createElement(UpdatePanel, {
      updater,
      hasUnsavedChanges: false,
      saving: false,
      onSaveChanges: async () => {},
    });
  }
  const unmount = () => act(async () => root.unmount());
  t.after(async () => {
    await unmount();
    clearMocks();
  });
  await act(async () => root.render(createElement(Harness)));
  const find = (selector) => document.querySelector(selector);
  const flush = async () => act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
  return { calls, find, flush, unmount, get checks() { return checks; }, get staleInstallUpdate() { return staleInstallUpdate; } };
}

const title = ".summary-band h1";
const status = ".app-footer [role=status]";
const actionFeedback = '.app-footer [aria-label="操作结果"]';
const trayFeedback = '.app-footer [aria-label="托盘反馈"]';
const selected = '[aria-label="环境"] [aria-pressed="true"] strong';
const activated = ".nav-item .state-dot + strong";
const token = 'input[aria-label="变量值 1"]';
const url = 'input[aria-label="变量值 2"]';

test("Updater clears ready state and rejects a stale install while rechecking", async (t) => {
  const pendingCheck = deferred();
  const updaterTest = await renderUpdater(t, { pendingCheck });
  const { calls, find, flush } = updaterTest;
  for (let attempt = 0; attempt < 20 && !find(".update-ready"); attempt += 1) await flush();
  assert.match(find(".update-card").textContent, /更新包已下载并通过签名验证/);
  assert.equal(updaterTest.checks, 1);
  assert.equal(typeof updaterTest.staleInstallUpdate, "function");
  const staleInstallButton = [...find(".update-panel").querySelectorAll("button")]
    .find((button) => button.textContent === "更新并重启");
  assert.ok(staleInstallButton);

  await act(async () => find(".update-check").click());
  for (let attempt = 0; attempt < 20 && updaterTest.checks < 2; attempt += 1) await flush();
  assert.equal(updaterTest.checks, 2);
  assert.equal(find(".update-panel button.save-action"), null);
  await act(async () => updaterTest.staleInstallUpdate());
  assert.equal(calls.filter(({ command }) => command === "plugin:updater|download").length, 1);
  await act(async () => staleInstallButton.click());
  assert.equal(calls.filter(({ command }) => command === "plugin:updater|install").length, 0);

  pendingCheck.resolve({ rid: 12, version: "0.1.9", currentVersion: "0.1.7", body: "next", rawJson: {} });
  for (let attempt = 0; attempt < 20 && calls.filter(({ command }) => command === "plugin:updater|download").length < 2; attempt += 1) await flush();
  assert.equal(calls.filter(({ command }) => command === "plugin:updater|download").length, 2);
  assert.equal(calls.filter(({ command }) => command === "plugin:updater|install").length, 0);
});

test("Updater skips automatic and manual checks without release configuration", async (t) => {
  const { calls, find, flush } = await renderUpdater(t, { configured: false });
  await flush();
  assert.equal(calls.some(({ command }) => command === "updater_configured"), true);
  assert.equal(find(".update-check").disabled, true);
  assert.match(find(".update-warning").textContent, /未启用应用内更新/);
  await act(async () => find(".update-check").click());
  assert.equal(calls.some(({ command }) => command === "plugin:updater|check"), false);
});

for (const operation of ["download", "install"]) {
  test(`Updater closes the resource only after ${operation} settles when unmounted`, async (t) => {
    const pending = deferred();
    const options = operation === "download" ? { pendingDownload: pending } : { pendingInstall: pending };
    const updaterTest = await renderUpdater(t, options);
    const { calls, find, flush, unmount } = updaterTest;
    let installation;
    if (operation === "install") {
      for (let attempt = 0; attempt < 20 && !find(".update-card .update-ready"); attempt += 1) await flush();
      const button = find(".update-card button.save-action");
      assert.equal(button.disabled, false);
      await act(async () => { installation = updaterTest.staleInstallUpdate(); });
    }
    const inFlight = () => calls.some(({ command }) => command === `plugin:updater|${operation}`);
    for (let attempt = 0; attempt < 20 && !inFlight(); attempt += 1) await flush();
    assert.equal(inFlight(), true);

    await unmount();
    const closed = () => calls.filter(({ command }) => command === "plugin:resources|close").map(({ args }) => args.rid);
    assert.deepEqual(closed(), []);
    pending.resolve(operation === "download" ? 102 : undefined);
    await installation;
    await flush();
    assert.deepEqual(closed(), operation === "download" ? [102, 11] : [11]);
  });
}

test("AppPage previews masked sit variables while dev stays active until Apply", async (t) => {
  const { groups, requests, find, text, click } = await renderPage(t);
  assert.equal(text('[aria-current="page"]'), "环境配置");
  assert.equal(text(title), "api / dev");
  assert.equal(text(".badge"), "已激活");
  await click("sit");
  assert.equal(text(title), "api / sit");
  assert.equal(text(selected), "sit");
  assert.equal(text(activated), "dev");
  assert.match(text(".summary-band p"), /当前生效：dev · 仅预览/);
  assert.equal(text(".badge"), "待应用");
  assert.equal(find('input[type="password"]').value, groups.api.environments.sit.variables.P26_API_TOKEN);
  assert.deepEqual(requests("apply_environment"), []);

  await click("立即应用");
  assert.deepEqual(requests("apply_environment"), [{ groupName: "api", envName: "sit", mode: "persistent" }]);
  assert.equal(text(activated), "sit");
  assert.equal(text(".badge"), "已激活");
  assert.match(text(status), /已应用 api\/sit/);

  await act(async () => emit("tray-switched-env", { group: "worker", env: "dev" }));
  assert.equal(text(title), "worker / dev");
  assert.equal(text(activated), "dev");
  assert.equal(find('input[type="password"]').value, groups.worker.environments.dev.variables.P26_WORKER_PASSWORD);
  assert.equal(requests("apply_environment").length, 1);
});

test("AppPage preserves a draft across sites, settings, theme changes and tray updates without writing", async (t) => {
  const { calls, find, text, click, edit, requests, active } = await renderPage(t);
  await click("sit");
  await edit(url, "unsaved");
  assert.equal(text(".badge"), "草稿未保存");
  assert.ok(find(".primary-action").disabled);
  await click("显示敏感值");
  assert.equal(find(token).type, "text");
  const count = calls.length;
  await click("网站与账号");
  assert.equal(text('[aria-current="page"]'), "网站与账号");
  assert.match(text("main"), /还没有网站记录/);
  assert.ok(find('input[type="search"]'));
  assert.equal(find('input[type="password"]'), null);
  await click("设置");
  assert.match(text("dialog"), /MCP 服务.*未开启/);
  assert.match(text("dialog"), /同一账户下的其他进程也可调用/);
  assert.match(text("dialog"), /Profile ID 只是选择标识/);
  assert.ok(find("dialog input"));
  await click("关闭");
  for (const [name, mode] of [["深色", "dark"], ["浅色", "light"], ["跟随系统", "system"]]) {
    await click(name);
    assert.equal(document.documentElement.getAttribute("data-theme"), mode);
  }
  await click("环境配置");
  assert.equal(find(token).type, "password");
  await click("显示敏感值");
  await click("MCP 设置");
  assert.equal(find(token).type, "password");
  await click("关闭");
  assert.deepEqual(calls.slice(count).map(({ command }) => command), [
    "list_sites", "get_mcp_settings", "list_groups", "list_sites", "list_environments", "list_environments",
    "get_mcp_settings", "list_groups", "list_sites", "list_environments", "list_environments",
  ]);
  assert.equal(text(selected), "sit");
  assert.equal(text(activated), "dev");
  assert.equal(find(url).value, "unsaved");
  await click("worker");
  await click("取消");
  active.api = ["sit"];
  await act(async () => emit("tray-switched-env", { group: "api", env: "sit" }));
  assert.equal(text(activated), "sit");
  assert.equal(find(url).value, "unsaved");
  assert.deepEqual(requests("apply_environment"), []);
  assert.deepEqual(requests("save_environment_variables"), []);
});

test("MCP settings persist a selected read-only scope and revoke it", async (t) => {
  const { find, text, click, requests } = await renderPage(t, {
    get_mcp_settings: () => ({ enabled: false, authorization_version: 2, profile: { id: "default", name: "Synthetic Agent", environments: [{ group: "api", environment: "dev" }], sites: [] } }),
  });
  await click("设置");
  assert.ok(find('dialog input[type="checkbox"]').checked);
  await click("保存授权范围");
  assert.deepEqual(requests("save_mcp_profile")[0].profile.environments, [{ group: "api", environment: "dev" }]);
  assert.match(text("dialog"), /Profile ID 只是选择标识/);
  await click("开启 MCP");
  assert.match(text("dialog"), /MCP 服务 已开启/);
  assert.doesNotMatch(text("dialog"), /--session/);
  await click("撤销 Agent 授权");
  assert.match(text("dialog"), /MCP 服务 未开启/);
  assert.equal(requests("revoke_mcp_profile").length, 1);
});
test("AppPage reveals only the selected website and drops late passwords after navigation", async (t) => {
  const site = { id: "fixture", name: "文档站", url: "https://docs.example.test/", category: "协作平台", account: "fixture", has_password: true };
  const password = randomUUID();
  let resolveReveal;
  const { click, find, text, requests, overrides } = await renderPage(t, {
    list_sites: () => ({ categories: [site.category], sites: [site], cleanup_pending: false }),
    reveal_site_password: () => new Promise((resolve) => { resolveReveal = resolve; }),
    open_site: () => undefined,
  });
  await click("网站与账号");
  await click("编辑网站：文档站");
  assert.equal(find('dialog input[type="password"]').value, "");
  await click("取消");
  await click("打开网站：文档站");
  assert.deepEqual(requests("open_site"), [{ id: site.id }]);
  assert.deepEqual(requests("reveal_site_password"), []);

  await click("显示密码：文档站");
  await click("设置");
  await click("关闭");
  await act(async () => resolveReveal(password));
  assert.ok(!text("main").includes(password));
  assert.deepEqual(requests("reveal_site_password"), [{ id: site.id }]);

  overrides.reveal_site_password = () => { throw password; };
  await click("显示密码：文档站");
  assert.equal(text("main [role=alert]"), "操作失败，请重试。");
  assert.ok(!text("main").includes(password));
  assert.deepEqual(requests("save_site"), []);
});

test("AppPage clears website passwords when the window hides and ignores a late response", async (t) => {
  const site = { id: "fixture", name: "文档站", url: "https://docs.example.test/", category: "协作平台", account: "fixture", has_password: true };
  const password = randomUUID();
  const { click, text, find, requests, overrides } = await renderPage(t, {
    list_sites: () => ({ categories: [site.category], sites: [site], cleanup_pending: false }),
    reveal_site_password: () => password,
  });
  const hide = () => act(async () => window.dispatchEvent(new window.Event("clicky-main-window-hiding")));
  await click("网站与账号");
  await click("显示密码：文档站");
  const output = find(".site-password-text");
  assert.ok(output.textContent === password);
  await hide();
  assert.equal(output.textContent, "");
  assert.equal(text(".site-password-text"), "••••••");

  let resolveReveal;
  overrides.reveal_site_password = () => new Promise((resolve) => { resolveReveal = resolve; });
  await click("显示密码：文档站");
  await hide();
  await act(async () => resolveReveal(password));
  assert.ok(!text("main").includes(password));
  assert.equal(text(".site-password-text"), "••••••");
  assert.deepEqual(requests("reveal_site_password"), [{ id: site.id }, { id: site.id }]);
});

test("AppPage explicitly retries failed website migration without reloading the environment", async (t) => {
  let attempts = 0;
  const { click, text, requests } = await renderPage(t, {
    list_sites: () => { throw "site_storage_failed"; },
    retry_site_storage: () => {
      attempts++;
      if (attempts === 1) throw "site_storage_failed";
      return { categories: ["研发工具"], sites: [], cleanup_pending: false };
    },
  });
  await click("网站与账号");
  assert.match(text("main"), /暂时无法读写/);
  assert.deepEqual(requests("retry_site_storage"), []);
  await click("重试读取网站");
  assert.match(text("main"), /暂时无法读写/);
  await click("重试读取网站");
  assert.match(text("main"), /还没有网站记录/);
  assert.equal(requests("retry_site_storage").length, 2);
  assert.equal(requests("list_sites").length, 1);
  assert.equal(requests("list_groups").length, 1);
  assert.deepEqual(requests("save_site"), []);
});

test("AppPage distinguishes rejection, partial failure, mismatched detection and unavailable detection", async (t) => {
  const { overrides, text, find, click, requests } = await renderPage(t);
  await click("sit");
  let rejectApply;
  overrides.apply_environment = () => new Promise((_, reject) => { rejectApply = reject; });
  await click("立即应用");
  assert.ok(find(".primary-action").disabled);
  assert.equal(text(activated), "dev");
  await act(async () => rejectApply(new Error("failed")));
  assert.match(text(status), /应用失败/);
  assert.equal(text(activated), "dev");
  assert.equal(text(selected), "sit");
  overrides.apply_environment = () => ({ summary: { total: 2, failed: 1, changed: 1, success: 1 } });
  await click("立即应用");
  assert.match(text(status), /应用失败.*1 项失败/);
  assert.doesNotMatch(text(status), /已应用/);
  assert.equal(text(".badge"), "待应用");
  overrides.apply_environment = () => ({ summary: { total: 2, failed: 0, changed: 2, success: 2 } });
  await click("立即应用");
  assert.match(text(status), /未能确认/);
  assert.equal(text(activated), "dev");
  overrides.detect_active_environments = () => { throw new Error("unknown"); };
  await click("立即应用");
  assert.equal(text(".badge"), "未确认");
  assert.ok(!find(activated));
  assert.doesNotMatch(text(status), /已应用/);
  assert.equal(requests("apply_environment").length, 4);
});

test("AppPage creates, renames and deletes groups and environments with confirmation", async (t) => {
  const { requests, find, text, click, edit } = await renderPage(t);
  const action = async (button, name, confirm) => {
    await click(button);
    await edit("dialog input", name);
    await click(confirm);
    assert.equal(find("dialog"), null);
  };
  await action("新建分组", "batch", "创建");
  assert.equal(text(title), "batch");
  assert.ok(find(".primary-action").disabled);
  assert.equal(find("tbody input"), null);
  await action("重命名分组", "jobs", "确认");
  await action("新建环境", "one", "创建");
  assert.equal(text(title), "jobs / one");
  await action("重命名环境", "two", "确认");
  assert.equal(text(title), "jobs / two");
  await click("删除环境");
  await edit("dialog input", "one");
  await click("确认删除");
  assert.deepEqual(requests("delete_environment"), []);
  assert.match(text("dialog"), /二次确认未通过/);
  await edit("dialog input", "two");
  await click("确认删除");
  assert.deepEqual(requests("delete_environment"), [{ groupName: "jobs", envName: "two" }]);
  assert.equal(text(title), "jobs");
  assert.ok(find(".primary-action").disabled);
  await action("删除分组", "jobs", "确认删除");
  assert.equal(text(title), "api / dev");
  assert.equal(text(activated), "dev");
  assert.deepEqual(requests("delete_group"), [{ groupName: "jobs" }]);
  assert.deepEqual(requests("apply_environment"), []);
});

test("AppPage edits and deletes filtered rows by original index, validates, saves and redetects", async (t) => {
  const { groups, requests, find, text, click, edit, overrides } = await renderPage(t);
  const original = groups.api.environments.dev.variables;
  const search = 'input[type="search"]';
  await edit(search, "url");
  assert.equal(find(token), null);
  await edit(url, "changed");
  await click("新增变量");
  assert.equal(find(search).value, "");
  const key = 'input[aria-label="变量名 3"]';
  assert.ok(find(".save-action").disabled);
  await edit(key, "P26_API_URL");
  assert.match(text(".inline-alert"), /重复/);
  assert.ok(find(".save-action").disabled);
  await edit(key, "TEMP");
  await edit(search, "temp");
  await click("删除变量");
  await click("删除");
  assert.match(text("tbody"), /暂无匹配项/);
  await edit(search, "");
  assert.equal(find(url).value, "changed");
  assert.equal(find(token).type, "password");
  overrides.save_environment_variables = () => { throw new Error("refused"); };
  await click("保存更改");
  assert.match(text(status), /保存失败/);
  assert.equal(find(url).value, "changed");
  assert.ok(find(".primary-action").disabled);
  delete overrides.save_environment_variables;
  await click("保存更改");
  assert.deepEqual(requests("save_environment_variables").at(-1), {
    groupName: "api", envName: "dev", variables: { ...original, P26_API_URL: "changed" },
  });
  assert.equal(text(".badge"), "待应用");
  assert.ok(!find(activated));
  assert.deepEqual(requests("apply_environment"), []);
});

test("AppPage exports all or selected groups and previews import before refreshing the same environment", async (t) => {
  const { groups, overrides, requests, click, find, text } = await renderPage(t);
  const summary = { groups_added: 0, groups_skipped: 1, envs_added: 0, envs_skipped: 1,
    vars_added: 1, vars_overwritten: 0, vars_skipped: 0 };
  overrides["plugin:dialog|save"] = () => "output";
  overrides["plugin:dialog|open"] = () => "input.yaml";
  overrides.export_config = () => ({ groups: 2, environments: 4, variables: 6 });
  overrides.preview_import_config = () => summary;
  overrides.import_config = () => {
    groups.api.environments.dev.variables.Z_ADDED = "added";
    return summary;
  };
  await click("导入/导出配置");
  await click("导出到文件");
  await click("按分组导出");
  await click("api");
  await click("导出到文件");
  assert.deepEqual(requests("export_config"), [
    { req: { output_path: "output.yaml", group_names: [] } },
    { req: { output_path: "output.yaml", group_names: ["api"] } },
  ]);
  await click("导入");
  await click("选择文件");
  await click("预览导入");
  assert.match(text(".preview-stats"), /1\/0\/0/);
  assert.deepEqual(requests("import_config"), []);
  assert.equal(find('input[aria-label="变量值 3"]'), null);
  await click("确认导入");
  assert.deepEqual(requests("import_config"), requests("preview_import_config"));
  assert.equal(requests("import_config").length, 1);
  await click("关闭");
  assert.equal(find('input[aria-label="变量值 3"]').value, "added");
  assert.deepEqual(requests("apply_environment"), []);
});

test("AppPage ignores a stale tray lookup and renders the most recent selection", async (t) => {
  const { active, overrides, requests, text } = await renderPage(t);
  let finish;
  overrides.get_current_env_selection = () => new Promise((resolve) => { finish = resolve; });
  await act(async () => emit("tray-switch-status", "托盘切换"));
  active.worker = ["sit"];
  await act(async () => emit("tray-switched-env", { group: "worker", env: "sit" }));
  await act(async () => finish({ group: "api", env: "dev" }));
  assert.equal(text(title), "worker / sit");
  assert.equal(text(activated), "sit");
  assert.deepEqual(requests("apply_environment"), []);
});

test("AppPage keeps a sensitive value masked while renaming its key and discarding the draft", async (t) => {
  const { click, edit, requests, find, text } = await renderPage(t);
  await edit('input[aria-label="变量名 1"]', "");
  assert.equal(find(token).type, "password");
  await click("网站与账号");
  await click("环境配置");
  assert.equal(find(token).type, "password");
  await click("放弃更改");
  await click("放弃更改");
  assert.equal(text(".badge"), "已激活");
  assert.equal(find(token).type, "password");
  assert.deepEqual(requests("apply_environment"), []);
  assert.deepEqual(requests("save_environment_variables"), []);
});

test("AppPage checks tray success against detection and rejects late workspace reads", async (t) => {
  const { groups, overrides, requests, text, click } = await renderPage(t);
  overrides.get_current_env_selection = () => ({ group: "api", env: "sit" });
  await act(async () => emit("tray-switch-status", "已切换到 api/sit"));
  assert.match(text(status), /未能确认/);
  assert.doesNotMatch(text(status), /已切换到/);
  assert.equal(text(activated), "dev");
  assert.equal(text(selected), "sit");
  await act(async () => emit("tray-switch-status", "切换失败：fixture"));
  assert.match(text(status), /切换失败/);
  assert.equal(requests("get_current_env_selection").length, 1);
  let resolveRead;
  overrides.get_environment_variables = ({ groupName, envName }) => groupName === "worker"
    ? new Promise((resolve) => { resolveRead = resolve; })
    : groups[groupName].environments[envName].variables;
  await click("worker");
  await act(async () => emit("tray-switched-env", { group: "api", env: "dev" }));
  await act(async () => resolveRead(groups.worker.environments.dev.variables));
  assert.equal(text(title), "api / dev");
  assert.equal(text(activated), "dev");
  assert.deepEqual(requests("apply_environment"), []);
});

function deferred() {
  let resolve, reject;
  const promise = new Promise((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}

const tray = (env) => act(async () => emit("tray-switched-env", { group: "api", env }));
const trayFailure = () => act(async () => emit("tray-switch-status", "切换失败：fixture"));
const unavailable = () => { throw new Error("read unavailable"); };

test("AppPage invalidates the saved baseline on a read failure and retries without resaving", async (t) => {
  const { find, text, edit, click, requests, overrides, groups } = await renderPage(t);
  await edit(url, "committed");
  overrides.get_environment_variables = unavailable;
  await click("保存更改");
  assert.equal(groups.api.environments.dev.variables.P26_API_URL, "committed");
  assert.match(text("main"), /已保存.*刷新失败/s);
  assert.equal(find(url), null);
  assert.ok(!find(activated));
  assert.doesNotMatch(text("main"), /放弃更改|草稿未保存/);
  assert.ok(find(".primary-action").disabled);
  await click("重新加载");
  assert.ok(find(".primary-action").disabled);
  await click("网站与账号");
  await click("环境配置");
  delete overrides.get_environment_variables;
  await click("重新加载");
  assert.equal(find(url).value, "committed");
  assert.equal(text(".badge"), "待应用");
  assert.equal(requests("save_environment_variables").length, 1);
  assert.deepEqual(requests("apply_environment"), []);
});

test("AppPage reloads committed import and rename targets without repeating writes", async (t) => {
  const { find, text, edit, click, requests, overrides, groups } = await renderPage(t);
  overrides["plugin:dialog|open"] = () => "input.yaml";
  overrides.import_config = () => {
    groups.api.environments.dev.variables.P26_API_URL = "imported";
    return { vars_overwritten: 1 };
  };
  await click("导入/导出配置");
  await click("导入");
  await click("选择文件");
  overrides.list_groups = unavailable;
  await click("确认导入");
  assert.match(text("main"), /导入完成.*刷新失败/s);
  assert.equal(find(url), null);
  assert.ok(find(".primary-action").disabled);
  delete overrides.list_groups;
  await click("重新加载");
  assert.equal(find(url).value, "imported");
  assert.equal(requests("import_config").length, 1);
  await click("重命名环境");
  await edit("dialog input", "local");
  overrides.list_environments = unavailable;
  await click("确认");
  assert.match(text("main"), /已重命名.*刷新失败/s);
  assert.equal(find(url), null);
  assert.ok(find(".primary-action").disabled);
  delete overrides.list_environments;
  await click("重新加载");
  assert.equal(text(title), "api / local");
  assert.equal(find(url).value, "imported");
  assert.equal(requests("rename_environment").length, 1);
  assert.deepEqual(requests("apply_environment"), []);
});

test("AppPage protects draft activation and feedback against reversed tray reads and discard", async (t) => {
  const { find, text, edit, click, requests, overrides } = await renderPage(t);
  await click("sit");
  await edit(url, "draft");
  const first = deferred();
  overrides.detect_active_environments = () => first.promise;
  await tray("sit");
  delete overrides.detect_active_environments;
  await tray("dev");
  const feedback = text(status);
  assert.equal(text(activated), "dev");
  await act(async () => first.resolve(["sit"]));
  assert.equal(text(activated), "dev");
  assert.equal(text(status), feedback);
  assert.equal(find(url).value, "draft");
  const delayed = deferred();
  overrides.detect_active_environments = () => delayed.promise;
  await tray("sit");
  delete overrides.detect_active_environments;
  await click("放弃更改");
  await click("放弃更改");
  await act(async () => delayed.resolve(["sit"]));
  assert.equal(text(activated), "dev");
  assert.equal(text(".badge"), "待应用");
  assert.deepEqual(requests("save_environment_variables"), []);
  assert.deepEqual(requests("apply_environment"), []);
});

for (const late of ["resolve", "reject"]) {
  test(`AppPage ignores a tray workspace ${late} after newer failure feedback`, async (t) => {
    const { find, text, overrides, groups } = await renderPage(t);
    const pending = deferred();
    overrides.get_environment_variables = () => pending.promise;
    await tray("sit");
    await trayFailure();
    assert.match(text(status), /切换失败：fixture/);
    await act(async () => pending[late](late === "resolve" ? groups.api.environments.sit.variables : new Error("late")));
    assert.match(text(status), /切换失败：fixture/);
    assert.equal(text(title), "api / dev");
    assert.equal(text(activated), "dev");
    assert.equal(find(".primary-action").disabled, false);
  });
}

test("AppPage reports tray detection without asserting write success", async (t) => {
  const { active, overrides, text, find, requests } = await renderPage(t);
  active.api = ["sit"];
  overrides.get_current_env_selection = () => ({ group: "api", env: "sit" });
  await act(async () => emit("tray-switch-status", "已切换到 api/sit：处理 2 个，变更 1 个。"));
  await tray("sit");
  assert.match(text(status), /检测到 api\/sit 已激活/);
  assert.doesNotMatch(text(status), /已切换到|成功|已应用/);
  assert.equal(find(".app-footer .success"), null);
  assert.equal(text(activated), "sit");
  assert.deepEqual(requests("apply_environment"), []);
});

test("AppPage displays delayed apply failure inside settings and again after closing", async (t) => {
  const { click, overrides, text, requests } = await renderPage(t);
  const pending = deferred();
  overrides.apply_environment = () => pending.promise;
  await click("sit");
  await click("立即应用");
  await click("设置");
  await act(async () => pending.reject(new Error("denied")));
  assert.match(text("dialog"), /应用失败/);
  await click("关闭");
  assert.match(text(status), /应用失败/);
  assert.equal(text(activated), "dev");
  assert.equal(requests("apply_environment").length, 1);
});

test("AppPage ignores a rejected draft check after a newer detection and after a tray failure", async (t) => {
  const { active, find, text, edit, click, overrides, requests } = await renderPage(t);
  await click("sit");
  await edit(url, "draft");
  for (const failure of [false, true]) {
    const delayed = deferred();
    overrides.detect_active_environments = () => delayed.promise;
    await tray("dev");
    delete overrides.detect_active_environments;
    active.api = ["sit"];
    if (failure) await trayFailure();
    else await tray("sit");
    const feedback = text(status);
    assert.match(feedback, failure ? /切换失败/ : /保留当前编辑内容/);
    await act(async () => delayed.reject(new Error("old detection")));
    assert.equal(text(activated), "sit");
    assert.equal(text(status), feedback);
    assert.equal(find(url).value, "draft");
  }
  assert.deepEqual(requests("apply_environment"), []);
  assert.deepEqual(requests("save_environment_variables"), []);
});

test("AppPage ignores a pending tray check during a committed save and a failed refresh", async (t) => {
  const { find, edit, click, text, overrides, requests } = await renderPage(t);
  await edit(url, "saved");
  const delayed = deferred();
  overrides.detect_active_environments = () => delayed.promise;
  await tray("sit");
  delete overrides.detect_active_environments;
  overrides.get_environment_variables = unavailable;
  await click("保存更改");
  await trayFailure();
  await act(async () => delayed.resolve(["sit"]));
  assert.match(text(status), /切换失败/);
  assert.ok(!find(activated));
  assert.equal(find(url), null);
  assert.ok(find(".primary-action").disabled);
  delete overrides.get_environment_variables;
  await click("重新加载");
  assert.equal(find(url).value, "saved");
  assert.ok(!find(activated));
  assert.equal(requests("save_environment_variables").length, 1);
  assert.deepEqual(requests("apply_environment"), []);
});

test("AppPage retries only reads after creating and deleting groups or environments", async (t) => {
  const { find, text, edit, click, requests, overrides } = await renderPage(t);
  const change = async (button, name, confirm, command, expected) => {
    await click(button);
    await edit("dialog input", name);
    overrides.list_groups = unavailable;
    await click(confirm);
    assert.match(text("main"), /刷新失败/);
    assert.ok(find(".primary-action").disabled);
    assert.equal(find(".workspace"), null);
    delete overrides.list_groups;
    await click("重新加载");
    assert.equal(text(title), expected);
    assert.equal(requests(command).length, 1);
  };
  await change("新建分组", "one", "创建", "create_group", "one");
  await change("重命名分组", "jobs", "确认", "rename_group", "jobs");
  await change("新建环境", "qa", "创建", "save_environment_variables", "jobs / qa");
  await change("删除环境", "qa", "确认删除", "delete_environment", "jobs");
  await change("删除分组", "jobs", "确认删除", "delete_group", "api / dev");
  assert.deepEqual(requests("apply_environment"), []);
});

function assertReadOnly(calls) {
  const mutations = calls.filter(({ command }) => /^(apply|save|create|delete|rename|import|export)_/.test(command));
  assert.deepEqual(mutations.map(({ command }) => command), []);
}

// The tray writes before emitting. A subsequent failed switch does not undo that write.
for (const draft of [false, true]) {
  for (const late of ["resolve", "reject"]) {
    test(`AppPage redetects a committed tray switch on failure before late ${late}, draft=${draft}`, async (t) => {
      const { active, calls, find, text, edit, overrides, groups, requests } = await renderPage(t);
      if (draft) await edit(url, "draft");
      const previous = deferred();
      const command = draft ? "detect_active_environments" : "get_environment_variables";
      overrides[command] = () => previous.promise;
      active.api = ["sit"];
      await tray("sit");
      delete overrides[command];
      const pending = deferred();
      const before = requests("detect_active_environments").length;
      overrides.detect_active_environments = () => pending.promise;
      await trayFailure();
      assert.match(text(status), /切换失败：fixture/);
      assert.ok(!find(activated));
      assert.match(text(".summary-band p"), /激活状态未知/);
      assert.deepEqual(requests("detect_active_environments").slice(before), [{ groupName: "api" }]);
      await act(async () => pending.resolve(active.api));
      assert.equal(text(activated), "sit");
      const old = draft ? ["sit"] : groups.api.environments.sit.variables;
      await act(async () => previous[late](late === "resolve" ? old : new Error("late")));
      assert.equal(text(title), "api / dev");
      assert.equal(text(selected), "dev");
      assert.equal(text(activated), "sit");
      assert.equal(text(".badge"), draft ? "草稿未保存" : "待应用");
      assert.equal(find(url).value, draft ? "draft" : groups.api.environments.dev.variables.P26_API_URL);
      assert.match(text(status), /切换失败：fixture/);
      assertReadOnly(calls);
    });
  }
}

test("AppPage leaves failed detection unknown and ignores a superseded recheck after a newer tray event", async (t) => {
  const { active, calls, find, text, overrides } = await renderPage(t);
  overrides.detect_active_environments = unavailable;
  await trayFailure();
  assert.ok(!find(activated));
  assert.equal(text(".badge"), "未确认");
  assert.match(text(status), /切换失败/);
  const delayed = deferred();
  overrides.detect_active_environments = () => delayed.promise;
  await trayFailure();
  delete overrides.detect_active_environments;
  active.api = ["sit"];
  await tray("sit");
  await act(async () => delayed.resolve(["dev"]));
  assert.equal(text(activated), "sit");
  assert.equal(text(selected), "sit");
  assert.match(text(status), /检测到 api\/sit 已激活/);
  assertReadOnly(calls);
});

for (const action of ["delete row", "failed save", "failed selection", "switch group"]) {
  test(`AppPage reconciles a pending tray check on ${action}`, async (t) => {
    const { active, calls, find, text, edit, click, overrides, requests } = await renderPage(t);
    await edit(url, "draft");
    const earlier = deferred();
    active.api = ["sit"];
    overrides.detect_active_environments = () => earlier.promise;
    await tray("sit");
    delete overrides.detect_active_environments;
    if (action === "delete row") {
      await click("删除变量");
      await click("删除");
      assert.equal(find(token).value, "draft");
    } else if (action === "failed save") {
      overrides.save_environment_variables = unavailable;
      await click("保存更改");
      assert.match(text(status), /保存失败/);
      assert.equal(find(url).value, "draft");
    } else {
      if (action === "failed selection") overrides.list_environments = unavailable;
      await click("worker");
      await click("放弃并预览");
      if (action === "failed selection") {
        assert.match(text(status), /读取环境失败/);
        assert.equal(find(url).value, "draft");
      }
    }
    const feedback = text(status);
    assert.doesNotMatch(feedback, /正在检测/);
    const switched = action === "switch group";
    assert.equal(text(activated), switched ? "dev" : "sit");
    assert.deepEqual(requests("detect_active_environments").at(-1), { groupName: switched ? "worker" : "api" });
    await act(async () => earlier.resolve(["sit"]));
    assert.equal(text(title), switched ? "worker / dev" : "api / dev");
    assert.equal(text(activated), switched ? "dev" : "sit");
    assert.equal(text(status), feedback);
    assert.deepEqual(requests("apply_environment"), []);
    if (action === "failed save") assert.equal(requests("save_environment_variables").length, 1);
    else assertReadOnly(calls);
  });
}

for (const command of ["list_groups", "list_environments", "get_environment_variables"]) {
  test(`AppPage persists initial ${command} failure and retries reads without mutations`, async (t) => {
    const { calls, find, text, click, overrides, requests } = await renderPage(t, { [command]: unavailable });
    assert.match(text("main"), /配置加载失败/);
    assert.doesNotMatch(text("main"), /暂无分组|请先新建|已保存|提交/);
    assert.equal(find(".workspace"), null);
    assert.ok(find(".primary-action").disabled);
    await click("重新加载");
    await click("网站与账号");
    await click("环境配置");
    assert.match(text("main"), /配置加载失败/);
    delete overrides[command];
    await click("重新加载");
    assert.equal(requests(command).length, 3);
    assert.equal(text(title), "api / dev");
    assert.equal(text(activated), "dev");
    assert.equal(find(token).type, "password");
    assertReadOnly(calls);
  });
}

test("AppPage keeps an empty workspace distinct from a failed initial load", async (t) => {
  const { calls, find, text } = await renderPage(t, { list_groups: () => [] });
  assert.match(text("main"), /暂无分组/);
  assert.equal(find(".refresh-failure"), null);
  assert.equal(find('[aria-label="新建分组"]').disabled, false);
  assertReadOnly(calls);
});

for (const late of ["resolve", "reject"]) {
  test(`AppPage checks the surviving group after a tray failure during a selection ${late}`, async (t) => {
    const { active, calls, click, find, groups, overrides, requests, text } = await renderPage(t);
    const pending = deferred();
    overrides.get_environment_variables = () => pending.promise;
    await click("worker");
    active.api = ["sit"];
    active.worker = ["sit"];
    await trayFailure();
    assert.ok(!find(activated));
    assert.match(text(status), /切换失败：fixture/);
    const next = late === "resolve" ? "worker" : "api";
    await act(async () => pending[late](late === "resolve" ? groups.worker.environments.dev.variables : new Error("late")));
    assert.equal(text(title), `${next} / dev`);
    assert.deepEqual(requests("detect_active_environments").at(-1), { groupName: next });
    assert.equal(text(activated), "sit");
    assert.match(text(trayFeedback), /切换失败：fixture/);
    if (late === "reject") assert.match(text(actionFeedback), /读取环境失败/);
    else assert.ok(!find(actionFeedback));
    assertReadOnly(calls);
  });
}

for (const failed of [true, false]) {
  test(`AppPage keeps the newer tray event after a rejected save, failure=${failed}`, async (t) => {
    const { active, click, edit, find, overrides, requests, text } = await renderPage(t);
    await edit(url, "draft");
    const pending = deferred();
    overrides.save_environment_variables = () => pending.promise;
    await click("保存更改");
    active.api = ["sit"];
    if (failed) await trayFailure();
    else await tray("sit");
    assert.ok(!find(activated));
    await act(async () => pending.reject(new Error("late save")));
    assert.match(text(status), failed ? /切换失败：fixture/ : /保留当前编辑内容/);
    assert.match(text(actionFeedback), /保存失败.*api\/dev/);
    assert.match(text(trayFeedback), failed ? /切换失败：fixture/ : /保留当前编辑内容/);
    assert.equal(text(activated), "sit");
    assert.equal(text(selected), "dev");
    assert.equal(find(url).value, "draft");
    assert.equal(requests("save_environment_variables").length, 1);
    assert.deepEqual(requests("apply_environment"), []);
  });
}

test("AppPage preserves newer tray failure during a rejected environment rename", async (t) => {
  const { active, click, edit, overrides, requests, text } = await renderPage(t);
  const pending = deferred();
  overrides.rename_environment = () => pending.promise;
  await click("重命名环境");
  await edit("dialog input", "local");
  await click("确认");
  active.api = ["sit"];
  await trayFailure();
  await act(async () => pending.reject(new Error("late rename")));
  assert.match(text(status), /切换失败：fixture/);
  assert.equal(text(activated), "sit");
  assert.equal(text(selected), "dev");
  assert.equal(requests("rename_environment").length, 1);
  assert.deepEqual(requests("save_environment_variables"), []);
  assert.deepEqual(requests("apply_environment"), []);
});

const sitApply = { groupName: "api", envName: "sit", mode: "persistent" };
const writeCommands = (calls) => calls.map(({ command }) => command)
  .filter((command) => /^(apply|save|create|delete|rename|import|export)_/.test(command));

async function notifyWorker(overrides) {
  const selection = { group: "worker", env: "dev" };
  overrides.get_current_env_selection = () => selection;
  await act(async () => {
    await emit("tray-switch-status", "已切换到 worker/dev");
    await emit("tray-switched-env", selection);
  });
}

for (const outcome of ["rejected", "partial", "unconfirmed"]) {
  for (const order of ["tray first", "apply first", "tray failure", "rapid notices"]) {
    test(`AppPage keeps ${outcome} api/sit feedback separately from ${order}`, async (t) => {
      const { calls, click, find, overrides, requests, text } = await renderPage(t);
      await click("sit");
      const before = requests("detect_active_environments").length;
      const pending = deferred();
      const rejected = outcome === "rejected";
      const failed = outcome === "partial" ? 1 : 0;
      overrides.apply_environment = () => rejected ? pending.promise : {
        summary: { total: 2, changed: 2 - failed, failed, success: 2 - failed },
        variable_results: [{ before: "private-before", after: "private-after" }],
      };
      if (!rejected) overrides.detect_active_environments = () => pending.promise;
      await click("立即应用");
      await click("设置");
      delete overrides.detect_active_environments;
      const release = () => act(async () => {
        if (rejected) pending.reject(new Error("private-error"));
        else pending.resolve(order === "apply first" ? ["dev"] : ["sit"]);
      });
      if (order === "apply first") await release();
      if (order === "rapid notices") {
        await tray("sit");
        await trayFailure();
      }
      if (order === "tray failure") await trayFailure();
      else await notifyWorker(overrides);
      if (order !== "apply first") await release();
      const trayFailed = order === "tray failure";
      const receipt = outcome === "unconfirmed" ? /未能确认.*api\/sit/ : /应用失败.*api\/sit/;
      const notice = trayFailed ? /切换失败：fixture/ : /检测到 worker\/dev 已激活/;
      for (const region of ["dialog", status]) {
        assert.match(text(region), receipt);
        assert.match(text(region), notice);
        assert.doesNotMatch(text(region), /private-|已应用|已切换到/);
        if (failed) assert.match(text(region), /2 项中 1 项失败/);
      }
      assert.equal(text('dialog [aria-label="操作结果"]'), text(actionFeedback));
      assert.equal(text('dialog [aria-label="托盘反馈"]'), text(trayFeedback));
      await click("关闭");
      assert.match(text(actionFeedback), receipt);
      assert.match(text(trayFeedback), notice);
      assert.doesNotMatch(text(trayFeedback), /应用失败|已应用/);
      if (!trayFailed) assert.doesNotMatch(text(trayFeedback), /切换失败/);
      assert.ok(!find(".app-footer .success"));
      assert.equal(text(title), trayFailed ? "api / sit" : "worker / dev");
      assert.equal(text(activated), "dev");
      assert.equal(text(".badge"), trayFailed ? "待应用" : "已激活");
      assert.deepEqual(requests("apply_environment"), [sitApply]);
      assert.deepEqual(writeCommands(calls), ["apply_environment"]);
      const checks = rejected && order !== "apply first" ? [] : [{ groupName: "api" }];
      assert.deepEqual(requests("detect_active_environments").slice(before), [
        ...checks, { groupName: trayFailed ? "api" : "worker" },
      ]);
    });
  }
}

test("AppPage clears only the previous operation on explicit retry and expires each message independently", async (t) => {
  const { calls, click, find, overrides, requests, text } = await renderPage(t);
  const timers = new Map();
  const schedule = window.setTimeout;
  const cancel = window.clearTimeout;
  t.mock.method(window, "setTimeout", (callback, delay, ...args) => {
    if (delay !== 4000) return schedule(callback, delay, ...args);
    timers.set(callback, callback);
    return callback;
  });
  t.mock.method(window, "clearTimeout", (id) => { if (!timers.delete(id)) cancel(id); });
  await click("sit");
  overrides.apply_environment = unavailable;
  await click("立即应用");
  await trayFailure();
  assert.match(text(status), /应用失败.*api\/sit/);
  assert.match(text(status), /切换失败/);
  await click("设置");
  assert.equal(timers.size, 0);
  await click("关闭");
  const retry = deferred();
  overrides.apply_environment = () => retry.promise;
  await click("立即应用");
  assert.ok(!find(actionFeedback));
  assert.match(text(trayFeedback), /切换失败/);
  await act(async () => retry.reject(new Error("private-retry")));
  assert.match(text(actionFeedback), /应用失败.*api\/sit/);
  assert.equal(timers.size, 2);
  const [first, second] = timers.values();
  await act(async () => first());
  assert.equal(timers.size, 1);
  assert.ok(Boolean(find(actionFeedback)) !== Boolean(find(trayFeedback)));
  await act(async () => second());
  assert.equal(text(status), "");
  delete overrides.apply_environment;
  await click("立即应用");
  assert.match(text(actionFeedback), /已应用 api\/sit/);
  assert.doesNotMatch(text(status), /失败/);
  assert.deepEqual(requests("apply_environment"), [sitApply, sitApply, sitApply]);
  assert.deepEqual(writeCommands(calls), Array(3).fill("apply_environment"));
});

for (const command of ["save_environment_variables", "rename_environment", "delete_group", "import_config"]) {
  test(`AppPage retains a safe ${command} rejection alongside a tray failure`, async (t) => {
    const { calls, click, edit, find, overrides, text } = await renderPage(t);
    const pending = deferred();
    overrides[command] = () => pending.promise;
    const save = command === "save_environment_variables";
    if (save) {
      await edit(url, "private-draft");
      await click("保存更改");
    } else if (command === "rename_environment") {
      await click("重命名环境");
      await edit("dialog input", "local");
      await click("确认");
    } else if (command === "delete_group") {
      await click("删除分组");
      await edit("dialog input", "api");
      await click("确认删除");
    } else {
      overrides["plugin:dialog|open"] = () => "private-file.yaml";
      await click("导入/导出配置");
      await click("导入");
      await click("选择文件");
      await click("确认导入");
    }
    await trayFailure();
    await act(async () => pending.reject(new Error("private-error")));
    const expected = { save_environment_variables: /保存失败.*api\/dev/, rename_environment: /重命名环境失败.*api\/dev/,
      delete_group: /删除分组失败.*api/, import_config: /导入失败/ }[command];
    if (command === "import_config") {
      assert.match(text("dialog"), expected);
      assert.match(text("dialog"), /切换失败/);
      await click("关闭");
    }
    assert.match(text(status), expected);
    assert.match(text(actionFeedback), expected);
    assert.match(text(trayFeedback), /切换失败：fixture/);
    assert.doesNotMatch(text(status), /private-/);
    assert.equal(text(title), "api / dev");
    if (save) assert.equal(find(url).value, "private-draft");
    await click("设置");
    assert.match(text("dialog"), expected);
    assert.match(text("dialog"), /切换失败/);
    assert.doesNotMatch(text("dialog"), /private-/);
    assert.deepEqual(writeCommands(calls), [command]);
  });
}

test("AppPage keeps both failures visible without echoing variable values or storage diagnostics", async (t) => {
  const { calls, click, edit, find, overrides, text } = await renderPage(t);
  const secret = "private-draft-value";
  await edit(token, secret);
  overrides.save_environment_variables = () => { throw new Error(`P26_API_TOKEN=${secret}`); };
  await click("保存更改");
  await act(async () => emit("tray-switch-status", `切换失败：failed to parse private-file.yaml: P26_API_TOKEN=${secret}`));
  await click("设置");
  for (const region of ["dialog", status]) {
    assert.match(text(region), /保存失败.*api\/dev/);
    assert.match(text(region), /切换失败/);
    assert.doesNotMatch(text(region), /private-|P26_API_TOKEN/);
  }
  assert.equal(find(token).value, secret);
  assert.equal(find(token).type, "password");
  assert.deepEqual(writeCommands(calls), ["save_environment_variables"]);
});

test("AppPage retains an explicit partial failure when the subsequent tray detection is unavailable", async (t) => {
  const { calls, click, find, overrides, text } = await renderPage(t);
  await click("sit");
  const delayed = deferred();
  overrides.apply_environment = () => ({ summary: { total: 2, failed: 1, changed: 1, success: 1 } });
  overrides.detect_active_environments = () => delayed.promise;
  await click("立即应用");
  assert.match(text(actionFeedback), /应用失败.*api\/sit.*1 项失败/);
  overrides.detect_active_environments = unavailable;
  await notifyWorker(overrides);
  await act(async () => delayed.resolve(["sit"]));
  assert.equal(text(title), "worker / dev");
  assert.ok(!find(activated));
  assert.equal(text(".badge"), "未确认");
  assert.match(text(actionFeedback), /应用失败.*api\/sit.*1 项失败/);
  assert.match(text(trayFeedback), /未能确认 worker\/dev/);
  assert.doesNotMatch(text(status), /已应用|已切换到/);
  assert.deepEqual(writeCommands(calls), ["apply_environment"]);
});

for (const added of [true, false]) {
  for (const route of ["sites", "settings"]) {
    test(`AppPage keeps a ${added ? "new" : "previously ordinary"} sensitive draft masked across ${route}`, async (t) => {
      const { calls, click, edit, find, text } = await renderPage(t);
      if (added) await click("新增变量");
      const index = added ? 3 : 2;
      const key = `input[aria-label="变量名 ${index}"]`;
      const value = `input[aria-label="变量值 ${index}"]`;
      const sample = randomUUID();
      const masked = () => {
        assert.equal(find(value).type, "password");
        assert.ok(find(value).value === sample);
      };
      assert.equal(find(value).type, "text");
      await edit(key, "TEMP_TOKEN");
      await edit(value, sample);
      masked();
      await edit(key, "");
      masked();
      await click("显示敏感值");
      assert.equal(find(value).type, "text");
      if (route === "sites") {
        await click("网站与账号");
        await click("环境配置");
      } else {
        await click("设置");
        masked();
        await click("关闭");
      }
      masked();
      await edit(key, "PUBLIC_LABEL");
      await edit(key, "PUBLIC_ALIAS");
      masked();
      await click("显示敏感值");
      await trayFailure();
      masked();
      await click("显示敏感值");
      await tray("sit");
      masked();
      assert.equal(text(title), "api / dev");
      await click("放弃更改");
      await click("放弃更改");
      assert.equal(find(url).type, "text");
      assert.equal(find(token).type, "password");
      assert.ok(!find('input[aria-label="变量值 3"]'));
      assertReadOnly(calls);
    });
  }
}

test("AppPage keeps masking history with a filtered draft when earlier rows are removed", async (t) => {
  const { calls, click, edit, find } = await renderPage(t);
  const search = 'input[aria-label="搜索变量名"]';
  const key = 'input[aria-label="变量名 3"]';
  const value = 'input[aria-label="变量值 3"]';
  const sample = randomUUID();
  await click("新增变量");
  await edit(key, "TEMP_PASSWORD");
  await edit(value, sample);
  await click("显示敏感值");
  await edit(key, "ALIAS");
  assert.equal(find(value).type, "password");
  await click("显示敏感值");
  await edit(search, "alias");
  assert.equal(find(value).type, "password");
  await edit(search, "token");
  assert.ok(!find(value));
  await click("删除变量");
  await click("删除");
  await edit(search, "");
  assert.equal(find(token).type, "text");
  assert.equal(find(url).type, "password");
  assert.ok(find(url).value === sample);
  await edit(search, "alias");
  await click("删除变量");
  await click("删除");
  await click("新增变量");
  assert.equal(find(url).type, "text");
  assert.equal(find(url).value, "");
  assertReadOnly(calls);
});

test("AppPage keeps sensitivity on rejected save and rebuilds it from saved keys on reload", async (t) => {
  const { calls, click, edit, find, overrides, requests } = await renderPage(t);
  const key = 'input[aria-label="变量名 2"]';
  await edit(key, "TEMP_SECRET");
  await edit(key, "PUBLIC_ALIAS");
  assert.equal(find(url).type, "password");
  overrides.save_environment_variables = unavailable;
  await click("保存更改");
  assert.equal(find(url).type, "password");
  delete overrides.save_environment_variables;
  await click("保存更改");
  assert.equal(find(key).value, "PUBLIC_ALIAS");
  assert.equal(find(url).type, "text");
  assert.equal(find(token).type, "password");
  for (const request of requests("save_environment_variables")) {
    assert.deepEqual(Object.keys(request).sort(), ["envName", "groupName", "variables"]);
    assert.deepEqual(Object.keys(request.variables).sort(), ["P26_API_TOKEN", "PUBLIC_ALIAS"]);
    assert.ok(Object.values(request.variables).every((value) => typeof value === "string"));
  }
  assert.deepEqual(writeCommands(calls), ["save_environment_variables", "save_environment_variables"]);
});

for (const partial of [true, false]) {
  for (const result of ["empty", "reject", "match"]) {
    test(`AppPage invalidates old activation before ${result} detection after ${partial ? "partial" : "complete"} write`, async (t) => {
      const { active, calls, click, find, overrides, requests, text } = await renderPage(t);
      await click("sit");
      const before = requests("detect_active_environments").length;
      const pending = deferred();
      const failed = partial ? 1 : 0;
      overrides.apply_environment = () => {
        active.api = result === "match" ? ["sit"] : [];
        return { summary: { total: 2, success: 2 - failed, changed: 2 - failed, failed } };
      };
      overrides.detect_active_environments = () => pending.promise;
      await click("立即应用");
      assert.equal(text(selected), "sit");
      assert.ok(find(".primary-action").disabled);
      assert.ok(!find(activated));
      assert.equal(text(".badge"), "未确认");
      assert.match(text(".summary-band p"), /激活状态未知/);
      assert.doesNotMatch(text(status), /已应用/);
      if (partial) assert.match(text(actionFeedback), /应用失败.*api\/sit.*1 项失败/);
      await act(async () => result === "reject" ? pending.reject(new Error("unavailable")) : pending.resolve(active.api));
      assert.equal(text(".badge"), { empty: "待应用", reject: "未确认", match: "已激活" }[result]);
      assert.match(text(".summary-band p"), { empty: /暂无激活环境/, reject: /激活状态未知/, match: /当前生效：sit/ }[result]);
      if (partial) assert.match(text(actionFeedback), /应用失败.*api\/sit.*1 项失败/);
      else assert.match(text(actionFeedback), result === "match" ? /已应用 api\/sit/ : /未能确认 api\/sit/);
      assert.ok(!find(trayFeedback));
      assert.deepEqual(requests("apply_environment"), [sitApply]);
      assert.deepEqual(requests("detect_active_environments").slice(before), [{ groupName: "api" }]);
      assert.deepEqual(writeCommands(calls), ["apply_environment"]);
    });
  }
}

for (const separated of [false, true]) {
  test(`AppPage accepts ${separated ? "separated" : "batched"} tray reads after one explicit application`, async (t) => {
    const { calls, click, overrides, requests, text } = await renderPage(t);
    await click("sit");
    const before = requests("detect_active_environments").length;
    overrides.apply_environment = unavailable;
    await click("立即应用");
    if (separated) {
      const target = { group: "worker", env: "dev" };
      overrides.get_current_env_selection = () => target;
      await act(async () => emit("tray-switch-status", "已切换到 worker/dev"));
      assert.equal(text(title), "worker / dev");
      await act(async () => emit("tray-switched-env", target));
    } else await notifyWorker(overrides);
    const reads = requests("detect_active_environments").slice(before).map(({ groupName }) => groupName);
    assert.deepEqual(reads, separated ? ["api", "worker", "worker"] : ["api", "worker"]);
    assert.match(text(actionFeedback), /应用失败.*api\/sit/);
    assert.match(text(trayFeedback), /检测到 worker\/dev 已激活/);
    assert.deepEqual(requests("apply_environment"), [sitApply]);
    assert.deepEqual(writeCommands(calls), ["apply_environment"]);
  });
}
