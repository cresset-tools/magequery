//! The two ways the compiled plugin lists read config scopes DIFFERENTLY from
//! the ObjectManager config. Both were divergences from `setup:di:compile`
//! found by differential testing, both are fixed, and both are easy to undo by
//! "simplifying" the merge — which is why they are pinned here.
//!
//! `PluginListGenerator` does not share a reader with the ObjectManager
//! config, and the two disagree about the `primary`/`global` pair in two
//! independent ways:
//!
//!   ORDER  the plugin lists read module `global` first and `primary` second,
//!          so `app/etc/di.xml` wins the pair. (Mage-OS 3.0+'s `write()` moves
//!          the scope being compiled to the END of `scopePriorityScheme` and is
//!          called with `primary`, not `global`; the runtime's `PluginList`
//!          does the same on every platform.) Magento Open Source's
//!          `setup:di:compile` reads `primary` first, but into files its
//!          runtime never loads (magento/magento2#40407), so magecommand
//!          compiles modules-first there too and only re-derives Magento's
//!          order for `di verify`.
//!
//!   FILES  the generator's primary glob is `{di.xml,*/di.xml}` — the exact
//!          filename — against the ObjectManager config's
//!          `{*di.xml,*/*di.xml}`. So `app/etc/zz_di.xml` contributes
//!          preferences and virtualTypes but no plugins.
//!
//! Neither is reachable on a stock install — nothing declares one plugin in
//! both `app/etc/di.xml` and a module's `etc/di.xml`, and there is no second
//! `app/etc/*di.xml` — which is why the whole-tree oracle comparison was clean
//! at 4108 generated classes and 16 metadata files while both were wrong. The
//! ground truth below came from spliced probes against a real install, and
//! these tests are what keeps that evidence from evaporating into prose.

use std::path::Path;

use magecommand_engine::build::compute_outputs;
use magecommand_engine::definitions::Definitions;
use magecommand_engine::pluginlist::ScopeOrderPluginLists;
use magequery_core::{Magento, PluginScopeOrder};

/// Write one file, creating parents.
fn put(root: &Path, rel: &str, body: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).expect("mkdir");
    std::fs::write(&p, body).expect("write");
}

/// A minimal module: one plugged class and four plugin classes.
fn scaffold(root: &Path) {
    put(root, "app/etc/config.php", "<?php\nreturn ['modules' => ['Acme_Scope' => 1]];\n");
    put(
        root,
        "app/code/Acme/Scope/etc/module.xml",
        r#"<?xml version="1.0"?>
<config xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:noNamespaceSchemaLocation="urn:magento:framework:Module/etc/module.xsd">
    <module name="Acme_Scope"/>
</config>
"#,
    );
    put(
        root,
        "app/code/Acme/Scope/registration.php",
        "<?php\n\n\\Magento\\Framework\\Component\\ComponentRegistrar::register(\n    \\Magento\\Framework\\Component\\ComponentRegistrar::MODULE,\n    'Acme_Scope',\n    __DIR__\n);\n",
    );
    put(
        root,
        "app/code/Acme/Scope/Model/Pair.php",
        "<?php\n\nnamespace Acme\\Scope\\Model;\n\nclass Pair\n{\n    public function act(int $n): int\n    {\n        return $n;\n    }\n}\n",
    );
    for cls in ["Early", "Late", "Replaced", "Middle", "ZzOnly"] {
        put(
            root,
            &format!("app/code/Acme/Scope/Plugin/{cls}.php"),
            &format!("<?php\n\nnamespace Acme\\Scope\\Plugin;\n\nclass {cls}\n{{\n    public function afterAct($subject, int $result): int\n    {{\n        return $result;\n    }}\n}}\n"),
        );
    }
}

/// Compile a tree and return its emitted files by name.
fn compile(root: &Path) -> Vec<(String, String)> {
    let magento = Magento::open(root).expect("open synthetic root");
    let generated_code = root.join("generated/code");
    let mut defs = Definitions::scan(&magento, root, &generated_code);
    compute_outputs(&magento, &mut defs, root).files
}

fn file_of<'a>(files: &'a [(String, String)], name: &str) -> &'a str {
    files
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, b)| b.as_str())
        .unwrap_or_else(|| {
            panic!(
                "no emitted file {name}; emitted: {:?}",
                files.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>()
            )
        })
}

