import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { parseHTML } from "linkedom";
import { act, createElement } from "react";
import { createServer } from "vite";

const { groups } = JSON.parse(await readFile(new URL("./fixtures/p26.json", import.meta.url), "utf8"));

test("AppPage previews masked sit variables while dev stays active until Apply", async (t) => {
  const { window, document } = parseHTML("<html><body><div id='root'></div></body></html>");
  Object.assign(globalThis, { window, document, IS_REACT_ACT_ENVIRONMENT: true });
  if (!("navigator" in globalThis)) {
    // React DOM reads the global user agent during import, including on Node 20.
    globalThis.navigator = { userAgent: "Node.js" };
    t.after(() => { delete globalThis.navigator; });
  }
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

  const active = { api: "dev", worker: "dev" };
  const applies = [];
  const unexpected = [];
  mockIPC((command, args) => {
    const { groupName, envName } = args ?? {};
    switch (command) {
      case "get_runtime_capabilities": return { apply_scope_hint: "" };
      case "list_groups": return Object.entries(groups).map(([name, group]) => ({
        name, env_count: Object.keys(group.environments).length,
      }));
      case "list_environments": return Object.entries(groups[groupName].environments).map(([name, env]) => ({
        name, group: groupName, var_count: Object.keys(env.variables).length,
      }));
      case "get_environment_variables": return groups[groupName].environments[envName].variables;
      case "detect_active_environments": return [active[groupName]];
      case "apply_environment":
        applies.push(args);
        active[groupName] = envName;
        return { group: groupName, environment: envName, summary: { total: 2, success: 2, failed: 0, changed: 2 } };
      default:
        unexpected.push(command);
        throw new Error(`Unexpected IPC ${command}`);
    }
  }, { shouldMockEvents: true });

  await act(async () => root.render(createElement(AppPage)));
  const text = (selector) => document.querySelector(selector).textContent;
  assert.equal(text(".topbar-status"), "api/dev");
  const sit = [...document.querySelectorAll(".nav-item strong")].find((item) => item.textContent === "sit");
  await act(async () => sit.closest("button").click());
  assert.equal(text(".summary-band strong"), "api/sit");
  assert.equal(text(".topbar-status"), "api/dev");
  assert.equal(text(".active-env strong"), "dev");
  assert.equal(document.querySelector('input[type="password"]').value, groups.api.environments.sit.variables.P26_API_TOKEN);
  assert.deepEqual(applies, []);

  await act(async () => document.querySelector(".primary-action").click());
  assert.deepEqual(applies, [{ groupName: "api", envName: "sit", mode: "persistent" }]);
  assert.equal(text(".topbar-status"), "api/sit");
  assert.equal(text(".active-env strong"), "sit");

  await act(async () => emit("tray-switched-env", { group: "worker", env: "dev" }));
  assert.equal(text(".summary-band strong"), "worker/dev");
  assert.equal(text(".topbar-status"), "worker/dev");
  assert.equal(document.querySelector('input[type="password"]').value, groups.worker.environments.dev.variables.P26_WORKER_PASSWORD);
  assert.equal(applies.length, 1);
  assert.deepEqual(unexpected, []);
});
