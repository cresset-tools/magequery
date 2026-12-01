//! A fast `setup:upgrade` for development: decide natively whether the real command
//! has anything to do, and do the cheap parts of it in Rust when it hasn't.
//!
//! `bin/magento setup:upgrade` with nothing to upgrade still boots Magento and runs
//! every module's `Setup\Recurring` / `Setup\RecurringData` script. This module
//! splits that into:
//!
//! * [`Magento::upgraded_config_php`] — `Installer::createModulesConfig`: every
//!   module on disk in `<sequence>` order, a disabled one kept at 0. Only written
//!   when the current file is one this crate can reproduce byte for byte.
//! * [`Magento::dev_upgrade_check`] — everything that needs PHP: the
//!   `setup:db:status` validators, `app:config:status`, theme registration, and a
//!   check per core recurring script of whether it would change anything. A
//!   recurring script this module does not know (any non-core module's) always
//!   needs PHP.
//! * [`Magento::dev_upgrade_apply`] — the recurring work that is a plain write:
//!   Cron's "terminated by upgrade" update, the consumers' poison pill, and
//!   MysqlMq's missing queues.
//! * [`Magento::clean_caches`] — `Cache\Manager::clean` for file and Redis
//!   backends.
//!
//! A caller runs the PHP command whenever the check lists a reason, so a check that
//! errs towards "needs PHP" costs time, never correctness.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use crate::db::query::Db;
use crate::ids::{ClassName, ModuleName};
use crate::phparray::PhpValue;
use crate::{deploy, Error, Magento, Result};

/// What `setup:upgrade` would do to `app/etc/config.php`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigPhpUpdate {
    /// The module list is already what Magento would write.
    Unchanged,
    /// The new file, and the modules that changed.
    Rewrite { contents: String, added: Vec<String>, removed: Vec<String>, reordered: bool },
    /// The current file is not in the form Magento writes (hand-edited, a constant,
    /// comments), so rewriting it here could differ from what Magento would write.
    CannotReproduce(String),
}

/// What `DbInitStatementsCleanup` would do to `app/etc/env.php`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvPhpUpdate {
    Unchanged,
    /// The new file.
    Rewrite(String),
    /// The cleanup applies, but env.php is not laid out the way Magento writes it.
    CannotReproduce(String),
}

/// The outcome of [`Magento::dev_upgrade_check`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DevUpgradeCheck {
    /// Why the real `setup:upgrade` has to run. Empty means the fast path applies.
    pub needs_php: Vec<String>,
    /// MysqlMq queues to insert (the one recurring write with content).
    pub missing_queues: Vec<String>,
    /// Recurring scripts proven to do nothing this time, or deliberately skipped.
    pub recurring_skipped: Vec<String>,
    /// Modules whose `Setup\Recurring` / `Setup\RecurringData` PHP has to run —
    /// third-party ones, and core ones with work not done natively — with why, in
    /// module load order (one entry per reason). Running just these scripts is
    /// enough; `needs_php` is what needs the whole `setup:upgrade`.
    pub recurring_php: Vec<RecurringNeed>,
}

/// One reason a module's recurring scripts have to run in PHP.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct RecurringNeed {
    pub module: String,
    pub reason: String,
}

impl DevUpgradeCheck {
    fn recurring(&mut self, module: &str, reason: impl Into<String>) {
        self.recurring_php.push(RecurringNeed { module: module.to_owned(), reason: reason.into() });
    }

    /// The modules of [`Self::recurring_php`], each once, in load order.
    pub fn recurring_modules(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for need in &self.recurring_php {
            if !out.contains(&need.module.as_str()) {
                out.push(&need.module);
            }
        }
        out
    }
}

/// The core recurring scripts this module knows, by module. Any other module with
/// a `Setup\Recurring` or `Setup\RecurringData` class needs PHP.
const KNOWN_RECURRING: &[&str] = &[
    "Magento_Amqp",
    "Magento_Bundle",
    "Magento_Catalog",
    "Magento_CatalogInventory",
    "Magento_CatalogUrlRewrite",
    "Magento_ConfigurableProduct",
    "Magento_Cron",
    "Magento_Customer",
    "Magento_Indexer",
    "Magento_Integration",
    "Magento_MessageQueue",
    "Magento_MysqlMq",
    "Magento_ProductAlert",
    "Magento_Reports",
    "Magento_SalesSequence",
    "Magento_Stomp",
    "Magento_Theme",
    "Magento_Weee",
    "Magento_Wishlist",
];

const PRODUCT: (&str, &str) = ("catalog_product_entity", "entity_id");
const CATEGORY: (&str, &str) = ("catalog_category_entity", "entity_id");

/// `ExternalFKSetup::install` calls, per module: (external table, column, entity).
const EXTERNAL_FKS: &[(&str, &str, &str, (&str, &str))] = &[
    ("Magento_Bundle", "catalog_product_bundle_price_index", "entity_id", PRODUCT),
    ("Magento_Bundle", "catalog_product_bundle_selection", "product_id", PRODUCT),
    ("Magento_Catalog", "catalog_category_product", "category_id", CATEGORY),
    ("Magento_CatalogInventory", "cataloginventory_stock_item", "product_id", PRODUCT),
    ("Magento_CatalogUrlRewrite", "catalog_url_rewrite_product_category", "category_id", CATEGORY),
    ("Magento_CatalogUrlRewrite", "catalog_url_rewrite_product_category", "product_id", PRODUCT),
    ("Magento_ConfigurableProduct", "catalog_product_super_link", "product_id", PRODUCT),
    ("Magento_ProductAlert", "product_alert_price", "product_id", PRODUCT),
    ("Magento_ProductAlert", "product_alert_stock", "product_id", PRODUCT),
    ("Magento_Reports", "report_viewed_product_aggregated_daily", "product_id", PRODUCT),
    ("Magento_Reports", "report_viewed_product_aggregated_monthly", "product_id", PRODUCT),
    ("Magento_Reports", "report_viewed_product_aggregated_yearly", "product_id", PRODUCT),
    ("Magento_Reports", "report_compared_product_index", "product_id", PRODUCT),
    ("Magento_Reports", "report_viewed_product_index", "product_id", PRODUCT),
    ("Magento_Weee", "weee_tax", "entity_id", PRODUCT),
    ("Magento_Wishlist", "wishlist_item", "product_id", PRODUCT),
];

/// `Magento\Sales`'s `EntityPool` entities, and the stores `SequenceCreator` covers.
const SEQUENCE_ENTITIES: &[&str] = &["order", "invoice", "creditmemo", "shipment"];
const SEQUENCE_STORES: &[u32] = &[0, 1];

