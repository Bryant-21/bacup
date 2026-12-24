//! The tree is deliberately small: only the constructs that appear in FNV GECK scripts. Comments and blank lines are
//! stripped at the lex stage, so the AST carries no whitespace.

#[derive(Debug, Clone, PartialEq)]
pub enum ExprAst {
    Int(i64),
    Float(f64),
    Str(String),
    Ident(String),
    /// `receiver` is `Some(expr)` when the call was written `receiver.Name(...)`.
    Call {
        receiver: Option<Box<ExprAst>>,
        name: String,
        args: Vec<ExprAst>,
    },
    BinOp {
        op: BinOpKind,
        lhs: Box<ExprAst>,
        rhs: Box<ExprAst>,
    },
    Not(Box<ExprAst>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOpKind {
    Add,
    Sub,
    Mul,
    Div,
    Eq,
    NotEq,
    Lt,
    Gt,
    LtEq,
    GtEq,
    And,
    Or,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StmtAst {
    /// `set <target> to <value>`
    Set { target: String, value: ExprAst },
    /// `if ... / elseif ... / else / endif`
    If {
        cond: ExprAst,
        then_body: Vec<StmtAst>,
        elseif_branches: Vec<(ExprAst, Vec<StmtAst>)>,
        else_body: Option<Vec<StmtAst>>,
    },
    Return,
    /// A bare expression used as a statement (function call at statement level).
    Expr(ExprAst),
}

#[derive(Debug, Clone, PartialEq)]
pub struct VarDecl {
    /// Source type keyword (`"short"`, `"long"`, `"int"`, `"float"`, `"ref"`, `"string_var"`).
    pub source_type: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BeginBlock {
    /// Event name + optional args (e.g. `"OnActivate"`, `"GameMode"`).
    pub event: String,
    pub body: Vec<StmtAst>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScriptAst {
    /// Optional `ScriptName`/`scn` declaration.
    pub script_name: Option<String>,
    pub vars: Vec<VarDecl>,
    pub blocks: Vec<BeginBlock>,
}
