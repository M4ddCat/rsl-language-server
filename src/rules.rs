use crate::linter::{Diagnostic, Severity};
use regex::Regex;
use std::path::PathBuf;
use std::sync::LazyLock;

static RE_SKIP_SEMICOLON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(Macro|Class|If|Else|Elif|For|While|With|Return|Import|Const|Var|Private|Local|OnError)\b").unwrap());
static RE_RECORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\brecord\b").unwrap());
static RE_ARRAY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\barray\b").unwrap());
static RE_VAR_DECL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bVar\s+([a-zA-Z_][a-zA-Z0-9_]*)").unwrap());
static RE_BLOCK_START: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(Macro|Class|If|For|While|With)\b").unwrap());
static RE_BLOCK_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bEnd\b").unwrap());

struct Scrubber {
    in_block_comment: bool,
}

impl Scrubber {
    fn new() -> Self {
        Self {
            in_block_comment: false,
        }
    }
}

struct CodeCleaner {
    in_block_comment: bool,
    in_output_block: bool,
}

impl CodeCleaner {
    fn new() -> Self {
        Self {
            in_block_comment: false,
            in_output_block: false,
        }
    }

    fn clean(&mut self, line: &str) -> String {
        let mut result = String::with_capacity(line.len());
        let mut in_string = false;
        let mut chars = line.chars().peekable();

        while let Some(c) = chars.next() {
            if self.in_block_comment {
                if c == '*' && chars.peek() == Some(&'/') {
                    self.in_block_comment = false;
                    chars.next();
                }
                result.push(' ');
                continue;
            }

            if in_string {
                if c == '\\' {
                    if chars.peek().is_some() {
                        chars.next();
                    }
                    result.push(' ');
                    result.push(' ');
                    continue;
                }
                if c == '"' {
                    in_string = false;
                }
                result.push(' ');
                continue;
            }

            if c == '/' && chars.peek() == Some(&'*') {
                self.in_block_comment = true;
                chars.next();
                result.push(' ');
                result.push(' ');
                continue;
            }
            
            if c == '/' && chars.peek() == Some(&'/') {
                break;
            }

            if c == '"' {
                in_string = true;
                result.push(' ');
                continue;
            }

            if self.in_output_block {
                if c == ']' {
                    self.in_output_block = false;
                    result.push(']');
                } else {
                    result.push(' ');
                }
                continue;
            }
            
            if c == '[' {
                self.in_output_block = true;
                result.push('[');
                continue;
            }

            result.push(c);
        }

        while result.len() < line.len() {
            result.push(' ');
        }

        result
    }
}

pub fn check_unclosed_strings(file: &PathBuf, lines: &[&str]) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut scrubber = Scrubber::new();

    for (i, line) in lines.iter().enumerate() {
        let mut in_string = false;
        let mut chars = line.chars().peekable();
        let mut col = 0;
        let mut last_quote_col = 0;

        while let Some(c) = chars.next() {
            col += 1;
            
            if scrubber.in_block_comment {
                if c == '*' && chars.peek() == Some(&'/') {
                    scrubber.in_block_comment = false;
                    chars.next();
                    col += 1;
                }
                continue;
            }

            if in_string {
                if c == '\\' {
                    if chars.peek().is_some() {
                        chars.next();
                        col += 1;
                    }
                    continue;
                }
                if c == '"' {
                    in_string = false;
                }
                continue;
            }

            if c == '/' && chars.peek() == Some(&'*') {
                scrubber.in_block_comment = true;
                chars.next();
                col += 1;
                continue;
            }
            if c == '/' && chars.peek() == Some(&'/') {
                break;
            }

            if c == '"' {
                in_string = true;
                last_quote_col = col;
            }
        }

        if in_string {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                message: "Незакрытая строка.".to_string(),
                file: file.clone(),
                line: i + 1,
                column: last_quote_col,
                rule: "unclosed-string".to_string(),
                fix: None,
            });
        }
    }
    diagnostics
}

pub fn check_missing_semicolon(file: &PathBuf, lines: &[&str]) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut cleaner = CodeCleaner::new();
    let mut open_parens = 0;

    for (i, line) in lines.iter().enumerate() {
        let clean = cleaner.clean(line);
        let trimmed = clean.trim();

        if trimmed.is_empty() {
            continue;
        }

        let opened_in_line = clean.matches('(').count() as i32;
        let closed_in_line = clean.matches(')').count() as i32;

        let prev_open_parens = open_parens;
        open_parens += opened_in_line - closed_in_line;

        let clean_trimmed = trimmed.trim_end();
        let ends_with_special = clean_trimmed.ends_with(';')
            || clean_trimmed.ends_with('{')
            || clean_trimmed.ends_with('}')
            || clean_trimmed.ends_with(',')
            || clean_trimmed.ends_with(']'); 

        let is_keyword_start = RE_SKIP_SEMICOLON.is_match(trimmed);
        let is_macro_with_type = trimmed.to_lowercase().starts_with("macro") && trimmed.contains(':');

        let in_multiline_condition = open_parens > 0
            || (prev_open_parens > 0 && trimmed.ends_with(')'));

        if !ends_with_special && !is_keyword_start && !in_multiline_condition && !is_macro_with_type {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: "Отсутствует точка с запятой.".to_string(),
                file: file.clone(),
                line: i + 1,
                column: line.len() + 1,
                rule: "missing-semicolon".to_string(),
                fix: Some(format!("{};", line)),
            });
        }
    }
    diagnostics
}