impl Magento {
    /// `DbInitStatementsCleanup::execute`, the first thing `setup:upgrade` does: drop
    /// the deprecated `SET NAMES utf8` from every connection's `initStatements`
    /// (and the key itself when nothing is left).
    pub fn cleaned_env_php(&self) -> Result<EnvPhpUpdate> {
        let path = self.config_dir().join("env.php");
        let text = std::fs::read_to_string(&path).map_err(|source| Error::Io { file: path.clone(), source })?;
        let mut tree = crate::phparray::parse(&text).map_err(|detail| Error::Parse { file: path.clone(), detail })?;
        let mut modified = false;
        if let PhpValue::Array(top) = &mut tree
            && let Some((_, PhpValue::Array(db))) = top.iter_mut().find(|(k, _)| k.as_str() == Some("db"))
        {
            for (k, group) in db.iter_mut() {
                if !matches!(k.as_str(), Some("connection" | "slave_connection")) {
                    continue;
                }
                let PhpValue::Array(conns) = group else { continue };
                for (_, conn) in conns.iter_mut() {
                    let PhpValue::Array(items) = conn else { continue };
                    let Some(i) = items.iter().position(|(k, _)| k.as_str() == Some("initStatements")) else {
                        continue;
                    };
                    let PhpValue::Str(init) = &items[i].1 else { continue };
                    match remove_set_names_utf8(init) {
                        None => {
                            items.remove(i);
                            modified = true;
                        }
                        Some(cleaned) if cleaned != *init => {
                            items[i].1 = PhpValue::Str(cleaned);
                            modified = true;
                        }
                        Some(_) => {}
                    }
                }
            }
        }
        if !modified {
            return Ok(EnvPhpUpdate::Unchanged);
        }
        let original = crate::phparray::parse(&text).map_err(|detail| Error::Parse { file: path.clone(), detail })?;
        if original.to_magento_php_file().as_deref() != Some(text.as_str()) {
            return Ok(EnvPhpUpdate::CannotReproduce(
                "app/etc/env.php needs its SET NAMES utf8 removed and is not laid out the way Magento writes it".into(),
            ));
        }
        match tree.to_magento_php_file() {
            Some(contents) => Ok(EnvPhpUpdate::Rewrite(contents)),
            None => Ok(EnvPhpUpdate::CannotReproduce("app/etc/env.php holds a value Magento would rewrite".into())),
        }
    }

    /// `Installer::createModulesConfig` without `--enable-modules`/`--disable-modules`:
    /// every module on disk, in the order `ModuleList\Loader` sorts them, a module
    /// that `config.php` disables staying at 0, and modules no longer on disk
    /// dropped. The other sections keep their place and content.
    pub fn upgraded_config_php(&self) -> Result<ConfigPhpUpdate> {
        let path = self.config_dir().join("config.php");
        let text = std::fs::read_to_string(&path).map_err(|source| Error::Io { file: path.clone(), source })?;
        let tree = crate::phparray::parse(&text).map_err(|detail| Error::Parse { file: path.clone(), detail })?;
        match tree.to_magento_php_file() {
            Some(same) if same == text => {}
            _ => {
                return Ok(ConfigPhpUpdate::CannotReproduce(
                    "app/etc/config.php is not laid out the way Magento writes it".into(),
                ))
            }
        }
        let PhpValue::Array(sections) = &tree else {
            return Ok(ConfigPhpUpdate::CannotReproduce("app/etc/config.php does not return an array".into()));
        };

        let current: Vec<(String, bool)> = match tree.get("modules").and_then(PhpValue::as_array) {
            Some(items) => items
                .iter()
                .filter_map(|(k, v)| {
                    // `!$currentModules[$module]`: 0, false and "0" are off.
                    let enabled = !matches!(v.scalar_string().as_deref(), Some("0") | Some("false") | Some(""));
                    Some((k.as_str()?.to_string(), enabled))
                })
                .collect(),
            None => Vec::new(),
        };
        let disabled: BTreeSet<&str> = current.iter().filter(|(_, on)| !on).map(|(n, _)| n.as_str()).collect();

        // Every module on disk: the ones config.php lists and the ones it doesn't.
        let mut on_disk: Vec<(ModuleName, Vec<ModuleName>)> =
            self.index.modules.iter().map(|m| (m.name.clone(), m.sequence.clone())).collect();
        on_disk.extend(self.index.check.on_disk_not_in_config.iter().map(|m| (m.name.clone(), m.sequence.clone())));
        let order = crate::engine::index::sort_by_sequence(on_disk.iter().map(|(n, s)| (n, s.as_slice())))
            .map_err(|detail| Error::Parse { file: PathBuf::from("etc/module.xml"), detail })?;

        let wanted: Vec<(String, bool)> =
            order.iter().map(|n| (n.as_str().to_string(), !disabled.contains(n.as_str()))).collect();
        if wanted == current {
            return Ok(ConfigPhpUpdate::Unchanged);
        }

        let before: BTreeSet<&str> = current.iter().map(|(n, _)| n.as_str()).collect();
        let after: BTreeSet<&str> = wanted.iter().map(|(n, _)| n.as_str()).collect();
        let added: Vec<String> = after.difference(&before).map(|s| s.to_string()).collect();
        let removed: Vec<String> = before.difference(&after).map(|s| s.to_string()).collect();
        let reordered = added.is_empty() && removed.is_empty();

        let modules = PhpValue::Array(
            wanted
                .iter()
                .map(|(n, on)| (PhpValue::Str(n.clone()), PhpValue::Int(i64::from(*on))))
                .collect(),
        );
        // `array_merge($current, ['modules' => …])`: the key keeps its position,
        // or goes last when the file had none.
        let mut items = sections.clone();
        match items.iter_mut().find(|(k, _)| k.as_str() == Some("modules")) {
            Some((_, v)) => *v = modules,
            None => items.push((PhpValue::Str("modules".into()), modules)),
        }
        let Some(contents) = PhpValue::Array(items).to_magento_php_file() else {
            return Ok(ConfigPhpUpdate::CannotReproduce("app/etc/config.php holds a value Magento would rewrite".into()));
        };
        Ok(ConfigPhpUpdate::Rewrite { contents, added, removed, reordered })
    }

    /// Whether a development `setup:upgrade` needs PHP, and if not, which of its
    /// writes are left to do natively. Errors only when the store cannot be read at
    /// all; a check that cannot decide adds a reason instead.
    pub fn dev_upgrade_check(&self) -> Result<DevUpgradeCheck> {
        let mut out = DevUpgradeCheck::default();
        let env = deploy::read_env(self.config_dir(), &self.index.vfs)?;
        if env.get("MAGE_MODE").and_then(PhpValue::as_str) == Some("production") {
            return Err(Error::Db(
                "MAGE_MODE is production: the fast setup:upgrade is for development only".into(),
            ));
        }

        // The validators of setup:db:status.
        match self.db_status() {
            Ok(st) if st.is_up_to_date() => {}
            Ok(st) => {
                let mut what = Vec::new();
                if !st.schema_changes.is_empty() {
                    what.push(format!("{} schema change(s)", st.schema_changes.len()));
                }
                if !st.schema_patches.is_empty() {
                    what.push(format!("{} schema patch(es)", st.schema_patches.len()));
                }
                if !st.data_patches.is_empty() {
                    what.push(format!("{} data patch(es)", st.data_patches.len()));
                }
                if !st.module_versions.is_empty() {
                    what.push(format!("{} module version(s)", st.module_versions.len()));
                }
                what.extend(st.errors.iter().map(|e| format!("check failed: {e}")));
                out.needs_php.push(format!("database: {}", what.join(", ")));
            }
            Err(e) => out.needs_php.push(format!("database: {e}")),
        }
        match self.config_status() {
            Ok(st) if !st.import_required() => {}
            Ok(st) => {
                let changed: Vec<&str> = st.sections.iter().filter(|s| s.changed).map(|s| s.name.as_str()).collect();
                out.needs_php.push(format!("app:config:import: {} changed", changed.join(", ")));
            }
            Err(e) => out.needs_php.push(format!("app:config:import: {e}")),
        }

        self.check_recurring(&env, &mut out);
        Ok(out)
    }

