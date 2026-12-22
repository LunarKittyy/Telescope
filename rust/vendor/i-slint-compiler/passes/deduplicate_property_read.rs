// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Do not read twice the same property, store in a local variable instead

use crate::expression_tree::*;
use crate::fxhash::FxHashMap;
use crate::langtype::Type;
use crate::object_tree::*;
use smol_str::{SmolStr, format_smolstr};
use std::cell::RefCell;
use std::collections::BTreeMap;

pub fn deduplicate_property_read(component: &Component) {
    // Telescope patch: skip trivial leaf expressions and avoid redundant walks when no conditionals or duplicates exist.
    visit_all_expressions(component, |expr, ty| {
        if matches!(
            expr,
            Expression::Invalid
                | Expression::StringLiteral(_)
                | Expression::NumberLiteral(_, _)
                | Expression::BoolLiteral(_)
                | Expression::PropertyReference(_)
                | Expression::ElementReference(_)
                | Expression::RepeaterIndexReference { .. }
                | Expression::RepeaterModelReference { .. }
                | Expression::FunctionParameterReference { .. }
                | Expression::ReadLocalVariable { .. }
                | Expression::EnumerationValue(_)
                | Expression::EasingCurve(_)
                | Expression::ImageReference { .. }
                | Expression::LayoutCacheAccess { .. }
                | Expression::GridRepeaterCacheAccess { .. }
        ) {
            return;
        }
        if matches!(ty(), Type::Callback { .. }) {
            // Callback handlers don't register dependencies, so there is nothing to gain.
            return;
        }
        // A hoisted read must not cross a write of the same property.
        // Rather than tracking writes, only optimize expressions that can't write at all.
        if !super::purity_check::is_pure(expr) {
            return;
        }
        process_expression(expr, &DedupPropState::default());
    });
}

struct ReadCount {
    count: usize,
    has_been_mapped: bool,
}

#[derive(Default)]
struct PropertyReadCounts {
    counts: FxHashMap<NamedReference, ReadCount>,
    /// If at least one element of the map has duplicates
    has_duplicate: bool,
}

#[derive(Default)]
struct DedupPropState<'a> {
    parent_state: Option<&'a DedupPropState<'a>>,
    counts: RefCell<PropertyReadCounts>,
}

impl DedupPropState<'_> {
    fn has_any_duplicate(&self) -> bool {
        self.counts.borrow().has_duplicate
            || self.parent_state.is_some_and(|pc| pc.has_any_duplicate())
    }

    fn add(&self, nr: &NamedReference) {
        if self.parent_state.is_some_and(|pc| pc.add_from_children(nr)) {
            return;
        }
        let mut use_counts = self.counts.borrow_mut();
        let use_counts = &mut *use_counts;
        let has_duplicate = &mut use_counts.has_duplicate;
        use_counts
            .counts
            .entry(nr.clone())
            .and_modify(|c| {
                if c.count == 1 {
                    *has_duplicate = true;
                }
                c.count += 1;
            })
            .or_insert(ReadCount { count: 1, has_been_mapped: false });
    }

    fn add_from_children(&self, nr: &NamedReference) -> bool {
        if self.parent_state.is_some_and(|pc| pc.add_from_children(nr)) {
            return true;
        }
        let mut use_counts = self.counts.borrow_mut();
        let use_counts = &mut *use_counts;
        if let Some(c) = use_counts.counts.get_mut(nr) {
            if c.count == 1 {
                use_counts.has_duplicate = true;
            }
            c.count += 1;
            true
        } else {
            false
        }
    }

    fn get_mapping(&self, nr: &NamedReference) -> Option<SmolStr> {
        self.parent_state.and_then(|pr| pr.get_mapping(nr)).or_else(|| {
            self.counts.borrow_mut().counts.get_mut(nr).filter(|c| c.count > 1).map(|c| {
                c.has_been_mapped = true;
                map_nr(nr)
            })
        })
    }
}

fn map_nr(nr: &NamedReference) -> SmolStr {
    format_smolstr!("tmp_{}_{}", nr.element().borrow().id, nr.name())
}

fn process_expression(expr: &mut Expression, old_state: &DedupPropState) {
    let new_state = DedupPropState { parent_state: Some(old_state), ..DedupPropState::default() };
    let mut has_conditional = false;
    collect_unconditional_read_count(expr, &new_state, &mut has_conditional);
    if has_conditional {
        process_conditional_expressions(expr, &new_state);
    }
    if new_state.has_any_duplicate() {
        do_replacements(expr, &new_state);
    }

    if new_state.counts.borrow().has_duplicate {
        let mut stores = BTreeMap::<SmolStr, NamedReference>::new();
        for (nr, c) in &new_state.counts.borrow().counts {
            if c.has_been_mapped {
                stores.insert(map_nr(nr), nr.clone());
            }
        }
        let mut exprs = stores
            .into_iter()
            .map(|(name, nr)| Expression::StoreLocalVariable {
                name,
                value: Box::new(Expression::PropertyReference(nr)),
            })
            .collect::<Vec<_>>();
        exprs.push(std::mem::take(expr));
        *expr = Expression::CodeBlock(exprs);
    }
}

// Collect all use of variable and their count, only in non conditional expression
fn collect_unconditional_read_count(
    expr: &Expression,
    result: &DedupPropState,
    has_conditional: &mut bool,
) {
    match expr {
        Expression::PropertyReference(nr) => {
            result.add(nr);
        }
        //Expression::RepeaterIndexReference { element } => {}
        //Expression::RepeaterModelReference { element } => {}
        Expression::BinaryExpression { lhs, rhs: _, op: '|' | '&', .. } => {
            *has_conditional = true;
            lhs.visit(|sub| collect_unconditional_read_count(sub, result, has_conditional))
        }
        Expression::Condition { condition, .. } => {
            *has_conditional = true;
            condition.visit(|sub| collect_unconditional_read_count(sub, result, has_conditional))
        }
        _ => expr.visit(|sub| collect_unconditional_read_count(sub, result, has_conditional)),
    }
}

fn process_conditional_expressions(expr: &mut Expression, state: &DedupPropState) {
    match expr {
        Expression::BinaryExpression { lhs, rhs, op: '|' | '&', .. } => {
            lhs.visit_mut(|sub| process_conditional_expressions(sub, state));
            process_expression(rhs, state);
        }
        Expression::Condition { condition, true_expr, false_expr, .. } => {
            condition.visit_mut(|sub| process_conditional_expressions(sub, state));
            process_expression(true_expr, state);
            process_expression(false_expr, state);
        }
        _ => expr.visit_mut(|sub| process_conditional_expressions(sub, state)),
    }
}

fn do_replacements(expr: &mut Expression, state: &DedupPropState) {
    match expr {
        Expression::PropertyReference(nr) => {
            if let Some(name) = state.get_mapping(nr) {
                let ty = expr.ty();
                *expr = Expression::ReadLocalVariable { name, ty };
            }
        }
        Expression::BinaryExpression { lhs, rhs: _, op: '|' | '&', .. } => {
            lhs.visit_mut(|sub| do_replacements(sub, state));
        }
        Expression::Condition { condition, .. } => {
            condition.visit_mut(|sub| do_replacements(sub, state));
        }
        _ => expr.visit_mut(|sub| do_replacements(sub, state)),
    }
}
