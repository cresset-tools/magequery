//! The merged DI configuration, per area.
//!
//! Magento builds an area's config by merging every module's `etc/di.xml` (in load order)
//! to form the global config, then overlaying every module's `etc/<area>/di.xml` on top.
//! We mirror that: build `global` once, then `global.clone()` overlaid per area. Files are
//! read+parsed in parallel; the sequential merge runs in load order so last-wins is
//! deterministic.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rayon::prelude::*;

use crate::error::Diagnostic;
use crate::ids::{Area, ClassName, ModuleName};
use crate::model::{
    plugin_read_rank, DiExport, Module, PluginDecl, PluginScopeOrder, PreferenceDecl, TypeArgDecl,
    TypeNodePosition, TypeSharedDecl, VirtualTypeDecl,
};
use crate::parse;
use crate::source::Source;
use crate::engine::vfs::Vfs;

/// A value plus where it was declared.
#[derive(Clone)]
pub(crate) struct Located {
    pub value: ClassName,
    pub source: Source,
    /// First-declaration order across the whole merge (PHP assoc arrays keep
    /// a key's original position when re-assigned; Magento's compiled
    /// nonLazyTypes ordering depends on it).
    pub decl_order: u32,
}

#[derive(Clone)]
pub(crate) struct LocatedPlugin {
    pub class: Option<ClassName>,
    pub sort_order: i32,
    /// `disabled=` as merged attribute-level: `None` = never written (the
    /// compiled plugin maps only carry the key when some file declared it).
    pub disabled: Option<bool>,
    /// Config layer of the FIRST `disabled=` / `type=` appearance — one
    /// scope-read's DOM merge always emits [sortOrder, disabled, instance];
    /// only a LATER read's replace_recursive appends a field after.
    pub disabled_layer: Option<u8>,
    pub instance_layer: Option<u8>,
    /// [`plugin_read_rank`] of the LATEST declaration. `sortOrder` is the one
    /// plugin field the mapper always writes (defaulting to 0), so unlike the
    /// two layers above — which record a FIRST appearance — this one has to
    /// track the most recent, to tell a later scope re-declaring a plugin from
    /// a second file in the SAME scope doing it. See the `sort_order` handling
    /// in [`merge_file_plugins`].
    pub last_read_rank: u8,
    /// Raw spelling: `type=` written with a leading backslash (kept verbatim
    /// in the compiled plugin lists' _data).
    pub class_backslash: bool,
    /// The spelling of the type node that created the plugin's key: the
    /// earliest node, in node order, of the first scope read declaring it —
    /// a backslash-spelled node is a distinct DOM position.
    pub target_backslash: bool,
    pub source: Source,
    /// Declaration order, for breaking `sort_order` ties the way Magento does: by where the
    /// plugin's key was created — `(area_rank, module load_order, line)`. Global (rank 0)
    /// before area overlay (rank 1); set on first insert, moved only when an earlier spelling
    /// node of the same scope read declares the plugin, preserved across attribute merges.
    pub order_key: (u8, u32, u32),
    /// The compiled entry lists `disabled` before `instance` (see [`PluginFold`]).
    pub disabled_before_instance: bool,
    /// The fold of the scope reads before the current one.
    pub base: Option<PluginFold>,
    /// The current scope read's declarations, one per type-node spelling,
    /// in node order.
    pub parts: Vec<PluginPart>,
}

/// One scope read's declarations of a plugin under ONE spelling of its type
/// (`X` or `\X`). Within a spelling the XML merge is attribute-level; the
/// two spellings are distinct `<type>` nodes, so each is mapped on its own.
#[derive(Clone)]
pub(crate) struct PluginPart {
    pub target_backslash: bool,
    /// Where this spelling's `<type>` node sits in the scope read's merged
    /// DOM ([`AreaConfig::node_positions`]): the fold runs in this order,
    /// which is the order a spelling FIRST appears in any file, for any
    /// plugin or argument — not the order this plugin's files load.
    pub node_pos: u32,
    pub sort_order: Option<i32>,
    pub disabled: Option<bool>,
    /// The class and whether `type=` carried a leading backslash.
    pub class: Option<(ClassName, bool)>,
}

/// A plugin entry as `PluginListGenerator::merge` builds it: every mapped
/// entry (each spelling of each scope read, in that order) folded with
/// `array_replace_recursive`. The mapper writes `sortOrder` always (default
/// 0) and `disabled`/`instance` only when present, in that order; the fold
/// keeps existing keys in place and appends new ones.
#[derive(Clone)]
pub(crate) struct PluginFold {
    pub sort_order: i32,
    pub disabled: Option<bool>,
    pub class: Option<(ClassName, bool)>,
    pub disabled_first: bool,
}

impl PluginFold {
    fn fold(base: Option<PluginFold>, part: &PluginPart) -> PluginFold {
        let disabled_first = match &base {
            Some(b) if b.disabled.is_some() != b.class.is_some() => b.disabled.is_some(),
            Some(b) if b.disabled.is_some() => b.disabled_first,
            _ => true,
        };
        PluginFold {
            sort_order: part.sort_order.unwrap_or(0),
            disabled: part.disabled.or(base.as_ref().and_then(|b| b.disabled)),
            class: part.class.clone().or(base.and_then(|b| b.class)),
            disabled_first,
        }
    }

    fn of(base: Option<PluginFold>, parts: &[PluginPart]) -> Option<PluginFold> {
        parts.iter().fold(base, |acc, part| Some(PluginFold::fold(acc, part)))
    }
}

#[derive(Clone)]
pub(crate) struct LocatedArg {
    pub value: crate::model::ArgValue,
    pub source: Source,
    /// Config layer (0 = primary app/etc, 1 = module global, 2 = area
    /// overlay). Within one layer array arguments merge item-by-item; across
    /// layers Magento's Config::extend replaces same-named args wholesale.
    pub layer: u8,
}

/// A boolean plus where it was declared.
#[derive(Clone)]
pub(crate) struct LocatedBool {
    pub value: bool,
    pub source: Source,
}