    fn check_recurring(&self, env: &PhpValue, out: &mut DevUpgradeCheck) {
        let enabled: HashMap<&str, &Path> =
            self.index.modules.iter().filter(|m| m.enabled).map(|m| (m.name.as_str(), m.path.as_path())).collect();

        // `Installer::getSchemaDataHandler`: `Vendor\Module\Setup\Recurring{,Data}`.
        for m in self.index.modules.iter().filter(|m| m.enabled) {
            if KNOWN_RECURRING.contains(&m.name.as_str()) {
                continue;
            }
            let ns = m.name.as_str().replace('_', "\\");
            for class in ["Recurring", "RecurringData"] {
                let class = ClassName::new(format!("{ns}\\Setup\\{class}"));
                let Some(file) = self.index.resolver.file_for(&class) else { continue };
                match self.loki_dependency_recurring(&file) {
                    Some(target) => self.check_loki_dependencies(m.name.as_str(), &target, &enabled, out),
                    None => out.recurring(m.name.as_str(), format!("{} is not ported", class.as_str())),
                }
            }
        }

        let on = |m: &str| enabled.contains_key(m);

        // Broker topology (Amqp, Stomp).
        for (module, key) in [("Magento_Amqp", "amqp"), ("Magento_Stomp", "stomp")] {
            if !on(module) {
                continue;
            }
            let configured = env
                .get("queue")
                .and_then(|q| q.get(key))
                .and_then(|a| a.get("host"))
                .and_then(PhpValue::scalar_string)
                .is_some_and(|h| !h.is_empty());
            if configured {
                out.recurring(module, format!("the {key} broker topology is declared by PHP"));
            } else {
                out.recurring_skipped.push(format!("{module} (no {key} connection)"));
            }
        }

        // Config-based integrations.
        if on("Magento_Integration") {
            let declaring: Vec<&str> = self
                .index
                .modules
                .iter()
                .filter(|m| m.enabled && m.path.join("etc/integration/config.xml").is_file())
                .map(|m| m.name.as_str())
                .collect();
            if declaring.is_empty() {
                out.recurring_skipped.push("Magento_Integration (no integration/config.xml)".into());
            } else {
                out.recurring("Magento_Integration", format!("integrations declared by {}", declaring.join(", ")));
            }
        }

        // Theme registration (the design-config grid rebuild is skipped).
        if on("Magento_Theme") {
            match self.unregistered_themes() {
                Ok(missing) if missing.is_empty() => {
                    out.recurring_skipped.push("Magento_Theme (all themes registered)".into())
                }
                Ok(missing) => out.recurring("Magento_Theme", format!("themes to register: {}", missing.join(", "))),
                Err(e) => out.recurring("Magento_Theme", format!("theme registration: {e}")),
            }
        }

        // MysqlMq: the missing queues are inserted natively.
        if on("Magento_MysqlMq") {
            match self.missing_db_queues() {
                Ok(q) => out.missing_queues = q,
                Err(e) => out.recurring("Magento_MysqlMq", e.to_string()),
            }
        }

        // The rest read the database.
        let mut db = match self.upgrade_db() {
            Ok(db) => db,
            Err(e) => {
                out.needs_php.push(format!("database: {e}"));
                return;
            }
        };
        let prefix = self.db_config().map(|c| c.table_prefix).unwrap_or_default();
        let (db, prefix) = (&mut db, prefix.as_str());

        self.check_external_fks(db, prefix, &on, out);
        if on("Magento_SalesSequence") {
            self.check_sales_sequences(db, prefix, out);
        }
        if on("Magento_Customer") {
            check_customer_grid(db, prefix, out);
        }
        if on("Magento_Indexer") {
            self.check_indexers(db, prefix, out);
        }
        // Installer runs the recurring scripts in module-list order.
        let rank: HashMap<&str, usize> =
            self.index.modules.iter().enumerate().map(|(i, m)| (m.name.as_str(), i)).collect();
        out.recurring_php.sort_by_key(|n| rank.get(n.module.as_str()).copied().unwrap_or(usize::MAX));
    }

    /// The module a Loki `Setup\Recurring` checks, when that script is exactly
    /// `Loki\Components\Setup\ModuleDependencies::enableMissingDependencies('<Module>')`
    /// (Loki_Components, LokiCheckout_Core and others like them), and that class is
    /// the known one: enable every `<sequence>` module of `<Module>` that is not
    /// enabled. Anything else is `None`, and runs in PHP.
    fn loki_dependency_recurring(&self, file: &Path) -> Option<String> {
        let src = strip_ws(&std::fs::read_to_string(file).ok()?);
        let same_ns = src.contains("namespaceLoki\\Components\\Setup;");
        let imported = src.contains("useLoki\\Components\\Setup\\ModuleDependencies;");
        let ctor = src.contains("publicfunction__construct(privateModuleDependencies$moduleDependencies){}")
            || src.contains("publicfunction__construct(privateModuleDependencies$moduleDependencies,){}");
        if !(same_ns || imported)
            || !ctor
            || !src.contains("classRecurringimplementsInstallSchemaInterface{")
            || src.matches("function").count() != 2
        {
            return None;
        }
        let call = "publicfunctioninstall(SchemaSetupInterface$setup,ModuleContextInterface$context){$this->moduleDependencies->enableMissingDependencies('";
        let rest = &src[src.find(call)? + call.len()..];
        let (target, tail) = rest.split_once('\'')?;
        if !tail.starts_with(");}}") || target.is_empty() || !target.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return None;
        }

