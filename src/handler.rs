use tower_lsp::jsonrpc::{Result, Error};
use tower_lsp::lsp_types::*;
use tower_lsp::LanguageServer;
use crate::RslLanguageServer;
use crate::state::SymbolKind;
use crate::utils;
use std::collections::HashMap;
use serde_json;
use ropey::Rope;
use tree_sitter::StreamingIterator;

fn convert_to_lsp_symbol(s: &crate::state::Symbol) -> DocumentSymbol {
    let name_len = s.name.chars().count() as u32;
    
    #[allow(deprecated)]
    DocumentSymbol {
        name: s.name.clone(),
        detail: s.documentation.clone(),
        kind: s.kind.clone().into(),
        tags: None,
        deprecated: None,
        range: s.full_range,
        selection_range: Range::new(
            Position::new(s.line, s.character),
            Position::new(s.line, s.character + name_len)
        ),
        children: if s.children.is_empty() {
            None
        } else {
            let mut lsp_children = Vec::new();
            for child in &s.children {
                lsp_children.push(convert_to_lsp_symbol(child));
            }
            Some(lsp_children)
        },
    }
}

#[tower_lsp::async_trait]
impl LanguageServer for RslLanguageServer {
    async fn initialize(&self, params: InitializeParams) -> Result<InitializeResult> {
        if let Some(root_uri) = params.root_uri {
            let clean_root_uri = utils::sanitize_url(&root_uri);
            let root_path = utils::url_to_path(&clean_root_uri);
            
            let server = self.clone();
            tokio::spawn(async move {
                server.index_workspace(root_path).await;
            });
        }

        Ok(InitializeResult {
            capabilities: ServerCapabilities {
                text_document_sync: Some(TextDocumentSyncCapability::Kind(TextDocumentSyncKind::INCREMENTAL)),
                definition_provider: Some(OneOf::Left(true)),
                references_provider: Some(OneOf::Left(true)),
                rename_provider: Some(OneOf::Left(true)),
                hover_provider: Some(HoverProviderCapability::Simple(true)),
                document_symbol_provider: Some(OneOf::Left(true)),
                code_lens_provider: Some(CodeLensOptions { resolve_provider: Some(true) }),
                inlay_hint_provider: Some(OneOf::Left(true)),
                signature_help_provider: Some(SignatureHelpOptions {
                    trigger_characters: Some(vec!["(".to_string(), ",".to_string()]),
                    ..Default::default()
                }),
                semantic_tokens_provider: Some(SemanticTokensServerCapabilities::SemanticTokensOptions(SemanticTokensOptions {
                    legend: SemanticTokensLegend {
                        token_types: vec![
                            SemanticTokenType::TYPE,          // 0
                            SemanticTokenType::CLASS,         // 1
                            SemanticTokenType::PARAMETER,     // 2
                            SemanticTokenType::VARIABLE,      // 3
                            SemanticTokenType::PROPERTY,      // 4
                            SemanticTokenType::FUNCTION,      // 5
                            SemanticTokenType::METHOD,        // 6
                            SemanticTokenType::MACRO,         // 7
                            SemanticTokenType::KEYWORD,       // 8
                            SemanticTokenType::COMMENT,       // 9
                            SemanticTokenType::STRING,        // 10
                            SemanticTokenType::NUMBER,        // 11
                            SemanticTokenType::OPERATOR,      // 12
                        ],
                        token_modifiers: vec![],
                    },
                    full: Some(SemanticTokensFullOptions::Bool(true)),
                    ..Default::default()
                })),
                document_on_type_formatting_provider: Some(DocumentOnTypeFormattingOptions {
                    first_trigger_character: "\n".to_string(),
                    more_trigger_character: None,
                }),
                code_action_provider: Some(CodeActionProviderCapability::Simple(true)),
                ..Default::default()
            },
            ..Default::default()
        })
    }

