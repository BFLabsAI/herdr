//! Persona editor popup.
//!
//! Everything about a persona is edited here — name, harness, and the
//! multi-line system prompt — so the user never has to leave the popup for an
//! external editor or a separate menu.

use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Clear, Paragraph},
    Frame,
};

use super::widgets::{
    action_button_row_rects, centered_popup_rect, render_action_button, render_panel_shell,
    ActionButtonSpec,
};
use crate::app::agent_profile_editor::AgentEditorFocus;
use crate::app::AppState;

pub(crate) const AGENT_EDITOR_WIDTH: u16 = 80;
pub(crate) const AGENT_EDITOR_HEIGHT: u16 = 22;
/// Width of the persona list column.
const LIST_WIDTH: u16 = 22;
/// Label of the trailing list row that starts a new persona.
pub(crate) const NEW_PERSONA_ROW: &str = "+ new persona";

pub(crate) fn agent_editor_popup_rect(area: Rect) -> Option<Rect> {
    centered_popup_rect(area, AGENT_EDITOR_WIDTH, AGENT_EDITOR_HEIGHT)
}

/// Layout of the popup's interactive regions, shared by render and mouse input
/// so a click always lands on what is drawn.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct AgentEditorLayout {
    pub list: Rect,
    pub name: Rect,
    pub harness: Rect,
    pub prompt: Rect,
    pub save: Rect,
    pub delete: Rect,
    pub close: Rect,
}

pub(crate) fn agent_editor_layout(area: Rect) -> Option<AgentEditorLayout> {
    let popup = agent_editor_popup_rect(area)?;
    let inner = Rect::new(
        popup.x + 1,
        popup.y + 1,
        popup.width.saturating_sub(2),
        popup.height.saturating_sub(2),
    );
    if inner.width < 30 || inner.height < 10 {
        return None;
    }

    // header, body, buttons
    let rows = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(4),
        Constraint::Length(2),
    ])
    .areas::<3>(inner);

    let columns = Layout::horizontal([Constraint::Length(LIST_WIDTH), Constraint::Min(20)])
        .areas::<2>(rows[1]);
    let list = columns[0];
    let form = Rect::new(
        columns[1].x + 1,
        columns[1].y,
        columns[1].width.saturating_sub(1),
        columns[1].height,
    );

    let form_rows = Layout::vertical([
        Constraint::Length(1), // name label
        Constraint::Length(1), // name value
        Constraint::Length(1), // harness label
        Constraint::Length(1), // harness value
        Constraint::Length(1), // prompt label
        Constraint::Min(2),    // prompt body
    ])
    .areas::<6>(form);

    let buttons = action_button_row_rects(
        rows[2],
        &[
            ActionButtonSpec {
                hint: None,
                label: "save",
            },
            ActionButtonSpec {
                hint: None,
                label: "delete",
            },
            ActionButtonSpec {
                hint: None,
                label: "close",
            },
        ],
        2,
        0,
    );

    Some(AgentEditorLayout {
        list,
        name: form_rows[1],
        harness: form_rows[3],
        prompt: form_rows[5],
        save: buttons.first().copied().unwrap_or_default(),
        delete: buttons.get(1).copied().unwrap_or_default(),
        close: buttons.get(2).copied().unwrap_or_default(),
    })
}

/// Rows the prompt box can show at once.
pub(crate) fn prompt_visible_rows(area: Rect) -> usize {
    agent_editor_layout(area)
        .map(|layout| layout.prompt.height as usize)
        .unwrap_or(0)
}

pub(super) fn render_agent_editor_overlay(app: &AppState, frame: &mut Frame, area: Rect) {
    let p = &app.palette;
    let editor = &app.agent_profile_editor;
    let Some(popup) = agent_editor_popup_rect(area) else {
        return;
    };
    let Some(layout) = agent_editor_layout(area) else {
        return;
    };

    super::dim_background(frame, area);
    frame.render_widget(Clear, popup);
    if render_panel_shell(frame, popup, p.accent, p.panel_bg).is_none() {
        return;
    }

    frame.render_widget(
        Paragraph::new(Line::from(vec![Span::styled(
            " personas",
            Style::default().fg(p.text).add_modifier(Modifier::BOLD),
        )])),
        Rect::new(popup.x + 1, popup.y + 1, popup.width.saturating_sub(2), 1),
    );

    render_list(app, frame, layout.list);
    render_fields(app, frame, &layout);
    render_buttons(app, frame, &layout);

    let footer_y = layout.prompt.y + layout.prompt.height;
    if footer_y < popup.y + popup.height.saturating_sub(1) {
        let hint = editor.status.clone().unwrap_or_else(|| {
            "tab: next field · enter: newline in prompt · ctrl+s: save · esc: close".to_string()
        });
        frame.render_widget(
            Paragraph::new(format!(" {hint}"))
                .style(Style::default().fg(p.overlay0).add_modifier(Modifier::DIM)),
            Rect::new(popup.x + 1, footer_y, popup.width.saturating_sub(2), 1),
        );
    }
}

