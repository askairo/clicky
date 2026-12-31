use crate::domain::*;
use crate::service::{storage_service, system_service};
use log::info;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

/// Business orchestration for groups, environments, import/export, and apply flows.
pub fn list_groups() -> Result<Vec<GroupSummary>, String> {
    let cfg = storage_service::load_config()?;
    let mut list = cfg
        .groups
        .into_iter()
        .map(|(name, group)| GroupSummary {
            env_count: group.environments.len(),
            name,
            description: group.description,
        })
        .collect::<Vec<_>>();
    list.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(list)
}

pub fn create_group(group_name: String) -> Result<(), String> {
    let mut cfg = storage_service::load_config()?;
    let name = group_name.trim();
    if name.is_empty() {
        return Err("group name is required".to_string());
    }
    if cfg.groups.contains_key(name) {
        return Err(format!("group '{}' already exists", name));
    }
    cfg.groups.insert(
        name.to_string(),
        GroupDef {
            description: Some(format!("{} group", name)),
            environments: HashMap::new(),
        },
    );
    storage_service::save_config(&cfg)
}

pub fn rename_group(old_name: String, new_name: String) -> Result<(), String> {
    let mut cfg = storage_service::load_config()?;
    let old_name = old_name.trim();
    let new_name = new_name.trim();
    if old_name.is_empty() || new_name.is_empty() {
        return Err("group name is required".to_string());
    }
    if old_name == new_name {
        return Ok(());
    }
    if !cfg.groups.contains_key(old_name) {
        return Err(format!("group '{}' not found", old_name));
    }
    if cfg.groups.contains_key(new_name) {
        return Err(format!("group '{}' already exists", new_name));
    }
    let Some(group) = cfg.groups.remove(old_name) else {
        return Err(format!("group '{}' not found", old_name));
    };
    cfg.groups.insert(new_name.to_string(), group);
    storage_service::save_config(&cfg)
}

pub fn delete_group(group_name: String) -> Result<(), String> {
    let mut cfg = storage_service::load_config()?;
    let name = group_name.trim();
    if name.is_empty() {
        return Err("group name is required".to_string());
    }
    if cfg.groups.remove(name).is_none() {
        return Err(format!("group '{}' not found", name));
    }
    storage_service::save_config(&cfg)
}

pub fn rename_environment(
    group_name: String,
    old_name: String,
    new_name: String,
) -> Result<(), String> {
    let mut cfg = storage_service::load_config()?;
    let group = cfg
        .groups
        .get_mut(group_name.trim())
        .ok_or_else(|| format!("group '{}' not found", group_name))?;
    let old_name = old_name.trim();
    let new_name = new_name.trim();
    if old_name.is_empty() || new_name.is_empty() {
        return Err("environment name is required".to_string());
    }
    if old_name == new_name {
        return Ok(());
    }
    if !group.environments.contains_key(old_name) {
        return Err(format!(
            "environment '{}' not found in group '{}'",
            old_name, group_name
        ));
    }
    if group.environments.contains_key(new_name) {
        return Err(format!(
            "environment '{}' already exists in group '{}'",
            new_name, group_name
        ));
    }
    let Some(env) = group.environments.remove(old_name) else {
        return Err(format!(
            "environment '{}' not found in group '{}'",
            old_name, group_name
        ));
    };
    group.environments.insert(new_name.to_string(), env);
    storage_service::save_config(&cfg)
}

pub fn delete_environment(group_name: String, env_name: String) -> Result<(), String> {
    let mut cfg = storage_service::load_config()?;
    let group = cfg
        .groups
        .get_mut(group_name.trim())
        .ok_or_else(|| format!("group '{}' not found", group_name))?;
    let name = env_name.trim();
    if name.is_empty() {
        return Err("environment name is required".to_string());
    }
    if group.environments.remove(name).is_none() {
        return Err(format!(
            "environment '{}' not found in group '{}'",
            name, group_name
        ));
    }
    storage_service::save_config(&cfg)
}

pub fn list_environments(group_name: String) -> Result<Vec<EnvSummary>, String> {
    let cfg = storage_service::load_config()?;
    let group = cfg
        .groups
        .get(&group_name)
        .ok_or_else(|| format!("group '{}' not found", group_name))?;

    let mut list = group
        .environments
        .iter()
        .map(|(name, env)| EnvSummary {
            group: group_name.clone(),
            name: name.clone(),
            description: env.description.clone(),
            var_count: env.variables.len(),
        })
        .collect::<Vec<_>>();
    list.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(list)
}

