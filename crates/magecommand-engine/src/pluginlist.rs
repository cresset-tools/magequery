//! The `<scopes>|plugin-list.php` files — Magento's `PluginListGenerator`
//! ported: per scope set, the `[_data, _inherited, _processed]` triple that
//! runtime interception loads. `_data` = merged plugin declarations,
//! `_inherited` = per-type resolved (ancestors folded, sorted) plugin maps,
//! `_processed` = per-method listener chains keyed
//! `{type}_{method}_{prevAroundOrSelf}`.

use std::collections::{HashMap, HashSet};

use magequery_core::{plugin_read_rank, Area, DiExport, Magento, PluginDecl, PluginScopeOrder};

use crate::areaconfig::AREA_CODES;
use crate::definitions::Definitions;
use crate::phpexport::{PhpKey, PhpValue};

const LISTENER_BEFORE: i64 = 1;
const LISTENER_AROUND: i64 = 2;
const LISTENER_AFTER: i64 = 4;

/// One plugin's merged declaration, field order preserved.
#[derive(Clone)]
struct Entry {
    sort_order: i32,
    disabled: Option<bool>,
    instance: Option<String>,
    disabled_before_instance: bool,
}

impl Entry {
    fn from_decl(d: &PluginDecl) -> Entry {
        let disabled_before_instance = d.disabled_before_instance;
        Entry {
            sort_order: d.sort_order,
            disabled: d.disabled_attr,
            instance: d.class.as_ref().map(|c| {
                if d.class_backslash {
                    format!("\\{}", c.as_str())
                } else {
                    c.as_str().to_owned()
                }
            }),
            disabled_before_instance,
        }
    }

    fn render_trimmed(&self) -> PhpValue {
        let mut clone = self.clone();
        clone.instance = clone.instance.map(|i| i.trim_start_matches('\\').to_owned());
        clone.render()
    }

    fn render(&self) -> PhpValue {
        let mut fields = vec![(
            PhpKey::str("sortOrder"),
            PhpValue::Int(self.sort_order as i64),
        )];
        let disabled = self
            .disabled
            .map(|d| (PhpKey::str("disabled"), PhpValue::Bool(d)));
        let instance = self
            .instance
            .as_ref()
            .map(|i| (PhpKey::str("instance"), PhpValue::str(i.clone())));
        if self.disabled_before_instance {
            fields.extend(disabled);
            fields.extend(instance);
        } else {
            fields.extend(instance);
            fields.extend(disabled);
        }
        PhpValue::Array(fields)
    }
}

/// type -> (plugin name -> Entry), both levels in insertion order.
type PluginData = Vec<(String, Vec<(String, Entry)>)>;

/// The scope-read band a declaration belongs to, mirroring the order the
/// plugin list loads scopes: `primary` and the module global files in
/// `order` (see [`PluginScopeOrder`]), THEN the area overlay.
fn band(d: &PluginDecl, order: PluginScopeOrder) -> u8 {
    match (d.decl_layer, d.decl_load_order) {
        (0, 0) => plugin_read_rank(0, order), // primary (load order 0 is reserved for app/etc files)
        (0, _) => plugin_read_rank(1, order), // module global
        _ => 2,                               // area overlay
    }
}

/// The band a global-scope typed virtual type seeds the inheritance in: the
/// read of the layer whose file carries its typed declaration.
fn vtype_band(v: &magequery_core::VirtualTypeDecl, order: PluginScopeOrder) -> u8 {
    if v.source.module.as_str() == "(primary)" {
        plugin_read_rank(0, order)
    } else {
        plugin_read_rank(1, order)
    }
}

fn plugin_data_of(export: &DiExport) -> PluginData {
    // Types appear in per-scope-read document order. A backslash-spelled
    // `<type name="\X">` is a DISTINCT DOM node with its own position; the
    // generator ltrims when merging, appending that node's plugins after the
    // plain node's. So order within a type = subgroups by (band, node
    // position of the SPELLING), plugins within a subgroup by declaration.
    let node_pos: HashMap<&str, &magequery_core::TypeNodePosition> = export
        .node_positions
        .iter()
        .map(|n| (n.name.as_str(), n))
        .collect();
    let order = export.plugin_scope_order;
    let subgroup_key = |d: &PluginDecl| -> (u8, u32) {
        let b = band(d, order);
        let spelled = if d.target_backslash {
            format!("\\{}", d.target.as_str())
        } else {
            d.target.as_str().to_owned()
        };
        let slot = node_pos.get(spelled.as_str()).and_then(|n| match (d.decl_layer, d.decl_load_order) {
            (0, 0) => n.primary,
            (0, _) => n.modules,
            _ => n.overlay,
        });
        (b, slot.unwrap_or(u32::MAX))
    };
    let mut per_type: HashMap<&str, Vec<&PluginDecl>> = HashMap::new();
    for decl in &export.plugins {
        per_type.entry(decl.target.as_str()).or_default().push(decl);
    }
    let mut types: Vec<(&str, Vec<&PluginDecl>)> = per_type.into_iter().collect();
    for (_, decls) in types.iter_mut() {
        decls.sort_by_key(|d| {
            let (b, pos) = subgroup_key(d);
            (b, pos, d.decl_load_order, d.decl_line)
        });
    }
    types.sort_by_key(|(_, decls)| {
        decls
            .iter()
            .map(|d| {
                let (b, pos) = subgroup_key(d);
                (b, pos, d.decl_load_order, d.decl_line)
            })
            .min()
            .unwrap_or((u8::MAX, u32::MAX, u32::MAX, u32::MAX))
    });
    types
        .into_iter()
        .map(|(name, decls)| {
            (
                name.to_owned(),
                decls
                    .into_iter()
                    .map(|d| (d.name.clone(), Entry::from_decl(d)))
                    .collect(),
            )
        })
        .collect()
}

pub struct GeneratedPluginLists {
    pub files: Vec<(String, String)>,
    pub findings: Vec<String>,
}

/// For the Interception operation: seed the plugin inheritance from `seeds`
/// (`getInterceptedClasses`) and return, for EVERY class the walk populates
/// with non-null plugins, its plugin instance classes unioned across scopes.
/// This is the keyset of `getPluginsConfig` — which, because `inheritPlugins`
/// recurses through parents/interfaces, includes concrete ANCESTORS that
/// themselves carry plugins even when they weren't seeds (e.g. the lone
/// `Symfony\…\Command`, or a class implementing `NoninterceptableInterface`
/// that a seed subclasses). Mirrors `getPluginsList` + `mergeAreaPlugins`:
/// each area is a CLEAN `[global]`/`[global, area]` merge (NOT the plugin-list
/// accumulation bug), areas reading the fully-merged `di_export(area)` and
/// global `di_export(Global)`. Disabled plugins are kept — the snapshot
/// includes them, so their target methods still count as intercepted.
pub struct ClassPlugins {
    /// Every plugin instance class applying (disabled included) — used for the
    /// intercepted-method union. A class appears here when the inherit walk
    /// gave it a non-null config: its own plugins, OR an ancestor's disabled
    /// plugins inherited via a cache hit (order-dependent — see `inherit`).
    pub instances: Vec<String>,
}

