//! Swift: which layer a file is in. The per-file checks, on tree-sitter-swift, come in
//! Swift's phase 2.
//!
//! A file that imports a UI framework is in the UI layer, where the rules a declarative UI
//! can't keep are relaxed (R3, R5 in a view's `body`, S8, S19) and `SwiftUI`'s own (R26) are
//! added. Every other file is core, under every rule. The layer is per file, so the edit
//! hook needs no project model, and it is the same in a package and an Xcode project.

/// The frameworks whose import puts a file in the UI layer.
const UI_FRAMEWORKS: [&str; 4] = ["SwiftUI", "AppKit", "UIKit", "WatchKit"];

/// Which rules a Swift file is under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    /// Every rule.
    Core,
    /// The rules a declarative UI can keep, plus `SwiftUI`'s own.
    Ui,
}

/// The layer of a file, from its imports. An import may carry attributes (`@preconcurrency
/// import SwiftUI`) or name one declaration (`import struct SwiftUI.Color`), and may sit
/// inside `#if canImport(UIKit)`: each counts.
pub fn layer(text: &str) -> Layer {
    let imports_ui = text.lines().any(|line| {
        let mut words = line
            .split_whitespace()
            .skip_while(|word| word.starts_with('@'));
        if words.next() != Some("import") {
            return false;
        }
        let Some(mut module) = words.next() else {
            return false;
        };
        if IMPORT_KINDS.contains(&module) {
            let Some(path) = words.next() else {
                return false;
            };
            module = path;
        }
        let root = module.split('.').next().unwrap_or(module);
        UI_FRAMEWORKS.contains(&root)
    });
    if imports_ui { Layer::Ui } else { Layer::Core }
}

/// The kinds a scoped import names: `import struct SwiftUI.Color`.
const IMPORT_KINDS: [&str; 8] = [
    "typealias",
    "struct",
    "class",
    "enum",
    "protocol",
    "let",
    "var",
    "func",
];

#[cfg(test)]
mod tests {
    use super::*;

    /// A file is in the UI layer when it imports a UI framework, however the import is
    /// written; Foundation and a module whose name merely starts with one don't count.
    #[test]
    fn layer_comes_from_the_imports() {
        assert_eq!(layer("import Foundation\n"), Layer::Core);
        assert_eq!(layer("import SwiftUI\n"), Layer::Ui);
        assert_eq!(layer("\t@preconcurrency import AppKit\n"), Layer::Ui);
        assert_eq!(layer("import struct SwiftUI.Color\n"), Layer::Ui);
        assert_eq!(
            layer("#if canImport(UIKit)\nimport UIKit\n#endif\n"),
            Layer::Ui
        );
        assert_eq!(layer("import SwiftUIHelpers\n"), Layer::Core);
        assert_eq!(layer("// import SwiftUI\nimport Foundation\n"), Layer::Core);
        assert_eq!(layer("let text = \"import SwiftUI\"\n"), Layer::Core);
    }
}
