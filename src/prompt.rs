#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    pub prefix: char,
    pub buffer: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptKey {
    Char(char),
    Enter,
    Esc,
    Backspace,
    Tab,
    BackTab,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptEdit {
    Submit,
    Cancel,
    Edited,
    Ignored,
}

impl Prompt {
    pub fn new(prefix: char) -> Prompt {
        Prompt {
            prefix,
            buffer: String::new(),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.buffer
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    pub fn clear(&mut self) {
        self.buffer.clear();
    }

    pub fn push(&mut self, c: char) {
        self.buffer.push(c);
    }

    pub fn backspace(&mut self) {
        self.buffer.pop();
    }

    pub fn take(&mut self) -> String {
        std::mem::take(&mut self.buffer)
    }

    pub fn handle_key(&mut self, key: PromptKey, ascii_only: bool) -> PromptEdit {
        match key {
            PromptKey::Char(c) => {
                let printable = !c.is_control();
                let allowed = if ascii_only {
                    c.is_ascii_graphic() || c == ' '
                } else {
                    printable
                };
                if printable && allowed {
                    self.push(c);
                    PromptEdit::Edited
                } else {
                    PromptEdit::Ignored
                }
            }
            PromptKey::Backspace => {
                self.backspace();
                PromptEdit::Edited
            }
            PromptKey::Enter => PromptEdit::Submit,
            PromptKey::Esc => PromptEdit::Cancel,
            PromptKey::Tab | PromptKey::BackTab | PromptKey::Other => PromptEdit::Ignored,
        }
    }
}

impl PartialEq<&str> for Prompt {
    fn eq(&self, other: &&str) -> bool {
        self.buffer == *other
    }
}

pub fn format_prompt_line(prefix: char, buffer: &str, host_cols: usize) -> String {
    if host_cols == 0 {
        return String::new();
    }
    let prefix_chars = 1;
    if host_cols <= prefix_chars {
        return prefix.to_string().chars().take(host_cols).collect();
    }
    let available = host_cols - prefix_chars;
    let count = buffer.chars().count();
    let mut out = String::new();
    out.push(prefix);
    if count <= available {
        out.push_str(buffer);
    } else {
        let skip = count - available;
        out.extend(buffer.chars().skip(skip));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_editing_behavior() {
        let mut prompt = Prompt::new(':');
        assert_eq!(prompt.handle_key(PromptKey::Char('a'), true), PromptEdit::Edited);
        assert_eq!(prompt.handle_key(PromptKey::Char('\u{4e2d}'), true), PromptEdit::Ignored);
        assert_eq!(prompt.handle_key(PromptKey::Char(' '), true), PromptEdit::Edited);
        assert_eq!(prompt.as_str(), "a ");
        assert_eq!(prompt.handle_key(PromptKey::Backspace, true), PromptEdit::Edited);
        assert_eq!(prompt.as_str(), "a");
        assert_eq!(prompt.handle_key(PromptKey::Enter, true), PromptEdit::Submit);
        assert_eq!(prompt.handle_key(PromptKey::Esc, true), PromptEdit::Cancel);
        assert_eq!(prompt.handle_key(PromptKey::Tab, true), PromptEdit::Ignored);
        assert_eq!(prompt.handle_key(PromptKey::BackTab, true), PromptEdit::Ignored);

        let mut search = Prompt::new('/');
        assert_eq!(
            search.handle_key(PromptKey::Char('\u{4e2d}'), false),
            PromptEdit::Edited
        );
        assert_eq!(search.as_str(), "\u{4e2d}");
        assert_eq!(search.take(), "\u{4e2d}");
        assert!(search.is_empty());
    }

    #[test]
    fn long_prompt_keeps_tail_visible() {
        let line = format_prompt_line(':', "abcdefghij", 6);
        assert_eq!(line, ":fghij");
        assert_eq!(format_prompt_line('/', "abc", 10), "/abc");
        assert_eq!(format_prompt_line(':', "", 1), ":");
        assert_eq!(format_prompt_line(':', "abc", 0), "");
        assert_eq!(format_prompt_line(':', "abcdef", 4), ":def");
    }
}
