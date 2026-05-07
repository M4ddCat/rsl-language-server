mod server_impl;
mod parser;
mod state;
mod utils;
mod linter;
mod handler;
mod rules;
mod diagnostics;

use std::panic;
use std::fs::OpenOptions;
use std::io::Write;
use tower_lsp::{LspService, Server};
use std::sync::Arc;
use tokio::sync::Mutex;
use tree_sitter::Parser;

use crate::server_impl::RslLanguageServer;
use crate::state::ServerState;

#[tokio::main]
async fn main() {
    /*  FOR DEBUG
        std::panic::set_hook(Box::new(|panic_info| {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open("lsp_panic.log")
            .unwrap();

        let message = if let Some(s) = panic_info.payload().downcast_ref::<&str>() {
            s.to_string()
        } else if let Some(s) = panic_info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "Unknown panic".to_string()
        };

        let location = panic_info.location().map(|l| format!("at {}:{}", l.file(), l.line())).unwrap_or_default();
        
        use std::io::Write;
        writeln!(file, "PANIC: {} {}", message, location).unwrap();
    }));*/

    panic::set_hook(Box::new(|panic_info| {
        if let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open("rsl-lsp-crash.log") 
        {
            let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
            let _ = writeln!(file, "[{}] КРИТИЧЕСКАЯ ОШИБКА LSP:", timestamp);
            let _ = writeln!(file, "{:#?}", panic_info);
            let _ = writeln!(file, "----------------------------------------");
        }
    }));

    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();

    let (service, socket) = LspService::new(|client| {
        let mut parser = Parser::new();
        parser.set_language(&tree_sitter_rsl::language()).expect("Failed to load RSL grammar");

        RslLanguageServer {
            client,
            state: Arc::new(Mutex::new(ServerState::new())),
            parser: Arc::new(Mutex::new(parser)),
        }
    });

    Server::new(stdin, stdout, socket).serve(service).await;
}