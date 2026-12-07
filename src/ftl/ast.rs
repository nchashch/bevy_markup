//! The FTL tree bevy_markup parses into (ADR 0054, step 2): fluent-syntax
//! 0.12's runtime AST (its names and shapes, so the parser can be compared
//! with fluent-syntax node for node), with owned text and no comments.

/// A parsed resource: its messages, terms and Junk, in source order.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Resource {
    pub body: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Entry {
    Message(Message),
    Term(Term),
    /// An entry that didn't parse: its byte range in the source.
    Junk {
        start: usize,
        end: usize,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Message {
    pub id: Identifier,
    pub value: Option<Pattern>,
    pub attributes: Vec<Attribute>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Term {
    pub id: Identifier,
    pub value: Pattern,
    pub attributes: Vec<Attribute>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Attribute {
    pub id: Identifier,
    pub value: Pattern,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Identifier {
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Pattern {
    pub elements: Vec<PatternElement>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PatternElement {
    TextElement { value: String },
    Placeable { expression: Expression },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Variant {
    pub key: VariantKey,
    pub value: Pattern,
    pub default: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum VariantKey {
    Identifier { name: String },
    NumberLiteral { value: String },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CallArguments {
    pub positional: Vec<InlineExpression>,
    pub named: Vec<NamedArgument>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NamedArgument {
    pub name: Identifier,
    pub value: InlineExpression,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum InlineExpression {
    /// As written between the quotes: escapes are resolved when formatted.
    StringLiteral {
        value: String,
    },
    NumberLiteral {
        value: String,
    },
    FunctionReference {
        id: Identifier,
        arguments: CallArguments,
    },
    MessageReference {
        id: Identifier,
        attribute: Option<Identifier>,
    },
    TermReference {
        id: Identifier,
        attribute: Option<Identifier>,
        arguments: Option<CallArguments>,
    },
    VariableReference {
        id: Identifier,
    },
    Placeable {
        expression: Box<Expression>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Expression {
    Select {
        selector: InlineExpression,
        variants: Vec<Variant>,
    },
    Inline(InlineExpression),
}