    async fn initialized(&self, _: InitializedParams) {
        self.client.log_message(MessageType::INFO, "RSL Server Ready").await;
    }

    async fn shutdown(&self) -> Result<()> { Ok(()) }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let uri = utils::sanitize_url(&params.text_document.uri);
        let path = utils::url_to_path(&uri);
        let content = params.text_document.text;
        
        {
            let mut state = self.state.lock().await;
            state.documents.insert(path, Rope::from_str(&content));
        }

        self.update_diagnostics(uri, content, Some(params.text_document.version)).await;
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        let uri = utils::sanitize_url(&params.text_document.uri);
        let path = utils::url_to_path(&uri);
        let version = params.text_document.version;
        
        let updated_text = {
            let mut state = self.state.lock().await;
            if let Some(rope) = state.documents.get_mut(&path) {
                for change in params.content_changes {
                    Self::apply_change(rope, &change);
                }
                Some(rope.to_string())
            } else { None }
        };

        if let Some(content_str) = updated_text {
            let server = self.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                server.update_diagnostics(uri, content_str, Some(version)).await;
            });
        }
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        let raw_uri = params.text_document.uri.clone();
        let uri = utils::sanitize_url(&raw_uri);
        let path = utils::url_to_path(&uri);
        
        {
            let mut state = self.state.lock().await;
            state.documents.remove(&path);
        }

        self.client.publish_diagnostics(raw_uri, Vec::new(), None).await;

        self.client.log_message(MessageType::INFO, format!("Очищено из памяти: {:?}", path)).await;
    }

    async fn did_save(&self, _params: DidSaveTextDocumentParams) {
        self.client.log_message(MessageType::INFO, "File saved").await;
    }

    async fn goto_definition(&self, params: GotoDefinitionParams) -> Result<Option<GotoDefinitionResponse>> {
        let pos = params.text_document_position_params.position;
        let path = utils::url_to_path(&params.text_document_position_params.text_document.uri);

        let word = {
            let state = self.state.lock().await;
            state.documents.get(&path).and_then(|rope| utils::get_word_at_position(rope, pos))
        };
        if let Some(w) = word {
            let locs = self.find_definitions(&w).await;
            return Ok(Some(GotoDefinitionResponse::Array(locs)));
        }
        Ok(None)
    }

    async fn hover(&self, params: HoverParams) -> Result<Option<Hover>> {
        let pos = params.text_document_position_params.position;
        let path = utils::url_to_path(&params.text_document_position_params.text_document.uri);
        
        let state = self.state.lock().await;
        
        if let Some(rope) = state.documents.get(&path) {
            if let Some(word) = utils::get_word_at_position(rope, pos) {
                if let Some(syms) = state.symbol_index.get(&word) {
                    if let Some(sym) = syms.first() {
                        let mut markdown = format!("### {}\n", sym.name);
                        
                        if let Some(doc) = &sym.documentation {
                            markdown.push_str(&format!("**Описание:** {}\n\n", doc));
                        }
                        
                        if let Some(sig) = &sym.signature { 
                            markdown.push_str(&format!("```rsl\n{}\n```\n", sig)); 
                        }
                        
                        markdown.push_str(&format!("---\n*Defined in:* `{}`", sym.file.display()));
                        
                        return Ok(Some(Hover {
                            contents: HoverContents::Markup(MarkupContent { 
                                kind: MarkupKind::Markdown, 
                                value: markdown 
                            }),
                            range: None
                        }));
                    }
                }
            }
        }
        Ok(None)
    }

    async fn references(&self, params: ReferenceParams) -> Result<Option<Vec<Location>>> {
        let uri = utils::sanitize_url(&params.text_document_position.text_document.uri);
        let pos = params.text_document_position.position;
        let path = utils::url_to_path(&uri);

        let word = {
            let state = self.state.lock().await;
            state.documents.get(&path).and_then(|rope| utils::get_word_at_position(rope, pos))
        };

        if let Some(w) = word {
            let refs = self.find_all_references(&w).await;
            return Ok(Some(refs));
        }
        Ok(None)
    }

    async fn rename(&self, params: RenameParams) -> Result<Option<WorkspaceEdit>> {
        let uri = utils::sanitize_url(&params.text_document_position.text_document.uri);
        let pos = params.text_document_position.position;
        let path = utils::url_to_path(&uri);
        
        let word = {
            let state = self.state.lock().await;
            state.documents.get(&path).and_then(|rope| utils::get_word_at_position(rope, pos))
        };

        if let Some(w) = word {
            let refs = self.find_all_references(&w).await;
            let mut changes = HashMap::new();
            for loc in refs {
                let clean_uri = utils::sanitize_url(&loc.uri);
                changes.entry(clean_uri).or_insert_with(Vec::new).push(TextEdit { 
                    range: loc.range, 
                    new_text: params.new_name.clone() 
                });
            }
            return Ok(Some(WorkspaceEdit { changes: Some(changes), ..Default::default() }));
        }
        Ok(None)
    }

    async fn completion(&self, _params: CompletionParams) -> Result<Option<CompletionResponse>> {
        let state = self.state.lock().await;
        if state.completion_cache.is_empty() { Ok(None) } 
        else { Ok(Some(CompletionResponse::Array(state.completion_cache.clone()))) }
    }

    async fn document_symbol(&self, params: DocumentSymbolParams) -> Result<Option<DocumentSymbolResponse>> {
        let uri = params.text_document.uri;
        let path = utils::url_to_path(&uri);

        let state = self.state.lock().await;
        if let Some(symbols) = state.symbols_by_file.get(&path) {
            let mut doc_symbols = Vec::new();
            for s in symbols {
                doc_symbols.push(convert_to_lsp_symbol(s));
            }
            return Ok(Some(DocumentSymbolResponse::Nested(doc_symbols)));
        }
        Ok(None)
    }

    async fn code_lens(&self, params: CodeLensParams) -> Result<Option<Vec<CodeLens>>> {
        let uri_ref = &params.text_document.uri;
        let path = utils::url_to_path(uri_ref);
        
        let symbols = { 
            let state = self.state.lock().await;
            state.symbols_by_file.get(&path).cloned().unwrap_or_default() 
        };
        
        let mut lenses = Vec::new();
        for sym in symbols {
            if sym.kind == SymbolKind::Macro || sym.kind == SymbolKind::Class {
                let refs = self.find_all_references(&sym.name).await;
                
                let range = Range::new(
                    Position::new(sym.line, sym.character), 
                    Position::new(sym.line, sym.character + sym.name.chars().count() as u32)
                );

                lenses.push(CodeLens {
                    range,
                    command: Some(Command {
                        title: format!("{} references", refs.len()),
                        command: "rsl.showReferences".to_string(),
                        arguments: Some(vec![
                            serde_json::to_value(utils::sanitize_url(uri_ref).as_str()).unwrap(),
                            serde_json::to_value(&range.start).unwrap(),
                            serde_json::to_value(&refs).unwrap(),
                        ]),
                    }),
                    data: None,
                });
            }
        }
        Ok(Some(lenses))
    }

    async fn inlay_hint(&self, params: InlayHintParams) -> Result<Option<Vec<InlayHint>>> {
        let uri = params.text_document.uri.clone();
        let path = utils::url_to_path(&uri);
        
        let state = self.state.lock().await;
        let content = state.documents.get(&path).map(|r| r.to_string()).unwrap_or_default();
        
        let mut hints = Vec::new();
        
        let mut parser_guard = self.parser.lock().await;
        if let Some(tree) = parser_guard.parse(&content, None) {
            let query_src = "(macro_call name: (identifier) @call)";
            if let Ok(query) = tree_sitter::Query::new(&*crate::parser::LANGUAGE, query_src) {
                let mut cursor = tree_sitter::QueryCursor::new();
                let mut matches = cursor.matches(&query, tree.root_node(), content.as_bytes());
                
                while let Some(m) = matches.next() {
                    for capture in m.captures {
                        let node = capture.node;
                        if let Ok(name) = node.utf8_text(content.as_bytes()) {
                            if let Some(syms) = state.symbol_index.get(name) {
                                if let Some(sym) = syms.first() {
                                    if let Some(sig) = &sym.signature {
                                        let tail = if let Some(idx) = sig.rfind(')') {
                                            &sig[idx..]
                                        } else {
                                            sig.as_str()
                                        };

                                        if let Some(colon_pos) = tail.find(':') {
                                            let type_str = &tail[colon_pos + 1..];
                                            let clean_type = type_str.trim().trim_end_matches(';').split_whitespace().next().unwrap_or("");
                                            
                                            if !clean_type.is_empty() {
                                                let call_node = node.parent().unwrap_or(node);
                                                let end_pos = call_node.end_position();
                                                
                                                hints.push(InlayHint {
                                                    position: Position::new(end_pos.row as u32, end_pos.column as u32),
                                                    label: InlayHintLabel::String(format!(": {}", clean_type)),
                                                    kind: Some(InlayHintKind::TYPE),
                                                    text_edits: None,
                                                    tooltip: Some(InlayHintTooltip::String(format!("Возвращает {}", clean_type))),
                                                    padding_left: Some(true),
                                                    padding_right: Some(false),
                                                    data: None,
                                                });
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        
        Ok(Some(hints))
    }

    async fn signature_help(&self, params: SignatureHelpParams) -> Result<Option<SignatureHelp>> {
        let uri = params.text_document_position_params.text_document.uri;
        let pos = params.text_document_position_params.position;
        let path = utils::url_to_path(&uri);

        let lookup_data = {
            let state = self.state.lock().await;
            let rope = state.documents.get(&path).ok_or(Error::internal_error())?;
            
            let line_idx = pos.line as usize;
            if line_idx >= rope.len_lines() { return Ok(None); }
            
            let current_line = rope.line(line_idx).to_string();
            let prefix = &current_line[..pos.character as usize];
            
            if let Some(bracket_idx) = prefix.rfind('(') {
                let func_name = prefix[..bracket_idx].split_whitespace().last().unwrap_or("").to_string();
                let active_parameter = prefix[bracket_idx..].matches(',').count() as u32;
                Some((func_name, active_parameter))
            } else {
                None
            }
        };

        if let Some((func_name, active_parameter)) = lookup_data {
            let state = self.state.lock().await;
            if let Some(syms) = state.symbol_index.get(&func_name) {
                if let Some(sym) = syms.first() {
                    if let Some(sig) = &sym.signature {
                        let params_str = sig.split('(').nth(1).unwrap_or("").trim_end_matches(')');
                        let parameter_infos: Vec<ParameterInformation> = params_str.split(',')
                            .map(|p| ParameterInformation { label: ParameterLabel::Simple(p.trim().to_string()), documentation: None })
                            .collect();

                        return Ok(Some(SignatureHelp {
                            signatures: vec![SignatureInformation {
                                label: sig.clone(),
                                documentation: None,
                                parameters: Some(parameter_infos),
                                active_parameter: Some(active_parameter),
                            }],
                            active_signature: Some(0),
                            active_parameter: Some(active_parameter),
                        }));
                    }
                }
            }
        }
        Ok(None)
    }

    async fn on_type_formatting(&self, params: DocumentOnTypeFormattingParams) -> Result<Option<Vec<TextEdit>>> {
        let uri = utils::sanitize_url(&params.text_document_position.text_document.uri);
        let position = params.text_document_position.position;
        
        if position.line == 0 { return Ok(None); }

        let path = utils::url_to_path(&uri);
        
        let prev_line = {
            let state = self.state.lock().await;
            let rope = match state.documents.get(&path) {
                Some(r) => r,
                None => return Ok(None),
            };
            let line_idx = (position.line - 1) as usize;
            if line_idx >= rope.len_lines() { return Ok(None); }
            
            rope.line(line_idx).to_string().trim().to_lowercase()
        };

        let mut edits = Vec::new();
        if (prev_line.starts_with("macro") || prev_line.starts_with("if") || prev_line.starts_with("class")) 
            && !prev_line.contains("end") && !prev_line.starts_with("//") {
            edits.push(TextEdit { range: Range::new(position, position), new_text: "End;".to_string() });
        }
        Ok(if edits.is_empty() { None } else { Some(edits) })
    }

    async fn code_action(&self, params: CodeActionParams) -> Result<Option<CodeActionResponse>> {
        let uri_ref = &params.text_document.uri;
        let range = params.range;

        let (lint_diagnostics, content) = {
            let state = self.state.lock().await;
            let path = utils::url_to_path(uri_ref);
            
            let content_str = match state.documents.get(&path) {
                Some(rope) => rope.to_string(),
                None => return Ok(None),
            };
            (state.linter.lint_file(&path, &content_str, false), content_str)
        };

        let mut actions = Vec::new();
        for diag in lint_diagnostics {
            let line_idx = (diag.line - 1) as usize;
            let byte_col = (diag.column - 1) as usize;
            
            let start_pos = utils::byte_pos_to_utf16_pos(&content, line_idx, byte_col);
            let end_pos = Position::new(start_pos.line, start_pos.character + diag.message.chars().count() as u32);
            
            let diag_range = Range::new(start_pos, end_pos);

            if diag_range.start.line == range.start.line && diag.fix.is_some() {
                let mut changes = HashMap::new();
                changes.insert(uri_ref.clone(), vec![TextEdit { 
                    range: diag_range, 
                    new_text: diag.fix.clone().unwrap() 
                }]);

                actions.push(CodeActionOrCommand::CodeAction(CodeAction {
                    title: format!("Fix: {}", diag.message),
                    kind: Some(CodeActionKind::QUICKFIX),
                    edit: Some(WorkspaceEdit { changes: Some(changes), ..Default::default() }),
                    ..Default::default()
                }));
            }
        }
        
        if actions.is_empty() { Ok(None) } else { Ok(Some(CodeActionResponse::from(actions))) }
    }

    async fn semantic_tokens_full(
        &self,
        params: SemanticTokensParams,
    ) -> Result<Option<SemanticTokensResult>> {
        let uri = params.text_document.uri;
        let path = utils::url_to_path(&uri);
        
        let state = self.state.lock().await;
        let content = state.documents.get(&path).map(|r| r.to_string()).unwrap_or_default();
        drop(state);

        let mut raw_tokens = Vec::new();
        let mut parser_guard = self.parser.lock().await;
        if let Some(tree) = parser_guard.parse(&content, None) {
            self.build_semantic_tokens(tree.root_node(), &content, &mut raw_tokens);
        }
        drop(parser_guard);

        raw_tokens.sort_by_key(|t| (t.0, t.1)); 
        raw_tokens.dedup_by_key(|t| (t.0, t.1));

        let mut data = Vec::new();
        let mut pre_line = 0;
        let mut pre_start = 0;

        for (line, start, length, token_type, modifiers) in raw_tokens {
            let delta_line = line - pre_line;
            let delta_start = if delta_line == 0 {
                start - pre_start
            } else {
                start
            };

            data.push(SemanticToken {
                delta_line,
                delta_start,
                length,
                token_type,
                token_modifiers_bitset: modifiers,
            });

            pre_line = line;
            pre_start = start;
        }

        Ok(Some(SemanticTokensResult::Tokens(SemanticTokens {
            result_id: None,
            data,
        })))
    }
}