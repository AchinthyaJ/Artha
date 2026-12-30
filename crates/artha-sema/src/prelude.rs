//! Lower hosted built-ins to ordinary checked Artha calls and scoped temporaries.
use super::*;

impl FnChecker<'_> {
    pub(super) fn builtin(&mut self, name: &str, args: Vec<HirExpr>, span: Span) -> HirExpr {
        let Some(sig) = self.interner.lookup(name).and_then(|s| match self.mod_env.lookup_fn(self.file, s) {
            modules::Lookup::Found(sig) => Some(sig),
            _ => None,
        }) else {
            self.diags
                .error("E0425", format!("missing prelude function '{name}'"), span);
            return HirExpr {
                kind: HirExprKind::Error,
                ty: TypeInterner::ERROR,
                span,
            };
        };
        if args.len() != sig.params.len() {
            self.diags.error(
                "E0061",
                format!("incorrect arity for prelude function '{name}'"),
                span,
            );
            return HirExpr {
                kind: HirExprKind::Error,
                ty: TypeInterner::ERROR,
                span,
            };
        }
        let args = args
            .into_iter()
            .zip(&sig.params)
            .map(|(expr, &(mode, ty))| {
                self.expect_ty(ty, expr.ty, expr.span);
                HirCallArg {
                    mode,
                    span: expr.span,
                    expr,
                }
            })
            .collect();
        HirExpr {
            kind: HirExprKind::Call {
                callee: sig.id,
                args,
            },
            ty: sig.ret,
            span,
        }
    }

    // Keep generated bindings out of source name lookup.
    pub(super) fn temp(&mut self, init: HirExpr, stmts: &mut Vec<HirStmt>) -> HirExpr {
        let (ty, span) = (init.ty, init.span);
        let local = LocalId(self.locals.len() as u32);
        self.locals.push(HirLocal {
            id: local,
            name: self.temp_name,
            ty,
            mutable: true,
            is_param_inout: false,
            derived_from_local: false,
            span,
        });
        stmts.push(HirStmt::Let { local, init, span });
        HirExpr {
            kind: HirExprKind::Local(local),
            ty,
            span,
        }
    }

    pub(super) fn bytes(
        &mut self,
        bytes: Vec<u8>,
        expected: Option<TypeId>,
        span: Span,
    ) -> HirExpr {
        if expected.is_some()
            && expected == self.types.string
            && std::str::from_utf8(&bytes).is_err()
        {
            self.diags.error("E0009", "str requires valid UTF-8", span);
        }
        let len = bytes.len();
        let ty = self.types.intern(TypeKind::RawPtr {
            mutable: false,
            inner: TypeInterner::U8,
        });
        let raw = HirExpr {
            kind: HirExprKind::StrLit(bytes),
            ty,
            span,
        };
        if expected.is_some() && expected == self.types.string {
            self.builtin(
                "$literal",
                vec![
                    raw,
                    HirExpr {
                        kind: HirExprKind::IntLit(len as u128),
                        ty: TypeInterner::USIZE,
                        span,
                    },
                ],
                span,
            )
        } else {
            raw
        }
    }

    pub(super) fn own_string(&mut self, expr: HirExpr) -> HirExpr {
        if Some(expr.ty) == self.types.string
            && matches!(
                expr.kind,
                HirExprKind::Local(_) | HirExprKind::Field { .. } | HirExprKind::Index { .. }
            )
        {
            let span = expr.span;
            self.builtin("$retain", vec![expr], span)
        } else {
            expr
        }
    }

    pub(super) fn input(&mut self, args: &[CallArg], span: Span) -> HirExpr {
        if args.len() > 1 {
            self.diags
                .error("E0061", "input expects at most one prompt", span);
        }
        let prompt = match args.first() {
            Some(arg) => self.check_expr(arg.expr, self.types.string),
            None => self.bytes(Vec::new(), self.types.string, span),
        };
        let mut stmts = Vec::new();
        let prompt = if matches!(
            prompt.kind,
            HirExprKind::Local(_) | HirExprKind::Field { .. }
        ) {
            prompt
        } else {
            self.temp(prompt, &mut stmts)
        };
        let call = self.builtin("$input", vec![prompt], span);
        block(stmts, Some(call), span)
    }

    pub(super) fn output(&mut self, args: &[CallArg], span: Span) -> HirExpr {
        let mut parts = Vec::new();
        let mut interpolated = false;
        for arg in args {
            let mut group = Vec::new();
            match &self.ast.exprs[arg.expr.0 as usize].kind {
                ExprKind::InterpStr(items) => {
                    interpolated = true;
                    for item in items {
                        group.push(match item {
                            InterpPart::Lit(bytes) => self.bytes(bytes.clone(), None, arg.span),
                            InterpPart::Expr(e) => self.check_expr(*e, None),
                        });
                    }
                }
                _ => group.push(self.check_expr(arg.expr, None)),
            }
            for part in &group {
                if !matches!(
                    self.types.kind(part.ty),
                    TypeKind::Bool | TypeKind::Char | TypeKind::RawPtr { .. } | TypeKind::Error
                ) && !self.types.is_int(part.ty)
                    && !self.types.is_float(part.ty)
                    && Some(part.ty) != self.types.string
                {
                    self.diags.error(
                        "E0308",
                        format!("output cannot format {}", self.types.display(part.ty)),
                        part.span,
                    );
                }
            }
            parts.push(group);
        }
        if !interpolated
            && !parts
                .iter()
                .flatten()
                .any(|e| Some(e.ty) == self.types.string || e.ty == TypeInterner::CHAR)
        {
            return print(parts.into_iter().flatten().collect(), true, span);
        }

        // Evaluate once, left-to-right, before any output. The locals keep
        // string data live even if a later argument changes its original owner.
        let mut stmts = Vec::new();
        let mut writes = Vec::new();
        for (i, group) in parts.into_iter().enumerate() {
            if i > 0 {
                writes.push(print(vec![self.bytes(vec![b' '], None, span)], false, span));
            }
            for expr in group {
                let expr = self.own_string(expr);
                let arg = self.temp(expr, &mut stmts);
                writes.push(if Some(arg.ty) == self.types.string {
                    self.builtin("$write", vec![arg], span)
                } else if arg.ty == TypeInterner::CHAR {
                    let s = self.builtin("$str_from_char", vec![arg], span);
                    let st = self.temp(s, &mut stmts);
                    self.builtin("$write", vec![st], span)
                } else {
                    print(vec![arg], false, span)
                });
            }
        }
        stmts.extend(writes.into_iter().map(HirStmt::Expr));
        stmts.push(HirStmt::Expr(print(Vec::new(), true, span)));
        block(stmts, None, span)
    }

    pub(super) fn interp_to_string(&mut self, parts: &[InterpPart], span: Span) -> HirExpr {
        let Some(str_ty) = self.types.string else {
            self.diags.error("E0425", "missing prelude `str` type for interpolation", span);
            return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span };
        };
        let mut stmts = Vec::new();
        let empty = self.bytes(Vec::new(), Some(str_ty), span);
        let acc = self.temp(empty, &mut stmts);
        for part in parts {
            let chunk = match part {
                InterpPart::Lit(bytes) => {
                    if bytes.is_empty() {
                        continue;
                    }
                    self.bytes(bytes.clone(), Some(str_ty), span)
                }
                InterpPart::Expr(eid) => {
                    let e = self.check_expr(*eid, None);
                    if Some(e.ty) == self.types.string {
                        self.own_string(e)
                    } else if e.ty == TypeInterner::BOOL {
                        self.builtin("$str_from_bool", vec![e], span)
                    } else if e.ty == TypeInterner::CHAR {
                        self.builtin("$str_from_char", vec![e], span)
                    } else if self.types.is_signed_int(e.ty) {
                        let e64 = if e.ty == TypeInterner::I64 {
                            e
                        } else {
                            HirExpr { kind: HirExprKind::Cast { expr: Box::new(e), to: TypeInterner::I64 }, ty: TypeInterner::I64, span }
                        };
                        self.builtin("$str_from_i64", vec![e64], span)
                    } else if self.types.is_unsigned_int(e.ty) {
                        let e64 = if e.ty == TypeInterner::U64 {
                            e
                        } else {
                            HirExpr { kind: HirExprKind::Cast { expr: Box::new(e), to: TypeInterner::U64 }, ty: TypeInterner::U64, span }
                        };
                        self.builtin("$str_from_u64", vec![e64], span)
                    } else if self.types.is_float(e.ty) {
                        let ef = if e.ty == TypeInterner::F64 {
                            e
                        } else {
                            HirExpr { kind: HirExprKind::Cast { expr: Box::new(e), to: TypeInterner::F64 }, ty: TypeInterner::F64, span }
                        };
                        self.builtin("$str_from_f64", vec![ef], span)
                    } else {
                        if e.ty != TypeInterner::ERROR {
                            self.diags.error(
                                "E0308",
                                format!("string interpolation cannot format {}", self.types.display(e.ty)),
                                e.span,
                            );
                        }
                        continue;
                    }
                }
            };
            let chunk_tmp = self.temp(chunk, &mut stmts);
            let joined = self.builtin("$str_concat", vec![acc.clone(), chunk_tmp], span);
            let HirExprKind::Local(acc_lid) = acc.kind else { unreachable!() };
            stmts.push(HirStmt::Assign {
                local: acc_lid,
                field_path: Vec::new(),
                index: None,
                value: joined,
                span,
            });
        }
        let HirExprKind::Local(acc_lid) = acc.kind else { unreachable!() };
        let result = HirExpr {
            kind: HirExprKind::Unary {
                op: UnaryOp::Move,
                expr: Box::new(HirExpr { kind: HirExprKind::Local(acc_lid), ty: str_ty, span }),
            },
            ty: str_ty,
            span,
        };
        block(stmts, Some(result), span)
    }

    pub(super) fn grow_array_lit(
        &mut self,
        elem_ty: TypeId,
        suf: &str,
        elems: &[ExprId],
        span: Span,
    ) -> HirExpr {
        let mut stmts = Vec::with_capacity(elems.len() + 1);
        let empty = self.builtin(&format!("$empty__{suf}"), vec![], span);
        let array = self.temp(empty, &mut stmts);
        for &el in elems {
            let item = self.check_expr(el, Some(elem_ty));
            self.expect_ty(elem_ty, item.ty, item.span);
            stmts.push(HirStmt::Expr(self.builtin(
                &format!("$push__{suf}"),
                vec![array.clone(), item],
                span,
            )));
        }
        let ty = array.ty;
        let result = HirExpr {
            kind: HirExprKind::Unary {
                op: UnaryOp::Move,
                expr: Box::new(array),
            },
            ty,
            span,
        };
        block(stmts, Some(result), span)
    }

    pub(super) fn grow_contains(
        &mut self,
        recv: HirExpr,
        elem_ty: TypeId,
        suf: &str,
        target_eid: ExprId,
        span: Span,
    ) -> HirExpr {
        let target = self.check_expr(target_eid, Some(elem_ty));
        self.expect_ty(elem_ty, target.ty, target.span);

        let mut stmts = Vec::new();
        let arr_val = if matches!(recv.kind, HirExprKind::Local(_)) {
            recv
        } else {
            self.temp(recv, &mut stmts)
        };
        let target_val = self.temp(target, &mut stmts);
        let found = self.temp(
            HirExpr { kind: HirExprKind::BoolLit(false), ty: TypeInterner::BOOL, span },
            &mut stmts,
        );
        let found_lid = match found.kind {
            HirExprKind::Local(id) => id,
            _ => unreachable!(),
        };
        let idx = self.temp(
            HirExpr { kind: HirExprKind::IntLit(0), ty: TypeInterner::I32, span },
            &mut stmts,
        );
        let idx_lid = match idx.kind {
            HirExprKind::Local(id) => id,
            _ => unreachable!(),
        };
        let len_expr = self.builtin(&format!("$length__{suf}"), vec![arr_val.clone()], span);
        let len_val = self.temp(len_expr, &mut stmts);

        let cond = HirExpr {
            kind: HirExprKind::Binary {
                op: BinOp::And,
                lhs: Box::new(HirExpr {
                    kind: HirExprKind::Unary {
                        op: UnaryOp::Not,
                        expr: Box::new(found.clone()),
                    },
                    ty: TypeInterner::BOOL,
                    span,
                }),
                rhs: Box::new(HirExpr {
                    kind: HirExprKind::Binary {
                        op: BinOp::Lt,
                        lhs: Box::new(idx.clone()),
                        rhs: Box::new(len_val),
                    },
                    ty: TypeInterner::BOOL,
                    span,
                }),
            },
            ty: TypeInterner::BOOL,
            span,
        };
        let idx_i64 = HirExpr { kind: HirExprKind::Cast { expr: Box::new(idx.clone()), to: TypeInterner::I64 }, ty: TypeInterner::I64, span };
        let elem_expr = self.builtin(&format!("$get__{suf}"), vec![arr_val, idx_i64], span);
        let eq_expr = self.check_binary_types(BinOp::Eq, elem_expr, target_val, span);
        let then_block = HirBlock {
            stmts: vec![HirStmt::Assign {
                local: found_lid,
                field_path: Vec::new(),
                index: None,
                value: HirExpr { kind: HirExprKind::BoolLit(true), ty: TypeInterner::BOOL, span },
                span,
            }],
            tail: None,
            ty: TypeInterner::UNIT,
        };
        let if_stmt = HirStmt::Expr(HirExpr {
            kind: HirExprKind::If {
                cond: Box::new(eq_expr),
                then_block,
                else_block: None,
            },
            ty: TypeInterner::UNIT,
            span,
        });
        let inc_stmt = HirStmt::Assign {
            local: idx_lid,
            field_path: Vec::new(),
            index: None,
            value: HirExpr {
                kind: HirExprKind::Binary {
                    op: BinOp::Add,
                    lhs: Box::new(idx),
                    rhs: Box::new(HirExpr { kind: HirExprKind::IntLit(1), ty: TypeInterner::I32, span }),
                },
                ty: TypeInterner::I32,
                span,
            },
            span,
        };
        stmts.push(HirStmt::Expr(HirExpr {
            kind: HirExprKind::While {
                cond: Box::new(cond),
                body: HirBlock {
                    stmts: vec![if_stmt, inc_stmt],
                    tail: None,
                    ty: TypeInterner::UNIT,
                },
            },
            ty: TypeInterner::UNIT,
            span,
        }));
        block(stmts, Some(found), span)
    }

    pub(super) fn checked_convert(
        &mut self,
        target_ty: TypeId,
        target_name: &str,
        args: &[CallArg],
        span: Span,
    ) -> HirExpr {
        if args.len() != 1 {
            self.diags.error(
                "E0061",
                format!("conversion `{target_name}(...)` expects 1 argument, found {}", args.len()),
                span,
            );
            return HirExpr { kind: HirExprKind::Error, ty: TypeInterner::ERROR, span };
        }
        let arg_exp = if matches!(self.ast.exprs[args[0].expr.0 as usize].kind, ExprKind::StrLit(_)) {
            self.types.string
        } else {
            None
        };
        let val = self.check_expr(args[0].expr, arg_exp);
        if val.ty == TypeInterner::ERROR {
            return HirExpr { kind: HirExprKind::Error, ty: target_ty, span };
        }

        if Some(target_ty) == self.types.string {
            if Some(val.ty) == self.types.string {
                return self.own_string(val);
            }
            if val.ty == TypeInterner::BOOL {
                return self.builtin("$str_from_bool", vec![val], span);
            }
            if val.ty == TypeInterner::CHAR {
                return self.builtin("$str_from_char", vec![val], span);
            }
            if self.types.is_float(val.ty) {
                let f64_val = if val.ty == TypeInterner::F64 {
                    val
                } else {
                    HirExpr { kind: HirExprKind::Cast { expr: Box::new(val), to: TypeInterner::F64 }, ty: TypeInterner::F64, span }
                };
                return self.builtin("$str_from_f64", vec![f64_val], span);
            }
            if self.types.is_signed_int(val.ty) {
                let i64_val = if val.ty == TypeInterner::I64 {
                    val
                } else {
                    HirExpr { kind: HirExprKind::Cast { expr: Box::new(val), to: TypeInterner::I64 }, ty: TypeInterner::I64, span }
                };
                return self.builtin("$str_from_i64", vec![i64_val], span);
            }
            if self.types.is_unsigned_int(val.ty) {
                let u64_val = if val.ty == TypeInterner::U64 {
                    val
                } else {
                    HirExpr { kind: HirExprKind::Cast { expr: Box::new(val), to: TypeInterner::U64 }, ty: TypeInterner::U64, span }
                };
                return self.builtin("$str_from_u64", vec![u64_val], span);
            }
            self.diags.error("E0605", format!("cannot convert {} to str", self.types.display(val.ty)), span);
            return HirExpr { kind: HirExprKind::Error, ty: target_ty, span };
        }

        if Some(val.ty) == self.types.string {
            let mut stmts = Vec::new();
            let s_arg = if matches!(val.kind, HirExprKind::Local(_) | HirExprKind::Field { .. }) {
                val
            } else {
                self.temp(val, &mut stmts)
            };
            let parsed = if self.types.is_float(target_ty) {
                let f = self.builtin("$parse_f64", vec![s_arg], span);
                if target_ty == TypeInterner::F64 {
                    f
                } else {
                    HirExpr { kind: HirExprKind::Cast { expr: Box::new(f), to: target_ty }, ty: target_ty, span }
                }
            } else if self.types.is_signed_int(target_ty) {
                let i = self.builtin("$parse_i64", vec![s_arg], span);
                if target_ty == TypeInterner::I64 || target_ty == TypeInterner::ISIZE {
                    i
                } else {
                    let iv = self.temp(i, &mut stmts);
                    let (min_v, max_v) = match self.types.kind(target_ty) {
                        TypeKind::I8 => (i8::MIN as i64, i8::MAX as i64),
                        TypeKind::I16 => (i16::MIN as i64, i16::MAX as i64),
                        TypeKind::I32 => (i32::MIN as i64, i32::MAX as i64),
                        _ => (i64::MIN, i64::MAX),
                    };
                    let oob = HirExpr {
                        kind: HirExprKind::Binary {
                            op: BinOp::Or,
                            lhs: Box::new(HirExpr {
                                kind: HirExprKind::Binary {
                                    op: BinOp::Lt,
                                    lhs: Box::new(iv.clone()),
                                    rhs: Box::new(HirExpr { kind: HirExprKind::IntLit(min_v as u128), ty: TypeInterner::I64, span }),
                                },
                                ty: TypeInterner::BOOL,
                                span,
                            }),
                            rhs: Box::new(HirExpr {
                                kind: HirExprKind::Binary {
                                    op: BinOp::Gt,
                                    lhs: Box::new(iv.clone()),
                                    rhs: Box::new(HirExpr { kind: HirExprKind::IntLit(max_v as u128), ty: TypeInterner::I64, span }),
                                },
                                ty: TypeInterner::BOOL,
                                span,
                            }),
                        },
                        ty: TypeInterner::BOOL,
                        span,
                    };
                    stmts.push(HirStmt::Expr(HirExpr {
                        kind: HirExprKind::If {
                            cond: Box::new(oob),
                            then_block: HirBlock {
                                stmts: vec![HirStmt::Expr(self.builtin("abort", vec![], span))],
                                tail: None,
                                ty: TypeInterner::UNIT,
                            },
                            else_block: None,
                        },
                        ty: TypeInterner::UNIT,
                        span,
                    }));
                    HirExpr { kind: HirExprKind::Cast { expr: Box::new(iv), to: target_ty }, ty: target_ty, span }
                }
            } else if self.types.is_unsigned_int(target_ty) {
                let u = self.builtin("$parse_u64", vec![s_arg], span);
                if target_ty == TypeInterner::U64 || target_ty == TypeInterner::USIZE {
                    u
                } else {
                    let uv = self.temp(u, &mut stmts);
                    let max_v = match self.types.kind(target_ty) {
                        TypeKind::U8 => u8::MAX as u64,
                        TypeKind::U16 => u16::MAX as u64,
                        TypeKind::U32 => u32::MAX as u64,
                        _ => u64::MAX,
                    };
                    let oob = HirExpr {
                        kind: HirExprKind::Binary {
                            op: BinOp::Gt,
                            lhs: Box::new(uv.clone()),
                            rhs: Box::new(HirExpr { kind: HirExprKind::IntLit(max_v as u128), ty: TypeInterner::U64, span }),
                        },
                        ty: TypeInterner::BOOL,
                        span,
                    };
                    stmts.push(HirStmt::Expr(HirExpr {
                        kind: HirExprKind::If {
                            cond: Box::new(oob),
                            then_block: HirBlock {
                                stmts: vec![HirStmt::Expr(self.builtin("abort", vec![], span))],
                                tail: None,
                                ty: TypeInterner::UNIT,
                            },
                            else_block: None,
                        },
                        ty: TypeInterner::UNIT,
                        span,
                    }));
                    HirExpr { kind: HirExprKind::Cast { expr: Box::new(uv), to: target_ty }, ty: target_ty, span }
                }
            } else {
                self.diags.error("E0605", format!("cannot parse str as {}", self.types.display(target_ty)), span);
                return HirExpr { kind: HirExprKind::Error, ty: target_ty, span };
            };
            return block(stmts, Some(parsed), span);
        }

        let numeric_ok = (self.types.is_int(val.ty) || self.types.is_float(val.ty) || val.ty == TypeInterner::BOOL || val.ty == TypeInterner::CHAR)
            && (self.types.is_int(target_ty) || self.types.is_float(target_ty) || target_ty == TypeInterner::CHAR);
        if !numeric_ok {
            self.diags.error(
                "E0605",
                format!("invalid conversion from {} to {}", self.types.display(val.ty), self.types.display(target_ty)),
                span,
            );
            return HirExpr { kind: HirExprKind::Error, ty: target_ty, span };
        }
        HirExpr {
            kind: HirExprKind::Cast { expr: Box::new(val), to: target_ty },
            ty: target_ty,
            span,
        }
    }
}

fn print(args: Vec<HirExpr>, newline: bool, span: Span) -> HirExpr {
    HirExpr {
        kind: HirExprKind::Print { args, newline },
        ty: TypeInterner::UNIT,
        span,
    }
}

pub(super) fn block(stmts: Vec<HirStmt>, tail: Option<HirExpr>, span: Span) -> HirExpr {
    let ty = tail.as_ref().map_or(TypeInterner::UNIT, |e| e.ty);
    HirExpr {
        kind: HirExprKind::Block(HirBlock {
            stmts,
            tail: tail.map(Box::new),
            ty,
        }),
        ty,
        span,
    }
}