/// Fully merged DI config for one area.
#[derive(Clone, Default)]
pub(crate) struct AreaConfig {
    /// Monotonic counter feeding `Located::decl_order` (clones continue
    /// counting, so area overlays order after the global base).
    pub next_decl: u32,
    pub preferences: HashMap<ClassName, Located>,
    /// target type -> (plugin name -> plugin)
    pub plugins: HashMap<ClassName, HashMap<String, LocatedPlugin>>,
    pub virtual_types: HashMap<ClassName, Located>,
    /// type/virtualType name -> (argument name -> value). Per-argument last-wins.
    pub type_args: HashMap<ClassName, HashMap<String, LocatedArg>>,
    /// Explicit `shared=` declarations, last-wins (absent = Magento's default: shared).
    pub shared: HashMap<ClassName, LocatedBool>,
    /// First-mention position per virtualType name — anchors (type-less
    /// re-declarations) count: the XML DOM merge pins node positions at
    /// first appearance.
    pub vtype_positions: HashMap<ClassName, u32>,
    /// First-mention position of every type/virtualType NODE per config
    /// layer (0 primary, 1 module global, 2 area overlay), keyed by RAW
    /// spelling — `\X` and `X` are DISTINCT DOM nodes.
    pub node_positions: HashMap<String, [Option<u32>; 3]>,
    /// The order plugins are merged in: which of `primary` and module
    /// `global` is read first. Clones (area configs over the global base)
    /// keep it.
    pub plugin_scope_order: PluginScopeOrder,
}

impl AreaConfig {
    /// An empty config whose plugins merge in `order`.
    pub(crate) fn with_order(order: PluginScopeOrder) -> Self {
        AreaConfig { plugin_scope_order: order, ..AreaConfig::default() }
    }

    /// Export the merged config wholesale as sorted, owned declarations.
    pub(crate) fn export(&self, area: Area) -> DiExport {
        let mut preferences: Vec<PreferenceDecl> = self
            .preferences
            .iter()
            .map(|(for_type, located)| PreferenceDecl {
                for_type: for_type.clone(),
                prefer: located.value.clone(),
                decl_order: located.decl_order,
                source: located.source.clone(),
            })
            .collect();
        preferences.sort_by(|a, b| a.for_type.cmp(&b.for_type));

        let mut virtual_types: Vec<VirtualTypeDecl> = self
            .virtual_types
            .iter()
            .map(|(name, located)| VirtualTypeDecl {
                name: name.clone(),
                base: located.value.clone(),
                decl_order: self
                    .vtype_positions
                    .get(name)
                    .copied()
                    .unwrap_or(located.decl_order),
                source: located.source.clone(),
            })
            .collect();
        virtual_types.sort_by(|a, b| a.name.cmp(&b.name));

        // Per target: Magento's execution order — sort_order ascending, ties
        // by declaration order (the stored order_key).
        let mut plugins: Vec<(i32, (u8, u32, u32), PluginDecl)> = Vec::new();
        for (target, by_name) in &self.plugins {
            for (name, plugin) in by_name {
                plugins.push((
                    plugin.sort_order,
                    plugin.order_key,
                    PluginDecl {
                        target: target.clone(),
                        name: name.clone(),
                        class: plugin.class.clone(),
                        sort_order: plugin.sort_order,
                        disabled: plugin.disabled.unwrap_or(false),
                        disabled_attr: plugin.disabled,
                        disabled_layer: plugin.disabled_layer,
                        instance_layer: plugin.instance_layer,
                        class_backslash: plugin.class_backslash,
                        target_backslash: plugin.target_backslash,
                        disabled_before_instance: plugin.disabled_before_instance,
                        decl_layer: plugin.order_key.0,
                        decl_load_order: plugin.order_key.1,
                        decl_line: plugin.order_key.2,
                        source: plugin.source.clone(),
                    },
                ));
            }
        }
        plugins.sort_by(|a, b| (&a.2.target, a.0, a.1).cmp(&(&b.2.target, b.0, b.1)));
        let plugins = plugins.into_iter().map(|(_, _, decl)| decl).collect();

        let mut arguments: Vec<TypeArgDecl> = Vec::new();
        for (type_name, by_arg) in &self.type_args {
            for (arg, located) in by_arg {
                arguments.push(TypeArgDecl {
                    type_name: type_name.clone(),
                    arg: arg.clone(),
                    value: located.value.clone(),
                    source: located.source.clone(),
                });
            }
        }
        arguments.sort_by(|a, b| (&a.type_name, &a.arg).cmp(&(&b.type_name, &b.arg)));

        let mut shared: Vec<TypeSharedDecl> = self
            .shared
            .iter()
            .map(|(type_name, located)| TypeSharedDecl {
                type_name: type_name.clone(),
                shared: located.value,
                source: located.source.clone(),
            })
            .collect();
        shared.sort_by(|a, b| a.type_name.cmp(&b.type_name));

        let mut node_positions: Vec<TypeNodePosition> = self
            .node_positions
            .iter()
            .map(|(name, slots)| TypeNodePosition {
                name: name.clone(),
                primary: slots[0],
                modules: slots[1],
                overlay: slots[2],
            })
            .collect();
        node_positions.sort_by(|a, b| a.name.cmp(&b.name));

        DiExport {
            area,
            preferences,
            virtual_types,
            plugins,
            arguments,
            shared,
            node_positions,
            plugin_scope_order: self.plugin_scope_order,
        }
    }
}

pub(crate) struct DiIndex {
    global: AreaConfig,
    areas: HashMap<Area, AreaConfig>,
    /// Each area's OWN files only (no global base) — what one area-scope
    /// config read contains, needed by consumers that model Magento's
    /// scope-by-scope loading (the compiled plugin lists).
    overlays: HashMap<Area, AreaConfig>,
    /// Argument names and array item keys declared twice in one file: the merge keeps
    /// only the later one, so these are invisible in the merged config.
    duplicate_keys: Vec<DuplicateKey>,
}

/// An `<argument name>` or array `<item name>` repeated within one di.xml element. In
/// one file that's an authoring bug: Magento converts the array with the later
/// declaration silently replacing the earlier (across files it's override semantics).
pub(crate) struct DuplicateKey {
    /// The `<type>`/`<virtualType>` the arguments belong to.
    pub target: ClassName,
    /// The argument, then any enclosing item keys: `commands`, `columns.sku`.
    pub path: String,
    pub key: String,
    /// What the earlier declaration said, and where.
    pub replaced: (String, u32),
    /// What the later, winning declaration says; its line is in `source`.
    pub winner: String,
    pub source: Source,
}

