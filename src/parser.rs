use crate::server_impl::RslLanguageServer;
use crate::state::{Symbol, SymbolKind};
use crate::linter::{Diagnostic as LintDiagnostic, Severity};
use tower_lsp::lsp_types::*;
use std::path::{Path, PathBuf};
use ropey::Rope;
use std::sync::LazyLock;
use tree_sitter::{Language, Query, QueryCursor, StreamingIterator};

#[derive(Debug)]
pub struct ParsedImport {
    pub name: String,
    pub is_system: bool,
    pub range: Range,
}

extern "C" {
    fn tree_sitter_rsl() -> Language;
}

pub static LANGUAGE: LazyLock<Language> = LazyLock::new(|| unsafe { tree_sitter_rsl() });

pub static SEMANTIC_QUERY: LazyLock<Query> = LazyLock::new(|| {
    let query_source = r#"
        ; --- Комментарии и литералы ---
        (comment) @comment
        (number) @number
        (money_literal) @number.float

        ; --- Ключевые слова ---
        "import" @keyword.import
        "var" @keyword.modifier
        "macro" @keyword.function
        "class" @keyword.function
        "if" @keyword.conditional
        "elif" @keyword.conditional
        "else" @keyword.conditional
        "for" @keyword.repeat
        "while" @keyword.repeat
        "return" @keyword.return
        "const" @keyword.modifier
        "with" @keyword
        "record" @keyword
        "file" @keyword
        "array" @keyword
        "end" @keyword
        "onerror" @keyword.exception
        "local" @keyword.modifier
        "private" @keyword.modifier

        ; --- Идентификаторы и Параметры ---
        (identifier) @variable
        (property_identifier) @property
        (field_identifier) @property
        (type_identifier) @type
        (parameter_list (parameter_declaration name: (identifier) @parameter))
        (for_arguments variable: (identifier) @parameter)

        ; --- Функции и вызовы ---
        (macro_definition name: (identifier) @function)
        (macro_call name: (identifier) @function.call)
        (macro_call name: (variable_builtin) @variable.builtin)

        ; --- Свойства и поля (Решает TCells[i].CellStl) ---
        (member_expression property: (identifier) @property)
        (qualification_prefix (identifier) @property)
        (macro_call (qualification_prefix) name: (identifier) @property)
        (variable_assignment property: (identifier) @property)

        ; --- Типы и классы ---
        (class_definition class_name: (identifier) @class)
        (type_declaration (type) @type)
        (scalar_type) @type.builtin
        (object_type) @type

        ; --- Встроенные константы ---
        (boolean_literal) @boolean
        (constant_builtin) @constant.builtin
        (special_literal) @constant.builtin
        (variable_builtin) @variable.builtin

        ; --- Операторы и пунктуация ---
        (multiplication_operator) @operator
        (add_operator) @operator
        (relation_operator) @operator
        (unary_operator) @operator
        (assignment_operator) @operator

        [";" "," "." ":" "@"] @punctuation.delimiter
        ["(" ")" "[" "]" "{" "}"] @punctuation.bracket
    "#;

    Query::new(&*LANGUAGE, query_source).unwrap_or_else(|e| {
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open("lsp_panic.log") {
            use std::io::Write;
            let _ = writeln!(file, "ОШИБКА В QUERY_SOURCE: {:?}", e);
        }
        Query::new(&*LANGUAGE, "").unwrap()
    })
});

impl RslLanguageServer {
    pub fn extract_symbols(&self, content: &str, rope: &Rope, file: &Path) -> Vec<Symbol> {
        let mut parser = tree_sitter::Parser::new();
        if parser.set_language(&tree_sitter_rsl::language()).is_err() {
            return Vec::new(); 
        }

        if let Some(tree) = parser.parse(content, None) {
            self.walk_node(tree.root_node(), content, rope, file)
        } else {
            Vec::new()
        }
    }

