use super::Ui;
use super::app::App;
use super::theme::panel;
use crate::analysis::finalize_session;
use crate::model::{BlockCategory, hash_str, truncate_str};
use crate::proxy_edits::ToolTarget;
use crate::tokenizer::count_tokens;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::widgets::{Clear, Paragraph};
use std::sync::Arc;
use unicode_width::UnicodeWidthStr;

const REMOVED_OUTPUT: &str = "[output removed]";

enum Destination {
    Snapshot { turn: usize, block: usize },
    Proxy(ToolTarget),
}

pub struct BlockEditor {
    destination: Destination,
    label: String,
    removing: bool,
    text: String,
    cursor: usize, // UTF-8 byte boundary
}

impl App {
    /// Nothing went wrong, so `next` doesn't let this push the key hints away.
    fn refuse_edit(&mut self, why: &str, short: &str) {
        match self.ui {
            Ui::Classic => self.notify_error(why),
            Ui::Next => self.notify(short),
        }
    }

    pub fn open_editor(&mut self, removing: bool) {
        self.search_input_active = false;
        let session = Arc::clone(&self.session);
        let Some(block) = self
            .selected_block()
            .and_then(|i| session.turns.get(self.active_turn_idx)?.blocks.get(i))
        else {
            return;
        };
        let (destination, text) = if let Some(edits) = &self.proxy_edits
            && self.live_label.is_some()
        {
            let Some(target) = &block.live_target else {
                self.refuse_edit(
                    "Only text tool results can be edited live",
                    "Only tool results can change",
                );
                return;
            };
            let text = edits
                .replacement(target)
                .unwrap_or_else(|| target.original.to_string());
            (Destination::Proxy(target.clone()), text)
        } else {
            if self.live_label.is_some() {
                self.refuse_edit(
                    "Not editable in watch mode; use `cviz <file>`",
                    "Read-only while watching",
                );
                return;
            }
            if !removing
                && !matches!(
                    block.category,
                    BlockCategory::System
                        | BlockCategory::User
                        | BlockCategory::Assistant
                        | BlockCategory::ToolResult
                )
            {
                let why = "Not editable; x removes it";
                self.refuse_edit(why, why);
                return;
            }
            (
                Destination::Snapshot {
                    turn: self.active_turn_idx,
                    block: block.index,
                },
                block.content.to_string(),
            )
        };
        self.editor = Some(BlockEditor {
            destination,
            label: format!(
                "T{} #{} · {}",
                self.active_turn_idx + 1,
                block.index + 1,
                truncate_str(&block.label, 48)
            ),
            removing,
            text,
            cursor: 0,
        });
    }

    pub fn editor_key(&mut self, key: KeyEvent) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => self.editor = None,
            KeyCode::Enter if editor.removing => self.commit_editor(),
            KeyCode::Char('s') if ctrl && !editor.removing => self.commit_editor(),
            _ if editor.removing => {}
            KeyCode::Char('u') if ctrl => {
                editor.text.clear();
                editor.cursor = 0;
            }
            KeyCode::Char('r') if ctrl => {
                if let Destination::Proxy(target) = &editor.destination {
                    editor.text = target.original.to_string();
                    editor.cursor = 0;
                }
            }
            KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
                editor.text.insert(editor.cursor, c);
                editor.cursor += c.len_utf8();
            }
            KeyCode::Enter => editor.insert("\n"),
            KeyCode::Home => editor.cursor = editor.line_start(),
            KeyCode::End => editor.cursor = editor.line_end(),
            KeyCode::Left | KeyCode::Backspace => {
                if let Some((before, _)) = editor.text[..editor.cursor].char_indices().next_back() {
                    if key.code == KeyCode::Backspace {
                        editor.text.drain(before..editor.cursor);
                    }
                    editor.cursor = before;
                }
            }
            KeyCode::Right | KeyCode::Delete => {
                if let Some(c) = editor.text[editor.cursor..].chars().next() {
                    if key.code == KeyCode::Delete {
                        editor.text.remove(editor.cursor);
                    } else {
                        editor.cursor += c.len_utf8();
                    }
                }
            }
            KeyCode::Up | KeyCode::Down => editor.move_line(key.code == KeyCode::Down),
            _ => {}
        }
    }

    fn commit_editor(&mut self) {
        let Some(editor) = self.editor.take() else {
            return;
        };
        match editor.destination {
            Destination::Proxy(target) => {
                // A text part must still contain a valid tool response after clearing.
                let cleared =
                    editor.text.trim().is_empty() && editor.text != target.original.as_ref();
                let text = if editor.removing || cleared {
                    REMOVED_OUTPUT.into()
                } else {
                    editor.text
                };
                if let Some(edits) = &self.proxy_edits {
                    edits.set(target, text);
                    self.notify("Saved for matching future requests");
                }
            }
            Destination::Snapshot { turn, block } => {
                let session = Arc::make_mut(&mut self.session);
                let turn_data = &mut session.turns[turn];
                if editor.removing {
                    turn_data.blocks.remove(block);
                } else {
                    let b = &mut turn_data.blocks[block];
                    if *b.content == *editor.text {
                        return;
                    }
                    b.content = editor.text.into();
                    b.chars = b.content.chars().count();
                    b.content_hash = hash_str(&b.content);
                    b.id = format!("{:016x}", b.content_hash);
                    b.tokens = count_tokens(
                        &b.content,
                        turn_data.model.as_deref().unwrap_or(&session.model),
                    );
                    if matches!(
                        b.category,
                        BlockCategory::User | BlockCategory::Assistant | BlockCategory::System
                    ) {
                        b.label = format!("{}: {}", b.role, truncate_str(b.content.trim(), 52));
                    }
                }
                turn_data.usage = None;
                turn_data.size_hint = None;
                turn_data.raw_request_bytes = None;
                finalize_session(session);
                self.session_changed();
                self.edited_turns.insert(turn);
                let old_selection = self.inspector_selected;
                self.set_turn(turn);
                let view = self.inspector_view();
                let row = view.rows.iter().position(|r| r.block == block);
                self.inspector_selected =
                    row.unwrap_or(old_selection.min(view.rows.len().saturating_sub(1)));
                self.notify(format!("Edited turn {} in memory", turn + 1));
            }
        }
    }
}