pub fn get_environment_variables(
    group_name: String,
    env_name: String,
) -> Result<HashMap<String, String>, String> {
    let cfg = storage_service::load_config()?;
    let group = cfg
        .groups
        .get(&group_name)
        .ok_or_else(|| format!("group '{}' not found", group_name))?;
    group
        .environments
        .get(&env_name)
        .map(|e| e.variables.clone())
        .ok_or_else(|| {
            format!(
                "environment '{}' not found in group '{}'",
                env_name, group_name
            )
        })
}

pub fn detect_active_environments(group_name: String) -> Result<Vec<String>, String> {
    let cfg = storage_service::load_config()?;
    let group = cfg
        .groups
        .get(&group_name)
        .ok_or_else(|| format!("group '{}' not found", group_name))?;

    Ok(matching_environments(group, |key| {
        system_service::read_persistent_var(key).ok().flatten()
    }))
}

fn matching_environments(
    group: &GroupDef,
    mut read_var: impl FnMut(&str) -> Option<String>,
) -> Vec<String> {
    let mut current_values = HashMap::new();
    let mut matches = Vec::new();
    for (env_name, env_def) in &group.environments {
        let all_match = env_def.variables.iter().all(|(key, expected)| {
            current_values
                .entry(key.as_str())
                .or_insert_with(|| read_var(key))
                .as_deref()
                == Some(expected.as_str())
        });
        if all_match {
            matches.push(env_name.clone());
        }
    }
    matches.sort();
    matches
}

pub fn save_environment_variables(
    group_name: String,
    env_name: String,
    variables: HashMap<String, String>,
) -> Result<(), String> {
    let mut cfg = storage_service::load_config()?;

    let existing_group = cfg.groups.entry(group_name.clone()).or_insert(GroupDef {
        description: Some(format!("{} group", group_name)),
        environments: HashMap::new(),
    });

    let existing_env = existing_group.environments.get(&env_name).cloned();
    let updated_env = match existing_env {
        Some(mut env) => {
            env.variables = variables;
            env
        }
        None => EnvDef {
            description: Some(format!("{} environment", env_name)),
            variables,
            hooks: Some(HooksDef { post: None }),
        },
    };

    existing_group.environments.insert(env_name, updated_env);
    normalize_group_variable_keys(existing_group);
    validate_group_variable_uniqueness(&cfg)?;
    storage_service::save_config(&cfg)
}

fn normalize_group_variable_keys(group: &mut GroupDef) {
    // Keep every environment in a group keyed by the same set of names so the editor can stay column-aligned.
    let mut key_set: HashSet<String> = HashSet::new();
    for env in group.environments.values() {
        for key in env.variables.keys() {
            key_set.insert(key.clone());
        }
    }

    if key_set.is_empty() {
        return;
    }

    for env in group.environments.values_mut() {
        for key in &key_set {
            env.variables.entry(key.clone()).or_insert_with(String::new);
        }
    }
}

pub fn export_config_flow(req: ExportRequest) -> Result<ExportResult, String> {
    let cfg = storage_service::load_config()?;
    let subset = export_subset(&cfg, &req.group_names)?;
    let content = serde_yaml::to_string(&subset)
        .map_err(|e| format!("failed to serialize export yaml: {}", e))?;

    let path = PathBuf::from(req.output_path.clone());
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            format!(
                "failed to create export directory {}: {}",
                parent.display(),
                e
            )
        })?;
    }
    fs::write(&path, content)
        .map_err(|e| format!("failed to write export file {}: {}", path.display(), e))?;

    let (groups, environments, variables) = config_counts(&subset);
    Ok(ExportResult {
        output_path: path.display().to_string(),
        groups,
        environments,
        variables,
    })
}

pub fn preview_import_config_flow(req: ImportRequest) -> Result<ImportSummary, String> {
    let content = fs::read_to_string(&req.input_path)
        .map_err(|e| format!("failed to read import file {}: {}", req.input_path, e))?;
    let imported = storage_service::normalize_config(
        serde_yaml::from_str::<ConfigFile>(&content)
            .map_err(|e| format!("failed to parse import yaml {}: {}", req.input_path, e))?,
    );

    let mut base = storage_service::load_config()?;
    let summary = merge_import(
        &mut base,
        &imported,
        req.target_mode,
        req.target_group.as_deref(),
        req.conflict_strategy,
    )?;
    validate_group_variable_uniqueness(&base)?;
    Ok(summary)
}