/// Scope ORDER: the plugin lists read `primary` AFTER module `global`, so
/// `app/etc/di.xml` wins the pair.
///
/// Ground truth, from a real compile with the primary `<type>` spliced into
/// `app/etc/di.xml` (a second `app/etc/*di.xml` would not have been read at
/// all — see the next test):
///
/// ```text
/// primary   scope_reset type=Early    sortOrder=70
///           scope_kept  type=Late     sortOrder=80
/// global    scope_reset type=Replaced (no sortOrder)
///           scope_middle type=Middle  sortOrder=10
///
/// MAGENTO  _data: scope_reset(70,Early) scope_middle(10,Middle) scope_kept(80,Late)
/// ```
///
/// Three things have to come out right, and they fail independently:
///
///   - the `instance` is `app/etc`'s `Early`, not the module's `Replaced`;
///   - the `sortOrder` is 70. Note this one passed even BEFORE the order was
///     fixed, for the wrong reason: merging primary first left 70 in place as
///     an inherited attribute rather than as the winning scope's value. So it
///     is not evidence on its own;
///   - `_data` key order is `array_replace_recursive(global, primary)` —
///     global's keys in global's order, then primary-only keys appended. That
///     falls out of recording each plugin's first appearance in the READ
///     order, which is why the merge and the emitter's `band()` have to agree
///     on what that order is.
///
/// This is specific to plugin lists. The ObjectManager config merges the same
/// two scopes the OTHER way, module-over-primary, which is already pinned by
/// the `OperationPool` behaviour noted in `engine/di.rs` — so a fix must not
/// simply reverse the merge order for everything.
#[test]
fn primary_scope_wins_over_module_global_in_plugin_lists() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    scaffold(root);
    put(
        root,
        "app/etc/di.xml",
        r#"<?xml version="1.0"?>
<config xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:noNamespaceSchemaLocation="urn:magento:framework:ObjectManager/etc/config.xsd">
    <type name="Acme\Scope\Model\Pair">
        <plugin name="scope_reset" type="Acme\Scope\Plugin\Early" sortOrder="70"/>
        <plugin name="scope_kept" type="Acme\Scope\Plugin\Late" sortOrder="80"/>
    </type>
</config>
"#,
    );
    put(
        root,
        "app/code/Acme/Scope/etc/di.xml",
        r#"<?xml version="1.0"?>
<config xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:noNamespaceSchemaLocation="urn:magento:framework:ObjectManager/etc/config.xsd">
    <type name="Acme\Scope\Model\Pair">
        <plugin name="scope_reset" type="Acme\Scope\Plugin\Replaced"/>
        <plugin name="scope_middle" type="Acme\Scope\Plugin\Middle" sortOrder="10"/>
    </type>
</config>
"#,
    );

    let files = compile(root);
    let list = file_of(&files, "metadata/global|primary|plugin-list.php");

    let entry = entry_of(list, "scope_reset");
    assert!(
        entry.contains("'sortOrder' => 70"),
        "primary's sortOrder 70 must survive the module's re-declaration, got:\n{entry}"
    );
    assert!(
        entry.contains("Acme\\\\Scope\\\\Plugin\\\\Early"),
        "primary's type must survive too, got:\n{entry}"
    );
    // Execution order follows from the values: 10, 70, 80.
    assert_eq!(
        processed_chain(list, "Acme\\\\Scope\\\\Model\\\\Pair_act___self"),
        ["scope_middle", "scope_reset", "scope_kept"]
    );
    // `_data` keeps the fold's key order: the global scope's order, with
    // primary-only keys appended.
    assert_eq!(
        data_key_order(list),
        ["scope_reset", "scope_middle", "scope_kept"],
        "_data must carry array_replace_recursive(global, primary) key order"
    );
}

/// Install a stand-in for Magento Open Source's `PluginListGenerator`: the
/// line of `write()` the scope order is read off. Its `write()` only APPENDS a
/// scope the scheme lacks (2.4.4 through 2.4.9, and Mage-OS before 3.0).
#[cfg(not(windows))]
fn magento_open_source_generator(root: &Path) {
    put(
        root,
        "vendor/composer/installed.json",
        r#"{
    "packages": [
        {
            "name": "magento/framework",
            "version": "103.0.9",
            "type": "magento2-library",
            "install-path": "../magento/framework",
            "autoload": {
                "files": ["registration.php"],
                "psr-4": {"Magento\\Framework\\": ""}
            }
        }
    ],
    "dev": false
}
"#,
    );
    put(
        root,
        "vendor/magento/framework/registration.php",
        "<?php\n\\Magento\\Framework\\Component\\ComponentRegistrar::register(\n    \\Magento\\Framework\\Component\\ComponentRegistrar::LIBRARY,\n    'magento/framework',\n    __DIR__\n);\n",
    );
    put(
        root,
        "vendor/magento/framework/Interception/PluginListGenerator.php",
        r#"<?php
// The one part of Magento's generator the compile reads: write() only appends
// a scope the scheme lacks, so `primary` is read before `global`.

namespace Magento\Framework\Interception;

class PluginListGenerator
{
    public function write(array $scopes): void
    {
        foreach ($scopes as $scope) {
            if (false === in_array($scope, $this->scopePriorityScheme, true)) {
                $this->scopePriorityScheme[] = $scope;
            }
        }
    }
}
"#,
    );
}

