import { listen } from "@tauri-apps/api/event";
import { useEffect, useMemo, useRef, useState } from "react";
import type {
  EditableVar,
  EnvSummary,
  GroupSummary,
  ImportConflictStrategy,
  ImportSummaryDto,
  ImportTargetMode,
  ThemeMode,
} from "../../domain";
import {
  applyEnvFlow,
  appendDraftVar,
  buildImportReq,
  chooseExportPath,
  chooseImportPath,
  createEnvFlow,
  createGroupFlow,
  deleteEnvFlow,
  deleteGroupFlow,
  exportFlow,
  importFlow,
  loadRuntimeCapabilities,
  loadActiveEnvironments,
  loadWorkspace,
  loadCurrentEnvSelection,
  previewImportFlow,
  renameEnvFlow,
  renameGroupFlow,
  saveVarsFlow,
} from "../../appservice/clickyAppService";
import { isBrowserPreviewRuntimeError, isSensitiveKey } from "../../utils/clickyHelpers";

const checkingTray = "正在检测托盘切换结果…";

type DraftVar = EditableVar & { wasSensitive?: boolean };
type StatusTone = "info" | "success" | "error";
type TraySync = { id: number; selection?: { group: string; env: string } };
type CommittedWrite = { message: string; group?: string; env?: string };

function useFeedback(paused: boolean) {
  const [feedback, setFeedback] = useState<{ status: string; tone: StatusTone } | null>(null);
  const show = (status: string, tone: StatusTone = "info") => setFeedback(status ? { status, tone } : null);
  useEffect(() => {
    if (!feedback || paused) return;
    const timer = window.setTimeout(() => {
      setFeedback((current) => current === feedback ? null : current);
    }, 4000);
    return () => window.clearTimeout(timer);
  }, [feedback, paused]);
  return [feedback, show] as const;
}