pub fn import_config_flow(req: ImportRequest) -> Result<ImportSummary, String> {
    let content = fs::read_to_string(&req.input_path)
        .map_err(|e| format!("failed to read import file {}: {}", req.input_path, e))?;
    let imported = storage_service::normalize_config(
        serde_yaml::from_str::<ConfigFile>(&content)
            .map_err(|e| format!("failed to parse import yaml {}: {}", req.input_path, e))?,
    );

    let mut base = storage_service::load_config()?;
    let summary = merge_import(
        &mut base,
        &imported,
        req.target_mode,
        req.target_group.as_deref(),
        req.conflict_strategy,
    )?;
    validate_group_variable_uniqueness(&base)?;
    if !req.dry_run {
        storage_service::save_config(&base)?;
    }
    Ok(summary)
}

pub fn apply_environment_flow(
    group_name: String,
    env_name: String,
    mode: String,
) -> Result<ApplyResult, String> {
    let flow_started = Instant::now();
    info!(
        "[clicky][apply] start {}/{} mode={}",
        group_name, env_name, mode
    );

    let load_started = Instant::now();
    let cfg = storage_service::load_config()?;
    info!(
        "[clicky][apply] load_config={}ms",
        load_started.elapsed().as_millis()
    );

    let lookup_started = Instant::now();
    let group = cfg
        .groups
        .get(&group_name)
        .ok_or_else(|| format!("group '{}' not found", group_name))?;
    let env = group.environments.get(&env_name).ok_or_else(|| {
        format!(
            "environment '{}' not found in group '{}'",
            env_name, group_name
        )
    })?;
    info!(
        "[clicky][apply] resolve_group_env={}ms",
        lookup_started.elapsed().as_millis()
    );

    if mode != "persistent" {
        return Err(
            "clicky only supports persistent mode; reopen target processes after applying"
                .to_string(),
        );
    }

    let mut variable_results = Vec::new();
    let mut read_cost = 0u128;
    let mut write_cost = 0u128;
    let mut entries = env.variables.iter().collect::<Vec<_>>();
    let sort_started = Instant::now();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    info!(
        "[clicky][apply] sort_vars={}ms count={}",
        sort_started.elapsed().as_millis(),
        entries.len()
    );
    // Snapshot the variables once so shell integration can use the exact same sorted payload.
    let shell_items = entries
        .iter()
        .map(|(k, v)| ((*k).clone(), (*v).clone()))
        .collect::<Vec<_>>();

    let apply_started = Instant::now();
    for (k, v) in entries {
        let read_started = Instant::now();
        let before = system_service::read_persistent_var(k).ok().flatten();
        read_cost += read_started.elapsed().as_micros();

        let write_started = Instant::now();
        let result = match system_service::apply_var_persistent(k, v) {
            Ok(_) => VariableApplyResult {
                key: k.clone(),
                before,
                after: v.clone(),
                applied: true,
                message: "persisted for new processes".to_string(),
            },
            Err(e) => VariableApplyResult {
                key: k.clone(),
                before,
                after: v.clone(),
                applied: false,
                message: e,
            },
        };
        write_cost += write_started.elapsed().as_micros();
        variable_results.push(result);
    }
    info!(
        "[clicky][apply] vars_apply_total={}ms read={}ms write={}ms count={}",
        apply_started.elapsed().as_millis(),
        read_cost / 1000,
        write_cost / 1000,
        variable_results.len()
    );

    let notify_started = Instant::now();
    // Notify once after the full batch so Windows doesn't pay the broadcast cost for every variable.
    let _ = system_service::notify_environment_change();
    info!(
        "[clicky][apply] notify_environment_change={}ms",
        notify_started.elapsed().as_millis()
    );

    let shell_started = Instant::now();
    if let Ok(Some(path)) = system_service::persist_shell_env_snapshot(&shell_items) {
        info!("shell integration file updated: {}", path);
    }
    info!(
        "[clicky][apply] persist_shell_env_snapshot={}ms",
        shell_started.elapsed().as_millis()
    );

    let idea_started = Instant::now();
    if let Ok(Some(path)) = system_service::persist_idea_env_snapshot(&shell_items) {
        info!("IDEA env file updated: {}", path);
    }
    info!(
        "[clicky][apply] persist_idea_env_snapshot={}ms",
        idea_started.elapsed().as_millis()
    );

    let summary_started = Instant::now();
    let summary = build_apply_summary(&variable_results);
    info!(
        "[clicky][apply] build_summary={}ms",
        summary_started.elapsed().as_millis()
    );

    let hook_results = if summary.changed > 0 {
        let hooks_to_queue = env.hooks.clone();
        let hooks_started = Instant::now();
        match system_service::queue_post_hooks(hooks_to_queue) {
            Ok(()) => info!(
                "[clicky][apply] queue_post_hooks={}ms count={}",
                hooks_started.elapsed().as_millis(),
                env.hooks
                    .as_ref()
                    .and_then(|h| h.post.as_ref())
                    .map_or(0, |items| items.len())
            ),
            Err(err) => info!("[clicky][apply] queue_post_hooks_failed error={}", err),
        }
        Vec::new()
    } else {
        info!("[clicky][apply] skip_post_hooks reason=unchanged");
        Vec::new()
    };

    info!(
        "[clicky][apply] finish total={}ms success={}/{} changed={}",
        flow_started.elapsed().as_millis(),
        summary.success,
        summary.total,
        summary.changed
    );

    Ok(ApplyResult {
        group: group_name,
        environment: env_name,
        mode,
        summary,
        variable_results,
        hook_results,
    })
}

