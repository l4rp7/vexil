//! Direct pure-Rust WebAssembly binary emitter for pure integer (`i64`) and boolean (`i32`) Vexil functions.
//! Emits standard `.wasm` binaries runnable directly in Node.js V8 and browsers with zero external toolchain.

use std::collections::HashMap;
use vexil_ast::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum WasmVal {
    I64,
    I32,
}

impl WasmVal {
    fn byte(self) -> u8 {
        match self {
            WasmVal::I64 => 0x7e,
            WasmVal::I32 => 0x7f,
        }
    }
}

fn wasm_ty(ty: &TypeExpr) -> Option<WasmVal> {
    match ty {
        TypeExpr::Int => Some(WasmVal::I64),
        TypeExpr::Bool => Some(WasmVal::I32),
        _ => None,
    }
}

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

fn infer_expr_val(e: &Expr, local_tys: &HashMap<String, WasmVal>, fn_ret_tys: &HashMap<&str, WasmVal>) -> WasmVal {
    match &e.kind {
        ExprKind::Bool(_) => WasmVal::I32,
        ExprKind::Var(n) => *local_tys.get(n).unwrap_or(&WasmVal::I64),
        ExprKind::Unary { op: UnOp::Not, .. } => WasmVal::I32,
        ExprKind::Binary { op, .. } => match op {
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge | BinOp::And | BinOp::Or => WasmVal::I32,
            _ => WasmVal::I64,
        },
        ExprKind::Call { callee, .. } => *fn_ret_tys.get(callee.as_str()).unwrap_or(&WasmVal::I64),
        _ => WasmVal::I64,
    }
}

pub fn emit_wasm(m: &Module) -> Result<Vec<u8>, String> {
    // Select pure int/bool functions for direct wasm32 export
    let fns: Vec<&FnDecl> = m.functions.iter()
        .filter(|f| f.effects.is_empty()
            && f.name != "main"
            && wasm_ty(&f.ret_ty).is_some()
            && f.params.iter().all(|p| wasm_ty(&p.ty).is_some()))
        .collect();
    if fns.is_empty() {
        return Err("no pure `int`/`bool` functions found for direct WASM emission".into());
    }

    let fn_indices: HashMap<&str, u32> = fns.iter().enumerate().map(|(i, f)| (f.name.as_str(), i as u32)).collect();
    let fn_ret_tys: HashMap<&str, WasmVal> = fns.iter().map(|f| (f.name.as_str(), wasm_ty(&f.ret_ty).unwrap())).collect();

    // 1. Type Section (id = 1)
    let mut type_sec = Vec::new();
    encode_u32_leb(fns.len() as u32, &mut type_sec);
    for f in &fns {
        type_sec.push(0x60);
        encode_u32_leb(f.params.len() as u32, &mut type_sec);
        for p in &f.params {
            type_sec.push(wasm_ty(&p.ty).unwrap().byte());
        }
        encode_u32_leb(1, &mut type_sec);
        type_sec.push(wasm_ty(&f.ret_ty).unwrap().byte());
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
        exp_sec.push(0x00);
        encode_u32_leb(i as u32, &mut exp_sec);
    }

    // 4. Code Section (id = 10)
    let mut code_sec = Vec::new();
    encode_u32_leb(fns.len() as u32, &mut code_sec);
    for f in &fns {
        let mut locals: HashMap<String, u32> = HashMap::new();
        let mut local_tys: HashMap<String, WasmVal> = HashMap::new();
        for (i, p) in f.params.iter().enumerate() {
            locals.insert(p.name.clone(), i as u32);
            local_tys.insert(p.name.clone(), wasm_ty(&p.ty).unwrap());
        }
        let mut extra_decls: Vec<WasmVal> = Vec::new();
        let mut for_counter = 0u32;
        collect_locals(&f.body, &mut locals, &mut local_tys, &fn_ret_tys, &mut extra_decls, &mut for_counter);

        let mut body = Vec::new();
        encode_u32_leb(extra_decls.len() as u32, &mut body);
        for ty in &extra_decls {
            encode_u32_leb(1, &mut body);
            body.push(ty.byte());
        }

        let ret_val = wasm_ty(&f.ret_ty).unwrap();
        let mut emit_for_counter = 0u32;
        emit_stmts_wasm(&f.body, &locals, &local_tys, &fn_indices, &fn_ret_tys, ret_val, &mut emit_for_counter, &mut body)?;
        match ret_val {
            WasmVal::I64 => { body.push(0x42); encode_i64_sleb(0, &mut body); }
            WasmVal::I32 => { body.push(0x41); encode_u32_leb(0, &mut body); }
        }
        body.push(0x0b); // end func

        encode_u32_leb(body.len() as u32, &mut code_sec);
        code_sec.extend_from_slice(&body);
    }

    let mut wasm = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
    push_section(1, &type_sec, &mut wasm);
    push_section(3, &func_sec, &mut wasm);
    push_section(7, &exp_sec, &mut wasm);
    push_section(10, &code_sec, &mut wasm);
    Ok(wasm)
}