pub fn plugin_instances_across_scopes(
    magento: &Magento,
    defs: &Definitions,
    seeds: &std::collections::HashSet<String>,
) -> std::collections::HashMap<String, ClassPlugins> {
    let global_export = magento.di_export_ref(Area::Global);
    let global_vtypes: HashMap<String, String> = global_export
        .virtual_types
        .iter()
        .map(|v| (v.name.as_str().to_owned(), v.base.as_str().to_owned()))
        .collect();

    // Each area's inheritance is an INDEPENDENT walk over the same read-only
    // `defs`/`global_vtypes` — its own `Inherit` state, its own export. The
    // order-dependent disabled-plugin quirk lives WITHIN one area's inherit
    // sequence (vtypes, then sorted seeds), never across areas, so the seven
    // areas run in parallel. Determinism is preserved by merging their
    // contributions in the FIXED area order below: the instances Vec then
    // accumulates exactly as the old sequential loop produced it.
    use rayon::prelude::*;
    let per_area: Vec<Vec<(String, Vec<String>)>> = AREA_CODES
        .par_iter()
        .map(|(area, _)| {
            let export = magento.di_export_ref(*area);
            let plugin_data = plugin_data_of(export);
            let mut state = Inherit {
                defs,
                global_vtypes: &global_vtypes,
                plugin_data: &plugin_data,
                plugin_index: plugin_data
                    .iter()
                    .enumerate()
                    .map(|(i, (t, _))| (t.as_str(), i))
                    .collect(),
                inherited: Vec::new(),
                inherited_index: Default::default(),
                processed: Vec::new(),
                processed_index: Default::default(),
                findings: Vec::new(),
                inherited_only: true,
            };
            // `_loadScopedData` inherits the scope's typed virtual types FIRST,
            // then the class definitions (seeds). Inheriting a virtual type
            // populates ITS ancestors too — that is how a concrete class
            // carrying plugins (e.g. one implementing NoninterceptableInterface,
            // never a seed) still lands in the config and gets an interceptor.
            for v in &export.virtual_types {
                state.inherit(v.name.as_str());
            }
            // Seeds are a HashSet — iterate in a STABLE order. This matters only
            // for the disabled-plugin-inheritance quirk (a subclass inherits an
            // ancestor's disabled plugin iff the ancestor is computed first); a
            // deterministic order keeps the output reproducible. We approximate
            // Magento's scan order (`$definedClasses`) with the class name,
            // which puts core `Magento\…` ancestors before third-party
            // subclasses — the relative order that decides the common
            // cross-module case.
            let mut sorted_seeds: Vec<&String> = seeds.iter().collect();
            sorted_seeds.sort_unstable();
            for class in sorted_seeds {
                state.inherit(class);
            }
            // This area's contribution: EVERY populated class (getPluginsConfig's
            // keyset), in `inherited` insertion order, each with its deduped
            // instance list. A populated-but-instance-less key is kept (empty
            // Vec) so the merged keyset matches the sequential version exactly.
            state
                .inherited
                .iter()
                .filter_map(|(key, cfg)| {
                    let cfg = cfg.as_ref()?;
                    let mut instances: Vec<String> = Vec::new();
                    for (_, e) in cfg {
                        if let Some(inst) = &e.instance {
                            let inst = inst.trim_start_matches('\\').to_owned();
                            if !instances.contains(&inst) {
                                instances.push(inst);
                            }
                        }
                    }
                    Some((key.clone(), instances))
                })
                .collect()
        })
        .collect();

    let mut out: std::collections::HashMap<String, ClassPlugins> =
        std::collections::HashMap::new();
    for contrib in per_area {
        for (key, instances) in contrib {
            let entry = out
                .entry(key)
                .or_insert_with(|| ClassPlugins { instances: Vec::new() });
            for inst in instances {
                if !entry.instances.contains(&inst) {
                    entry.instances.push(inst);
                }
            }
        }
    }
    out
}

