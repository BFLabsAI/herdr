//! State for the persona editor popup.
//!
//! The editor keeps the whole persona in one place — name, harness, and the
//! multi-line system prompt — so creating or changing a persona never sends the
//! user out to an external editor or a side menu.

/// Which field the editor is currently editing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentEditorFocus {
    /// The persona list on the left, including the "new persona" row.
    List,
    Name,
    Harness,
    Prompt,
}

/// Editor popup state.
#[derive(Debug, Clone, Default)]
pub struct AgentProfileEditor {
    /// Persona names in list order. The list shows one extra trailing row for
    /// creating a new persona.
    pub personas: Vec<String>,
    /// Selected list row. `personas.len()` is the "new persona" row.
    pub selected: usize,
    /// Persona being edited, or `None` while composing a new one.
    pub editing: Option<String>,
    pub focus: AgentEditorFocusState,
    pub name: String,
    /// Harness names offered, in order.
    pub harnesses: Vec<String>,
    pub harness_idx: usize,
    pub prompt: String,
    /// Cursor position in `prompt`, as a byte offset.
    pub prompt_cursor: usize,
    /// First visible prompt line, for scrolling.
    pub prompt_scroll: usize,
    /// Set when the loaded persona has unsaved edits.
    pub dirty: bool,
    /// Transient message shown in the popup footer.
    pub status: Option<String>,
}

/// Newtype so `AgentProfileEditor` can derive `Default`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentEditorFocusState(pub AgentEditorFocus);

impl Default for AgentEditorFocusState {
    fn default() -> Self {
        Self(AgentEditorFocus::List)
    }
}

impl AgentProfileEditor {
    pub fn focus(&self) -> AgentEditorFocus {
        self.focus.0
    }

    pub fn set_focus(&mut self, focus: AgentEditorFocus) {
        self.focus = AgentEditorFocusState(focus);
    }

    /// Number of list rows, including the trailing "new persona" row.
    pub fn list_len(&self) -> usize {
        self.personas.len() + 1
    }

