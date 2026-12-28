//! Node kinds and the arena-allocated green tree nodes.

use zyl_common::Span;

/// What a syntax node is. Node kinds are structural: tokens are leaves, so
/// there is no `Ident` or `Plus` here.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum NodeKind {
    SourceFile,
    /// A node the parser opened to hold tokens it could not place.
    Error,

    // Items.
    Fn,
    ParamList,
    Param,
    Contract,
    Struct,
    FieldList,
    StructField,
    Enum,
    Variant,
    Trait,
    TraitItem,
    Impl,
    TypeAlias,
    Mod,
    Import,
    ImportTree,
    ConstItem,
    Attribute,
    /// `extern "C" { fn ...; }` — a block of foreign declarations.
    ExternBlock,

    // Types.
    Type,
    PathType,
    RefType,
    ArrayType,
    SliceType,
    TupleType,
    UnitType,
    DynType,
    FnType,
    GenericArgs,
    GenericParams,
    GenericParam,
    Bound,
    WhereClause,
    WherePredicate,

    // Statements.
    LetStmt,
    ExprStmt,

    // Expressions.
    Block,
    If,
    Match,
    MatchArm,
    Loop,
    While,
    For,
    Closure,
    Return,
    Break,
    Continue,
    UnsafeBlock,
    ArenaBlock,
    UncheckedBlock,
    Binary,
    Unary,
    Range,
    StructLiteral,
    FieldInit,
    Call,
    FieldExpr,
    Index,
    Paren,
    Tuple,
    Array,
    PathExpr,
    Literal,
    InterpolatedString,

    // Patterns.
    Pattern,
    WildcardPattern,
    BindingPattern,
    TuplePattern,
    StructPattern,
    LiteralPattern,
    RangePattern,
    OrPattern,

    // Static service declarations (contextual identifiers; appended so existing
    // node kinds keep their numbering).
    ServiceDecl,
    ServiceOp,
    LayerDecl,
    LayerField,
    LayerOp,
    BundleDecl,
    TestDecl,
    NeedsClause,
    ProvideExpr,
    ProvideEntry,
}

/// Index into [`Tree::nodes`](crate::Tree).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct NodeId(pub u32);

/// One child of a node: either another node or a token leaf.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Element {
    Node(NodeId),
    Token(u32),
}

impl Element {
    pub fn as_node(self) -> Option<NodeId> {
        match self {
            Self::Node(id) => Some(id),
            Self::Token(_) => None,
        }
    }

    pub fn as_token(self) -> Option<u32> {
        match self {
            Self::Token(id) => Some(id),
            Self::Node(_) => None,
        }
    }
}

/// A green node. It owns its kind, span and ordered children; the token leaves
/// live in the same [`Tree`](crate::Tree).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Node {
    pub kind: NodeKind,
    pub span: Span,
    pub children: Vec<Element>,
}

impl Node {
    pub fn new(kind: NodeKind, span: Span, children: Vec<Element>) -> Self {
        Self {
            kind,
            span,
            children,
        }
    }

    pub fn node_children(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.children.iter().filter_map(|child| child.as_node())
    }

    pub fn token_children(&self) -> impl Iterator<Item = u32> + '_ {
        self.children.iter().filter_map(|child| child.as_token())
    }
}