fn render_list(app: &AppState, frame: &mut Frame, area: Rect) {
    let p = &app.palette;
    let editor = &app.agent_profile_editor;
    let focused = editor.focus() == AgentEditorFocus::List;

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            " agents",
            Style::default().fg(if focused { p.accent } else { p.overlay0 }),
        ))),
        Rect::new(area.x, area.y, area.width, 1),
    );

    let mut labels: Vec<String> = editor.personas.clone();
    labels.push(NEW_PERSONA_ROW.to_string());
    let body = Rect::new(
        area.x,
        area.y + 1,
        area.width,
        area.height.saturating_sub(1),
    );
    for (index, label) in labels.iter().enumerate() {
        if index as u16 >= body.height {
            break;
        }
        let selected = index == editor.selected;
        let style = if selected && focused {
            Style::default().fg(p.text).bg(p.surface_dim)
        } else if selected {
            Style::default().fg(p.text)
        } else {
            Style::default().fg(p.subtext0)
        };
        frame.render_widget(
            Paragraph::new(format!(" {label}")).style(style),
            Rect::new(body.x, body.y + index as u16, body.width, 1),
        );
    }
}

fn field_style(app: &AppState, focused: bool) -> Style {
    let p = &app.palette;
    if focused {
        Style::default().fg(p.text).bg(p.surface0)
    } else {
        Style::default().fg(p.subtext0)
    }
}

fn render_fields(app: &AppState, frame: &mut Frame, layout: &AgentEditorLayout) {
    let p = &app.palette;
    let editor = &app.agent_profile_editor;
    let label = |text: &str| {
        Paragraph::new(Line::from(Span::styled(
            text.to_string(),
            Style::default().fg(p.overlay0),
        )))
    };

    frame.render_widget(
        label("name"),
        Rect::new(layout.name.x, layout.name.y - 1, layout.name.width, 1),
    );
    let name_focused = editor.focus() == AgentEditorFocus::Name;
    let name_text = if name_focused {
        format!(" {}█", editor.name)
    } else {
        format!(" {}", editor.name)
    };
    frame.render_widget(
        Paragraph::new(name_text).style(field_style(app, name_focused)),
        layout.name,
    );

    frame.render_widget(
        label("harness"),
        Rect::new(
            layout.harness.x,
            layout.harness.y - 1,
            layout.harness.width,
            1,
        ),
    );
    let harness_focused = editor.focus() == AgentEditorFocus::Harness;
    let harness = editor.harness_name().unwrap_or("none");
    frame.render_widget(
        Paragraph::new(format!(" ‹ {harness} ›")).style(field_style(app, harness_focused)),
        layout.harness,
    );

    frame.render_widget(
        label("system prompt"),
        Rect::new(layout.prompt.x, layout.prompt.y - 1, layout.prompt.width, 1),
    );
    render_prompt(app, frame, layout.prompt);
}

fn render_prompt(app: &AppState, frame: &mut Frame, area: Rect) {
    let editor = &app.agent_profile_editor;
    let focused = editor.focus() == AgentEditorFocus::Prompt;
    let style = field_style(app, focused);
    let (cursor_line, cursor_col) = editor.prompt_cursor_line_col();

    let lines: Vec<&str> = editor.prompt.split('\n').collect();
    for row in 0..area.height {
        let index = editor.prompt_scroll + row as usize;
        let mut text = lines.get(index).copied().unwrap_or("").to_string();
        if focused && index == cursor_line {
            // Draw the caret inline so the user can see where typing lands.
            let byte = text
                .char_indices()
                .nth(cursor_col)
                .map(|(idx, _)| idx)
                .unwrap_or(text.len());
            text.insert(byte, '█');
        }
        frame.render_widget(
            Paragraph::new(format!(" {text}")).style(style),
            Rect::new(area.x, area.y + row, area.width, 1),
        );
    }
}

fn render_buttons(app: &AppState, frame: &mut Frame, layout: &AgentEditorLayout) {
    let p = &app.palette;
    let editor = &app.agent_profile_editor;
    let enabled = Style::default().fg(p.text).bg(p.surface0);
    let muted = Style::default().fg(p.overlay0).add_modifier(Modifier::DIM);

    render_action_button(frame, layout.save, None, "save", enabled);
    render_action_button(
        frame,
        layout.delete,
        None,
        "delete",
        if editor.editing.is_some() {
            enabled
        } else {
            muted
        },
    );
    render_action_button(frame, layout.close, None, "close", enabled);
}