        let deps = self.index.resolver.file_for(&ClassName::new("Loki\\Components\\Setup\\ModuleDependencies".to_owned()))?;
        let deps = strip_ws(&std::fs::read_to_string(deps).ok()?);
        let known = [
            "$moduleXmlPath=$modulePath.'/etc/module.xml';",
            "foreach($rootNode->module->sequence->moduleas$sequenceModule){$moduleSequence[]=(string)$sequenceModule['name'];}",
            "foreach($moduleSequenceas$requiredModule){if(!$this->moduleManager->isEnabled($requiredModule)){$missingModules[]=$requiredModule;}}",
            "publicfunctionenableMissingDependencies(string$moduleName):void{$missingDependencies=$this->getMissingDependencies($moduleName);",
            "$this->moduleStatus->setIsEnabled(true,$missingDependencies);}",
        ];
        known.iter().all(|k| deps.contains(k)).then(|| target.to_owned())
    }

    /// Loki's `enableMissingDependencies(target)` natively: nothing to do when
    /// every `<sequence>` module of `target` is enabled. (It would still rewrite
    /// config.php, with the content this run already wrote.) A module to enable
    /// is left to PHP.
    fn check_loki_dependencies(&self, module: &str, target: &str, enabled: &HashMap<&str, &Path>, out: &mut DevUpgradeCheck) {
        let Some(t) = self.index.modules.iter().find(|m| m.name.as_str() == target) else {
            out.recurring(module, format!("Loki module dependencies of {target}: module not found"));
            return;
        };
        let missing: Vec<&str> =
            t.sequence.iter().map(|s| s.as_str()).filter(|s| !enabled.contains_key(s)).collect();
        if missing.is_empty() {
            out.recurring_skipped.push(format!("{module} (sequence modules enabled)"));
        } else {
            out.recurring(module, format!("Loki enables {target}'s sequence modules {}", missing.join(", ")));
        }
    }

    fn upgrade_db(&self) -> Result<Db> {
        let cfg = self.db_config()?;
        let conn = crate::default_connection(&cfg)?.clone();
        crate::db::status::open(&conn).map_err(Error::Db)
    }

    /// `ExternalFKSetup::install` adds a foreign key only when the external column
    /// has none to the entity table, and only when the entity column is the primary
    /// key; otherwise (a staging `row_id` schema) it rewrites keys, left to PHP.
    fn check_external_fks(&self, db: &mut Db, prefix: &str, on: &dyn Fn(&str) -> bool, out: &mut DevUpgradeCheck) {
        let mut missing = Vec::new();
        let mut checked: BTreeSet<&str> = BTreeSet::new();
        for &(module, table, column, (entity, entity_column)) in EXTERNAL_FKS {
            if !on(module) {
                continue;
            }
            checked.insert(module);
            let primary: std::result::Result<Option<String>, String> = db.exec_first(
                "SELECT COLUMN_NAME FROM information_schema.KEY_COLUMN_USAGE \
                 WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = ? AND CONSTRAINT_NAME = 'PRIMARY' \
                 AND COLUMN_NAME = ?",
                (format!("{prefix}{entity}"), entity_column),
            );
            match primary {
                Ok(Some(_)) => {}
                Ok(None) => {
                    missing.push((module, format!("{entity}.{entity_column} is not the primary key")));
                    continue;
                }
                Err(e) => {
                    missing.push((module, e));
                    continue;
                }
            }
            let fk: std::result::Result<Option<String>, String> = db.exec_first(
                "SELECT CONSTRAINT_NAME FROM information_schema.KEY_COLUMN_USAGE \
                 WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = ? AND COLUMN_NAME = ? \
                 AND REFERENCED_TABLE_NAME = ?",
                (format!("{prefix}{table}"), column, format!("{prefix}{entity}")),
            );
            match fk {
                Ok(Some(_)) => {}
                Ok(None) => missing.push((module, format!("foreign key {table}.{column} → {entity}"))),
                Err(e) => missing.push((module, e)),
            }
        }
        if missing.is_empty() {
            out.recurring_skipped.extend(checked.into_iter().map(|m| format!("{m} (foreign keys present)")));
        } else {
            for (module, reason) in missing {
                out.recurring(module, reason);
            }
        }
    }

    /// `SequenceCreator::create`: a `sequence_<entity>_<store>` table recorded in
    /// `sales_sequence_meta` for stores 0 and 1 and every `EntityPool` entity.
    fn check_sales_sequences(&self, db: &mut Db, prefix: &str, out: &mut DevUpgradeCheck) {
        // The pool is a di.xml argument; a module other than Magento_Sales adding to
        // it would add an entity this list does not know.
        let extended: Vec<&str> = self
            .index
            .modules
            .iter()
            .filter(|m| m.enabled && m.name.as_str() != "Magento_Sales")
            .filter(|m| {
                std::fs::read_to_string(m.path.join("etc/di.xml"))
                    .is_ok_and(|s| s.contains("Magento\\SalesSequence\\Model\\EntityPool"))
            })
            .map(|m| m.name.as_str())
            .collect();
        if !extended.is_empty() {
            out.recurring("Magento_SalesSequence", format!("EntityPool extended by {}", extended.join(", ")));
            return;
        }
        let rows: std::result::Result<Vec<(String, u32, String)>, String> = db.query(format!(
            "SELECT entity_type, store_id, sequence_table FROM `{prefix}sales_sequence_meta`"
        ));
        let rows = match rows {
            Ok(r) => r,
            Err(e) => {
                out.recurring("Magento_SalesSequence", e.to_string());
                return;
            }
        };
        let have: BTreeSet<(String, u32, String)> = rows.into_iter().collect();
        let mut missing = Vec::new();
        for entity in SEQUENCE_ENTITIES {
            for &store in SEQUENCE_STORES {
                let table = format!("{prefix}sequence_{entity}_{store}");
                if !have.contains(&(entity.to_string(), store, table.clone())) {
                    missing.push(table);
                }
            }
        }
        if missing.is_empty() {
            out.recurring_skipped.push("Magento_SalesSequence (sequences present)".into());
        } else {
            out.recurring("Magento_SalesSequence", format!("missing {}", missing.join(", ")));
        }
    }

    /// Indexer Recurring: every indexer has a state row whose `hash_config` matches
    /// its configuration, and every scheduled indexer has its mview triggers.
    fn check_indexers(&self, db: &mut Db, prefix: &str, out: &mut DevUpgradeCheck) {
        match self.indexer_config_hashes() {
            Ok(expected) => {
                let rows: std::result::Result<Vec<(String, Option<String>)>, String> =
                    db.query(format!("SELECT indexer_id, hash_config FROM `{prefix}indexer_state`"));
                match rows {
                    Ok(rows) => {
                        let stored: HashMap<String, Option<String>> = rows.into_iter().collect();
                        let mut stale = Vec::new();
                        for (id, hash) in &expected {
                            match stored.get(id) {
                                Some(Some(h)) if h == hash => {}
                                Some(_) => stale.push(format!("{id} (config changed)")),
                                None => stale.push(format!("{id} (new)")),
                            }
                        }
                        if !stale.is_empty() {
                            out.recurring("Magento_Indexer", stale.join(", "));
                            return;
                        }
                    }
                    Err(e) => {
                        out.recurring("Magento_Indexer", e.to_string());
                        return;
                    }
                }
            }
            Err(e) => {
                out.recurring("Magento_Indexer", e.to_string());
                return;
            }
        }
        match self.missing_mview_triggers(db, prefix) {
            Ok(missing) if missing.is_empty() => {
                out.recurring_skipped.push("Magento_Indexer (config hashes and triggers current)".into())
            }
            Ok(missing) => out.recurring("Magento_Indexer", format!("missing triggers {}", missing.join(", "))),
            Err(e) => out.recurring("Magento_Indexer", e.to_string()),
        }
    }

    /// The writes left on the fast path: Cron marks running jobs as terminated,
    /// MessageQueue puts a new poison pill so consumers restart on the new code,
    /// MysqlMq inserts missing queues. Returns a line per write.
    pub fn dev_upgrade_apply(&self, check: &DevUpgradeCheck) -> Result<Vec<String>> {
        let on = |m: &str| self.index.modules.iter().any(|x| x.enabled && x.name.as_str() == m);
        let mut db = self.upgrade_db()?;
        let prefix = self.db_config()?.table_prefix;
        let mut done = Vec::new();

        // `Installer::cleanMemoryTables`: every MEMORY-engine table is emptied.
        let memory: Vec<String> = db
            .query(
                "SELECT TABLE_NAME FROM information_schema.TABLES \
                 WHERE TABLE_SCHEMA = DATABASE() AND ENGINE = 'MEMORY'",
            )
            .map_err(Error::Db)?;
        for t in &memory {
            db.query_drop(format!("TRUNCATE TABLE `{}`", t.replace('`', "``"))).map_err(Error::Db)?;
        }
        if !memory.is_empty() {
            done.push(format!("memory tables emptied: {}", memory.join(", ")));
        }
        if on("Magento_Cron") {
            db.exec::<u8>(
                format!(
                    "UPDATE `{prefix}cron_schedule` SET status = 'error', \
                     messages = 'The job is terminated due to system upgrade' WHERE status = 'running'"
                ),
                (),
            )
            .map_err(Error::Db)?;
            done.push("cron: running jobs marked as terminated".into());
        }
        if on("Magento_MysqlMq") && !check.missing_queues.is_empty() {
            for q in &check.missing_queues {
                db.exec::<u8>(format!("INSERT INTO `{prefix}queue` (name) VALUES (?)"), (q,)).map_err(Error::Db)?;
            }
            done.push(format!("queues added: {}", check.missing_queues.join(", ")));
        }
        if on("Magento_MessageQueue") {
            let version = php_uniqid("version-");
            let table = format!("`{prefix}queue_poison_pill`");
            let existing: Option<String> =
                db.query_first(format!("SELECT version FROM {table} LIMIT 1")).map_err(Error::Db)?;
            if existing.is_some_and(|v| !v.is_empty()) {
                db.exec::<u8>(format!("UPDATE {table} SET version = ?"), (&version,)).map_err(Error::Db)?;
            } else {
                db.exec::<u8>(format!("INSERT INTO {table} (version) VALUES (?)"), (&version,)).map_err(Error::Db)?;
            }
            done.push(format!("consumers told to restart (poison pill {version})"));
        }
        Ok(done)
    }

    /// `Cache\Manager::clean` over every cache type, as a flush of each configured
    /// frontend: a file backend's directory is emptied, a Redis backend's database
    /// flushed. Other backends are an error, for the caller to hand to PHP.
    pub fn clean_caches(&self) -> std::result::Result<Vec<String>, String> {
        let env = deploy::read_env(self.config_dir(), &self.index.vfs).map_err(|e| e.to_string())?;
        let cache = deploy::cache_config(&env);
        let redis = deploy::redis_config(&env);
        let mut done = Vec::new();
        let mut flushed: Vec<(String, Option<u16>, Option<String>)> = Vec::new();
        for (id, dir) in [("default", "var/cache"), ("page_cache", "var/page_cache")] {
            let backend = cache.frontends.iter().find(|f| f.id == id).map(|f| f.backend.as_str()).unwrap_or_default();
            match self.cache_backend(backend) {
                CacheBackend::File => {
                    let path = self.root().join(dir);
                    let n = empty_dir(&path).map_err(|e| format!("{id} cache: emptying {dir}: {e}"))?;
                    done.push(format!("{id} cache: emptied {dir} ({n} entries)"));
                }
                CacheBackend::Redis => {
                    let inst = redis
                        .instances
                        .iter()
                        .find(|i| i.purpose == id)
                        .ok_or_else(|| format!("{id} cache: no Redis settings in env.php"))?;
                    let target = (inst.host.clone(), inst.port, inst.database.clone());
                    let at = format!(
                        "Redis {}{}",
                        inst.host,
                        inst.database.as_deref().map(|d| format!(" db {d}")).unwrap_or_default()
                    );
                    if flushed.contains(&target) {
                        done.push(format!("{id} cache: {at}, flushed already"));
                        continue;
                    }
                    crate::redis::flushdb(inst).map_err(|e| format!("{id} cache: {e}"))?;
                    flushed.push(target);
                    done.push(format!("{id} cache: flushed {at}"));
                }
                CacheBackend::Other(other) => return Err(format!("{id} cache: backend {other} is cleaned by PHP")),
            }
        }
        Ok(done)
    }

    /// Where a cache frontend with this `backend` setting really keeps its
    /// entries. Where the framework builds caches on Symfony adapters
    /// (`SymfonyAdapterProvider`: Mage-OS 3 and later, Magento 2.4.9) it maps
    /// the lowercased name through a fixed table, and anything else, a backend
    /// CLASS name included, falls back to the filesystem; before that the name is
    /// a Zend/Cm backend class.
    fn cache_backend(&self, backend: &str) -> CacheBackend {
        let name = backend.trim_start_matches('\\');
        if self.symfony_cache() {
            return match name.to_ascii_lowercase().as_str() {
                "redis" | "valkey" => CacheBackend::Redis,
                "memcached" | "libmemcached" | "database" | "apc" | "apcu" | "two_levels" | "twolevel" => {
                    CacheBackend::Other(name.to_owned())
                }
                _ => CacheBackend::File,
            };
        }
        match name {
            "" | "Cm_Cache_Backend_File" | "Magento\\Framework\\Cache\\Backend\\File" | "file" => CacheBackend::File,
            "Cm_Cache_Backend_Redis" | "Magento\\Framework\\Cache\\Backend\\Redis" | "redis" => CacheBackend::Redis,
            other => CacheBackend::Other(other.to_owned()),
        }
    }

    fn framework_file(&self, class: &str) -> Option<PathBuf> {
        self.index.resolver.file_for(&ClassName::new(class.to_owned()))
    }

    fn symfony_cache(&self) -> bool {
        self.framework_file("Magento\\Framework\\Cache\\Frontend\\Adapter\\SymfonyAdapterProvider").is_some()
    }

    /// Write cache entries (id, cache type, payload) the way PHP's cache would
    /// save them, so the next PHP boot reads them instead of rebuilding. Only for
    /// the layouts this is known for — the default frontend on Mage-OS's Symfony
    /// Redis or filesystem adapter, with its tag index — and only for a cache
    /// type that is enabled and has no frontend of its own: an entry of any
    /// other type is left out with a line saying why. `Err` says why nothing was
    /// written (never a failure: PHP rebuilds the entries itself).
    pub fn fill_config_cache(&self, entries: &[(&str, CacheType, String)]) -> std::result::Result<Vec<String>, String> {
        let env = deploy::read_env(self.config_dir(), &self.index.vfs).map_err(|e| e.to_string())?;
        if !self.symfony_cache() {
            return Err("the framework's cache is not built on Symfony adapters".into());
        }
        let mut skipped = Vec::new();
        let unusable = |t: CacheType| -> Option<String> {
            let code = t.code();
            let enabled = env
                .get("cache_types")
                .and_then(|c| c.get(code))
                .and_then(PhpValue::scalar_string)
                .is_some_and(|v| v == "1" || v == "true");
            if !enabled {
                return Some(format!("the {code} cache type is disabled"));
            }
            if env.get("cache").and_then(|c| c.get("type")).and_then(|c| c.get(code)).is_some() {
                return Some(format!("the {code} cache type has its own frontend"));
            }
            None
        };
        let entries: Vec<&(&str, CacheType, String)> = entries
            .iter()
            .filter(|(id, t, _)| match unusable(*t) {
                Some(why) => {
                    skipped.push(format!("config cache: {} left for PHP to build ({why})", id.to_ascii_uppercase()));
                    false
                }
                None => true,
            })
            .collect();
        if entries.is_empty() {
            return Ok(skipped);
        }
        let empty = PhpValue::Array(Vec::new());
        let frontend = env
            .get("cache")
            .and_then(|c| c.get("frontend"))
            .and_then(|f| f.get("default"))
            .unwrap_or(&empty);
        let backend = frontend.get("backend").and_then(PhpValue::scalar_string).unwrap_or_default();

        // Frontend\Factory: `id_prefix` (or `prefix`), else from the config dir path.
        let prefix = ["id_prefix", "prefix"]
            .iter()
            .find_map(|k| frontend.get(k).and_then(PhpValue::scalar_string).filter(|p| !p.is_empty()))
            .unwrap_or_else(|| {
                use md5::{Digest, Md5};
                // DirectoryList::CONFIG: the root's app/etc, or the directory a sandbox
                // points it at (MAGE_DIRS), as given.
                let dir = match &self.index.config_override {
                    Some(etc) => format!("{}/", etc.display()),
                    None => format!("{}/app/etc/", self.real_root().display()),
                };
                let hex: String = Md5::digest(dir.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
                format!("{}_", &hex[..3])
            });
        let lifetime: u64 = frontend
            .get("lifetime")
            .or_else(|| frontend.get("frontend_options").and_then(|o| o.get("lifetime")))
            .and_then(PhpValue::scalar_string)
            .and_then(|v| v.parse().ok())
            .unwrap_or(7200);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_secs();
        let items: Vec<CacheItem> = entries
            .iter()
            .map(|(id, t, data)| CacheItem {
                id: id.to_ascii_uppercase(),
                value: cache_item(data, now, lifetime, t.tags()),
                tags: t.tags(),
            })
            .collect();

        match self.cache_backend(&backend) {
            CacheBackend::Redis => self.fill_redis(&env, &prefix, lifetime, &items)?,
            CacheBackend::File => {
                if frontend.get("backend_options").and_then(|o| o.get("cache_dir")).is_some() {
                    return Err("the file cache has its own cache_dir".into());
                }
                self.fill_files(&backend, &prefix, now + lifetime, &items)?
            }
            CacheBackend::Other(other) => return Err(format!("the default cache backend is {other}")),
        }
        let mut lines: Vec<String> = entries
            .iter()
            .map(|(id, _, data)| format!("config cache: wrote {} ({} KB)", id.to_ascii_uppercase(), data.len() / 1024))
            .collect();
        lines.extend(skipped);
        Ok(lines)
    }

    /// `RedisAdapter` items plus `RedisTagAdapter::onSave`'s index.
    fn fill_redis(
        &self,
        env: &PhpValue,
        prefix: &str,
        lifetime: u64,
        items: &[CacheItem],
    ) -> std::result::Result<(), String> {
        let adapter = self
            .framework_source("Magento\\Framework\\Cache\\Frontend\\Adapter\\SymfonyAdapters\\RedisTagAdapter");
        let known = ["'cache:tags:'", "'cache:all_ids'", "'cache:id_tags:'", "ID_TAGS_TTL_BUFFER = 3600"];
        if !known.iter().all(|k| adapter.contains(k)) {
            return Err("this Redis tag adapter's layout is not known".into());
        }
        let redis = deploy::redis_config(env);
        let inst = redis.instances.iter().find(|i| i.purpose == "default").ok_or("no Redis settings in env.php")?;
        let mut commands: Vec<Vec<String>> = Vec::new();
        for CacheItem { id, value, tags } in items {
            commands.push(vec!["SET".into(), format!("{prefix}:{id}"), value.clone(), "EX".into(), lifetime.to_string()]);
            commands.push(vec!["SADD".into(), "cache:all_ids".into(), id.clone()]);
            for tag in *tags {
                commands.push(vec!["SADD".into(), format!("cache:tags:{prefix}{tag}"), id.clone()]);
            }
            let reverse = format!("cache:id_tags:{prefix}{id}");
            commands.push(vec!["DEL".into(), reverse.clone()]);
            let mut sadd = vec!["SADD".into(), reverse.clone()];
            sadd.extend(tags.iter().map(|t| (*t).to_owned()));
            commands.push(sadd);
            commands.push(vec!["EXPIRE".into(), reverse, (lifetime + 3600).to_string()]);
        }
        crate::redis::pipeline(inst, &commands)
    }

    /// `FilesystemAdapter` files (`FilesystemTrait::doSave`) under
    /// `var/cache/<prefix>/`, plus `FilesystemTagAdapter::onSave`'s
    /// `var/cache/symfony/tags/<TAG>` id lists.
    fn fill_files(
        &self,
        backend: &str,
        prefix: &str,
        expires_at: u64,
        items: &[CacheItem],
    ) -> std::result::Result<(), String> {
        let save = self.framework_source("Symfony\\Component\\Cache\\Traits\\FilesystemTrait");
        let common = self.framework_source("Symfony\\Component\\Cache\\Traits\\FilesystemCommonTrait");
        let tags = self
            .framework_source("Magento\\Framework\\Cache\\Frontend\\Adapter\\SymfonyAdapters\\FilesystemTagAdapter");
        let known = save.contains("$expiresAt.\"\\n\".rawurlencode($id).\"\\n\".$value")
            && common.contains("hash('xxh128', static::class.$id, true)")
            && common.contains("substr($hash, 2, 20)")
            && tags.contains("'/tags/'")
            && tags.contains("implode(\"\\n\", $ids) . \"\\n\"");
        if !known {
            return Err("this file cache layout is not known".into());
        }
        let cache = self.real_root().join("var/cache");
        let dir = cache.join(prefix);
        for CacheItem { id, value, .. } in items {
            let file = symfony_cache_file(&dir, id);
            let parent = file.parent().ok_or("cache file without a directory")?;
            std::fs::create_dir_all(parent).map_err(|e| format!("creating {}: {e}", parent.display()))?;
            // FilesystemCommonTrait::write: a temporary file, its mtime set to
            // the expiry, renamed into place.
            let tmp = dir.join(format!(".magecommand-{}", std::process::id()));
            let contents = format!("{expires_at}\n{}\n{value}", raw_url_encode(id));
            std::fs::write(&tmp, contents).map_err(|e| format!("writing {}: {e}", tmp.display()))?;
            let mtime = std::time::UNIX_EPOCH + std::time::Duration::from_secs(expires_at);
            std::fs::File::options()
                .write(true)
                .open(&tmp)
                .and_then(|f| f.set_modified(mtime))
                .map_err(|e| format!("touching {}: {e}", tmp.display()))?;
            std::fs::rename(&tmp, &file).map_err(|e| format!("renaming to {}: {e}", file.display()))?;
        }
        // The tag adapter's directory is the backend options' `cache_dir`, which
        // Frontend\\Factory::_getBackendOptions sets (to var/cache) only when it
        // falls back to its default backend: no backend, `file`, or anything
        // that is not a loadable class. A backend CLASS (the Zend Redis one)
        // gets none, and the adapter uses var/cache/symfony.
        let name = backend.trim_start_matches('\\');
        let is_class = !name.is_empty() && name != "Cm_Cache_Backend_File" && self.framework_file(name).is_some();
        let tag_dir = if is_class { cache.join("symfony/tags") } else { cache.join("tags") };
        std::fs::create_dir_all(&tag_dir).map_err(|e| format!("creating {}: {e}", tag_dir.display()))?;
        let mut tags: Vec<&str> = Vec::new();
        for item in items {
            for tag in item.tags {
                if !tags.contains(tag) {
                    tags.push(tag);
                }
            }
        }
        for tag in tags {
            let path = tag_dir.join(tag);
            let content = std::fs::read_to_string(&path).unwrap_or_default();
            // FilesystemTagAdapter::getTagIds: up to the last newline, trimmed.
            let body = content.rfind('\n').map_or(content.as_str(), |i| &content[..i]).trim();
            let mut ids: Vec<&str> = if body.is_empty() { Vec::new() } else { body.split('\n').collect() };
            let before = ids.len();
            for item in items.iter().filter(|i| i.tags.contains(&tag)) {
                if !ids.contains(&item.id.as_str()) {
                    ids.push(&item.id);
                }
            }
            if ids.len() != before {
                let out = format!("{}\n", ids.join("\n"));
                std::fs::write(&path, out).map_err(|e| format!("writing {}: {e}", path.display()))?;
            }
        }
        Ok(())
    }

    fn framework_source(&self, class: &str) -> String {
        self.framework_file(class).and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default()
    }

    /// The store root as PHP sees it (`BP` is a resolved `__DIR__`).
    fn real_root(&self) -> PathBuf {
        std::fs::canonicalize(self.root()).unwrap_or_else(|_| self.root().to_path_buf())
    }
}

