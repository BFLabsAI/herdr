//! Input handling for the persona editor popup.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::agent_profile_editor::AgentEditorFocus;
use crate::app::{App, AppState, Mode};

/// A click target inside the popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentEditorAction {
    SelectRow(usize),
    Focus(AgentEditorFocus),
    CycleHarness,
    Save,
    Delete,
    Close,
}

impl AppState {
    /// Open the editor, loading the configured personas.
    ///
    /// Lives on `AppState` so both the sidebar and the global menu can open it.
    pub(crate) fn open_agent_profile_editor(&mut self) {
        self.agent_profile_editor.personas = self
            .agent_profiles
            .iter()
            .map(|profile| profile.name.clone())
            .collect();
        self.agent_profile_editor.harnesses = self
            .agent_harnesses
            .iter()
            .map(|harness| harness.name.clone())
            .collect();
        self.agent_profile_editor.selected = 0;
        self.agent_profile_editor.status = None;
        self.agent_profile_editor.set_focus(AgentEditorFocus::List);
        self.load_selected_persona();
        self.mode = Mode::AgentProfiles;
    }

    /// Load the selected list row into the form fields.
    pub(crate) fn load_selected_persona(&mut self) {
        let selected = self.agent_profile_editor.selected;
        let name = self.agent_profile_editor.personas.get(selected).cloned();

        let (editing, name, harness_idx, prompt) = match name {
            Some(name) => {
                let profile = self.agent_profile(&name).cloned();
                let harness = profile
                    .as_ref()
                    .and_then(|profile| profile.harness.clone())
                    .unwrap_or_default();
                let harness_idx = self
                    .agent_profile_editor
                    .harnesses
                    .iter()
                    .position(|candidate| candidate.eq_ignore_ascii_case(harness.trim()))
                    .unwrap_or(0);
                let prompt = profile
                    .as_ref()
                    .and_then(crate::agent_profile::prompt_file_path)
                    .and_then(|path| std::fs::read_to_string(path).ok())
                    .unwrap_or_default();
                (Some(name.clone()), name, harness_idx, prompt)
            }
            // The trailing row composes a new persona.
            None => (None, String::new(), 0, String::new()),
        };

        let editor = &mut self.agent_profile_editor;
        editor.editing = editing;
        editor.name = name;
        editor.harness_idx = harness_idx;
        editor.prompt = prompt;
        editor.prompt_cursor = editor.prompt.len();
        editor.prompt_scroll = 0;
        editor.dirty = false;
    }
}

impl App {
    /// Persist the form: write the persona through the API and save its prompt.
    pub(crate) fn save_agent_editor(&mut self) {
        let editor = &self.state.agent_profile_editor;
        let name = editor.name.trim().to_string();
        if name.is_empty() {
            self.state.agent_profile_editor.status = Some("name must not be empty".into());
            return;
        }
        let Some(harness) = editor.harness_name().map(str::to_string) else {
            self.state.agent_profile_editor.status = Some("no harness available".into());
            return;
        };
        let editing = editor.editing.clone();
        let prompt = editor.prompt.clone();

        let response = match editing {
            Some(existing) => self.runtime_agent_profile_update(
                "tui.agent.profile.save",
                crate::api::schema::AgentProfileUpdateParams {
                    name: existing,
                    new_name: Some(name.clone()),
                    harness: Some(harness),
                    ..Default::default()
                },
            ),
            None => self.runtime_agent_profile_create(
                "tui.agent.profile.save",
                crate::api::schema::AgentProfileCreateParams {
                    name: name.clone(),
                    harness: Some(harness),
                    ..Default::default()
                },
            ),
        };
        if let Some(message) = api_error_message(&response) {
            self.state.agent_profile_editor.status = Some(message);
            return;
        }

        // The prompt is a file, so it is written here rather than through the
        // profile record.
        if let Some(profile) = self.state.agent_profile(&name).cloned() {
            if let Some(path) = crate::agent_profile::prompt_file_path(&profile) {
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if let Err(err) = std::fs::write(&path, &prompt) {
                    self.state.agent_profile_editor.status =
                        Some(format!("could not save prompt: {err}"));
                    return;
                }
            }
        }

        self.reload_agent_editor(Some(&name), "saved");
    }