impl BlockEditor {
    pub fn insert(&mut self, text: &str) {
        if !self.removing {
            self.text.insert_str(self.cursor, text);
            self.cursor += text.len();
        }
    }

    fn line_start(&self) -> usize {
        self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self) -> usize {
        self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |i| self.cursor + i)
    }

    fn move_line(&mut self, down: bool) {
        let start = self.line_start();
        let column = self.text[start..self.cursor].chars().count();
        let next = if down {
            let end = self.line_end();
            if end == self.text.len() {
                return;
            }
            end + 1
        } else {
            if start == 0 {
                return;
            }
            self.text[..start - 1].rfind('\n').map_or(0, |i| i + 1)
        };
        let line = self.text[next..].split('\n').next().unwrap_or("");
        self.cursor = next
            + line
                .char_indices()
                .nth(column)
                .map_or(line.len(), |(i, _)| i);
    }

    /// Keys and what they do.
    pub fn hints(&self) -> &'static [(&'static str, &'static str)] {
        match (self.removing, &self.destination) {
            (true, _) => &[("Enter", "confirm"), ("Esc", "cancel")],
            (false, Destination::Snapshot { .. }) => {
                &[("Ctrl-s", "save"), ("Esc", "cancel"), ("Ctrl-u", "clear")]
            }
            (false, Destination::Proxy(_)) => &[
                ("Ctrl-s", "save"),
                ("Esc", "cancel"),
                ("Ctrl-u", "clear"),
                ("Ctrl-r", "restore original"),
            ],
        }
    }

    pub fn draw(&self, frame: &mut Frame, area: Rect) {
        frame.render_widget(Clear, area);
        let live = matches!(self.destination, Destination::Proxy(_));
        let action = match (self.removing, live) {
            (true, true) => "Clear tool output in future matching requests",
            (true, false) => "Remove block from this in-memory turn",
            (false, true) => "Edit tool output for future matching requests",
            (false, false) => "Edit block in this in-memory turn",
        };
        let block = panel(action, true);
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let [title, body] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
        frame.render_widget(Paragraph::new(self.label.as_str()), title);
        let before = &self.text[..self.cursor];
        let row = before.bytes().filter(|&b| b == b'\n').count();
        let col = before[self.line_start()..].width();
        let y = row.min(body.height.saturating_sub(1) as usize);
        let x = col.min(body.width.saturating_sub(1) as usize);
        let lines: Vec<_> = self
            .text
            .split('\n')
            .skip(row - y)
            .take(body.height as usize)
            .map(ratatui::text::Line::from)
            .collect();
        frame.render_widget(
            Paragraph::new(lines).scroll((0, (col - x).min(u16::MAX as usize) as u16)),
            body,
        );
        if !self.removing && !body.is_empty() {
            frame.set_cursor_position((body.x + x as u16, body.y + y as u16));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parsers::{InputFormat, parse_bytes};
    use crate::tui::{app::ActiveTab, handle_key};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn key(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
        handle_key(app, KeyEvent::new(code, modifiers));
    }

    #[test]
    fn editing_filtered_block_and_confirming_removal_rebuilds_snapshot() {
        let raw = br#"{"messages":[{"role":"user","content":"keep"},{"role":"assistant","content":"replace me"}]}"#;
        let session = parse_bytes(raw, "test", None, InputFormat::OpenAi).unwrap();
        let mut app = App::new(session, None, None);
        app.tab = ActiveTab::Inspector;
        app.inspector_search = "replace".into();
        key(&mut app, KeyCode::Char('e'), KeyModifiers::NONE);
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        term.draw(|f| crate::tui::ui::draw(f, &mut app)).unwrap();
        key(&mut app, KeyCode::Char('u'), KeyModifiers::CONTROL);
        app.editor.as_mut().unwrap().insert("é界\nline");
        key(&mut app, KeyCode::Home, KeyModifiers::NONE);
        key(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
        key(&mut app, KeyCode::Left, KeyModifiers::NONE);
        key(&mut app, KeyCode::Delete, KeyModifiers::NONE);
        key(&mut app, KeyCode::Char('s'), KeyModifiers::CONTROL);
        let turn = app.current_turn().unwrap();
        assert_eq!(turn.blocks[0].content, "keep");
        assert_eq!(turn.blocks[1].content, "éline");
        assert_eq!(turn.blocks[1].chars, 5);
        assert_eq!(turn.blocks[1].content_hash, hash_str("éline"));
        assert_eq!(
            turn.total_tokens,
            turn.blocks.iter().map(|b| b.tokens).sum::<usize>()
        );
        app.inspector_search = "éline".into();
        key(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(app.current_turn().unwrap().blocks.len(), 2);
        key(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        let turn = app.current_turn().unwrap();
        assert_eq!(turn.blocks.len(), 1);
        assert_eq!(turn.total_tokens, turn.blocks[0].tokens);
    }
}
