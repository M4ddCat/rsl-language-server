use crate::linter::{Diagnostic as LintDiagnostic, Severity};
use crate::utils;
use tower_lsp::lsp_types::*;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;
use ropey::Rope;
use tower_lsp::Client;
use std::sync::Arc;
use tokio::sync::Mutex;
use tree_sitter::Parser;
use crate::state::ServerState;
use crate::diagnostics::Analyzer;

#[derive(Clone)]
pub struct RslLanguageServer {
    pub client: Client,
    pub state: Arc<Mutex<ServerState>>,
    pub parser: Arc<Mutex<Parser>>,
}

impl RslLanguageServer {
    pub async fn update_diagnostics(&self, raw_uri: Url, content: String, version: Option<i32>) {
        let uri = utils::sanitize_url(&raw_uri);
        let current_path = utils::url_to_path(&uri);

        let rope = ropey::Rope::from_str(&content);

        let mut syntax_errors = Vec::new();
        let mut imports = Vec::new();
        
        {
            let mut parser_guard = self.parser.lock().await;
            if let Some(tree) = parser_guard.parse(&content, None) {
                self.collect_syntax_errors(tree.root_node(), &content, &mut syntax_errors, &current_path);
                self.extract_imports(tree.root_node(), &content, &rope, &mut imports);
            }
        } 

        let symbols = self.extract_symbols(&content, &rope, &current_path);
        let mut unused_import_diags = Vec::new();

        let ts_analyzer = Analyzer::new();
        let analyzer_diags = ts_analyzer.analyze(&content);

        let mut final_diags = {
            let mut state = self.state.lock().await;
            
            let import_names: Vec<String> = imports.iter().map(|i| i.name.clone()).collect();
            state.imports_by_file.insert(current_path.clone(), import_names);

            for imp in imports {
                if imp.is_system { continue; } 

                let mut is_used = false;
                let mut library_found_in_workspace = false;
                
                for (p, syms) in &state.symbols_by_file {
                    let fname = p.file_name().unwrap_or_default().to_string_lossy();
                    if fname == format!("{}.mac", imp.name) || fname == format!("{}.rsl", imp.name) || fname == imp.name {
                        
                        library_found_in_workspace = true;

                        for sym in syms {
                            if content.contains(&sym.name) {
                                is_used = true;
                                break;
                            }
                        }
                        if is_used { break; }
                    }
                }

                if !library_found_in_workspace {
                    continue; 
                }

                if !is_used {
                    unused_import_diags.push(Diagnostic {
                        range: imp.range,
                        severity: Some(DiagnosticSeverity::WARNING),
                        message: format!("Импортированный файл '{}' объявлен, но не используется.", imp.name),
                        source: Some("rsl-lsp".to_string()),
                        ..Default::default()
                    });
                }
            }

            state.update_file_symbols(current_path.clone(), symbols);
            state.linter.lint_file(&current_path, &content, false)
        };

        final_diags.extend(syntax_errors);
        
        let mut lsp_diags: Vec<Diagnostic> = final_diags.iter().map(|d| self.to_lsp_diagnostic(d, &content)).collect();
        lsp_diags.extend(unused_import_diags);

        lsp_diags.extend(analyzer_diags);

        self.client.publish_diagnostics(uri, lsp_diags, version).await;
    }

    pub async fn index_workspace(&self, root_path: PathBuf) {
        self.client.log_message(MessageType::INFO, format!("Сканирую: {:?}", root_path)).await;

        for entry in WalkDir::new(&root_path).into_iter().filter_map(|e| e.ok()) {
            let path = entry.path();
            if path.is_file() && (path.extension().map_or(false, |e| e == "mac" || e == "rsl")) {
                match std::fs::read(path) {
                    Ok(bytes) => {
                        let content = utils::decode_cp866(&bytes);
                        let rope = ropey::Rope::from_str(&content);
                        let symbols = self.extract_symbols(&content, &rope, path);
                        
                        let mut imports = Vec::new();
                        let mut parser_guard = self.parser.lock().await;
                        if let Some(tree) = parser_guard.parse(&content, None) {
                            self.extract_imports(tree.root_node(), &content, &rope, &mut imports);
                        }
                        drop(parser_guard);
                        
                        let import_names: Vec<String> = imports.into_iter().map(|i| i.name).collect();

                        let mut state = self.state.lock().await;
                        state.update_file_symbols(path.to_path_buf(), symbols);
                        state.imports_by_file.insert(path.to_path_buf(), import_names);
                    },
                    Err(e) => {
                        self.client.log_message(tower_lsp::lsp_types::MessageType::ERROR, 
                            format!("Ошибка чтения файла {:?}: {}", path, e)).await;
                    }
                }
            }
        }
        self.client.log_message(MessageType::INFO, "Индексация завершена!").await;
    }

    pub async fn find_definitions(&self, name: &str) -> Vec<Location> {
        let state = self.state.lock().await;
        state.symbol_index.get(name).map(|syms| {
            syms.iter().map(|s| {
                let uri = utils::path_to_url(&s.file); 
                Location {
                    uri,
                    range: Range {
                        start: Position::new(s.line, s.character),
                        end: Position::new(s.line, s.character + s.name.chars().count() as u32),
                    },
                }
            }).collect()
        }).unwrap_or_default()
    }