    /// Delete the persona being edited, keeping its prompt file.
    pub(crate) fn delete_agent_editor_persona(&mut self) {
        let Some(existing) = self.state.agent_profile_editor.editing.clone() else {
            self.state.agent_profile_editor.status = Some("nothing to delete".into());
            return;
        };
        let response = self.runtime_agent_profile_delete(
            "tui.agent.profile.delete",
            crate::api::schema::AgentProfileDeleteParams {
                name: existing,
                // The prompt file is kept so a delete never destroys written text.
                delete_prompt_file: false,
            },
        );
        if let Some(message) = api_error_message(&response) {
            self.state.agent_profile_editor.status = Some(message);
            return;
        }
        self.reload_agent_editor(None, "deleted, prompt file kept");
    }

    /// Refresh the list after a write and keep the given persona selected.
    fn reload_agent_editor(&mut self, select: Option<&str>, status: &str) {
        self.state.agent_profile_editor.personas = self
            .state
            .agent_profiles
            .iter()
            .map(|profile| profile.name.clone())
            .collect();
        let selected = select
            .and_then(|name| {
                self.state
                    .agent_profile_editor
                    .personas
                    .iter()
                    .position(|candidate| candidate.eq_ignore_ascii_case(name))
            })
            .unwrap_or(self.state.agent_profile_editor.personas.len());
        self.state.agent_profile_editor.select(selected);
        self.state.load_selected_persona();
        self.state.agent_profile_editor.status = Some(status.to_string());
    }

    pub(crate) fn close_agent_editor(&mut self) {
        self.state.agent_profile_editor.status = None;
        self.state.mode = if self.state.active.is_some() {
            Mode::Terminal
        } else {
            Mode::Navigate
        };
    }

    pub(crate) fn apply_agent_editor_action(&mut self, action: AgentEditorAction) {
        match action {
            AgentEditorAction::SelectRow(index) => {
                self.state
                    .agent_profile_editor
                    .set_focus(AgentEditorFocus::List);
                self.state.agent_profile_editor.select(index);
                self.state.load_selected_persona();
            }
            AgentEditorAction::Focus(focus) => self.state.agent_profile_editor.set_focus(focus),
            AgentEditorAction::CycleHarness => {
                self.state
                    .agent_profile_editor
                    .set_focus(AgentEditorFocus::Harness);
                self.state.agent_profile_editor.cycle_harness(true);
            }
            AgentEditorAction::Save => self.save_agent_editor(),
            AgentEditorAction::Delete => self.delete_agent_editor_persona(),
            AgentEditorAction::Close => self.close_agent_editor(),
        }
    }

    pub(crate) fn handle_agent_editor_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S')) {
            self.save_agent_editor();
            return;
        }

        match key.code {
            KeyCode::Esc => self.close_agent_editor(),
            KeyCode::Tab => self.state.agent_profile_editor.cycle_focus(true),
            KeyCode::BackTab => self.state.agent_profile_editor.cycle_focus(false),
            KeyCode::Up => match self.state.agent_profile_editor.focus() {
                AgentEditorFocus::List => {
                    self.state.agent_profile_editor.select_prev();
                    self.state.load_selected_persona();
                }
                AgentEditorFocus::Prompt => self
                    .state
                    .agent_profile_editor
                    .move_prompt_cursor_vertical(-1),
                _ => {}
            },
            KeyCode::Down => match self.state.agent_profile_editor.focus() {
                AgentEditorFocus::List => {
                    self.state.agent_profile_editor.select_next();
                    self.state.load_selected_persona();
                }
                AgentEditorFocus::Prompt => self
                    .state
                    .agent_profile_editor
                    .move_prompt_cursor_vertical(1),
                _ => {}
            },
            KeyCode::Left => match self.state.agent_profile_editor.focus() {
                AgentEditorFocus::Harness => self.state.agent_profile_editor.cycle_harness(false),
                AgentEditorFocus::Prompt => self
                    .state
                    .agent_profile_editor
                    .move_prompt_cursor_horizontal(false),
                _ => {}
            },
            KeyCode::Right => match self.state.agent_profile_editor.focus() {
                AgentEditorFocus::Harness => self.state.agent_profile_editor.cycle_harness(true),
                AgentEditorFocus::Prompt => self
                    .state
                    .agent_profile_editor
                    .move_prompt_cursor_horizontal(true),
                _ => {}
            },
            KeyCode::Backspace => self.state.agent_profile_editor.backspace(),
            KeyCode::Enter => match self.state.agent_profile_editor.focus() {
                // Enter in the prompt is a newline, which is the whole point of
                // editing it here instead of a single-line input.
                AgentEditorFocus::Prompt => self.state.agent_profile_editor.insert_char('\n'),
                AgentEditorFocus::List => self
                    .state
                    .agent_profile_editor
                    .set_focus(AgentEditorFocus::Name),
                _ => self.save_agent_editor(),
            },
            KeyCode::Char(ch) if !ctrl => self.state.agent_profile_editor.insert_char(ch),
            _ => {}
        }

        let rows = crate::ui::prompt_visible_rows(self.state.screen_rect());
        self.state.agent_profile_editor.clamp_prompt_scroll(rows);
    }
}