export function useClickyPageModel(settingsOpen: boolean) {
  type ActionModalPayload = {
    title: string;
    description?: string;
    confirmLabel: string;
    danger?: boolean;
    primaryLabel?: string;
    primaryPlaceholder?: string;
    primaryValue: string;
    secondaryLabel?: string;
    secondaryPlaceholder?: string;
    secondaryValue: string;
    requireMatchText?: string;
    onConfirm: (args: { primary: string; secondary: string }) => Promise<void> | void;
  };

  const [theme, setTheme] = useState<ThemeMode>("system");
  const [groups, setGroups] = useState<GroupSummary[]>([]);
  const [selectedGroup, setSelectedGroup] = useState("");
  const [envs, setEnvs] = useState<EnvSummary[]>([]);
  const [selectedEnv, setSelectedEnv] = useState("");
  const [activeEnvs, setActiveEnvs] = useState<string[] | null>(null);
  const [runtimeHint, setRuntimeHint] = useState("");
  const [busy, setBusy] = useState(false);
  const [loadSource, setLoadSource] = useState<"workspace" | "tray" | null>("workspace");
  const loading = loadSource !== null;
  const [refreshFailure, setRefreshFailure] = useState<CommittedWrite | "initial" | null>(null);
  const [saving, setSaving] = useState(false);
  const selectionVersion = useRef(0);
  const trayVersion = useRef(0);
  const [actionFeedback, setActionStatus] = useFeedback(settingsOpen || busy || saving);
  const [trayFeedback, setTrayStatus] = useFeedback(settingsOpen || busy || saving);
  const [traySync, setTraySync] = useState<TraySync | null>(null);
  const [revealSensitive, setRevealSensitive] = useState(false);
  const [draftVars, setDraftVars] = useState<DraftVar[]>([]);
  const [baseVars, setBaseVars] = useState<DraftVar[]>([]);
  const [ioModalOpen, setIoModalOpen] = useState(false);
  const [ioTab, setIoTab] = useState<"export" | "import">("export");
  const [exportScope, setExportScope] = useState<"all" | "selected">("all");
  const [selectedExportGroups, setSelectedExportGroups] = useState<string[]>([]);
  const [exportPath, setExportPath] = useState("");
  const [importPath, setImportPath] = useState("");
  const [importTargetMode, setImportTargetMode] = useState<ImportTargetMode>("keep_groups");
  const [importTargetGroup, setImportTargetGroup] = useState("");
  const [importConflictStrategy, setImportConflictStrategy] =
    useState<ImportConflictStrategy>("skip_existing");
  const [importPreview, setImportPreview] = useState<ImportSummaryDto | null>(null);
  const [actionModal, setActionModal] = useState<ActionModalPayload | null>(null);

  // A failure notification also supersedes every earlier tray lookup, read and message.
  const invalidateTray = () => {
    if (trayFeedback?.status === checkingTray) setTrayStatus("");
    setTraySync(null);
    setLoadSource((source) => source === "tray" ? null : source);
    return ++trayVersion.current;
  };

  const beginUpdate = () => {
    const id = invalidateTray();
    setActionStatus("");
    // A local edit or rejected write may cancel detection without replacing the workspace.
    if (activeEnvs === null) setTraySync({ id });
    setSaving(true);
  };

  // IPC exceptions can contain file contents or variable values.
  const setUpdateError = (operation: string, target?: string) => {
    setActionStatus(`${operation}失败${target ? `：${target}` : ""}，请检查配置或文件权限。`, "error");
  };

  const refreshWorkspace = async (group?: string, env?: string, trayId?: number) => {
    // Publish related data together. A late tray or group response must not replace a newer selection.
    const version = ++selectionVersion.current;
    const eventAtStart = trayVersion.current;
    const stale = () => version !== selectionVersion.current || (trayId !== undefined && trayId !== trayVersion.current);
    setLoadSource(trayId === undefined ? "workspace" : "tray");
    setRevealSensitive(false);
    try {
      const next = await loadWorkspace(group, env);
      if (stale()) return;
      setGroups(next.groups);
      setSelectedGroup(next.group);
      setEnvs(next.envs);
      setSelectedEnv(next.env);
      setActiveEnvs(eventAtStart === trayVersion.current ? next.active : null);
      setDraftVars(next.variables);
      setBaseVars(next.variables);
      return next;
    } catch (error) {
      if (!stale()) throw error;
    } finally {
      if (version === selectionVersion.current) setLoadSource(null);
    }
  };

  // This runs only after the write receipt. Retrying must never submit the mutation again.
  const refreshAfterWrite = async (write: CommittedWrite) => {
    setBaseVars([]);
    setDraftVars([]);
    setActiveEnvs(null);
    try {
      await refreshWorkspace(write.group, write.env);
      setRefreshFailure(null);
      setActionStatus(write.message);
    } catch {
      setIoModalOpen(false);
      setImportPreview(null);
      setRefreshFailure(write);
    }
  };

  const loadInitialWorkspace = async () => {
    try {
      if (await refreshWorkspace()) setRefreshFailure(null);
    } catch {
      setRefreshFailure("initial");
    }
  };

  const retryRefresh = async () => {
    if (!refreshFailure || loading) return;
    if (refreshFailure === "initial") return loadInitialWorkspace();
    beginUpdate();
    try {
      await refreshAfterWrite(refreshFailure);
    } finally {
      setSaving(false);
    }
  };

  useEffect(() => {
    document.documentElement.setAttribute("data-theme", theme);
  }, [theme]);

  useEffect(() => {
    void loadInitialWorkspace();
    loadRuntimeCapabilities()
      .then((caps) => setRuntimeHint(caps.apply_scope_hint))
      .catch((e) => {
        if (!isBrowserPreviewRuntimeError(e)) setRuntimeHint("无法读取平台能力，请检查运行环境。");
      });
    return () => { selectionVersion.current++; };
  }, []);

  useEffect(() => {
    let disposed = false;
    const beginTrayEvent = () => {
      // Even a failure can follow a committed switch whose detection is still pending.
      setRevealSensitive(false);
      setActiveEnvs(null);
      return invalidateTray();
    };
    const subscriptions = [
      listen<string>("tray-switch-status", async ({ payload }) => {
        if (disposed) return;
        const id = beginTrayEvent();
        if (payload.startsWith("切换失败")) {
          // Native storage errors can include paths and rejected configuration contents.
          const reason = /^切换失败：[a-z]{1,16}$/.test(payload) ? payload : "托盘切换失败，请检查配置或系统权限。";
          setTrayStatus(reason, "error");
          setTraySync({ id });
          return;
        }
        // The native tray can emit a success string for a partial write. Verify before reporting it.
        setTrayStatus(checkingTray);
        const current = await loadCurrentEnvSelection().catch(() => null);
        if (disposed || id !== trayVersion.current) return;
        setTraySync({ id, selection: current ?? undefined });
        if (!current) setTrayStatus(payload.startsWith("请先") ? "请先在主界面应用至少一个环境。" : "未能确认托盘切换结果。", "error");
      }),
      listen<{ group: string; env: string }>("tray-switched-env", ({ payload }) => {
        if (disposed) return;
        const id = beginTrayEvent();
        setTrayStatus(checkingTray);
        setTraySync({ id, selection: payload });
      }),
    ];
    // Registration is asynchronous, including during StrictMode's mount/cleanup cycle.
    const listeners = subscriptions.map((subscription) => subscription.catch(() => undefined));
    return () => {
      disposed = true;
      trayVersion.current++;
      listeners.forEach(async (listener) => (await listener)?.());
    };
  }, []);

  const selectedLabel = selectedEnv ? `${selectedGroup}/${selectedEnv}` : selectedGroup || "未选择环境";
  const hasDuplicateKeys = useMemo(() => {
    const keys = draftVars.map((v) => v.key.trim()).filter(Boolean);
    return new Set(keys).size !== keys.length;
  }, [draftVars]);
  const hasUnsavedChanges = draftVars.length !== baseVars.length || draftVars.some((row, i) =>
    row.key !== baseVars[i].key || row.value !== baseVars[i].value);
  const hasBlankKeys = draftVars.some((row) => !row.key.trim());

  const recheckActivation = async (id: number) => {
    const version = selectionVersion.current;
    const active = await loadActiveEnvironments(selectedGroup).catch(() => null);
    if (id !== trayVersion.current || version !== selectionVersion.current) return;
    setActiveEnvs(active);
    return active;
  };

  useEffect(() => {
    if (!traySync || busy || saving || loading) return;
    const { selection, id } = traySync;
    if (id !== trayVersion.current) return;
    // Paired native notifications can queue the next event before this effect runs.
    setTraySync((pending) => pending?.id === id ? null : pending);
    // Reconcile the group that actually survived a pending update, without replacing its feedback.
    if (!selection) {
      if (selectedGroup && !refreshFailure && activeEnvs === null) void recheckActivation(id);
      return;
    }
    const { group, env } = selection;
    if (refreshFailure) {
      setTrayStatus("请重新加载配置，以检测激活状态。");
      return;
    }
    if (hasUnsavedChanges || actionModal) {
      recheckActivation(id).then((active) => {
        if (id !== trayVersion.current || active === undefined) return;
        if (active === null) setTrayStatus("无法检测激活状态，保留当前编辑内容。", "error");
        else setTrayStatus("已重新检测激活状态，保留当前编辑内容。");
      });
      return;
    }
    refreshWorkspace(group, env, id).then((next) => {
      if (!next || id !== trayVersion.current) return;
      if (next.group === group && next.active?.includes(env)) {
        setTrayStatus(`检测到 ${group}/${env} 已激活。`);
      } else {
        setTrayStatus(`未能确认 ${group}/${env} 已激活。`, "error");
      }
    }).catch(() => {
      if (id !== trayVersion.current) return;
      setActiveEnvs(null);
      setTrayStatus("同步托盘状态失败。", "error");
    });
  }, [traySync, busy, saving, loading]);

  const selectEnvironment = (group: string, env?: string) => {
    if (refreshFailure || (group === selectedGroup && (!env || env === selectedEnv))) return;
    const select = async () => {
      const id = invalidateTray();
      setActionStatus("");
      await refreshWorkspace(group, env).catch(() => {
        // refreshWorkspace already suppresses failures from obsolete selections.
        setActionStatus("读取环境失败，请重试。", "error");
        if (id === trayVersion.current) setTraySync({ id });
      });
    };
    if (!hasUnsavedChanges) return select();
    setActionModal({
      title: "放弃未保存的更改？",
      description: `预览其他环境会丢弃 ${selectedLabel} 的草稿。`,
      confirmLabel: "放弃并预览",
      danger: true,
      primaryValue: "",
      secondaryValue: "",
      onConfirm: select,
    });
  };

  const onCreateGroup = async (rawName?: string) => {
    try {
      const result = await createGroupFlow(rawName ?? "", groups);
      if (!result.ok) return setActionStatus(result.message);
      await refreshAfterWrite({ message: result.message, group: result.name });
    } catch {
      setUpdateError("创建分组", rawName?.trim());
    }
  };

  const onCreateEnv = async (rawName?: string) => {
    try {
      const result = await createEnvFlow(rawName ?? "", selectedGroup, envs);
      if (!result.ok) return setActionStatus(result.message);
      await refreshAfterWrite({ message: result.message, group: selectedGroup, env: result.name });
    } catch {
      setUpdateError("创建环境", `${selectedGroup}/${rawName?.trim()}`);
    }
  };

  const onAddRow = (key?: string, value?: string) => {
    setRevealSensitive(false);
    if (key === undefined && value === undefined) {
      setDraftVars((prev) => [...prev, { key: "", value: "" }]);
      return;
    }
    const result = appendDraftVar(draftVars, key, value);
    if (!result.ok || !result.next) return setActionStatus(result.message);
    setDraftVars(result.next);
  };

  const onDiscardDraft = () => setActionModal({
    title: "放弃未保存的更改？",
    description: `将恢复 ${selectedLabel} 上次保存的变量。`,
    confirmLabel: "放弃更改",
    danger: true,
    primaryValue: "",
    secondaryValue: "",
    onConfirm: () => {
      setDraftVars(baseVars);
      setRevealSensitive(false);
      setActionStatus("已放弃未保存的更改。");
      setActiveEnvs(null);
      setTraySync({ id: trayVersion.current });
    },
  });

  const onDeleteRow = (idx: number) => {
    const target = draftVars[idx];
    if (!target) return;
    // Use a confirmation modal for destructive row deletion so accidental clicks are less likely.
    setActionModal({
      title: "删除变量",
      description: `将删除变量“${target.key || "(empty)"}”，确认继续吗？`,
      confirmLabel: "删除",
      danger: true,
      primaryValue: "",
      secondaryValue: "",
      onConfirm: () => {
        setRevealSensitive(false);
        setDraftVars((prev) => prev.filter((_, i) => i !== idx));
      },
    });
  };

  const onEditRow = (idx: number, field: "key" | "value", value: string) => {
    if (field === "key") setRevealSensitive(false);
    setDraftVars((prev) => prev.map((row, i) => {
      if (i !== idx) return row;
      if (field === "value") return { ...row, value };
      // Remember sensitive keys on this draft row until discard or a fresh load.
      return { ...row, key: value, wasSensitive: row.wasSensitive || isSensitiveKey(row.key) };
    }));
  };

  const onSaveVars = async () => {
    if (saving || busy || loading || hasBlankKeys || refreshFailure) return;
    beginUpdate();
    try {
      const result = await saveVarsFlow(selectedGroup, selectedEnv, draftVars);
      if (!result.ok) return setActionStatus(result.message);
      await refreshAfterWrite({ message: result.message, group: selectedGroup, env: selectedEnv });
    } catch {
      setUpdateError("保存", selectedLabel);
    } finally {
      setSaving(false);
    }
  };

  const onApply = async () => {
    if (!selectedGroup || !selectedEnv || busy || loading || saving || hasUnsavedChanges || refreshFailure) return;
    const id = invalidateTray();
    setBusy(true);
    setActionStatus("");
    try {
      const receipt = await applyEnvFlow(selectedGroup, selectedEnv);
      if (!receipt.ok) setActionStatus(receipt.message, "error");
      // Even a partial write can invalidate every previously detected environment.
      let active: string[] | null | undefined;
      if (id === trayVersion.current) {
        setActiveEnvs(null);
        active = await recheckActivation(id);
      }
      if (!receipt.ok) return;
      if (id === trayVersion.current && active?.includes(selectedEnv)) setActionStatus(receipt.message, "success");
      else setActionStatus(`未能确认 ${selectedLabel} 已激活，请检查系统环境。`, "error");
    } finally {
      setBusy(false);
    }
  };

  const onRenameGroupModal = async () => {
    if (!selectedGroup) return;
    setActionModal({
      title: "重命名分组",
      description: "请输入新的分组名称。",
      confirmLabel: "确认",
      primaryLabel: "分组名称",
      primaryPlaceholder: "请输入分组名称",
      primaryValue: selectedGroup,
      secondaryValue: "",
      onConfirm: async ({ primary }) => {
        try {
          const result = await renameGroupFlow(selectedGroup, primary.trim(), groups);
          if (!result.ok) return setActionStatus(result.message);
          await refreshAfterWrite({ message: result.message, group: result.next, env: selectedEnv });
        } catch {
          setUpdateError("重命名分组", selectedGroup);
        }
      },
    });
  };

  const onDeleteGroupModal = async () => {
    if (!selectedGroup) return;
    setActionModal({
      title: "删除分组",
      description: `将删除分组“${selectedGroup}”及其下所有环境和变量。请输入分组名进行确认。`,
      confirmLabel: "确认删除",
      danger: true,
      primaryLabel: "分组名称确认",
      primaryPlaceholder: selectedGroup,
      primaryValue: "",
      secondaryValue: "",
      requireMatchText: selectedGroup,
      onConfirm: async () => {
        try {
          const result = await deleteGroupFlow(selectedGroup);
          if (!result.ok) return;
          await refreshAfterWrite({ message: result.message });
        } catch {
          setUpdateError("删除分组", selectedGroup);
        }
      },
    });
  };

  const onRenameEnvModal = async () => {
    if (!selectedGroup || !selectedEnv) return;
    setActionModal({
      title: "重命名环境",
      description: "请输入新的环境名称。",
      confirmLabel: "确认",
      primaryLabel: "环境名称",
      primaryPlaceholder: "请输入环境名称",
      primaryValue: selectedEnv,
      secondaryValue: "",
      onConfirm: async ({ primary }) => {
        try {
          const result = await renameEnvFlow(selectedGroup, selectedEnv, primary.trim(), envs);
          if (!result.ok) return setActionStatus(result.message);
          await refreshAfterWrite({ message: result.message, group: selectedGroup, env: result.next });
        } catch {
          setUpdateError("重命名环境", selectedLabel);
        }
      },
    });
  };

  const onDeleteEnvModal = async () => {
    if (!selectedGroup || !selectedEnv) return;
    setActionModal({
      title: "删除环境",
      description: `将删除环境“${selectedEnv}”及其下所有变量。请输入环境名进行确认。`,
      confirmLabel: "确认删除",
      danger: true,
      primaryLabel: "环境名称确认",
      primaryPlaceholder: selectedEnv,
      primaryValue: "",
      secondaryValue: "",
      requireMatchText: selectedEnv,
      onConfirm: async () => {
        try {
          const result = await deleteEnvFlow(selectedGroup, selectedEnv);
          if (!result.ok) return;
          await refreshAfterWrite({ message: result.message, group: selectedGroup });
        } catch {
          setUpdateError("删除环境", selectedLabel);
        }
      },
    });
  };

  const onCreateGroupModal = async () => {
    setActionModal({
      title: "新建分组",
      description: "请输入分组名称。",
      confirmLabel: "创建",
      primaryLabel: "分组名称",
      primaryPlaceholder: "例如 znder-erp",
      primaryValue: "",
      secondaryValue: "",
      onConfirm: async ({ primary }) => onCreateGroup(primary),
    });
  };
  const onCreateEnvModal = async () => {
    setActionModal({
      title: "新建环境",
      description: "请输入环境名称。将自动复制同分组下已有变量 Key（值留空）。",
      confirmLabel: "创建",
      primaryLabel: "环境名称",
      primaryPlaceholder: "例如 dev / sit / prod",
      primaryValue: "",
      secondaryValue: "",
      onConfirm: async ({ primary }) => onCreateEnv(primary),
    });
  };
  const onAddRowModal = () => {
    // New rows are inserted through the modal so users can enter both key and value in one pass.
    setActionModal({
      title: "新增变量",
      description: "新增后会同步到同分组其他环境（仅同步 Key，其他环境值默认为空）。",
      confirmLabel: "添加",
      primaryLabel: "变量名",
      primaryPlaceholder: "例如 MYSQL_HOST",
      primaryValue: "",
      secondaryLabel: "变量值",
      secondaryPlaceholder: "请输入变量值",
      secondaryValue: "",
      onConfirm: ({ primary, secondary }) => {
        onAddRow(primary, secondary);
      },
    });
  };

  const closeActionModal = () => setActionModal(null);
  const onActionModalPrimaryChange = (value: string) =>
    setActionModal((prev) => (prev ? { ...prev, primaryValue: value } : prev));
  const onActionModalSecondaryChange = (value: string) =>
    setActionModal((prev) => (prev ? { ...prev, secondaryValue: value } : prev));
  const onActionModalConfirm = async () => {
    if (!actionModal || saving || loading || refreshFailure) return;
    if (actionModal.requireMatchText && actionModal.primaryValue.trim() !== actionModal.requireMatchText) {
      setActionStatus("二次确认未通过，已取消操作。");
      return;
    }
    beginUpdate();
    try {
      await actionModal.onConfirm({
        primary: actionModal.primaryValue,
        secondary: actionModal.secondaryValue,
      });
      setActionModal(null);
    } finally {
      setSaving(false);
    }
  };

  const toggleExportGroup = (name: string) => {
    setSelectedExportGroups((prev) => (prev.includes(name) ? prev.filter((g) => g !== name) : [...prev, name]));
  };

  const onExportConfig = async () => {
    try {
      const path = await chooseExportPath(exportPath);
      if (!path) return;
      const result = await exportFlow(path, exportScope, selectedExportGroups);
      if (!result.ok) return setActionStatus(result.message);
      setExportPath(path);
      setActionStatus(result.message);
    } catch {
      setUpdateError("导出");
    }
  };

  const onPickImportPath = async () => {
    try {
      const path = await chooseImportPath();
      if (path) setImportPath(path);
    } catch {
      setActionStatus("选择文件失败。");
    }
  };

  useEffect(() => {
    setImportPreview(null);
  }, [importPath, importTargetMode, importTargetGroup, importConflictStrategy]);

  const onPreviewImport = async () => {
    if (!importPath.trim()) return setActionStatus("请先选择导入文件。");
    if (importTargetMode === "into_group" && !importTargetGroup.trim()) return setActionStatus("请选择或输入目标分组。");
    try {
      const req = buildImportReq(importPath, importTargetMode, importTargetGroup, importConflictStrategy);
      const result = await previewImportFlow(req);
      setImportPreview(result.summary);
      setActionStatus(result.message);
    } catch {
      setUpdateError("导入预览");
    }
  };

  const onImportConfig = async () => {
    if (saving || loading || hasUnsavedChanges || refreshFailure) return;
    if (!importPath.trim()) return setActionStatus("请先选择导入文件。");
    if (importTargetMode === "into_group" && !importTargetGroup.trim()) return setActionStatus("请选择或输入目标分组。");
    beginUpdate();
    try {
      const req = buildImportReq(importPath, importTargetMode, importTargetGroup, importConflictStrategy);
      const result = await importFlow(req);
      setImportPreview(result.summary);
      await refreshAfterWrite({
        message: result.message,
        group: importTargetMode === "into_group" ? importTargetGroup.trim() : selectedGroup,
        env: selectedEnv,
      });
    } catch {
      setUpdateError("导入");
    } finally {
      setSaving(false);
    }
  };

  return {
    theme,
    setTheme,
    groups,
    selectedGroup,
    selectEnvironment,
    envs,
    selectedEnv,
    activeEnvs,
    actionFeedback,
    trayFeedback,
    runtimeHint,
    busy,
    revealSensitive,
    setRevealSensitive,
    draftVars,
    ioModalOpen,
    setIoModalOpen,
    ioTab,
    setIoTab,
    exportScope,
    setExportScope,
    selectedExportGroups,
    exportPath,
    importPath,
    importTargetMode,
    setImportTargetMode,
    importTargetGroup,
    setImportTargetGroup,
    importConflictStrategy,
    setImportConflictStrategy,
    importPreview,
    selectedLabel,
    refreshFailure,
    retryRefresh,
    loading,
    saving,
    hasBlankKeys,
    hasDuplicateKeys,
    hasUnsavedChanges,
    onCreateGroupModal,
    onRenameGroupModal,
    onDeleteGroupModal,
    onCreateEnvModal,
    onRenameEnvModal,
    onDeleteEnvModal,
    onAddRow,
    onAddRowModal,
    onDiscardDraft,
    onDeleteRow,
    onEditRow,
    onSaveVars,
    onApply,
    toggleExportGroup,
    onExportConfig,
    onPickImportPath,
    onPreviewImport,
    onImportConfig,
    actionModal,
    closeActionModal,
    onActionModalPrimaryChange,
    onActionModalSecondaryChange,
    onActionModalConfirm,
  };
}
