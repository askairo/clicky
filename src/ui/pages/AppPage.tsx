import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { CheckCircle2, CircleAlert, Globe, Layers, Monitor, Moon, Plug, Settings2, Sun, X } from "lucide-react";
import "../styles/app.css";
import { useClickyPageModel } from "../hooks/useClickyPageModel";
import type { ImportConflictStrategy, ImportTargetMode } from "../../domain";
import { themeLabel } from "../../utils/clickyHelpers";
import EnvironmentPage from "./EnvironmentPage";

function Modal({ title, onClose, wide, children }: {
  title: string;
  onClose: () => void;
  wide?: boolean;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const dialog = ref.current!;
    dialog.showModal();
    dialog.querySelector<HTMLInputElement>("input:not([readonly])")?.focus();
    return () => dialog.close();
  }, []);
  return (
    <dialog ref={ref} aria-label={title} className={wide ? "io-modal" : "action-modal"}
      onCancel={onClose} onClick={(e) => { if (e.target === e.currentTarget) onClose(); }}>
      <div>{children}</div>
    </dialog>
  );
}

function Feedback({ c, modal = false }: { c: ReturnType<typeof useClickyPageModel>; modal?: boolean }) {
  const { actionFeedback, trayFeedback } = c;
  if (modal && !actionFeedback && !trayFeedback) return null;
  const tone = actionFeedback?.tone === "error" || trayFeedback?.tone === "error"
    ? "error" : actionFeedback?.tone ?? trayFeedback?.tone ?? "info";
  const message = (label: string, feedback: typeof actionFeedback) => feedback && (
    <div className={`feedback-line ${feedback.tone}`} role="group" aria-label={label}>
      {actionFeedback && trayFeedback && <strong>{label}</strong>}
      {feedback.tone === "success" && <CheckCircle2 size={16} />}
      {feedback.tone === "error" && <CircleAlert size={16} />}
      <span>{feedback.status}</span>
    </div>
  );
  return (
    <div role="status" className={modal ? `modal-status ${tone}` : tone}>
      {message("操作结果", actionFeedback)}
      {message("托盘反馈", trayFeedback)}
    </div>
  );
}