impl DiIndex {
    /// The merged config for `area` (the global base for [`Area::Global`]).
    pub fn config(&self, area: Area) -> &AreaConfig {
        match area {
            Area::Global => &self.global,
            other => self.areas.get(&other).unwrap_or(&self.global),
        }
    }

    /// The overlay-only config of `area` (empty for [`Area::Global`]).
    pub fn overlay(&self, area: Area) -> Option<&AreaConfig> {
        self.overlays.get(&area)
    }

    /// Keys declared twice in one file (see [`DuplicateKey`]).
    pub fn duplicate_keys(&self) -> &[DuplicateKey] {
        &self.duplicate_keys
    }
}

/// One declared key: `(name, value, line)`.
type KeyDecl<'a> = (&'a str, &'a parse::RawArg, u32);

/// Record every key among `items` (one argument list or one array) whose later
/// declaration replaces an earlier, different one. Magento merges a repeated key the
/// way its DOM merge does: two arrays combine item by item (so several `<type>` blocks
/// each adding an item are fine), anything else is replaced by the later declaration.
fn find_duplicate_keys(
    items: &[KeyDecl],
    target: &ClassName,
    path: &str,
    source: &Source,
    out: &mut Vec<DuplicateKey>,
) {
    // Per key, in first-seen order: the winning value so far, and for arrays every item
    // merged into it.
    let mut merged: Vec<(&str, &parse::RawArg, u32, Vec<KeyDecl>)> = Vec::new();
    for &(key, value, line) in items {
        let Some(entry) = merged.iter_mut().find(|(k, ..)| *k == key) else {
            merged.push((key, value, line, nested(value)));
            continue;
        };
        let both_arrays = matches!(entry.1, parse::RawArg::Array(_))
            && matches!(value, parse::RawArg::Array(_));
        if both_arrays {
            entry.3.extend(nested(value));
            continue;
        }
        let (replaced, winner) = (describe_raw(entry.1), describe_raw(value));
        if replaced != winner {
            out.push(DuplicateKey {
                target: target.clone(),
                path: path.to_string(),
                key: key.to_string(),
                replaced: (replaced, entry.2),
                winner,
                source: Source { line, ..source.clone() },
            });
        }
        *entry = (key, value, line, nested(value));
    }
    for (key, _, _, items) in &merged {
        if !items.is_empty() {
            let path = if path.is_empty() { key.to_string() } else { format!("{path}.{key}") };
            find_duplicate_keys(items, target, &path, source, out);
        }
    }
}

/// An array's items as `(key, value, line)`; empty for anything else.
fn nested(value: &parse::RawArg) -> Vec<KeyDecl<'_>> {
    match value {
        parse::RawArg::Array(items) => {
            items.iter().map(|i| (i.key.as_str(), &i.value, i.line)).collect()
        }
        _ => Vec::new(),
    }
}

/// A short rendering of a declared value, for saying what a duplicate replaced.
fn describe_raw(value: &parse::RawArg) -> String {
    match value {
        parse::RawArg::Object { class, .. } => class.to_string(),
        parse::RawArg::Scalar { text, .. } => format!("\"{text}\""),
        parse::RawArg::Array(items) => format!("an array of {} item(s)", items.len()),
        parse::RawArg::Null => "null".to_string(),
    }
}

impl AreaConfig {
    /// Cheap declaration counts for a work-plan/summary view — the counts
    /// [`export`](Self::export) would produce, without the full clone + multi-key
    /// sort. `plugged_targets` = distinct targets with at least one non-disabled
    /// plugin (matching the CLI's `filter(|p| !p.disabled)` over the export).
    pub(crate) fn summary(&self) -> crate::model::DiSummary {
        let plugin_declarations = self.plugins.values().map(HashMap::len).sum();
        let plugged_targets = self
            .plugins
            .values()
            .filter(|by_name| by_name.values().any(|p| !p.disabled.unwrap_or(false)))
            .count();
        let arguments = self.type_args.values().map(HashMap::len).sum();
        crate::model::DiSummary {
            preferences: self.preferences.len(),
            virtual_types: self.virtual_types.len(),
            plugin_declarations,
            plugged_targets,
            arguments,
        }
    }
}

/// The non-global areas that overlay the global config, in canonical order.
const REAL_AREAS: [Area; 6] = [
    Area::Frontend,
    Area::Adminhtml,
    Area::Crontab,
    Area::WebapiRest,
    Area::WebapiSoap,
    Area::Graphql,
];

struct Job {
    load_order: usize,
    area: Area,
    module: ModuleName,
    path: PathBuf,
    layer: u8,
    /// Whether `PluginListGenerator`'s reader reads this file. Always true for
    /// module and area files; for the `primary` scope it reads a NARROWER glob
    /// than the ObjectManager config does — see [`primary_di_files`].
    feeds_plugin_lists: bool,
}

struct Parsed {
    load_order: usize,
    area: Area,
    module: ModuleName,
    path: PathBuf,
    layer: u8,
    feeds_plugin_lists: bool,
    file: Result<parse::DiFile, String>,
}