/// The spliced probe of the test above, as `app/etc/di.xml` and the module's
/// `etc/di.xml`.
#[cfg(not(windows))]
fn splice_scope_pair(root: &Path) {
    put(
        root,
        "app/etc/di.xml",
        r#"<?xml version="1.0"?>
<config xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:noNamespaceSchemaLocation="urn:magento:framework:ObjectManager/etc/config.xsd">
    <type name="Acme\Scope\Model\Pair">
        <plugin name="scope_reset" type="Acme\Scope\Plugin\Early" sortOrder="70"/>
        <plugin name="scope_kept" type="Acme\Scope\Plugin\Late" sortOrder="80"/>
    </type>
</config>
"#,
    );
    put(
        root,
        "app/code/Acme/Scope/etc/di.xml",
        r#"<?xml version="1.0"?>
<config xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:noNamespaceSchemaLocation="urn:magento:framework:ObjectManager/etc/config.xsd">
    <type name="Acme\Scope\Model\Pair">
        <plugin name="scope_reset" type="Acme\Scope\Plugin\Replaced"/>
        <plugin name="scope_middle" type="Acme\Scope\Plugin\Middle" sortOrder="10"/>
    </type>
</config>
"#,
    );
}

/// The `global|primary` list re-derived reading `primary` first, as `di
/// verify` does for a Magento Open Source archive.
#[cfg(not(windows))]
fn rederive_primary_first(root: &Path) -> String {
    let lists = ScopeOrderPluginLists::derive(root).expect("re-derive the plugin lists");
    std::fs::read_to_string(lists.path().join("primary-first/global|primary|plugin-list.php")).expect("global list")
}

/// On Magento Open Source, magecommand still COMPILES modules-first — the
/// order the runtime rebuilds the lists in, since it never loads the ones
/// `setup:di:compile` writes (magento/magento2#40407). Only the re-derivation
/// `di verify` compares a Magento archive against reads `primary` first.
///
/// Ground truth for that re-derivation: the same splice, compiled by Magento
/// Open Source 2.4.9's `setup:di:compile`:
///
/// ```text
/// MAGENTO  _data: scope_reset(0,Replaced) scope_kept(80,Late) scope_middle(10,Middle)
///          Pair_act___self: after [scope_reset, scope_middle, scope_kept]
/// ```
///
/// `scope_reset` takes the module's `type` and the mapper's default
/// `sortOrder` 0, because the module's declaration omits it.
///
/// Not run on Windows: the re-derived lists are written to disk under names
/// containing `|`, which a Windows filename cannot hold.
#[cfg(not(windows))]
#[test]
fn magento_open_source_compiles_modules_first_and_rederives_primary_first() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    scaffold(root);
    magento_open_source_generator(root);
    splice_scope_pair(root);

    let magento = Magento::open(root).expect("open synthetic root");
    assert_eq!(magento.installed_plugin_scope_order(), PluginScopeOrder::PrimaryFirst);
    assert_eq!(magento.plugin_scope_order(), PluginScopeOrder::ModulesFirst);

    // The compile: unchanged, app/etc wins.
    let files = compile(root);
    let list = file_of(&files, "metadata/global|primary|plugin-list.php");
    assert!(entry_of(list, "scope_reset").contains("Acme\\\\Scope\\\\Plugin\\\\Early"));
    assert_eq!(data_key_order(list), ["scope_reset", "scope_middle", "scope_kept"]);

    // The re-derivation compiles what `di compile` compiles, whatever another
    // compile left in `generated/`: its modules-first list is the compiled one.
    let compiled = list.to_owned();
    put(
        root,
        "generated/code/Acme/Scope/Model/Pair/Interceptor.php",
        "<?php\n\nnamespace Acme\\Scope\\Model\\Pair;\n\nclass Interceptor extends \\Acme\\Scope\\Model\\Pair\n{\n    public function stale(): void\n    {\n    }\n}\n",
    );
    let lists = ScopeOrderPluginLists::derive(root).expect("re-derive the plugin lists");
    let modules_first =
        std::fs::read_to_string(lists.path().join("modules-first/global|primary|plugin-list.php")).expect("global list");
    assert_eq!(modules_first, compiled, "the modules-first re-derivation must equal the compile");

    // The re-derivation: Magento's order.
    let list = rederive_primary_first(root);
    let entry = entry_of(&list, "scope_reset");
    assert!(
        entry.contains("'sortOrder' => 0"),
        "the module's re-declaration (no sortOrder: 0) must win, got:\n{entry}"
    );
    assert!(
        entry.contains("Acme\\\\Scope\\\\Plugin\\\\Replaced"),
        "the module's type must win, got:\n{entry}"
    );
    assert_eq!(
        processed_chain(&list, "Acme\\\\Scope\\\\Model\\\\Pair_act___self"),
        ["scope_reset", "scope_middle", "scope_kept"]
    );
    assert_eq!(
        data_key_order(&list),
        ["scope_reset", "scope_kept", "scope_middle"],
        "_data must carry array_replace_recursive(primary, global) key order"
    );
}