function App() {
  const [sites, setSites] = useState(false);
  const [settings, setSettings] = useState(false);
  const c = useClickyPageModel(settings);
  const openSettings = () => {
    c.setRevealSensitive(false);
    setSettings(true);
  };

  return (
    <div className="app-shell">
      <header className="topbar">
        <nav aria-label="主导航">
          <div className="brand"><img src="/clicky-logo.png" alt="" />Clicky</div>
          <button className="tab" aria-current={!sites ? "page" : undefined} onClick={() => setSites(false)}>
            <Layers size={17} />环境配置
          </button>
          <button className="tab" aria-current={sites ? "page" : undefined}
            onClick={() => { c.setRevealSensitive(false); setSites(true); }}>
            <Globe size={17} />网站与账号
          </button>
          <div className="theme-control" role="group" aria-label="主题">
            {(["system", "light", "dark"] as const).map((mode) => (
              <button key={mode} className="icon-button" aria-pressed={c.theme === mode}
                onClick={() => c.setTheme(mode)} title={themeLabel(mode)} aria-label={themeLabel(mode)}>
                {mode === "system" && <Monitor size={16} />}
                {mode === "light" && <Sun size={16} />}
                {mode === "dark" && <Moon size={16} />}
              </button>
            ))}
          </div>
          <button className="icon-button" aria-label="设置" title="设置" onClick={openSettings}>
            <Settings2 size={18} />
          </button>
        </nav>
      </header>

      {sites ? (
        <main>
          <div className="summary-band"><h1>网站与账号</h1></div>
          <section className="sites-empty">
            <Globe size={32} />
            <h2>网站与账号管理暂未开放</h2>
            <p>当前版本不支持添加网站或保存账号和密码。</p>
            <button className="ghost-action" onClick={() => setSites(false)}>返回环境配置</button>
          </section>
        </main>
      ) : <EnvironmentPage c={c} />}

      <footer className="app-footer">
        {!c.ioModalOpen && !c.actionModal && <Feedback c={c} />}
        <button onClick={openSettings}><Plug size={16} />MCP 未开启</button>
      </footer>

      {settings && (
        <Modal title="设置" onClose={() => setSettings(false)}>
          <header className="io-modal-header">
            <h2>设置</h2>
            <button className="icon-button" aria-label="关闭" onClick={() => setSettings(false)}><X size={17} /></button>
          </header>
          <div className="settings-body">
            <h3><Plug size={18} />MCP 服务 <small>未开启</small></h3>
            <p>当前版本暂不提供 MCP 服务。Agent 无法通过 MCP 查询配置，环境切换可正常使用。</p>
          </div>
          <Feedback c={c} modal />
        </Modal>
      )}

      {c.ioModalOpen && (
        <Modal title="导入 / 导出" onClose={() => c.setIoModalOpen(false)} wide>
          <header className="io-modal-header">
            <div><span className="eyebrow">配置管理</span><h3>导入 / 导出</h3></div>
            <button className="icon-button" type="button" onClick={() => c.setIoModalOpen(false)} aria-label="关闭"><X size={16} /></button>
          </header>

          <div className="segment-control" role="group" aria-label="导入导出标签">
            <button className={c.ioTab === "export" ? "segment active" : "segment"} type="button" onClick={() => c.setIoTab("export")}>导出</button>
            <button className={c.ioTab === "import" ? "segment active" : "segment"} type="button" onClick={() => c.setIoTab("import")}>导入</button>
          </div>

          {c.ioTab === "export" && (
            <div className="io-modal-body">
              <div className="segment-control">
                <button className={c.exportScope === "all" ? "segment active" : "segment"} type="button" onClick={() => c.setExportScope("all")}>全量导出</button>
                <button className={c.exportScope === "selected" ? "segment active" : "segment"} type="button" onClick={() => c.setExportScope("selected")}>按分组导出</button>
              </div>

              {c.exportScope === "selected" && (
                <div className="tag-grid">
                  {c.groups.map((g) => (
                    <button key={`export-${g.name}`} type="button" className={c.selectedExportGroups.includes(g.name) ? "tag-chip active" : "tag-chip"} onClick={() => c.toggleExportGroup(g.name)}>{g.name}</button>
                  ))}
                </div>
              )}

              <p className="muted">仅导出已保存的环境配置。文件包含明文变量值，请妥善保管。</p>
              <div className="io-path-line">
                <input aria-label="导出路径" value={c.exportPath} readOnly placeholder="导出路径将在保存后显示" />
                <button className="save-action" type="button" onClick={c.onExportConfig}>导出到文件</button>
              </div>
            </div>
          )}

          {c.ioTab === "import" && (
            <div className="io-modal-body">
              <div className="io-path-line">
                <input aria-label="导入路径" value={c.importPath} readOnly placeholder="请选择导入文件（.yaml/.yml）" />
                <button className="ghost-action" type="button" onClick={c.onPickImportPath}>选择文件</button>
              </div>

              <div className="io-form-grid">
                <label>目标模式
                  <select value={c.importTargetMode} onChange={(e) => c.setImportTargetMode(e.target.value as ImportTargetMode)}>
                    <option value="keep_groups">保持原分组</option>
                    <option value="into_group">导入到指定分组</option>
                  </select>
                </label>
                <label>冲突策略
                  <select value={c.importConflictStrategy} onChange={(e) => c.setImportConflictStrategy(e.target.value as ImportConflictStrategy)}>
                    <option value="skip_existing">跳过已存在（默认）</option>
                    <option value="overwrite_existing">覆盖已存在</option>
                    <option value="only_add_new">仅新增</option>
                  </select>
                </label>
              </div>

              {c.importTargetMode === "into_group" && (
                <div className="io-path-line"><input value={c.importTargetGroup} onChange={(e) => c.setImportTargetGroup(e.target.value)} placeholder="目标分组名" /></div>
              )}

              {c.hasUnsavedChanges && <p>请先保存或放弃变量草稿，再导入配置。</p>}
              <div className="io-actions">
                <button className="ghost-action" type="button" onClick={c.onPreviewImport}>预览导入</button>
                <button className="save-action" type="button" disabled={c.hasUnsavedChanges || c.saving || c.loading} onClick={c.onImportConfig}>确认导入</button>
              </div>

              {c.importPreview && (
                <div className="preview-stats">
                  <div><span className="eyebrow">分组 新增/跳过</span><strong>{c.importPreview.groups_added}/{c.importPreview.groups_skipped}</strong></div>
                  <div><span className="eyebrow">环境 新增/跳过</span><strong>{c.importPreview.envs_added}/{c.importPreview.envs_skipped}</strong></div>
                  <div><span className="eyebrow">变量 新增/覆盖/跳过</span><strong>{c.importPreview.vars_added}/{c.importPreview.vars_overwritten}/{c.importPreview.vars_skipped}</strong></div>
                </div>
              )}
            </div>
          )}
          <Feedback c={c} modal />
        </Modal>
      )}

      {c.actionModal && (
        <Modal title={c.actionModal.title} onClose={c.closeActionModal}>
          <header className="io-modal-header">
            <div>
              <h3>{c.actionModal.title}</h3>
              {c.actionModal.description && <p>{c.actionModal.description}</p>}
            </div>
            <button className="icon-button" type="button" onClick={c.closeActionModal} aria-label="关闭"><X size={16} /></button>
          </header>

          <div className="action-modal-body">
            {c.actionModal.primaryLabel && (
              <label className="action-modal-label">
                <span>{c.actionModal.primaryLabel}</span>
                <input
                  type="text"
                  value={c.actionModal.primaryValue}
                  onChange={(e) => c.onActionModalPrimaryChange(e.target.value)}
                  placeholder={c.actionModal.primaryPlaceholder}
                />
              </label>
            )}
            {c.actionModal.secondaryLabel && (
              <label className="action-modal-label">
                <span>{c.actionModal.secondaryLabel}</span>
                <input
                  value={c.actionModal.secondaryValue}
                  onChange={(e) => c.onActionModalSecondaryChange(e.target.value)}
                  placeholder={c.actionModal.secondaryPlaceholder}
                />
              </label>
            )}
          </div>

          <footer className="action-modal-actions">
            <button className="ghost-action" type="button" onClick={c.closeActionModal}>取消</button>
            <button className={c.actionModal.danger ? "danger-action" : "save-action"} type="button" disabled={c.loading || c.saving} onClick={c.onActionModalConfirm}>
              {c.actionModal.confirmLabel}
            </button>
          </footer>
          <Feedback c={c} modal />
        </Modal>
      )}
    </div>
  );
}

export default App;