pub(crate) fn build(
    etc: &Path,
    modules: &[Module],
    vfs: &Vfs,
    plugin_scope_order: PluginScopeOrder,
    diags: &mut Vec<Diagnostic>,
) -> DiIndex {
    // Enumerate di.xml files: Magento's "primary" config (where the framework-level
    // preferences live, e.g. CommandListInterface → CommandList) merged first, then each
    // module's global `etc/di.xml` plus `etc/<area>/di.xml`. Module load orders are
    // shifted by 1 so every primary file sorts before every module (they all share load
    // order 0; the sort is stable, so their glob order is preserved).
    let mut jobs: Vec<Job> = Vec::new();
    for path in primary_di_files(etc) {
        // The plugin-list reader's primary glob is `{di.xml,*/di.xml}` — the
        // EXACT filename — where the ObjectManager config's is
        // `{*di.xml,*/*di.xml}`. So `app/etc/zz_di.xml` contributes
        // preferences and virtualTypes but no plugins.
        let feeds_plugin_lists =
            path.file_name().and_then(|n| n.to_str()) == Some("di.xml");
        jobs.push(Job {
            load_order: 0,
            area: Area::Global,
            module: ModuleName::new("(primary)"),
            path,
            layer: 0,
            feeds_plugin_lists,
        });
    }
    for m in modules {
        // Magento only loads enabled modules' configuration.
        if !m.enabled {
            continue;
        }
        let global = m.path.join("etc/di.xml");
        if global.is_file() {
            jobs.push(Job {
                load_order: m.load_order + 1,
                area: Area::Global,
                module: m.name.clone(),
                path: global,
                layer: 1,
                feeds_plugin_lists: true,
            });
        }
        for area in REAL_AREAS {
            let p = m.path.join("etc").join(area.dir().unwrap()).join("di.xml");
            if p.is_file() {
                jobs.push(Job {
                    load_order: m.load_order + 1,
                    area,
                    module: m.name.clone(),
                    path: p,
                    layer: 2,
                    feeds_plugin_lists: true,
                });
            }
        }
    }

    // Read + parse all files in parallel (the heavy part: ~900 files of real XML).
    let parsed: Vec<Parsed> = jobs
        .par_iter()
        .map(|j| {
            let file = vfs.read_to_string(&j.path)
                .map_err(|e| format!("reading {}: {e}", j.path.display()))
                .and_then(|text| parse::di_xml(&text));
            Parsed {
                load_order: j.load_order,
                area: j.area,
                module: j.module.clone(),
                path: j.path.clone(),
                layer: j.layer,
                feeds_plugin_lists: j.feeds_plugin_lists,
                file,
            }
        })
        .collect();

    // Surface parse failures once (non-fatal — the rest still merges).
    let mut duplicate_keys = Vec::new();
    for p in &parsed {
        match &p.file {
            Err(e) => {
                diags.push(Diagnostic::warning(format!("parsing {}: {e}", p.path.display()), None));
            }
            Ok(file) => {
                // A plugin name declared twice for the same type *in one file* is an
                // authoring bug: the attributes merge silently and the later one wins.
                // (Across files it's intentional Magento override semantics.)
                let mut seen = std::collections::HashSet::new();
                for (target, rp) in &file.plugins {
                    if !seen.insert((target, &rp.name)) {
                        diags.push(Diagnostic::warning(
                            format!(
                                "duplicate <plugin name=\"{}\"> for {target} in one file — attributes merge, the later declaration wins",
                                rp.name
                            ),
                            Some(Source {
                                module: p.module.clone(),
                                file: p.path.clone(),
                                line: rp.line,
                                area: p.area,
                            }),
                        ));
                    }
                }

                // The same for argument names and array item keys, per target.
                let source =
                    Source { module: p.module.clone(), file: p.path.clone(), line: 0, area: p.area };
                let mut by_target: Vec<(&ClassName, Vec<KeyDecl>)> = Vec::new();
                for (target, name, value, line) in &file.arguments {
                    let entry = match by_target.iter_mut().find(|(t, _)| *t == target) {
                        Some(entry) => entry,
                        None => {
                            by_target.push((target, Vec::new()));
                            by_target.last_mut().unwrap()
                        }
                    };
                    entry.1.push((name.as_str(), value, *line));
                }
                for (target, args) in &by_target {
                    find_duplicate_keys(args, target, "", &source, &mut duplicate_keys);
                }
            }
        }
    }

    let global = merge_area(&parsed, Area::Global, AreaConfig::with_order(plugin_scope_order));
    // Each area's merge (over the global base) and overlay (its own files
    // alone) reads only `parsed` and `global`: independent, so in parallel.
    // Run serially they were most of the index build.
    let merged: Vec<(Area, AreaConfig, AreaConfig)> = REAL_AREAS
        .par_iter()
        .map(|&area| {
            let (full, overlay) = rayon::join(
                || merge_area(&parsed, area, global.clone()),
                || merge_area(&parsed, area, AreaConfig::with_order(plugin_scope_order)),
            );
            (area, full, overlay)
        })
        .collect();
    let mut areas = HashMap::new();
    let mut overlays = HashMap::new();
    for (area, full, overlay) in merged {
        areas.insert(area, full);
        overlays.insert(area, overlay);
    }

    DiIndex { global, areas, overlays, duplicate_keys }
}

/// The primary DI config files, exactly as Magento's bootstrap resolves them
/// (`App\Arguments\FileResolver\Primary`): the glob `{*di.xml,*/*di.xml}` under `app/etc` —
/// any file *ending in* `di.xml` directly in `app/etc/` plus one directory level below —
/// in glob order (top-level matches sorted, then subdirectory matches sorted), so e.g. a
/// project's `app/etc/zz_di.xml` merges after (and can override) `app/etc/di.xml`.
fn primary_di_files(etc: &Path) -> Vec<PathBuf> {
    let entries = |dir: &Path| -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = crate::fsutil::read_dir_entries(dir)
            .into_iter()
            .flatten()
            .map(|e| e.path())
            .collect();
        v.sort();
        v
    };
    let is_di_file = |p: &PathBuf| {
        p.is_file()
            && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with("di.xml"))
    };

    let top = entries(&etc);
    let mut files: Vec<PathBuf> = top.iter().filter(|p| is_di_file(p)).cloned().collect();
    for dir in top.iter().filter(|p| p.is_dir()) {
        files.extend(entries(dir).into_iter().filter(|p| is_di_file(p)));
    }
    files
}

/// Merge every parsed file for `area` into `base`.
///
/// TWO passes, because Magento builds the ObjectManager config and the plugin
/// lists with different readers that disagree about this scope pair:
///
/// 1. everything but plugins, in config-layer order — `primary` first, then
///    modules in load order, so a module overrides `app/etc` (the
///    `OperationPool` behaviour noted in [`merge_file`]);
/// 2. plugins, in [`plugin_read_rank`] order for `base`'s
///    [`PluginScopeOrder`] — which of `primary` and the modules is read first
///    depends on the reader, and the later one wins — and only from the files
///    the plugin-list reader actually reads.
///
/// Both sorts are stable and keyed on load order, so files sharing a load
/// order (all the `primary` ones) keep their glob order.
fn merge_area(parsed: &[Parsed], area: Area, mut base: AreaConfig) -> AreaConfig {
    let mut order: Vec<&Parsed> =
        parsed.iter().filter(|p| p.area == area && p.file.is_ok()).collect();
    order.sort_by_key(|p| p.load_order);
    for p in &order {
        merge_file(&mut base, p);
    }
    order.retain(|p| p.feeds_plugin_lists);
    let scope_order = base.plugin_scope_order;
    order.sort_by_key(|p| (plugin_read_rank(p.layer, scope_order), p.load_order));
    for p in &order {
        merge_file_plugins(&mut base, p);
    }
    base
}