pub fn check_trailing_whitespace(file: &PathBuf, lines: &[&str], fix: bool) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let trimmed_end = line.trim_end();
        let trailing_count = line.len() - trimmed_end.len();
        if trailing_count > 0 {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: format!("Лишние пробелы в конце строки ({}).", trailing_count),
                file: file.clone(),
                line: i + 1,
                column: trimmed_end.len() + 1,
                rule: "trailing-whitespace".to_string(),
                fix: if fix { Some(trimmed_end.to_string()) } else { None },
            });
        }
    }
    diagnostics
}

pub fn check_empty_whitespace_line(file: &PathBuf, lines: &[&str], fix: bool) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if !line.is_empty() && line.chars().all(|c| c.is_whitespace()) {
            diagnostics.push(Diagnostic {
                severity: Severity::Info,
                message: "Строка содержит только пробелы.".to_string(),
                file: file.clone(),
                line: i + 1,
                column: 1,
                rule: "empty-whitespace-line".to_string(),
                fix: if fix { Some(String::new()) } else { None },
            });
        }
    }
    diagnostics
}

pub fn check_deprecated_usage(file: &PathBuf, lines: &[&str], fix: bool) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut cleaner = CodeCleaner::new();
    for (i, line) in lines.iter().enumerate() {
        let clean = cleaner.clean(line);
        if let Some(mat) = RE_RECORD.find(&clean) {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: "'record' устарел. Используйте 'TRecHandler'.".to_string(),
                file: file.clone(),
                line: i + 1,
                column: mat.start() + 1,
                rule: "deprecated-record".to_string(),
                fix: if fix { Some(line.replace("record", "TRecHandler")) } else { None },
            });
        }
        if let Some(mat) = RE_ARRAY.find(&clean) {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: "'array' устарел. Используйте 'TArray'.".to_string(),
                file: file.clone(),
                line: i + 1,
                column: mat.start() + 1,
                rule: "deprecated-array".to_string(),
                fix: if fix { Some(line.replace("array", "TArray")) } else { None },
            });
        }
    }
    diagnostics
}

pub fn check_unused_variables(file: &PathBuf, lines: &[&str]) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut cleaner = CodeCleaner::new();
    let mut var_declarations = Vec::new();
    let mut cleaned_lines = Vec::new();

    for (i, line) in lines.iter().enumerate() {
        let clean = cleaner.clean(line);
        if let Some(cap) = RE_VAR_DECL.captures(&clean) {
            var_declarations.push((cap[1].to_string(), i + 1, cap.get(1).unwrap().start() + 1));
        }
        cleaned_lines.push(clean);
    }

    for (name, line_num, col) in var_declarations {
        let usage_re = Regex::new(&format!(r"\b{}\b", regex::escape(&name))).unwrap();
        let count: usize = cleaned_lines.iter().map(|l| usage_re.find_iter(l).count()).sum();

        if count <= 1 {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: format!("Переменная '{}' не используется.", name),
                file: file.clone(),
                line: line_num,
                column: col,
                rule: "unused-variable".to_string(),
                fix: None,
            });
        }
    }
    diagnostics
}

pub fn check_empty_blocks(file: &PathBuf, lines: &[&str]) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut cleaner = CodeCleaner::new();
    let mut last_block_start = None;

    for (i, line) in lines.iter().enumerate() {
        let clean = cleaner.clean(line);
        let line_num = i + 1;

        let has_start = RE_BLOCK_START.is_match(&clean);
        let has_end = RE_BLOCK_END.is_match(&clean);

        if has_start && has_end {
            last_block_start = None;
            continue;
        }

        if has_start {
            if clean.contains(';') {
                last_block_start = None;
            } else {
                last_block_start = Some(line_num);
            }
        } else if has_end {
            if let Some(start_line) = last_block_start {
                if start_line == line_num - 1 {
                    diagnostics.push(Diagnostic {
                        severity: Severity::Warning,
                        message: "Пустой блок кода.".to_string(),
                        file: file.clone(),
                        line: start_line,
                        column: 1,
                        rule: "empty-block".to_string(),
                        fix: None,
                    });
                }
            }
            last_block_start = None;
        } else if !clean.trim().is_empty() {
            last_block_start = None;
        }
    }
    diagnostics
}

pub fn check_missing_end(file: &PathBuf, lines: &[&str]) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut stack = Vec::new();
    let mut cleaner = CodeCleaner::new();

    for (i, line) in lines.iter().enumerate() {
        let clean = cleaner.clean(line);
        let line_num = i + 1;

        if RE_BLOCK_START.is_match(&clean) && RE_BLOCK_END.is_match(&clean) {
            continue;
        }

        if let Some(mat) = RE_BLOCK_START.find(&clean) {
            stack.push((mat.as_str().to_string(), line_num));
        } else if RE_BLOCK_END.is_match(&clean) {
            if stack.pop().is_none() {
                diagnostics.push(Diagnostic {
                    severity: Severity::Error,
                    message: "Лишний 'End'.".to_string(),
                    file: file.clone(),
                    line: line_num,
                    column: 1,
                    rule: "orphaned-end".to_string(),
                    fix: None,
                });
            }
        }
    }

    for (name, line) in stack {
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            message: format!("Незакрытый блок '{}'.", name),
            file: file.clone(),
            line,
            column: 1,
            rule: "missing-end".to_string(),
            fix: None,
        });
    }
    diagnostics
}