/// The cache types [`Magento::fill_config_cache`] writes entries of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheType {
    /// `App\\Cache\\Type\\Config`: merged XML configs (`GLOBAL__DICONFIG`, …).
    Config,
    /// `App\\Interception\\Cache\\CompiledConfig`: the plugin lists.
    CompiledConfig,
}

impl CacheType {
    /// The `cache_types` key in env.php.
    fn code(self) -> &'static str {
        match self {
            CacheType::Config => "config",
            CacheType::CompiledConfig => "compiled_config",
        }
    }

    /// The tags an entry is saved with: the type's own, then the global one.
    fn tags(self) -> &'static [&'static str] {
        match self {
            CacheType::Config => &["CONFIG", "MAGE"],
            CacheType::CompiledConfig => &["COMPILED_CONFIG", "MAGE"],
        }
    }
}

/// One cache entry ready to write: id, the saved item, its tags.
struct CacheItem {
    id: String,
    value: String,
    tags: &'static [&'static str],
}

/// `FilesystemCommonTrait::getFile` for a `FilesystemAdapter` rooted at `dir`.
fn symfony_cache_file(dir: &Path, id: &str) -> PathBuf {
    use base64::Engine;
    let digest = xxhash_rust::xxh3::xxh3_128(format!("Symfony\\Component\\Cache\\Adapter\\FilesystemAdapter{id}").as_bytes());
    // PHP's raw xxh128 is the canonical (big-endian) form.
    let hash = base64::engine::general_purpose::STANDARD.encode(digest.to_be_bytes()).replace('/', "-");
    dir.join(hash[..1].to_ascii_uppercase()).join(hash[1..2].to_ascii_uppercase()).join(&hash[2..22])
}