pub fn get_runtime_capabilities() -> RuntimeCapabilities {
    system_service::runtime_capabilities()
}

fn build_apply_summary(results: &[VariableApplyResult]) -> ApplySummary {
    // Keep the summary derived from the detailed per-variable results.
    let total = results.len();
    let success = results.iter().filter(|item| item.applied).count();
    let changed = results
        .iter()
        .filter(|item| item.before.as_deref().unwrap_or("") != item.after.as_str())
        .count();
    ApplySummary {
        total,
        success,
        failed: total.saturating_sub(success),
        changed,
    }
}

fn validate_group_variable_uniqueness(cfg: &ConfigFile) -> Result<(), String> {
    // A variable name may exist in multiple environments of the same group, but not across groups.
    let mut key_to_group: HashMap<String, String> = HashMap::new();

    for (group_name, group) in &cfg.groups {
        let mut group_keys: HashSet<String> = HashSet::new();
        for env in group.environments.values() {
            for key in env.variables.keys() {
                group_keys.insert(key.clone());
            }
        }

        for key in group_keys {
            if let Some(existing_group) = key_to_group.get(&key) {
                if existing_group != group_name {
                    return Err(format!(
                        "variable '{}' is already used in group '{}', cannot reuse in group '{}'",
                        key, existing_group, group_name
                    ));
                }
            } else {
                key_to_group.insert(key, group_name.clone());
            }
        }
    }

    Ok(())
}

fn config_counts(cfg: &ConfigFile) -> (usize, usize, usize) {
    let groups = cfg.groups.len();
    let mut envs = 0usize;
    let mut vars = 0usize;
    for group in cfg.groups.values() {
        envs += group.environments.len();
        for env in group.environments.values() {
            vars += env.variables.len();
        }
    }
    (groups, envs, vars)
}

fn export_subset(cfg: &ConfigFile, group_names: &[String]) -> Result<ConfigFile, String> {
    if group_names.is_empty() {
        return Ok(cfg.clone());
    }

    let mut subset = ConfigFile {
        groups: HashMap::new(),
        environments: HashMap::new(),
    };
    for name in group_names {
        let group = cfg
            .groups
            .get(name)
            .ok_or_else(|| format!("group '{}' not found", name))?;
        subset.groups.insert(name.clone(), group.clone());
    }
    Ok(subset)
}

