use bytes::Bytes;

use crate::api::schema::{
    AgentPromptParams, AgentRenameParams, AgentSendKeysParams, AgentStartParams, AgentTarget,
    PaneReadResult, ResponseResult,
};
use crate::app::App;

use super::responses::{encode_error, encode_error_body, encode_success};

impl App {
    pub(super) fn handle_agent_list(&mut self, id: String) -> String {
        encode_success(
            id,
            ResponseResult::AgentList {
                agents: self.collect_agent_infos(),
            },
        )
    }

    pub(super) fn handle_agent_profile_list(&mut self, id: String) -> String {
        // Only environment variable names are reported. Profile env values can
        // hold credentials, and this list is readable by any API client.
        let profiles = self
            .state
            .agent_profiles
            .iter()
            .map(|profile| {
                let mut env_keys: Vec<String> = profile.env.keys().cloned().collect();
                env_keys.sort();
                // Report the resolved command so a caller sees what will
                // actually run, and surface why a persona is unusable instead
                // of letting it fail only at launch time.
                let (command, error) =
                    match crate::agent_profile::resolve(profile, &self.state.agent_harnesses) {
                        Ok(resolved) => (resolved.argv, None),
                        Err(err) => (Vec::new(), Some(err.to_string())),
                    };
                crate::api::schema::AgentProfileInfo {
                    name: profile.name.clone(),
                    harness: profile.harness.clone(),
                    command,
                    prompt_file: crate::agent_profile::prompt_file_path(profile)
                        .map(|path| path.to_string_lossy().into_owned()),
                    error,
                    description: profile.description.clone(),
                    cwd: profile.cwd.clone(),
                    env_keys,
                }
            })
            .collect();
        encode_success(id, ResponseResult::AgentProfileList { profiles })
    }