    /// Whether the selection is the trailing "new persona" row.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn on_new_row(&self) -> bool {
        self.selected >= self.personas.len()
    }

    pub fn harness_name(&self) -> Option<&str> {
        self.harnesses.get(self.harness_idx).map(String::as_str)
    }

    pub fn select(&mut self, index: usize) {
        self.selected = index.min(self.list_len().saturating_sub(1));
    }

    pub fn select_next(&mut self) {
        let len = self.list_len();
        if len > 0 {
            self.selected = (self.selected + 1) % len;
        }
    }

    pub fn select_prev(&mut self) {
        let len = self.list_len();
        if len > 0 {
            self.selected = (self.selected + len - 1) % len;
        }
    }

    pub fn cycle_harness(&mut self, forward: bool) {
        if self.harnesses.is_empty() {
            return;
        }
        let len = self.harnesses.len();
        self.harness_idx = if forward {
            (self.harness_idx + 1) % len
        } else {
            (self.harness_idx + len - 1) % len
        };
        self.dirty = true;
    }

    /// Move focus between fields. The list is part of the cycle so the whole
    /// popup is reachable from the keyboard.
    pub fn cycle_focus(&mut self, forward: bool) {
        const ORDER: [AgentEditorFocus; 4] = [
            AgentEditorFocus::List,
            AgentEditorFocus::Name,
            AgentEditorFocus::Harness,
            AgentEditorFocus::Prompt,
        ];
        let current = ORDER
            .iter()
            .position(|focus| *focus == self.focus())
            .unwrap_or(0);
        let next = if forward {
            (current + 1) % ORDER.len()
        } else {
            (current + ORDER.len() - 1) % ORDER.len()
        };
        self.set_focus(ORDER[next]);
    }

    pub fn insert_char(&mut self, ch: char) {
        match self.focus() {
            AgentEditorFocus::Name => {
                self.name.push(ch);
                self.dirty = true;
            }
            AgentEditorFocus::Prompt => {
                let at = self.prompt_cursor.min(self.prompt.len());
                self.prompt.insert(at, ch);
                self.prompt_cursor = at + ch.len_utf8();
                self.dirty = true;
            }
            _ => {}
        }
        self.status = None;
    }

    pub fn insert_str(&mut self, text: &str) {
        for ch in text.chars() {
            if ch == '\r' {
                continue;
            }
            if ch == '\n' && self.focus() != AgentEditorFocus::Prompt {
                continue;
            }
            self.insert_char(ch);
        }
    }

    pub fn backspace(&mut self) {
        match self.focus() {
            AgentEditorFocus::Name => {
                self.name.pop();
                self.dirty = true;
            }
            AgentEditorFocus::Prompt => {
                let at = self.prompt_cursor.min(self.prompt.len());
                if at == 0 {
                    return;
                }
                let prev = self.prompt[..at]
                    .char_indices()
                    .next_back()
                    .map(|(idx, _)| idx)
                    .unwrap_or(0);
                self.prompt.replace_range(prev..at, "");
                self.prompt_cursor = prev;
                self.dirty = true;
            }
            _ => {}
        }
        self.status = None;
    }

    /// Line and column of the prompt cursor, in characters.
    pub fn prompt_cursor_line_col(&self) -> (usize, usize) {
        let at = self.prompt_cursor.min(self.prompt.len());
        let before = &self.prompt[..at];
        let line = before.matches('\n').count();
        let col = before
            .rsplit('\n')
            .next()
            .map(|segment| segment.chars().count())
            .unwrap_or(0);
        (line, col)
    }

    fn byte_offset_for(&self, line: usize, col: usize) -> usize {
        let mut offset = 0usize;
        for (index, text) in self.prompt.split('\n').enumerate() {
            if index == line {
                let clamped = text
                    .char_indices()
                    .nth(col)
                    .map(|(idx, _)| idx)
                    .unwrap_or(text.len());
                return offset + clamped;
            }
            offset += text.len() + 1;
        }
        self.prompt.len()
    }

    pub fn prompt_line_count(&self) -> usize {
        self.prompt.split('\n').count()
    }

    pub fn move_prompt_cursor_vertical(&mut self, delta: isize) {
        let (line, col) = self.prompt_cursor_line_col();
        let target = line.saturating_add_signed(delta);
        let target = target.min(self.prompt_line_count().saturating_sub(1));
        self.prompt_cursor = self.byte_offset_for(target, col);
    }

    pub fn move_prompt_cursor_horizontal(&mut self, forward: bool) {
        let at = self.prompt_cursor.min(self.prompt.len());
        if forward {
            if let Some((idx, ch)) = self.prompt[at..].char_indices().next() {
                self.prompt_cursor = at + idx + ch.len_utf8();
            }
        } else if let Some((idx, _)) = self.prompt[..at].char_indices().next_back() {
            self.prompt_cursor = idx;
        }
    }

    /// Keep the cursor line inside the visible prompt window.
    pub fn clamp_prompt_scroll(&mut self, visible_rows: usize) {
        if visible_rows == 0 {
            return;
        }
        let (line, _) = self.prompt_cursor_line_col();
        if line < self.prompt_scroll {
            self.prompt_scroll = line;
        } else if line >= self.prompt_scroll + visible_rows {
            self.prompt_scroll = line + 1 - visible_rows;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor() -> AgentProfileEditor {
        AgentProfileEditor {
            personas: vec!["orquestrador".into(), "revisor".into()],
            harnesses: vec!["claude".into(), "codex".into()],
            ..Default::default()
        }
    }

    #[test]
    fn the_list_has_a_trailing_new_persona_row() {
        let editor = editor();

        assert_eq!(editor.list_len(), 3);
        assert!(!editor.on_new_row());
    }

    #[test]
    fn selection_wraps_through_the_new_row() {
        let mut editor = editor();

        editor.select_prev();

        assert_eq!(editor.selected, 2);
        assert!(editor.on_new_row());
    }

    #[test]
    fn typing_into_the_prompt_inserts_at_the_cursor() {
        let mut editor = editor();
        editor.set_focus(AgentEditorFocus::Prompt);

        editor.insert_str("linha um");
        editor.insert_char('\n');
        editor.insert_str("linha dois");

        assert_eq!(editor.prompt, "linha um\nlinha dois");
        assert_eq!(editor.prompt_line_count(), 2);
        assert!(editor.dirty);
    }

    #[test]
    fn a_newline_is_ignored_outside_the_prompt() {
        let mut editor = editor();
        editor.set_focus(AgentEditorFocus::Name);

        editor.insert_str("orq\nuestrador");

        assert_eq!(editor.name, "orquestrador");
    }

    #[test]
    fn backspace_removes_a_whole_multibyte_char() {
        let mut editor = editor();
        editor.set_focus(AgentEditorFocus::Prompt);
        editor.insert_str("coordenação");

        editor.backspace();
        assert_eq!(editor.prompt, "coordenaçã");
        // "ã" is two bytes; one backspace must remove the whole char.
        editor.backspace();
        assert_eq!(editor.prompt, "coordenaç");
    }

    #[test]
    fn vertical_movement_keeps_the_column_when_it_fits() {
        let mut editor = editor();
        editor.set_focus(AgentEditorFocus::Prompt);
        editor.insert_str("abcdef\nghijkl");
        // Cursor sits at end of line 2.
        editor.move_prompt_cursor_vertical(-1);

        let (line, col) = editor.prompt_cursor_line_col();
        assert_eq!((line, col), (0, 6));
    }

    #[test]
    fn vertical_movement_clamps_to_a_shorter_line() {
        let mut editor = editor();
        editor.set_focus(AgentEditorFocus::Prompt);
        editor.insert_str("ab\nlonga linha");
        editor.move_prompt_cursor_vertical(-1);

        let (line, col) = editor.prompt_cursor_line_col();
        assert_eq!(line, 0);
        assert_eq!(col, 2, "clamps to the end of the shorter line");
    }

    #[test]
    fn scroll_follows_the_cursor_line() {
        let mut editor = editor();
        editor.set_focus(AgentEditorFocus::Prompt);
        for index in 0..10 {
            editor.insert_str(&format!("linha {index}"));
            editor.insert_char('\n');
        }

        editor.clamp_prompt_scroll(4);

        let (line, _) = editor.prompt_cursor_line_col();
        assert!(line >= editor.prompt_scroll);
        assert!(line < editor.prompt_scroll + 4);
    }

    #[test]
    fn focus_cycles_through_every_field() {
        let mut editor = editor();

        let mut seen = vec![editor.focus()];
        for _ in 0..3 {
            editor.cycle_focus(true);
            seen.push(editor.focus());
        }

        assert_eq!(
            seen,
            vec![
                AgentEditorFocus::List,
                AgentEditorFocus::Name,
                AgentEditorFocus::Harness,
                AgentEditorFocus::Prompt
            ]
        );
    }

    #[test]
    fn harness_cycling_wraps_both_ways() {
        let mut editor = editor();

        editor.cycle_harness(false);
        assert_eq!(editor.harness_name(), Some("codex"));

        editor.cycle_harness(true);
        assert_eq!(editor.harness_name(), Some("claude"));
    }
}