pub fn generate(magento: &Magento, defs: &Definitions) -> GeneratedPluginLists {
    let global_export = magento.di_export_ref(Area::Global);
    let global_vtypes: HashMap<String, String> = global_export
        .virtual_types
        .iter()
        .map(|v| (v.name.as_str().to_owned(), v.base.as_str().to_owned()))
        .collect();

    let mut files = Vec::new();
    let mut findings = Vec::new();
    for (area, _code) in AREA_CODES {
        // Scope processing: getAllScopes() = [primary, global, areas...], and
        // `global` always gets a pass of its own — `loadScopedVirtualTypes`
        // breaks at the CURRENT scope, so the primary pass reads only primary
        // and leaves global unloaded. The `$scope === 'global'` snapshot into
        // `globalScopePluginData` therefore always fires, before any area runs,
        // whether or not the setup operation strips `primary` first. Every area
        // is reset to that baseline and contributes its own overlay on top,
        // exactly as frontend does.
        let export: &DiExport = match area {
            Area::Global => global_export,
            _ => magento.di_export_ref(area),
        };
        // Scope set + filename: scheme starts ['primary','global']; the
        // current scope moves/appends to the end; the ID sorts them.
        let mut scopes: Vec<&str> = vec!["primary", "global"];
        let area_code = match area {
            Area::Global => "global",
            Area::Frontend => "frontend",
            Area::Adminhtml => "adminhtml",
            Area::Crontab => "crontab",
            Area::WebapiRest => "webapi_rest",
            Area::WebapiSoap => "webapi_soap",
            Area::Graphql => "graphql",
        };
        if area != Area::Global {
            scopes.push(area_code);
        } else {
            // 'global' moves from position 1 to the end — same set.
        }
        let mut sorted = scopes.clone();
        sorted.sort_unstable();
        let filename = format!("{}|plugin-list.php", sorted.join("|"));

        // Seeds: typed virtual types per newly-read layer, in each layer's
        // NODE order (`primary` and the module band in the export's scope
        // order; area files seed their own overlay only).
        let node_pos: HashMap<&str, &magequery_core::TypeNodePosition> = export
            .node_positions
            .iter()
            .map(|n| (n.name.as_str(), n))
            .collect();
        let mut vtype_seeds: Vec<(u8, u32, &str)> = export
            .virtual_types
            .iter()
            .filter(|v| area == Area::Global || v.source.area == area)
            .map(|v| {
                let pos = node_pos.get(v.name.as_str());
                if area != Area::Global {
                    let slot = pos.and_then(|n| n.overlay).unwrap_or(v.decl_order);
                    return (2u8, slot, v.name.as_str());
                }
                // The seed fires in the layer whose doc carries the TYPED
                // declaration; the node position within that layer's doc.
                let typed_primary = v.source.module.as_str() == "(primary)";
                let band = vtype_band(v, export.plugin_scope_order);
                if typed_primary {
                    let slot = pos.and_then(|n| n.primary).unwrap_or(v.decl_order);
                    (band, slot, v.name.as_str())
                } else {
                    let slot = pos.and_then(|n| n.modules).unwrap_or(v.decl_order);
                    (band, slot, v.name.as_str())
                }
            })
            .collect();
        vtype_seeds.sort();

        let plugin_data = plugin_data_of(export);

        let mut state = Inherit {
            defs,
            global_vtypes: &global_vtypes,
            plugin_data: &plugin_data,
            plugin_index: plugin_data
                .iter()
                .enumerate()
                .map(|(i, (t, _))| (t.as_str(), i))
                .collect(),
            inherited: Vec::new(),
            inherited_index: Default::default(),
            processed: Vec::new(),
                processed_index: Default::default(),
            findings: Vec::new(),
            inherited_only: false,
        };
        for (_, _, seed) in &vtype_seeds {
            state.inherit(seed);
        }
        let type_names: Vec<&str> = plugin_data.iter().map(|(t, _)| t.as_str()).collect();
        for name in type_names {
            state.inherit(name);
        }
        // classDefinitions->getClasses() is the RUNTIME definition during
        // compile — it returns []; no third seed group.

        files.push((filename, render_triple(&plugin_data, &state)));
        findings.extend(state.findings);
    }

    // Custom-registered areas (postcode-nl's postcode_eu, …). They come AFTER
    // graphql in getAllScopes, and like every other area they are reset to the
    // global baseline and contribute their own overlay on top. Seeds stay the
    // OVERLAY's virtual types at slot 2 — only the newly read scope seeds — so
    // the overlay export is kept for seeding while the plugin data is built
    // from the merge.
    for code in crate::areaconfig::custom_area_codes(magento) {
        let export = magento.di_export_custom_area_overlay(&code);
        let merged = magento.di_export_custom_area(&code);
        let scopes: Vec<&str> = vec!["primary", "global", code.as_str()];
        let mut sorted = scopes.clone();
        sorted.sort_unstable();
        let filename = format!("{}|plugin-list.php", sorted.join("|"));

        let node_pos: HashMap<&str, &magequery_core::TypeNodePosition> =
            export.node_positions.iter().map(|n| (n.name.as_str(), n)).collect();
        let mut vtype_seeds: Vec<(u8, u32, &str)> = export
            .virtual_types
            .iter()
            .map(|v| {
                let slot =
                    node_pos.get(v.name.as_str()).and_then(|n| n.overlay).unwrap_or(v.decl_order);
                (2u8, slot, v.name.as_str())
            })
            .collect();
        vtype_seeds.sort();

        let plugin_data = plugin_data_of(&merged);
        let mut state = Inherit {
            defs,
            global_vtypes: &global_vtypes,
            plugin_data: &plugin_data,
            plugin_index: plugin_data
                .iter()
                .enumerate()
                .map(|(i, (t, _))| (t.as_str(), i))
                .collect(),
            inherited: Vec::new(),
            inherited_index: Default::default(),
            processed: Vec::new(),
                processed_index: Default::default(),
            findings: Vec::new(),
            inherited_only: false,
        };
        for (_, _, seed) in &vtype_seeds {
            state.inherit(seed);
        }
        let type_names: Vec<&str> = plugin_data.iter().map(|(t, _)| t.as_str()).collect();
        for name in type_names {
            state.inherit(name);
        }
        files.push((filename, render_triple(&plugin_data, &state)));
        findings.extend(state.findings);
    }

    GeneratedPluginLists { files, findings }
}

/// The GLOBAL-scope listener chains, flattened for the fused-interceptor
/// renderer. `nodes` maps `{type}_{method}_{prev}` → (before names, around name,
/// after names) — the same `_processed` structure the plugin-list file encodes.
/// `instances` maps a type to its enabled plugins (name → resolved instance
/// FQCN, no leading backslash), in sort order.
pub struct GlobalChains {
    pub nodes: HashMap<String, (Vec<String>, Option<String>, Vec<String>)>,
    pub instances: HashMap<String, Vec<(String, String)>>,
}

