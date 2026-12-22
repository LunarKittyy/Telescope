// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! This pass lowers the access to the global Platform to constants and builtin function calls.

use crate::expression_tree::{BuiltinFunction, Callable, Expression, NamedReference};
use crate::object_tree::{Component, visit_all_expressions};
use std::rc::Rc;

pub fn lower_platform(component: &Rc<Component>, type_loader: &mut crate::typeloader::TypeLoader) {
    // Telescope patch: match Platform member names before borrowing the referenced element.
    visit_all_expressions(component, |e, _| {
        e.visit_recursive_mut(&mut |e| match e {
            Expression::PropertyReference(nr) => match nr.name().as_str() {
                "os" if is_platform(nr) => {
                    *e = Expression::FunctionCall {
                        function: BuiltinFunction::DetectOperatingSystem.into(),
                        arguments: Vec::new(),
                        source_location: None,
                    };
                }
                "style-name" if is_platform(nr) => {
                    let style =
                        type_loader.resolved_style.strip_suffix("-dark").unwrap_or_else(|| {
                            type_loader
                                .resolved_style
                                .strip_suffix("-light")
                                .unwrap_or(&type_loader.resolved_style)
                        });
                    *e = Expression::StringLiteral(style.into());
                }
                "decimal-separator" if is_platform(nr) => {
                    *e = Expression::FunctionCall {
                        function: BuiltinFunction::DecimalSeparator.into(),
                        arguments: Vec::new(),
                        source_location: None,
                    }
                }
                "uses-mock-data" if is_platform(nr) => {
                    *e = Expression::BoolLiteral(type_loader.compiler_config.is_preview);
                }
                _ => {}
            },
            Expression::FunctionCall { function, .. } => {
                if let Callable::Function(nr) = &*function {
                    match nr.name().as_str() {
                        "open-url" if is_platform(nr) => {
                            *function = BuiltinFunction::OpenUrl.into();
                        }
                        "macos-bring-all-windows-to-front" if is_platform(nr) => {
                            *function = BuiltinFunction::MacosBringAllWindowsToFront.into();
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        })
    })
}

fn is_platform(nr: &NamedReference) -> bool {
    nr.element().borrow().builtin_type().is_some_and(|bt| bt.name == "Platform")
}
