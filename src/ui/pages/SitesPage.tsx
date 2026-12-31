import { useCallback, useEffect, useLayoutEffect, useRef, useState, type FormEvent, type RefObject } from "react";
import { flushSync } from "react-dom";
import { ExternalLink, Eye, EyeOff, Folder, Globe, LockKeyhole, Pencil, Plus, Search, Trash2, X } from "lucide-react";
import Modal from "../components/Modal";
import {
  deleteSite, listSites, openSite, revealSitePassword, retrySiteCredentialCleanup, retrySiteStorage, saveSite,
  type Site, type SiteInput, type SiteList,
} from "../../service/sitesApi";

const errors = new Map<string, string>([
  ["invalid_public_url", "请输入公开的 HTTP(S) 主机或路径，可含端口。禁止本机或私有地址、用户名、密码、查询参数和片段。"],
  ["invalid_site_password", "请输入有效的密码，长度不能超过 2560 字节。"],
  ["invalid_site_category", "请选择一个网站分类。"],
  ["site_name_required", "请输入网站名称。"],
  ["site_not_found", "网站记录已不存在，请刷新后重试。"],
  ["site_vault_unavailable", "当前系统的凭据库不可用。"],
  ["site_vault_denied", "系统凭据库拒绝了操作。请解锁或允许访问后重试。"],
  ["site_password_missing", "系统凭据库中找不到此密码。"],
  ["site_storage_failed", "网站记录暂时无法读写，请重试。"],
  ["site_open_failed", "无法打开网站，请重试。"],
]);

function errorText(error: unknown) {
  return (typeof error === "string" && errors.get(error)) || "操作失败，请重试。";
}

type SiteDialog = { type: "edit"; site?: Site } | { type: "delete"; site: Site };

function SiteForm({ site, categories, category, busy, error, passwordInput, onClose, onSave }: {
  site?: Site;
  categories: string[];
  category: string | null;
  busy: boolean;
  error: string;
  passwordInput: RefObject<HTMLInputElement | null>;
  onClose: () => void;
  onSave: (input: SiteInput) => void;
}) {
  const [remove, setRemove] = useState(false);
  const title = site ? "编辑网站" : "添加网站";
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy) return;
    const data = new FormData(event.currentTarget);
    const password = passwordInput.current?.value ?? "";
    onSave({
      id: site?.id ?? null,
      name: String(data.get("name")),
      url: String(data.get("url")),
      category: String(data.get("category")),
      account: String(data.get("account")),
      password: remove ? { action: "remove" } : password ? { action: "set", value: password } : { action: "keep" },
    });
  }

  return (
    <Modal title={title} onClose={onClose}>
      <form autoComplete="off" onSubmit={submit}>
        <header className="io-modal-header">
          <h2>{title}</h2>
          <button className="icon-button" type="button" aria-label="关闭" disabled={busy} onClick={onClose}><X size={17} /></button>
        </header>
        <fieldset className="action-modal-body site-form" disabled={busy}>
          <label className="action-modal-label">网站名称<input name="name" required defaultValue={site?.name} /></label>
          <label className="action-modal-label">公开网址<input name="url" required inputMode="url" defaultValue={site?.url} placeholder="https://example.test" /></label>
          <div className="action-modal-label">
            <label htmlFor="site-category">分类</label>
            <select id="site-category" name="category" defaultValue={site?.category ?? category ?? categories[0]}>
              {categories.map((name) => <option key={name}>{name}</option>)}
            </select>
          </div>
          <label className="action-modal-label">账号<input name="account" defaultValue={site?.account} /></label>
          <div className="site-password-editor">
            <label className="action-modal-label">密码
              <input type="password" autoComplete="new-password" disabled={remove} ref={passwordInput}
                placeholder={site?.has_password ? "留空保留现有密码" : "可选"} />
            </label>
            {site?.has_password && (
              <button type="button" onClick={() => {
                if (passwordInput.current) passwordInput.current.value = "";
                setRemove(!remove);
              }}>
                {remove ? "撤销移除" : "移除密码"}
              </button>
            )}
          </div>
          {remove && <small>保存后将解除该记录的密码关联。</small>}
          {error && <p className="site-error" role="alert">{error}</p>}
        </fieldset>
        <footer className="action-modal-actions">
          <button className="ghost-action" type="button" disabled={busy} onClick={onClose}>取消</button>
          <button className="save-action" type="submit" disabled={busy}>{busy ? "正在保存…" : "保存"}</button>
        </footer>
      </form>
    </Modal>
  );
}

