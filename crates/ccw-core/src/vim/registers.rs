//! Vim register store supporting unnamed (`"`), yank (`0`), numbered (`1`–`9`),
//! small-delete (`-`), named (`a`–`z` / `A`–`Z` append), black-hole (`_`),
//! and macOS system clipboard (`+` / `*`) registers.

use std::collections::HashMap;

/// How register text should be pasted when put with `p` or `P`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum RegisterKind {
    #[default]
    Charwise,
    Linewise,
    Blockwise,
}

/// Content stored inside a Vim register.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RegisterContent {
    pub text: String,
    pub kind: RegisterKind,
    /// For `Blockwise`, each entry corresponds to one row of the rectangular block.
    pub block_lines: Vec<String>,
}

impl RegisterContent {
    pub fn charwise(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            kind: RegisterKind::Charwise,
            block_lines: Vec::new(),
        }
    }

    pub fn linewise(text: impl Into<String>) -> Self {
        let mut s = text.into();
        if !s.ends_with('\n') {
            s.push('\n');
        }
        Self {
            text: s,
            kind: RegisterKind::Linewise,
            block_lines: Vec::new(),
        }
    }

    pub fn blockwise(lines: Vec<String>) -> Self {
        let text = lines.join("\n");
        Self {
            text,
            kind: RegisterKind::Blockwise,
            block_lines: lines,
        }
    }

    pub fn is_empty(&self) -> bool {
        match self.kind {
            RegisterKind::Blockwise => self.block_lines.is_empty(),
            _ => self.text.is_empty(),
        }
    }

    fn append(&mut self, other: &RegisterContent) {
        match (&self.kind, &other.kind) {
            (RegisterKind::Linewise, _) | (_, RegisterKind::Linewise) => {
                if !self.text.is_empty() && !self.text.ends_with('\n') {
                    self.text.push('\n');
                }
                self.text.push_str(&other.text);
                if !self.text.ends_with('\n') {
                    self.text.push('\n');
                }
                self.kind = RegisterKind::Linewise;
                self.block_lines.clear();
            }
            (RegisterKind::Blockwise, RegisterKind::Blockwise) => {
                self.block_lines.extend(other.block_lines.iter().cloned());
                self.text = self.block_lines.join("\n");
            }
            _ => {
                self.text.push_str(&other.text);
                self.kind = RegisterKind::Charwise;
                self.block_lines.clear();
            }
        }
    }
}

/// Returns `true` if `ch` is a valid Vim register specifier after `"`.
pub fn is_valid_register(ch: char) -> bool {
    matches!(
        ch,
        '"' | '_' | '+' | '*' | '-' | '0'..='9' | 'a'..='z' | 'A'..='Z'
    )
}

/// Complete Vim register table.
#[derive(Debug, Clone)]
pub struct RegisterStore {
    unnamed: RegisterContent,
    yank: RegisterContent,
    numbered: [RegisterContent; 9], // indices 0..9 map to registers '1'..'9'
    small_delete: RegisterContent,
    named: HashMap<char, RegisterContent>,
    clipboard_mirror: RegisterContent,
    /// When true (Vim `clipboard=unnamedplus`), unnamed (`"` / `None`) yanks, deletes,
    /// and puts sync natively with the macOS system clipboard (`+`).
    pub sync_system_clipboard: bool,
}

impl Default for RegisterStore {
    fn default() -> Self {
        Self {
            unnamed: RegisterContent::default(),
            yank: RegisterContent::default(),
            numbered: std::array::from_fn(|_| RegisterContent::default()),
            small_delete: RegisterContent::default(),
            named: HashMap::new(),
            clipboard_mirror: RegisterContent::default(),
            sync_system_clipboard: true,
        }
    }
}

