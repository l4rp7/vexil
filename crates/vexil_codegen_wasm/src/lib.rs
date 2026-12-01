//! Direct pure-Rust WebAssembly 2.0 binary emitter for pure integer Vexil functions.
//! Emits standard `.wasm` binaries runnable directly in Node.js V8 and browsers with zero external toolchain.

use std::collections::HashMap;
use vexil_ast::*;

fn encode_u32_leb(mut v: u32, out: &mut Vec<u8>) {
    loop {
        let mut byte = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 { byte |= 0x80; }
        out.push(byte);
        if v == 0 { break; }
    }
}

fn encode_i64_sleb(mut v: i64, out: &mut Vec<u8>) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        let done = (v == 0 && (byte & 0x40) == 0) || (v == -1 && (byte & 0x40) != 0);
        out.push(if done { byte } else { byte | 0x80 });
        if done { break; }
    }
}

fn push_section(id: u8, payload: &[u8], out: &mut Vec<u8>) {
    out.push(id);
    encode_u32_leb(payload.len() as u32, out);
    out.extend_from_slice(payload);
}

pub fn emit_wasm(m: &Module) -> Result<Vec<u8>, String> {
    // Select pure int -> int functions for direct wasm32 export
    let fns: Vec<&FnDecl> = m.functions.iter()
        .filter(|f| f.effects.is_empty()
            && f.name != "main"
            && matches!(f.ret_ty, TypeExpr::Int)
            && f.params.iter().all(|p| matches!(p.ty, TypeExpr::Int)))
        .collect();
    if fns.is_empty() {
        return Err("no pure `int -> int` functions found for direct WASM emission".into());
    }

    let fn_indices: HashMap<&str, u32> = fns.iter().enumerate().map(|(i, f)| (f.name.as_str(), i as u32)).collect();

    // 1. Type Section (id = 1): one type per function `(i64...) -> i64`
    let mut type_sec = Vec::new();
    encode_u32_leb(fns.len() as u32, &mut type_sec);
    for f in &fns {
        type_sec.push(0x60); // func type
        encode_u32_leb(f.params.len() as u32, &mut type_sec);
        for _ in &f.params { type_sec.push(0x7e); } // i64
        encode_u32_leb(1, &mut type_sec);
        type_sec.push(0x7e); // i64 return
    }

    // 2. Function Section (id = 3)
    let mut func_sec = Vec::new();
    encode_u32_leb(fns.len() as u32, &mut func_sec);
    for i in 0..fns.len() {
        encode_u32_leb(i as u32, &mut func_sec);
    }

    // 3. Export Section (id = 7)
    let mut exp_sec = Vec::new();
    encode_u32_leb(fns.len() as u32, &mut exp_sec);
    for (i, f) in fns.iter().enumerate() {
        encode_u32_leb(f.name.len() as u32, &mut exp_sec);
        exp_sec.extend_from_slice(f.name.as_bytes());
        exp_sec.push(0x00); // func export
        encode_u32_leb(i as u32, &mut exp_sec);
    }

    // 4. Code Section (id = 10)
    let mut code_sec = Vec::new();
    encode_u32_leb(fns.len() as u32, &mut code_sec);
    for f in &fns {
        let mut locals: HashMap<String, u32> = HashMap::new();
        for (i, p) in f.params.iter().enumerate() {
            locals.insert(p.name.clone(), i as u32);
        }
        let mut extra_locals = 0u32;
        let mut for_counter = 0u32;
        collect_locals(&f.body, &mut locals, &mut extra_locals, &mut for_counter);

        let mut body = Vec::new();
        if extra_locals > 0 {
            encode_u32_leb(1, &mut body); // 1 local group
            encode_u32_leb(extra_locals, &mut body);
            body.push(0x7e); // i64
        } else {
            encode_u32_leb(0, &mut body);
        }

        let mut emit_for_counter = 0u32;
        emit_stmts_wasm(&f.body, &locals, &fn_indices, &mut emit_for_counter, &mut body)?;
        // Fallback i64.const 0 if control reaches end
        body.push(0x42);
        encode_i64_sleb(0, &mut body);
        body.push(0x0b); // end func

        encode_u32_leb(body.len() as u32, &mut code_sec);
        code_sec.extend_from_slice(&body);
    }

    let mut wasm = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]; // \0asm v1
    push_section(1, &type_sec, &mut wasm);
    push_section(3, &func_sec, &mut wasm);
    push_section(7, &exp_sec, &mut wasm);
    push_section(10, &code_sec, &mut wasm);
    Ok(wasm)
}

