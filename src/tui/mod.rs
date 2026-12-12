use std::{
    collections::BTreeSet,
    io::{self, Write},
    path::Path,
    process::Command,
};

use crossterm::{
    cursor::Show,
    event::{DisableMouseCapture, EnableMouseCapture},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use diff::{Diff, DiffState};
use eyre::{Context, ContextCompat, Result};
use file_selector::FileSelector;
use filter_preview::FilterPreview;
use ratatui::{
    Terminal,
    backend::CrosstermBackend,
    layout::{Alignment, Position, Rect},
    widgets::{Paragraph, Widget},
};
use text_input::TextInput;

use action::Mode;

use crate::{
    eventing::{self, AppEvent},
    filter::{Filter, FilterType},
    model::{Delta, Entry, Hunk},
    syntax::Syntax,
};

pub mod action;
mod diff;
mod editor;
mod file_selector;
mod filter_preview;
mod input;
mod text_input;
pub mod theme;

pub use action::KeyBindings;
pub use theme::Theme;

#[derive(Debug)]
pub struct App {
    model: Delta,
    syntax: Syntax,
    selected_file: usize,
    selector_file: usize,
    mode: Mode,
    input_text: String,
    file_filter_type: FilterType,
    file_filter: Filter,
    invert: bool,
    line: usize,
    scroll: usize,
    diff_height: u16,
    hidden_hunks: Vec<BTreeSet<usize>>,
    center_line: bool,
    should_quit: bool,
    edit_requested: Option<editor::Location>,
    editor_error: Option<String>,
    theme: Theme,
    keybindings: KeyBindings,
    tab_width: usize,
}

impl App {
    pub fn new(
        model: Delta,
        syntax: Syntax,
        theme: Theme,
        keybindings: KeyBindings,
        tab_width: usize,
    ) -> Self {
        let len = model.len();

        Self {
            model,
            syntax,
            selected_file: 0,
            selector_file: 0,
            mode: Mode::Diff,
            input_text: String::new(),
            file_filter_type: FilterType::default(),
            file_filter: Filter::default(),
            invert: false,
            line: 0,
            scroll: 0,
            diff_height: 0,
            hidden_hunks: vec![BTreeSet::new(); len],
            center_line: false,
            should_quit: false,
            edit_requested: None,
            editor_error: None,
            theme,
            keybindings,
            tab_width,
        }
    }

    fn jump_to_selected_file(&mut self) {
        self.line = 0;
        self.scroll = 0;
    }

    fn entry_matches_file_filter(&self, entry: &Entry) -> bool {
        self.file_filter.accepts(&entry.path)
    }

    fn highlight_selected_file(&mut self) {
        if let Some(entry) = self.model.get_mut(self.selected_file) {
            self.syntax.highlight_entry(entry);
        }
    }

    fn half_page_lines(&self) -> u16 {
        (self.diff_height / 2).max(1)
    }

    fn current_file_line_count(&self) -> usize {
        self.model
            .get(self.selected_file)
            .map(|e| {
                e.hunks()
                    .enumerate()
                    .filter(|(index, _)| !self.hunk_is_hidden(*index))
                    .map(|(_, h)| h.critical())
                    .sum::<usize>()
            })
            .unwrap_or_default()
    }

    fn hunk_is_hidden(&self, hunk: usize) -> bool {
        self.hidden_hunks
            .get(self.selected_file)
            .is_some_and(|hidden| hidden.contains(&hunk))
    }

    fn current_hunk(&self) -> Option<usize> {
        self.current_change().map(|(index, _, _)| index)
    }

    fn current_change(&self) -> Option<(usize, Hunk<'_>, usize)> {
        let entry = self.model.get(self.selected_file)?;
        let mut offset = self.line;

        for (index, hunk) in entry.hunks().enumerate() {
            if self.hunk_is_hidden(index) {
                continue;
            }

            let line_count = hunk.critical();
            if offset < line_count {
                return Some((index, hunk, offset));
            }
            offset -= line_count;
        }

        None
    }

    fn editor_command(
        &self,
        workdir: Option<&Path>,
        location: editor::Location,
    ) -> Result<Option<Command>> {
        let Some(entry) = self.model.get(self.selected_file) else {
            return Ok(None);
        };
        let workdir = workdir.context("repository has no working tree")?;
        let line = match location {
            editor::Location::File => None,
            editor::Location::SelectedLine => self
                .current_change()
                .and_then(|(_, hunk, offset)| hunk.new_line_for_change(offset)),
        };
        editor::prepare(workdir, &entry.path, line).map(Some)
    }

    pub fn run(&mut self, workdir: Option<&Path>) -> Result<()> {
        let result = (|| {
            let mut stdout = io::stdout();
            enter_tui(&mut stdout)?;
            let backend = CrosstermBackend::new(stdout);
            let mut terminal = Terminal::new(backend).context("failed to initialize terminal")?;
            self.main_loop(&mut terminal, workdir)
        })();

        let cleanup = leave_tui(&mut io::stdout());
        result.and(cleanup)
    }

    fn main_loop(
        &mut self,
        terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
        workdir: Option<&Path>,
    ) -> Result<()> {
        let events = eventing::install();
        let mut input = input::InputThread::spawn()?;

        terminal.draw(|frame| render(frame, self))?;

        while !self.should_quit {
            let app_event = events.receiver().recv().context("event channel closed")?;
            tracing::trace!(?app_event, "Processing event");
            let action = match app_event {
                AppEvent::Key(key) => self.keybindings.action_for_key(self.mode, key),
                AppEvent::Mouse(mouse) => self.mode.action_for_mouse(mouse),
                AppEvent::Redraw => {
                    terminal.draw(|frame| render(frame, self))?;
                    continue;
                }
            };
            let Ok(action) = action else { continue };
            self.editor_error = None;
            self.execute(action);

            if let Some(location) = self.edit_requested.take() {
                match self.editor_command(workdir, location) {
                    Ok(Some(command)) => {
                        // Only the editor should read from the terminal while it is running.
                        input.close()?;
                        leave_tui(terminal.backend_mut())?;
                        let result = editor::open(command);
                        enter_tui(terminal.backend_mut())?;
                        terminal.clear()?;
                        input = input::InputThread::spawn()?;
                        self.editor_error = result.err().map(|err| format!("{err:#}"));
                    }
                    Ok(None) => {}
                    Err(err) => self.editor_error = Some(err.to_string()),
                }
            }

            terminal.draw(|frame| render(frame, self))?;
        }

        input.close()?;

        Ok(())
    }
}

fn enter_tui(output: &mut impl Write) -> Result<()> {
    enable_raw_mode().context("failed to enable raw terminal mode")?;
    execute!(output, EnterAlternateScreen, EnableMouseCapture)
        .context("failed to enter alternate screen")
}

fn leave_tui(output: &mut impl Write) -> Result<()> {
    let raw = disable_raw_mode().context("failed to disable raw terminal mode");
    let screen = execute!(output, DisableMouseCapture, LeaveAlternateScreen, Show)
        .context("failed to leave alternate screen");
    raw.and(screen)
}

fn render(frame: &mut ratatui::Frame<'_>, app: &mut App) {
    let area = frame.area();

    if app.model.len() == 0 {
        let warning = Paragraph::new("No changes to review")
            .alignment(Alignment::Center)
            .style(app.theme.warning);
        frame.render_widget(warning, area);
        return;
    }

    app.highlight_selected_file();

    let hidden_hunks = app
        .hidden_hunks
        .get(app.selected_file)
        .map(|hidden| hidden.iter().copied().collect::<Vec<_>>())
        .unwrap_or_default();

    let current_entry = app.model.get(app.selected_file);
    let diff = Diff {
        path: current_entry.map(|entry| entry.path.as_path()),
        delta: &app.model,
        selected_entry: app.selected_file,

        hidden_hunks: &hidden_hunks,
        theme: &app.theme,
        tab_width: app.tab_width,
    };

    app.diff_height = diff.content_height(area.height);
    let mut state = DiffState {
        line: app.line,
        scroll: app.scroll,
        center_line: app.center_line,
    };
    frame.render_stateful_widget(diff, area, &mut state);
    app.line = state.line;
    app.scroll = state.scroll;
    app.center_line = state.center_line;

    if app.mode == Mode::FileSelector {
        let selector = FileSelector {
            delta: &app.model,
            file_filter: &app.file_filter,
            theme: &app.theme,
        };
        frame.render_stateful_widget(selector, area, &mut app.selector_file);
    }

    if app.mode == Mode::TextInput {
        // Preview the draft filter without changing the committed filter or selection.
        let preview = Filter::try_from((app.file_filter_type, app.input_text.clone(), app.invert));
        let preview = FilterPreview {
            delta: &app.model,
            filter: preview.as_ref().ok(),
        };
        frame.render_widget(preview, area);

        let input = TextInput {
            text: &app.input_text,
            filter_type: &app.file_filter_type,
            invert: app.invert,
            theme: &app.theme,
        };
        input.render(area, frame.buffer_mut());

        let input_area = text_input::input_rect(area);
        let cursor_x = input_area.x
            + 1
            + app
                .input_text
                .chars()
                .count()
                .min(input_area.width.saturating_sub(2) as usize) as u16;
        frame.set_cursor_position(Position::new(cursor_x, input_area.y + 1));
    }

    if let Some(error) = &app.editor_error
        && area.height > 0
    {
        let row = Rect::new(area.x, area.bottom() - 1, area.width, 1);
        frame.render_widget(Paragraph::new(error.as_str()).style(app.theme.warning), row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::TestFixture;
    use action::Intent;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::{backend::TestBackend, style::Color};

    #[test]
    fn half_page_keys_follow_diff_height_and_clamp_to_file() {
        let lines = (0..30)
            .map(|_| (crate::model::LineStatus::Add, "+line".into()))
            .collect();
        let mut app = App::new(
            Delta::from_test_hunks(vec![("@@", lines)]),
            Syntax::fixture(),
            Theme::fixture(),
            KeyBindings::fixture(),
            4,
        );
        let press = |app: &mut App, ch| {
            let event = KeyEvent::new(KeyCode::Char(ch), KeyModifiers::SHIFT);
            let intent = app.keybindings.action_for_key(Mode::Diff, event).unwrap();
            app.execute(intent);
        };

        let mut terminal = Terminal::new(TestBackend::new(100, 13)).unwrap();
        terminal.draw(|frame| render(frame, &mut app)).unwrap();
        press(&mut app, 'D');
        assert_eq!(app.line, 6);

        terminal.backend_mut().resize(100, 9);
        terminal.draw(|frame| render(frame, &mut app)).unwrap();
        press(&mut app, 'U');
        assert_eq!(app.line, 2);
        press(&mut app, 'U');
        assert_eq!(app.line, 0);

        app.line = 28;
        press(&mut app, 'D');
        assert_eq!(app.line, 29);
    }

    #[test]
    fn editor_keys_only_apply_in_diff_mode() {
        let mut builder = action::builder::Builder::default();
        builder.load_defaults().unwrap();
        let bindings = builder.build();
        for (ch, modifiers, intent) in [
            ('e', KeyModifiers::NONE, Intent::OpenEditor),
            ('E', KeyModifiers::SHIFT, Intent::OpenEditorAtLine),
        ] {
            let key = KeyEvent::new(KeyCode::Char(ch), modifiers);
            assert_eq!(bindings.action_for_key(Mode::Diff, key).unwrap(), intent);
            assert!(bindings.action_for_key(Mode::FileSelector, key).is_err());
            assert_eq!(
                bindings.action_for_key(Mode::TextInput, key).unwrap(),
                Intent::InputChar(ch)
            );
        }
    }

    #[test]
    fn editor_line_uses_visible_changes_and_new_side_line_numbers() {
        use crate::model::LineStatus::{Add, Context, Remove};

        let model = Delta::from_test_hunks(vec![
            ("first", vec![(Add, "hidden".into())]),
            (
                "second",
                vec![
                    (Remove, "old".into()),
                    (Add, "new".into()),
                    (Context, "last surviving line".into()),
                    (Remove, "deleted at EOF".into()),
                ],
            ),
        ]);
        let mut app = App::new(
            model,
            Syntax::fixture(),
            Theme::fixture(),
            KeyBindings::fixture(),
            4,
        );
        let workdir = tempfile::tempdir().unwrap();
        std::fs::write(
            workdir.path().join("test.rs"),
            "hidden\nnew\nlast surviving line\n",
        )
        .unwrap();
        app.hidden_hunks[0].insert(0);

        for (selection, expected) in [(0, "+2"), (1, "+2"), (2, "+3")] {
            app.line = selection;
            let command = app
                .editor_command(Some(workdir.path()), editor::Location::SelectedLine)
                .unwrap()
                .unwrap();
            assert_eq!(command.get_args().nth(3).unwrap(), expected);
        }
        let command = app
            .editor_command(Some(workdir.path()), editor::Location::File)
            .unwrap()
            .unwrap();
        assert_eq!(command.get_args().len(), 4);
    }

    #[test]
    fn input_previews_filter_without_committing_it() {
        let mut model = Delta::from_test_hunks(vec![]);
        model.entries[0].path = "alpha.rs".into();
        let mut other = Delta::from_test_hunks(vec![]).entries.remove(0);
        other.path = "beta.rs".into();
        model.entries.push(other);

        let mut app = App::new(
            model,
            Syntax::fixture(),
            Theme::fixture(),
            KeyBindings::fixture(),
            4,
        );
        app.execute(Intent::OpenTextInput);
        for ch in "*beta*".chars() {
            app.execute(Intent::InputChar(ch));
        }

        let mut terminal = Terminal::new(TestBackend::new(100, 38)).unwrap();
        terminal.draw(|frame| render(frame, &mut app)).unwrap();
        let buf = terminal.backend().buffer();
        let row = |y| (0..100).map(|x| buf[(x, y)].symbol()).collect::<String>();
        assert!(row(7).contains("alpha.rs"));
        assert!(row(8).contains("beta.rs"));
        let alpha_x = row(7).find("alpha.rs").unwrap() as u16;
        assert_eq!(buf[(alpha_x, 7)].fg, Color::DarkGray);
        assert!(row(3).contains("*beta*"));
        assert_eq!(app.file_filter.repr(), "");
        assert_eq!(app.selected_file, 0);

        app.execute(Intent::CloseTextInput);
        assert_eq!(app.file_filter.repr(), "");
    }

    #[test]
    fn invalid_input_still_renders_preview() {
        let model = Delta::from_test_hunks(vec![]);
        let mut app = App::new(
            model,
            Syntax::fixture(),
            Theme::fixture(),
            KeyBindings::fixture(),
            4,
        );
        app.execute(Intent::OpenTextInput);
        app.execute(Intent::CycleInputMode);
        app.execute(Intent::InputChar('['));
        let mut terminal = Terminal::new(TestBackend::new(100, 38)).unwrap();
        terminal.draw(|frame| render(frame, &mut app)).unwrap();
        let buf = terminal.backend().buffer();
        let text = (0..100).map(|x| buf[(x, 6)].symbol()).collect::<String>();
        assert!(text.contains("Invalid filter"));
        assert_eq!(app.file_filter.repr(), "");
    }
}

#[cfg(test)]
pub(crate) fn render_stateful<W, S>(widget: W, mut state: S) -> ratatui::buffer::Buffer
where
    W: ratatui::widgets::StatefulWidget<State = S>,
{
    let area = ratatui::layout::Rect::new(0, 0, 167, 38);
    let mut buf = ratatui::buffer::Buffer::empty(area);

    ratatui::widgets::StatefulWidget::render(widget, area, &mut buf, &mut state);

    buf
}
