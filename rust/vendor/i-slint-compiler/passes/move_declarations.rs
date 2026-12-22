// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! This pass moves all declaration of properties or callback to the root

#![allow(clippy::mutable_key_type)] // ByAddress<ElementRc> keys rely on Rc identity semantics

use crate::expression_tree::NamedReference;
use crate::langtype::ElementType;
use crate::object_tree::*;
use by_address::ByAddress;
use smol_str::{SmolStr, format_smolstr};
use crate::fxhash::{FxHashMap, FxHashSet};
use std::collections::BTreeMap;
use std::rc::Rc;

/// The root-level name of each declaration that is going to be moved, keyed by the
/// declaring element and the declared name.
/// Concatenating the element id and the declared name alone can give the same name to two
/// different declarations: the ids `a-2` and `a-2-b-4` with the properties `b-4-c` and `c`
/// both concatenate to `a-2-b-4-c`.
type RenameMap = FxHashMap<(ByAddress<ElementRc>, SmolStr), SmolStr>;

struct Declarations {
    property_declarations: BTreeMap<SmolStr, PropertyDeclaration>,
}
impl Declarations {
    fn take_from_element(e: &mut Element) -> Self {
        // The source-name index points into the declarations being moved away
        e.shadowing_members.clear();
        Declarations { property_declarations: core::mem::take(&mut e.property_declarations) }
    }
}

pub fn move_declarations(component: &Rc<Component>) {
    simplify_optimized_items_recursive(component);
    let mut renames = RenameMap::default();
    // Telescope patch: skip move walk when no non-root element declares properties, and only store collisions in renames.
    if !collect_renames(component, &mut renames) {
        return;
    }
    do_move_declarations(component, &renames);
}

/// Pick a unique root-level name for every declaration that `do_move_declarations` moves.
/// Returns true if any non-root declaration needs to be moved in this component tree.
fn collect_renames(component: &Rc<Component>, renames: &mut RenameMap) -> bool {
    let mut has_any = false;
    let mut elements = Vec::new();
    recurse_elem(&component.root_element, &(), &mut |elem, _| {
        if elem.borrow().repeated.is_some() {
            if let ElementType::Component(base) = &elem.borrow().base_type {
                has_any |= collect_renames(base, renames);
            }
        } else if !elem.borrow().property_declarations.is_empty()
            && !Rc::ptr_eq(elem, &component.root_element)
        {
            elements.push(elem.clone());
        }
    });
    for elem in component.optimized_elements.borrow().iter() {
        if !elem.borrow().property_declarations.is_empty() {
            elements.push(elem.clone());
        }
    }

    if !elements.is_empty() {
        has_any = true;
        let mut used: FxHashSet<SmolStr> =
            component.root_element.borrow().property_declarations.keys().cloned().collect();
        for elem in elements {
            for prop in elem.borrow().property_declarations.keys() {
                let base = map_name(&elem, prop);
                if !used.insert(base.clone()) {
                    let mut suffix = 1;
                    let mut name = format_smolstr!("{base}-{suffix}");
                    while !used.insert(name.clone()) {
                        suffix += 1;
                        name = format_smolstr!("{base}-{suffix}");
                    }
                    renames.insert((ByAddress(elem.clone()), prop.clone()), name);
                }
            }
        }
    }

    component
        .popup_windows
        .borrow()
        .iter()
        .for_each(|p| has_any |= collect_renames(&p.component, renames));
    component
        .menu_item_tree
        .borrow()
        .iter()
        .for_each(|c| has_any |= collect_renames(c, renames));
    has_any
}