/// Plugins that tie on `sortOrder` run in the order their scopes are read,
/// so the scope order decides which `after` plugins an `around` plugin wraps.
///
/// `app/etc/di.xml` declares an `after` plugin and a module an `after` and an
/// `around` plugin on the same type, none with a `sortOrder` — the shape of
/// Magento's own `execute_commit_callbacks` on the DB adapter meeting a
/// module that wraps `commit()`. Magento Open Source 2.4.9's
/// `setup:di:compile` writes, for that real case:
///
/// ```text
/// <type>_commit___self => [4 => [execute_commit_callbacks, <module after>], 2 => <module around>]
/// ```
///
/// — every `after` plugin on the outer level. The runtime reads the module
/// first, which puts `app/etc`'s plugin INSIDE the around plugin; that is
/// what magecommand compiles, and the re-derivation reproduces Magento's file.
/// Not run on Windows, for the same reason as the test above.
#[cfg(not(windows))]
#[test]
fn tied_plugins_run_in_scope_read_order() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    scaffold(root);
    magento_open_source_generator(root);
    put(
        root,
        "app/code/Acme/Scope/Plugin/Wrap.php",
        "<?php\n\nnamespace Acme\\Scope\\Plugin;\n\nclass Wrap\n{\n    public function aroundAct($subject, callable $proceed, int $n): int\n    {\n        return $proceed($n);\n    }\n}\n",
    );
    put(
        root,
        "app/etc/di.xml",
        r#"<?xml version="1.0"?>
<config xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:noNamespaceSchemaLocation="urn:magento:framework:ObjectManager/etc/config.xsd">
    <type name="Acme\Scope\Model\Pair">
        <plugin name="core_after" type="Acme\Scope\Plugin\Early"/>
    </type>
</config>
"#,
    );
    put(
        root,
        "app/code/Acme/Scope/etc/di.xml",
        r#"<?xml version="1.0"?>
<config xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:noNamespaceSchemaLocation="urn:magento:framework:ObjectManager/etc/config.xsd">
    <type name="Acme\Scope\Model\Pair">
        <plugin name="module_after" type="Acme\Scope\Plugin\Late"/>
        <plugin name="module_around" type="Acme\Scope\Plugin\Wrap"/>
    </type>
</config>
"#,
    );

    let files = compile(root);
    let compiled = file_of(&files, "metadata/global|primary|plugin-list.php");
    assert_eq!(
        processed_chain(compiled, "Acme\\\\Scope\\\\Model\\\\Pair_act___self"),
        ["module_after", "module_around"]
    );
    assert_eq!(
        processed_chain(compiled, "Acme\\\\Scope\\\\Model\\\\Pair_act_module_around"),
        ["core_after"],
        "modules read first: app/etc's after plugin runs inside the around plugin"
    );

    let rederived = rederive_primary_first(root);
    assert_eq!(
        processed_chain(&rederived, "Acme\\\\Scope\\\\Model\\\\Pair_act___self"),
        ["core_after", "module_after", "module_around"],
        "primary first: both after plugins on the outer level"
    );
    assert!(
        !rederived.contains("Pair_act_module_around"),
        "primary first: nothing runs inside the around plugin:\n{rederived}"
    );
}