/// PHP's `rawurlencode`.
fn raw_url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// One saved cache item: `Symfony::prepareItemWithMetadata`'s wrapper, as the
/// marshaller PHP-serializes it.
fn cache_item(data: &str, now: u64, lifetime: u64, tags: &[&str]) -> String {
    let list: String = tags.iter().enumerate().map(|(i, t)| format!("i:{i};s:{}:\"{t}\";", t.len())).collect();
    format!(
        "a:4:{{s:4:\"data\";s:{}:\"{data}\";s:5:\"mtime\";i:{now};s:6:\"expire\";i:{};s:4:\"tags\";a:{}:{{{list}}}}}",
        data.len(),
        now + lifetime,
        tags.len(),
    )
}

/// [`Magento::cache_backend`].
#[derive(Debug, PartialEq, Eq)]
enum CacheBackend {
    File,
    Redis,
    Other(String),
}

/// `json_encode` (PHP's default flags) of a string → bool map: the payload of
/// the `interception` cache entry.
pub fn php_json_bool_map<'a>(entries: impl IntoIterator<Item = (&'a str, bool)>) -> String {
    let mut out = String::from("{");
    for (i, (key, value)) in entries.into_iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        crate::indexerhash::json_str(key, &mut out);
        out.push(':');
        out.push_str(if value { "true" } else { "false" });
    }
    out.push('}');
    out
}