/// Merge a **custom-registered** area's overlay (`etc/<code>/di.xml` of every
/// enabled module) onto `base`, in module load order. `code` is an area name
/// discovered by the caller from `AreaList`'s `areas` argument (Magento's
/// `AreaList::getCodes()`) — the fixed [`Area`] enum can't name it, so overlay
/// files are read directly and tagged with a `Global` placeholder [`Source`]
/// area; the overlay RANK comes from the config layer (2), decoupled from the
/// enum in [`merge_file`]. Pass `base = global.clone()` for the full area
/// config (`<code>.php`) or `base = AreaConfig::default()` for the overlay-only
/// config the compiled plugin lists read.
pub(crate) fn merge_custom_area(modules: &[Module], code: &str, base: AreaConfig) -> AreaConfig {
    let jobs: Vec<Job> = modules
        .iter()
        .filter(|m| m.enabled)
        .filter_map(|m| {
            let path = m.path.join("etc").join(code).join("di.xml");
            path.is_file().then(|| Job {
                load_order: m.load_order + 1,
                area: Area::Global,
                module: m.name.clone(),
                path,
                layer: 2,
                feeds_plugin_lists: true,
            })
        })
        .collect();

    let parsed: Vec<Parsed> = jobs
        .par_iter()
        .map(|j| {
            let file = std::fs::read_to_string(&j.path)
                .map_err(|e| format!("reading {}: {e}", j.path.display()))
                .and_then(|text| parse::di_xml(&text));
            Parsed {
                load_order: j.load_order,
                area: j.area,
                module: j.module.clone(),
                path: j.path.clone(),
                layer: j.layer,
                feeds_plugin_lists: j.feeds_plugin_lists,
                file,
            }
        })
        .collect();

    let mut base = base;
    let mut order: Vec<&Parsed> = parsed.iter().filter(|p| p.file.is_ok()).collect();
    order.sort_by_key(|p| p.load_order);
    for p in &order {
        merge_file(&mut base, p);
    }
    // Every file here is one area's overlay, so the two passes differ only in
    // which fields they touch — but they still have to be two passes, because
    // the plugin merge is a different function.
    for p in &order {
        merge_file_plugins(&mut base, p);
    }
    base
}

/// Convert a parse-level `RawArg` into a `model::ArgValue`, attaching a `Source` to every
/// array item from the file being merged (`p`).
fn to_arg_value(raw: &parse::RawArg, p: &Parsed) -> crate::model::ArgValue {
    use crate::model::{ArgItem, ArgValue, ObjectRef};
    match raw {
        parse::RawArg::Object { class, shared, sort_order } => ArgValue::Object(ObjectRef {
            class: class.clone(),
            shared: *shared,
            sort_order: *sort_order,
        }),
        parse::RawArg::Scalar { xsi_type, text } => {
            ArgValue::Scalar { xsi_type: xsi_type.clone(), text: text.clone() }
        }
        parse::RawArg::Null => ArgValue::Null,
        parse::RawArg::Array(items) => ArgValue::Array(
            items
                .iter()
                .map(|item| ArgItem {
                    key: item.key.clone(),
                    value: to_arg_value(&item.value, p),
                    sort_order: item.sort_order,
                    source: Source {
                        module: p.module.clone(),
                        file: p.path.clone(),
                        line: item.line,
                        area: p.area,
                    },
                })
                .collect(),
        ),
    }
}

fn merge_file(cfg: &mut AreaConfig, p: &Parsed) {
    let file = match &p.file {
        Ok(f) => f,
        Err(_) => return,
    };
    let src = |line: u32| Source {
        module: p.module.clone(),
        file: p.path.clone(),
        line,
        area: p.area,
    };

    for (for_, type_, line) in &file.preferences {
        match cfg.preferences.get_mut(for_) {
            Some(existing) => {
                existing.value = type_.clone();
                existing.source = src(*line);
            }
            None => {
                let decl_order = cfg.next_decl;
                cfg.next_decl += 1;
                cfg.preferences.insert(
                    for_.clone(),
                    Located { value: type_.clone(), source: src(*line), decl_order },
                );
            }
        }
    }
    for name in &file.virtual_type_mentions {
        if !cfg.vtype_positions.contains_key(name) {
            let decl_order = cfg.next_decl;
            cfg.next_decl += 1;
            cfg.vtype_positions.insert(name.clone(), decl_order);
        }
    }
    for name in file
        .virtual_type_mentions
        .iter()
        .map(|c| c.as_str().to_owned())
        .chain(file.type_mentions.iter().cloned())
    {
        let slot = cfg.node_positions.entry(name).or_default();
        let layer = (p.layer as usize).min(2);
        if slot[layer].is_none() {
            slot[layer] = Some(cfg.next_decl);
            cfg.next_decl += 1;
        }
    }
    for (name, type_, line) in &file.virtual_types {
        match cfg.virtual_types.get_mut(name) {
            Some(existing) => {
                existing.value = type_.clone();
                existing.source = src(*line);
            }
            None => {
                let decl_order = cfg.next_decl;
                cfg.next_decl += 1;
                cfg.virtual_types.insert(
                    name.clone(),
                    Located { value: type_.clone(), source: src(*line), decl_order },
                );
            }
        }
    }
    for (name, shared, line) in &file.shared {
        cfg.shared
            .insert(name.clone(), LocatedBool { value: *shared, source: src(*line) });
    }
    for (target, arg_name, raw, line) in &file.arguments {
        let value = to_arg_value(raw, p);
        let by_name = cfg.type_args.entry(target.clone()).or_default();
        match by_name.get_mut(arg_name) {
            // Within one config layer, array arguments merge item-by-item
            // (the layer's files are one XML DOM-merge scope). ACROSS layers
            // (primary -> module global -> area overlay) Magento's
            // Config::extend replaces a same-named argument WHOLESALE — the
            // oracle's OperationPool proves it ('default' from app/etc/di.xml
            // vanishes when a module re-declares 'operations').
            Some(existing) if existing.layer == p.layer => {
                existing.value = existing.value.merged_with(&value);
                existing.source = src(*line);
            }
            Some(existing) => {
                *existing = LocatedArg { value, source: src(*line), layer: p.layer };
            }
            None => {
                by_name.insert(
                    arg_name.clone(),
                    LocatedArg { value, source: src(*line), layer: p.layer },
                );
            }
        }
    }
}