/// Per-scope resolved chains for the fused renderer. `global` drives the `switch`
/// `default` branch (and the CLI/`primary` scope, which merges to the same set);
/// `areas` are the six real areas, each merged over global — a `case` is emitted
/// only where an area's chain differs from `global`.
pub struct ScopeChains {
    pub global: GlobalChains,
    pub areas: Vec<(&'static str, GlobalChains)>,
}

/// Compute the per-scope chains fused needs: the global (base) chains plus each
/// real area's merged chains. `intercepted` are the plan's intercepted classes —
/// they must be inherited so a class that only INHERITS plugins (e.g. a console
/// command inheriting a plugin on the Symfony `run` base) still has a resolved
/// per-method chain.
pub fn scope_chains(magento: &Magento, defs: &Definitions, intercepted: &[String]) -> ScopeChains {
    // Seven independent passes over read-only inputs (the global scope and
    // each area): run them at once. They dominated a fused compile of a large
    // store, serially ~3.5s each.
    use rayon::prelude::*;
    let areas = [
        ("frontend", Area::Frontend),
        ("adminhtml", Area::Adminhtml),
        ("crontab", Area::Crontab),
        ("webapi_rest", Area::WebapiRest),
        ("webapi_soap", Area::WebapiSoap),
        ("graphql", Area::Graphql),
    ];
    let (global, areas) = rayon::join(
        || plugin_chains(magento, defs, Area::Global, intercepted),
        || {
            areas
                .into_par_iter()
                .map(|(name, area)| (name, plugin_chains(magento, defs, area, intercepted)))
                .collect::<Vec<_>>()
        },
    );
    ScopeChains { global, areas: areas.into_iter().collect() }
}

/// Run the global-scope inherit/process pass (mirroring `generate`'s Global
/// iteration) and expose the resolved per-method chains for the fused renderer.
pub fn global_plugin_chains(magento: &Magento, defs: &Definitions) -> GlobalChains {
    plugin_chains(magento, defs, Area::Global, &[])
}

/// Like [`global_plugin_chains`] but for an arbitrary scope: runs the inherit/
/// process pass over that area's merged DI export (global overlaid by the area).
/// `extra` classes are inherited after the declared-plugin types so
/// inherit-only intercepted classes get a chain.
pub fn plugin_chains(
    magento: &Magento,
    defs: &Definitions,
    area: Area,
    extra: &[String],
) -> GlobalChains {
    let global_export = magento.di_export_ref(area);
    let global_vtypes: HashMap<String, String> = global_export
        .virtual_types
        .iter()
        .map(|v| (v.name.as_str().to_owned(), v.base.as_str().to_owned()))
        .collect();
    let node_pos: HashMap<&str, &magequery_core::TypeNodePosition> =
        global_export.node_positions.iter().map(|n| (n.name.as_str(), n)).collect();
    let mut vtype_seeds: Vec<(u8, u32, &str)> = global_export
        .virtual_types
        .iter()
        .map(|v| {
            let pos = node_pos.get(v.name.as_str());
            let band = vtype_band(v, global_export.plugin_scope_order);
            if v.source.module.as_str() == "(primary)" {
                (band, pos.and_then(|n| n.primary).unwrap_or(v.decl_order), v.name.as_str())
            } else {
                (band, pos.and_then(|n| n.modules).unwrap_or(v.decl_order), v.name.as_str())
            }
        })
        .collect();
    vtype_seeds.sort();

    let plugin_data = plugin_data_of(&global_export);
    let mut state = Inherit {
        defs,
        global_vtypes: &global_vtypes,
        plugin_data: &plugin_data,
        plugin_index: plugin_data.iter().enumerate().map(|(i, (t, _))| (t.as_str(), i)).collect(),
        inherited: Vec::new(),
        inherited_index: Default::default(),
        processed: Vec::new(),
                processed_index: Default::default(),
        findings: Vec::new(),
            inherited_only: false,
    };
    for (_, _, seed) in &vtype_seeds {
        state.inherit(seed);
    }
    let type_names: Vec<String> = plugin_data.iter().map(|(t, _)| t.clone()).collect();
    for name in &type_names {
        state.inherit(name);
    }
    // Inherit-only intercepted classes (sorted for determinism): a class with no
    // OWN plugins but a plugin on an ancestor still needs its resolved chain.
    let mut extra_sorted: Vec<&String> = extra.iter().collect();
    extra_sorted.sort();
    for name in extra_sorted {
        state.inherit(name.trim_start_matches('\\'));
    }

    // The walk is over: take its strings instead of copying them.
    let Inherit { processed, inherited, .. } = state;
    let mut nodes = HashMap::with_capacity(processed.len());
    for (key, listeners) in processed {
        let mut before = Vec::new();
        let mut around = None;
        let mut after = Vec::new();
        for (l, v) in listeners {
            match (l, v) {
                (LISTENER_BEFORE, ProcessedValue::List(names)) => before = names,
                (LISTENER_AROUND, ProcessedValue::Around(name)) => around = Some(name),
                (LISTENER_AFTER, ProcessedValue::List(names)) => after = names,
                _ => {}
            }
        }
        nodes.insert(key, (before, around, after));
    }
    let mut instances = HashMap::new();
    for (t, v) in &inherited {
        if let Some(plugins) = v {
            let list: Vec<(String, String)> = plugins
                .iter()
                .filter(|(_, e)| e.disabled != Some(true))
                .filter_map(|(n, e)| {
                    e.instance
                        .as_ref()
                        .map(|i| (n.clone(), chase(&global_vtypes, i.trim_start_matches('\\'))))
                })
                .collect();
            instances.insert(t.clone(), list);
        }
    }
    GlobalChains { nodes, instances }
}

struct Inherit<'a> {
    defs: &'a Definitions,
    global_vtypes: &'a HashMap<String, String>,
    plugin_data: &'a PluginData,
    plugin_index: rustc_hash::FxHashMap<&'a str, usize>,
    /// type -> None (no plugins) | sorted plugin map — insertion ordered.
    inherited: Vec<(String, Option<Vec<(String, Entry)>>)>,
    inherited_index: rustc_hash::FxHashMap<String, usize>,
    /// `{type}_{method}_{prev}` -> (listener -> value), insertion ordered.
    processed: Vec<(String, Vec<(i64, ProcessedValue)>)>,
    processed_index: rustc_hash::FxHashMap<String, usize>,
    findings: Vec<String>,
    /// Leave `processed` (and the findings `process` reports) empty: for a walk
    /// whose caller reads `inherited` only. `process` reads nothing `inherit`
    /// writes and writes nothing `inherit` reads, so `inherited` is the same.
    inherited_only: bool,
}

enum ProcessedValue {
    Around(String),
    List(Vec<String>),
}