    pub fn extract_imports(&self, node: tree_sitter::Node, content: &str, rope: &Rope, imports: &mut Vec<ParsedImport>) {
        if node.kind() == "import" {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() == "filename" {
                    if let Some(inner) = child.named_child(0) {
                        let is_system = inner.kind() == "identifier";
                        if let Ok(text) = inner.utf8_text(content.as_bytes()) {
                            let name = text.replace("\"", "").replace("'", "");
                            imports.push(ParsedImport {
                                name,
                                is_system,
                                range: Range {
                                    start: self.ts_point_to_lsp(inner.start_position(), rope),
                                    end: self.ts_point_to_lsp(inner.end_position(), rope),
                                },
                            });
                        }
                    }
                }
            }
        }

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.extract_imports(child, content, rope, imports);
        }
    }

    pub fn walk_node(&self, node: tree_sitter::Node, content: &str, rope: &Rope, file: &Path) -> Vec<Symbol> {
        let mut symbols = Vec::new();
        let kind = node.kind();

        let symbol_type = match kind {
            "class_definition" => Some(SymbolKind::Class),
            "macro_definition" | "function_definition" => Some(SymbolKind::Macro),
            "variable_definition" | "variable_declaration" => Some(SymbolKind::Variable),
            _ => None,
        };

        if let Some(st) = symbol_type {
            let id_node = node.child_by_field_name("name")
                .or_else(|| node.child_by_field_name("class_name"))
                .or_else(|| node.children(&mut node.walk()).find(|c| c.kind() == "identifier"));

            if let Some(id) = id_node {
                if let Ok(name_text) = id.utf8_text(content.as_bytes()) {
                    let mut documentation = None;
                    let start_row = node.start_position().row;
                    
                    if start_row > 0 {
                        let prev_line_idx = start_row - 1;
                        if prev_line_idx < rope.len_lines() {
                            let line_str: String = rope.line(prev_line_idx).to_string();
                            let trimmed = line_str.trim();
                            if trimmed.starts_with("//") {
                                documentation = Some(trimmed.trim_start_matches('/').trim().to_string());
                            }
                        }
                    }

                    let start_pos = self.ts_point_to_lsp(node.start_position(), rope);
                    let mut end_pos = self.ts_point_to_lsp(node.end_position(), rope);
                    let id_pos = self.ts_point_to_lsp(id.start_position(), rope);

                    let mut children = Vec::new();
                    let mut cursor = node.walk();
                    for child in node.children(&mut cursor) {
                        children.extend(self.walk_node_internal(child, content, rope, file));
                    }

                    for child in &children {
                        if child.full_range.end.line > end_pos.line {
                            end_pos = child.full_range.end;
                        } else if child.full_range.end.line == end_pos.line 
                               && child.full_range.end.character > end_pos.character {
                            end_pos = child.full_range.end;
                        }
                    }

                    symbols.push(Symbol {
                        name: name_text.to_string(),
                        file: file.to_path_buf(),
                        line: id_pos.line,
                        character: id_pos.character,
                        kind: st,
                        signature: Some(node.utf8_text(content.as_bytes()).unwrap_or("").lines().next().unwrap_or("").to_string()),
                        documentation,
                        children,
                        full_range: Range { start: start_pos, end: end_pos },
                    });
                    return symbols;
                }
            }
        }

        symbols.extend(self.walk_node_internal(node, content, rope, file));
        symbols
    }

    fn walk_node_internal(&self, node: tree_sitter::Node, content: &str, rope: &Rope, file: &Path) -> Vec<Symbol> {
        let mut symbols = Vec::new();
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            symbols.extend(self.walk_node(child, content, rope, file));
        }
        symbols
    }

    pub fn ts_point_to_lsp(&self, point: tree_sitter::Point, rope: &Rope) -> Position {
        let line_idx = point.row;
        if line_idx >= rope.len_lines() {
            return Position::new(rope.len_lines().saturating_sub(1) as u32, 0);
        }

        let line = rope.line(line_idx);
        let byte_col = point.column;
        
        let mut char_idx = 0;
        let mut current_bytes = 0;

        for c in line.chars() {
            if current_bytes >= byte_col {
                break;
            }
            current_bytes += c.len_utf8();
            char_idx += c.len_utf16();
        }

        Position::new(line_idx as u32, char_idx as u32)
    }

    pub fn collect_syntax_errors(&self, node: tree_sitter::Node, content: &str, errors: &mut Vec<LintDiagnostic>, path: &PathBuf) {
        if node.is_error() || node.is_missing() {
            let error_text = node.utf8_text(content.as_bytes()).unwrap_or("").trim();
            let lower_err = error_text.to_lowercase();

            let start_row = node.start_position().row;
            let line_text = content.lines().nth(start_row).unwrap_or("");

            let is_false_positive = error_text == "@" 
                || error_text == "."
                || lower_err.contains("local") 
                || lower_err.contains("class")
                || line_text.contains('[')
                || line_text.contains(']')
                || error_text.contains('.') 
                || error_text.contains('(')
                || error_text.contains(')');

            if is_false_positive {
                self.walk_error_children(node, content, errors, path);
                return;
            }

            if let Some(parent) = node.parent() {
                if parent.kind() == "class_definition" || parent.kind() == "ERROR" {
                    self.walk_error_children(node, content, errors, path);
                    return;
                }
            }

            errors.push(LintDiagnostic {
                line: (node.start_position().row + 1) as usize,
                column: (node.start_position().column + 1) as usize,
                message: format!("Синтаксическая ошибка: непредвиденный элемент '{}'", error_text),
                severity: Severity::Error,
                fix: None,
                file: path.clone(),
                rule: "syntax-error".to_string(),
            });
        }

        self.walk_error_children(node, content, errors, path);
    }

    pub fn walk_error_children(&self, node: tree_sitter::Node, content: &str, errors: &mut Vec<LintDiagnostic>, path: &PathBuf) {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.collect_syntax_errors(child, content, errors, path);
        }
    }

    pub fn build_semantic_tokens(&self, root_node: tree_sitter::Node, content: &str, tokens: &mut Vec<(u32, u32, u32, u32, u32)>) {
        let mut cursor = QueryCursor::new();
        let mut matches = cursor.matches(&SEMANTIC_QUERY, root_node, content.as_bytes());

        while let Some(m) = matches.next() {
            for capture in m.captures {
                let capture_names = SEMANTIC_QUERY.capture_names();
                let capture_name = match capture_names.get(capture.index as usize) {
                    Some(name) => *name,
                    None => continue,
                };
                
                let base_name = capture_name.split('.').next().unwrap_or(capture_name);
                let node = capture.node; 
                
                let mut token_type = match base_name {
                    "type" => 0,
                    "class" => 1,
                    "parameter" => 2,
                    "variable" => 3,
                    "property" => 4,
                    "function" => 5,
                    "method" => 6,
                    "macro" => 7,
                    "keyword" => 8,
                    "comment" => 9,
                    "number" => 11,
                    "operator" => 12,
                    "punctuation" => continue, 
                    _ => continue, 
                };

                if matches!(base_name, "variable" | "property" | "parameter" | "type" | "class") {
                    if let Ok(text) = node.utf8_text(content.as_bytes()) {
                        let start_byte = node.start_byte();
                        let text_before = &content[..start_byte];
                        let prev_char = text_before.chars().rev().find(|c| !c.is_whitespace());

                        let is_all_caps = text.chars().all(|c| c.is_uppercase() || c == '_' || c.is_numeric()) 
                                          && text.chars().any(|c| c.is_alphabetic());

                        if prev_char == Some('.') {
                            token_type = 4;
                        } else if prev_char == Some(':') || prev_char == Some('@') || text.starts_with('@') {
                            token_type = 0;
                        } else if is_all_caps {
                            token_type = 4;
                        } else if text.starts_with("cl") || (text.starts_with("T") && text.chars().nth(1).map_or(false, |c| c.is_uppercase())) {
                            token_type = 1;
                        }
                    }
                }

                let start = node.start_position();
                let end = node.end_position();

                if start.row == end.row && end.column > start.column {
                    tokens.push((
                        start.row as u32,
                        start.column as u32,
                        (end.column - start.column) as u32,
                        token_type,
                        0,
                    ));
                }
            }
        }
    }
}