fn ensure_local(
    name: &str,
    ty: WasmVal,
    locals: &mut HashMap<String, u32>,
    local_tys: &mut HashMap<String, WasmVal>,
    extra: &mut Vec<WasmVal>,
) {
    if !locals.contains_key(name) {
        let idx = locals.len() as u32;
        locals.insert(name.to_string(), idx);
        local_tys.insert(name.to_string(), ty);
        extra.push(ty);
    }
}

fn collect_locals(
    stmts: &[Stmt],
    locals: &mut HashMap<String, u32>,
    local_tys: &mut HashMap<String, WasmVal>,
    fn_ret_tys: &HashMap<&str, WasmVal>,
    extra: &mut Vec<WasmVal>,
    for_counter: &mut u32,
) {
    for st in stmts {
        match st {
            Stmt::Let { name, ty, value, .. } => {
                let vty = ty.as_ref().and_then(wasm_ty).unwrap_or_else(|| infer_expr_val(value, local_tys, fn_ret_tys));
                ensure_local(name, vty, locals, local_tys, extra);
            }
            Stmt::If { then_body, else_body, .. } => {
                collect_locals(then_body, locals, local_tys, fn_ret_tys, extra, for_counter);
                collect_locals(else_body, locals, local_tys, fn_ret_tys, extra, for_counter);
            }
            Stmt::While { body, .. } => collect_locals(body, locals, local_tys, fn_ret_tys, extra, for_counter),
            Stmt::ForRange { var, body, .. } => {
                ensure_local(var, WasmVal::I64, locals, local_tys, extra);
                let end_name = format!("__for_end_{}", *for_counter);
                *for_counter += 1;
                ensure_local(&end_name, WasmVal::I64, locals, local_tys, extra);
                collect_locals(body, locals, local_tys, fn_ret_tys, extra, for_counter);
            }
            Stmt::Match { arms, .. } => {
                for arm in arms {
                    collect_locals(&arm.body, locals, local_tys, fn_ret_tys, extra, for_counter);
                }
            }
            _ => {}
        }
    }
}

