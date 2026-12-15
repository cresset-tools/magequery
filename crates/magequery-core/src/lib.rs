//! magequery-core: static analysis of a Magento 2 codebase.
//!
//! The library never prints, never exits, and never reads ambient state — it takes a
//! filesystem root, builds an index, and returns owned, structured data. The `magequery`
//! CLI is a thin renderer on top.
//!
//! ```no_run
//! use magequery_core::{Magento, ids::{ClassName, Area}};
//!
//! let mage = Magento::open("/path/to/magento")?;
//! for d in mage.diagnostics() {
//!     eprintln!("warning: {}", d.message);
//! }
//! let res = mage.resolve(&ClassName::new("Magento\\Quote\\Api\\CartManagementInterface"), Area::Global)?;
//! println!("instantiates {}", res.concrete);
//! # Ok::<(), magequery_core::Error>(())
//! ```

pub mod error;
pub mod fsutil;
pub mod ids;
pub mod model;
pub mod source;

mod breadth;
mod composer;
mod configstatus;
mod engine;
#[cfg(feature = "db")]
mod db;
#[cfg(feature = "db")]
mod dbstatus;
#[cfg(feature = "db")]
mod schemadiff;
#[cfg(feature = "db")]
pub mod devupgrade;
#[cfg(feature = "db")]
mod indexerhash;
mod configdom;
mod diconfig;
pub use diconfig::DiScope;
mod schemadecl;
mod decrypt;
mod deploy;
mod doctor;
mod eav;
mod graphql;
mod parse;
mod php;
pub mod phparray;
pub mod phpver;
mod redis;
mod registration;
mod sql;
mod queries;
mod sysconfig;
mod whatis;
pub mod laminas_alias;

pub use configstatus::{ConfigSection, ConfigStatus, Section as ConfigSectionHash};
pub use error::{Diagnostic, Error, Result, Severity};
pub use engine::index::OpenOptions;
pub use ids::{Area, ClassName, ConfigPath, EventName, ModuleName};
pub use model::{
    plugin_read_rank, DiExport, DiSummary, ObjectRef, PluginDecl, PluginScopeOrder, PreferenceDecl,
    TypeArgDecl, TypeNodePosition, TypeSharedDecl, VirtualTypeDecl,
};
pub use model::{
    AclResource, AdminRole, AdminRule, AdminUser, ArgItem, ArgValue, Argument, BaselineEntry, BaselineOutcome, ByArea,
    ChainNode, ChainPluginRef, ChainStep, ConfigSourceKind, ConfigValue,
    ConsoleCommand, ControllerAction, CronJob, CronJobLive, CronJobs, CronRun,
    CspPolicy, CspThemeWhitelist, CspValue, CspValueKind, CspWhitelist,
    DbColumn, DbConfig, DbConnection, DbConstraint, DbIndex, DbPing,
    BaselineChoice, DbTable, DepEdge, DoctorBaseline, DoctorCheck, DoctorFinding, DoctorPolicy, StaleEntry, DoctorLint,
    DoctorReport, EavAttribute, EavAttributeCard,
    EavCatalogFlags, EavEntityType, EavScope, EavSetMembership, EavSetupKind, EavSetupProp,
    EavSetupRef, EavValueKind, EmailTemplate,
    EmailTemplateOverride, ExtendedType, ExtensionAttribute,
    Fieldset, FieldsetAspect, FieldsetField, FieldsetFieldHit,
    ExtensionJoin, GqlArg, GqlField, GqlKind, GqlType,
    Indexer, IndexerLive, InstanceInfo, Integration, InterceptKind,
    LayoutContribution, LayoutLayer, LayoutOp, LayoutOpKind, LayoutView,
    MenuItem, MethodChain, Module, ModuleCheck, ModuleDeps, Patch, PatchKind, Patches,
    PhpTemplateBinding, Template, TemplateAssignment, TemplateFile, TemplatePhpUsage,
    TemplateUsage,
    MviewSubscription, Observer, PluginTarget,
    BundleOption, BundleSelection, Category, CategoryHit, CategoryIndexCount,
    CategoryIndexedProduct, CategoryProduct,
    CategoryTreeNode, CategoryVisibilityIssue,
    CatalogRule, CatalogRuleHit,
    ChildPrice, CmsEntry, CmsHit, CmsKind, Customer, CustomerAddress, CustomerGroup, CustomerHit,
    CustomerNewsletter, CustomerOrders,
    IndexedPrice, Order, OrderAddress, OrderComment, OrderDocument, OrderHit,
    OrderItem, OrderPayment, OrderShipment, OrderStatus, OrderStatusState, OrderTotal,
    OrderTransaction, SalesSequence,
    Preference, PreferenceStep, Plugin,
    PluginMethod, Product,
    ProductCategory, ProductChild, Quote, QuoteAddress, QuoteHit, QuoteItem, RuleCoupon,
    SalesDocKind, SalesDocument, SalesDocumentHit, SalesDocumentItem, SalesRule, SalesRuleHit,
    StoreGroupNode, StoreTree, StoreViewNode, TaxClassInfo, TaxInfo, TaxRate, TaxRule,
    WebsiteNode,
    ProductHit, ProductLegacyStock, ProductLinks, ProductLinkTarget, ProductMedia, ProductPrices,
    ProductRewrite, ProductScopeValue,
    ProductSourceStock, ProductValue,
    RedisConfig, RedisInstance, RedisPing, RulePrice, TierPrice,
    Resolution, Route, SchemaDrift, TableColumn, TranslationEntry, TranslationLayer,
    TranslationMatch, Translations, UiComponentContribution, UiComponentOp, UiComponentView,
    DuplicateModule, UnregisteredModule, WebapiRoute, Widget,
    WidgetParam,
};
pub use model::{
    CacheConfig, CacheFrontend, CacheType, InjectionSite, LockConfig, MqConsumer, MqHandler,
    MqPublisher, MqRoute, MqTopic, MqTopicRoute, MqVia, QueueBacklog, QueueConfig, QueueConnection,
    SessionConfig, SqlColumn, SqlExpansion, SqlResult, SqlTable, SystemField, UrlRewrite, UrlRewrites, UseRef, Uses, Whatis,
};
pub use model::{CatalogAttribute, CatalogAttributeGroup, ClassRef};
pub use decrypt::Decryptor;
pub use sysconfig::ConfigSet;
pub use source::Source;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// An opened Magento installation. Holds the parsed module index and merged per-area DI
/// config; every query method is a projection over it. Cheap to query, built once on
/// [`open`](Magento::open).
pub struct Magento {
    // Filled in by the indexer (steps 1–3). Kept private so the internal representation
    // can evolve without breaking the public, struct-returning API.
    index: engine::index::Index,
    // The di.xml index — the expensive parse — is built lazily so `modules`/`events`/etc.
    // don't pay for it. Carries its own diagnostics, merged into `diagnostics()` once built.
    di: OnceLock<DiBuilt>,
    // Breadth indexes, built lazily on first use so they don't slow the core commands.
    events: OnceLock<breadth::EventIndex>,
    cron: OnceLock<breadth::CronIndex>,
    routes: OnceLock<breadth::RouteIndex>,
    webapi: OnceLock<breadth::WebapiIndex>,
    schema: OnceLock<breadth::SchemaIndex>,
    system_config: OnceLock<breadth::SystemConfigIndex>,
    acl: OnceLock<breadth::AclIndex>,
    indexers: OnceLock<breadth::IndexerIndex>,
    csp: OnceLock<breadth::CspIndex>,
    mq: OnceLock<breadth::MqIndex>,
    gql: OnceLock<breadth::GqlIndex>,
    menu: OnceLock<breadth::MenuIndex>,
    ext_attrs: OnceLock<breadth::ExtAttrIndex>,
    layout: OnceLock<breadth::LayoutIndex>,
    ui_components: OnceLock<breadth::UiComponentIndex>,
    eav_setup: OnceLock<eav::EavSetupIndex>,
    widgets: OnceLock<breadth::WidgetIndex>,
    email_templates: OnceLock<breadth::EmailTemplateIndex>,
    catalog_attrs: OnceLock<breadth::CatalogAttrIndex>,
    fieldsets: OnceLock<breadth::FieldsetIndex>,
    // Rows the live-DB layer skipped (a NULL or mistyped value where the row type wants
    // one), collected per query; reported through `diagnostics()`.
    db_diagnostics: std::sync::Mutex<Vec<Diagnostic>>,
}

struct DiBuilt {
    index: engine::di::DiIndex,
    diagnostics: Vec<Diagnostic>,
    exports: [OnceLock<DiExport>; Area::ALL.len()],
}

/// The four OAuth 1.0a credentials of an integration, returned only by
/// [`Magento::integration_credentials`]. Deliberately **not** `Serialize` (unlike every
/// other public type here): these are live secrets and must never reach a `--json` path.
/// The access pair is `None` until the integration is activated.
#[cfg(feature = "db")]
#[non_exhaustive]
pub struct IntegrationCredentials {
    pub consumer_key: String,
    pub consumer_secret: String,
    pub access_token: Option<String>,
    pub access_secret: Option<String>,
    pub revoked: bool,
}

