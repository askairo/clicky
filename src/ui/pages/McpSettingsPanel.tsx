import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listGroups, listEnvironments } from "../../service/clickyApi";
import { listSites } from "../../service/sitesApi";

type EnvScope = { group: string; environment: string };
type McpProfile = { id: string; name: string; environments: EnvScope[]; sites: string[] };
type McpSettings = { enabled: boolean; authorization_version: number; profile: McpProfile | null };
type SiteOption = { id: string; name: string; url: string };
type LaunchConfig = { mcpServers: { clicky: { command: string; args: string[] } } };

export default function McpSettingsPanel() {
  const [settings, setSettings] = useState<McpSettings | null>(null);
  const [groups, setGroups] = useState<{ name: string }[]>([]);
  const [environments, setEnvironments] = useState<EnvScope[]>([]);
  const [sites, setSites] = useState<SiteOption[]>([]);
  const [selectedEnvs, setSelectedEnvs] = useState<EnvScope[]>([]);
  const [selectedSites, setSelectedSites] = useState<string[]>([]);
  const [name, setName] = useState("Agent");
  const [launch, setLaunch] = useState<LaunchConfig | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [profileDirty, setProfileDirty] = useState(false);

  const refresh = async () => {
    const [next, nextGroups, nextSites] = await Promise.all([
      invoke<McpSettings>("get_mcp_settings"), listGroups(), listSites(),
    ]);
    const envLists = await Promise.all(nextGroups.map(async (group) =>
      (await listEnvironments(group.name)).map((env) => ({ group: group.name, environment: env.name }))));
    setSettings(next);
    setGroups(nextGroups);
    setEnvironments(envLists.flat());
    setSites(nextSites.sites.map(({ id, name: siteName, url }) => ({ id, name: siteName, url })));
    setSelectedEnvs(next.profile?.environments ?? []);
    setSelectedSites(next.profile?.sites ?? []);
    setName(next.profile?.name ?? "Agent");
    setProfileDirty(false);
    setLaunch(next.enabled && next.profile ? await invoke<LaunchConfig>("get_mcp_launch_config") : null);
  };

  useEffect(() => { void refresh().catch(() => setError("无法读取 MCP 设置。")); }, []);

  const selectedEnvKeys = useMemo(() => new Set(selectedEnvs.map((env) => `${env.group}\0${env.environment}`)), [selectedEnvs]);
  const updateProfile = async () => {
    setBusy(true); setError("");
    try {
      const next = await invoke<McpSettings>("save_mcp_profile", { profile: {
        id: "default", name: name.trim() || "Agent", environments: selectedEnvs, sites: selectedSites,
      } });
      setSettings(next);
      setProfileDirty(false);
      setLaunch(next.enabled ? await invoke<LaunchConfig>("get_mcp_launch_config") : null);
    } catch { setError("保存授权范围失败，请重试。"); }
    finally { setBusy(false); }
  };
  const changeEnabled = async (enabled: boolean) => {
    setBusy(true); setError("");
    try {
      const next = await invoke<McpSettings>("set_mcp_enabled", { enabled });
      setSettings(next);
      setLaunch(next.enabled && next.profile ? await invoke<LaunchConfig>("get_mcp_launch_config") : null);
    } catch { setError("更新 MCP 状态失败，请重试。"); }
    finally { setBusy(false); }
  };
  const revoke = async () => {
    setBusy(true); setError("");
    try { setSettings(await invoke<McpSettings>("revoke_mcp_profile")); setLaunch(null); setSelectedEnvs([]); setSelectedSites([]); }
    catch { setError("撤销授权失败，请重试。"); }
    finally { setBusy(false); }
  };

  if (!settings) return <div className="settings-body"><h3>MCP 服务</h3><p>{error || "正在读取状态…"}</p></div>;
  return <div className="settings-body">
    <h3>MCP 服务 <small>{settings.enabled ? "已开启" : "未开启"}</small></h3>
    <p>仅本机 stdio。身份边界是当前操作系统用户账户；同一账户下的其他进程也可调用已启用的授权配置。Profile ID 只是选择标识，不是密码或强客户端认证。启动配置只绑定稳定的 profile ID；MCP 子进程启动时读取当前桌面会话代号，代号不是秘密，只用于 Clicky 重启后使旧进程失效。</p>
    <label className="action-modal-label">Agent 配置名称
      <input value={name} onChange={(event) => { setName(event.target.value); setProfileDirty(true); }} maxLength={80} />
    </label>
    <h4>授权环境</h4>
    <div className="mcp-scope-list">
      {groups.map((group) => <section key={group.name}>
        <strong>{group.name}</strong>
        {environments.filter((env) => env.group === group.name).map((env) => {
          const key = `${env.group}\0${env.environment}`;
          return <label key={key}><input type="checkbox" checked={selectedEnvKeys.has(key)} onChange={(event) => { setProfileDirty(true); setSelectedEnvs((current) => event.target.checked ? [...current, env] : current.filter((item) => `${item.group}\0${item.environment}` !== key)); }} />{env.environment}</label>;
        })}
      </section>)}
      {groups.length === 0 && <p>暂无环境分组。</p>}
    </div>
    <h4>授权网站</h4>
    <div className="mcp-scope-list">
      {sites.map((site) => <label key={site.id}><input type="checkbox" checked={selectedSites.includes(site.id)} onChange={(event) => { setProfileDirty(true); setSelectedSites((current) => event.target.checked ? [...current, site.id] : current.filter((id) => id !== site.id)); }} />{site.name} <small>{site.url}</small></label>)}
      {sites.length === 0 && <p>暂无网站记录。</p>}
    </div>
    <div className="io-actions">
      <button type="button" className="ghost-action" disabled={busy} onClick={() => void updateProfile()}>保存授权范围</button>
      {settings.enabled
        ? <button type="button" className="danger-action" disabled={busy} onClick={() => void changeEnabled(false)}>关闭 MCP</button>
        : <button type="button" className="save-action" disabled={busy || !settings.profile || profileDirty || (selectedEnvs.length === 0 && selectedSites.length === 0)} onClick={() => void changeEnabled(true)}>开启 MCP</button>}
      {settings.profile && <button type="button" className="ghost-action" disabled={busy} onClick={() => void revoke()}>撤销 Agent 授权</button>}
    </div>
    {launch && <div className="io-modal-body"><h4>Agent stdio 配置</h4><pre>{JSON.stringify(launch, null, 2)}</pre></div>}
    {error && <p role="alert">{error}</p>}
  </div>;
}