fn do_move_declarations(component: &Rc<Component>, renames: &RenameMap) {
    let mut decl = Declarations::take_from_element(&mut component.root_element.borrow_mut());
    component
        .popup_windows
        .borrow()
        .iter()
        .for_each(|f| do_move_declarations(&f.component, renames));
    component.menu_item_tree.borrow().iter().for_each(|c| do_move_declarations(c, renames));

    let mut new_root_bindings = FxHashMap::default();
    let mut new_root_change_callbacks = FxHashMap::default();
    let mut new_root_property_analysis = BTreeMap::new();

    let move_bindings_and_animations = &mut |elem: &ElementRc| {
        visit_all_named_references_in_element(elem, |nr| fixup_reference(nr, renames));

        if elem.borrow().repeated.is_some() {
            if let ElementType::Component(base) = &elem.borrow().base_type {
                do_move_declarations(base, renames);
            } else {
                panic!(
                    "Repeated element should have a component as base because of the repeater_component.rs pass"
                )
            }
            debug_assert!(
                elem.borrow().property_declarations.is_empty() && elem.borrow().children.is_empty(),
                "Repeated element should be empty because of the repeater_component.rs pass"
            );
            return;
        }

        let mut element = elem.borrow_mut();
        if element.property_declarations.is_empty() {
            return;
        }
        let id = element.id.clone();
        let rename = |name: &SmolStr| {
            if renames.is_empty() {
                None
            } else {
                renames.get(&(ByAddress(elem.clone()), name.clone())).cloned()
            }
        };
        let Element { property_declarations, property_analysis, change_callbacks, .. } =
            &mut *element;
        for (name, value) in property_analysis
            .get_mut()
            .extract_if(.., |name, _| property_declarations.contains_key(name))
        {
            let target = rename(&name).unwrap_or_else(|| format_smolstr!("{id}-{name}"));
            new_root_property_analysis.insert(target, value);
        }
        for (name, value) in change_callbacks
            .extract_if(.., |name, _| property_declarations.contains_key(name))
        {
            let target = rename(&name).unwrap_or_else(|| format_smolstr!("{id}-{name}"));
            new_root_change_callbacks.insert(target, value);
        }
        for (name, value) in element.remove_declared_bindings() {
            let target = rename(&name).unwrap_or_else(|| format_smolstr!("{id}-{name}"));
            new_root_bindings.insert(target, value);
        }
    };

    component.optimized_elements.borrow().iter().for_each(&mut *move_bindings_and_animations);
    recurse_elem(&component.root_element, &(), &mut |e, _| move_bindings_and_animations(e));

    component
        .root_constraints
        .borrow_mut()
        .visit_named_references(&mut |nr| fixup_reference(nr, renames));
    component.popup_windows.borrow_mut().iter_mut().for_each(|p| {
        fixup_reference(&mut p.x, renames);
        fixup_reference(&mut p.y, renames);
        // `is_open` references the synthesized property on this (the parent) component; it must be
        // remapped to the moved-to-root property just like `x`/`y`, otherwise the runtime setter
        // (see the interpreter's `show_popup`) cannot find it once the declaration is hoisted.
        if let Some(is_open) = &mut p.is_open {
            fixup_reference(is_open, renames);
        }
        visit_all_named_references(&p.component, &mut |nr| fixup_reference(nr, renames))
    });
    component.timers.borrow_mut().iter_mut().for_each(|t| {
        fixup_reference(&mut t.interval, renames);
        fixup_reference(&mut t.running, renames);
        fixup_reference(&mut t.triggered, renames);
    });
    component.menu_item_tree.borrow_mut().iter_mut().for_each(|c| {
        visit_all_named_references(c, &mut |nr| fixup_reference(nr, renames));
    });
    component.init_code.borrow_mut().iter_mut().for_each(|expr| {
        visit_named_references_in_expression(expr, &mut |nr| fixup_reference(nr, renames));
    });
    for pd in decl.property_declarations.values_mut() {
        if let Some(nr) = pd.is_alias.as_mut() {
            fixup_reference(nr, renames)
        }
    }

    let move_properties = &mut |elem: &ElementRc| {
        if elem.borrow().property_declarations.is_empty() {
            return;
        }
        let elem_decl = Declarations::take_from_element(&mut elem.borrow_mut());
        decl.property_declarations.extend(elem_decl.property_declarations.into_iter().map(
            |(p, mut d)| {
                let name = moved_name(renames, elem, &p);
                d.moved_from = Some(p);
                (name, d)
            },
        ));
    };

    recurse_elem(&component.root_element, &(), &mut |elem, _| move_properties(elem));

    component.optimized_elements.borrow().iter().for_each(move_properties);

    {
        let mut r = component.root_element.borrow_mut();
        r.property_declarations = decl.property_declarations;
        r.extend_bindings_including_synthetic(new_root_bindings);
        r.property_analysis.borrow_mut().extend(new_root_property_analysis);
        r.change_callbacks.extend(new_root_change_callbacks);
    }
}

/// Map the reference to the previous properties to the new moved property at the root
fn fixup_reference(nr: &mut NamedReference, renames: &RenameMap) {
    let e = nr.element();
    let element = e.borrow();
    if element.property_declarations.is_empty()
        || !element.property_declarations.contains_key(nr.name())
    {
        return;
    }
    let parent_component = element.enclosing_component.upgrade().unwrap();
    drop(element);
    if !Rc::ptr_eq(&e, &parent_component.root_element) {
        *nr =
            NamedReference::new(&parent_component.root_element, moved_name(renames, &e, nr.name()));
    }
}

fn map_name(e: &ElementRc, s: &SmolStr) -> SmolStr {
    format_smolstr!("{}-{}", e.borrow().id, s)
}

fn moved_name(renames: &RenameMap, e: &ElementRc, s: &SmolStr) -> SmolStr {
    if renames.is_empty() {
        return map_name(e, s);
    }
    renames.get(&(ByAddress(e.clone()), s.clone())).cloned().unwrap_or_else(|| map_name(e, s))
}

fn simplify_optimized_items_recursive(component: &Rc<Component>) {
    simplify_optimized_items(component.optimized_elements.borrow().as_slice());
    component
        .popup_windows
        .borrow()
        .iter()
        .for_each(|f| simplify_optimized_items_recursive(&f.component));
    recurse_elem(&component.root_element, &(), &mut |elem, _| {
        if elem.borrow().repeated.is_some()
            && let ElementType::Component(base) = &elem.borrow().base_type
        {
            simplify_optimized_items_recursive(base);
        }
    });
}

/// Optimized items are not used for the fact that they are items, but their properties
/// might still be used.  So we must pretend all the properties are declared in the
/// item itself so the move_declaration pass can move the declaration in the component root
fn simplify_optimized_items(items: &[ElementRc]) {
    for elem in items {
        recurse_elem(elem, &(), &mut |elem, _| {
            let base = core::mem::take(&mut elem.borrow_mut().base_type);
            if let ElementType::Builtin(c) = base {
                // This assume that all properties of builtin items are fine with the default value
                elem.borrow_mut().property_declarations.extend(c.properties.iter().map(
                    |(k, v)| {
                        (
                            k.clone(),
                            PropertyDeclaration {
                                property_type: v.ty.clone(),
                                ..Default::default()
                            },
                        )
                    },
                ));
            } else {
                unreachable!("Only builtin items should be optimized")
            }
        })
    }
}
