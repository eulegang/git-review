use super::*;

impl Hunk<'_> {
    pub fn header(&self) -> &str {
        self.header
    }

    /// Resolve a selected change to a line on the new side of the diff.
    pub fn new_line_for_change(&self, change: usize) -> Option<usize> {
        let (index, _) = self
            .diff_locs
            .iter()
            .enumerate()
            .filter(|(_, loc)| loc.status.is_critical())
            .nth(change)?;

        // Removed lines have no new-side number. Prefer the line after the deletion,
        // or the line before it if the deletion is at the end of the file.
        self.diff_locs[index..]
            .iter()
            .chain(self.diff_locs[..index].iter().rev())
            .find(|loc| matches!(loc.status, LineStatus::Add | LineStatus::Context))
            .map(|loc| loc.line)
            .filter(|&line| line > 0)
    }

    pub fn critical(&self) -> usize {
        self.diff_locs
            .iter()
            .filter(|line| line.status.is_critical())
            .count()
    }
}

impl LineStatus {
    pub fn is_critical(&self) -> bool {
        matches!(self, LineStatus::Remove | LineStatus::Add)
    }
}

impl<'a> HunkLine<'a> {
    pub fn status(&self) -> LineStatus {
        self.diff_loc.status
    }

    pub fn content(&self) -> &'a str {
        match self.diff_loc.status {
            LineStatus::Add => self.entry.new.line(self.diff_loc.line),
            LineStatus::Remove => self.entry.old.line(self.diff_loc.line),
            LineStatus::Context => self.entry.new.line(self.diff_loc.line),
            LineStatus::Binary => "",
        }
    }

    pub fn highlight(&self) -> ratatui::text::Line<'static> {
        match self.diff_loc.status {
            LineStatus::Add => self.entry.new.highlight(self.diff_loc.line),
            LineStatus::Remove => self.entry.old.highlight(self.diff_loc.line),
            LineStatus::Context => self.entry.new.highlight(self.diff_loc.line),
            LineStatus::Binary => "".into(),
        }
    }
}
