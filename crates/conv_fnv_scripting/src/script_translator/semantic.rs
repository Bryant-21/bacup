//! Calls found (case-insensitively) in `ctx.function_map` become pre-rendered Papyrus template strings (see
//! `RENDERED_PREFIX`); `"actor_value"` args are renamed via `ctx.actor_value_map`. Unmapped functions pass through;
//! `drop_with_warning` functions and unmapped actor values are errors.

use super::ast::{BeginBlock, BinOpKind, ExprAst, ScriptAst, StmtAst};
use crate::function_map::{FnvScriptContext, FunctionEntry};

#[derive(Debug, Clone)]
pub struct SemanticError {
    pub kind: SemanticErrorKind,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SemanticErrorKind {
    UnmappedFunction,
    UnmappedActorValue,
    DroppedFunction,
}

impl std::fmt::Display for SemanticError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.kind {
            SemanticErrorKind::UnmappedFunction => {
                write!(f, "unmapped function '{}'", self.name)
            }
            SemanticErrorKind::UnmappedActorValue => {
                write!(f, "unmapped actor_value '{}'", self.name)
            }
            SemanticErrorKind::DroppedFunction => {
                write!(
                    f,
                    "script translation drop: function '{}' has no FO4 equivalent",
                    self.name
                )
            }
        }
    }
}
impl std::error::Error for SemanticError {}

/// A call resolved through the function map. `template` is the raw Papyrus template from the YAML (e.g.
/// `"{self}.GetValue({arg0})"`); the emitter substitutes `{self}`, `{arg0}`, ... at emit time.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedCall {
    pub fnv_name: String,
    pub receiver: Option<Box<ExprAst>>,
    /// Argument expressions (post-AV-remap).
    pub args: Vec<ExprAst>,
    pub template: String,
}

// shortcut: a resolved call has no dedicated AST variant, so it is encoded as an `ExprAst::Str` carrying the
// `RENDERED_PREFIX` sentinel (the emitter strips it); upgrade by adding a `SemanticExprAst` variant for `ResolvedCall`.

/// Marker prefix written into a `StringLit` to signal a pre-rendered Papyrus fragment from the semantic pass.
pub(super) const RENDERED_PREFIX: &str = "\x00papyrus\x00";

/// Returns the first error hit (unmapped actor value or dropped function). Unknown functions stay as unchanged calls.
pub fn apply_semantic(ast: ScriptAst, ctx: &FnvScriptContext) -> Result<ScriptAst, SemanticError> {
    let blocks = ast
        .blocks
        .into_iter()
        .map(|b| transform_block(b, ctx))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ScriptAst {
        script_name: ast.script_name,
        vars: ast.vars,
        blocks,
    })
}

fn transform_block(block: BeginBlock, ctx: &FnvScriptContext) -> Result<BeginBlock, SemanticError> {
    let body = transform_stmts(block.body, ctx)?;
    Ok(BeginBlock {
        event: block.event,
        body,
    })
}

fn transform_stmts(
    stmts: Vec<StmtAst>,
    ctx: &FnvScriptContext,
) -> Result<Vec<StmtAst>, SemanticError> {
    stmts.into_iter().map(|s| transform_stmt(s, ctx)).collect()
}

fn transform_stmt(stmt: StmtAst, ctx: &FnvScriptContext) -> Result<StmtAst, SemanticError> {
    match stmt {
        StmtAst::Set { target, value } => Ok(StmtAst::Set {
            target,
            value: transform_expr(value, None, ctx)?,
        }),
        StmtAst::If {
            cond,
            then_body,
            elseif_branches,
            else_body,
        } => {
            let cond = transform_expr(cond, None, ctx)?;
            let then_body = transform_stmts(then_body, ctx)?;
            let elseif_branches = elseif_branches
                .into_iter()
                .map(|(c, b)| Ok((transform_expr(c, None, ctx)?, transform_stmts(b, ctx)?)))
                .collect::<Result<Vec<_>, SemanticError>>()?;
            let else_body = else_body.map(|b| transform_stmts(b, ctx)).transpose()?;
            Ok(StmtAst::If {
                cond,
                then_body,
                elseif_branches,
                else_body,
            })
        }
        StmtAst::Return => Ok(StmtAst::Return),
        StmtAst::Expr(e) => Ok(StmtAst::Expr(transform_expr(e, None, ctx)?)),
    }
}

/// `parent_kind` is the argument's kind from the parent call's `arg_kinds`, when known.
fn transform_expr(
    expr: ExprAst,
    parent_kind: Option<&str>,
    ctx: &FnvScriptContext,
) -> Result<ExprAst, SemanticError> {
    if parent_kind == Some("actor_value") {
        if let ExprAst::Ident(ref name) = expr {
            let mapped = ctx
                .actor_value_map
                .get(&name.to_lowercase())
                .cloned()
                .ok_or_else(|| SemanticError {
                    kind: SemanticErrorKind::UnmappedActorValue,
                    name: name.clone(),
                })?;
            return Ok(ExprAst::Ident(mapped));
        }
    }

    match expr {
        ExprAst::Int(_) | ExprAst::Float(_) | ExprAst::Str(_) => Ok(expr),

        ExprAst::Ident(_) => Ok(expr),

        ExprAst::Not(inner) => Ok(ExprAst::Not(Box::new(transform_expr(*inner, None, ctx)?))),

        ExprAst::BinOp { op, lhs, rhs } => Ok(ExprAst::BinOp {
            op,
            lhs: Box::new(transform_expr(*lhs, None, ctx)?),
            rhs: Box::new(transform_expr(*rhs, None, ctx)?),
        }),

        ExprAst::Call {
            receiver,
            name,
            args,
        } => transform_call(receiver, name, args, ctx),
    }
}

