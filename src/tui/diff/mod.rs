use std::path::Path;

use ratatui::{
    layout::Rect,
    style::Style,
    text::{Line, Span, Text},
    widgets::{StatefulWidget, Widget},
};

use crate::{
    model::{Delta, HunkLine, LineStatus},
    tui::Theme,
};

mod window;

#[cfg(test)]
mod unit;

pub struct Diff<'a> {
    pub path: Option<&'a Path>,
    pub selected_entry: usize,

    pub delta: &'a Delta,
    pub hidden_hunks: &'a [usize],

    pub theme: &'a Theme,
    pub tab_width: usize,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DiffState {
    pub line: usize,
    pub scroll: usize,
    pub center_line: bool,
}

impl Diff<'_> {
    pub(super) fn content_height(&self, height: u16) -> u16 {
        height.saturating_sub(u16::from(self.path.is_some()))
    }

    fn effective_bounds(&self, area: Rect) -> Rect {
        let mut len = 0u16;

        let Some(entry) = self.delta.get(self.selected_entry) else {
            return area;
        };

        for hunk in entry.hunks() {
            for line in hunk.lines() {
                len = len.max(expand_tabs(line.content(), self.tab_width).chars().count() as u16);
            }
        }
        let pad = area.width.saturating_sub(len) / 2;

        ratatui::prelude::Rect {
            x: area.x + pad,
            width: area.width - pad,
            ..area
        }
    }

    fn rebalance_state(&self, area: Rect, state: &mut DiffState) {
        let Some(entry) = self.delta.get(self.selected_entry) else {
            return;
        };

        let mut critical_line = 0;
        let mut visual_line = 0;

        let mut selected = None::<usize>;
        for (hunk_index, hunk) in entry.hunks().enumerate() {
            if self.hidden_hunks.contains(&hunk_index) {
                continue;
            }

            visual_line += 1; // hunk header

            for line in hunk.lines() {
                if line.status().is_critical() {
                    if critical_line == state.line {
                        selected.get_or_insert(visual_line);
                    }

                    critical_line += 1;
                }

                visual_line += 1;
            }
        }

        let visible_height = area.height as usize;
        if let Some(selected) = selected {
            if state.center_line {
                state.scroll = selected.saturating_sub(visible_height / 2);
            } else if selected < state.scroll {
                state.scroll = selected;
            } else if selected >= state.scroll.saturating_add(visible_height) {
                state.scroll = selected.saturating_sub(visible_height.saturating_sub(1));
            }
        }

        state.center_line = false;
    }

    fn style_for(&self, line: &HunkLine, selected: bool) -> Style {
        let mut style = match line.status() {
            LineStatus::Add => Style::default().bg(self.theme.added_bg),
            LineStatus::Remove => Style::default().bg(self.theme.removed_bg),
            LineStatus::Context => Style::default(),
            LineStatus::Binary => Style::default().bg(self.theme.binary_bg),
        };

        if selected {
            let selected_bg = match line.status() {
                LineStatus::Add => self.theme.selected_added_bg,
                LineStatus::Remove => self.theme.selected_removed_bg,
                _ => None,
            };

            if let Some(color) = selected_bg {
                style = style.bg(color);
            }

            let selected_fg = match line.status() {
                LineStatus::Add => self.theme.selected_added_fg,
                LineStatus::Remove => self.theme.selected_removed_fg,
                _ => None,
            };

            if let Some(color) = selected_fg {
                style = style.fg(color);
            }

            style = style.add_modifier(self.theme.selected_modifier);
        }

        style
    }
}

fn expand_tabs(content: &str, width: usize) -> String {
    content.replace('\t', &" ".repeat(width))
}

fn expand_line(line: Line<'static>, width: usize) -> Line<'static> {
    let mut expanded = Line::default();
    for span in line.spans {
        expanded.push_span(Span::styled(expand_tabs(&span.content, width), span.style));
    }
    expanded
}

impl<'a> StatefulWidget for Diff<'a> {
    type State = DiffState;

    fn render(
        self,
        area: ratatui::prelude::Rect,
        buf: &mut ratatui::prelude::Buffer,
        state: &mut Self::State,
    ) {
        tracing::trace!("rendering diff");

        let Some(entry) = self.delta.get(self.selected_entry) else {
            return;
        };

        let path_height = u16::from(self.path.is_some());
        let diff_area = Rect {
            y: area.y.saturating_add(path_height),
            height: self.content_height(area.height),
            ..area
        };
        if diff_area.height == 0 {
            return;
        }

        let render_area = self.effective_bounds(diff_area);
        if let Some(path) = self.path {
            Span::styled(path.display().to_string(), self.theme.hunk_header).render(
                Rect {
                    y: area.y,
                    height: 1,
                    ..render_area
                },
                buf,
            );
        }

        self.rebalance_state(diff_area, state);

        let header_style = self.theme.hunk_header;

        let mut text: Text = Text::default();

        {
            let mut window = window::Window::new(state.scroll, diff_area.height as usize);
            let mut j = 0usize;
            let mut crit = 0;

            'draw: for (i, hunk) in entry.hunks().enumerate() {
                if self.hidden_hunks.contains(&i) {
                    continue;
                }

                if window.visible() {
                    text.push_line(Span::styled(hunk.header().to_string(), header_style));
                    j += 1;
                }
                window.inc();

                for line in hunk.lines() {
                    let style =
                        self.style_for(&line, line.status().is_critical() && crit == state.line);

                    if window.visible() {
                        buf.set_style(
                            ratatui::prelude::Rect {
                                y: diff_area.y + j as u16,
                                height: 1,
                                ..diff_area
                            },
                            style,
                        );
                        text.push_line(expand_line(line.highlight(), self.tab_width));
                        j += 1;
                    }

                    window.inc();

                    if window.fused() {
                        break 'draw;
                    }

                    if line.status().is_critical() {
                        crit += 1;
                    }
                }
            }

            text.render(render_area, buf);
        }
    }
}
