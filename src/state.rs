use std::collections::HashMap;
use std::path::PathBuf;
use tower_lsp::lsp_types::{Range, SymbolKind as LspSymbolKind, CompletionItem}; 
use ropey::Rope;
use crate::linter::Linter;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolKind {
    Class,
    Macro,
    Variable,
}

impl Into<LspSymbolKind> for SymbolKind {
    fn into(self) -> LspSymbolKind {
        match self {
            SymbolKind::Class => LspSymbolKind::CLASS,
            SymbolKind::Macro => LspSymbolKind::METHOD, 
            SymbolKind::Variable => LspSymbolKind::VARIABLE,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Symbol {
    pub name: String,
    pub file: PathBuf,
    pub line: u32,
    pub character: u32,
    pub kind: SymbolKind,
    pub signature: Option<String>,
    pub documentation: Option<String>,
    pub children: Vec<Symbol>,
    pub full_range: Range,
}

pub struct ServerState {
    pub documents: HashMap<PathBuf, Rope>,
    pub symbols_by_file: HashMap<PathBuf, Vec<Symbol>>,
    pub symbol_index: HashMap<String, Vec<Symbol>>,
    pub linter: Linter,
    pub completion_cache: Vec<CompletionItem>,
    pub imports_by_file: HashMap<PathBuf, Vec<String>>,
}

impl ServerState {
    pub fn new() -> Self {
        Self {
            documents: HashMap::new(),
            symbols_by_file: HashMap::new(),
            symbol_index: HashMap::new(),
            linter: Linter::new(Vec::new()), 
            completion_cache: Vec::new(),
            imports_by_file: HashMap::new(),
        }
    }

    pub fn update_file_symbols(&mut self, path: PathBuf, symbols: Vec<Symbol>) {
        self.symbol_index.retain(|_, syms| {
            syms.retain(|s| s.file != path);
            !syms.is_empty()
        });

        for sym in &symbols {
            self.symbol_index
                .entry(sym.name.clone())
                .or_insert_with(Vec::new)
                .push(sym.clone());
        }
        
        self.symbols_by_file.insert(path, symbols);
    }
}