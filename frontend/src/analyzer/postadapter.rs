use std::collections::HashMap;

use duka_shared::{
    dtype::Type, errors::DukaSpannedError, types::DukaPostAdapter, value::ConstValue,
};

use crate::{
    analyzer::{
        AnalyzerData, VisitMut, VisitorMut,
        typechecker::{reflect_const, reflect_desc},
    },
    parser::ast::{DukaChunk, Node, NodeKind, Param},
};

/// What the checker asked the post stage to do, keyed by the node it asked
/// about.
#[derive(Debug, Clone)]
pub enum Rewrite {
    /// The replacement is already known: the checker wrote the node itself.
    Ready(NodeKind),
    /// Describe this type, computed now rather than while checking.
    Reflect(Box<Type>),
    /// Append these dictionaries to a call, one per reified parameter. `pad`
    /// slots of omitted defaults come first: they are appended too, and a
    /// default reads a missing argument as nil.
    ReifiedArgs { pad: usize, types: Box<[Type]> },
    /// Append the hidden parameters that carry them to a declaration.
    ReifiedParams(Box<[Box<str>]>),
}

#[derive(Debug, Clone, Default)]
pub struct RewriteItems {
    pub rewritten: HashMap<NodeRef, Rewrite>,
}

impl RewriteItems {
    pub fn push(&mut self, who: &Node, new: NodeKind) {
        self.rewritten.insert(NodeRef::of(who), Rewrite::Ready(new));
    }
    pub fn push_reflect(&mut self, who: &Node, ty: Type) {
        self.rewritten
            .insert(NodeRef::of(who), Rewrite::Reflect(Box::new(ty)));
    }
    pub fn push_reified_args(&mut self, who: &Node, pad: usize, types: Box<[Type]>) {
        self.rewritten
            .insert(NodeRef::of(who), Rewrite::ReifiedArgs { pad, types });
    }
    pub fn push_reified_params(&mut self, who: &Node, names: Box<[Box<str>]>) {
        self.rewritten
            .insert(NodeRef::of(who), Rewrite::ReifiedParams(names));
    }
}

/// A node's identity in the tree.
#[derive(Debug, Clone, Hash, PartialEq, Copy, Eq)]
pub struct NodeRef(usize);

impl NodeRef {
    pub fn of(node: &Node) -> Self {
        Self(node as *const Node as usize)
    }
    pub fn is(&self, other: &Node) -> bool {
        self.0 == Self::of(other).0
    }
}

struct Rewriter<'a> {
    items: &'a mut RewriteItems,
    analysis: &'a AnalyzerData,
}

impl VisitorMut for Rewriter<'_> {
    fn visit_node(&mut self, node: &mut Node) {
        let node_ref = NodeRef::of(node);
        let Some(rewrite) = self.items.rewritten.remove(&node_ref) else {
            return;
        };
        let span = node.1;
        match rewrite {
            Rewrite::Ready(kind) => node.0 = kind,
            Rewrite::Reflect(ty) => node.0 = reflect_desc(&ty),
            Rewrite::ReifiedArgs { pad, types } => {
                if let NodeKind::Call(_, args) = &mut node.0 {
                    let mut list = std::mem::take(args).into_vec();
                    for _ in 0..pad {
                        list.push(Node(NodeKind::Literal(ConstValue::Nil), span));
                    }
                    for ty in types.iter() {
                        list.push(Node(NodeKind::Literal(reflect_const(ty)), span));
                    }
                    *args = list.into();
                }
            }
            Rewrite::ReifiedParams(names) => {
                if let NodeKind::FunctionDecl(_, _, body, _) = &mut node.0 {
                    let mut params = std::mem::take(&mut body.0).into_vec();
                    for name in names.iter() {
                        params.push(Param::Named((name.to_string(), span), None, None));
                    }
                    body.0 = params.into();
                }
            }
        }
        let _ = self.analysis;
    }
}

pub struct TypePostAdapter;

/// The post stage is a piece of the pipeline: it takes the checker's finished
/// analysis and its recorded rewrites by value and hands both on unchanged, so
/// a later stage can read them.
impl DukaPostAdapter for TypePostAdapter {
    type InputType = DukaChunk;
    type InputData = (crate::analyzer::AnalyzerData, RewriteItems);
    type OutputData = (crate::analyzer::AnalyzerData, RewriteItems);

    fn adapt(
        &self,
        chunk: &mut Self::InputType,
        (analysis, mut rewrites): Self::InputData,
    ) -> (Self::OutputData, impl Iterator<Item = DukaSpannedError>) {
        chunk.visit_mut(&mut Rewriter {
            items: &mut rewrites,
            analysis: &analysis,
        });
        ((analysis, rewrites), std::iter::empty())
    }
}
