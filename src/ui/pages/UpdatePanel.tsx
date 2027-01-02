import { useCallback, useEffect, useRef, useState } from "react";
import { getVersion } from "@tauri-apps/api/app";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { check, type DownloadEvent, type Update } from "@tauri-apps/plugin-updater";

export type UpdaterState = {
  current: string;
  update: Update | null;
  checking: boolean;
  downloading: boolean;
  installing: boolean;
  ready: boolean;
  downloaded: number;
  total: number | null;
  error: string;
  versionNotice: string;
};

const initial: UpdaterState = {
  current: "读取中…", update: null, checking: false, downloading: false,
  installing: false, ready: false, downloaded: 0, total: null, error: "", versionNotice: "",
};

export function useUpdater(supportedOverride?: boolean) {
  const [state, setState] = useState(initial);
  const [configured, setConfigured] = useState(false);
  const updateRef = useRef<Update | null>(null);
  const mounted = useRef(true);
  const operationRef = useRef<"check" | "download" | "install" | null>(null);
  const nativeUpdaterPlatform = supportedOverride ?? (isTauri() && !navigator.userAgent.includes("Node.js") &&
    /Macintosh|Mac OS X|Windows NT/i.test(navigator.userAgent));
  const nativeUpdaterAvailable = nativeUpdaterPlatform && configured;

  const closeCurrentUpdate = useCallback(async () => {
    const update = updateRef.current;
    updateRef.current = null;
    await update?.close().catch(() => undefined);
  }, []);

  const checkUpdate = useCallback(async () => {
    if (!mounted.current || !nativeUpdaterAvailable || operationRef.current !== null) return;
    operationRef.current = "check";
    setState((current) => ({
      ...current, update: null, checking: true, downloading: false,
      installing: false, ready: false, downloaded: 0, total: null, error: "",
    }));
    try {
      await closeCurrentUpdate();
      const current = await getVersion();
      const update = await check({ timeout: 20_000 });
      if (!mounted.current) {
        await update?.close();
        return;
      }
      updateRef.current = update;
      setState((existing) => ({ ...existing, current, update, checking: false, downloading: false, ready: false, downloaded: 0, total: null, error: "" }));
      if (!update) return;
      operationRef.current = "download";
      setState((existing) => ({ ...existing, downloading: true }));
      let downloaded = 0;
      await update.download((event: DownloadEvent) => {
        if (!mounted.current) return;
        if (event.event === "Started") {
          setState((existing) => ({ ...existing, total: event.data.contentLength ?? null }));
        } else if (event.event === "Progress") {
          downloaded += event.data.chunkLength;
          setState((existing) => ({ ...existing, downloaded }));
        }
      }, { timeout: 10 * 60_000 });
      if (mounted.current) setState((existing) => ({ ...existing, downloading: false, ready: true }));
    } catch (error) {
      await closeCurrentUpdate();
      if (mounted.current) setState((existing) => ({ ...existing, update: null, checking: false, downloading: false, ready: false, error: String(error) }));
    } finally {
      if (!mounted.current) await closeCurrentUpdate();
      operationRef.current = null;
      if (mounted.current) setState((existing) => ({ ...existing, checking: false }));
    }
  }, [closeCurrentUpdate, nativeUpdaterAvailable]);

  useEffect(() => {
    if (!nativeUpdaterPlatform) return;
    let active = true;
    void invoke<boolean>("updater_configured").then((enabled) => {
      if (active) setConfigured(enabled === true);
    }).catch(() => undefined);
    void getVersion().then((current) => {
      if (!active) return;
      const expected = localStorage.getItem("p31.pending-update-version");
      let versionNotice = "";
      if (expected && expected === current) {
        versionNotice = `更新后已运行版本 ${current}。`;
        localStorage.removeItem("p31.pending-update-version");
      } else if (expected) {
        versionNotice = `更新后版本核对未通过：当前 ${current}，目标 ${expected}。可重试更新，当前版本仍可使用。`;
      }
      setState((existing) => ({ ...existing, current, versionNotice }));
    }).catch(() => undefined);
    return () => { active = false; };
  }, [nativeUpdaterPlatform]);

  useEffect(() => {
    mounted.current = true;
    if (nativeUpdaterAvailable) void checkUpdate();
    const timer = nativeUpdaterAvailable ? window.setInterval(() => void checkUpdate(), 6 * 60 * 60 * 1000) : undefined;
    return () => {
      mounted.current = false;
      if (timer !== undefined) window.clearInterval(timer);
      // An active operation owns the resource until its IPC call settles.
      if (operationRef.current === null) void closeCurrentUpdate();
    };
  }, [checkUpdate, closeCurrentUpdate, nativeUpdaterAvailable]);

  const installUpdate = async () => {
    const update = updateRef.current;
    if (!mounted.current || !nativeUpdaterAvailable || !update || operationRef.current !== null || state.checking || state.downloading || !state.ready) return;
    operationRef.current = "install";
    try {
      localStorage.setItem("p31.pending-update-version", update.version);
    } catch {
      operationRef.current = null;
      setState((existing) => ({ ...existing, error: "无法保存更新恢复状态，请检查应用数据目录权限。" }));
      return;
    }
    setState((existing) => ({ ...existing, installing: true, error: "" }));
    try {
      await update.install();
      await closeCurrentUpdate();
      if (mounted.current) setState((existing) => ({ ...existing, update: null, ready: false }));
      const { relaunch } = await import("@tauri-apps/plugin-process");
      await relaunch();
    } catch (error) {
      await closeCurrentUpdate();
      localStorage.removeItem("p31.pending-update-version");
      if (mounted.current) setState((existing) => ({ ...existing, update: null, ready: false, installing: false, error: `更新安装失败，可继续使用当前版本并重试：${String(error)}` }));
    } finally {
      if (!mounted.current) await closeCurrentUpdate();
      operationRef.current = null;
    }
  };

  return { state, checkUpdate, installUpdate, supported: nativeUpdaterAvailable };
}