fn transform_call(
    receiver: Option<Box<ExprAst>>,
    name: String,
    args: Vec<ExprAst>,
    ctx: &FnvScriptContext,
) -> Result<ExprAst, SemanticError> {
    let key = name.to_lowercase();
    let entry: Option<&FunctionEntry> = ctx.function_map.get(&key);

    let Some(entry) = entry else {
        return Ok(ExprAst::Call {
            receiver: receiver
                .map(|r| transform_expr(*r, None, ctx).map(Box::new))
                .transpose()?,
            name,
            args: args
                .into_iter()
                .map(|a| transform_expr(a, None, ctx))
                .collect::<Result<_, _>>()?,
        });
    };

    if entry.rewrite.as_deref() == Some("drop_with_warning") {
        return Err(SemanticError {
            kind: SemanticErrorKind::DroppedFunction,
            name,
        });
    }

    let template = entry
        .papyrus
        .as_deref()
        .or(entry.expansion.as_deref())
        .unwrap_or(&name)
        .to_string();

    let arg_kinds = &entry.arg_kinds;
    let transformed_args: Vec<ExprAst> = args
        .into_iter()
        .enumerate()
        .map(|(i, a)| {
            let kind = arg_kinds.get(i).map(String::as_str);
            transform_expr(a, kind, ctx)
        })
        .collect::<Result<_, _>>()?;

    let transformed_receiver = receiver
        .map(|r| transform_expr(*r, None, ctx).map(Box::new))
        .transpose()?;

    let rendered = render_template(
        &template,
        transformed_receiver.as_deref(),
        &transformed_args,
    );
    Ok(ExprAst::Str(format!("{RENDERED_PREFIX}{rendered}")))
}

fn render_template(template: &str, receiver: Option<&ExprAst>, args: &[ExprAst]) -> String {
    let self_str = receiver
        .map(expr_to_string)
        .unwrap_or_else(|| "Self".to_string());
    let mut out = template.replace("{self}", &self_str).replace("{health}", "Health");
    for (i, arg) in args.iter().enumerate() {
        out = out.replace(&format!("{{arg{i}}}"), &expr_to_string(arg));
    }
    out
}

pub(super) fn expr_to_string(expr: &ExprAst) -> String {
    match expr {
        ExprAst::Int(v) => v.to_string(),
        ExprAst::Float(v) => format!("{v}"),
        ExprAst::Str(s) => {
            if let Some(inner) = s.strip_prefix(RENDERED_PREFIX) {
                inner.to_string()
            } else {
                format!("\"{s}\"")
            }
        }
        ExprAst::Ident(name) => name.clone(),
        ExprAst::Not(inner) => format!("!{}", expr_to_string(inner)),
        ExprAst::BinOp { op, lhs, rhs } => {
            let op_str = match op {
                BinOpKind::Add => "+",
                BinOpKind::Sub => "-",
                BinOpKind::Mul => "*",
                BinOpKind::Div => "/",
                BinOpKind::Eq => "==",
                BinOpKind::NotEq => "!=",
                BinOpKind::Lt => "<",
                BinOpKind::Gt => ">",
                BinOpKind::LtEq => "<=",
                BinOpKind::GtEq => ">=",
                BinOpKind::And => "&&",
                BinOpKind::Or => "||",
            };
            format!("{} {} {}", expr_to_string(lhs), op_str, expr_to_string(rhs))
        }
        ExprAst::Call {
            receiver,
            name,
            args,
        } => {
            let arg_str = args
                .iter()
                .map(expr_to_string)
                .collect::<Vec<_>>()
                .join(", ");
            match receiver {
                Some(r) => format!("{}.{}({})", expr_to_string(r), name, arg_str),
                None => format!("{name}({arg_str})"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::function_map::FnvScriptContext;
    use crate::script_translator::lexer::tokenize;
    use crate::script_translator::parser::parse;

    fn translate(src: &str) -> ScriptAst {
        let ctx = FnvScriptContext::load().expect("ctx ok");
        let tokens = tokenize(src).expect("lex ok");
        let ast = parse(tokens).expect("parse ok");
        apply_semantic(ast, &ctx).expect("semantic ok")
    }

    #[test]
    fn semantic_actor_value_remap() {
        // GetActorValue Strength becomes GetValue(Strength), where arg0's kind is actor_value.
        let ast = translate("begin GameMode\nGetActorValue(Strength)\nend\n");
        let stmt = &ast.blocks[0].body[0];
        if let StmtAst::Expr(ExprAst::Str(s)) = stmt {
            assert!(
                s.contains("Strength"),
                "rendered template should contain Strength"
            );
        } else {
            panic!("expected Expr(Str(..)) sentinel, got: {stmt:?}");
        }
    }

    #[test]
    fn semantic_drop_with_warning_errors() {
        let ctx = FnvScriptContext::load().expect("ctx ok");
        let tokens = tokenize("begin GameMode\nSetPCCanUsePowerArmor(1)\nend\n").expect("lex ok");
        let ast = parse(tokens).expect("parse ok");
        let err = apply_semantic(ast, &ctx).expect_err("expected semantic error");
        assert_eq!(err.kind, SemanticErrorKind::DroppedFunction);
        assert_eq!(err.name.to_lowercase(), "setpccanusepowerarmor");
    }
}