impl Inherit<'_> {
    fn inherit(&mut self, type_name: &str) -> Option<Vec<(String, Entry)>> {
        // Canonical case, exactly as `interception::has_plugins` does. PHP
        // class names are case-insensitive, so source may spell a built-in any
        // way it likes (`implements \arrayaccess, \ITERATOR`), and reflection
        // hands the real compiler back the engine's own spelling. Keying on the
        // use-site spelling instead leaked `arrayaccess` and `ITERATOR` into the
        // plugin-list files as keys of their own, and — because
        // `internal_relations` is a case-sensitive lookup — lost the built-in's
        // ancestors with them, dropping `Traversable`. Verified against a real
        // compile: these three lines were the only divergence left in
        // `global|primary|plugin-list.php`.
        let trimmed = type_name.trim_start_matches('\\');
        let key = self.defs.canonical_case(trimmed).unwrap_or(trimmed).to_owned();
        // A type stored WITHOUT plugins is not cached: Magento's guard is
        // `!isset($inherited[$type])` and a plugin-less type is stored as
        // `null`, which `isset` reports as unset. So it is computed again each
        // time it is reached, and once an ancestor has meanwhile been cached
        // with a disabled plugin, the second pass inherits it. PHP overwrites
        // the existing key, so the entry keeps its original position.
        let mut recompute_at = None;
        if let Some(&i) = self.inherited_index.get(&key) {
            if i == usize::MAX {
                return None; // cycle guard (Magento would recurse forever; none exist)
            }
            if let Some(stored) = &self.inherited[i].1 {
                // CACHE HIT. Magento's `inheritPlugins` returns `$inherited[$type]`
                // verbatim here — the STORED list, which KEEPS disabled entries.
                // Only the FIRST-computation return path (below) strips disabled.
                // So a class whose ancestor was already computed inherits that
                // ancestor's disabled plugins into its own config; their target
                // methods still generate (passthrough) interceptor wrappers. This
                // is order-dependent, faithful to Magento: whether a subclass gets
                // an ancestor's disabled plugin turns on which was processed first
                // (seed order below is sorted to make it deterministic).
                return Some(stored.clone());
            }
            recompute_at = Some(i);
        }
        self.inherited_index.insert(key.clone(), usize::MAX);

        let real = chase(self.global_vtypes, &key);
        let mut plugins: Vec<(String, Entry)> = Vec::new();
        if real != key {
            if let Some(inherited) = self.inherit(&real) {
                plugins = inherited;
            }
        } else if let Some(record) = self.defs.get(&key) {
            if record.meta.kind == magecommand_php::ClassKind::Class {
                for relation in self.defs.relations_of(&key).iter() {
                    if let Some(relation_plugins) = self.inherit(relation) {
                        replace_recursive_plugins(&mut plugins, relation_plugins);
                    }
                }
            }
        } else if let Some(relations) = crate::interception::internal_relations(&key) {
            for relation in relations {
                if let Some(relation_plugins) = self.inherit(relation) {
                    replace_recursive_plugins(&mut plugins, relation_plugins);
                }
            }
        }
        if let Some(&i) = self.plugin_index.get(key.as_str()) {
            replace_recursive_plugins(&mut plugins, self.plugin_data[i].1.clone());
        }

        let value = if plugins.is_empty() {
            None
        } else {
            // filterPlugins: entries without an instance are dropped.
            plugins.retain(|(_, e)| e.instance.is_some());
            // Stable sort by sortOrder.
            plugins.sort_by_key(|(_, e)| e.sort_order);
            if !self.inherited_only {
                self.process(&key, &plugins);
            }
            Some(plugins)
        };
        let index = self.inherited.len();
        // Store the FULL list (disabled kept) — this is `_inherited`, what the
        // plugin-list file renders and what the interception SET reads. But on
        // THIS first-computation path RETURN the enabled-only list: Magento's
        // `inheritPlugins` returns `$plugins` after unsetting disabled entries.
        // So a child computed DURING its parent's first computation misses the
        // parent's disabled plugins; a child computed after the parent already
        // cached gets them (the cache-hit path above). Order decides.
        let ret = enabled_only(value.as_deref());
        match recompute_at {
            Some(i) => {
                self.inherited[i].1 = value;
                self.inherited_index.insert(key, i);
            }
            None => {
                self.inherited.push((key.clone(), value));
                self.inherited_index.insert(key, index);
            }
        }
        ret
    }

    fn process(&mut self, type_name: &str, plugins: &[(String, Entry)]) {
        let mut last_per_method: HashMap<String, String> = HashMap::new();
        for (plugin_name, entry) in plugins {
            if entry.disabled == Some(true) {
                continue;
            }
            let Some(instance) = &entry.instance else { continue };
            let plugin_type = chase(self.global_vtypes, instance.trim_start_matches('\\'));
            if self.defs.get(&plugin_type).is_none() {
                self.findings
                    .push(format!("plugin class {plugin_type} not in the class universe"));
                continue;
            }
            // getMethodList: bits OR'd per TARGET method (map insertion at
            // the first prefix-method seen), then per target the checks run
            // in fixed AROUND, BEFORE, AFTER order.
            let mut method_bits: Vec<(String, i64)> = Vec::new();
            for method in self.defs.public_methods(&plugin_type).iter() {
                let prefix = &method[..method.len().min(5)];
                let (listener, cut) = match prefix {
                    "befor" => (LISTENER_BEFORE, 6),
                    "aroun" => (LISTENER_AROUND, 6),
                    "after" => (LISTENER_AFTER, 5),
                    _ => continue,
                };
                if method.len() < cut {
                    continue;
                }
                let target = lcfirst(&method[cut..]);
                match method_bits.iter_mut().find(|(t, _)| *t == target) {
                    Some((_, bits)) => *bits |= listener,
                    None => method_bits.push((target, listener)),
                }
            }
            for (target, bits) in method_bits {
                let current = last_per_method
                    .get(&target)
                    .cloned()
                    .unwrap_or_else(|| "__self".to_owned());
                let key = format!("{type_name}_{target}_{current}");
                let at = match self.processed_index.get(&key) {
                    Some(&i) => i,
                    None => {
                        self.processed.push((key.clone(), Vec::new()));
                        self.processed_index.insert(key.clone(), self.processed.len() - 1);
                        self.processed.len() - 1
                    }
                };
                let slot = &mut self.processed[at].1;
                if bits & LISTENER_AROUND != 0 {
                    match slot.iter_mut().find(|(l, _)| *l == LISTENER_AROUND) {
                        Some((_, v)) => *v = ProcessedValue::Around(plugin_name.clone()),
                        None => slot.push((
                            LISTENER_AROUND,
                            ProcessedValue::Around(plugin_name.clone()),
                        )),
                    }
                    last_per_method.insert(target.clone(), plugin_name.clone());
                }
                for l in [LISTENER_BEFORE, LISTENER_AFTER] {
                    if bits & l == 0 {
                        continue;
                    }
                    match slot.iter_mut().find(|(sl, _)| *sl == l) {
                        Some((_, ProcessedValue::List(list))) => list.push(plugin_name.clone()),
                        Some((_, v)) => *v = ProcessedValue::List(vec![plugin_name.clone()]),
                        None => slot.push((l, ProcessedValue::List(vec![plugin_name.clone()]))),
                    }
                }
            }
        }
    }
}

/// The child-inheritance view of a stored plugin config: disabled entries
/// removed (Magento's `inheritPlugins` returns `$plugins` after unsetting
/// them). An empty result is `None`, matching PHP's falsy `if ($plugins)`
/// check that skips the parent merge.
fn enabled_only(stored: Option<&[(String, Entry)]>) -> Option<Vec<(String, Entry)>> {
    let stored = stored?;
    let filtered: Vec<(String, Entry)> = stored
        .iter()
        .filter(|(_, e)| e.disabled != Some(true))
        .cloned()
        .collect();
    if filtered.is_empty() {
        None
    } else {
        Some(filtered)
    }
}

fn chase(map: &HashMap<String, String>, name: &str) -> String {
    let mut current = name;
    let mut seen = HashSet::new();
    while let Some(next) = map.get(current) {
        if !seen.insert(next.as_str()) {
            break;
        }
        current = next;
    }
    current.to_owned()
}

fn lcfirst(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_ascii_lowercase().to_string() + chars.as_str(),
        None => String::new(),
    }
}

/// array_replace_recursive over plugin maps: same name -> field-level merge
/// keeping the base entry's field order; new names append.
fn replace_recursive_plugins(base: &mut Vec<(String, Entry)>, over: Vec<(String, Entry)>) {
    for (name, entry) in over {
        match base.iter_mut().find(|(n, _)| *n == name) {
            Some((_, existing)) => {
                existing.sort_order = entry.sort_order;
                if entry.disabled.is_some() {
                    if existing.disabled.is_none() {
                        // A newly-appearing key appends AFTER existing ones.
                        existing.disabled_before_instance = existing.instance.is_none();
                    }
                    existing.disabled = entry.disabled;
                }
                if entry.instance.is_some() {
                    if existing.instance.is_none() && existing.disabled.is_some() {
                        existing.disabled_before_instance = true;
                    }
                    existing.instance = entry.instance;
                }
            }
            None => base.push((name, entry)),
        }
    }
}

fn render_triple(plugin_data: &PluginData, state: &Inherit) -> String {
    crate::phpexport::to_php_file(&triple_value(plugin_data, state))
}

