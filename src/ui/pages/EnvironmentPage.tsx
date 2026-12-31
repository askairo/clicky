import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import {
  ArrowDownUp, ArrowRight, Edit3, Eye, EyeOff, Folder, Info, Loader2, Plus, Search, Trash2,
} from "lucide-react";
import type { useClickyPageModel } from "../hooks/useClickyPageModel";
import { isSensitiveKey } from "../../utils/clickyHelpers";

type PageModel = ReturnType<typeof useClickyPageModel>;

function IconButton({ label, onClick, disabled, danger, children }: {
  label: string;
  onClick: () => void;
  disabled?: boolean;
  danger?: boolean;
  children: ReactNode;
}) {
  return (
    <button type="button" className={danger ? "icon-button danger" : "icon-button"}
      title={label} aria-label={label} disabled={disabled} onClick={onClick}>
      {children}
    </button>
  );
}

function SidebarSection({ c, group, children }: { c: PageModel; group?: boolean; children: ReactNode }) {
  const name = group ? "分组" : "环境";
  const disabled = c.busy || c.saving || c.loading || c.hasUnsavedChanges;
  const missing = group ? !c.selectedGroup : !c.selectedEnv;
  return (
    <section className="sidebar-section" aria-label={name}>
      <div className="section-heading">
        <span>{name}</span>
        <IconButton label={`新建${name}`} disabled={disabled || (!group && !c.selectedGroup)}
          onClick={group ? c.onCreateGroupModal : c.onCreateEnvModal}><Plus size={16} /></IconButton>
        <IconButton label={`重命名${name}`} disabled={disabled || missing}
          onClick={group ? c.onRenameGroupModal : c.onRenameEnvModal}><Edit3 size={15} /></IconButton>
        <IconButton label={`删除${name}`} danger disabled={disabled || missing}
          onClick={group ? c.onDeleteGroupModal : c.onDeleteEnvModal}><Trash2 size={15} /></IconButton>
      </div>
      {children}
    </section>
  );
}

function VariableEditor({ c }: { c: PageModel }) {
  const [search, setSearch] = useState("");
  const query = search.trim().toLowerCase();
  const rows = c.draftVars.map((row, index) => ({ row, index }))
    .filter(({ row }) => row.key.toLowerCase().includes(query));
  const locked = c.busy || c.saving || c.loading;
  const disabled = locked || !c.selectedEnv;
  const focusNewRow = useRef(false);
  const body = useRef<HTMLTableSectionElement>(null);
  useLayoutEffect(() => {
    if (!focusNewRow.current) return;
    focusNewRow.current = false;
    body.current?.lastElementChild?.querySelector("input")?.focus();
  }, [c.draftVars]);

  return (
    <section className="workbench" aria-label="环境变量">
      <div className="workbench-header">
        <h2>环境变量</h2>
        <label className="search">
          <Search size={16} />
          <input type="search" aria-label="搜索变量名" placeholder="搜索变量名" value={search}
            onChange={(e) => { c.setRevealSensitive(false); setSearch(e.target.value); }} />
        </label>
        <IconButton label="导入/导出配置" disabled={locked} onClick={() => {
          c.setRevealSensitive(false);
          c.setIoTab("export");
          c.setIoModalOpen(true);
        }}><ArrowDownUp size={17} /></IconButton>
        <IconButton label={c.revealSensitive ? "隐藏敏感值" : "显示敏感值"} disabled={disabled}
          onClick={() => c.setRevealSensitive((value) => !value)}>
          {c.revealSensitive ? <EyeOff size={18} /> : <Eye size={18} />}
        </IconButton>
        <IconButton label="新增变量" disabled={disabled} onClick={() => {
          setSearch("");
          focusNewRow.current = true;
          c.onAddRow();
        }}><Plus size={18} /></IconButton>
        <button className="save-action" onClick={c.onSaveVars}
          disabled={disabled || !c.hasUnsavedChanges || c.hasDuplicateKeys || c.hasBlankKeys}>
          {c.saving ? "保存中…" : "保存更改"}
        </button>
      </div>
      {c.hasUnsavedChanges && (
        <div className="inline-alert" role="status">
          {c.hasDuplicateKeys ? "变量名重复，请修正后保存。" : c.hasBlankKeys ? "请填写变量名。" : "有未保存的更改，请先保存再应用。"}
          <button onClick={c.onDiscardDraft} disabled={locked}>放弃更改</button>
        </div>
      )}
      <div className="table-shell">
        <table>
          <thead><tr><th>变量名</th><th>变量值</th><th>操作</th></tr></thead>
          <tbody ref={body}>
            {rows.map(({ row, index }) => (
              <tr key={index}>
                <td><input className="cell-input" type="text" aria-label={`变量名 ${index + 1}`}
                  value={row.key} disabled={disabled} spellCheck={false} autoComplete="off" placeholder="VARIABLE_NAME"
                  onChange={(e) => { setSearch(""); c.onEditRow(index, "key", e.target.value); }} /></td>
                <td><input className="cell-input" aria-label={`变量值 ${index + 1}`}
                  type={!c.revealSensitive && (row.wasSensitive || isSensitiveKey(row.key)) ? "password" : "text"}
                  value={row.value} disabled={disabled} spellCheck={false} autoComplete="off" placeholder="value"
                  onChange={(e) => c.onEditRow(index, "value", e.target.value)} /></td>
                <td><IconButton label="删除变量" danger disabled={disabled}
                  onClick={() => c.onDeleteRow(index)}><Trash2 size={16} /></IconButton></td>
              </tr>
            ))}
            {!rows.length && (
              <tr><td className="empty-table" colSpan={3}>
                {c.loading ? "加载中…" : query ? "暂无匹配项" : !c.selectedGroup ? "请先新建分组或导入配置" :
                  !c.selectedEnv ? "请先新建环境" : "当前环境暂无变量"}
              </td></tr>
            )}
          </tbody>
        </table>
      </div>
      <p className="scope-note"><Info size={16} />{c.runtimeHint || "应用后，新进程读取环境变量。已运行的终端或 IDE 需重启。"}</p>
    </section>
  );
}

