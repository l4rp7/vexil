//! `vexild` — Vexil's AI-First Language Server Protocol (LSP 3.17) stdio daemon.

use std::io;
use std::process;
use vexil_lsp::VexilServer;

fn main() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();

    let mut server = VexilServer::new();
    match server.run_stdio(&mut reader, &mut writer) {
        Ok(code) => process::exit(code),
        Err(err) => {
            eprintln!("vexild fatal I/O error: {}", err);
            process::exit(1);
        }
    }
}