/// `[_data, _inherited, _processed]` as the PHP array PluginList holds.
fn triple_value(plugin_data: &PluginData, state: &Inherit) -> PhpValue {
    let data_value = PhpValue::Array(
        plugin_data
            .iter()
            .map(|(t, plugins)| {
                (
                    PhpKey::str(t.clone()),
                    PhpValue::Array(
                        plugins
                            .iter()
                            .map(|(n, e)| (PhpKey::str(n.clone()), e.render()))
                            .collect(),
                    ),
                )
            })
            .collect(),
    );
    let inherited_value = PhpValue::Array(
        state
            .inherited
            .iter()
            .map(|(t, v)| {
                let value = match v {
                    None => PhpValue::Null,
                    Some(plugins) => PhpValue::Array(
                        plugins
                            .iter()
                            .map(|(n, e)| (PhpKey::str(n.clone()), e.render_trimmed()))
                            .collect(),
                    ),
                };
                (PhpKey::str(t.clone()), value)
            })
            .collect(),
    );
    let processed_value = PhpValue::Array(
        state
            .processed
            .iter()
            .map(|(k, listeners)| {
                (
                    PhpKey::str(k.clone()),
                    PhpValue::Array(
                        listeners
                            .iter()
                            .map(|(l, v)| {
                                let value = match v {
                                    ProcessedValue::Around(name) => PhpValue::str(name.clone()),
                                    ProcessedValue::List(names) => PhpValue::Array(
                                        names
                                            .iter()
                                            .enumerate()
                                            .map(|(i, n)| {
                                                (PhpKey::Int(i as i64), PhpValue::str(n.clone()))
                                            })
                                            .collect(),
                                    ),
                                };
                                (PhpKey::Int(*l), value)
                            })
                            .collect(),
                    ),
                )
            })
            .collect(),
    );
    PhpValue::Array(vec![
        (PhpKey::Int(0), data_value),
        (PhpKey::Int(1), inherited_value),
        (PhpKey::Int(2), processed_value),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::definitions::ClassRecord;
    use std::path::PathBuf;

    fn record(src: &str) -> (String, ClassRecord) {
        let meta = magecommand_php::parse_file(src.as_bytes())
            .declarations
            .into_iter()
            .next()
            .expect("one declaration");
        (meta.fqcn.clone(), ClassRecord { meta, file: PathBuf::new() })
    }

    fn defs(records: impl IntoIterator<Item = (String, ClassRecord)>) -> Definitions {
        Definitions::from_records(records)
    }

    fn entry(instance: &str, disabled: bool) -> Entry {
        Entry {
            sort_order: 0,
            disabled: disabled.then_some(true),
            instance: Some(instance.to_owned()),
            disabled_before_instance: true,
        }
    }

    fn state<'a>(
        defs: &'a Definitions,
        vtypes: &'a HashMap<String, String>,
        plugin_data: &'a PluginData,
    ) -> Inherit<'a> {
        Inherit {
            defs,
            global_vtypes: vtypes,
            plugin_data,
            plugin_index: plugin_data
                .iter()
                .enumerate()
                .map(|(i, (t, _))| (t.as_str(), i))
                .collect(),
            inherited: Vec::new(),
            inherited_index: Default::default(),
            processed: Vec::new(),
                processed_index: Default::default(),
            findings: Vec::new(),
            inherited_only: false,
        }
    }

    fn derived_plugin_names<'a>(s: &'a Inherit) -> Vec<&'a str> {
        s.inherited
            .iter()
            .find(|(k, _)| k.as_str() == "Derived")
            .and_then(|(_, v)| v.as_ref())
            .expect("Derived has a config")
            .iter()
            .map(|(n, _)| n.as_str())
            .collect()
    }

    /// The order-dependent disabled-plugin inheritance quirk, ported faithfully
    /// (validated byte-exact on the oracle synthetic Acme_PluginDisable): Base
    /// carries a DISABLED plugin, Derived a subclass with an enabled one.
    /// Magento's `inheritPlugins` returns the with-disabled `$inherited[$type]`
    /// on a CACHE HIT but the enabled-only `$plugins` on first computation. So
    /// when Base is computed FIRST, Derived cache-hits Base and inherits its
    /// disabled plugin (whose target method still gets a passthrough
    /// interceptor). Computed the other way round, Derived misses it.
    #[test]
    fn subclass_inherits_ancestors_disabled_plugin_only_when_ancestor_computed_first() {
        let defs = defs([
            record("<?php class Base { public function gamma() {} public function delta() {} }"),
            record("<?php class Derived extends Base {}"),
        ]);
        let vtypes = HashMap::new();
        let plugin_data: PluginData = vec![
            ("Base".to_owned(), vec![("base_gamma".to_owned(), entry("BasePlugin", true))]),
            ("Derived".to_owned(), vec![("derived_delta".to_owned(), entry("DerivedPlugin", false))]),
        ];

        // Ancestor FIRST: Derived cache-hits Base -> inherits the disabled plugin.
        let mut s = state(&defs, &vtypes, &plugin_data);
        s.inherit("Base");
        s.inherit("Derived");
        let names = derived_plugin_names(&s);
        assert!(names.contains(&"base_gamma"), "cache hit inherits disabled plugin: {names:?}");
        assert!(names.contains(&"derived_delta"));

        // Descendant FIRST: Derived's own recursion first-computes Base, whose
        // return strips disabled -> Derived does NOT inherit it.
        let mut s = state(&defs, &vtypes, &plugin_data);
        s.inherit("Derived");
        s.inherit("Base");
        let names = derived_plugin_names(&s);
        assert!(!names.contains(&"base_gamma"), "first-computation strips disabled: {names:?}");
        assert!(names.contains(&"derived_delta"));
    }

    /// A type computed WITHOUT plugins is stored as `null`, and Magento's
    /// `!isset($inherited[$type])` guard treats that as uncached. Mid is first
    /// reached while Base is being computed for the first time, so it inherits
    /// nothing and is stored null. When it is reached again, Base is cached
    /// (with its disabled plugin), so the recomputation inherits it — and the
    /// entry keeps its original position, as a PHP key overwrite does.
    #[test]
    fn plugin_less_type_is_recomputed_once_its_ancestor_is_cached() {
        let defs = defs([
            record("<?php class Base { public function gamma() {} }"),
            record("<?php class Mid extends Base {}"),
        ]);
        let vtypes = HashMap::new();
        let plugin_data: PluginData =
            vec![("Base".to_owned(), vec![("base_gamma".to_owned(), entry("BasePlugin", true))])];

        let mut s = state(&defs, &vtypes, &plugin_data);
        s.inherit("Mid");
        let mid_at = |s: &Inherit| s.inherited.iter().position(|(k, _)| k == "Mid").unwrap();
        let first = mid_at(&s);
        assert!(s.inherited[first].1.is_none(), "first pass: Base's disabled plugin is stripped");

        s.inherit("Mid");
        assert_eq!(mid_at(&s), first, "recomputed in place");
        let names: Vec<&str> = s.inherited[first]
            .1
            .as_ref()
            .expect("second pass inherits from the cached Base")
            .iter()
            .map(|(n, _)| n.as_str())
            .collect();
        assert_eq!(names, ["base_gamma"]);
    }

}

// ---- runtime plugin lists (creatuity's AreasPluginList) --------------------

/// One scope's runtime `PluginList` state, as creatuity's `CompiledPluginList`
/// leaves it after `getNext` was asked about a set of subjects: the
/// `_processed` chains (`{type}_{method}_{prev}` → before names, around name,
/// after names) and, per inherited type, its `_inherited` plugin map as
/// `(name, instance)` — the instance trimmed of its leading backslash but NOT
/// resolved through virtual types (`CompiledPluginList::getPluginType` reads
/// `_inherited[$type][$code]['instance']` verbatim). Disabled entries are kept,
/// as `_inherited` keeps them.
pub struct RuntimeChains {
    pub nodes: HashMap<String, (Vec<String>, Option<String>, Vec<String>)>,
    pub instances: HashMap<String, Vec<(String, String)>>,
}

