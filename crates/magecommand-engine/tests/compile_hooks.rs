//! A module's plugin on one of `setup:di:compile`'s own classes runs inside
//! the real compile, and can generate classes no scanner finds:
//! <https://github.com/cresset-tools/magequery/issues/268>. That is
//! unsupported, so the compile refuses instead of writing a tree that silently
//! lacks what the plugin would have generated.

use std::path::{Path, PathBuf};

use magecommand_engine::build::{compute_outputs, CompileOutputs};
use magecommand_engine::definitions::Definitions;
use magequery_core::Magento;

fn put(root: &Path, rel: &str, body: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).expect("mkdir");
    std::fs::write(&p, body).expect("write");
}

fn module(root: &Path, name: &str) {
    let dir = name.replace('_', "/");
    put(
        root,
        &format!("app/code/{dir}/etc/module.xml"),
        &format!(r#"<?xml version="1.0"?><config><module name="{name}"/></config>"#),
    );
    put(
        root,
        &format!("app/code/{dir}/registration.php"),
        &format!(
            "<?php\n\\Magento\\Framework\\Component\\ComponentRegistrar::register(\\Magento\\Framework\\Component\\ComponentRegistrar::MODULE, '{name}', __DIR__);\n"
        ),
    );
}

fn class(root: &Path, rel: &str, ns: &str, name: &str) {
    put(root, rel, &format!("<?php\nnamespace {ns};\n\nclass {name}\n{{\n}}\n"));
}

/// A store with an export module that names a collection factory only in
/// `etc/entity/*.xml`, and a plugin (module, class) on ProxyGenerator that
/// would generate it.
fn store(tag: &str, plugin_module: &str, plugin_class: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("mc-compile-hooks-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    put(
        &root,
        "app/etc/config.php",
        &format!("<?php\nreturn ['modules' => ['Acme_Export' => 1, '{plugin_module}' => 1]];\n"),
    );
    module(&root, "Acme_Export");
    module(&root, plugin_module);
    class(
        &root,
        "app/code/Acme/Export/Model/ResourceModel/Item/Collection.php",
        "Acme\\Export\\Model\\ResourceModel\\Item",
        "Collection",
    );
    put(
        &root,
        "app/code/Acme/Export/etc/entity/item.xml",
        r#"<?xml version="1.0"?><config><entity code="acme_item">
    <collectionFactory class="Acme\Export\Model\ResourceModel\Item\CollectionFactory"/>
</entity></config>"#,
    );
    let (ns, name) = plugin_class.rsplit_once('\\').unwrap();
    let dir = plugin_module.replace('_', "/");
    class(&root, &format!("app/code/{dir}/Plugin/{name}.php"), ns, name);
    put(
        &root,
        &format!("app/code/{dir}/etc/di.xml"),
        &format!(
            r#"<?xml version="1.0"?><config>
    <type name="Magento\Setup\Module\Di\App\Task\Operation\ProxyGenerator">
        <plugin name="add_factories" type="{plugin_class}"/>
    </type>
</config>"#
        ),
    );
    root
}

fn compile(root: &Path) -> CompileOutputs {
    let magento = Magento::open(root).expect("open synthetic root");
    let mut defs = Definitions::scan(&magento, root, &root.join("generated/code"));
    compute_outputs(&magento, &mut defs, root)
}

const FACTORY: &str = "code/Acme/Export/Model/ResourceModel/Item/CollectionFactory.php";

#[test]
fn amastys_generate_factories_is_refused_too() {
    let root = store("amasty", "Amasty_ExportCore", "Amasty\\ExportCore\\Plugin\\GenerateFactories");
    let out = compile(&root);
    let _ = std::fs::remove_dir_all(&root);
    let kinds: Vec<&str> = out.rejections.iter().map(|r| r.kind.name()).collect();
    assert_eq!(kinds, ["compile-plugin"]);
}

#[test]
fn a_compile_plugin_is_refused() {
    let root = store("other", "Acme_Probe", "Acme\\Probe\\Plugin\\GenerateFactories");
    let out = compile(&root);
    let _ = std::fs::remove_dir_all(&root);
    // Nothing else names the factory, so without the plugin it is not generated…
    assert!(!out.files.iter().any(|(n, _)| n == FACTORY));
    // …and the compile says why instead of passing.
    assert_eq!(out.rejections.len(), 1, "{:?}", out.rejections);
    let r = &out.rejections[0];
    assert_eq!(r.kind.name(), "compile-plugin");
    assert!(!r.kind.refused_by_magento());
    assert_eq!(r.file, "app/code/Acme/Probe/etc/di.xml");
    assert_eq!(r.line, 3);
    assert_eq!(
        r.message(),
        "plugin Acme\\Probe\\Plugin\\GenerateFactories (\"add_factories\") on \
         Magento\\Setup\\Module\\Di\\App\\Task\\Operation\\ProxyGenerator extends \
         setup:di:compile, which is unsupported and not recommended: magecommand runs no module \
         code during the compile, so whatever it generates would be missing"
    );
}
