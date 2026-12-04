//! Module code that runs INSIDE `setup:di:compile`: a plugin (or preference)
//! on one of the compile's own classes.
//!
//! `setup:di:compile` builds its operations through the object manager, so a
//! module can hook them like any other class, and some do it to generate
//! classes the scanners never find. Amasty Export Core's
//! `Amasty\ExportCore\Plugin\GenerateFactories` runs after the
//! `ProxyGenerator` operation and `class_exists()`es collection factories its
//! modules name in `etc/entity/*.xml`, so the generation autoloader writes
//! them to `generated/code`
//! (<https://github.com/cresset-tools/magequery/issues/268>).
//!
//! `di compile` runs no module code, and extending the compile this way is
//! not something we support or recommend: the tree would silently lack
//! whatever the hook adds, and on a read-only `generated/` that fails only
//! when the feature runs. So every such hook is a rejection ([`check`]), and
//! the compile stops with the declaration that caused it.
//!
//! Only the global configuration counts: the compile runs in the global area.

use std::path::Path;

use magequery_core::{Area, Magento};

use crate::rejects::{Rejection, RejectionKind};

/// The namespaces of what `setup:di:compile` instantiates through the object
/// manager: its operations, scanners, writers and the command itself.
const COMPILE_NAMESPACES: &[&str] = &["magento\\setup\\module\\di\\"];
const COMPILE_CLASSES: &[&str] = &["magento\\setup\\console\\command\\dicompilecommand"];

/// Whether `target` is a class `setup:di:compile` builds through the object
/// manager, so a plugin or preference on it runs during the compile.
pub fn is_compile_class(target: &str) -> bool {
    let lower = target.trim_start_matches('\\').to_ascii_lowercase();
    COMPILE_NAMESPACES.iter().any(|ns| lower.starts_with(ns)) || COMPILE_CLASSES.contains(&lower.as_str())
}

/// Every active plugin on, and preference for, a compile class in the global
/// configuration, as a rejection.
pub fn check(magento: &Magento, root: &Path) -> Vec<Rejection> {
    let export = magento.di_export_ref(Area::Global);
    let mut out = Vec::new();
    for p in &export.plugins {
        let Some(class) = &p.class else { continue };
        if p.disabled || !is_compile_class(p.target.as_str()) {
            continue;
        }
        out.push(Rejection {
            kind: RejectionKind::CompilePlugin {
                class: class.as_str().trim_start_matches('\\').to_owned(),
                plugin: Some(p.name.clone()),
                target: p.target.as_str().to_owned(),
            },
            file: crate::rejects::relative(&p.source.file, root),
            line: p.source.line,
            areas: Vec::new(),
        });
    }
    for pref in &export.preferences {
        if !is_compile_class(pref.for_type.as_str()) {
            continue;
        }
        out.push(Rejection {
            kind: RejectionKind::CompilePlugin {
                class: pref.prefer.as_str().trim_start_matches('\\').to_owned(),
                plugin: None,
                target: pref.for_type.as_str().to_owned(),
            },
            file: crate::rejects::relative(&pref.source.file, root),
            line: pref.source.line,
            areas: Vec::new(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compile_classes_are_the_setup_di_namespace_and_the_command() {
        assert!(is_compile_class("Magento\\Setup\\Module\\Di\\App\\Task\\Operation\\ProxyGenerator"));
        assert!(is_compile_class("\\magento\\setup\\module\\di\\Code\\Reader\\ClassesScanner"));
        assert!(is_compile_class("Magento\\Setup\\Console\\Command\\DiCompileCommand"));
        assert!(!is_compile_class("Magento\\Setup\\Console\\Command\\UpgradeCommand"));
        assert!(!is_compile_class("Magento\\Framework\\Code\\Generator"));
    }
}