fn ensure_local(name: &str, locals: &mut HashMap<String, u32>, extra: &mut u32) {
    if !locals.contains_key(name) {
        let idx = locals.len() as u32;
        locals.insert(name.to_string(), idx);
        *extra += 1;
    }
}

fn collect_locals(stmts: &[Stmt], locals: &mut HashMap<String, u32>, extra: &mut u32, for_counter: &mut u32) {
    for st in stmts {
        match st {
            Stmt::Let { name, .. } => ensure_local(name, locals, extra),
            Stmt::If { then_body, else_body, .. } => {
                collect_locals(then_body, locals, extra, for_counter);
                collect_locals(else_body, locals, extra, for_counter);
            }
            Stmt::While { body, .. } => collect_locals(body, locals, extra, for_counter),
            Stmt::ForRange { var, body, .. } => {
                ensure_local(var, locals, extra);
                let end_name = format!("__for_end_{}", *for_counter);
                *for_counter += 1;
                ensure_local(&end_name, locals, extra);
                collect_locals(body, locals, extra, for_counter);
            }
            Stmt::Match { arms, .. } => {
                for arm in arms {
                    collect_locals(&arm.body, locals, extra, for_counter);
                }
            }
            _ => {}
        }
    }
}

fn emit_stmts_wasm(
    stmts: &[Stmt],
    locals: &HashMap<String, u32>,
    fn_indices: &HashMap<&str, u32>,
    for_counter: &mut u32,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    for st in stmts {
        match st {
            Stmt::Let { name, value, .. } | Stmt::Assign { name, value, .. } => {
                emit_expr_wasm(value, locals, fn_indices, out)?;
                let idx = *locals.get(name).ok_or_else(|| format!("unknown local {}", name))?;
                out.push(0x21); // local.set
                encode_u32_leb(idx, out);
            }
            Stmt::Guard { cond, else_stmt, .. } => {
                emit_expr_wasm(cond, locals, fn_indices, out)?;
                out.push(0x45); // i32.eqz
                out.push(0x04); // if void
                out.push(0x40);
                emit_stmts_wasm(std::slice::from_ref(else_stmt.as_ref()), locals, fn_indices, for_counter, out)?;
                out.push(0x0b); // end if
            }
            Stmt::If { cond, then_body, else_body, .. } => {
                emit_expr_wasm(cond, locals, fn_indices, out)?;
                out.push(0x04); // if void
                out.push(0x40);
                emit_stmts_wasm(then_body, locals, fn_indices, for_counter, out)?;
                if !else_body.is_empty() {
                    out.push(0x05); // else
                    emit_stmts_wasm(else_body, locals, fn_indices, for_counter, out)?;
                }
                out.push(0x0b); // end
            }
            Stmt::While { cond, body, .. } => {
                out.push(0x02); out.push(0x40); // block $exit
                out.push(0x03); out.push(0x40); // loop $top
                emit_expr_wasm(cond, locals, fn_indices, out)?;
                out.push(0x45); // i32.eqz
                out.push(0x0d); encode_u32_leb(1, out); // br_if $exit
                emit_stmts_wasm(body, locals, fn_indices, for_counter, out)?;
                out.push(0x0c); encode_u32_leb(0, out); // br $top
                out.push(0x0b); // end loop
                out.push(0x0b); // end block
            }
            Stmt::ForRange { var, start, end, body, .. } => {
                let var_idx = *locals.get(var).ok_or_else(|| format!("unknown loop var {}", var))?;
                let end_name = format!("__for_end_{}", *for_counter);
                *for_counter += 1;
                let end_idx = *locals.get(&end_name).ok_or_else(|| format!("unknown loop end {}", end_name))?;

                // var = start; end_tmp = end;
                emit_expr_wasm(start, locals, fn_indices, out)?;
                out.push(0x21); encode_u32_leb(var_idx, out);
                emit_expr_wasm(end, locals, fn_indices, out)?;
                out.push(0x21); encode_u32_leb(end_idx, out);

                out.push(0x02); out.push(0x40); // block $exit
                out.push(0x03); out.push(0x40); // loop $top
                // if !(var < end_tmp) break
                out.push(0x20); encode_u32_leb(var_idx, out);
                out.push(0x20); encode_u32_leb(end_idx, out);
                out.push(0x53); // i64.lt_s
                out.push(0x45); // i32.eqz
                out.push(0x0d); encode_u32_leb(1, out); // br_if $exit

                emit_stmts_wasm(body, locals, fn_indices, for_counter, out)?;

                // var = var + 1
                out.push(0x20); encode_u32_leb(var_idx, out);
                out.push(0x42); encode_i64_sleb(1, out);
                out.push(0x7c); // i64.add
                out.push(0x21); encode_u32_leb(var_idx, out);

                out.push(0x0c); encode_u32_leb(0, out); // br $top
                out.push(0x0b); // end loop
                out.push(0x0b); // end block
            }
            Stmt::Return { value: Some(v), .. } => {
                emit_expr_wasm(v, locals, fn_indices, out)?;
                out.push(0x0f); // return
            }
            Stmt::Return { value: None, .. } => {
                out.push(0x42); encode_i64_sleb(0, out);
                out.push(0x0f);
            }
            _ => {}
        }
    }
    Ok(())
}

