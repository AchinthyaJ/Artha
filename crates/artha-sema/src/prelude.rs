//! Lower hosted built-ins to ordinary checked Artha calls and scoped temporaries.
use super::*;

impl FnChecker<'_> {
    pub(super) fn builtin(&mut self, name: &str, args: Vec<HirExpr>, span: Span) -> HirExpr {
        let Some(sig) = self.interner.lookup(name).and_then(|s| self.fns.get(&s)) else {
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
                .any(|e| Some(e.ty) == self.types.string)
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
                } else {
                    print(vec![arg], false, span)
                });
            }
        }
        stmts.extend(writes.into_iter().map(HirStmt::Expr));
        stmts.push(HirStmt::Expr(print(Vec::new(), true, span)));
        block(stmts, None, span)
    }

    pub(super) fn int_array(&mut self, elems: &[ExprId], span: Span) -> HirExpr {
        let mut stmts = Vec::with_capacity(elems.len() + 1);
        let empty = self.builtin("$empty", vec![], span);
        let array = self.temp(empty, &mut stmts);
        for &el in elems {
            let item = self.check_expr(el, Some(TypeInterner::I32));
            stmts.push(HirStmt::Expr(self.builtin(
                "$push",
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
}

fn print(args: Vec<HirExpr>, newline: bool, span: Span) -> HirExpr {
    HirExpr {
        kind: HirExprKind::Print { args, newline },
        ty: TypeInterner::UNIT,
        span,
    }
}

fn block(stmts: Vec<HirStmt>, tail: Option<HirExpr>, span: Span) -> HirExpr {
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