export default function EnvironmentPage({ c }: { c: PageModel }) {
  const locked = c.busy || c.saving || c.loading;
  if (c.refreshFailure) {
    return (
      <main>
        <section className="summary-band">
          <h1>环境配置</h1>
          <button className="primary-action" disabled><ArrowRight size={17} />立即应用</button>
        </section>
        <section className="refresh-failure" role="alert">
          {c.refreshFailure === "initial" ? (
            <>
              <h2>配置加载失败</h2>
              <p>暂时无法读取环境配置，请重新加载。</p>
            </>
          ) : (
            <>
              <h2>{c.refreshFailure.message}</h2>
              <p>配置刷新失败。重新加载后可继续编辑和应用，无需重复提交。</p>
            </>
          )}
          <button className="save-action" disabled={locked} onClick={c.retryRefresh}>
            {locked ? "正在加载…" : "重新加载"}
          </button>
        </section>
      </main>
    );
  }
  const active = c.activeEnvs?.includes(c.selectedEnv);
  const applied = c.activeEnvs === null ? "激活状态未知" :
    c.activeEnvs.length ? `当前生效：${c.activeEnvs.join("、")}` : "暂无激活环境";
  return (
    <main>
      <section className="summary-band" aria-label="环境概览">
        <div>
          <h1 title={c.selectedLabel}>
            {c.selectedEnv ? <>{c.selectedGroup} <span>/</span> {c.selectedEnv}</> : c.selectedLabel}
          </h1>
          <p title={applied}>
            {applied}{c.selectedEnv && active === false && " · 仅预览"} · {c.draftVars.length} 个变量
          </p>
        </div>
        {c.selectedEnv && <span className={active && !c.hasUnsavedChanges ? "badge" : "badge pending"}>
          {c.hasUnsavedChanges ? "草稿未保存" : active ? <><i className="state-dot" />已激活</> :
            c.activeEnvs === null ? "未确认" : "待应用"}
        </span>}
        <button className="primary-action" onClick={c.onApply} disabled={!c.selectedEnv || locked || c.hasUnsavedChanges}>
          {c.busy ? <Loader2 className="spin" size={17} /> : <ArrowRight size={17} />}
          {c.busy ? "正在应用…" : "立即应用"}
        </button>
      </section>
      <div className="workspace">
        <aside className="sidebar" aria-label="环境导航">
          <SidebarSection c={c} group>
            {c.groups.map((group) => (
              <button key={group.name} className="nav-item" title={group.name} aria-pressed={group.name === c.selectedGroup}
                disabled={locked} onClick={() => c.selectEnvironment(group.name)}>
                <Folder size={17} /><strong>{group.name}</strong><small>{group.env_count} 个环境</small>
              </button>
            ))}
            {!c.groups.length && <p className="empty-note">暂无分组</p>}
          </SidebarSection>
          <SidebarSection c={c}>
            {c.envs.map((env) => {
              const isActive = c.activeEnvs?.includes(env.name);
              return (
                <button key={env.name} className="nav-item" title={env.name} aria-pressed={env.name === c.selectedEnv}
                  disabled={locked} onClick={() => c.selectEnvironment(c.selectedGroup, env.name)}>
                  {isActive && <i className="state-dot" />}<strong>{env.name}</strong>
                  <small>{isActive ? "已激活" : `${env.var_count} 个变量`}</small>
                </button>
              );
            })}
            {!c.envs.length && <p className="empty-note">暂无环境</p>}
          </SidebarSection>
        </aside>
        <VariableEditor key={JSON.stringify([c.selectedGroup, c.selectedEnv])} c={c} />
      </div>
    </main>
  );
}