    pub async fn find_all_references(&self, target_name: &str) -> Vec<Location> {
        let (documents, _target_file) = {
            let state = self.state.lock().await;
            
            let mut def_file = None;
            for (path, symbols) in &state.symbols_by_file {
                if symbols.iter().any(|s| s.name == target_name) {
                    def_file = Some(path.clone());
                    break;
                }
            }

            let def_file_name = def_file.as_ref().and_then(|p| p.file_name()).map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            let def_file_base = def_file_name.trim_end_matches(".mac").trim_end_matches(".rsl").to_string();

            let paths_to_search: Vec<PathBuf> = state.imports_by_file.iter().filter_map(|(p, imports)| {
                if def_file.is_none() || Some(p) == def_file.as_ref() {
                    return Some(p.clone());
                }
                if imports.iter().any(|imp| imp == &def_file_name || imp == &def_file_base) {
                    return Some(p.clone());
                }
                None
            }).collect();

            let mut docs_to_search = Vec::new();
            for p in paths_to_search {
                if let Some(rope) = state.documents.get(&p) {
                    docs_to_search.push((p.clone(), rope.to_string()));
                } else {
                    if let Ok(bytes) = std::fs::read(&p) {
                        let content = utils::decode_cp866(&bytes);
                        docs_to_search.push((p.clone(), content));
                    }
                }
            }

            (docs_to_search, def_file)
        };

        let mut locations = Vec::new();
        for (path, content) in documents {
            let mut parser = self.parser.lock().await;
            if let Some(tree) = parser.parse(&content, None) {
                self.find_identifiers_in_node(tree.root_node(), target_name, &content, &path, &mut locations);
            }
        }
        locations
    }

    pub fn find_identifiers_in_node(
        &self,
        node: tree_sitter::Node,
        target_name: &str,
        content: &str,
        path: &Path,
        locations: &mut Vec<Location>
    ) {
        if node.kind() == "identifier" {
            if let Ok(text) = node.utf8_text(content.as_bytes()) {
                if text == target_name {
                    
                    let mut is_declaration = false;
                    
                    if let Some(parent) = node.parent() {
                        let kind = parent.kind();
                        if matches!(kind, "macro_definition" | "function_definition" | "class_definition" | "variable_definition" | "variable_declaration") {
                            if let Some(name_node) = parent.child_by_field_name("name").or_else(|| parent.child_by_field_name("class_name")) {
                                if name_node.id() == node.id() {
                                    is_declaration = true;
                                }
                            }
                        }
                    }

                    if !is_declaration {
                        let uri = utils::path_to_url(path);
                        locations.push(Location {
                            uri,
                            range: Range {
                                start: Position::new(node.start_position().row as u32, node.start_position().column as u32),
                                end: Position::new(node.end_position().row as u32, node.end_position().column as u32),
                            },
                        });
                    }
                }
            }
        }

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.find_identifiers_in_node(child, target_name, content, path, locations);
        }
    }

    #[allow(dead_code)]
    pub async fn count_references(&self, name: &str) -> usize {
        let mut count = 0;
        let contents: Vec<String> = {
            let state = self.state.lock().await;
            state.documents.values().map(|r| r.to_string()).collect()
        };
        for content in contents {
            count += content.matches(name).count();
        }
        if count > 0 { count - 1 } else { 0 }
    }

    #[allow(dead_code)]
    pub async fn find_symbol_global(&self, name: &str, current_file: &PathBuf) -> Option<crate::state::Symbol> {
        let state = self.state.lock().await;
        if let Some(symbols) = state.symbols_by_file.get(current_file) {
            for symbol in symbols {
                if symbol.name == name { return Some(symbol.clone()); }
            }
        }
        for symbols in state.symbol_index.values() {
            for symbol in symbols {
                if symbol.name == name { return Some(symbol.clone()); }
            }
        }
        None
    }

    pub fn to_lsp_diagnostic(&self, diag: &LintDiagnostic, content: &str) -> tower_lsp::lsp_types::Diagnostic {
        let line_idx = (diag.line - 1) as usize;
        let byte_col = (diag.column - 1) as usize;
        
        let start_pos = utils::byte_pos_to_utf16_pos(content, line_idx, byte_col);
        let end_pos = Position::new(start_pos.line, start_pos.character + 1);

        tower_lsp::lsp_types::Diagnostic {
            range: Range {
                start: start_pos,
                end: end_pos,
            },
            severity: match diag.severity {
                Severity::Error => Some(DiagnosticSeverity::ERROR),
                Severity::Warning => Some(DiagnosticSeverity::WARNING),
                Severity::Info => Some(DiagnosticSeverity::INFORMATION),
            },
            message: diag.message.clone(),
            source: Some("rsl-lsp".to_string()),
            ..Default::default()
        }
    }

    pub fn apply_change(rope: &mut Rope, change: &TextDocumentContentChangeEvent) {
        if let Some(range) = change.range {
            let start_char = utils::position_to_char_idx(rope, range.start).unwrap_or(0);
            let end_char = utils::position_to_char_idx(rope, range.end).unwrap_or(rope.len_chars());
            
            if start_char <= end_char && end_char <= rope.len_chars() {
                rope.remove(start_char..end_char);
                rope.insert(start_char, &change.text);
            }
        } else {
            *rope = Rope::from_str(&change.text);
        }
    }
}