impl Magento {
    /// Tables a scheduled indexer subscribes to whose `AFTER INSERT/UPDATE/DELETE`
    /// trigger is missing. Indexer Recurring drops and re-creates these triggers on
    /// every run; when they all exist the re-creation is taken as a no-op (their
    /// bodies are not compared).
    fn missing_mview_triggers(&self, db: &mut Db, prefix: &str) -> std::result::Result<Vec<String>, String> {
        let enabled: Vec<String> = db.query(format!("SELECT view_id FROM `{prefix}mview_state` WHERE mode = 'enabled'"))?;
        if enabled.is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<(String, String)> = db.query(
            "SELECT EVENT_OBJECT_TABLE, EVENT_MANIPULATION FROM information_schema.TRIGGERS \
             WHERE TRIGGER_SCHEMA = DATABASE() AND ACTION_TIMING = 'AFTER'",
        )?;
        let have: BTreeSet<(String, String)> =
            rows.into_iter().map(|(t, e)| (t, e.to_ascii_uppercase())).collect();
        let indexers = self.indexers(None, false).map_err(|e| e.to_string())?;
        let mut missing = BTreeSet::new();
        for ix in indexers.iter().filter(|ix| ix.view_id.as_ref().is_some_and(|v| enabled.contains(v))) {
            for sub in &ix.subscriptions {
                let table = format!("{prefix}{}", sub.table);
                for event in ["INSERT", "UPDATE", "DELETE"] {
                    if !have.contains(&(table.clone(), event.to_string())) {
                        missing.insert(format!("{table} {}", event.to_ascii_lowercase()));
                    }
                }
            }
        }
        Ok(missing.into_iter().collect())
    }
}

/// Customer RecurringData reindexes the customer grid when its table is missing or
/// its indexer is invalid.
fn check_customer_grid(db: &mut Db, prefix: &str, out: &mut DevUpgradeCheck) {
    let table: std::result::Result<Option<String>, String> = db.exec_first(
        "SELECT TABLE_NAME FROM information_schema.TABLES WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = ?",
        (format!("{prefix}customer_grid_flat"),),
    );
    let status: std::result::Result<Option<String>, String> = db.query_first(format!(
        "SELECT status FROM `{prefix}indexer_state` WHERE indexer_id = 'customer_grid'"
    ));
    match (table, status) {
        (Ok(Some(_)), Ok(Some(s))) if s != "invalid" => {
            out.recurring_skipped.push("Magento_Customer (customer grid valid)".into())
        }
        (Ok(None), _) => out.recurring("Magento_Customer", "customer_grid_flat is missing"),
        (Err(e), _) | (_, Err(e)) => out.recurring("Magento_Customer", e.to_string()),
        _ => out.recurring("Magento_Customer", "the customer grid needs a reindex"),
    }
}

