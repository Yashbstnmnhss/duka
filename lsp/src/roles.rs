use std::collections::HashMap;

use duka_lib::duka_frontend::{
    analyzer::{Visit, Visitor},
    parser::ast::{DukaChunk, Expr, Field, NodeKind, Path, PathSuffix, WhereClause},
};
use duka_lib::duka_shared::{constants::MetaMethod, errors::Span};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    MethodCall,
    FieldAccess,
    /// The name of a concept applied in a `where` clause.
    Concept,
}

/// The span of the name a concept expression applies, if it is a plain call.
fn concept_name_span(expr: &Expr) -> Option<duka_lib::duka_shared::errors::Span> {
    fn from_path(path: &Path) -> Option<duka_lib::duka_shared::errors::Span> {
        match path {
            Path::Base((_, span)) => Some(*span),
            _ => None,
        }
    }
    match &expr.0 {
        NodeKind::Call(callee, _) => match &callee.0 {
            NodeKind::Access(path) => from_path(path),
            _ => None,
        },
        NodeKind::Access(path) => from_path(path),
        _ => None,
    }
}

struct RoleCollector {
    roles: HashMap<Span, Role>,
}

pub fn collect(chunk: &DukaChunk) -> HashMap<Span, Role> {
    let mut collector = RoleCollector {
        roles: HashMap::new(),
    };
    chunk.visit(&mut collector);
    collector.roles
}

impl RoleCollector {
    fn mark_concepts(&mut self, body: &duka_lib::duka_frontend::parser::ast::FuncBody) {
        for clause in body.3.iter() {
            if let WhereClause::Require(expr, _) = clause
                && let Some(span) = concept_name_span(expr)
            {
                self.roles.insert(span, Role::Concept);
            }
        }
    }

    fn mark_chain(&mut self, path: &Path, role: Role) {
        if let Path::Chain(rest, suffix) = path {
            if let PathSuffix::Dot((_, span)) | PathSuffix::Colon((_, span)) = suffix {
                let entry = self.roles.entry(*span).or_insert(role);
                if *entry == Role::FieldAccess && role == Role::MethodCall {
                    *entry = Role::MethodCall;
                }
            }
            self.mark_chain(rest, Role::FieldAccess); // a.b.c() a.b()
        }
    }
}

impl Visitor for RoleCollector {
    fn visit_node(&mut self, expr: &Expr) {
        match &expr.0 {
            NodeKind::Call(target, _) => {
                if let NodeKind::Access(path) = &target.0 {
                    self.mark_chain(path, Role::MethodCall);
                }
            }
            NodeKind::Access(path) => self.mark_chain(path, Role::FieldAccess),
            NodeKind::Table(fields) => {
                for field in fields.iter() {
                    if let Field::NameValue((_, span), ..) = field {
                        self.roles.entry(*span).or_insert(Role::FieldAccess);
                    }
                }
            }
            NodeKind::Function(body, _) => {
                Self::mark_concepts(self, body);
            }
            NodeKind::FunctionDecl(_, _, body, _) => {
                Self::mark_concepts(self, body);
            }
            _ => {}
        }
    }
}

pub fn is_metamethod(name: &str) -> bool {
    name == MetaMethod::Index.name()
        || name == MetaMethod::NewIndex.name()
        || name == MetaMethod::Gc.name()
        || name == MetaMethod::Mode.name()
        || name == MetaMethod::Len.name()
        || name == MetaMethod::Eq.name()
        || name == MetaMethod::Add.name()
        || name == MetaMethod::Sub.name()
        || name == MetaMethod::Mul.name()
        || name == MetaMethod::Mod.name()
        || name == MetaMethod::Pow.name()
        || name == MetaMethod::Div.name()
        || name == MetaMethod::IDiv.name()
        || name == MetaMethod::BAnd.name()
        || name == MetaMethod::BOr.name()
        || name == MetaMethod::BXor.name()
        || name == MetaMethod::ShL.name()
        || name == MetaMethod::ShR.name()
        || name == MetaMethod::Unm.name()
        || name == MetaMethod::BNot.name()
        || name == MetaMethod::LT.name()
        || name == MetaMethod::LE.name()
        || name == MetaMethod::Concat.name()
        || name == MetaMethod::Call.name()
        || name == MetaMethod::Close.name()
        || name == MetaMethod::ToString.name()
}