impl RegisterStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a yank into the requested register (or unnamed + `0` by default).
    /// Returns `Some(text)` when the system clipboard (`+` or `*`) should be updated.
    pub fn write_yank(&mut self, reg: Option<char>, content: RegisterContent) -> Option<String> {
        if reg == Some('_') {
            return None;
        }
        let mut clipboard_write = None;
        match reg {
            None | Some('"') => {
                if self.sync_system_clipboard {
                    clipboard_write = Some(content.text.clone());
                    self.clipboard_mirror = content.clone();
                }
                self.unnamed = content.clone();
                self.yank = content;
            }
            Some('+' | '*') => {
                clipboard_write = Some(content.text.clone());
                self.clipboard_mirror = content.clone();
                self.unnamed = content.clone();
                self.yank = content;
            }
            Some(c @ 'a'..='z') => {
                self.named.insert(c, content.clone());
                self.unnamed = content;
            }
            Some(c @ 'A'..='Z') => {
                let lower = c.to_ascii_lowercase();
                let entry = self.named.entry(lower).or_default();
                entry.append(&content);
                self.unnamed = entry.clone();
            }
            Some('0') => {
                self.yank = content.clone();
                self.unnamed = content;
            }
            Some(c @ '1'..='9') => {
                let idx = (c as usize) - ('1' as usize);
                self.numbered[idx] = content.clone();
                self.unnamed = content;
            }
            Some('-') => {
                self.small_delete = content.clone();
                self.unnamed = content;
            }
            Some(_) => {}
        }
        clipboard_write
    }

    /// Record a delete/change into the requested register (updating numbered/small-delete
    /// registers according to Vim semantics).
    /// Returns `Some(text)` when the system clipboard (`+` or `*`) should be updated.
    pub fn write_delete(&mut self, reg: Option<char>, content: RegisterContent) -> Option<String> {
        if reg == Some('_') {
            return None;
        }
        let is_multiline_or_linewise =
            content.kind == RegisterKind::Linewise || content.text.contains('\n');
        let mut clipboard_write = None;

        match reg {
            None | Some('"') => {
                if self.sync_system_clipboard {
                    clipboard_write = Some(content.text.clone());
                    self.clipboard_mirror = content.clone();
                }
                self.unnamed = content.clone();
                if is_multiline_or_linewise {
                    self.push_numbered(content);
                } else {
                    self.small_delete = content;
                }
            }
            Some('+' | '*') => {
                clipboard_write = Some(content.text.clone());
                self.clipboard_mirror = content.clone();
                self.unnamed = content.clone();
                if is_multiline_or_linewise {
                    self.push_numbered(content);
                }
            }
            Some(c @ 'a'..='z') => {
                self.named.insert(c, content.clone());
                self.unnamed = content;
            }
            Some(c @ 'A'..='Z') => {
                let lower = c.to_ascii_lowercase();
                let entry = self.named.entry(lower).or_default();
                entry.append(&content);
                self.unnamed = entry.clone();
            }
            Some('0') => {
                self.yank = content.clone();
                self.unnamed = content;
            }
            Some(c @ '1'..='9') => {
                let idx = (c as usize) - ('1' as usize);
                self.numbered[idx] = content.clone();
                self.unnamed = content;
            }
            Some('-') => {
                self.small_delete = content.clone();
                self.unnamed = content;
            }
            Some(_) => {}
        }
        clipboard_write
    }

    fn push_numbered(&mut self, content: RegisterContent) {
        for idx in (1..9).rev() {
            self.numbered[idx] = self.numbered[idx - 1].clone();
        }
        self.numbered[0] = content;
    }

    /// Read a register's contents. For `+` / `*` (and unnamed `"` / `None` when
    /// `sync_system_clipboard` is enabled), prefers `system_clipboard` if provided
    /// and different from the internal mirror (preserving linewise/blockwise kind when matching).
    pub fn read(&self, reg: Option<char>, system_clipboard: Option<&str>) -> RegisterContent {
        match reg {
            None | Some('"') => {
                if self.sync_system_clipboard
                    && let Some(sys) = system_clipboard
                {
                    if sys == self.clipboard_mirror.text && !self.clipboard_mirror.is_empty() {
                        return self.clipboard_mirror.clone();
                    }
                    if !sys.is_empty() {
                        return RegisterContent::charwise(sys);
                    }
                }
                self.unnamed.clone()
            }
            Some('_') => RegisterContent::default(),
            Some('+' | '*') => {
                if let Some(sys) = system_clipboard {
                    if sys == self.clipboard_mirror.text && !self.clipboard_mirror.is_empty() {
                        self.clipboard_mirror.clone()
                    } else {
                        RegisterContent::charwise(sys)
                    }
                } else {
                    self.clipboard_mirror.clone()
                }
            }
            Some('0') => self.yank.clone(),
            Some(c @ '1'..='9') => {
                let idx = (c as usize) - ('1' as usize);
                self.numbered[idx].clone()
            }
            Some('-') => self.small_delete.clone(),
            Some(c @ 'a'..='z') => self.named.get(&c).cloned().unwrap_or_default(),
            Some(c @ 'A'..='Z') => {
                let lower = c.to_ascii_lowercase();
                self.named.get(&lower).cloned().unwrap_or_default()
            }
            Some(_) => RegisterContent::default(),
        }
    }
}
