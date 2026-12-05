use crate::span::Span;

/// A parsed USL source document.
#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    pub tags: Vec<MetadataTag>,
    pub items: Vec<Item>,
}

/// Top-of-file metadata tag, e.g. `@schema("./service.schema.usl")`, `@version("0.1")`.
#[derive(Debug, Clone, PartialEq)]
pub struct MetadataTag {
    pub name: String,
    pub args: Vec<Expr>,
    pub span: Span,
}

/// Top-level items in a USL document.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// `let name [: Type] = expr`
    Let {
        name: String,
        ty: Option<TypeExpr>,
        value: Expr,
        span: Span,
    },
    /// `fn name(x: T, ...) -> Ret = expr` (types required)
    FnDecl {
        name: String,
        type_params: Vec<String>,
        params: Vec<Param>,
        ret_ty: TypeExpr,
        body: Expr,
        span: Span,
    },
    /// `import { a, b as c } from "source"` (explicit named imports only; star imports disallowed)
    Import {
        items: Vec<ImportSpec>,
        source: String,
        span: Span,
    },
    /// `newtype Name = BaseType`
    Newtype {
        name: String,
        inner: TypeExpr,
        span: Span,
    },
    /// `type Name = TypeExpr`
    TypeAlias {
        name: String,
        type_params: Vec<String>,
        ty: TypeExpr,
        span: Span,
    },
    /// `struct Name { field: Type, ... }`
    StructDecl {
        name: String,
        type_params: Vec<String>,
        fields: Vec<(String, TypeExpr, bool)>,
        span: Span,
    },
    /// `enum Name { Variant, Variant(Type), Variant { f: Type } }`
    EnumDecl {
        name: String,
        variants: Vec<EnumVariantDecl>,
        span: Span,
    },
    /// `[a.b.c] [: Type]` or `[[a.b]] [: Type]` TOML-style section header (typed records, structs, maps, or functions)
    Section {
        path: Vec<String>,
        is_array: bool,
        ty: Option<TypeExpr>,
        span: Span,
    },
    /// `key.path [: Type] = expr` output field under current section
    Field {
        path: Vec<String>,
        ty: Option<TypeExpr>,
        value: Expr,
        span: Span,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImportSpec {
    pub name: String,
    pub alias: Option<String>,
    pub span: Span,
}

impl ImportSpec {
    pub fn local_name(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnumVariantDecl {
    pub name: String,
    pub payload: EnumVariantPayload,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EnumVariantPayload {
    Unit,
    Tuple(Vec<TypeExpr>),
    Struct(Vec<(String, TypeExpr)>),
}

/// Type annotations in USL.
#[derive(Debug, Clone, PartialEq)]
pub enum TypeExpr {
    Named {
        name: String,
        args: Vec<TypeExpr>,
        span: Span,
    },
    Optional {
        inner: Box<TypeExpr>,
        span: Span,
    },
    List {
        elem: Box<TypeExpr>,
        span: Span,
    },
    Record {
        fields: Vec<(String, TypeExpr, bool)>,
        span: Span,
    },
    Fn {
        params: Vec<FnTypeParam>,
        ret: Box<TypeExpr>,
        span: Span,
    },
    Union {
        variants: Vec<TypeExpr>,
        span: Span,
    },
    Literal {
        value: Literal,
        span: Span,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum FnTypeParam {
    /// Unnamed type `Int -> String`
    Unnamed(TypeExpr),
    /// Named parameter `(in1: Int, in2: Int) -> Output`
    Named { name: String, ty: TypeExpr },
    /// Record destructuring parameter `({ self: Any, nixpkgs: Any }) -> Output`
    Record(Vec<(String, TypeExpr)>),
}

impl TypeExpr {
    pub fn span(&self) -> Span {
        match self {
            TypeExpr::Named { span, .. }
            | TypeExpr::Optional { span, .. }
            | TypeExpr::List { span, .. }
            | TypeExpr::Record { span, .. }
            | TypeExpr::Fn { span, .. }
            | TypeExpr::Union { span, .. }
            | TypeExpr::Literal { span, .. } => *span,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    Null,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

impl Expr {
    pub fn new(kind: ExprKind, span: Span) -> Self {
        Self { kind, span }
    }
}

/// Strongly typed function parameter (either `name: Type` or record destructuring `{ a: T, b: U }`).
#[derive(Debug, Clone, PartialEq)]
pub enum Param {
    Ident {
        name: String,
        ty: TypeExpr,
        span: Span,
    },
    Record {
        fields: Vec<(String, TypeExpr)>,
        span: Span,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum StringPart {
    Literal(String),
    Expr(Expr),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Literal(Literal),
    StringInterp(Vec<StringPart>),
    Var(String),
    List(Vec<Expr>),
    Record(Vec<(String, Expr)>),
    /// Named struct construction: `StructName { field = expr, ... }`
    StructInit {
        name: String,
        fields: Vec<(String, Expr)>,
    },
    /// Enum variant access/construction: `EnumName::Variant`
    EnumPath {
        enum_name: String,
        variant: String,
    },
    /// `let x = e1 in e2`
    LetIn {
        bindings: Vec<(String, Option<TypeExpr>, Expr)>,
        body: Box<Expr>,
    },
    /// `fn(x: Int, y: Int) -> Int => body` (types required)
    Lambda {
        params: Vec<Param>,
        ret_ty: TypeExpr,
        body: Box<Expr>,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
    },
    Field {
        target: Box<Expr>,
        field: String,
    },
    Index {
        target: Box<Expr>,
        index: Box<Expr>,
    },
    If {
        cond: Box<Expr>,
        then_branch: Box<Expr>,
        else_branch: Box<Expr>,
    },
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<MatchArm>,
    },
    Import(String),
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Concat,   // ++
    Merge,    // //
    Coalesce, // ??
    Eq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    And,
    Or,
    Pipe, // |>
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatchArm {
    pub pattern: Pattern,
    pub guard: Option<Expr>,
    pub body: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Pattern {
    Wildcard(Span),
    Ident(String, Span),
    Literal(Literal, Span),
    List {
        elems: Vec<Pattern>,
        rest: Option<String>,
        span: Span,
    },
    Record {
        fields: Vec<(String, Pattern)>,
        span: Span,
    },
    Newtype {
        name: String,
        inner: Box<Pattern>,
        span: Span,
    },
    EnumVariant {
        enum_name: String,
        variant: String,
        payload: Option<Box<Pattern>>,
        span: Span,
    },
    Struct {
        name: String,
        fields: Vec<(String, Pattern)>,
        span: Span,
    },
    Or {
        left: Box<Pattern>,
        right: Box<Pattern>,
        span: Span,
    },
}

impl Pattern {
    pub fn span(&self) -> Span {
        match self {
            Pattern::Wildcard(s)
            | Pattern::Ident(_, s)
            | Pattern::Literal(_, s)
            | Pattern::List { span: s, .. }
            | Pattern::Record { span: s, .. }
            | Pattern::Newtype { span: s, .. }
            | Pattern::EnumVariant { span: s, .. }
            | Pattern::Struct { span: s, .. }
            | Pattern::Or { span: s, .. } => *s,
        }
    }
}
