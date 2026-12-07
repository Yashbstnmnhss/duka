use std::collections::HashMap;

use duka_shared::{errors::DukaSpannedError, types::DukaPostAdapter};

use crate::{
    analyzer::{VisitMut, VisitorMut},
    parser::ast::{DukaChunk, Node, NodeKind},
};

#[derive(Debug, Clone, Default)]
pub struct RewriteItems {
    pub rewritten: HashMap<NodeRef, NodeKind>,
}
impl RewriteItems {
    pub fn push(&mut self, who: &Node, new: NodeKind) {
        self.rewritten.insert(NodeRef::of(who), new);
    }
}

#[derive(Debug, Clone, Hash, PartialEq, Copy, Eq)]
pub struct NodeRef(usize);

impl NodeRef {
    /// Note: this is based on pointer address
    pub fn of(node: &Node) -> Self {
        Self(node as *const Node as usize)
    }
    pub fn is(&self, other: &Node) -> bool {
        self.0 == Self::of(other).0
    }
}

struct Rewriter {
    items: RewriteItems,
}

impl VisitorMut for Rewriter {
    fn visit_node(&mut self, node: &mut Node) {
        let node_ref = NodeRef::of(node);
        if self.items.rewritten.contains_key(&node_ref) {
            let kind = self.items.rewritten.remove(&node_ref).expect("Checked");
            node.0 = kind;
        }
    }
}

pub struct TypePostAdapter;
impl DukaPostAdapter for TypePostAdapter {
    type InputType = DukaChunk;
    type InputData = RewriteItems;
    type OutputData = ();

    fn adapt(
        &self,
        chunk: &mut Self::InputType,
        data: Self::InputData,
    ) -> (Self::OutputData, impl Iterator<Item = DukaSpannedError>) {
        chunk.visit_mut(&mut Rewriter { items: data });
        ((), std::iter::empty())
    }
}