fn merge_import(
    base: &mut ConfigFile,
    imported: &ConfigFile,
    target_mode: ImportTargetMode,
    target_group: Option<&str>,
    strategy: ImportConflictStrategy,
) -> Result<ImportSummary, String> {
    let mut summary = ImportSummary::default();
    let mut key_owner: HashMap<String, String> = HashMap::new();
    // Track which group currently owns each variable name so imports can respect the cross-group uniqueness rule.
    for (group_name, group) in &base.groups {
        for env in group.environments.values() {
            for key in env.variables.keys() {
                key_owner
                    .entry(key.clone())
                    .or_insert_with(|| group_name.clone());
            }
        }
    }

    match target_mode {
        ImportTargetMode::KeepGroups => {
            for (src_group_name, src_group) in &imported.groups {
                let dst_group_name = src_group_name.clone();
                let group_exists = base.groups.contains_key(&dst_group_name);

                if !group_exists {
                    base.groups.insert(
                        dst_group_name.clone(),
                        GroupDef {
                            description: src_group.description.clone(),
                            environments: HashMap::new(),
                        },
                    );
                    summary.groups_added += 1;
                } else {
                    summary.groups_skipped += 1;
                }

                if let Some(dst_group) = base.groups.get_mut(&dst_group_name) {
                    for (src_env_name, src_env) in &src_group.environments {
                        let env_exists = dst_group.environments.contains_key(src_env_name);
                        if !env_exists {
                            dst_group
                                .environments
                                .insert(src_env_name.clone(), src_env.clone());
                            summary.envs_added += 1;
                            summary.vars_added += src_env.variables.len();
                            for key in src_env.variables.keys() {
                                key_owner.insert(key.clone(), dst_group_name.clone());
                            }
                            continue;
                        }

                        summary.envs_skipped += 1;
                        let Some(dst_env) = dst_group.environments.get_mut(src_env_name) else {
                            continue;
                        };

                        for (key, value) in &src_env.variables {
                            if let Some(owner) = key_owner.get(key) {
                                if owner != &dst_group_name {
                                    summary.vars_skipped += 1;
                                    continue;
                                }
                            }
                            match dst_env.variables.get(key) {
                                None => {
                                    dst_env.variables.insert(key.clone(), value.clone());
                                    key_owner.insert(key.clone(), dst_group_name.clone());
                                    summary.vars_added += 1;
                                }
                                Some(_) => match strategy {
                                    ImportConflictStrategy::SkipExisting
                                    | ImportConflictStrategy::OnlyAddNew => {
                                        summary.vars_skipped += 1;
                                    }
                                    ImportConflictStrategy::OverwriteExisting => {
                                        dst_env.variables.insert(key.clone(), value.clone());
                                        summary.vars_overwritten += 1;
                                    }
                                },
                            }
                        }
                    }
                }
            }
        }
        ImportTargetMode::IntoGroup => {
            let target = target_group
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .ok_or_else(|| "target_group is required for into_group mode".to_string())?;

            if !base.groups.contains_key(&target) {
                base.groups.insert(
                    target.clone(),
                    GroupDef {
                        description: Some(format!("{} group", target)),
                        environments: HashMap::new(),
                    },
                );
                summary.groups_added += 1;
            } else {
                summary.groups_skipped += 1;
            }

            let dst_group = base
                .groups
                .get_mut(&target)
                .ok_or_else(|| format!("target group '{}' not found", target))?;

            for src_group in imported.groups.values() {
                for (src_env_name, src_env) in &src_group.environments {
                    let env_exists = dst_group.environments.contains_key(src_env_name);
                    if !env_exists {
                        dst_group
                            .environments
                            .insert(src_env_name.clone(), src_env.clone());
                        summary.envs_added += 1;
                        summary.vars_added += src_env.variables.len();
                        for key in src_env.variables.keys() {
                            key_owner.insert(key.clone(), target.clone());
                        }
                        continue;
                    }

                    summary.envs_skipped += 1;
                    let Some(dst_env) = dst_group.environments.get_mut(src_env_name) else {
                        continue;
                    };

                    for (key, value) in &src_env.variables {
                        if let Some(owner) = key_owner.get(key) {
                            if owner != &target {
                                summary.vars_skipped += 1;
                                continue;
                            }
                        }
                        match dst_env.variables.get(key) {
                            None => {
                                dst_env.variables.insert(key.clone(), value.clone());
                                key_owner.insert(key.clone(), target.clone());
                                summary.vars_added += 1;
                            }
                            Some(_) => match strategy {
                                ImportConflictStrategy::SkipExisting
                                | ImportConflictStrategy::OnlyAddNew => {
                                    summary.vars_skipped += 1;
                                }
                                ImportConflictStrategy::OverwriteExisting => {
                                    dst_env.variables.insert(key.clone(), value.clone());
                                    summary.vars_overwritten += 1;
                                }
                            },
                        }
                    }
                }
            }
        }
    }

    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::test_support::{recorded_hooks, DataDirGuard, SYSTEM};

    fn p26_config() -> ConfigFile {
        serde_json::from_str(include_str!("../../../tests/fixtures/p26.json")).unwrap()
    }

    fn sample_config() -> ConfigFile {
        let mut variables = HashMap::new();
        variables.insert(
            "CLICKY_TEST_API_URL".to_string(),
            "https://dev.example".to_string(),
        );
        variables.insert("CLICKY_TEST_TOKEN".to_string(), "token-123".to_string());

        let mut environments = HashMap::new();
        environments.insert(
            "dev".to_string(),
            EnvDef {
                description: Some("development".to_string()),
                variables,
                hooks: Some(HooksDef {
                    post: Some(vec!["echo clicky hook".to_string()]),
                }),
            },
        );

        let mut groups = HashMap::new();
        groups.insert(
            "default".to_string(),
            GroupDef {
                description: Some("default group".to_string()),
                environments,
            },
        );

        ConfigFile {
            groups,
            environments: HashMap::new(),
        }
    }

    #[test]
    fn acceptance_detection_reads_each_key_once_per_scan() {
        let mut group = GroupDef {
            description: None,
            environments: HashMap::new(),
        };
        for (name, key, expected) in [
            ("z-match", "shared", "current"),
            ("mismatch", "shared", "different"),
            ("b-match", "shared", "current"),
            ("missing-one", "missing", ""),
            ("missing-two", "missing", ""),
        ] {
            group.environments.insert(
                name.to_string(),
                EnvDef {
                    description: None,
                    variables: HashMap::from([(key.to_string(), expected.to_string())]),
                    hooks: None,
                },
            );
        }
        group.environments.insert(
            "a-empty".to_string(),
            EnvDef {
                description: None,
                variables: HashMap::new(),
                hooks: None,
            },
        );

        let mut reads = HashMap::new();
        let first = matching_environments(&group, |key| {
            *reads.entry(key.to_string()).or_insert(0) += 1;
            (key == "shared").then(|| "current".to_string())
        });
        assert_eq!(first, ["a-empty", "b-match", "z-match"]);
        assert_eq!(
            reads,
            HashMap::from([("shared".into(), 1), ("missing".into(), 1)])
        );

        let second = matching_environments(&group, |key| {
            (key == "shared").then(|| "different".to_string())
        });
        assert_eq!(second, ["a-empty", "mismatch"]);
    }

    #[test]
    fn acceptance_export_import_roundtrip() {
        let guard = DataDirGuard::new("export-import");

        let config = sample_config();
        storage_service::save_config(&config).expect("save initial config");

        let export_path = guard.root.path().join("export.yaml");
        let export_result = export_config_flow(ExportRequest {
            output_path: export_path.display().to_string(),
            group_names: vec!["default".to_string()],
        })
        .expect("export config");
        assert_eq!(export_result.groups, 1);
        assert_eq!(export_result.environments, 1);
        assert_eq!(export_result.variables, 2);

        let exported = fs::read_to_string(&export_path).expect("read exported yaml");
        assert!(exported.contains("default"));
        assert!(exported.contains("CLICKY_TEST_API_URL"));

        storage_service::save_config(&ConfigFile {
            groups: HashMap::new(),
            environments: HashMap::new(),
        })
        .expect("reset db");

        let preview = preview_import_config_flow(ImportRequest {
            input_path: export_path.display().to_string(),
            target_mode: ImportTargetMode::KeepGroups,
            target_group: None,
            conflict_strategy: ImportConflictStrategy::SkipExisting,
            dry_run: true,
        })
        .expect("preview import");
        assert_eq!(preview.groups_added, 1);
        assert_eq!(preview.envs_added, 1);
        assert_eq!(preview.vars_added, 2);

        let imported = import_config_flow(ImportRequest {
            input_path: export_path.display().to_string(),
            target_mode: ImportTargetMode::KeepGroups,
            target_group: None,
            conflict_strategy: ImportConflictStrategy::SkipExisting,
            dry_run: false,
        })
        .expect("import config");
        assert_eq!(imported.groups_added, 1);
        assert_eq!(imported.envs_added, 1);
        assert_eq!(imported.vars_added, 2);

        let groups = list_groups().expect("list groups");
        assert_eq!(groups.len(), 1);
        let envs = list_environments("default".to_string()).expect("list envs");
        assert_eq!(envs.len(), 1);
        let vars =
            get_environment_variables("default".to_string(), "dev".to_string()).expect("get vars");
        assert_eq!(
            vars.get("CLICKY_TEST_API_URL"),
            Some(&"https://dev.example".to_string())
        );
        assert_eq!(
            vars.get("CLICKY_TEST_TOKEN"),
            Some(&"token-123".to_string())
        );
    }

    #[test]
    fn acceptance_hooks_dispatched_with_empty_receipt() {
        let _guard = DataDirGuard::new("hooks");

        let config = sample_config();
        storage_service::save_config(&config).expect("save config");

        let result = apply_environment_flow(
            "default".to_string(),
            "dev".to_string(),
            "persistent".to_string(),
        )
        .expect("apply config");

        assert_eq!(result.summary.total, 2);
        assert_eq!(result.summary.success, 2);
        assert_eq!(result.summary.failed, 0);
        assert!(result.hook_results.is_empty());
        assert_eq!(recorded_hooks(), ["echo clicky hook"]);
    }

    #[test]
    fn acceptance_hooks_are_queued_without_blocking() {
        let _guard = DataDirGuard::new("hooks-queue");
        storage_service::save_config(&sample_config()).unwrap();
        let (release, wait) = std::sync::mpsc::sync_channel(0);
        SYSTEM.with_borrow_mut(|system| system.hook_release = Some(wait));

        let result =
            apply_environment_flow("default".into(), "dev".into(), "persistent".into()).unwrap();
        assert!(result.hook_results.is_empty());
        SYSTEM.with_borrow(|system| assert_eq!(system.hook_workers.len(), 1));
        // Only a background dispatcher can receive this signal after apply has returned.
        release.send(()).expect("hook did not wait for release");
        assert_eq!(recorded_hooks(), ["echo clicky hook"]);
    }

    #[test]
    fn acceptance_hooks_dispatched_in_order() {
        let _guard = DataDirGuard::new("hooks-order");
        let mut config = sample_config();
        let group = config.groups.get_mut("default").unwrap();
        group.environments.get_mut("dev").unwrap().hooks = Some(HooksDef {
            post: Some(vec!["echo first".into(), "echo second".into()]),
        });
        storage_service::save_config(&config).unwrap();

        let result =
            apply_environment_flow("default".into(), "dev".into(), "persistent".into()).unwrap();
        assert!(result.hook_results.is_empty());
        assert_eq!(recorded_hooks(), ["echo first", "echo second"]);
    }

    #[test]
    fn acceptance_hooks_skipped_when_env_unchanged() {
        let _guard = DataDirGuard::new("hooks-unchanged");

        let config = sample_config();
        storage_service::save_config(&config).expect("save config");

        let first = apply_environment_flow(
            "default".to_string(),
            "dev".to_string(),
            "persistent".to_string(),
        )
        .expect("first apply");
        assert_eq!(first.summary.total, 2);
        assert_eq!(first.summary.success, 2);
        assert!(first.hook_results.is_empty());
        assert_eq!(recorded_hooks().len(), 1);

        let second = apply_environment_flow(
            "default".to_string(),
            "dev".to_string(),
            "persistent".to_string(),
        )
        .expect("second apply");
        assert_eq!(second.summary.changed, 0);
        assert!(second.hook_results.is_empty());
        assert_eq!(recorded_hooks().len(), 1);
    }

    #[test]
    fn acceptance_p26_preview_apply_detection_hooks_and_idea_snapshot() {
        let guard = DataDirGuard::new("clicky-p26");
        let data = guard.root.path().join(".clicky");
        let db = data.join("environments.db");
        let idea = data.join("env/idea/current.env");
        assert_eq!(storage_service::db_path().unwrap(), db);
        let config = p26_config();
        storage_service::save_config(&config).unwrap();
        assert!(db.is_file());
        let active = |group: &str| detect_active_environments(group.into()).unwrap();
        let apply = |group: &str, env: &str| {
            apply_environment_flow(group.into(), env.into(), "persistent".into()).unwrap()
        };
        let snapshot = || fs::read_to_string(&idea).unwrap();
        let check_snapshot = |env: &str| {
            let contents = snapshot();
            let mut actual = contents
                .lines()
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
                .collect::<Vec<_>>();
            let mut expected = config.groups["api"].environments[env]
                .variables
                .iter()
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>();
            // Preserve duplicate lines so an old value cannot be hidden by a later assignment.
            actual.sort_unstable();
            expected.sort_unstable();
            assert_eq!(actual, expected);
        };

        assert!(active("api").is_empty());
        assert_eq!(apply("worker", "dev").summary.success, 1);
        let dev = apply("api", "dev");
        assert_eq!((dev.summary.success, dev.summary.changed), (2, 2));
        assert_eq!(active("api"), ["dev"]);
        assert_eq!(active("worker"), ["dev"]);
        check_snapshot("dev");
        let before_preview = snapshot();
        assert_eq!(recorded_hooks(), ["echo p26-api-dev"]);

        let draft = get_environment_variables("api".into(), "sit".into()).unwrap();
        assert_eq!(draft, config.groups["api"].environments["sit"].variables);
        assert_eq!(active("api"), ["dev"]);
        assert_eq!(active("worker"), ["dev"]);
        assert_eq!(snapshot(), before_preview);
        SYSTEM.with_borrow(|system| assert_eq!(system.notifications, 2));
        assert_eq!(recorded_hooks(), ["echo p26-api-dev"]);

        let sit = apply("api", "sit");
        assert_eq!((sit.summary.success, sit.summary.changed), (2, 2));
        assert_eq!(active("api"), ["sit"]);
        assert_eq!(active("worker"), ["dev"]);
        check_snapshot("sit");
        let after_apply = snapshot();
        SYSTEM.with_borrow(|system| assert_eq!(system.notifications, 3));
        assert_eq!(recorded_hooks(), ["echo p26-api-dev", "echo p26-api-sit"]);

        let unchanged = apply("api", "sit");
        assert_eq!(
            (unchanged.summary.success, unchanged.summary.changed),
            (2, 0)
        );
        assert_eq!(active("api"), ["sit"]);
        assert_eq!(active("worker"), ["dev"]);
        assert_eq!(snapshot(), after_apply);
        SYSTEM.with_borrow(|system| assert_eq!(system.notifications, 4));
        assert_eq!(recorded_hooks(), ["echo p26-api-dev", "echo p26-api-sit"]);
    }

    #[test]
    fn acceptance_p26_yaml_roundtrip_preserves_groups_variables_and_hooks() {
        let guard = DataDirGuard::new("clicky-p26-yaml");
        let config = p26_config();
        storage_service::save_config(&config).unwrap();
        let path = guard.root.path().join("export.yaml").display().to_string();
        let export = export_config_flow(ExportRequest {
            output_path: path.clone(),
            group_names: vec![],
        })
        .unwrap();
        assert_eq!(
            (export.groups, export.environments, export.variables),
            (2, 4, 6)
        );
        for group in ["api", "worker"] {
            delete_group(group.into()).unwrap();
        }
        let request = |dry_run| ImportRequest {
            input_path: path.clone(),
            target_mode: ImportTargetMode::KeepGroups,
            target_group: None,
            conflict_strategy: ImportConflictStrategy::SkipExisting,
            dry_run,
        };
        let preview = preview_import_config_flow(request(true)).unwrap();
        assert_eq!(
            (preview.groups_added, preview.envs_added, preview.vars_added),
            (2, 4, 6)
        );
        assert!(list_groups().unwrap().is_empty());
        let imported = import_config_flow(request(false)).unwrap();
        assert_eq!(
            (
                imported.groups_added,
                imported.envs_added,
                imported.vars_added
            ),
            (2, 4, 6)
        );
        assert_eq!(
            serde_json::to_value(storage_service::load_config().unwrap()).unwrap(),
            serde_json::to_value(config).unwrap()
        );
        assert!(recorded_hooks().is_empty());
    }

    #[test]
    fn acceptance_idea_env_snapshot_skips_unchanged_write() {
        let _guard = DataDirGuard::new("idea-env-skip");

        let items = vec![
            (
                "CLICKY_TEST_API_URL".to_string(),
                "https://dev.example".to_string(),
            ),
            ("CLICKY_TEST_TOKEN".to_string(), "token-123".to_string()),
        ];

        let first =
            system_service::persist_idea_env_snapshot(&items).expect("write idea env snapshot");
        assert!(first.is_some());

        let second = system_service::persist_idea_env_snapshot(&items)
            .expect("skip unchanged idea env snapshot");
        assert!(second.is_none());
    }

    #[test]
    fn acceptance_apply_timing_probe_many_vars() {
        let _guard = DataDirGuard::new("timing-probe");

        let mut variables = HashMap::new();
        for idx in 0..40 {
            variables.insert(
                format!("CLICKY_TIMING_VAR_{idx:02}"),
                format!("value-{idx:02}"),
            );
        }

        let mut environments = HashMap::new();
        environments.insert(
            "dev".to_string(),
            EnvDef {
                description: Some("timing probe".to_string()),
                variables,
                hooks: None,
            },
        );

        let mut groups = HashMap::new();
        groups.insert(
            "default".to_string(),
            GroupDef {
                description: Some("default group".to_string()),
                environments,
            },
        );

        storage_service::save_config(&ConfigFile {
            groups,
            environments: HashMap::new(),
        })
        .expect("save timing config");

        let result = apply_environment_flow(
            "default".to_string(),
            "dev".to_string(),
            "persistent".to_string(),
        )
        .expect("apply timing config");
        assert_eq!(result.summary.success, 40);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn acceptance_windows_apply_and_detect() {
        let _guard = DataDirGuard::new("windows-apply");

        let key = format!("CLICKY_TEST_ENV_{}_A", std::process::id());
        let value = "dummy-windows".to_string();

        let mut variables = HashMap::new();
        variables.insert(key, value);

        let mut environments = HashMap::new();
        environments.insert(
            "sit".to_string(),
            EnvDef {
                description: Some("system integration test".to_string()),
                variables,
                hooks: None,
            },
        );

        let mut groups = HashMap::new();
        groups.insert(
            "default".to_string(),
            GroupDef {
                description: Some("default group".to_string()),
                environments,
            },
        );

        storage_service::save_config(&ConfigFile {
            groups,
            environments: HashMap::new(),
        })
        .expect("save config");

        let before =
            detect_active_environments("default".to_string()).expect("detect before apply");
        assert!(before.is_empty());

        let result = apply_environment_flow(
            "default".to_string(),
            "sit".to_string(),
            "persistent".to_string(),
        )
        .expect("apply config");
        assert_eq!(result.summary.total, 1);
        assert_eq!(result.summary.success, 1);

        let active = detect_active_environments("default".to_string()).expect("detect after apply");
        assert_eq!(active, vec!["sit".to_string()]);

        let capabilities = get_runtime_capabilities();
        assert_eq!(capabilities.platform, "windows");
        assert!(capabilities.apply_scope_hint.contains("新开进程"));
    }
}
