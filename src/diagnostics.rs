use tree_sitter::{Query, QueryCursor, Parser, StreamingIterator};
use tower_lsp::lsp_types::{Diagnostic, DiagnosticSeverity, Range, Position};
use crate::parser::LANGUAGE;

pub struct Analyzer {
    query_bad_eq: Query,
}

impl Analyzer {
    pub fn new() -> Self {
        let query_source = r#"
            (if_statement 
                condition: (parenthesized_expression 
                    (assignment_expression) @bad_eq))
            (elif_statement 
                condition: (parenthesized_expression 
                    (assignment_expression) @bad_eq))
        "#;

        Self {
            query_bad_eq: Query::new(&*LANGUAGE, query_source).unwrap_or_else(|e| {
                if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open("lsp_panic.log") {
                    use std::io::Write;
                    let _ = writeln!(file, "ОШИБКА TREE-SITTER В DIAGNOSTICS: {:?}", e);
                }
                Query::new(&*LANGUAGE, "").unwrap()
            }),
        }
    }

    pub fn analyze(&self, content: &str) -> Vec<Diagnostic> {
        let mut parser = Parser::new();
        parser.set_language(&*LANGUAGE).ok();

        let tree = match parser.parse(content, None) {
            Some(t) => t,
            None => return Vec::new(),
        };

        let mut diagnostics = Vec::new();
        let mut cursor = QueryCursor::new();

        let mut matches = cursor.matches(&self.query_bad_eq, tree.root_node(), content.as_bytes());

        while let Some(m) = matches.next() {
            for capture in m.captures {
                let node = capture.node;
                let start = node.start_position();
                let end = node.end_position();

                diagnostics.push(Diagnostic {
                    range: Range {
                        start: Position::new(start.row as u32, start.column as u32),
                        end: Position::new(end.row as u32, end.column as u32),
                    },
                    severity: Some(DiagnosticSeverity::ERROR),
                    code: Some(tower_lsp::lsp_types::NumberOrString::String("RSL001".to_string())),
                    source: Some("RSL LSP".to_string()),
                    message: "Используйте '==' для сравнения. Одиночное '=' внутри условия запрещено.".to_string(),
                    ..Default::default()
                });
            }
        }
        diagnostics
    }
}