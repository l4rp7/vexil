//! Interactive stdin/stdout binary (`vexil-repl`) for Vexil's Live Oracle REPL.

use std::io::{self, BufRead, Write};
use vexil_repl::{ReplOutputKind, ReplSession};

fn brace_delta(line: &str) -> i32 {
    let mut delta = 0i32;
    let mut in_str = false;
    let mut escaped = false;
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            break;
        }
        match b {
            b'"' => in_str = true,
            b'{' => delta += 1,
            b'}' => delta -= 1,
            _ => {}
        }
        i += 1;
    }
    delta
}

fn main() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let mut reader = stdin.lock();

    let _ = writeln!(
        out,
        "Vexil v0.4 Interactive REPL & Live Oracle (type :help for commands, :quit to exit)"
    );
    let _ = out.flush();

    let mut session = ReplSession::new();
    let mut buf = String::new();
    let mut pending = String::new();
    let mut open_braces = 0i32;

    loop {
        let prompt = if pending.is_empty() { "vxl> " } else { "...> " };
        let _ = write!(out, "{}", prompt);
        let _ = out.flush();

        buf.clear();
        match reader.read_line(&mut buf) {
            Ok(0) => {
                // EOF reached; flush any pending multi-line input before exiting.
                if !pending.trim().is_empty() {
                    let res = session.eval_line(&pending);
                    if !res.text.is_empty() {
                        let _ = writeln!(out, "{}", res.text);
                    }
                }
                break;
            }
            Ok(_) => {
                let line = buf.trim_end_matches(&['\r', '\n'][..]);
                if pending.is_empty() && line.trim().starts_with(':') {
                    let res = session.eval_line(line);
                    if !res.text.is_empty() {
                        let _ = writeln!(out, "{}", res.text);
                    }
                    if res.should_quit {
                        break;
                    }
                    continue;
                }

                if !pending.is_empty() {
                    pending.push('\n');
                }
                pending.push_str(line);
                open_braces += brace_delta(line);

                if open_braces > 0 {
                    continue;
                }

                let input = std::mem::take(&mut pending);
                open_braces = 0;

                let res = session.eval_line(&input);
                match res.kind {
                    ReplOutputKind::Empty => {}
                    ReplOutputKind::Diagnostic => {
                        if !res.text.is_empty() {
                            let _ = writeln!(out, "{}", res.text);
                        }
                        if let Some(json) = res.oracle_json {
                            let _ = writeln!(out, "{}", json);
                        }
                    }
                    _ => {
                        if !res.text.is_empty() {
                            let _ = writeln!(out, "{}", res.text);
                        }
                    }
                }
                if res.should_quit {
                    break;
                }
            }
            Err(e) => {
                let _ = writeln!(out, "stdin read error: {}", e);
                break;
            }
        }
    }
}
