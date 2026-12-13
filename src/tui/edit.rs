use super::*;
use crossterm::terminal::{EnterAlternateScreen, enable_raw_mode};
use std::io::Write;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Default)]
pub struct Draft {
    pub answer: String,
    pub text: String,
    pub cursor: usize,
}

pub fn leave() {
    let _ = execute!(stdout(), DisableBracketedPaste);
    ratatui::restore();
}
impl Draft {
    pub fn message(&self) -> String {
        [self.answer.as_str(), self.text.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }
    pub fn insert(&mut self, s: &str) {
        self.text.insert_str(self.cursor, s);
        self.cursor += s.len();
    }
    pub fn key(&mut self, k: event::KeyCode) {
        let (before, after) = self.text.split_at(self.cursor);
        let prev = before.grapheme_indices(true).next_back().map_or(0, |p| p.0);
        let next = self.cursor + after.graphemes(true).next().map_or(0, str::len);
        let start = before.rfind('\n').map_or(0, |n| n + 1);
        let end = self.cursor + after.find('\n').unwrap_or(after.len());
        match k {
            Left => self.cursor = prev,
            Right => self.cursor = next,
            Home => self.cursor = start,
            End => self.cursor = end,
            Up | Down => {
                let col = self.text[start..self.cursor].graphemes(true).count();
                let line = if k == Up && start > 0 {
                    self.text[..start - 1].rfind('\n').map_or(0, |n| n + 1)
                } else if k == Down && end < self.text.len() {
                    end + 1
                } else {
                    return;
                };
                self.cursor = line
                    + self.text[line..]
                        .split('\n')
                        .next()
                        .unwrap()
                        .graphemes(true)
                        .take(col)
                        .map(str::len)
                        .sum::<usize>();
            }
            Backspace => {
                self.text.replace_range(prev..self.cursor, "");
                self.cursor = prev;
            }
            Delete => self.text.replace_range(self.cursor..next, ""),
            Enter => self.insert("\n"),
            Char(c) => self.insert(&c.to_string()),
            _ => {}
        }
    }
    pub fn editor(&mut self) -> Result<()> {
        let mut file = tempfile::NamedTempFile::new()?;
        file.write_all(self.text.as_bytes())?;
        leave();
        let result =
            std::process::Command::new(std::env::var_os("EDITOR").unwrap_or_else(|| "vi".into()))
                .arg(file.path())
                .status();
        resume(
            || {
                enable_raw_mode()?;
                execute!(stdout(), EnterAlternateScreen, EnableBracketedPaste)
            },
            leave,
        )?;
        if result?.success() {
            self.text = std::fs::read_to_string(file.path())?;
            self.cursor = self.text.len();
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct Reentry;
impl std::fmt::Display for Reentry {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Cannot restore editor session to TUI")
    }
}

fn resume(enter: impl FnOnce() -> std::io::Result<()>, restore: impl FnOnce()) -> Result<()> {
    if let Err(error) = enter() {
        restore();
        return Err(anyhow::Error::new(error).context(Reentry));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_reentry_restores_and_propagates() {
        let mut restored = false;
        let result = resume(
            || Err(std::io::Error::other("raw mode")),
            || restored = true,
        );
        assert!(result.unwrap_err().is::<Reentry>());
        assert!(restored);
    }
}