fn emit_expr_wasm(
    e: &Expr,
    locals: &HashMap<String, u32>,
    fn_indices: &HashMap<&str, u32>,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    match &e.kind {
        ExprKind::Int(v) => {
            out.push(0x42); // i64.const
            encode_i64_sleb(*v, out);
        }
        ExprKind::Bool(b) => {
            out.push(0x41); // i32.const
            encode_u32_leb(if *b { 1 } else { 0 }, out);
        }
        ExprKind::Var(n) => {
            let idx = *locals.get(n).ok_or_else(|| format!("unknown var {}", n))?;
            out.push(0x20); // local.get
            encode_u32_leb(idx, out);
        }
        ExprKind::Unary { op: UnOp::Neg, expr } => {
            out.push(0x42); encode_i64_sleb(0, out);
            emit_expr_wasm(expr, locals, fn_indices, out)?;
            out.push(0x7d); // i64.sub
        }
        ExprKind::Unary { op: UnOp::Not, expr } => {
            emit_expr_wasm(expr, locals, fn_indices, out)?;
            out.push(0x45); // i32.eqz
        }
        ExprKind::Binary { op, lhs, rhs } => {
            emit_expr_wasm(lhs, locals, fn_indices, out)?;
            emit_expr_wasm(rhs, locals, fn_indices, out)?;
            let opcode = match op {
                BinOp::Add => 0x7c, // i64.add
                BinOp::Sub => 0x7d, // i64.sub
                BinOp::Mul => 0x7e, // i64.mul
                BinOp::Div => 0x7f, // i64.div_s
                BinOp::Mod => 0x81, // i64.rem_s
                BinOp::Eq => 0x51,  // i64.eq
                BinOp::Ne => 0x52,  // i64.ne
                BinOp::Lt => 0x53,  // i64.lt_s
                BinOp::Gt => 0x55,  // i64.gt_s
                BinOp::Le => 0x57,  // i64.le_s
                BinOp::Ge => 0x59,  // i64.ge_s
                BinOp::And => 0x71, // i32.and
                BinOp::Or => 0x72,  // i32.or
            };
            out.push(opcode);
        }
        ExprKind::Call { callee, args } => {
            for a in args {
                emit_expr_wasm(a, locals, fn_indices, out)?;
            }
            let fidx = *fn_indices.get(callee.as_str()).ok_or_else(|| format!("unknown wasm callee {}", callee))?;
            out.push(0x10); // call
            encode_u32_leb(fidx, out);
        }
        other => return Err(format!("unsupported expr in v0.3 direct WASM emitter: {:?}", other)),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emit_wasm_for_range_function() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let m = Module {
            name: None,
            structs: vec![],
            enums: vec![],
            tests: vec![],
            functions: vec![FnDecl {
                name: "sum_to".into(),
                params: vec![Param { name: "n".into(), ownership: Ownership::Let, ty: TypeExpr::Int, span: sp }],
                effects: vec![],
                ret_ty: TypeExpr::Int,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![
                    Stmt::Let {
                        name: "acc".into(),
                        ownership: Ownership::Mut,
                        ty: None,
                        value: Expr { kind: ExprKind::Int(0), span: sp },
                        span: sp,
                    },
                    Stmt::ForRange {
                        var: "i".into(),
                        start: Expr { kind: ExprKind::Int(0), span: sp },
                        end: Expr { kind: ExprKind::Var("n".into()), span: sp },
                        body: vec![Stmt::Assign {
                            name: "acc".into(),
                            value: Expr {
                                kind: ExprKind::Binary {
                                    op: BinOp::Add,
                                    lhs: Box::new(Expr { kind: ExprKind::Var("acc".into()), span: sp }),
                                    rhs: Box::new(Expr { kind: ExprKind::Var("i".into()), span: sp }),
                                },
                                span: sp,
                            },
                            span: sp,
                        }],
                        span: sp,
                    },
                    Stmt::Return { value: Some(Expr { kind: ExprKind::Var("acc".into()), span: sp }), span: sp },
                ],
                span: sp,
            }],
        };
        let bytes = emit_wasm(&m).expect("wasm emission should succeed");
        assert_eq!(&bytes[..4], b"\0asm");
    }
}
