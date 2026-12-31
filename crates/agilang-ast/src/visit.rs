//! Walks over the parts of functions, and puts types in the place of names
//! such as `T`.
use crate::*;
use std::collections::HashMap;

/// Types by the name of the parameter they replace.
pub type Bound = HashMap<String, String>;

/// Visits all expressions and the types of variables.
pub fn visit_block(
    body: &mut [Stmt],
    visit: &mut dyn FnMut(&mut Expr),
    types: &mut dyn FnMut(&mut TypeRef),
) {
    for stmt in body {
        match stmt {
            Stmt::Let { ty, value, .. } => {
                if let Some(ty) = ty {
                    types(ty);
                }
                visit_expr(value, visit, types);
            }
            Stmt::Expr(value) => visit_expr(value, visit, types),
            Stmt::Assign { target, value, .. } => {
                visit_expr(target, visit, types);
                visit_expr(value, visit, types);
            }
            Stmt::Return { value, .. } => {
                if let Some(value) = value {
                    visit_expr(value, visit, types);
                }
            }
            Stmt::If {
                condition,
                then_body,
                else_body,
                ..
            } => {
                visit_expr(condition, visit, types);
                visit_block(then_body, visit, types);
                visit_block(else_body, visit, types);
            }
            Stmt::Match { subject, arms, .. } => {
                visit_expr(subject, visit, types);
                for arm in arms {
                    if let Some(guard) = &mut arm.guard {
                        visit_expr(guard, visit, types);
                    }
                    visit_block(&mut arm.body, visit, types);
                }
            }
            Stmt::While {
                condition, body, ..
            } => {
                visit_expr(condition, visit, types);
                visit_block(body, visit, types);
            }
            Stmt::ForIn { iterable, body, .. } => {
                visit_expr(iterable, visit, types);
                visit_block(body, visit, types);
            }
            Stmt::Try {
                body,
                catch,
                finally,
                ..
            } => {
                visit_block(body, visit, types);
                if let Some((_, body)) = catch {
                    visit_block(body, visit, types);
                }
                visit_block(finally, visit, types);
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
        }
    }
}

pub fn visit_expr(
    expr: &mut Expr,
    visit: &mut dyn FnMut(&mut Expr),
    types: &mut dyn FnMut(&mut TypeRef),
) {
    visit(expr);
    match expr {
        Expr::Lambda(function) => {
            for param in &mut function.params {
                param.ty.iter_mut().for_each(&mut *types);
            }
            function.return_type.iter_mut().for_each(&mut *types);
            visit_block(&mut function.body, visit, types);
        }
        Expr::Named(_, value, _) => visit_expr(value, visit, types),
        Expr::ListLiteral(items, _) => {
            items.iter_mut().for_each(|e| visit_expr(e, visit, types));
        }
        Expr::ObjectLiteral(items, _) => {
            items
                .iter_mut()
                .for_each(|(_, e)| visit_expr(e, visit, types));
        }
        Expr::MemberAccess { object, .. } => visit_expr(object, visit, types),
        Expr::Index { object, index, .. } => {
            visit_expr(object, visit, types);
            visit_expr(index, visit, types);
        }
        Expr::Call { callee, args, .. } => {
            visit_expr(callee, visit, types);
            args.iter_mut().for_each(|e| visit_expr(e, visit, types));
        }
        Expr::Binary { left, right, .. } => {
            visit_expr(left, visit, types);
            visit_expr(right, visit, types);
        }
        Expr::Unary { operand, .. } => visit_expr(operand, visit, types),
        Expr::Identifier(..)
        | Expr::Integer(..)
        | Expr::Float(..)
        | Expr::String(..)
        | Expr::Bool(..) => {}
    }
}

/// Puts types in the place of `T` and the like.
pub fn fill(name: &str, bound: &Bound) -> String {
    let mut out = String::new();
    let mut word = String::new();
    for c in name.chars().chain(['\0']) {
        if c == '_' || c.is_ascii_alphanumeric() {
            word.push(c);
            continue;
        }
        out.push_str(bound.get(&word).unwrap_or(&word));
        word.clear();
        if c != '\0' {
            out.push(c);
        }
    }
    out
}

pub fn fill_function(function: &Function, name: String, bound: &Bound) -> Function {
    let mut function = function.clone();
    function.name = name;
    function.type_params.retain(|p| !bound.contains_key(p));
    for param in &mut function.params {
        if let Some(ty) = &mut param.ty {
            ty.name = fill(&ty.name, bound);
        }
    }
    if let Some(ty) = &mut function.return_type {
        ty.name = fill(&ty.name, bound);
    }
    let mut change = |expr: &mut Expr| match expr {
        Expr::Identifier(name, _) if bound.contains_key(name) || name.contains('<') => {
            *name = fill(name, bound);
        }
        _ => {}
    };
    let mut change_type = |ty: &mut TypeRef| ty.name = fill(&ty.name, bound);
    for param in &mut function.params {
        if let Some(value) = &mut param.default {
            visit_expr(value, &mut change, &mut change_type);
        }
    }
    visit_block(&mut function.body, &mut change, &mut change_type);
    function
}