export default function SitesPage({ settingsOpen }: { settingsOpen: boolean }) {
  const [data, setData] = useState<SiteList>();
  const [loadError, setLoadError] = useState("");
  const [loading, setLoading] = useState(true);
  const [category, setCategory] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [dialog, setDialog] = useState<SiteDialog>();
  const [dialogError, setDialogError] = useState("");
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<{ text: string; error?: boolean }>();
  const [revealed, setRevealed] = useState<{ id: string; ready: boolean }>();
  const revealVersion = useRef(0);
  const loadVersion = useRef(0);
  const searchInput = useRef<HTMLInputElement>(null);
  const draftPassword = useRef<HTMLInputElement>(null);
  const passwordOutput = useRef<HTMLSpanElement>(null);
  const restoreSearch = useRef(false);

  const bindPasswordOutput = useCallback((node: HTMLSpanElement | null) => {
    if (passwordOutput.current) passwordOutput.current.textContent = "";
    passwordOutput.current = node;
  }, []);

  const hidePassword = useCallback(() => {
    revealVersion.current++;
    if (passwordOutput.current) passwordOutput.current.textContent = "";
    setRevealed(undefined);
  }, []);

  async function load(retryMigration = false) {
    const version = ++loadVersion.current;
    setLoading(true);
    try {
      const result = await (retryMigration ? retrySiteStorage() : listSites());
      if (version === loadVersion.current) {
        setData(result);
        setLoadError("");
      }
    } catch (error) {
      if (version === loadVersion.current) setLoadError(errorText(error));
    } finally {
      if (version === loadVersion.current) setLoading(false);
    }
  }

  useEffect(() => {
    void load();
    return () => { revealVersion.current++; loadVersion.current++; };
  }, []);

  useLayoutEffect(() => {
    const onHide = () => {
      if (draftPassword.current) draftPassword.current.value = "";
      // Close-to-tray waits for the WebView to finish this synchronous scrub.
      flushSync(hidePassword);
    };
    const onVisibilityChange = () => { if (document.hidden) onHide(); };
    window.addEventListener("clicky-main-window-hiding", onHide);
    window.addEventListener("pagehide", onHide);
    document.addEventListener("visibilitychange", onVisibilityChange);
    return () => {
      window.removeEventListener("clicky-main-window-hiding", onHide);
      window.removeEventListener("pagehide", onHide);
      document.removeEventListener("visibilitychange", onVisibilityChange);
      revealVersion.current++;
    };
  }, [hidePassword]);

  useLayoutEffect(() => {
    if (settingsOpen) hidePassword();
  }, [settingsOpen, hidePassword]);

  useLayoutEffect(() => {
    if (!dialog && restoreSearch.current) {
      restoreSearch.current = false;
      searchInput.current?.focus();
    }
  }, [dialog]);

  async function reveal(id: string) {
    hidePassword();
    if (revealed?.id === id || document.hidden) return;
    const version = revealVersion.current;
    setNotice(undefined);
    setRevealed({ id, ready: false });
    try {
      const password = await revealSitePassword(id);
      if (version !== revealVersion.current || document.hidden) return;
      // Keep plaintext out of React state and clear the display node on conceal or detach.
      flushSync(() => setRevealed({ id, ready: true }));
      if (passwordOutput.current) passwordOutput.current.textContent = password;
    } catch (error) {
      if (version === revealVersion.current) {
        setRevealed(undefined);
        setNotice({ text: errorText(error), error: true });
      }
    }
  }

  function openDialog(next: SiteDialog) {
    hidePassword();
    setDialogError("");
    setDialog(next);
  }

  async function change(action: () => Promise<{ cleanup_pending: boolean }>, success: string) {
    setBusy(true);
    setDialogError("");
    try {
      const result = await action();
      setData((current) => current && { ...current, cleanup_pending: result.cleanup_pending });
      restoreSearch.current = dialog?.type === "delete";
      setDialog(undefined);
      setNotice({ text: success });
    } catch (error) {
      setDialogError(errorText(error));
    } finally {
      setBusy(false);
      // A failed vault write might have left a cleanup reservation. This reads metadata only.
      void load();
    }
  }

  async function retryCleanup() {
    hidePassword();
    setBusy(true);
    try {
      const { cleanup_pending } = await retrySiteCredentialCleanup();
      setData((current) => current && { ...current, cleanup_pending });
      setNotice(cleanup_pending ? undefined : { text: "待处理的系统凭据已清理。" });
    } catch (error) {
      setNotice({ text: errorText(error), error: true });
    } finally {
      setBusy(false);
      void load();
    }
  }

  async function open(id: string) {
    hidePassword();
    setNotice(undefined);
    try {
      await openSite(id);
    } catch (error) {
      setNotice({ text: errorText(error), error: true });
    }
  }

  const sites = data?.sites ?? [];
  const q = query.trim().toLowerCase();
  const visible = sites.filter((site) => (!category || site.category === category)
    && [site.name, site.url, site.account].some((value) => value.toLowerCase().includes(q)));
  const close = () => { if (!busy) setDialog(undefined); };

  return (
    <main className="sites-page">
      <div className="summary-band">
        <div><h1>网站与账号</h1>{data && <p>{sites.length} 条网站记录</p>}</div>
        <button className="primary-action" disabled={!data || busy} onClick={() => openDialog({ type: "edit" })}><Plus size={17} />添加网站</button>
      </div>
      <div className="workspace">
        <aside className="sidebar" aria-label="网站分类">
          <div className="sidebar-section">
            <h2 className="section-heading">分类</h2>
            {[null, ...(data?.categories ?? [])].map((name) => (
              <button className="nav-item" key={name ?? "all"} aria-pressed={category === name}
                onClick={() => { hidePassword(); setCategory(name); }}>
                {name ? <Folder size={16} /> : <Globe size={16} />}
                <strong>{name ?? "全部网站"}</strong><small>{name ? sites.filter((site) => site.category === name).length : sites.length}</small>
              </button>
            ))}
          </div>
        </aside>
        <section className="workbench" aria-label="网站列表">
          <header className="workbench-header">
            <h2>{category ?? "全部网站"}</h2>
            <label className="search"><Search size={16} /><input ref={searchInput} type="search" aria-label="搜索网站或账号"
              placeholder="搜索网站或账号" value={query} onChange={(event) => { hidePassword(); setQuery(event.target.value); }} /></label>
          </header>
          {loadError && <div className="inline-alert site-alert"><span role="alert">{loadError}</span><button disabled={loading}
            onClick={() => { hidePassword(); void load(true); }}>重试读取网站</button></div>}
          {data?.cleanup_pending && <div className="inline-alert site-alert"><span role="status">系统凭据待清理。解锁或允许访问后可重试。</span>
            <button disabled={busy} onClick={retryCleanup}>重试清理</button></div>}
          {notice && <p role={notice.error ? "alert" : "status"} className={`site-notice${notice.error ? " site-error" : ""}`}>{notice.text}</p>}
          <div className="table-shell">
            <table className="site-table">
              <thead><tr><th>网站</th><th>账号</th><th>密码</th><th>操作</th></tr></thead>
              <tbody>
                {visible.map((site) => {
                  const active = !settingsOpen && revealed?.id === site.id ? revealed : undefined;
                  const revealLabel = `${active ? "隐藏" : "显示"}密码：${site.name}`;
                  return (
                    <tr key={site.id}>
                      <td><strong>{site.name}</strong><small className="site-url">{site.url}</small></td>
                      <td className="site-account">{site.account || "—"}</td>
                      <td>
                        {site.has_password ? (
                          <div className="site-password-cell">
                            {active?.ready ? <span key="revealed" className="site-password-text" ref={bindPasswordOutput} /> : (
                              <span key="masked" className="site-password-text">{active ? "正在读取…" : "••••••"}</span>
                            )}
                            <button className="icon-button" aria-label={revealLabel} title={revealLabel} onClick={() => void reveal(site.id)}>
                              {active ? <EyeOff size={17} /> : <Eye size={17} />}
                            </button>
                          </div>
                        ) : "—"}
                      </td>
                      <td>
                        <div className="site-row-actions">
                          <button className="icon-button" disabled={busy} aria-label={`编辑网站：${site.name}`} title="编辑网站" onClick={() => openDialog({ type: "edit", site })}><Pencil size={16} /></button>
                          <button className="icon-button" aria-label={`打开网站：${site.name}`} title="打开网站" onClick={() => void open(site.id)}><ExternalLink size={16} /></button>
                          <button className="icon-button danger" disabled={busy} aria-label={`删除网站：${site.name}`} title="删除网站" onClick={() => openDialog({ type: "delete", site })}><Trash2 size={16} /></button>
                        </div>
                      </td>
                    </tr>
                  );
                })}
                {!visible.length && <tr><td className="empty-table" colSpan={4}>
                  {loading ? "正在读取网站…" : loadError && !data ? "无法读取网站记录" : sites.length ? "暂无匹配项" : "还没有网站记录"}
                </td></tr>}
              </tbody>
            </table>
          </div>
          <p className="scope-note"><LockKeyhole size={16} />密码默认隐藏，由系统凭据库保管。</p>
        </section>
      </div>
      {dialog?.type === "edit" && data && (
        <SiteForm site={dialog.site} categories={data.categories} category={category} busy={busy} error={dialogError}
          passwordInput={draftPassword} onClose={close} onSave={(site) => void change(() => saveSite(site), "网站记录已保存。")} />
      )}
      {dialog?.type === "delete" && (
        <Modal title="删除网站" onClose={close}>
          <header className="io-modal-header">
            <h2>删除网站</h2>
            <button className="icon-button" aria-label="关闭" disabled={busy} onClick={close}><X size={17} /></button>
          </header>
          <div className="action-modal-body">
            <p>确认删除「{dialog.site.name}」{dialog.site.account ? `（账号 ${dialog.site.account}）` : ""}？</p>
            {dialogError && <p className="site-error" role="alert">{dialogError}</p>}
          </div>
          <footer className="action-modal-actions">
            <button className="ghost-action" disabled={busy} onClick={close}>取消</button>
            <button className="danger-action" disabled={busy} onClick={() => void change(() => deleteSite(dialog.site.id), "网站记录已删除。")}>确认删除</button>
          </footer>
        </Modal>
      )}
    </main>
  );
}