fn emit_stmts_wasm(
    stmts: &[Stmt],
    locals: &HashMap<String, u32>,
    local_tys: &HashMap<String, WasmVal>,
    fn_indices: &HashMap<&str, u32>,
    fn_ret_tys: &HashMap<&str, WasmVal>,
    ret_val: WasmVal,
    for_counter: &mut u32,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    for st in stmts {
        match st {
            Stmt::Let { name, value, .. } | Stmt::Assign { name, value, .. } => {
                emit_expr_wasm(value, locals, local_tys, fn_indices, fn_ret_tys, out)?;
                let idx = *locals.get(name).ok_or_else(|| format!("unknown local {}", name))?;
                out.push(0x21);
                encode_u32_leb(idx, out);
            }
            Stmt::Guard { cond, else_stmt, .. } => {
                emit_expr_wasm(cond, locals, local_tys, fn_indices, fn_ret_tys, out)?;
                out.push(0x45); // i32.eqz
                out.push(0x04);
                out.push(0x40);
                emit_stmts_wasm(std::slice::from_ref(else_stmt.as_ref()), locals, local_tys, fn_indices, fn_ret_tys, ret_val, for_counter, out)?;
                out.push(0x0b);
            }
            Stmt::If { cond, then_body, else_body, .. } => {
                emit_expr_wasm(cond, locals, local_tys, fn_indices, fn_ret_tys, out)?;
                out.push(0x04);
                out.push(0x40);
                emit_stmts_wasm(then_body, locals, local_tys, fn_indices, fn_ret_tys, ret_val, for_counter, out)?;
                if !else_body.is_empty() {
                    out.push(0x05);
                    emit_stmts_wasm(else_body, locals, local_tys, fn_indices, fn_ret_tys, ret_val, for_counter, out)?;
                }
                out.push(0x0b);
            }
            Stmt::While { cond, body, .. } => {
                out.push(0x02); out.push(0x40);
                out.push(0x03); out.push(0x40);
                emit_expr_wasm(cond, locals, local_tys, fn_indices, fn_ret_tys, out)?;
                out.push(0x45);
                out.push(0x0d); encode_u32_leb(1, out);
                emit_stmts_wasm(body, locals, local_tys, fn_indices, fn_ret_tys, ret_val, for_counter, out)?;
                out.push(0x0c); encode_u32_leb(0, out);
                out.push(0x0b);
                out.push(0x0b);
            }
            Stmt::ForRange { var, start, end, body, .. } => {
                let var_idx = *locals.get(var).ok_or_else(|| format!("unknown loop var {}", var))?;
                let end_name = format!("__for_end_{}", *for_counter);
                *for_counter += 1;
                let end_idx = *locals.get(&end_name).ok_or_else(|| format!("unknown loop end {}", end_name))?;

                emit_expr_wasm(start, locals, local_tys, fn_indices, fn_ret_tys, out)?;
                out.push(0x21); encode_u32_leb(var_idx, out);
                emit_expr_wasm(end, locals, local_tys, fn_indices, fn_ret_tys, out)?;
                out.push(0x21); encode_u32_leb(end_idx, out);

                out.push(0x02); out.push(0x40);
                out.push(0x03); out.push(0x40);
                out.push(0x20); encode_u32_leb(var_idx, out);
                out.push(0x20); encode_u32_leb(end_idx, out);
                out.push(0x53); // i64.lt_s
                out.push(0x45);
                out.push(0x0d); encode_u32_leb(1, out);

                emit_stmts_wasm(body, locals, local_tys, fn_indices, fn_ret_tys, ret_val, for_counter, out)?;

                out.push(0x20); encode_u32_leb(var_idx, out);
                out.push(0x42); encode_i64_sleb(1, out);
                out.push(0x7c);
                out.push(0x21); encode_u32_leb(var_idx, out);

                out.push(0x0c); encode_u32_leb(0, out);
                out.push(0x0b);
                out.push(0x0b);
            }
            Stmt::Return { value: Some(v), .. } => {
                emit_expr_wasm(v, locals, local_tys, fn_indices, fn_ret_tys, out)?;
                out.push(0x0f);
            }
            Stmt::Return { value: None, .. } => {
                match ret_val {
                    WasmVal::I64 => { out.push(0x42); encode_i64_sleb(0, out); }
                    WasmVal::I32 => { out.push(0x41); encode_u32_leb(0, out); }
                }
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
    local_tys: &HashMap<String, WasmVal>,
    fn_indices: &HashMap<&str, u32>,
    fn_ret_tys: &HashMap<&str, WasmVal>,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    match &e.kind {
        ExprKind::Int(v) => {
            out.push(0x42);
            encode_i64_sleb(*v, out);
        }
        ExprKind::Bool(b) => {
            out.push(0x41);
            encode_u32_leb(if *b { 1 } else { 0 }, out);
        }
        ExprKind::Var(n) => {
            let idx = *locals.get(n).ok_or_else(|| format!("unknown var {}", n))?;
            out.push(0x20);
            encode_u32_leb(idx, out);
        }
        ExprKind::Unary { op: UnOp::Neg, expr } => {
            out.push(0x42); encode_i64_sleb(0, out);
            emit_expr_wasm(expr, locals, local_tys, fn_indices, fn_ret_tys, out)?;
            out.push(0x7d);
        }
        ExprKind::Unary { op: UnOp::Not, expr } => {
            emit_expr_wasm(expr, locals, local_tys, fn_indices, fn_ret_tys, out)?;
            out.push(0x45);
        }
        ExprKind::Binary { op, lhs, rhs } => {
            let lhs_ty = infer_expr_val(lhs, local_tys, fn_ret_tys);
            emit_expr_wasm(lhs, locals, local_tys, fn_indices, fn_ret_tys, out)?;
            emit_expr_wasm(rhs, locals, local_tys, fn_indices, fn_ret_tys, out)?;
            let opcode = match (op, lhs_ty) {
                (BinOp::Add, _) => 0x7c,
                (BinOp::Sub, _) => 0x7d,
                (BinOp::Mul, _) => 0x7e,
                (BinOp::Div, _) => 0x7f,
                (BinOp::Mod, _) => 0x81,
                (BinOp::Eq, WasmVal::I32) => 0x46, // i32.eq
                (BinOp::Ne, WasmVal::I32) => 0x47, // i32.ne
                (BinOp::Eq, WasmVal::I64) => 0x51, // i64.eq
                (BinOp::Ne, WasmVal::I64) => 0x52, // i64.ne
                (BinOp::Lt, _) => 0x53,
                (BinOp::Gt, _) => 0x55,
                (BinOp::Le, _) => 0x57,
                (BinOp::Ge, _) => 0x59,
                (BinOp::And, _) => 0x71,
                (BinOp::Or, _) => 0x72,
            };
            out.push(opcode);
        }
        ExprKind::Call { callee, args } => {
            for a in args {
                emit_expr_wasm(a, locals, local_tys, fn_indices, fn_ret_tys, out)?;
            }
            let fidx = *fn_indices.get(callee.as_str()).ok_or_else(|| format!("unknown wasm callee {}", callee))?;
            out.push(0x10);
            encode_u32_leb(fidx, out);
        }
        other => return Err(format!("unsupported expr in direct WASM emitter (int/bool pure subset): {:?}", other)),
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

    #[test]
    fn emit_wasm_bool_predicate_function() {
        let sp = Span { start: 0, end: 0, line: 1, col: 1 };
        let m = Module {
            name: None,
            structs: vec![],
            enums: vec![],
            tests: vec![],
            functions: vec![FnDecl {
                name: "is_even".into(),
                params: vec![Param { name: "n".into(), ownership: Ownership::Let, ty: TypeExpr::Int, span: sp }],
                effects: vec![],
                ret_ty: TypeExpr::Bool,
                pre_conds: vec![],
                post_conds: vec![],
                body: vec![Stmt::Return {
                    value: Some(Expr {
                        kind: ExprKind::Binary {
                            op: BinOp::Eq,
                            lhs: Box::new(Expr {
                                kind: ExprKind::Binary {
                                    op: BinOp::Mod,
                                    lhs: Box::new(Expr { kind: ExprKind::Var("n".into()), span: sp }),
                                    rhs: Box::new(Expr { kind: ExprKind::Int(2), span: sp }),
                                },
                                span: sp,
                            }),
                            rhs: Box::new(Expr { kind: ExprKind::Int(0), span: sp }),
                        },
                        span: sp,
                    }),
                    span: sp,
                }],
                span: sp,
            }],
        };
        let bytes = emit_wasm(&m).expect("wasm bool emission should succeed");
        assert_eq!(&bytes[..4], b"\0asm");
    }
}