/// Which configuration a runtime scope reads.
#[derive(Clone, Debug)]
pub enum RuntimeScope {
    /// `primary` (and its clone `global`): global module di.xml, then
    /// app/etc/di.xml.
    Global,
    /// A fixed area: the global data with the area's overlay merged on top.
    Area(Area),
    /// A custom-registered area (an `AreaList` entry outside the fixed set).
    Custom(String),
}

/// The seeds of a runtime `_loadScopedData`: the typed virtual types of the
/// newly read scopes, in each read layer's node order (as `generate` seeds them).
fn runtime_seeds<'e>(scope: &RuntimeScope, seed_export: &'e DiExport, area_filter: Option<Area>) -> Vec<&'e str> {
    let node_pos: HashMap<&str, &magequery_core::TypeNodePosition> =
        seed_export.node_positions.iter().map(|n| (n.name.as_str(), n)).collect();
    let mut vtype_seeds: Vec<(u8, u32, &str)> = seed_export
        .virtual_types
        .iter()
        .filter(|v| area_filter.is_none_or(|a| v.source.area == a))
        .map(|v| {
            let pos = node_pos.get(v.name.as_str());
            match scope {
                RuntimeScope::Global => {
                    let band = vtype_band(v, seed_export.plugin_scope_order);
                    if v.source.module.as_str() == "(primary)" {
                        (band, pos.and_then(|n| n.primary).unwrap_or(v.decl_order), v.name.as_str())
                    } else {
                        (band, pos.and_then(|n| n.modules).unwrap_or(v.decl_order), v.name.as_str())
                    }
                }
                _ => (2u8, pos.and_then(|n| n.overlay).unwrap_or(v.decl_order), v.name.as_str()),
            }
        })
        .collect();
    vtype_seeds.sort();
    vtype_seeds.into_iter().map(|(_, _, name)| name).collect()
}

/// The `global|primary|plugin-list` cache entry a developer-mode boot saves on
/// a cold cache: `PluginList::_loadScopedData` for the `primary` scope reads
/// `[global, primary]`, inherits their typed virtual types and
/// `getClassDefinitions()` (the runtime definitions: none), and saves
/// `serialize([_data, _inherited, _processed])` before any subject is asked
/// for. The classes the walk reads (the seeds' real types, every plugin class)
/// are loaded into `defs` first; one that cannot be is an `Err`, for PHP to
/// build the entry itself.
pub fn runtime_primary_plugin_list(magento: &Magento, defs: &mut Definitions) -> Result<String, String> {
    let export = magento.di_export_ref(Area::Global);
    let global_vtypes: HashMap<String, String> =
        export.virtual_types.iter().map(|v| (v.name.as_str().to_owned(), v.base.as_str().to_owned())).collect();
    let seeds = runtime_seeds(&RuntimeScope::Global, export, None);
    let plugin_data = plugin_data_of(export);

    let mut wanted: Vec<String> = seeds.iter().map(|s| chase(&global_vtypes, s)).collect();
    wanted.extend(plugin_data.iter().flat_map(|(t, plugins)| {
        let t = chase(&global_vtypes, t.trim_start_matches('\\'));
        std::iter::once(t).chain(plugins.iter().filter_map(|(_, e)| {
            e.instance.as_deref().map(|i| chase(&global_vtypes, i.trim_start_matches('\\')))
        }))
    }));
    wanted.retain(|c| defs.get(c).is_none());
    wanted.sort();
    wanted.dedup();
    defs.load_classes(magento, magento.root(), wanted);

    let mut state = Inherit {
        defs,
        global_vtypes: &global_vtypes,
        plugin_data: &plugin_data,
        plugin_index: plugin_data.iter().enumerate().map(|(i, (t, _))| (t.as_str(), i)).collect(),
        inherited: Vec::new(),
        inherited_index: Default::default(),
        processed: Vec::new(),
        processed_index: Default::default(),
        findings: Vec::new(),
        inherited_only: false,
    };
    for seed in &seeds {
        state.inherit(seed);
    }
    if let Some(first) = state.findings.first() {
        return Err(first.clone());
    }
    crate::phpexport::to_serialized(&triple_value(&plugin_data, &state))
        .ok_or_else(|| "a value serialize() is not reproduced for".to_owned())
}

/// `PluginList::_loadScopedData` for one scope, the way creatuity's
/// `AreasPluginList` drives it, followed by `getNext` for every subject in
/// `subjects` order (each `getNext` inherits its type on first sight).
///
/// The `primary` list loads `[global, primary]` and inherits their typed
/// virtual types. Every area list is a CLONE of that loaded list whose next
/// `_loadScopedData` reads the area on top of the global data and RESETS
/// `_inherited`/`_processed`, so it inherits only the area's own virtual types
/// before the subjects. Unlike `PluginListGenerator::write`, nothing inherits
/// every configured type: the runtime walk is lazy, so which ancestors are
/// cached when a subject is reached depends only on the seeds and the
/// subjects before it.
pub fn runtime_chains(
    magento: &Magento,
    defs: &Definitions,
    scope: &RuntimeScope,
    subjects: &[String],
) -> RuntimeChains {
    let global_export = magento.di_export_ref(Area::Global);
    let global_vtypes: HashMap<String, String> = global_export
        .virtual_types
        .iter()
        .map(|v| (v.name.as_str().to_owned(), v.base.as_str().to_owned()))
        .collect();

    let owned_merged;
    let owned_overlay;
    let (export, seed_export, area_filter): (&DiExport, &DiExport, Option<Area>) = match scope {
        RuntimeScope::Global => (global_export, global_export, None),
        RuntimeScope::Area(area) => {
            let e = magento.di_export_ref(*area);
            (e, e, Some(*area))
        }
        RuntimeScope::Custom(code) => {
            owned_merged = magento.di_export_custom_area(code);
            owned_overlay = magento.di_export_custom_area_overlay(code);
            (&owned_merged, &owned_overlay, None)
        }
    };

    let vtype_seeds = runtime_seeds(scope, seed_export, area_filter);

    let plugin_data = plugin_data_of(export);
    let mut state = Inherit {
        defs,
        global_vtypes: &global_vtypes,
        plugin_data: &plugin_data,
        plugin_index: plugin_data.iter().enumerate().map(|(i, (t, _))| (t.as_str(), i)).collect(),
        inherited: Vec::new(),
        inherited_index: Default::default(),
        processed: Vec::new(),
        processed_index: Default::default(),
        findings: Vec::new(),
        inherited_only: false,
    };
    for seed in &vtype_seeds {
        state.inherit(seed);
    }
    for subject in subjects {
        state.inherit(subject.trim_start_matches('\\'));
    }

    let Inherit { processed, inherited, .. } = state;
    let mut nodes = HashMap::with_capacity(processed.len());
    for (key, listeners) in processed {
        let mut before = Vec::new();
        let mut around = None;
        let mut after = Vec::new();
        for (l, v) in listeners {
            match (l, v) {
                (LISTENER_BEFORE, ProcessedValue::List(names)) => before = names,
                (LISTENER_AROUND, ProcessedValue::Around(name)) => around = Some(name),
                (LISTENER_AFTER, ProcessedValue::List(names)) => after = names,
                _ => {}
            }
        }
        nodes.insert(key, (before, around, after));
    }
    let mut instances = HashMap::new();
    for (t, v) in inherited {
        if let Some(plugins) = v {
            let list: Vec<(String, String)> = plugins
                .into_iter()
                .filter_map(|(n, e)| {
                    e.instance.map(|i| (n, i.trim_start_matches('\\').to_owned()))
                })
                .collect();
            instances.insert(t, list);
        }
    }
    RuntimeChains { nodes, instances }
}