/// Merge one file's `<plugin>` declarations. SEPARATE from [`merge_file`]
/// because the plugin lists read the same scopes in a different order and
/// from a different file set than the ObjectManager config does — see
/// [`plugin_read_rank`] and [`merge_area`].
fn merge_file_plugins(cfg: &mut AreaConfig, p: &Parsed) {
    let Ok(file) = &p.file else { return };
    let src = |line: u32| Source {
        module: p.module.clone(),
        file: p.path.clone(),
        line,
        area: p.area,
    };
    let rank = plugin_read_rank(p.layer, cfg.plugin_scope_order);
    // First-declaration position, stored in `order_key`: global base (0)
    // before area overlay (1). Keyed on the config LAYER, not the `Area`
    // enum: layer 2 is assigned only to `etc/<area>/di.xml` overlays
    // (primary=0, module global=1), so this is identical to
    // `p.area != Global` for the fixed areas — but it also lets a
    // custom-registered area (merged with a Global placeholder tag) rank as
    // an overlay.
    let area_rank = if p.layer >= 2 { 1 } else { 0 };
    let layer = (p.layer as usize).min(2);
    for (target, rp) in &file.plugins {
        let spelled = if rp.target_backslash {
            format!("\\{}", target.as_str())
        } else {
            target.as_str().to_owned()
        };
        let node_pos = cfg
            .node_positions
            .get(&spelled)
            .and_then(|slots| slots[layer])
            .unwrap_or(u32::MAX);
        let by_name = cfg.plugins.entry(target.clone()).or_default();
        match by_name.get_mut(&rp.name) {
            // Attribute-level merge within one spelling of the target in one
            // scope read; a fold (`PluginFold`) across spellings and reads.
            Some(existing) => {
                if rp.class.is_some() && existing.class.is_none() {
                    existing.instance_layer = Some(p.layer);
                }
                if rp.disabled.is_some() && existing.disabled.is_none() {
                    existing.disabled_layer = Some(p.layer);
                }
                // `sortOrder` is NOT an attribute merge across config SCOPES,
                // nor across the two spellings of a type (`X` and `\X`).
                // Magento maps each scope read, and each `<type>` node in it,
                // separately and folds the results with
                // `array_replace_recursive` (`PluginListGenerator::merge`
                // ltrims the type name first). The mapper writes `sortOrder`
                // into every plugin it maps, defaulting to 0
                // (`ObjectManager/Config/Mapper/Dom.php`) — `disabled` and
                // `instance` it writes only when the attribute is present,
                // which is why those two inherit an omission and this one does
                // not. So an area overlay that re-declares a plugin without
                // `sortOrder` OVERWRITES the global value with 0, reordering
                // the chain. Within one node the merge really is XML
                // (`Config/Dom::_mergeAttributes`) and an omission is left
                // alone.
                //
                // "Later" means later in the plugin list's SCOPE READ order
                // (`primary` and module global in `cfg.plugin_scope_order`,
                // then the area), not in config layer order — see
                // [`plugin_read_rank`]. Within a read, the
                // spellings fold in node order: the order each spelling first
                // appears, which is not file order.
                if rank > existing.last_read_rank {
                    existing.base = PluginFold::of(existing.base.take(), &existing.parts);
                    existing.parts.clear();
                }
                existing.last_read_rank = rank;
                let part = match existing
                    .parts
                    .iter_mut()
                    .position(|part| part.target_backslash == rp.target_backslash)
                {
                    Some(i) => &mut existing.parts[i],
                    None => {
                        let at = existing.parts.partition_point(|part| part.node_pos <= node_pos);
                        // A spelling whose node comes before every spelling
                        // seen so far, in the scope read that first declared
                        // the plugin: that node is mapped first, so IT creates
                        // the plugin's key, and the key's place among the
                        // type's plugins follows this declaration, not the
                        // first file's. (A vendor module on `\X` and a project
                        // module disabling the plugin on `X`, where `X`'s node
                        // already came from an earlier module.)
                        if at == 0 && existing.base.is_none() {
                            existing.target_backslash = rp.target_backslash;
                            existing.order_key = (area_rank, p.load_order as u32, rp.line);
                        }
                        existing.parts.insert(
                            at,
                            PluginPart {
                                target_backslash: rp.target_backslash,
                                node_pos,
                                sort_order: None,
                                disabled: None,
                                class: None,
                            },
                        );
                        &mut existing.parts[at]
                    }
                };
                if let Some(s) = rp.sort_order {
                    part.sort_order = Some(s);
                }
                if let Some(d) = rp.disabled {
                    part.disabled = Some(d);
                }
                if let Some(c) = &rp.class {
                    part.class = Some((c.clone(), rp.class_had_backslash));
                }
                let fold = PluginFold::of(existing.base.clone(), &existing.parts)
                    .expect("at least one part");
                existing.sort_order = fold.sort_order;
                existing.disabled = fold.disabled;
                if let Some((c, backslash)) = fold.class {
                    existing.class = Some(c);
                    existing.class_backslash = backslash;
                }
                existing.disabled_before_instance = fold.disabled_first;
                existing.source = src(rp.line);
            }
            None => {
                by_name.insert(
                    rp.name.clone(),
                    LocatedPlugin {
                        class: rp.class.clone(),
                        class_backslash: rp.class_had_backslash,
                        target_backslash: rp.target_backslash,
                        sort_order: rp.sort_order.unwrap_or(0),
                        disabled: rp.disabled,
                        disabled_layer: rp.disabled.map(|_| p.layer),
                        instance_layer: rp.class.as_ref().map(|_| p.layer),
                        last_read_rank: rank,
                        source: src(rp.line),
                        order_key: (area_rank, p.load_order as u32, rp.line),
                        disabled_before_instance: true,
                        base: None,
                        parts: vec![PluginPart {
                            target_backslash: rp.target_backslash,
                            node_pos,
                            sort_order: rp.sort_order,
                            disabled: rp.disabled,
                            class: rp.class.clone().map(|c| (c, rp.class_had_backslash)),
                        }],
                    },
                );
            }
        }
    }
}