/// Extract an error message from an API response, if it is an error.
fn api_error_message(response: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(response).ok()?;
    value
        .get("error")?
        .get("message")?
        .as_str()
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::EventHub;

    fn app_with_scratch_config(label: &str) -> (App, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("herdr-editor-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var(crate::config::CONFIG_PATH_ENV_VAR, dir.join("config.toml"));

        let (_api_tx, api_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(
            &crate::config::Config::default(),
            true,
            None,
            api_rx,
            EventHub::default(),
        );
        app.state.workspaces = vec![crate::workspace::Workspace::test_new("main")];
        app.state.ensure_test_terminals();
        app.state.active = Some(0);
        (app, dir)
    }

    fn cleanup(dir: std::path::PathBuf) {
        std::env::remove_var(crate::config::CONFIG_PATH_ENV_VAR);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::empty())
    }

    #[tokio::test]
    async fn the_editor_opens_empty_with_only_the_new_row() {
        let _guard = crate::config::test_config_env_lock().lock().unwrap();
        let (mut app, dir) = app_with_scratch_config("empty");

        app.state.open_agent_profile_editor();

        assert_eq!(app.state.mode, Mode::AgentProfiles);
        let editor = &app.state.agent_profile_editor;
        assert!(editor.personas.is_empty());
        assert_eq!(editor.list_len(), 1, "only the new persona row");
        assert!(editor.on_new_row());
        // Built-in harnesses are offered without any configuration.
        assert!(editor.harnesses.contains(&"claude".to_string()));
        cleanup(dir);
    }

    #[tokio::test]
    async fn creating_a_persona_in_the_popup_saves_name_harness_and_prompt() {
        let _guard = crate::config::test_config_env_lock().lock().unwrap();
        let (mut app, dir) = app_with_scratch_config("create");
        app.state.open_agent_profile_editor();

        // Type the name, pick a harness, then write a multi-paragraph prompt.
        app.state
            .agent_profile_editor
            .set_focus(AgentEditorFocus::Name);
        for ch in "orquestrador".chars() {
            app.handle_agent_editor_key(key(KeyCode::Char(ch)));
        }
        app.state
            .agent_profile_editor
            .set_focus(AgentEditorFocus::Prompt);
        for ch in "Voce coordena.".chars() {
            app.handle_agent_editor_key(key(KeyCode::Char(ch)));
        }
        app.handle_agent_editor_key(key(KeyCode::Enter));
        app.handle_agent_editor_key(key(KeyCode::Enter));
        for ch in "Nunca escreve codigo.".chars() {
            app.handle_agent_editor_key(key(KeyCode::Char(ch)));
        }
        app.save_agent_editor();

        let profile = app
            .state
            .agent_profile("orquestrador")
            .expect("persona saved");
        assert_eq!(profile.harness.as_deref(), Some("claude"));
        let prompt_path = crate::agent_profile::prompt_file_path(profile).expect("prompt path");
        assert_eq!(
            std::fs::read_to_string(&prompt_path).unwrap(),
            "Voce coordena.\n\nNunca escreve codigo.",
            "enter must write real newlines into the prompt"
        );
        // The saved persona becomes the selection so it can be edited further.
        assert_eq!(
            app.state.agent_profile_editor.editing.as_deref(),
            Some("orquestrador")
        );
        cleanup(dir);
    }

    #[tokio::test]
    async fn selecting_a_persona_loads_its_prompt_into_the_popup() {
        let _guard = crate::config::test_config_env_lock().lock().unwrap();
        let (mut app, dir) = app_with_scratch_config("load");
        app.state.open_agent_profile_editor();
        app.state
            .agent_profile_editor
            .set_focus(AgentEditorFocus::Name);
        for ch in "revisor".chars() {
            app.handle_agent_editor_key(key(KeyCode::Char(ch)));
        }
        app.state
            .agent_profile_editor
            .set_focus(AgentEditorFocus::Prompt);
        for ch in "Seja rigoroso".chars() {
            app.handle_agent_editor_key(key(KeyCode::Char(ch)));
        }
        app.save_agent_editor();

        // Move away and back again.
        app.apply_agent_editor_action(AgentEditorAction::SelectRow(1));
        assert!(app.state.agent_profile_editor.on_new_row());
        assert!(app.state.agent_profile_editor.prompt.is_empty());

        app.apply_agent_editor_action(AgentEditorAction::SelectRow(0));

        assert_eq!(app.state.agent_profile_editor.name, "revisor");
        assert_eq!(app.state.agent_profile_editor.prompt, "Seja rigoroso");
        cleanup(dir);
    }

    #[tokio::test]
    async fn saving_without_a_name_reports_instead_of_writing() {
        let _guard = crate::config::test_config_env_lock().lock().unwrap();
        let (mut app, dir) = app_with_scratch_config("noname");
        app.state.open_agent_profile_editor();

        app.save_agent_editor();

        assert!(app.state.agent_profiles.is_empty());
        assert_eq!(
            app.state.agent_profile_editor.status.as_deref(),
            Some("name must not be empty")
        );
        cleanup(dir);
    }

    #[tokio::test]
    async fn a_duplicate_name_is_reported_in_the_popup() {
        let _guard = crate::config::test_config_env_lock().lock().unwrap();
        let (mut app, dir) = app_with_scratch_config("dup");
        app.state.open_agent_profile_editor();
        app.state.agent_profile_editor.name = "orquestrador".into();
        app.save_agent_editor();

        // Compose a second persona with the same name.
        app.apply_agent_editor_action(AgentEditorAction::SelectRow(1));
        app.state.agent_profile_editor.name = "ORQUESTRADOR".into();
        app.save_agent_editor();

        assert_eq!(app.state.agent_profiles.len(), 1);
        assert!(app
            .state
            .agent_profile_editor
            .status
            .as_deref()
            .is_some_and(|status| status.contains("already exists")));
        cleanup(dir);
    }

    #[tokio::test]
    async fn deleting_from_the_popup_keeps_the_prompt_file() {
        let _guard = crate::config::test_config_env_lock().lock().unwrap();
        let (mut app, dir) = app_with_scratch_config("delete");
        app.state.open_agent_profile_editor();
        app.state.agent_profile_editor.name = "orquestrador".into();
        app.state.agent_profile_editor.prompt = "texto escrito".into();
        app.save_agent_editor();
        let prompt_path = crate::agent_profile::prompt_file_path(
            app.state.agent_profile("orquestrador").expect("persona"),
        )
        .expect("prompt path");

        app.apply_agent_editor_action(AgentEditorAction::Delete);

        assert!(app.state.agent_profiles.is_empty());
        assert!(
            prompt_path.exists(),
            "deleting must not destroy the written prompt"
        );
        assert_eq!(
            std::fs::read_to_string(&prompt_path).unwrap(),
            "texto escrito"
        );
        cleanup(dir);
    }

    #[tokio::test]
    async fn esc_closes_the_popup() {
        let _guard = crate::config::test_config_env_lock().lock().unwrap();
        let (mut app, dir) = app_with_scratch_config("esc");
        app.state.open_agent_profile_editor();

        app.handle_agent_editor_key(key(KeyCode::Esc));

        assert_eq!(app.state.mode, Mode::Terminal);
        cleanup(dir);
    }
}