/// `Magento\Framework\App\AreaList::getCodes()`: the keys of the merged
/// `areas` argument, in merge order.
pub fn area_list_codes(magento: &Magento) -> Vec<String> {
    use magequery_core::ArgValue;
    let export = magento.di_export_ref(Area::Global);
    let mut codes: Vec<String> = Vec::new();
    for decl in &export.arguments {
        if decl.type_name.as_str() == "Magento\\Framework\\App\\AreaList"
            && decl.arg == "areas"
            && let ArgValue::Array(items) = &decl.value
        {
            for item in items {
                if !codes.contains(&item.key) {
                    codes.push(item.key.clone());
                }
            }
        }
    }
    codes
}

/// The plugin classes (instances chased through virtual types, every scope)
/// declared on `types` — what a runtime walk over those types reads methods
/// from, so a caller can load them into its definitions first.
pub fn plugin_classes_on(magento: &Magento, types: &HashSet<String>) -> Vec<String> {
    let global = magento.di_export_ref(Area::Global);
    let mut exports: Vec<std::borrow::Cow<'_, DiExport>> = AREA_CODES
        .iter()
        .map(|(a, _)| std::borrow::Cow::Borrowed(magento.di_export_ref(*a)))
        .collect();
    for code in crate::areaconfig::custom_area_codes(magento) {
        exports.push(std::borrow::Cow::Owned(magento.di_export_custom_area(&code)));
    }
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let lower: HashSet<String> = types.iter().map(|t| t.to_ascii_lowercase()).collect();
    for export in &exports {
        let vtypes: HashMap<String, String> = global
            .virtual_types
            .iter()
            .chain(export.virtual_types.iter())
            .map(|v| (v.name.as_str().to_owned(), v.base.as_str().to_owned()))
            .collect();
        for decl in &export.plugins {
            if !lower.contains(&decl.target.as_str().to_ascii_lowercase()) {
                continue;
            }
            if let Some(class) = &decl.class {
                let real = chase(&vtypes, class.as_str().trim_start_matches('\\'));
                if seen.insert(real.clone()) {
                    out.push(real);
                }
            }
        }
    }
    out
}

/// The plugin lists a compile of `root` writes, re-derived in both scope
/// orders, flat by file name, in a temporary directory: [`PRIMARY_FIRST_DIR`]
/// reading `primary` before module `global` — the order Magento Open
/// Source's `setup:di:compile` writes them in — and [`MODULES_FIRST_DIR`] in
/// magecommand's own order. `di verify` explains a renamed pair only when the
/// archive side matches the first AND the output side the second, so a scope
/// order difference is set apart without excusing a wrong output. magecommand
/// never ships the primary-first lists: the runtime never loads those files
/// (magento/magento2#40407).
pub struct ScopeOrderPluginLists {
    dir: tempfile::TempDir,
}

/// Subdirectory of [`ScopeOrderPluginLists::path`] holding the primary-first lists.
pub const PRIMARY_FIRST_DIR: &str = "primary-first";
/// Subdirectory of [`ScopeOrderPluginLists::path`] holding the modules-first lists.
pub const MODULES_FIRST_DIR: &str = "modules-first";

impl ScopeOrderPluginLists {
    /// Run the compile once per order and keep only its plugin lists. `None`
    /// when the root cannot be opened or the files cannot be written.
    pub fn derive(root: &std::path::Path) -> Option<Self> {
        let dir = tempfile::tempdir().ok()?;
        // Compile what `di compile` compiles: it clears `generated/` first. At
        // verify time `generated/code` usually holds another compile (the
        // archive) or stale artifacts, and the class loader reads it directly,
        // so compile a view of the checkout without it: every other top-level
        // entry symlinked, `generated/` empty.
        let view = tempfile::tempdir().ok()?;
        let root = checkout_without_generated(root, view.path())?;
        let root = root.as_path();
        // Reproduction mode scans the frozen archive `_code`, as `di compile` does.
        let generated_code = if root.join("generated/_code").is_dir() {
            root.join("generated/_code")
        } else {
            root.join("generated/code")
        };
        for (order, sub) in [
            (PluginScopeOrder::PrimaryFirst, PRIMARY_FIRST_DIR),
            (PluginScopeOrder::ModulesFirst, MODULES_FIRST_DIR),
        ] {
            let mut opts = magequery_core::OpenOptions::default();
            opts.plugin_scope_order = Some(order);
            let magento = Magento::open_with_options(root, &opts).ok()?;
            let mut defs = Definitions::scan(&magento, root, &generated_code);
            let outputs = crate::build::compute_outputs(&magento, &mut defs, root);
            let out = dir.path().join(sub);
            std::fs::create_dir_all(&out).ok()?;
            for (name, content) in &outputs.files {
                let Some(file) = std::path::Path::new(name).file_name() else { continue };
                if file.to_str().is_some_and(|f| f.ends_with("plugin-list.php")) {
                    std::fs::write(out.join(file), content).ok()?;
                }
            }
        }
        Some(ScopeOrderPluginLists { dir })
    }

    /// The directory holding [`PRIMARY_FIRST_DIR`] and [`MODULES_FIRST_DIR`].
    pub fn path(&self) -> &std::path::Path {
        self.dir.path()
    }
}

/// `view/checkout`: a symlink to every top-level entry of `root` except
/// `generated`, plus a `generated/` holding only the frozen `_code` when there
/// is one. `None` where symlinks cannot be made.
fn checkout_without_generated(root: &std::path::Path, view: &std::path::Path) -> Option<std::path::PathBuf> {
    let checkout = view.join("checkout");
    std::fs::create_dir_all(checkout.join("generated")).ok()?;
    for entry in std::fs::read_dir(root).ok()? {
        let entry = entry.ok()?;
        if entry.file_name() == "generated" {
            continue;
        }
        let target = std::fs::canonicalize(entry.path()).ok()?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, checkout.join(entry.file_name())).ok()?;
        #[cfg(not(unix))]
        return None;
    }
    let frozen = root.join("generated/_code");
    if frozen.is_dir() {
        let target = std::fs::canonicalize(&frozen).ok()?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, checkout.join("generated/_code")).ok()?;
    }
    Some(checkout)
}