#[cfg(test)]
mod export_tests {
    use super::*;

    fn src(line: u32) -> Source {
        Source {
            module: ModuleName::new("Acme_Test"),
            file: PathBuf::from("app/code/Acme/Test/etc/di.xml"),
            line,
            area: Area::Global,
        }
    }

    /// One parsed di.xml at a given config layer, as `build()` would produce.
    fn parsed_at(layer: u8, area: Area, load_order: usize, xml: &str) -> Parsed {
        Parsed {
            load_order,
            area,
            module: ModuleName::new("Acme_Test"),
            path: PathBuf::from(format!("etc/l{layer}/di.xml")),
            layer,
            feeds_plugin_lists: true,
            // Unwrap and re-wrap: a typo in a test fixture's XML must fail the
            // test loudly, not be silently skipped the way `build()` skips it.
            file: Ok(parse::di_xml(xml).expect("fixture xml parses")),
        }
    }

    fn plugin_xml(body: &str) -> String {
        format!(
            r#"<?xml version="1.0"?>
<config>
    <type name="T\Target">
{body}
    </type>
</config>"#
        )
    }

    /// Magento reads each config scope SEPARATELY and folds the results with
    /// `array_replace_recursive`. The mapper
    /// (`ObjectManager/Config/Mapper/Dom.php`) writes `sortOrder` into every
    /// plugin it maps, defaulting to 0 — unlike `disabled` and `instance`,
    /// which it writes only when the attribute is present. So an area overlay
    /// that re-declares a plugin without `sortOrder` does not inherit the
    /// global value, it overwrites it with 0 — and the execution chain
    /// reorders as a result.
    ///
    /// Verified against a real `setup:di:compile`: a global `som_d` at 50 with
    /// a sibling `som_e` at 10, re-declared by `etc/adminhtml/di.xml` with only
    /// a `type`, comes out of Magento as `som_d`(0) then `som_e`(10).
    #[test]
    fn an_area_overlay_omitting_sort_order_resets_it_to_zero() {
        let global = plugin_xml(
            r#"        <plugin name="som_d" type="P\Dee" sortOrder="50"/>
        <plugin name="som_e" type="P\Eee" sortOrder="10"/>"#,
        );
        // Re-declares only the type, with no sortOrder.
        let overlay = plugin_xml(r#"        <plugin name="som_d" type="P\DeeToo"/>"#);

        let parsed = vec![
            parsed_at(1, Area::Global, 0, &global),
            parsed_at(2, Area::Adminhtml, 1, &overlay),
        ];
        // The overlay merges onto the global config, as `build()` does.
        let base = merge_area(&parsed, Area::Global, AreaConfig::default());
        let cfg = merge_area(&parsed, Area::Adminhtml, base);
        let p = &cfg.plugins[&ClassName::new("T\\Target")];

        assert_eq!(
            p["som_d"].sort_order, 0,
            "an overlay omitting sortOrder must reset it to the mapper's \
             default, not inherit the global 50"
        );
        // The type it DID declare still applies, and the untouched sibling
        // keeps its own sortOrder.
        assert_eq!(p["som_d"].class, Some(ClassName::new("P\\DeeToo")));
        assert_eq!(p["som_e"].sort_order, 10);

        // The behavioural consequence: the execution chain reverses.
        assert_eq!(execution_order(p), ["som_d", "som_e"]);

        // The global list is a SEPARATE merge and must be unaffected — the
        // same plugin needs 50 there and 0 here, which is only representable
        // because `build()` merges each area from its own copy of `global`.
        let g = merge_area(&parsed, Area::Global, AreaConfig::default());
        let gp = &g.plugins[&ClassName::new("T\\Target")];
        assert_eq!(gp["som_d"].sort_order, 50);
        assert_eq!(execution_order(gp), ["som_e", "som_d"]);
    }

    /// The plugin lists read module `global` FIRST and `primary` second, so
    /// `app/etc/di.xml` wins the pair outright — the reverse of the
    /// ObjectManager config, which merges primary first so a module can
    /// override it. See [`plugin_read_rank`].
    ///
    /// Verified against a real compile with the primary `<type>` spliced into
    /// `app/etc/di.xml`: primary declaring `type=Early sortOrder=70` beats a
    /// module re-declaring `type=Replaced` with no sortOrder, and Magento
    /// emits `scope_reset(70, Early)`.
    #[test]
    fn primary_beats_module_global_for_plugins_but_not_for_arguments() {
        let primary = plugin_xml(
            r#"        <plugin name="scope_reset" type="P\Early" sortOrder="70"/>
        <plugin name="scope_kept" type="P\Late" sortOrder="80"/>"#,
        );
        let module = plugin_xml(
            r#"        <plugin name="scope_reset" type="P\Replaced"/>
        <plugin name="scope_middle" type="P\Middle" sortOrder="10"/>"#,
        );
        let parsed = vec![
            parsed_at(0, Area::Global, 0, &primary),
            parsed_at(1, Area::Global, 1, &module),
        ];
        let cfg = merge_area(&parsed, Area::Global, AreaConfig::default());
        let p = &cfg.plugins[&ClassName::new("T\\Target")];

        // Primary wins both fields it declared.
        assert_eq!(p["scope_reset"].sort_order, 70);
        assert_eq!(p["scope_reset"].class, Some(ClassName::new("P\\Early")));
        // The module's own plugin and primary's untouched one both survive.
        assert_eq!(p["scope_middle"].sort_order, 10);
        assert_eq!(p["scope_kept"].sort_order, 80);
        assert_eq!(execution_order(p), ["scope_middle", "scope_reset", "scope_kept"]);

        // `order_key` records the first appearance in the READ order, so a
        // plugin declared in both scopes takes its `_data` position from the
        // module read — which is what the emitter's `band()` keys off.
        assert_eq!(p["scope_reset"].order_key.1, 1, "module load order, not primary's 0");
        assert_eq!(p["scope_kept"].order_key.1, 0, "primary-only, so primary's slot");
    }

    /// Primary declaring a plugin the module then re-declares in a LATER read
    /// is the inverse: there is no later read than primary for the
    /// global-scope lists, so nothing resets. But an area overlay still does.
    #[test]
    fn an_area_overlay_still_resets_a_primary_declared_sort_order() {
        let primary = plugin_xml(r#"        <plugin name="pp" type="P\A" sortOrder="70"/>"#);
        let overlay = plugin_xml(r#"        <plugin name="pp" disabled="true"/>"#);
        let parsed = vec![
            parsed_at(0, Area::Global, 0, &primary),
            parsed_at(2, Area::Adminhtml, 1, &overlay),
        ];
        let base = merge_area(&parsed, Area::Global, AreaConfig::default());
        assert_eq!(base.plugins[&ClassName::new("T\\Target")]["pp"].sort_order, 70);
        let cfg = merge_area(&parsed, Area::Adminhtml, base);
        let p = &cfg.plugins[&ClassName::new("T\\Target")];
        assert_eq!(p["pp"].sort_order, 0, "area overlay is read after primary");
        assert_eq!(p["pp"].class, Some(ClassName::new("P\\A")), "instance still inherits");
    }

    /// The other half of the rule: WITHIN one scope the merge is XML
    /// (`Config/Dom::_mergeAttributes`), which only touches attributes the
    /// override actually writes — so there `sortOrder` really is inherited.
    /// Verified on the same install: a global `som_same` at 30 re-declared by
    /// a second module's `etc/di.xml` with only `disabled="true"` keeps 30.
    #[test]
    fn a_same_scope_override_omitting_sort_order_inherits_it() {
        let declare = plugin_xml(r#"        <plugin name="som_d" type="P\Dee" sortOrder="50"/>"#);
        let redeclare = plugin_xml(r#"        <plugin name="som_d" disabled="true"/>"#);
        for layer in [1u8, 2] {
            let area = if layer == 2 { Area::Adminhtml } else { Area::Global };
            let parsed = vec![
                parsed_at(layer, area, 0, &declare),
                parsed_at(layer, area, 1, &redeclare),
            ];
            let cfg = merge_area(&parsed, area, AreaConfig::default());
            let p = &cfg.plugins[&ClassName::new("T\\Target")];
            assert_eq!(
                p["som_d"].sort_order, 50,
                "layer {layer}: two files in ONE scope merge as XML attributes"
            );
            assert_eq!(p["som_d"].disabled, Some(true));
        }
    }

    /// Magento's execution order for one target: `sortOrder` ascending, ties
    /// by declaration order.
    fn execution_order(by_name: &HashMap<String, LocatedPlugin>) -> Vec<&str> {
        let mut items: Vec<(i32, (u8, u32, u32), &str)> = by_name
            .iter()
            .map(|(n, pl)| (pl.sort_order, pl.order_key, n.as_str()))
            .collect();
        items.sort_by_key(|(s, k, _)| (*s, *k));
        items.into_iter().map(|(_, _, n)| n).collect()
    }

    fn located(class: &str, line: u32) -> Located {
        Located {
            value: ClassName::new(class),
            source: src(line),
            decl_order: line,
        }
    }

    #[test]
    fn export_is_sorted_and_complete() {
        let mut config = AreaConfig::default();
        config
            .preferences
            .insert(ClassName::new("Z\\Iface"), located("Z\\Impl", 3));
        config
            .preferences
            .insert(ClassName::new("A\\Iface"), located("A\\Impl", 7));
        config
            .virtual_types
            .insert(ClassName::new("myVirtual"), located("Real\\Base", 9));

        // Three plugins on one target: sort_order wins, declaration order
        // (order_key) breaks the tie — NOT alphabetical by name.
        let mut by_name = HashMap::new();
        by_name.insert(
            "zz_first_declared".to_owned(),
            LocatedPlugin {
                class: Some(ClassName::new("P\\One")),
                sort_order: 10,
                disabled: None,
                disabled_layer: None,
                instance_layer: Some(1),
                last_read_rank: 0,
                class_backslash: false,
                target_backslash: false,
                source: src(1),
                order_key: (0, 1, 1),
                disabled_before_instance: true,
                base: None,
                parts: Vec::new(),
            },
        );
        by_name.insert(
            "aa_later_declared".to_owned(),
            LocatedPlugin {
                class: Some(ClassName::new("P\\Two")),
                sort_order: 10,
                disabled: None,
                disabled_layer: None,
                instance_layer: Some(1),
                last_read_rank: 0,
                class_backslash: false,
                target_backslash: false,
                source: src(2),
                order_key: (0, 2, 2),
                disabled_before_instance: true,
                base: None,
                parts: Vec::new(),
            },
        );
        by_name.insert(
            "runs_first".to_owned(),
            LocatedPlugin {
                class: Some(ClassName::new("P\\Zero")),
                sort_order: 0,
                disabled: Some(true),
                disabled_layer: Some(1),
                instance_layer: Some(1),
                last_read_rank: 0,
                class_backslash: false,
                target_backslash: false,
                source: src(5),
                order_key: (0, 3, 5),
                disabled_before_instance: true,
                base: None,
                parts: Vec::new(),
            },
        );
        config.plugins.insert(ClassName::new("T\\Target"), by_name);

        let export = config.export(Area::Global);

        let prefs: Vec<&str> = export
            .preferences
            .iter()
            .map(|p| p.for_type.as_str())
            .collect();
        assert_eq!(prefs, ["A\\Iface", "Z\\Iface"]);
        assert_eq!(export.preferences[0].prefer, ClassName::new("A\\Impl"));

        assert_eq!(export.virtual_types.len(), 1);
        assert_eq!(export.virtual_types[0].base, ClassName::new("Real\\Base"));

        let plugin_order: Vec<&str> = export.plugins.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            plugin_order,
            ["runs_first", "zz_first_declared", "aa_later_declared"]
        );
        assert!(export.plugins[0].disabled);
        assert_eq!(export.plugins[1].class, Some(ClassName::new("P\\One")));
    }
}