export default function UpdatePanel({ updater, hasUnsavedChanges, saving, onSaveChanges }: {
  updater: ReturnType<typeof useUpdater>;
  hasUnsavedChanges: boolean;
  saving: boolean;
  onSaveChanges: () => Promise<void>;
}) {
  const { state, checkUpdate, installUpdate } = updater;
  const percent = state.total ? Math.min(100, Math.round(state.downloaded / state.total * 100)) : null;
  return <section className="update-panel" aria-label="应用更新">
    <div className="update-heading"><h3>应用更新</h3><span className="muted">当前版本 {state.current}</span></div>
    <p className="muted">仅支持从 DMG 安装的 macOS 版本和 NSIS 安装的 Windows 版本。</p>
    {state.versionNotice && <p className={state.versionNotice.includes("未通过") ? "update-error" : "update-ready"} role="status">{state.versionNotice}</p>}
    {!updater.supported && <p className="update-warning">此构建未启用应用内更新。</p>}
    {state.update && <div className="update-card">
      <strong>发现新版本 {state.update.version}</strong>
      {state.update.body && <p className="update-notes">{state.update.body}</p>}
      {state.downloading && <div className="update-progress" aria-live="polite">
        <span>{percent === null ? "正在后台下载更新…" : `下载中 ${percent}%`}</span>
        <progress value={percent ?? undefined} max="100" />
      </div>}
      {state.ready && <p className="update-ready">更新包已下载并通过签名验证。</p>}
      {hasUnsavedChanges && <p className="update-warning">有未保存的修改。保存修改后可继续安装，也可以暂缓更新；当前修改会保留。</p>}
      <div className="update-actions">
        {hasUnsavedChanges && <button type="button" className="save-action" disabled={saving || !state.ready} onClick={() => void onSaveChanges()}>
          {saving ? "保存中…" : "保存修改"}
        </button>}
        <button type="button" className="save-action" disabled={!state.ready || state.checking || state.downloading || state.installing || hasUnsavedChanges || saving} onClick={() => void installUpdate()}>
          {state.installing ? "正在更新…" : "更新并重启"}
        </button>
        {state.error && <button type="button" className="ghost-action" disabled={state.checking} onClick={() => void checkUpdate()}>重试</button>}
      </div>
    </div>}
    {updater.supported && !state.update && !state.error && !state.checking && <p className="update-ready">已是最新版本。</p>}
    {state.checking && <p className="muted">正在检查 stable 版本…</p>}
    {state.error && <div className="update-error" role="alert">
      <p>更新检查或下载失败，当前版本仍可使用。请检查网络或系统权限后重试。</p>
      <button type="button" className="ghost-action" disabled={state.checking} onClick={() => void checkUpdate()}>重试</button>
    </div>}
    <button type="button" className="ghost-action update-check" disabled={!updater.supported || state.checking || state.downloading || state.installing} onClick={() => void checkUpdate()}>
      {state.checking ? "检查中…" : "手动检查更新"}
    </button>
  </section>;
}