    /// Check a persona's name and harness before writing it to config, so
    /// problems surface at edit time instead of at launch time.
    fn validate_agent_profile(
        &self,
        name: &str,
        harness: Option<&str>,
        replacing: Option<&str>,
    ) -> Result<(), (String, String)> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err((
                "invalid_agent_profile".into(),
                "profile name must not be empty".into(),
            ));
        }
        let clashes = self.state.agent_profiles.iter().any(|existing| {
            let same_name = existing.name.trim().eq_ignore_ascii_case(trimmed);
            let is_target = replacing
                .is_some_and(|target| existing.name.trim().eq_ignore_ascii_case(target.trim()));
            same_name && !is_target
        });
        if clashes {
            return Err((
                "agent_profile_exists".into(),
                format!("a profile named {trimmed:?} already exists"),
            ));
        }
        if let Some(harness) = harness.map(str::trim).filter(|value| !value.is_empty()) {
            if crate::agent_profile::find_harness(&self.state.agent_harnesses, harness).is_none() {
                return Err((
                    "agent_harness_not_found".into(),
                    format!("no agent harness named {harness:?}"),
                ));
            }
        }
        Ok(())
    }

    fn agent_profile_response(&mut self, id: String, name: &str) -> String {
        let Some(profile) = self.state.agent_profile(name).cloned() else {
            return encode_error(
                id,
                "agent_profile_not_found",
                format!("no agent profile named {name:?}"),
            );
        };
        let mut env_keys: Vec<String> = profile.env.keys().cloned().collect();
        env_keys.sort();
        let (command, error) =
            match crate::agent_profile::resolve(&profile, &self.state.agent_harnesses) {
                Ok(resolved) => (resolved.argv, None),
                Err(err) => (Vec::new(), Some(err.to_string())),
            };
        encode_success(
            id,
            ResponseResult::AgentProfile {
                profile: crate::api::schema::AgentProfileInfo {
                    name: profile.name.clone(),
                    harness: profile.harness.clone(),
                    command,
                    prompt_file: crate::agent_profile::prompt_file_path(&profile)
                        .map(|path| path.to_string_lossy().into_owned()),
                    error,
                    description: profile.description.clone(),
                    cwd: profile.cwd.clone(),
                    env_keys,
                },
            },
        )
    }

    pub(super) fn handle_agent_profile_create(
        &mut self,
        id: String,
        params: crate::api::schema::AgentProfileCreateParams,
    ) -> String {
        if let Err((code, message)) =
            self.validate_agent_profile(&params.name, params.harness.as_deref(), None)
        {
            return encode_error(id, &code, message);
        }

        let name = params.name.trim().to_string();
        let profile = crate::config::AgentProfileConfig {
            name: name.clone(),
            harness: params.harness,
            prompt_file: Some(
                params
                    .prompt_file
                    .unwrap_or_else(|| crate::agent_profile::default_prompt_file_name(&name)),
            ),
            extra_args: params.extra_args,
            command: Vec::new(),
            description: params.description,
            env: params.env,
            cwd: params.cwd,
        };

        let mut profiles = self.state.agent_profiles.clone();
        profiles.push(profile.clone());
        if !self.save_agent_profiles(profiles) {
            return encode_error(
                id,
                "agent_profile_save_failed",
                "could not save agent profile",
            );
        }
        self.ensure_agent_prompt_file(&profile);
        self.agent_profile_response(id, &name)
    }

    pub(super) fn handle_agent_profile_update(
        &mut self,
        id: String,
        params: crate::api::schema::AgentProfileUpdateParams,
    ) -> String {
        let Some(mut profile) = self.state.agent_profile(&params.name).cloned() else {
            return encode_error(
                id,
                "agent_profile_not_found",
                format!("no agent profile named {:?}", params.name),
            );
        };
        let new_name = params
            .new_name
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(profile.name.as_str())
            .to_string();
        let harness = params.harness.clone().or_else(|| profile.harness.clone());
        if let Err((code, message)) =
            self.validate_agent_profile(&new_name, harness.as_deref(), Some(&profile.name))
        {
            return encode_error(id, &code, message);
        }

        // Renaming keeps the existing prompt file so written text follows the
        // persona rather than being stranded under the old name.
        profile.name = new_name.clone();
        profile.harness = harness;
        if let Some(prompt_file) = params.prompt_file {
            profile.prompt_file = Some(prompt_file);
        }
        if let Some(description) = params.description {
            profile.description = Some(description).filter(|value| !value.trim().is_empty());
        }
        if let Some(extra_args) = params.extra_args {
            profile.extra_args = extra_args;
        }
        if let Some(cwd) = params.cwd {
            profile.cwd = Some(cwd).filter(|value| !value.trim().is_empty());
        }
        if let Some(env) = params.env {
            profile.env = env;
        }

        let mut profiles = self.state.agent_profiles.clone();
        let Some(slot) = profiles.iter_mut().find(|existing| {
            existing
                .name
                .trim()
                .eq_ignore_ascii_case(params.name.trim())
        }) else {
            return encode_error(
                id,
                "agent_profile_not_found",
                format!("no agent profile named {:?}", params.name),
            );
        };
        *slot = profile.clone();
        if !self.save_agent_profiles(profiles) {
            return encode_error(
                id,
                "agent_profile_save_failed",
                "could not save agent profile",
            );
        }
        self.ensure_agent_prompt_file(&profile);
        self.agent_profile_response(id, &new_name)
    }

    pub(super) fn handle_agent_profile_delete(
        &mut self,
        id: String,
        params: crate::api::schema::AgentProfileDeleteParams,
    ) -> String {
        let Some(profile) = self.state.agent_profile(&params.name).cloned() else {
            return encode_error(
                id,
                "agent_profile_not_found",
                format!("no agent profile named {:?}", params.name),
            );
        };

        let mut profiles = self.state.agent_profiles.clone();
        profiles.retain(|existing| {
            !existing
                .name
                .trim()
                .eq_ignore_ascii_case(profile.name.trim())
        });
        if !self.save_agent_profiles(profiles) {
            return encode_error(
                id,
                "agent_profile_save_failed",
                "could not save agent profile",
            );
        }
        if params.delete_prompt_file {
            if let Some(path) = crate::agent_profile::prompt_file_path(&profile) {
                let _ = std::fs::remove_file(path);
            }
        }

        encode_success(id, ResponseResult::Ok {})
    }

    /// Persist the configured harnesses and reload so the change takes effect.
    ///
    /// Only user-declared harnesses are written; the built-ins stay implicit so
    /// a config file does not fill up with defaults the user never touched.
    fn save_configured_harnesses(
        &mut self,
        harnesses: Vec<crate::config::AgentHarnessConfig>,
    ) -> bool {
        let builtin = crate::config::builtin_agent_harnesses();
        let configured: Vec<_> = harnesses
            .into_iter()
            .filter(|harness| {
                !builtin.iter().any(|default| {
                    default.name.eq_ignore_ascii_case(harness.name.trim())
                        && default.command == harness.command
                        && default.env == harness.env
                })
            })
            .collect();
        self.save_agent_harnesses(configured)
    }

    pub(super) fn handle_agent_harness_save(
        &mut self,
        id: String,
        params: crate::api::schema::AgentHarnessSaveParams,
    ) -> String {
        let name = params.name.trim().to_string();
        if name.is_empty() {
            return encode_error(
                id,
                "invalid_agent_harness",
                "harness name must not be empty",
            );
        }
        if !params.command.iter().any(|arg| !arg.trim().is_empty()) {
            return encode_error(
                id,
                "invalid_agent_harness",
                "harness command must not be empty",
            );
        }

        let harness = crate::config::AgentHarnessConfig {
            name: name.clone(),
            command: params.command,
            env: params.env,
        };
        let mut harnesses = self.state.agent_harnesses.clone();
        match harnesses
            .iter_mut()
            .find(|existing| existing.name.trim().eq_ignore_ascii_case(&name))
        {
            Some(existing) => *existing = harness,
            None => harnesses.push(harness),
        }
        if !self.save_configured_harnesses(harnesses) {
            return encode_error(
                id,
                "agent_harness_save_failed",
                "could not save agent harness",
            );
        }
        self.handle_agent_harness_list(id)
    }

    pub(super) fn handle_agent_harness_delete(
        &mut self,
        id: String,
        params: crate::api::schema::AgentHarnessDeleteParams,
    ) -> String {
        let name = params.name.trim().to_string();
        if crate::agent_profile::find_harness(&self.state.agent_harnesses, &name).is_none() {
            return encode_error(
                id,
                "agent_harness_not_found",
                format!("no agent harness named {name:?}"),
            );
        }
        // Refuse while a persona still points at it, rather than leaving that
        // persona unlaunchable.
        if let Some(user) = self.state.agent_profiles.iter().find(|profile| {
            profile
                .harness
                .as_deref()
                .is_some_and(|harness| harness.trim().eq_ignore_ascii_case(&name))
        }) {
            return encode_error(
                id,
                "agent_harness_in_use",
                format!("persona {:?} still uses harness {name:?}", user.name),
            );
        }

        let mut harnesses = self.state.agent_harnesses.clone();
        harnesses.retain(|harness| !harness.name.trim().eq_ignore_ascii_case(&name));
        if !self.save_configured_harnesses(harnesses) {
            return encode_error(
                id,
                "agent_harness_save_failed",
                "could not save agent harness",
            );
        }
        self.handle_agent_harness_list(id)
    }

    pub(super) fn handle_agent_harness_import_aliases(
        &mut self,
        id: String,
        params: crate::api::schema::AgentHarnessImportAliasesParams,
    ) -> String {
        let path = match params.path {
            Some(path) => crate::worktree::expand_tilde_path(&path),
            None => match std::env::var_os("HOME") {
                Some(home) => std::path::PathBuf::from(home).join(".bashrc"),
                None => return encode_error(id, "invalid_request", "could not locate HOME"),
            },
        };
        let contents = match std::fs::read_to_string(&path) {
            Ok(contents) => contents,
            Err(err) => {
                return encode_error(
                    id,
                    "alias_file_unreadable",
                    format!("could not read {}: {err}", path.display()),
                )
            }
        };

        let wanted: Vec<String> = params
            .names
            .iter()
            .map(|name| name.trim().to_lowercase())
            .collect();
        let mut harnesses = self.state.agent_harnesses.clone();
        for alias in crate::agent_profile::parse_shell_aliases(&contents) {
            if !wanted.is_empty() && !wanted.contains(&alias.name.to_lowercase()) {
                continue;
            }
            let harness = crate::config::AgentHarnessConfig {
                name: alias.name.clone(),
                // An alias has no prompt placeholder; borrow one from the CLI it
                // wraps so the persona prompt is not silently dropped.
                command: crate::agent_profile::attach_prompt_arguments(&alias.command),
                env: alias.env.into_iter().collect(),
            };
            match harnesses
                .iter_mut()
                .find(|existing| existing.name.eq_ignore_ascii_case(&alias.name))
            {
                Some(existing) => *existing = harness,
                None => harnesses.push(harness),
            }
        }

        if !self.save_configured_harnesses(harnesses) {
            return encode_error(
                id,
                "agent_harness_save_failed",
                "could not save agent harness",
            );
        }
        self.handle_agent_harness_list(id)
    }

    pub(super) fn handle_agent_harness_list(&mut self, id: String) -> String {
        // Harness env values can hold credentials, so only names are reported.
        let harnesses = self
            .state
            .agent_harnesses
            .iter()
            .map(|harness| {
                let mut env_keys: Vec<String> = harness.env.keys().cloned().collect();
                env_keys.sort();
                crate::api::schema::AgentHarnessInfo {
                    name: harness.name.clone(),
                    command: harness.command.clone(),
                    env_keys,
                }
            })
            .collect();
        encode_success(id, ResponseResult::AgentHarnessList { harnesses })
    }

    pub(super) fn handle_agent_get(&mut self, id: String, target: AgentTarget) -> String {
        self.reconcile_managed_agent_target(&target.target);
        let agent = match self.agent_info_for_target(&target.target) {
            Ok(agent) => agent,
            Err(err) => return encode_error_body(id, self.agent_target_error_body(err)),
        };

        encode_success(id, ResponseResult::AgentInfo { agent })
    }

    pub(super) fn handle_agent_focus(&mut self, id: String, target: AgentTarget) -> String {
        let agent = match self.focus_agent_target(&target.target) {
            Ok(agent) => agent,
            Err(err) => return encode_error_body(id, self.agent_target_error_body(err)),
        };

        encode_success(id, ResponseResult::AgentInfo { agent })
    }

    pub(super) fn handle_agent_rename(&mut self, id: String, params: AgentRenameParams) -> String {
        let agent = match self.rename_agent_target(&params.target, params.name) {
            Ok(agent) => agent,
            Err(err) => return encode_error_body(id, self.agent_rename_error_body(err)),
        };

        encode_success(id, ResponseResult::AgentInfo { agent })
    }

    pub(super) fn handle_agent_start(&mut self, id: String, params: AgentStartParams) -> String {
        let (agent, argv) = match self.start_agent(params) {
            Ok(started) => started,
            Err(err) => return encode_error_body(id, self.agent_start_error_body(err)),
        };

        encode_success(id, ResponseResult::AgentStarted { agent, argv })
    }

    pub(super) fn handle_agent_prompt(&mut self, id: String, params: AgentPromptParams) -> String {
        if params.text.is_empty() {
            return encode_error(id, "empty_agent_prompt", "agent prompt must not be empty");
        }
        let resolved = match self.resolve_agent_target(&params.target) {
            Ok(resolved) => resolved,
            Err(err) => return encode_error_body(id, self.agent_target_error_body(err)),
        };
        let Some(terminal_id) = self
            .state
            .workspaces
            .get(resolved.ws_idx)
            .and_then(|workspace| workspace.terminal_id(resolved.pane_id))
            .cloned()
        else {
            return agent_not_found(id, &params.target);
        };
        let Some(terminal) = self.state.terminals.get(&terminal_id) else {
            return agent_not_found(id, &params.target);
        };
        let Some(expected_agent) = terminal.effective_known_agent() else {
            return agent_not_ready(id, &params.target);
        };
        if terminal.managed_agent_launch_pending() {
            return agent_not_ready(id, &params.target);
        }
        let Some(runtime) = self.lookup_runtime_sender(resolved.ws_idx, resolved.pane_id) else {
            return agent_not_found(id, &params.target);
        };
        if !super::super::agents::runtime_hosts_agent(runtime, expected_agent) {
            return encode_error(
                id,
                "agent_not_ready",
                format!(
                    "agent {} is no longer the pane foreground process",
                    params.target
                ),
            );
        }
        let bytes = crate::app::api_helpers::encode_api_submission(runtime, &params.text);
        if let Err(err) = runtime.try_send_bytes(Bytes::from(bytes)) {
            return encode_error(id, "agent_prompt_failed", err.to_string());
        }
        let Some(agent) = self.agent_info(resolved.ws_idx, resolved.pane_id) else {
            return agent_not_found(id, &params.target);
        };
        encode_success(id, ResponseResult::AgentPrompted { agent })
    }

    pub(super) fn handle_agent_read(
        &mut self,
        id: String,
        params: crate::api::schema::AgentReadParams,
    ) -> String {
        let resolved = match self.resolve_agent_target(&params.target) {
            Ok(resolved) => resolved,
            Err(err) => return encode_error_body(id, self.agent_target_error_body(err)),
        };
        let Some((pane, workspace_id)) = self.lookup_runtime(resolved.ws_idx, resolved.pane_id)
        else {
            return agent_not_found(id, &params.target);
        };
        let snapshot = crate::app::api_helpers::read_terminal_snapshot(
            pane,
            params.source,
            params.format,
            params.lines,
        );

        encode_success(
            id,
            ResponseResult::PaneRead {
                read: PaneReadResult {
                    pane_id: self
                        .public_pane_id(resolved.ws_idx, resolved.pane_id)
                        .unwrap_or_else(|| params.target.clone()),
                    workspace_id,
                    tab_id: self
                        .public_tab_id(resolved.ws_idx, resolved.tab_idx)
                        .unwrap(),
                    source: params.source,
                    format: params.format,
                    text: snapshot.text,
                    revision: 0,
                    truncated: snapshot.truncated,
                },
            },
        )
    }

    pub(super) fn handle_agent_explain(&mut self, id: String, target: AgentTarget) -> String {
        let resolved = match self.resolve_agent_target(&target.target) {
            Ok(resolved) => resolved,
            Err(err) => return encode_error_body(id, self.agent_target_error_body(err)),
        };
        let Some((pane, _workspace_id)) = self.lookup_runtime(resolved.ws_idx, resolved.pane_id)
        else {
            return agent_not_found(id, &target.target);
        };
        let Some(terminal_id) = self
            .state
            .workspaces
            .get(resolved.ws_idx)
            .and_then(|workspace| workspace.terminal_id(resolved.pane_id))
        else {
            return agent_not_found(id, &target.target);
        };
        let Some(terminal) = self.state.terminals.get(terminal_id) else {
            return agent_not_found(id, &target.target);
        };
        if terminal.full_lifecycle_hook_authority_active() {
            let explain = serde_json::json!({
                "agent": terminal.effective_agent_label().unwrap_or("unknown"),
                "state": crate::detect::manifest::agent_state_label(terminal.state),
                "manifest_source": null,
                "manifest_version": null,
                "cached_remote_version": null,
                "local_override_shadowing_remote": false,
                "remote_update_status": null,
                "remote_update_error": null,
                "matched_rule": null,
                "visible_idle": false,
                "visible_blocker": false,
                "visible_working": false,
                "screen_detection_skipped": true,
                "screen_detection_skip_reason": "full_lifecycle_hook_authority",
                "skip_state_update": false,
                "skipped_update_reason": null,
                "fallback_reason": null,
                "warning": null,
                "evaluated_rules": [],
            });
            return encode_success(id, ResponseResult::AgentExplain { explain });
        }
        let Some(agent) = terminal.effective_known_agent().or(terminal.detected_agent) else {
            return encode_error(
                id,
                "agent_explain_unavailable",
                format!(
                    "agent target {} does not have a detected agent label",
                    target.target
                ),
            );
        };

        let screen = pane.detection_text();
        let osc_title = pane.agent_osc_title();
        let osc_progress = pane.agent_osc_progress();
        let explain = crate::detect::manifest::explain_with_input(
            agent,
            crate::detect::manifest::DetectionInput {
                screen: &screen,
                osc_title: &osc_title,
                osc_progress: &osc_progress,
            },
        );
        let value = crate::detect::manifest::explain_to_json_value(&explain);

        encode_success(id, ResponseResult::AgentExplain { explain: value })
    }

    pub(super) fn handle_agent_send_keys(
        &mut self,
        id: String,
        params: AgentSendKeysParams,
    ) -> String {
        let resolved = match self.resolve_agent_target(&params.target) {
            Ok(resolved) => resolved,
            Err(err) => return encode_error_body(id, self.agent_target_error_body(err)),
        };
        let Some(terminal_id) = self
            .state
            .workspaces
            .get(resolved.ws_idx)
            .and_then(|workspace| workspace.terminal_id(resolved.pane_id))
        else {
            return agent_not_found(id, &params.target);
        };
        let Some(expected_agent) = self
            .state
            .terminals
            .get(terminal_id)
            .and_then(|terminal| terminal.effective_known_agent())
        else {
            return agent_not_ready(id, &params.target);
        };
        let Some(runtime) = self.lookup_runtime_sender(resolved.ws_idx, resolved.pane_id) else {
            return agent_not_found(id, &params.target);
        };
        if !super::super::agents::runtime_hosts_agent(runtime, expected_agent) {
            return agent_not_ready(id, &params.target);
        }
        let encoded = match super::super::api_helpers::encode_api_keys(runtime, &params.keys) {
            Ok(encoded) => encoded,
            Err(key) => {
                return encode_error(id, "invalid_key", format!("unsupported key {key}"));
            }
        };
        let bytes: Vec<u8> = encoded.into_iter().flatten().collect();
        if let Err(err) = runtime.try_send_bytes(Bytes::from(bytes)) {
            return encode_error(id, "agent_send_keys_failed", err.to_string());
        }

        encode_success(id, ResponseResult::Ok {})
    }
}