/// Scope FILES: the plugin lists read only `app/etc/di.xml`, not `*di.xml`.
/// Two different resolvers, and only one of them applies to plugins:
///
/// ```text
/// App\Arguments\FileResolver\Primary::get   {*di.xml,*/*di.xml}
/// App\Config\FileResolver::get 'primary'    {di.xml,*/di.xml}
/// ```
///
/// `PluginListGenerator`'s reader is `ObjectManager\Config\Reader\Dom`, which
/// uses the latter — so a file like `app/etc/zz_extra_di.xml` contributes
/// nothing to any plugin list. Probed on a real install: a plugin in
/// `app/etc/di.xml` lands in the compiled list (3 occurrences), the same
/// plugin in `app/etc/zz_probe_di.xml` appears 0 times.
///
/// The wide glob is RIGHT for the ObjectManager config, which is the other
/// half of this test: a `<preference>` and a `<virtualType>` in the same
/// `zz_` file DO reach `global.php` (verified on the same install). So this is
/// a second, narrower file list for the plugin map — narrowing
/// `primary_di_files` itself would break the half that works, and this test
/// fails if someone does.
#[test]
fn a_second_primary_di_file_feeds_the_object_manager_config_but_not_plugin_lists() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    scaffold(root);
    put(
        root,
        "app/etc/di.xml",
        r#"<?xml version="1.0"?>
<config xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:noNamespaceSchemaLocation="urn:magento:framework:ObjectManager/etc/config.xsd">
    <type name="Acme\Scope\Model\Pair">
        <plugin name="in_main_di" type="Acme\Scope\Plugin\Early" sortOrder="91"/>
    </type>
</config>
"#,
    );
    // Matched by `{*di.xml,*/*di.xml}` but NOT by `{di.xml,*/di.xml}`.
    put(
        root,
        "app/etc/zz_extra_di.xml",
        r#"<?xml version="1.0"?>
<config xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:noNamespaceSchemaLocation="urn:magento:framework:ObjectManager/etc/config.xsd">
    <preference for="Acme\Scope\Api\ProbeInterface" type="Acme\Scope\Model\Pair"/>
    <type name="Acme\Scope\Model\Pair">
        <plugin name="in_zz_di" type="Acme\Scope\Plugin\ZzOnly" sortOrder="92"/>
    </type>
</config>
"#,
    );

    let files = compile(root);

    // The half that is already correct: the ObjectManager config DOES read it.
    let global = file_of(&files, "metadata/global.php");
    assert!(
        global.contains("ProbeInterface"),
        "a preference in app/etc/zz_extra_di.xml belongs in global.php — \
         `App\\Arguments\\FileResolver\\Primary` globs `*di.xml`"
    );

    // The half that diverges: no plugin list may see it.
    let list = file_of(&files, "metadata/global|primary|plugin-list.php");
    assert!(
        list.contains("in_main_di"),
        "app/etc/di.xml's plugin must be in the list"
    );
    assert!(
        !list.contains("in_zz_di"),
        "app/etc/zz_extra_di.xml's plugin must NOT be in any plugin list — \
         the generator's reader globs `{{di.xml,*/di.xml}}`. Full list:\n{list}"
    );
}

/// The `'name' => array ( ... )` block for one plugin, for assertion messages
/// that show the whole entry rather than a bare `false`.
fn entry_of<'a>(list: &'a str, name: &str) -> &'a str {
    let key = format!("'{name}' => ");
    let start = list
        .find(&key)
        .unwrap_or_else(|| panic!("no entry {name} in:\n{list}"));
    let rest = &list[start..];
    let end = rest.find("),").map(|i| i + 2).unwrap_or(rest.len());
    &rest[..end]
}

/// Plugin keys of the `_data` section (index 0), in emitted order. Plugin
/// names sit one indent level deeper than the type they hang off.
fn data_key_order(list: &str) -> Vec<String> {
    let chunk = list.split("\n  1 => ").next().expect("a _data section");
    chunk
        .lines()
        .filter_map(|l| {
            let body = l.strip_prefix("      '")?;
            body.strip_suffix("' => ").map(str::to_owned)
        })
        .collect()
}

/// The `_processed` chain for one `<class>_<method>___self` key, in order.
fn processed_chain(list: &str, key: &str) -> Vec<String> {
    let start = list
        .find(key)
        .unwrap_or_else(|| panic!("no processed key {key} in:\n{list}"));
    let rest = &list[start..];
    // Up to the next key of the section, or the section's end.
    let end = rest.find("\n    '").or_else(|| rest.find("\n  ),")).unwrap_or(rest.len());
    rest[..end]
        .lines()
        .filter_map(|l| {
            let t = l.trim();
            t.strip_prefix("0 => '")
                .or_else(|| t.strip_prefix("1 => '"))
                .or_else(|| t.strip_prefix("2 => '"))
                .and_then(|s| s.strip_suffix("',"))
                .map(str::to_owned)
        })
        .collect()
}