/// Empty a directory the way `CleanupFiles::emptyDir` does: every entry
/// `Directory::search('*')` returns, which leaves dotfiles (`.htaccess`) alone. A
/// missing directory is nothing to do.
pub fn empty_dir(dir: &Path) -> std::io::Result<usize> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let mut n = 0;
    for entry in entries {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
        n += 1;
    }
    Ok(n)
}

/// PHP's `uniqid($prefix)`: the prefix, then the time as 8 hex digits of seconds
/// and 5 of microseconds.
fn php_uniqid(prefix: &str) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    format!("{prefix}{:08x}{:05x}", now.as_secs(), now.subsec_micros())
}

/// `InitStatementsCleanup::removeSetNamesUtf8`: `None` means "remove the key".
fn remove_set_names_utf8(init: &str) -> Option<String> {
    // PHP's empty(): "" and "0".
    let php_empty = |s: &str| s.is_empty() || s == "0";
    if php_empty(php_trim(init, PHP_TRIM)) {
        return None;
    }
    if !init.to_ascii_lowercase().contains("set names utf8") {
        return Some(init.to_string());
    }
    let cleaned = replace_set_names(init);
    let cleaned = php_trim(&cleaned, PHP_TRIM).to_string();
    let cleaned = collapse_semicolons(&cleaned);
    let cleaned = php_trim(&cleaned, ";");
    let cleaned = collapse_ws(cleaned);
    if php_empty(&cleaned) { None } else { Some(cleaned + ";") }
}

/// PHP trim()'s default characters.
const PHP_TRIM: &str = " \t\n\r\0\x0B";

fn php_trim<'a>(s: &'a str, chars: &str) -> &'a str {
    s.trim_matches(|c| chars.contains(c))
}

/// PCRE `\s`: space, \t, \n, \v, \f, \r.
fn is_pcre_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// `preg_replace('/\s*SET\s+NAMES\s+utf8(?!mb4)(?:\s*;|\s+COLLATE\s+[\w_]+\s*;?)\s*/i', '', $s)`.
fn replace_set_names(s: &str) -> String {
    let b = s.as_bytes();
    let ws = |mut i: usize| {
        while i < b.len() && is_pcre_space(b[i]) {
            i += 1;
        }
        i
    };
    let lit = |i: usize, w: &str| -> Option<usize> {
        let end = i + w.len();
        (end <= b.len() && b[i..end].eq_ignore_ascii_case(w.as_bytes())).then_some(end)
    };
    let ws1 = |i: usize| -> Option<usize> {
        let j = ws(i);
        (j > i).then_some(j)
    };
    let attempt = |start: usize| -> Option<usize> {
        let i = lit(ws(start), "SET")?;
        let i = lit(ws1(i)?, "NAMES")?;
        let i = lit(ws1(i)?, "utf8")?;
        if lit(i, "mb4").is_some() {
            return None;
        }
        // `\s*;`
        let j = ws(i);
        let end = if j < b.len() && b[j] == b';' {
            j + 1
        } else {
            // `\s+COLLATE\s+[\w_]+\s*;?`
            let k = lit(ws1(i)?, "COLLATE")?;
            let mut k = ws1(k)?;
            let w0 = k;
            while k < b.len() && (b[k].is_ascii_alphanumeric() || b[k] == b'_') {
                k += 1;
            }
            if k == w0 {
                return None;
            }
            let k = ws(k);
            if k < b.len() && b[k] == b';' { k + 1 } else { k }
        };
        Some(ws(end))
    };
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match attempt(i) {
            Some(end) => i = end,
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// `preg_replace('/;\s*;+/', ';', $s)`.
fn collapse_semicolons(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b';' {
            let mut j = i + 1;
            while j < b.len() && is_pcre_space(b[j]) {
                j += 1;
            }
            if j < b.len() && b[j] == b';' {
                while j < b.len() && b[j] == b';' {
                    j += 1;
                }
                out.push(b';');
                i = j;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `preg_replace('/\s+/', ' ', $s)`.
/// `s` without any whitespace, for matching PHP source by shape.
fn strip_ws(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_ws = false;
    for c in s.chars() {
        if c.is_ascii() && is_pcre_space(c as u8) {
            if !in_ws {
                out.push(' ');
            }
            in_ws = true;
        } else {
            out.push(c);
            in_ws = false;
        }
    }
    out
}

#[cfg(test)]
mod cache_fill_tests {
    use super::*;

    #[test]
    fn item_matches_what_mage_os_4_saves() {
        // The tail of Mage-OS 4.0.0's own `interception` item (Redis, phpredis).
        let item = cache_item("{\"A\\\\B\":true}", 1795686969, 7200, &["CONFIG", "MAGE"]);
        assert_eq!(
            item,
            "a:4:{s:4:\"data\";s:13:\"{\"A\\\\B\":true}\";s:5:\"mtime\";i:1795686969;\
             s:6:\"expire\";i:1795694169;s:4:\"tags\";a:2:{i:0;s:6:\"CONFIG\";i:1;s:4:\"MAGE\";}}"
        );
    }

    #[test]
    fn file_names_match_symfony_filesystem_adapter() {
        // Files Mage-OS 4.0.0 wrote under var/cache/bgc_/.
        for (id, rel) in [
            ("INTERCEPTION", "P/O/rbt8zBz3xd8JO6vOpu3w"),
            ("GLOBAL__DICONFIG", "F/4/vBQImTBH4yWB1ooPtK1w"),
            ("SYSTEM", "U/M/BxQoUkY7CRvTH6C9zcgw"),
        ] {
            assert_eq!(symfony_cache_file(Path::new("/c"), id), Path::new("/c").join(rel), "{id}");
        }
    }

    #[test]
    fn bool_map_is_php_json() {
        let json = php_json_bool_map([("Magento\\Store\\Model\\Store", true), ("a/b", false)]);
        assert_eq!(json, r#"{"Magento\\Store\\Model\\Store":true,"a\/b":false}"#);
    }
}

#[cfg(test)]
mod init_statement_tests {
    use super::remove_set_names_utf8 as clean;

    /// Expected values from PHP running Magento's own `removeSetNamesUtf8`.
    #[test]
    fn set_names_utf8_is_removed_like_magento() {
        let cases: &[(&str, Option<&str>)] = &[
            ("SET NAMES utf8;", None),
            ("  ", None),
            ("SET NAMES utf8mb4;", Some("SET NAMES utf8mb4;")),
            ("SET NAMES utf8; SET time_zone = '+00:00';", Some("SET time_zone = '+00:00';")),
            ("SET sql_mode = '';\nset names UTF8 collate utf8_general_ci;  SET  a=1;;", Some("SET sql_mode = '';SET a=1;")),
            ("SET time_zone = '+00:00';", Some("SET time_zone = '+00:00';")),
            ("0", None),
            ("SET NAMES utf8 ;;; ;0", Some(" ;0;")),
            ("SET NAMES utf8mb3;", Some("SET NAMES utf8mb3;")),
            ("SET NAMES utf8 COLLATE utf8_unicode_ci", None),
            ("X;SET NAMES utf8;Y", Some("X;Y;")),
        ];
        for (input, want) in cases {
            assert_eq!(clean(input).as_deref(), *want, "{input:?}");
        }
    }
}