impl Magento {
    /// Build the index for the installation rooted at `root`.
    ///
    /// Fails only on problems that prevent any meaningful answer (no Magento root,
    /// unreadable `config.php`). Per-module problems are recorded as [`Diagnostic`]s and
    /// retrieved via [`diagnostics`](Magento::diagnostics) — a single broken file does not
    /// fail the build.
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_overlay(root, std::collections::HashMap::new())
    }

    /// [`open`](Magento::open) with control over module discovery: ignore
    /// `config.php` and enable everything on disk, or read extra modules from an
    /// `app/code`-shaped directory. See [`OpenOptions`].
    pub fn open_with_options(root: impl AsRef<Path>, opts: &OpenOptions) -> Result<Self> {
        Self::build(root.as_ref(), std::collections::HashMap::new(), opts)
    }

    /// [`open`](Magento::open) with unsaved-buffer contents overlaid on the checkout:
    /// every content read of a source file prefers `overlay` (keyed by absolute path)
    /// over disk, so an editor frontend can analyze what's in its buffers. The overlay
    /// affects file *content* only — discovery and existence checks stay on the real
    /// filesystem, so a never-saved new file is invisible until saved. Like `open`, the
    /// handle is immutable: on buffer change, rebuild.
    pub fn open_with_overlay(
        root: impl AsRef<Path>,
        overlay: std::collections::HashMap<PathBuf, String>,
    ) -> Result<Self> {
        Self::build(root.as_ref(), overlay, &OpenOptions::default())
    }

    fn build(
        root: &Path,
        overlay: std::collections::HashMap<PathBuf, String>,
        opts: &OpenOptions,
    ) -> Result<Self> {
        let index = engine::index::Index::build(
            root,
            std::sync::Arc::new(engine::vfs::Vfs::new(overlay)),
            opts,
        )?;
        Ok(Self {
            index,
            di: OnceLock::new(),
            events: OnceLock::new(),
            cron: OnceLock::new(),
            routes: OnceLock::new(),
            webapi: OnceLock::new(),
            schema: OnceLock::new(),
            system_config: OnceLock::new(),
            acl: OnceLock::new(),
            indexers: OnceLock::new(),
            csp: OnceLock::new(),
            mq: OnceLock::new(),
            gql: OnceLock::new(),
            menu: OnceLock::new(),
            ext_attrs: OnceLock::new(),
            layout: OnceLock::new(),
            ui_components: OnceLock::new(),
            eav_setup: OnceLock::new(),
            widgets: OnceLock::new(),
            email_templates: OnceLock::new(),
            catalog_attrs: OnceLock::new(),
            fieldsets: OnceLock::new(),
            db_diagnostics: Default::default(),
        })
    }

    /// Locate the Magento root for an arbitrary path inside (or beside) an installation:
    /// the directory itself, then each ancestor, then — for monorepos that keep the shop
    /// in a subdirectory — each direct child, in name order so the answer is
    /// deterministic. A directory is a root iff `app/etc/config.php` exists, the same
    /// probe [`open`](Magento::open) requires. Editor frontends get handed workspace
    /// folders, not roots; the CLI's `--root` stays exact.
    pub fn find_root(start: impl AsRef<Path>) -> Option<PathBuf> {
        let start = start.as_ref();
        let is_root = |dir: &Path| dir.join("app/etc/config.php").is_file();
        for dir in start.ancestors() {
            if is_root(dir) {
                return Some(dir.to_path_buf());
            }
        }
        let mut children: Vec<PathBuf> = std::fs::read_dir(start)
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        children.sort();
        children.into_iter().find(|child| is_root(child))
    }

    /// [`find_root`](Magento::find_root) + [`open`](Magento::open): open the installation
    /// that contains `start`. `Error::NotMagentoRoot` when neither `start`, an ancestor,
    /// nor a direct child is a Magento root.
    pub fn discover(start: impl AsRef<Path>) -> Result<Self> {
        let start = start.as_ref();
        let root = Self::find_root(start).ok_or_else(|| Error::NotMagentoRoot {
            path: start.to_path_buf(),
        })?;
        Self::open(root)
    }

    fn di_built(&self) -> &DiBuilt {
        self.di.get_or_init(|| {
            let mut diagnostics = Vec::new();
            let index = engine::di::build(
                &self.index.config_dir,
                &self.index.modules,
                &self.index.vfs,
                self.plugin_scope_order(),
                &mut diagnostics,
            );
            DiBuilt { index, diagnostics, exports: Default::default() }
        })
    }

    /// The order the merged plugin config reads the `primary` and module
    /// `global` scopes in: [`OpenOptions::plugin_scope_order`] when set, else
    /// [`PluginScopeOrder::ModulesFirst`] — the order the plugin lists that
    /// are actually loaded are built in, on every platform. See
    /// [`PluginScopeOrder`].
    pub fn plugin_scope_order(&self) -> PluginScopeOrder {
        self.index.plugin_scope_order.unwrap_or_default()
    }

    /// The order the installed `setup:di:compile` writes its plugin lists in,
    /// read off `Magento\Framework\Interception\PluginListGenerator`;
    /// [`PluginScopeOrder::ModulesFirst`] when its source is not there. Only a
    /// comparison against that compile's output needs it: on Magento Open
    /// Source the runtime never loads those files (magento/magento2#40407).
    pub fn installed_plugin_scope_order(&self) -> PluginScopeOrder {
        self.index
            .resolver
            .file_for(&ClassName::new(PluginScopeOrder::GENERATOR_CLASS))
            .and_then(|path| self.index.vfs.read_to_string(&path).ok())
            .map_or(PluginScopeOrder::ModulesFirst, |src| PluginScopeOrder::of_generator_source(&src))
    }

    /// The merged DI config, built (and its diagnostics collected) on first DI query.
    fn di_index(&self) -> &engine::di::DiIndex {
        &self.di_built().index
    }

    /// The cached wholesale export of a fixed `area` — computed once (per area),
    /// then borrowed. The compile touches each area's export from several phases
    /// (extend_hierarchy, per-area build, interception, plugin-lists, codegen);
    /// caching turns ~46 rebuilds into 7. Read-only callers borrow; those needing
    /// ownership call [`di_export`](Self::di_export) (a clone of this).
    pub fn di_export_ref(&self, area: Area) -> &DiExport {
        let built = self.di_built();
        let rank = Area::ALL.iter().position(|&a| a == area).unwrap_or(0);
        built.exports[rank].get_or_init(|| built.index.config(area).export(area))
    }

    /// Library component paths (magento2-library composer packages — what
    /// Magento's ComponentRegistrar reports as LIBRARY), in registration
    /// order. The DI compiler scans these alongside module paths.
    pub fn library_paths(&self) -> &[std::path::PathBuf] {
        &self.index.library_paths
    }

    /// Where Magento's ComponentRegistrar will see `module`: its [`Module::path`],
    /// except for a module read from [`OpenOptions::extra_app_code`], which is
    /// registered at the `app/code` path it gets deployed to.
    pub fn registered_path<'a>(&'a self, module: &'a Module) -> &'a Path {
        self.index.mounts.get(&module.path).map_or(module.path.as_path(), PathBuf::as_path)
    }

    /// Modules read from [`OpenOptions::extra_app_code`], as `(source root,
    /// registered app/code path)`, sorted by registered path.
    pub fn mounted_modules(&self) -> Vec<(&Path, &Path)> {
        let mut v: Vec<(&Path, &Path)> =
            self.index.mounts.iter().map(|(s, r)| (s.as_path(), r.as_path())).collect();
        v.sort_by(|a, b| a.1.cmp(b.1));
        v
    }

    /// The fully merged DI configuration of `area`, exported wholesale: every
    /// preference, virtual type, plugin, and constructor argument as sorted,
    /// owned declarations with provenance.
    ///
    /// This is the bulk primitive for consumers that iterate the whole config
    /// (a DI compiler) rather than asking about one class at a time —
    /// [`preference`](Self::preference)/[`plugins`](Self::plugins) stay the
    /// per-class, resolution-applying views. `Area::Global` exports the base
    /// config; a real area exports the base overlaid by that area's files.
    pub fn di_export(&self, area: Area) -> DiExport {
        self.di_export_ref(area).clone()
    }

    /// Cheap declaration COUNTS for `area` — preferences / virtual types /
    /// plugin declarations / plugged targets / arguments — for a work-plan or
    /// summary view that needs the sizes, not the data. Avoids the full
    /// [`di_export`](Self::di_export) clone + multi-key sort (each ~a few ms on a
    /// real install; a `di compile` summary alone would pay it seven times).
    pub fn di_summary(&self, area: Area) -> DiSummary {
        self.di_index().config(area).summary()
    }

    /// Like [`di_export`](Self::di_export), but ONLY the area's own files —
    /// no global base. What one area-scope config read contains; empty for
    /// `Area::Global`. Models Magento's scope-by-scope config loading (the
    /// compiled plugin lists are built that way).
    pub fn di_export_overlay(&self, area: Area) -> DiExport {
        match self.di_index().overlay(area) {
            Some(config) => config.export(area),
            None => DiExport {
                area,
                preferences: Vec::new(),
                virtual_types: Vec::new(),
                plugins: Vec::new(),
                arguments: Vec::new(),
                shared: Vec::new(),
                node_positions: Vec::new(),
                plugin_scope_order: self.di_index().config(Area::Global).plugin_scope_order,
            },
        }
    }

    /// The merged DI config of a **custom-registered** area — the global base
    /// overlaid by every enabled module's `etc/<code>/di.xml`. `code` is an area
    /// name the caller discovered from `AreaList`'s `areas` argument (Magento's
    /// `AreaList::getCodes()`); the fixed [`Area`] enum can't name it, so the
    /// returned [`DiExport`] carries `area = Area::Global` as a placeholder tag —
    /// the merged *values* and overlay plugin ranking are what a compiler
    /// consumes. A write-side bulk primitive parallel to [`di_export`](Self::di_export)
    /// (the read-side query API stays on the fixed seven areas).
    pub fn di_export_custom_area(&self, code: &str) -> DiExport {
        let base = self.di_index().config(Area::Global).clone();
        engine::di::merge_custom_area(&self.index.modules, code, base).export(Area::Global)
    }

    /// Like [`di_export_custom_area`](Self::di_export_custom_area) but the area's
    /// OWN overlay files only (no global base) — the per-scope config the
    /// compiled plugin lists read for a custom area.
    pub fn di_export_custom_area_overlay(&self, code: &str) -> DiExport {
        let base = engine::di::AreaConfig::with_order(self.di_index().config(Area::Global).plugin_scope_order);
        engine::di::merge_custom_area(&self.index.modules, code, base).export(Area::Global)
    }

    /// Non-fatal problems found while indexing. Includes di.xml parse problems once the DI
    /// index has been built (i.e. after a DI query); call after running a DI command to see
    /// them all.
    ///
    /// Live-DB queries add a warning for every result row they had to skip (a NULL or a
    /// value of unexpected type where the row needs one) instead of failing the query.
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        let mut all = self.index.diagnostics.clone();
        if let Some(di) = self.di.get() {
            all.extend(di.diagnostics.iter().cloned());
        }
        #[cfg(feature = "db")]
        self.absorb_db_warnings();
        all.extend(self.db_diagnostics.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned());
        all
    }

    /// Move the db layer's per-thread warnings onto this handle.
    #[cfg(feature = "db")]
    fn absorb_db_warnings(&self) {
        let warnings = db::take_warnings();
        if !warnings.is_empty() {
            self.db_diagnostics
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend(warnings.into_iter().map(|w| Diagnostic::warning(w, None)));
        }
    }

    /// The installation root this handle was opened on.
    pub fn root(&self) -> &Path {
        &self.index.root
    }

    /// Magento's config directory (`DirectoryList::CONFIG`): `<root>/app/etc`, or
    /// [`OpenOptions::config_dir`]. `env.php`, `config.php` and the primary `di.xml` and
    /// `db_schema.xml` are read from here.
    pub fn config_dir(&self) -> &Path {
        &self.index.config_dir
    }

    /// A source file's content as this handle sees it: the overlay's version for paths
    /// opened via [`open_with_overlay`](Magento::open_with_overlay), disk otherwise.
    /// Frontends read files through this so their answers match the index.
    pub fn read_source(&self, path: &Path) -> std::io::Result<String> {
        self.index.vfs.read_to_string(path)
    }

    /// The on-disk PHP file `class` resolves to via the composer PSR-4/PSR-0 maps (plus
    /// the app/code naming convention), if it exists. The jump-to-source primitive for
    /// editor frontends. `None` for PHP built-ins, generated code that hasn't been
    /// generated, and virtual types.
    pub fn class_file(&self, class: &ClassName) -> Option<PathBuf> {
        self.index.resolver.file_for(class)
    }

    /// Glob patterns (relative to [`root`](Magento::root), LSP watcher semantics: `**`
    /// matches zero or more path segments) of the files the index is computed from. A
    /// change to a matching file invalidates an open handle; there is no in-place refresh
    /// — a full [`open`](Magento::open) is the rebuild (~tens of ms warm, by design). One
    /// canonical list so every long-lived frontend registers the same watches.
    pub fn watch_globs() -> &'static [&'static str] {
        &[
            // Class headers, patches, EAV setup calls, console command names, and
            // config.php/env.php/registration.php — PHP is parsed on demand, so any .php
            // edit can change an answer (extends, plugin methods, addAttribute, …).
            "**/*.php",
            // Every module + primary config file (di, events, routes, webapi, acl, menu,
            // system, db_schema, crontab, widget, indexer, mview, queue_*, config.xml).
            "**/etc/**/*.xml",
            "**/etc/*.graphqls",
            // Package metadata: module discovery + the PSR-4 maps.
            "vendor/composer/installed.json",
            // Frontend indexes: layout, ui components, module email templates.
            "**/view/**/*.xml",
            "**/view/**/email/**",
            // Themes (layout/email/i18n overrides live outside view/).
            "app/design/**",
            // Translations.
            "**/i18n/*.csv",
            // Templates: create/delete changes the template catalog and override chains.
            "**/*.phtml",
        ]
    }

    /// All modules, in `config.php` load order.
    pub fn modules(&self) -> &[Module] {
        &self.index.modules
    }

    /// Consistency between the modules on disk and those listed in `config.php`. A
    /// non-clean result usually means `bin/magento setup:upgrade` was not run.
    pub fn module_check(&self) -> &ModuleCheck {
        &self.index.check
    }

    /// Why `vendor/composer/installed.json` could not be read, if it could not. The
    /// index then falls back to scanning `vendor/` for modules and knows none of the
    /// composer autoload maps or library paths, so class lookups into vendor
    /// libraries (`Magento\Framework\…` included) fail.
    pub fn composer_error(&self) -> Option<&str> {
        self.index.composer_error.as_deref()
    }

    /// Setup patches: every `Setup/Patch/Data|Schema` class of the enabled modules (the
    /// classes `setup:upgrade` runs), filtered by a class/module substring. With
    /// `include_db`, each is marked applied/pending per the `patch_list` table (clean
    /// [`Error::Db`] when unreachable), and applied entries with no class on disk —
    /// patches of removed modules — are returned in `orphaned_applied`.
    pub fn patches(&self, filter: Option<&str>, include_db: bool) -> Result<Patches> {
        let applied: Option<std::collections::HashSet<String>> = if include_db {
            Some(self.fetch_patch_list()?.into_iter().collect())
        } else {
            None
        };

        let needle = filter.map(str::to_lowercase);
        let mut patches = Vec::new();
        for m in self.index.modules.iter().filter(|m| m.enabled) {
            for (kind, sub) in
                [(PatchKind::Data, "Setup/Patch/Data"), (PatchKind::Schema, "Setup/Patch/Schema")]
            {
                let base = m.path.join(sub);
                if !base.is_dir() {
                    continue;
                }
                let ns = m.name.as_str().replace('_', "\\");
                doctor::walk_php(&base, 0, &mut |path| {
                    let Ok(rel) = path.strip_prefix(&m.path) else { return };
                    let stem = rel.with_extension("");
                    let mut class = ns.clone();
                    for part in stem.components() {
                        class.push('\\');
                        class.push_str(&part.as_os_str().to_string_lossy());
                    }
                    let class = ClassName::new(class);
                    // Convention verified through PSR-4, like the doctor scans.
                    match self.index.resolver.file_for(&class) {
                        Some(resolved) if doctor::same_file(&resolved, path) => {}
                        _ => return,
                    }
                    let Some(h) = self.index.resolver.header_of(&class) else { return };
                    if h.is_interface || h.is_abstract {
                        return;
                    }
                    // Only actual patches — Setup/Patch dirs also hold helper classes.
                    let is_patch = self.index.resolver.ancestors(&class).iter().any(|a| {
                        matches!(
                            a.as_str(),
                            "Magento\\Framework\\Setup\\Patch\\DataPatchInterface"
                                | "Magento\\Framework\\Setup\\Patch\\SchemaPatchInterface"
                        )
                    });
                    if !is_patch {
                        return;
                    }
                    if let Some(n) = &needle {
                        if !class.as_str().to_lowercase().contains(n)
                            && !m.name.as_str().to_lowercase().contains(n)
                        {
                            return;
                        }
                    }
                    patches.push(Patch {
                        applied: applied.as_ref().map(|set| set.contains(class.as_str())),
                        class,
                        kind,
                        module: m.name.clone(),
                        source: Source {
                            module: m.name.clone(),
                            file: path.to_path_buf(),
                            line: 0,
                            area: Area::Global,
                        },
                    });
                });
            }
        }
        patches.sort_by(|a, b| {
            a.module.cmp(&b.module).then_with(|| a.class.cmp(&b.class))
        });

        // Applied entries no on-disk class explains (patches of removed modules) — only
        // meaningful unfiltered, and never silently dropped.
        let mut orphaned_applied = Vec::new();
        if let Some(applied) = &applied {
            if filter.is_none() {
                let on_disk: std::collections::HashSet<&str> =
                    patches.iter().map(|p| p.class.as_str()).collect();
                orphaned_applied =
                    applied.iter().filter(|a| !on_disk.contains(a.as_str())).cloned().collect();
                orphaned_applied.sort();
            }
        }

        Ok(Patches { patches, orphaned_applied })
    }

    /// Everything known about one class (or virtual type) on one screen: identity (file,
    /// module, package, hierarchy), a compressed DI summary (forward + reverse), and every
    /// configuration reference — events it observes, cron jobs, webapi routes, console
    /// command, GraphQL resolvers, queue handlers, controller URLs. The aggregate view;
    /// `di` and `uses` stay the focused drill-downs. A file with no references at all is
    /// the interesting negative: candidate dead code.
    pub fn whatis(&self, class: &ClassName) -> Result<Whatis> {
        whatis::run(self, class)
    }

    /// Modules of one source across everything seen on disk: the config.php list plus the
    /// unregistered ones (on disk, not in config.php) — so vendor + app = enabled + disabled.
    fn count_modules(&self, source: model::ModuleSource) -> usize {
        self.index.modules.iter().filter(|m| m.source == source).count()
            + self.index.check.on_disk_not_in_config.iter().filter(|m| m.source == source).count()
    }

    /// Cross-index lints: everything the merged configuration references that doesn't
    /// exist (classes, ACL resources), structural problems (preference/virtual-type/
    /// `<sequence>` cycles, module-set drift), and probably-forgotten wiring (command/
    /// observer/plugin classes registered nowhere, queues nothing consumes). Errors break
    /// at runtime; warnings may be intentional. `source` keeps only the findings declared
    /// in the project's own code (`App`: anything outside `vendor/`) or in installed
    /// packages (`Vendor`); the checks still read the whole merged configuration.
    pub fn doctor(&self, source: Option<model::ModuleSource>) -> DoctorReport {
        doctor::run(self, source)
    }

    /// The everyday facts, on one screen: version/distribution, deploy mode, maintenance
    /// state, base URLs, admin URL, module counts. Always *tries* the database for the
    /// config values (base URLs usually live only in `core_config_data`) and degrades to
    /// the static sources when it's unreachable — `db_error` says so instead of failing.
    /// On a fresh checkout with no `env.php`, every env-derived field is `None`.
    pub fn info(&self) -> InstanceInfo {
        // Version: the product package, most specific name first.
        let version_pkg = ["/product-enterprise-edition", "/product-community-edition", "/magento2-base"]
            .iter()
            .find_map(|suffix| {
                self.index.packages.iter().find(|p| p.name.ends_with(suffix))
            });

        let env = deploy::read_env(&self.index.config_dir, &self.index.vfs).ok();
        let mode = env
            .as_ref()
            .and_then(|e| e.get("MAGE_MODE"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let admin_front_name = env
            .as_ref()
            .and_then(|e| e.get("backend"))
            .and_then(|b| b.get("frontName"))
            .and_then(|v| v.as_str())
            .map(str::to_string);

        let installed_at = env
            .as_ref()
            .and_then(|e| e.get("install"))
            .and_then(|i| i.get("date"))
            .and_then(|v| v.as_str())
            .map(str::to_string);

        let maintenance = self.index.root.join("var/.maintenance.flag").is_file();
        let maintenance_allowed_ips = std::fs::read_to_string(self.index.root.join("var/.maintenance.ip"))
            .map(|t| {
                t.split([',', '\n', ' '])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        // Config values, DB included when reachable; else the static sources alone.
        let (set, db_error) = match self.config(true) {
            Ok(s) => (Some(s), None),
            Err(e) => (self.config(false).ok(), Some(e.to_string())),
        };
        let get = |path: &str| {
            set.as_ref().and_then(|s| s.get("default", path)).map(|v| v.value.clone())
        };
        let base_url_overrides = set
            .as_ref()
            .map(|s| {
                ["web/unsecure/base_url", "web/secure/base_url"]
                    .iter()
                    .flat_map(|p| s.scopes_for(p))
                    .filter(|v| v.scope != "default")
                    .count()
            })
            .unwrap_or(0);
        let base_url = get("web/unsecure/base_url");
        let base_url_secure = get("web/secure/base_url");

        // Admin URL, mirroring Magento: base = `admin/url/custom` when `use_custom` is on,
        // else the first *concrete* store base URL (secure preferred) — never a
        // `{{base_url}}` placeholder (= auto-detect at request time). Path = frontName,
        // or `admin/url/custom_path` when `use_custom_path` is on.
        let concrete = |u: &Option<String>| u.clone().filter(|b| !b.contains("{{"));
        let admin_base = if get("admin/url/use_custom").as_deref() == Some("1") {
            concrete(&get("admin/url/custom"))
        } else {
            None
        }
        .or_else(|| concrete(&base_url_secure))
        .or_else(|| concrete(&base_url));
        let admin_path = if get("admin/url/use_custom_path").as_deref() == Some("1") {
            get("admin/url/custom_path").or_else(|| admin_front_name.clone())
        } else {
            admin_front_name.clone()
        };
        let admin_url = match (&admin_base, &admin_path) {
            (Some(base), Some(path)) => {
                Some(format!("{}/{path}/", base.trim_end_matches('/')))
            }
            _ => None,
        };

        let has_pkg = |prefix: &str| self.index.packages.iter().any(|p| p.name.starts_with(prefix));
        let frontend_pkgs_installed =
            has_pkg("hyva-themes/") || has_pkg("swissup/breeze") || has_pkg("swissup/module-breeze");

        // The active frontend theme: config `design/theme/theme_id` (default scope) —
        // a numeric id (needs the `theme` table) or a path string — falling back to the
        // DI default (`Magento\Theme\Model\View\Design`'s `themes['frontend']` argument,
        // the same fallback Magento itself uses when nothing is configured). The DI
        // default is only trusted when the DB was consulted (or no installed frontend
        // package contradicts it): with the DB unreachable, the real theme row is
        // invisible and "Magento/luma" would be a confident wrong answer on a Hyvä shop.
        let theme_value = get("design/theme/theme_id").or_else(|| {
            if db_error.is_some() && frontend_pkgs_installed {
                return None;
            }
            let design = ClassName::new("Magento\\Theme\\Model\\View\\Design");
            let args = self.args_of(&design, Area::Global, &mut std::collections::HashSet::new());
            let (ArgValue::Array(items), _) = args.get("themes")? else { return None };
            items.iter().find(|i| i.key == "frontend").and_then(|i| match &i.value {
                ArgValue::Scalar { text, .. } => Some(text.clone()),
                _ => None,
            })
        });
        // Resolve to a path + ancestor chain via the theme table when reachable; a path
        // string works without it (single-element chain).
        let theme_rows = if db_error.is_none() { self.fetch_theme_rows().ok() } else { None };
        let mut theme_chain: Vec<String> = Vec::new();
        if let Some(v) = &theme_value {
            let start_id = match v.parse::<u32>() {
                Ok(id) => Some(id),
                Err(_) => {
                    // Config may store the full-path form (`frontend/Hyva/default`);
                    // normalize to the theme table's area-less `theme_path`.
                    let vn = v.strip_prefix("frontend/").unwrap_or(v);
                    theme_chain.push(vn.to_string());
                    theme_rows.as_ref().and_then(|rows| {
                        rows.iter()
                            .find(|(_, _, p, area)| area == "frontend" && p.as_deref() == Some(vn))
                            .map(|(_, parent, _, _)| *parent)
                            .flatten()
                    })
                }
            };
            if let (Some(rows), Some(mut id)) = (&theme_rows, start_id) {
                let mut seen = std::collections::HashSet::new();
                while seen.insert(id) {
                    let Some((_, parent, path, _)) = rows.iter().find(|(tid, ..)| *tid == id)
                    else {
                        break;
                    };
                    if let Some(p) = path {
                        if !theme_chain.contains(p) {
                            theme_chain.push(p.clone());
                        }
                    }
                    match parent {
                        Some(p) => id = *p,
                        None => break,
                    }
                }
            }
        }
        let theme = theme_chain.first().cloned();
        // Classify the stack by ancestry; when the active theme is unknown, fall back to
        // "which frontend packages are installed" (honest but weaker — the CLI says so).
        let pkg_version = |exact: &str, prefix: &str| {
            self.index
                .packages
                .iter()
                .find(|p| p.name == exact)
                .or_else(|| self.index.packages.iter().find(|p| p.name.starts_with(prefix)))
                .and_then(|p| p.version.clone())
        };
        let (frontend, frontend_version) = if theme_chain.iter().any(|p| p.starts_with("Hyva/")) {
            (Some("Hyvä".to_string()), pkg_version("hyva-themes/magento2-default-theme", "hyva-themes/"))
        } else if theme_chain.iter().any(|p| p.to_lowercase().contains("breeze")) {
            (Some("Breeze".to_string()), pkg_version("swissup/module-breeze", "swissup/breeze"))
        } else if theme_chain.iter().any(|p| p == "Magento/luma") {
            (Some("Luma".to_string()), None)
        } else if theme_chain.iter().any(|p| p == "Magento/blank") {
            (Some("Blank".to_string()), None)
        } else if theme.is_none() && has_pkg("hyva-themes/") {
            (Some("Hyvä".to_string()), pkg_version("hyva-themes/magento2-default-theme", "hyva-themes/"))
        } else if theme.is_none() && (has_pkg("swissup/breeze") || has_pkg("swissup/module-breeze")) {
            (Some("Breeze".to_string()), pkg_version("swissup/module-breeze", "swissup/breeze"))
        } else {
            (None, None)
        };

        // The checkout stack: a curated map of the known solutions' packages, then a
        // generic "any non-core package named *checkout*" fallback (verbatim, so an
        // unlisted solution still surfaces). `None` = stock (Luma) checkout.
        const CHECKOUT_PACKAGES: [(&str, &str); 7] = [
            ("hyva-themes/magento2-hyva-checkout", "Hyvä Checkout"),
            // The core package first so the version is Loki's own, not an add-on's
            // (`loki-checkout/magento2-mollie` etc. share the vendor prefix).
            ("loki-checkout/magento2-core", "Loki Checkout"),
            ("loki-checkout/", "Loki Checkout"),
            ("swissup/firecheckout", "Firecheckout"),
            ("mageplaza/module-one-step-checkout", "Mageplaza One Step Checkout"),
            ("onestepcheckout/", "OneStepCheckout"),
            ("bold-commerce/module-checkout", "Bold Checkout"),
        ];
        let core_vendor = |name: &str| {
            name.starts_with("magento/")
                || name.starts_with("mage-os/")
                || name.starts_with("modulargento/")
        };
        let (checkout, checkout_version) = CHECKOUT_PACKAGES
            .iter()
            .find_map(|(prefix, label)| {
                self.index
                    .packages
                    .iter()
                    .find(|p| p.name.starts_with(prefix))
                    .map(|p| (Some(label.to_string()), p.version.clone()))
            })
            .or_else(|| {
                self.index
                    .packages
                    .iter()
                    .find(|p| p.name.contains("checkout") && !core_vendor(&p.name))
                    .map(|p| (Some(p.name.clone()), p.version.clone()))
            })
            .unwrap_or((None, None));

        // Hyvä Checkout is installed alongside the checkout it replaces and exposes which
        // one is selected (`hyva_themes_checkout/general/checkout`; `default` = the
        // Magento/Luma original) — read it so "installed" isn't reported as "active".
        let checkout_selected = if checkout.as_deref() == Some("Hyvä Checkout") {
            get("hyva_themes_checkout/general/checkout")
        } else {
            None
        };

        // Search engine + its endpoint (the host path is engine-specific:
        // `catalog/search/<engine>_server_hostname`).
        let search_engine = get("catalog/search/engine");
        let search_host = search_engine.as_ref().and_then(|e| {
            let host = get(&format!("catalog/search/{e}_server_hostname"))?;
            Some(match get(&format!("catalog/search/{e}_server_port")) {
                Some(port) if !port.is_empty() => format!("{host}:{port}"),
                _ => host,
            })
        });

        // Full-page cache application: 1 = built-in, 2 = Varnish.
        let fpc = get("system/full_page_cache/caching_application").map(|v| match v.as_str() {
            "1" => "built-in".to_string(),
            "2" => "varnish".to_string(),
            other => other.to_string(),
        });

        let queue_endpoint = self.queue_config().ok().and_then(|q| {
            q.connections.first().map(|c| {
                format!("{} @ {}:{}", c.name, c.host, c.port.unwrap_or(5672))
            })
        });

        let cron_last_success_ago =
            if db_error.is_none() { self.fetch_cron_last_success().ok().flatten() } else { None };

        // Deployment one-liners, from the existing env.php extractors (credentials
        // deliberately left out of this casual, paste-into-a-ticket view).
        let db_conn = self.db_config().ok().and_then(|c| {
            c.connections
                .iter()
                .find(|x| x.name == "default")
                .or_else(|| c.connections.first())
                .map(|x| {
                    let endpoint = match &x.unix_socket {
                        Some(s) => s.clone(),
                        None => match x.port {
                            Some(p) => format!("{}:{p}", x.host),
                            None => x.host.clone(),
                        },
                    };
                    (x.dbname.clone(), endpoint, c.table_prefix.clone())
                })
        });
        let cache = self.cache_config().ok();

        // The store hierarchy (websites → groups → store views): live DB when reachable,
        // else config.php's `scopes` node (only present when the config is dumped). The
        // synthetic admin scopes are excluded either way — id 0 in the DB; the `admin`
        // website/store keys and the groups whose website_id is 0 in the scopes node.
        let db_counts = if db_error.is_none() { self.fetch_scope_counts().ok() } else { None };
        let (websites, store_groups, store_views) = match db_counts {
            Some((w, g, s)) => (Some(w), Some(g), Some(s)),
            None => {
                let config_php = deploy::read_config_php(&self.index.config_dir, &self.index.vfs).ok();
                let section = |name: &str| {
                    config_php.as_ref()?.get("scopes")?.get(name)?.as_array()
                };
                let by_key = |name: &str| {
                    section(name)
                        .map(|items| items.iter().filter(|(k, _)| k.as_str() != Some("admin")).count())
                };
                let groups = section("groups").map(|items| {
                    items
                        .iter()
                        .filter(|(_, v)| {
                            !matches!(v.get("website_id"), Some(phparray::PhpValue::Int(0)))
                                && v.get("website_id").and_then(|w| w.as_str()) != Some("0")
                        })
                        .count()
                });
                (by_key("websites"), groups, by_key("stores"))
            }
        };

        InstanceInfo {
            db_error,
            search_engine,
            search_host,
            fpc,
            queue_endpoint,
            locale: get("general/locale/code"),
            currency: get("currency/options/base"),
            timezone: get("general/locale/timezone"),
            cron_last_success_ago,
            theme,
            frontend,
            frontend_version,
            checkout,
            checkout_version,
            checkout_selected,
            db_name: db_conn.as_ref().map(|(n, _, _)| n.clone()),
            db_endpoint: db_conn.as_ref().map(|(_, e, _)| e.clone()),
            table_prefix: db_conn.and_then(|(_, _, p)| (!p.is_empty()).then_some(p)),
            session: self.session_config().ok(),
            cache_frontends: cache.as_ref().map(|c| c.frontends.clone()).unwrap_or_default(),
            cache_types_enabled: cache
                .as_ref()
                .map(|c| c.types.iter().filter(|t| t.enabled).count())
                .unwrap_or(0),
            cache_types_total: cache.as_ref().map(|c| c.types.len()).unwrap_or(0),
            websites,
            store_groups,
            store_views,
            installed_at,
            modules_unregistered: self.index.check.on_disk_not_in_config.len(),
            modules_vendor: self.count_modules(model::ModuleSource::Vendor),
            modules_app: self.count_modules(model::ModuleSource::App),
            packages_total: self.index.packages.len(),
            version: version_pkg.and_then(|p| p.version.clone()),
            version_package: version_pkg.map(|p| p.name.clone()),
            mode,
            maintenance,
            maintenance_allowed_ips,
            base_url,
            base_url_secure,
            base_url_overrides,
            admin_front_name,
            admin_url,
            modules_total: self.index.modules.len(),
            modules_enabled: self.index.modules.iter().filter(|m| m.enabled).count(),
        }
    }

    /// The dependency graph around one module, both directions, from the two static
    /// sources: `<sequence>` in module.xml (load-order dependencies) and the owning
    /// composer package's `require`, with each required package mapped back to the
    /// module(s) it provides. Composer edges have composer's granularity — requiring a
    /// package that bundles several modules yields an edge per module. Non-module requires
    /// (framework, libraries, `php`/`ext-*`) are returned in `other_requires`.
    pub fn deps(&self, module: &ModuleName) -> Result<ModuleDeps> {
        let me = self
            .index
            .modules
            .iter()
            .position(|x| &x.name == module)
            .ok_or_else(|| Error::ModuleNotFound(module.clone()))?;
        let m = &self.index.modules[me];

        // package root -> package, so a module finds its owner by walking its ancestors.
        let root_of: std::collections::HashMap<&Path, &engine::index::PackageMeta> =
            self.index.packages.iter().map(|p| (p.root.as_path(), p)).collect();

        // Every module's composer identity: package name + requires + the declaring
        // composer.json. Vendor modules resolve through installed.json; app/code modules
        // read their own composer.json (when they have one).
        let infos: Vec<Option<DepPkgInfo>> = self
            .index
            .modules
            .iter()
            .map(|x| match x.path.ancestors().find_map(|a| root_of.get(a)) {
                Some(p) => Some(DepPkgInfo {
                    name: p.name.clone(),
                    require: p.require.clone(),
                    file: p.root.join("composer.json"),
                }),
                None => read_app_composer(&x.path, &self.index.vfs),
            })
            .collect();

        // package name -> the modules it provides.
        let mut modules_of_pkg: std::collections::HashMap<&str, Vec<&ModuleName>> =
            std::collections::HashMap::new();
        for (i, info) in infos.iter().enumerate() {
            if let Some(info) = info {
                modules_of_pkg.entry(info.name.as_str()).or_default().push(&self.index.modules[i].name);
            }
        }
        let by_name: std::collections::HashMap<&ModuleName, &Module> =
            self.index.modules.iter().map(|x| (&x.name, x)).collect();

        let my_info = &infos[me];

        // Forward: sequence entries, then composer requires resolved to modules.
        let mut depends_on: Vec<DepEdge> = Vec::new();
        let seq_source = |x: &Module| Source {
            module: x.name.clone(),
            file: x.path.join("etc/module.xml"),
            line: 0,
            area: Area::Global,
        };
        for target in &m.sequence {
            add_dep_edge(&mut depends_on, target, &by_name, true, false, seq_source(m));
        }
        let mut other_requires = Vec::new();
        if let Some(info) = my_info {
            let src = Source {
                module: m.name.clone(),
                file: info.file.clone(),
                line: 0,
                area: Area::Global,
            };
            for req in &info.require {
                match modules_of_pkg.get(req.as_str()) {
                    Some(mods) => {
                        for t in mods {
                            if *t != &m.name {
                                add_dep_edge(&mut depends_on, t, &by_name, false, true, src.clone());
                            }
                        }
                    }
                    None => other_requires.push(req.clone()),
                }
            }
        }

        // Reverse: every module whose sequence names this one, or whose package requires
        // this one's package.
        let my_pkg = my_info.as_ref().map(|i| i.name.as_str());
        let mut depended_on_by: Vec<DepEdge> = Vec::new();
        for (i, other) in self.index.modules.iter().enumerate() {
            if other.name == m.name {
                continue;
            }
            if other.sequence.contains(&m.name) {
                add_dep_edge(&mut depended_on_by, &other.name, &by_name, true, false, seq_source(other));
            }
            if let (Some(info), Some(mine)) = (&infos[i], my_pkg) {
                // Siblings bundled in the same package don't require each other.
                if info.name != mine && info.require.iter().any(|r| r == mine) {
                    let src = Source {
                        module: other.name.clone(),
                        file: info.file.clone(),
                        line: 0,
                        area: Area::Global,
                    };
                    add_dep_edge(&mut depended_on_by, &other.name, &by_name, false, true, src);
                }
            }
        }

        depends_on.sort_by(|a, b| a.module.cmp(&b.module));
        depended_on_by.sort_by(|a, b| a.module.cmp(&b.module));
        Ok(ModuleDeps {
            module: m.name.clone(),
            package: my_pkg.map(str::to_string),
            depends_on,
            depended_on_by,
            other_requires,
        })
    }

}

/// The connection used for live introspection: `default`, else the first configured one.
#[cfg(feature = "db")]
fn default_connection(cfg: &DbConfig) -> Result<&DbConnection> {
    cfg.connections
        .iter()
        .find(|c| c.name == "default")
        .or_else(|| cfg.connections.first())
        .ok_or_else(|| Error::Db("no db connection configured in env.php".to_string()))
}

/// A db fetcher's result as a public one: its skipped-row warnings move onto the handle
/// (right away, on the thread that ran the query) and its error becomes [`Error::Db`].
#[cfg(feature = "db")]
trait LiveResult<T> {
    fn live(self, mage: &Magento) -> Result<T>;
}

#[cfg(feature = "db")]
impl<T> LiveResult<T> for std::result::Result<T, String> {
    fn live(self, mage: &Magento) -> Result<T> {
        mage.absorb_db_warnings();
        self.map_err(Error::Db)
    }
}

/// A module's composer identity for the `deps` graph.
struct DepPkgInfo {
    name: String,
    require: Vec<String>,
    file: std::path::PathBuf,
}

/// Read an app/code module's own `composer.json` (they're not in installed.json).
fn read_app_composer(dir: &Path, vfs: &engine::vfs::Vfs) -> Option<DepPkgInfo> {
    #[derive(serde::Deserialize)]
    struct Cj {
        name: Option<String>,
        #[serde(default)]
        require: std::collections::HashMap<String, serde::de::IgnoredAny>,
    }
    let file = dir.join("composer.json");
    let cj: Cj = serde_json::from_str(&vfs.read_to_string(&file).ok()?).ok()?;
    let mut require: Vec<String> = cj.require.into_keys().collect();
    require.sort();
    Some(DepPkgInfo { name: cj.name.unwrap_or_default(), require, file })
}

/// Append (or merge into) an edge to `module`, OR-ing the `via_*` flags. The first source
/// wins (sequence edges are added first, so a both-ways dependency cites module.xml).
fn add_dep_edge(
    edges: &mut Vec<DepEdge>,
    module: &ModuleName,
    by_name: &std::collections::HashMap<&ModuleName, &Module>,
    via_sequence: bool,
    via_composer: bool,
    source: Source,
) {
    match edges.iter_mut().find(|e| &e.module == module) {
        Some(e) => {
            e.via_sequence |= via_sequence;
            e.via_composer |= via_composer;
        }
        None => {
            let target = by_name.get(module);
            edges.push(DepEdge {
                module: module.clone(),
                via_sequence,
                via_composer,
                installed: target.is_some(),
                enabled: target.is_some_and(|t| t.enabled),
                source,
            });
        }
    }
}

/// Context for one argument-tree scan in [`Magento::uses`]: what to match and which
/// consumer/argument the hits belong to.
struct UseScan<'a> {
    class: &'a ClassName,
    /// `class\Proxy` — the generated lazy wrapper counts as an injection of the class.
    proxy: &'a ClassName,
    consumer: &'a ClassName,
    consumer_is_virtual: bool,
    argument: &'a str,
    keep: &'a dyn Fn(&Source) -> bool,
}

/// Walk an argument value looking for references to the scanned class: `object` values
/// (the class or its `\Proxy`) and `string` values spelling its name, recursing into array
/// items (each with its own provenance and key path).
#[cfg(test)]
mod handle_tests {
    use std::path::PathBuf;

    /// Long-lived frontends (the LSP server) share one handle across threads and swap it
    /// on rebuild; a field that isn't `Send + Sync` (an `Rc`, a `RefCell`) must fail here
    /// at compile time, not at the editor integration.
    #[test]
    fn magento_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<super::Magento>();
    }

    /// A unique throwaway directory tree, removed on drop. std-only on purpose — the
    /// crate has no dev-dependencies and two tests don't justify one.
    struct TempTree(PathBuf);

    impl TempTree {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "magequery-test-{}-{}",
                std::process::id(),
                name
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn touch(&self, rel: &str) {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn find_root_walks_up_from_a_nested_folder() {
        let tree = TempTree::new("find-root-up");
        tree.touch("app/etc/config.php");
        tree.touch("app/code/Acme/Widget/etc/module.xml");

        let found = super::Magento::find_root(tree.0.join("app/code/Acme/Widget"));
        assert_eq!(found.as_deref(), Some(tree.0.as_path()));
    }

    #[test]
    fn find_root_probes_direct_children_of_a_monorepo_folder() {
        let tree = TempTree::new("find-root-down");
        tree.touch("docs/readme.md");
        tree.touch("shop/app/etc/config.php");

        let found = super::Magento::find_root(&tree.0);
        assert_eq!(found.as_deref(), Some(tree.0.join("shop").as_path()));
    }

    /// A module.xml declaring `name` with `<sequence>` on `seq`.
    fn module_xml(tree: &TempTree, dir: &str, name: &str, seq: &[&str]) {
        let path = tree.0.join(dir).join("etc/module.xml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let seq: String = seq.iter().map(|s| format!(r#"<module name="{s}"/>"#)).collect();
        std::fs::write(
            path,
            format!(r#"<config><module name="{name}"><sequence>{seq}</sequence></module></config>"#),
        )
        .unwrap();
    }

    fn all_modules() -> super::OpenOptions {
        let mut o = super::OpenOptions::default();
        o.all_modules = true;
        o
    }

    /// `env.php` is laid over `config.php` (`array_replace_recursive`), so its `modules`
    /// section switches modules and appends new ones at the end of the load order.
    #[test]
    fn env_php_modules_override_config_php() {
        let tree = TempTree::new("env-modules");
        tree.touch("app/etc/di.xml");
        let write = |rel: &str, body: &str| std::fs::write(tree.0.join(rel), body).unwrap();
        write("app/etc/config.php", "<?php\nreturn ['modules' => ['Acme_A' => 1, 'Acme_B' => 1]];\n");
        write("app/etc/env.php", "<?php\nreturn ['modules' => ['Acme_B' => 0, 'Acme_C' => 1]];\n");
        for m in ["A", "B", "C"] {
            module_xml(&tree, &format!("app/code/Acme/{m}"), &format!("Acme_{m}"), &[]);
        }
        let m = super::Magento::open(&tree.0).unwrap();
        let got: Vec<(&str, bool)> = m.modules().iter().map(|m| (m.name.as_str(), m.enabled)).collect();
        assert_eq!(got, [("Acme_A", true), ("Acme_B", false), ("Acme_C", true)]);
    }

    /// An integration-test sandbox moves Magento's config directory to `<sandbox>/etc`:
    /// with `config_dir` set, the module list and deployment config come from there
    /// and the root's `app/etc` is ignored.
    #[test]
    fn config_dir_replaces_app_etc() {
        let tree = TempTree::new("config-dir");
        tree.touch("app/etc/di.xml");
        let write = |rel: &str, body: &str| {
            let path = tree.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        };
        write("app/etc/config.php", "<?php\nreturn ['modules' => ['Acme_A' => 1, 'Acme_B' => 1]];\n");
        write("app/etc/env.php", "<?php\nreturn ['db' => ['connection' => ['default' => ['dbname' => 'shop']]]];\n");
        write("sandbox/etc/config.php", "<?php\nreturn ['modules' => ['Acme_A' => 1, 'Acme_B' => 0]];\n");
        write("sandbox/etc/env.php", "<?php\nreturn ['db' => ['connection' => ['default' => ['dbname' => 'shop_it']]]];\n");
        for m in ["A", "B"] {
            module_xml(&tree, &format!("app/code/Acme/{m}"), &format!("Acme_{m}"), &[]);
        }

        let mut opts = super::OpenOptions::default();
        opts.config_dir = Some(tree.0.join("sandbox/etc"));
        let m = super::Magento::open_with_options(&tree.0, &opts).unwrap();
        assert_eq!(m.config_dir(), tree.0.join("sandbox/etc"));
        let got: Vec<(&str, bool)> = m.modules().iter().map(|m| (m.name.as_str(), m.enabled)).collect();
        assert_eq!(got, [("Acme_A", true), ("Acme_B", false)]);
        let db = m.db_config().unwrap();
        assert_eq!(db.connections[0].dbname, "shop_it");

        let default = super::Magento::open(&tree.0).unwrap();
        assert_eq!(default.config_dir(), tree.0.join("app/etc"));
        assert_eq!(default.db_config().unwrap().connections[0].dbname, "shop");
    }

    /// A module symlinked into app/code (how one under development is linked into a
    /// store) is registered by Magento's glob, so it must be discovered.
    #[cfg(unix)]
    #[test]
    fn app_code_module_behind_a_symlink_is_discovered() {
        let tree = TempTree::new("app-code-symlink");
        tree.touch("app/etc/di.xml");
        std::fs::write(
            tree.0.join("app/etc/config.php"),
            "<?php\nreturn ['modules' => ['Acme_Linked' => 1]];\n",
        )
        .unwrap();
        module_xml(&tree, "elsewhere/linked", "Acme_Linked", &[]);
        std::fs::create_dir_all(tree.0.join("app/code/Acme")).unwrap();
        std::os::unix::fs::symlink(tree.0.join("elsewhere/linked"), tree.0.join("app/code/Acme/Linked"))
            .unwrap();

        let m = super::Magento::open(&tree.0).unwrap();
        let names: Vec<&str> = m.modules().iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["Acme_Linked"]);
        assert!(m.module_check().in_config_not_on_disk.is_empty());
    }

    /// Without config.php the order is Magento's `ModuleList\Loader::sortBySequence`.
    /// The expected list is what Magento's own code returns for this input (its three
    /// sorting methods run verbatim), quirks and all: `Acme_Widget` lands before
    /// `Acme_Base`, and `Acme_Magento_Bridge` sorts with the `Magento_` modules'
    /// group because the check is "contains", not "starts with".
    #[test]
    fn all_modules_orders_like_magentos_loader() {
        let tree = TempTree::new("all-modules-order");
        tree.touch("app/etc/di.xml");
        module_xml(&tree, "app/code/Magento/Theme", "Magento_Theme", &["Magento_Store"]);
        module_xml(&tree, "app/code/Magento/Store", "Magento_Store", &[]);
        module_xml(&tree, "app/code/Magento/Cms", "Magento_Cms", &["Magento_Theme"]);
        module_xml(&tree, "app/code/Acme/Widget", "Acme_Widget", &["Magento_Cms"]);
        module_xml(&tree, "app/code/Acme/Base", "Acme_Base", &[]);
        module_xml(&tree, "app/code/Acme/MagentoBridge", "Acme_Magento_Bridge", &["Acme_Widget"]);
        module_xml(&tree, "app/code/Zed/Early", "Zed_Early", &[]);

        let m = super::Magento::open_with_options(&tree.0, &all_modules()).unwrap();
        let names: Vec<&str> = m.modules().iter().map(|m| m.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Magento_Store",
                "Magento_Theme",
                "Magento_Cms",
                "Acme_Widget",
                "Acme_Base",
                "Acme_Magento_Bridge",
                "Zed_Early",
            ]
        );
        assert!(m.modules().iter().all(|m| m.enabled));
        assert!(m.module_check().on_disk_not_in_config.is_empty());
    }

    #[test]
    fn all_modules_rejects_a_sequence_cycle() {
        let tree = TempTree::new("all-modules-cycle");
        tree.touch("app/etc/di.xml");
        module_xml(&tree, "app/code/Acme/A", "Acme_A", &["Acme_B"]);
        module_xml(&tree, "app/code/Acme/B", "Acme_B", &["Acme_A"]);

        let err = super::Magento::open_with_options(&tree.0, &all_modules()).err().unwrap();
        assert!(err.to_string().contains("circular sequence"), "{err}");
    }

    /// Without `all_modules`, a root still needs config.php; di.xml alone is not one.
    #[test]
    fn config_php_is_still_required_by_default() {
        let tree = TempTree::new("all-modules-default");
        tree.touch("app/etc/di.xml");
        assert!(matches!(
            super::Magento::open(&tree.0),
            Err(super::Error::NotMagentoRoot { .. })
        ));
    }

    /// Integration-test fixtures: read from `_files`, registered at app/code, and
    /// a module already deployed to app/code wins over its `_files` copy.
    #[test]
    fn extra_app_code_registers_modules_at_app_code() {
        let tree = TempTree::new("extra-app-code");
        tree.touch("app/etc/di.xml");
        module_xml(&tree, "app/code/Acme/Widget", "Acme_Widget", &[]);
        module_xml(&tree, "fixtures/Magento/TestModuleA", "Magento_TestModuleA", &[]);
        module_xml(&tree, "fixtures/Acme/Widget", "Acme_Widget", &[]);

        let mut opts = all_modules();
        opts.extra_app_code.push(tree.0.join("fixtures"));
        let m = super::Magento::open_with_options(&tree.0, &opts).unwrap();

        let fixture = m.modules().iter().find(|m| m.name.as_str() == "Magento_TestModuleA").unwrap();
        assert_eq!(fixture.path, tree.0.join("fixtures/Magento/TestModuleA"));
        assert_eq!(m.registered_path(fixture), tree.0.join("app/code/Magento/TestModuleA"));
        assert_eq!(fixture.source, crate::model::ModuleSource::App);

        let widget = m.modules().iter().find(|m| m.name.as_str() == "Acme_Widget").unwrap();
        assert_eq!(widget.path, tree.0.join("app/code/Acme/Widget"));
        assert_eq!(m.registered_path(widget), widget.path);
        assert_eq!(m.mounted_modules().len(), 1);
    }

    /// A module copied from vendor into app/code is a store Magento won't boot:
    /// recorded as a duplicate (app/code kept, as before) and reported by doctor
    /// on the ignored copy. A fixture copy of an app/code module read through
    /// `extra_app_code` is not, since Magento never registers both.
    #[test]
    fn a_module_defined_twice_is_recorded_and_reported() {
        let tree = TempTree::new("duplicate-module");
        tree.touch("app/etc/di.xml");
        module_xml(&tree, "app/code/Acme/Widget", "Acme_Widget", &[]);
        module_xml(&tree, "vendor/acme/module-widget", "Acme_Widget", &[]);
        tree.touch("vendor/acme/module-widget/registration.php");
        module_xml(&tree, "fixtures/Acme/Widget", "Acme_Widget", &[]);

        let mut opts = all_modules();
        opts.extra_app_code.push(tree.0.join("fixtures"));
        let m = super::Magento::open_with_options(&tree.0, &opts).unwrap();

        let widget = m.modules().iter().find(|m| m.name.as_str() == "Acme_Widget").unwrap();
        assert_eq!(widget.path, tree.0.join("app/code/Acme/Widget"));
        let dups = &m.module_check().duplicates;
        assert_eq!(dups.len(), 1, "the fixture copy is not a duplicate: {dups:?}");
        assert_eq!(dups[0].kept, tree.0.join("app/code/Acme/Widget"));
        assert_eq!(dups[0].ignored, tree.0.join("vendor/acme/module-widget"));
        assert!(!m.module_check().is_clean());

        let lint = crate::model::DoctorLint::ModuleDefinedTwice;
        let found: Vec<_> =
            m.doctor(None).findings.into_iter().filter(|f| f.lint == lint).collect();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].severity, crate::Severity::Error);
        assert_eq!(found[0].subject.as_deref(), Some("Acme_Widget"));
        assert_eq!(
            found[0].source.as_ref().map(|s| s.file.clone()),
            Some(tree.0.join("vendor/acme/module-widget/registration.php"))
        );
        assert_eq!(lint.code(), "E1007");
    }

    /// One directory reached twice (a superpackage's `app/code` module that is also
    /// an `autoload.files` root) is one module, not a duplicate.
    #[test]
    fn the_same_module_directory_found_twice_is_not_a_duplicate() {
        let tree = TempTree::new("duplicate-same-dir");
        tree.touch("app/etc/config.php");
        let pkg = "vendor/acme/super";
        module_xml(&tree, &format!("{pkg}/app/code/Acme/Widget"), "Acme_Widget", &[]);
        tree.touch(&format!("{pkg}/app/code/Acme/Widget/registration.php"));
        let installed = r#"{"packages":[{"name":"acme/super","version":"1.0.0","type":"magento2-module","install-path":"../acme/super","autoload":{"files":["app/code/Acme/Widget/registration.php"]}}]}"#;
        let path = tree.0.join("vendor/composer/installed.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, installed).unwrap();
        std::fs::write(
            tree.0.join("app/etc/config.php"),
            "<?php\nreturn ['modules' => ['Acme_Widget' => 1]];\n",
        )
        .unwrap();

        let m = super::Magento::open(&tree.0).unwrap();
        assert_eq!(m.modules().len(), 1);
        assert!(m.module_check().duplicates.is_empty(), "{:?}", m.module_check().duplicates);
        assert!(!m.diagnostics().iter().any(|d| d.message.contains("defined in both")));
    }

    #[test]
    fn find_root_returns_none_outside_an_installation() {
        let tree = TempTree::new("find-root-none");
        tree.touch("src/main.rs");

        assert_eq!(super::Magento::find_root(tree.0.join("src")), None);
    }

    #[test]
    fn class_names_enumerates_the_convention_tree() {
        let tree = TempTree::new("class-names");
        let write = |rel: &str| {
            let path = tree.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "<?php\n").unwrap();
        };
        std::fs::create_dir_all(tree.0.join("app/code/Acme/Widget/etc")).unwrap();
        std::fs::create_dir_all(tree.0.join("app/etc")).unwrap();
        std::fs::write(
            tree.0.join("app/etc/config.php"),
            "<?php\nreturn ['modules' => ['Acme_Widget' => 1]];\n",
        )
        .unwrap();
        std::fs::write(
            tree.0.join("app/code/Acme/Widget/etc/module.xml"),
            r#"<config><module name="Acme_Widget"/></config>"#,
        )
        .unwrap();
        write("app/code/Acme/Widget/Model/Thing.php");
        write("app/code/Acme/Widget/Api/ThingInterface.php");
        write("app/code/Acme/Widget/registration.php"); // lowercase stem: not a class
        write("app/code/Acme/Widget/Test/Unit/ThingTest.php"); // test tree: skipped
        // Runtime-written code below an autoload-covered dir: never a candidate.
        write("app/code/Acme/Widget/generated/Thing/Interceptor.php");

        let magento = super::Magento::open(&tree.0).unwrap();
        let names: Vec<String> =
            magento.class_names().iter().map(|c| c.as_str().to_string()).collect();
        assert!(names.contains(&"Acme\\Widget\\Model\\Thing".to_string()), "{names:?}");
        assert!(names.contains(&"Acme\\Widget\\Api\\ThingInterface".to_string()));
        assert!(!names.iter().any(|n| n.contains("registration")));
        assert!(!names.iter().any(|n| n.contains("ThingTest")));
        assert!(!names.iter().any(|n| n.contains("Interceptor")), "{names:?}");
    }

    /// A theme package can bundle its `theme.xml`/`registration.php` under a
    /// subdir (Hyvä's admin theme `adminhtml/Hyva/commerce` lives at
    /// `src/theme/`); discovery must follow the `autoload.files` registration
    /// path there — and a normal root-level theme is still found exactly once
    /// (the root and its `registration.php` dir coincide, so no double-count).
    #[test]
    fn themes_discovers_src_bundled_and_root_level_once() {
        let tree = TempTree::new("themes-src-bundled");
        let write = |rel: &str, content: &str| {
            let path = tree.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        };
        write("app/etc/config.php", "<?php\nreturn ['modules' => []];\n");
        write(
            "vendor/composer/installed.json",
            r#"{"packages":[
                {"name":"hyva-themes/commerce-theme-adminhtml",
                 "install-path":"../hyva-themes/commerce-theme-adminhtml",
                 "autoload":{"files":["src/theme/registration.php"]}},
                {"name":"magento/theme-frontend-luma",
                 "install-path":"../magento/theme-frontend-luma",
                 "autoload":{"files":["registration.php"]}}
            ]}"#,
        );
        // The Hyvä admin theme, bundled under src/theme/.
        write(
            "vendor/hyva-themes/commerce-theme-adminhtml/src/theme/theme.xml",
            "<theme><title>Hyva Commerce</title></theme>",
        );
        write(
            "vendor/hyva-themes/commerce-theme-adminhtml/src/theme/registration.php",
            "<?php\nComponentRegistrar::register(ComponentRegistrar::THEME, 'adminhtml/Hyva/commerce', __DIR__);\n",
        );
        // A conventional root-level theme.
        write(
            "vendor/magento/theme-frontend-luma/theme.xml",
            "<theme><title>Luma</title></theme>",
        );
        write(
            "vendor/magento/theme-frontend-luma/registration.php",
            "<?php\nComponentRegistrar::register(ComponentRegistrar::THEME, 'frontend/Magento/luma', __DIR__);\n",
        );

        let magento = super::Magento::open(&tree.0).unwrap();
        let themes = magento.themes();
        let admin: Vec<_> =
            themes.iter().filter(|(id, _)| id.as_str() == "adminhtml/Hyva/commerce").collect();
        assert_eq!(admin.len(), 1, "src/-bundled admin theme discovered once: {themes:?}");
        assert!(
            admin[0].1.ends_with("commerce-theme-adminhtml/src/theme"),
            "theme dir points at the bundled subdir, not the package root: {:?}",
            admin[0].1
        );
        let luma =
            themes.iter().filter(|(id, _)| id.as_str() == "frontend/Magento/luma").count();
        assert_eq!(luma, 1, "root-level theme not double-discovered: {themes:?}");
    }

    /// A class whose declared namespace differs from its directory only in letter case
    /// still loads (PHP class names are case-insensitive) but breaks two case-SENSITIVE
    /// lookups: Composer leaves it out of the optimized classmap, and the compiled DI
    /// config keys preferences and interceptors by exact spelling — so a preference
    /// written the directory's way never reaches the interceptor generated under the
    /// declared name, and the class's plugins silently stop running in production.
    #[test]
    fn class_name_case_mismatches_are_reported() {
        let tree = TempTree::new("doctor-case");
        let write = |rel: &str, content: &str| {
            let path = tree.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        };
        // `Acme\Lib\` maps onto a directory named `lib`: PSR-4 strips the prefix, so
        // that directory's spelling is not the namespace's and must not be flagged.
        write(
            "composer.json",
            r#"{"autoload": {"psr-0": {"": ["app/code/"]}, "psr-4": {"Acme\\Lib\\": "lib/acme/lib/", "Acme\\Kit\\": "lib/kit/"}}}"#,
        );
        write("lib/acme/lib/Thing.php", "<?php\nnamespace Acme\\Lib;\n\nclass Thing\n{\n}\n");
        // The PSR-4 prefix itself is compared case-sensitively by composer: `Acme\KIT`
        // under the `Acme\Kit\` mapping is skipped from the classmap too.
        write("lib/kit/Tool.php", "<?php\nnamespace Acme\\KIT;\n\nclass Tool\n{\n}\n");
        write("app/etc/config.php", "<?php\nreturn ['modules' => ['Acme_WebShop' => 1]];\n");
        write("app/code/Acme/WebShop/etc/module.xml", r#"<config><module name="Acme_WebShop"/></config>"#);
        write(
            "app/code/Acme/WebShop/Api/SwitcherInterface.php",
            "<?php\nnamespace Acme\\WebShop\\Api;\n\ninterface SwitcherInterface\n{\n}\n",
        );
        write(
            "app/code/Acme/WebShop/Block/Base.php",
            "<?php\nnamespace Acme\\WebShop\\Block;\n\nclass Base\n{\n    public function toHtml() {}\n}\n",
        );
        // The mis-cased declarations: `Webshop` in a `WebShop` directory.
        write(
            "app/code/Acme/WebShop/Block/SwitcherOverride.php",
            "<?php\nnamespace Acme\\Webshop\\Block;\n\nclass SwitcherOverride extends \\Acme\\WebShop\\Block\\Base implements \\Acme\\WebShop\\Api\\SwitcherInterface\n{\n}\n",
        );
        write(
            "app/code/Acme/WebShop/Model/Plain.php",
            "<?php\nnamespace Acme\\Webshop\\Model;\n\nclass Plain\n{\n}\n",
        );
        write(
            "app/code/Acme/WebShop/Plugin/Html.php",
            "<?php\nnamespace Acme\\WebShop\\Plugin;\n\nclass Html\n{\n    public function afterToHtml($subject, $result) { return $result; }\n}\n",
        );
        write(
            "app/code/Acme/WebShop/etc/di.xml",
            r#"<config>
    <preference for="Acme\WebShop\Api\SwitcherInterface" type="Acme\WebShop\Block\SwitcherOverride"/>
    <type name="Acme\WebShop\Block\Base">
        <plugin name="html" type="Acme\WebShop\Plugin\Html"/>
        <arguments>
            <argument name="plain" xsi:type="object">Acme\WebShop\Model\Plain</argument>
            <argument name="thing" xsi:type="object">Acme\Lib\Thing</argument>
            <argument name="tool" xsi:type="object">Acme\Kit\Tool</argument>
        </arguments>
    </type>
</config>"#,
        );

        let magento = super::Magento::open(&tree.0).unwrap();
        let report = magento.doctor(None);
        let find = |lint: crate::model::DoctorLint, subject: &str| {
            report
                .findings
                .iter()
                .find(|f| f.lint == lint && f.subject.as_deref() == Some(subject))
                .unwrap_or_else(|| panic!("no {lint} about {subject}: {:#?}", report.findings))
        };
        use crate::model::DoctorLint::{ClassFileCaseMismatch, ClassNameCaseMismatch};

        // Intercepted: the compiled preference stops at the di.xml spelling and never
        // reaches the interceptor, so the plugin is lost. An error.
        let pref = find(ClassNameCaseMismatch, "Acme\\Webshop\\Block\\SwitcherOverride");
        assert_eq!(pref.severity, crate::Severity::Error);
        assert!(pref.message.contains("Acme\\WebShop\\Block\\SwitcherOverride"), "{}", pref.message);
        assert!(pref.source.as_ref().is_some_and(|s| s.file.ends_with("etc/di.xml") && s.line == 2));

        // Not intercepted: nothing verifiably breaks, but the lookups are still split.
        let plain = find(ClassNameCaseMismatch, "Acme\\Webshop\\Model\\Plain");
        assert_eq!(plain.severity, crate::Severity::Warning);

        // The file itself: Composer's classmap skips it. A warning, at the declaration.
        let file = find(ClassFileCaseMismatch, "Acme\\Webshop\\Block\\SwitcherOverride");
        assert_eq!(file.severity, crate::Severity::Warning);
        assert!(file.source.as_ref().is_some_and(|s| s.file.ends_with("Block/SwitcherOverride.php") && s.line == 4));

        let prefix = find(ClassFileCaseMismatch, "Acme\\KIT\\Tool");
        assert!(prefix.message.contains("Kit"), "{}", prefix.message);

        // Correctly cased classes say nothing.
        assert!(
            !report.findings.iter().any(|f| matches!(f.lint, ClassNameCaseMismatch | ClassFileCaseMismatch)
                && f.subject.as_deref().is_some_and(|s| {
                    s.contains("Base") || s.contains("Plugin") || s.contains("Lib")
                })),
            "{:#?}",
            report.findings
        );
    }

    /// A missing class is an error only when something buildable asks for it. Otherwise
    /// it's stale config (its package is installed: warning) or an optional integration
    /// (no installed package provides it: info), and the chain says which dead end.
    #[test]
    fn missing_class_severity_follows_reachability() {
        let tree = TempTree::new("doctor-reach");
        let write = |rel: &str, content: &str| {
            let path = tree.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        };
        // A real store's root catch-all: every namespace is covered, so a class no package
        // provides is verifiably missing rather than "maybe in a classmap".
        write("composer.json", r#"{"autoload": {"psr-0": {"": ["app/code/"]}}}"#);
        write("app/etc/config.php", "<?php\nreturn ['modules' => ['Acme_Widget' => 1]];\n");
        write(
            "app/code/Acme/Widget/etc/module.xml",
            r#"<config><module name="Acme_Widget"/></config>"#,
        );
        write(
            "app/code/Acme/Widget/Model/Pool.php",
            "<?php\nnamespace Acme\\Widget\\Model;\n\nclass Pool\n{\n    public function __construct(array $items = []) {}\n}\n",
        );
        write(
            "app/code/Acme/Widget/etc/di.xml",
            r#"<config>
    <type name="Acme\Widget\Model\Pool">
        <arguments>
            <argument name="items" xsi:type="array">
                <item name="live" xsi:type="object">Acme\Widget\Model\Gone</item>
            </argument>
            <argument name="unused" xsi:type="object">Acme\Widget\Model\AlsoGone</argument>
        </arguments>
    </type>
    <type name="Acme\Widget\Model\Removed">
        <arguments>
            <argument name="x" xsi:type="object">Acme\Widget\Model\Leftover</argument>
        </arguments>
    </type>
    <virtualType name="AcmeExportEntity" type="Other\ExportCore\Config\Entity"/>
    <type name="Other\ExportCore\Config\EntityPool">
        <arguments>
            <argument name="entities" xsi:type="array">
                <item name="acme" xsi:type="object">AcmeExportEntity</item>
            </argument>
        </arguments>
    </type>
</config>"#,
        );

        let magento = super::Magento::open(&tree.0).unwrap();
        let report = magento.doctor(None);
        let finding = |subject: &str| {
            report
                .findings
                .iter()
                .find(|f| f.subject.as_deref() == Some(subject))
                .unwrap_or_else(|| panic!("no finding about {subject}"))
        };
        let messages = |f: &crate::model::DoctorFinding| {
            fn walk(nodes: &[crate::model::ChainNode], out: &mut Vec<String>) {
                for n in nodes {
                    out.push(n.message.clone());
                    walk(&n.children, out);
                }
            }
            let mut out = Vec::new();
            walk(&f.chain, &mut out);
            out
        };

        // Pool exists and takes $items: the array item is built.
        let live = finding("Acme\\Widget\\Model\\Gone");
        assert_eq!(live.severity, crate::Severity::Error);
        assert_eq!(
            messages(live),
            ["Acme\\Widget\\Model\\Pool exists", "Acme\\Widget\\Model\\Pool's constructor takes $items"]
        );

        // Pool has no $unused parameter: never passed.
        let unused = finding("Acme\\Widget\\Model\\AlsoGone");
        assert_eq!(unused.severity, crate::Severity::Warning);
        assert_eq!(messages(unused), ["Acme\\Widget\\Model\\Pool's constructor has no $unused parameter"]);

        // The configured type itself is gone, but its package (Acme\Widget) is installed.
        let stale = finding("Acme\\Widget\\Model\\Leftover");
        assert_eq!(stale.severity, crate::Severity::Warning);
        assert!(messages(stale)[0].contains("Acme\\Widget\\Model\\Removed does not exist (its package Acme\\Widget is installed"));

        // Only a missing pool asks for the virtual type, and nothing provides Other\ExportCore.
        let optional = finding("Other\\ExportCore\\Config\\Entity");
        assert_eq!(optional.severity, crate::Severity::Info);
        let chain = messages(optional);
        assert_eq!(chain[0], "injected as $entities into Other\\ExportCore\\Config\\EntityPool");
        assert!(chain[1].contains("no installed package provides Other\\ExportCore: an optional integration"));

        // --in keeps findings by path or module; a foreign vendor keeps nothing.
        let mut scoped = report.clone();
        scoped.retain_in(&tree.0, &["app/code/Acme/Widget/etc".to_string()]);
        assert_eq!(scoped.findings.len(), report.findings.len());
        let mut by_vendor = report.clone();
        by_vendor.retain_in(&tree.0, &["Acme".to_string()]);
        assert_eq!(by_vendor.findings.len(), report.findings.len());
        let mut other = report.clone();
        other.retain_in(&tree.0, &["Acm".to_string(), "Other".to_string()]);
        assert!(other.findings.is_empty());

        // Everything here is declared under app/: --source keeps it all or nothing.
        let app = magento.doctor(Some(crate::model::ModuleSource::App));
        assert_eq!(app.findings.len(), report.findings.len());
        assert!(magento.doctor(Some(crate::model::ModuleSource::Vendor)).findings.is_empty());

        // The printed code is the name --deny parses.
        let lint = crate::model::DoctorLint::VirtualTypeBaseMissing;
        assert_eq!(lint.to_string(), "virtual-type-base-missing");
        assert_eq!(lint.to_string().parse::<crate::model::DoctorLint>(), Ok(lint));
    }

    /// A key repeated in one file is an error only when the later declaration replaces a
    /// different value: same-key arrays merge item by item, identical values lose nothing.
    #[test]
    fn duplicate_argument_keys_follow_dom_merge() {
        let tree = TempTree::new("doctor-dup-keys");
        let write = |rel: &str, content: &str| {
            let path = tree.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        };
        write("app/etc/config.php", "<?php\nreturn ['modules' => ['Acme_Widget' => 1]];\n");
        write(
            "app/code/Acme/Widget/etc/module.xml",
            r#"<config><module name="Acme_Widget"/></config>"#,
        );
        write(
            "app/code/Acme/Widget/etc/di.xml",
            r#"<config>
    <type name="Acme\Widget\Model\CommandList">
        <arguments>
            <argument name="commands" xsi:type="array">
                <item name="fix" xsi:type="object">Acme\Widget\Console\Fix</item>
                <item name="fix" xsi:type="object">Acme\Widget\Console\Check</item>
                <item name="same" xsi:type="string">x</item>
                <item name="same" xsi:type="string">x</item>
            </argument>
        </arguments>
    </type>
    <type name="Acme\Widget\Model\CommandList">
        <arguments>
            <argument name="commands" xsi:type="array">
                <item name="other" xsi:type="object">Acme\Widget\Console\Other</item>
            </argument>
        </arguments>
    </type>
</config>"#,
        );

        let magento = super::Magento::open(&tree.0).unwrap();
        let dups: Vec<_> = magento
            .doctor(None)
            .findings
            .into_iter()
            .filter(|f| f.lint == crate::model::DoctorLint::DuplicateArgumentKey)
            .collect();
        assert_eq!(dups.len(), 1, "{:?}", dups.iter().map(|f| &f.message).collect::<Vec<_>>());
        let dup = &dups[0];
        assert_eq!(dup.subject.as_deref(), Some("fix"));
        assert_eq!(dup.source.as_ref().unwrap().line, 6);
        let chain: Vec<_> = dup.chain.iter().map(|n| n.message.as_str()).collect();
        assert_eq!(
            chain,
            [
                "declared as Acme\\Widget\\Console\\Fix: dropped",
                "declared as Acme\\Widget\\Console\\Check: kept"
            ]
        );
    }

    /// The two per-file lints fire: a layout template no file provides, and a plugin
    /// name declared twice for one type in one file.
    #[test]
    fn template_and_duplicate_plugin_lints_fire() {
        let tree = TempTree::new("nit-lints");
        let write = |rel: &str, content: &str| {
            let path = tree.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        };
        write("app/etc/config.php", "<?php\nreturn ['modules' => ['Acme_Widget' => 1]];\n");
        write(
            "app/code/Acme/Widget/etc/module.xml",
            r#"<config><module name="Acme_Widget"/></config>"#,
        );
        write(
            "app/code/Acme/Widget/etc/di.xml",
            r#"<config>
    <type name="Acme\Widget\Model\Thing">
        <plugin name="tweak" type="Acme\Widget\Plugin\A"/>
        <plugin name="tweak" type="Acme\Widget\Plugin\B"/>
    </type>
</config>"#,
        );
        write(
            "app/code/Acme/Widget/view/frontend/layout/default.xml",
            r#"<page><body>
    <block class="Acme\Widget\Block\Chip" name="acme.chip" template="Acme_Widget::missing.phtml"/>
</body></page>"#,
        );

        let magento = super::Magento::open(&tree.0).unwrap();
        let report = magento.doctor(None);
        let template_lint = report
            .findings
            .iter()
            .find(|f| f.lint == crate::model::DoctorLint::TemplateFileMissing)
            .expect("template lint fires");
        assert_eq!(template_lint.subject.as_deref(), Some("Acme_Widget::missing.phtml"));
        assert!(template_lint.source.is_some());

        let diags = magento.diagnostics();
        assert!(
            diags.iter().any(|d| d.message.contains("duplicate <plugin name=\"tweak\"")),
            "{:?}",
            diags.iter().map(|d| &d.message).collect::<Vec<_>>()
        );
    }

    /// config.php in a different order than Magento writes it: reported on the first
    /// differing line, naming the module that loads before its own <sequence>
    /// dependency. The order Magento writes, and a module-set drift (E1002's job),
    /// are both quiet.
    #[test]
    fn doctor_flags_a_stale_module_order() {
        let tree = TempTree::new("doctor-order");
        let write = |rel: &str, content: &str| {
            let path = tree.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        };
        module_xml(&tree, "app/code/Acme/Base", "Acme_Base", &[]);
        module_xml(&tree, "app/code/Acme/Widget", "Acme_Widget", &["Acme_Base"]);
        let lint = crate::model::DoctorLint::ModuleOrderStale;
        let order_findings = |config: &str| {
            write("app/etc/config.php", config);
            let magento = super::Magento::open(&tree.0).unwrap();
            magento.doctor(None).findings.into_iter().filter(|f| f.lint == lint).collect::<Vec<_>>()
        };

        let stale = order_findings(
            "<?php\nreturn ['modules' => [\n'Acme_Widget' => 1,\n'Acme_Base' => 1,\n]];\n",
        );
        assert_eq!(stale.len(), 1, "{stale:?}");
        let f = &stale[0];
        assert_eq!(f.subject.as_deref(), Some("Acme_Widget"));
        assert_eq!(f.source.as_ref().map(|s| s.line), Some(3), "anchored on config.php");
        assert_eq!(f.severity, crate::Severity::Warning);
        assert!(f.message.contains("first at position 1: Acme_Widget is listed where Magento puts Acme_Base"), "{}", f.message);
        assert!(f.message.contains("Acme_Widget loads before Acme_Base"), "{}", f.message);
        assert_eq!(lint.code(), "E1006");

        let fresh = order_findings(
            "<?php\nreturn ['modules' => [\n'Acme_Base' => 1,\n'Acme_Widget' => 0,\n]];\n",
        );
        assert!(fresh.is_empty(), "Magento's own order, disabled module included: {fresh:?}");

        let drift = order_findings("<?php\nreturn ['modules' => [\n'Acme_Widget' => 1,\n]];\n");
        assert!(drift.is_empty(), "set drift is E1002's: {drift:?}");
    }

    /// A module switched off in config.php is reported on its config.php line, and
    /// an enabled module's plugin on one of its classes is reported where it is
    /// declared; `deny` turns both into errors.
    #[test]
    fn doctor_flags_disabled_modules_and_references_into_them() {
        let tree = TempTree::new("doctor-disabled");
        let write = |rel: &str, content: &str| {
            let path = tree.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        };
        write(
            "app/etc/config.php",
            "<?php\nreturn ['modules' => [\n'Acme_Gone' => 0,\n'Acme_Widget' => 1,\n]];\n",
        );
        write("app/code/Acme/Gone/etc/module.xml", r#"<config><module name="Acme_Gone"/></config>"#);
        write(
            "app/code/Acme/Gone/Controller/Router.php",
            "<?php\nnamespace Acme\\Gone\\Controller;\nclass Router {}\n",
        );
        write("app/code/Acme/Widget/etc/module.xml", r#"<config><module name="Acme_Widget"/></config>"#);
        write(
            "app/code/Acme/Widget/Plugin/Router.php",
            "<?php\nnamespace Acme\\Widget\\Plugin;\nclass Router { public function afterMatch($s, $r) { return $r; } }\n",
        );
        write(
            "app/code/Acme/Widget/etc/di.xml",
            r#"<config>
    <type name="Acme\Gone\Controller\Router">
        <plugin name="rewrite" type="Acme\Widget\Plugin\Router"/>
    </type>
</config>"#,
        );

        let magento = super::Magento::open(&tree.0).unwrap();
        let mut report = magento.doctor(None);
        let find = |report: &crate::model::DoctorReport, lint| {
            report.findings.iter().find(|f| f.lint == lint).cloned().expect("lint fires")
        };
        use crate::model::DoctorLint::{DisabledModuleReferenced, ModuleDisabled};

        let disabled = find(&report, ModuleDisabled);
        assert_eq!(disabled.subject.as_deref(), Some("Acme_Gone"));
        assert_eq!(disabled.source.as_ref().map(|s| s.line), Some(3), "anchored on config.php");
        assert_eq!(disabled.severity, crate::Severity::Warning);

        let referenced = find(&report, DisabledModuleReferenced);
        assert_eq!(referenced.subject.as_deref(), Some("Acme\\Gone\\Controller\\Router"));
        assert!(referenced.message.starts_with("Acme_Widget declares plugin `rewrite` on"), "{}", referenced.message);
        assert!(referenced.message.ends_with("disabled module Acme_Gone"), "{}", referenced.message);
        assert_eq!(referenced.source.as_ref().map(|s| s.line), Some(3), "anchored on the <plugin>");
        assert_eq!(report.errors(), 0, "warnings only by default: {:?}", report.findings);

        report.deny(&["disabled-module-referenced".parse().unwrap()]);
        assert_eq!(find(&report, DisabledModuleReferenced).severity, crate::Severity::Error);
        assert_eq!(find(&report, ModuleDisabled).severity, crate::Severity::Warning);
        assert_eq!(report.findings[0].lint, DisabledModuleReferenced, "errors sort first");
        assert!("nope".parse::<crate::model::DoctorLint>().is_err());
    }

    /// The buffer overlay wins over disk: the same root answers differently when a
    /// di.xml is overlaid — the editor's unsaved state, analyzed without saving.
    #[test]
    fn overlay_content_overrides_disk() {
        let tree = TempTree::new("overlay");
        let write = |rel: &str, content: &str| {
            let path = tree.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        };
        write("app/etc/config.php", "<?php\nreturn ['modules' => ['Acme_Widget' => 1]];\n");
        write(
            "app/code/Acme/Widget/etc/module.xml",
            r#"<config><module name="Acme_Widget"/></config>"#,
        );
        let di_path = tree.0.join("app/code/Acme/Widget/etc/di.xml");
        write(
            "app/code/Acme/Widget/etc/di.xml",
            r#"<config><preference for="Acme\Widget\Api\ThingInterface" type="Acme\Widget\Model\Disk"/></config>"#,
        );

        let iface = crate::ClassName::new("Acme\\Widget\\Api\\ThingInterface");
        let on_disk = super::Magento::open(&tree.0).unwrap();
        assert_eq!(
            on_disk.preference(&iface, crate::Area::Global).unwrap().concrete.as_str(),
            "Acme\\Widget\\Model\\Disk"
        );

        let overlay = std::collections::HashMap::from([(
            di_path,
            r#"<config><preference for="Acme\Widget\Api\ThingInterface" type="Acme\Widget\Model\Buffer"/></config>"#
                .to_string(),
        )]);
        let overlaid = super::Magento::open_with_overlay(&tree.0, overlay).unwrap();
        assert_eq!(
            overlaid.preference(&iface, crate::Area::Global).unwrap().concrete.as_str(),
            "Acme\\Widget\\Model\\Buffer"
        );
    }
}