fn agent_not_ready(id: String, target: &str) -> String {
    encode_error(
        id,
        "agent_not_ready",
        format!("agent {target} is not an active named agent"),
    )
}

fn agent_not_found(id: String, target: &str) -> String {
    encode_error(
        id,
        "agent_not_found",
        format!("agent target {target} not found"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::schema::{AgentStatus, SuccessResponse},
        app::Mode,
        config::Config,
        detect::{Agent, AgentState},
        workspace::Workspace,
    };

    fn app_with_agent() -> App {
        let (_api_tx, api_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(
            &Config::default(),
            true,
            None,
            api_rx,
            crate::api::EventHub::default(),
        );
        app.state.workspaces = vec![Workspace::test_new("agent")];
        app.state.ensure_test_terminals();
        app.state.active = Some(0);
        app.state.selected = 0;
        app.state.mode = Mode::Terminal;
        app
    }

    #[tokio::test]
    async fn agent_prompt_accepts_pane_ids_and_working_agents_atomically() {
        let mut app = app_with_agent();
        let pane_id = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0].tabs[0].panes[&pane_id]
            .attached_terminal_id
            .clone();
        let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
        terminal.set_agent_name("reviewer".into());
        terminal.set_detected_state(Some(Agent::OpenCode), AgentState::Working);
        let (runtime, mut rx) =
            crate::terminal::TerminalRuntime::test_with_channel_and_scrollback_bytes(
                80, 24, 0, b"", 1,
            );
        runtime.test_process_pty_bytes(b"\x1b[?2004h");
        app.state.insert_test_runtime(pane_id, runtime);

        let public_pane_id = app.public_pane_id(0, pane_id).unwrap();
        let response = app.handle_agent_prompt(
            "req".into(),
            AgentPromptParams {
                target: public_pane_id,
                text: "A != B".into(),
                wait: None,
            },
        );
        let success: SuccessResponse = serde_json::from_str(&response).unwrap();
        let ResponseResult::AgentPrompted { agent, .. } = success.result else {
            panic!("expected prompted response");
        };
        assert_eq!(agent.name.as_deref(), Some("reviewer"));
        assert_eq!(
            rx.try_recv().unwrap(),
            Bytes::from_static(b"\x1b[200~A != B\x1b[201~\r")
        );
        assert!(rx.try_recv().is_err());

        app.lookup_runtime_sender(0, pane_id)
            .unwrap()
            .test_process_pty_bytes(b"\x1b[?2004l");
        let raw = app.handle_agent_prompt(
            "req-raw".into(),
            AgentPromptParams {
                target: "reviewer".into(),
                text: "A != B".into(),
                wait: None,
            },
        );
        let raw: SuccessResponse = serde_json::from_str(&raw).unwrap();
        assert!(matches!(raw.result, ResponseResult::AgentPrompted { .. }));
        assert_eq!(rx.try_recv().unwrap(), Bytes::from_static(b"A != B\r"));
        assert!(rx.try_recv().is_err());

        let rejected = app.handle_agent_prompt(
            "req-label".into(),
            AgentPromptParams {
                target: "opencode".into(),
                text: "wrong target".into(),
                wait: None,
            },
        );
        let error: crate::api::schema::ErrorResponse = serde_json::from_str(&rejected).unwrap();
        assert_eq!(error.error.code, "agent_not_found");
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn agent_send_keys_validates_every_key_before_writing() {
        let mut app = app_with_agent();
        let pane_id = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0].tabs[0].panes[&pane_id]
            .attached_terminal_id
            .clone();
        let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
        terminal.set_agent_name("reviewer".into());
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        let (runtime, mut rx) = crate::terminal::TerminalRuntime::test_with_channel(80, 24);
        app.state.insert_test_runtime(pane_id, runtime);

        let rejected = app.handle_agent_send_keys(
            "req-invalid".into(),
            AgentSendKeysParams {
                target: "reviewer".into(),
                keys: vec!["enter".into(), "not-a-key".into()],
            },
        );
        let error: crate::api::schema::ErrorResponse = serde_json::from_str(&rejected).unwrap();
        assert_eq!(error.error.code, "invalid_key");
        assert!(rx.try_recv().is_err());

        let sent = app.handle_agent_send_keys(
            "req-valid".into(),
            AgentSendKeysParams {
                target: "reviewer".into(),
                keys: vec!["up".into(), "enter".into()],
            },
        );
        let success: SuccessResponse = serde_json::from_str(&sent).unwrap();
        assert!(matches!(success.result, ResponseResult::Ok {}));
        assert_eq!(rx.try_recv().unwrap(), Bytes::from_static(b"\x1b[A\r"));
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn agent_prompt_rejects_managed_agent_while_startup_is_pending() {
        let mut app = app_with_agent();
        let pane_id = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0].tabs[0].panes[&pane_id]
            .attached_terminal_id
            .clone();
        let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
        let now = std::time::Instant::now();
        terminal.begin_managed_agent(
            "reviewer".into(),
            Agent::OpenCode,
            now,
            std::time::Duration::from_secs(3),
            std::time::Duration::from_secs(10),
        );
        terminal.set_detected_state(Some(Agent::OpenCode), AgentState::Idle);
        let (runtime, mut rx) = crate::terminal::TerminalRuntime::test_with_channel(80, 24);
        app.state.insert_test_runtime(pane_id, runtime);

        let response = app.handle_agent_prompt(
            "req-pending".into(),
            AgentPromptParams {
                target: "reviewer".into(),
                text: "A != B".into(),
                wait: None,
            },
        );
        let error: crate::api::schema::ErrorResponse = serde_json::from_str(&response).unwrap();
        assert_eq!(error.error.code, "agent_not_ready");
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn agent_focus_marks_already_focused_done_agent_seen() {
        let mut app = app_with_agent();
        app.state.outer_terminal_focus = Some(false);

        let pane_id = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0].tabs[0].panes[&pane_id]
            .attached_terminal_id
            .clone();
        app.state
            .terminals
            .get_mut(&terminal_id)
            .unwrap()
            .set_detected_state(Some(Agent::Pi), AgentState::Idle);
        app.state.workspaces[0].tabs[0]
            .panes
            .get_mut(&pane_id)
            .unwrap()
            .seen = false;
        app.state.workspaces[0].tabs[0].layout.focus_pane(pane_id);

        let response = app.handle_agent_focus(
            "req".into(),
            AgentTarget {
                target: app.public_pane_id(0, pane_id).unwrap(),
            },
        );

        let success: SuccessResponse = serde_json::from_str(&response).unwrap();
        let ResponseResult::AgentInfo { agent } = success.result else {
            panic!("expected agent info response");
        };
        assert_eq!(agent.agent_status, AgentStatus::Idle);
    }

    #[test]
    fn agent_rename_does_not_replace_the_pane_label() {
        let mut app = app_with_agent();
        let pane_id = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0].tabs[0].panes[&pane_id]
            .attached_terminal_id
            .clone();
        let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
        terminal.set_manual_label("shell-pane".into());
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        let target = app.public_pane_id(0, pane_id).unwrap();

        for name in [Some("reviewer".to_string()), None] {
            let response = app.handle_agent_rename(
                "req".into(),
                AgentRenameParams {
                    target: target.clone(),
                    name,
                },
            );
            let success: SuccessResponse = serde_json::from_str(&response).unwrap();
            assert!(matches!(success.result, ResponseResult::AgentInfo { .. }));
            assert_eq!(
                app.state.terminals[&terminal_id].manual_label.as_deref(),
                Some("shell-pane")
            );
        }
    }
}
