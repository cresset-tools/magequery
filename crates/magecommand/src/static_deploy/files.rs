//! Full static-file PLACEMENT of a theme package — everything a real
//! `setup:static-content:deploy` (quick strategy, the default) writes:
//! the plain-copy engine over the deploy's source collectors, LESS-derived
//! CSS (via [`super::less`]), the css notation processors
//! ([`super::cssnotation`]), the requirejs artifacts ([`super::requirejs`]),
//! `js-translation.json`, the JS bundles ([`super::bundle`]),
//! `sri-hashes.json` (Magento_Csp) and `deployed_version.txt`.
//!
//! ## The package model (verified against module-deploy source + goldens)
//!
//! `Magento\Deploy` collects every deployable file into per-`(area, theme,
//! locale)` packages (`Collector::collect` over the `SourcePool`: `lib`,
//! `modules`, `themes` — module files of DISABLED modules are skipped there,
//! Collector.php:92), then the real package aggregates its ancestor packages
//! (`Package::aggregate` / `getParentFiles`): PHP `array_merge` over the
//! ancestor maps keyed by **fileId** (`Module::sourceName` or plain source
//! name) — a later declaration overrides the VALUE but keeps the EARLIEST
//! position, and the real package's own files (theme `web/i18n/<locale>/`
//! overlays) come first (collected before `aggregate` appends).
//!
//! Ancestor order for `(frontend, T, L)` (collectParentPaths, reversed):
//! `base/./.` (lib + module `view/base/web`), `base/./L` (module base i18n),
//! `frontend/./.` (module `view/frontend/web`), `frontend/./L`, then each
//! theme ancestor root-first: `frontend/<A>/.` and — via the ancestor's real
//! package — its `web/i18n/L` overlays, ending with the deployed theme's own
//! files. Within every source, file order is PHP's `Files::getFiles` glob:
//! per directory files first, then subdirectories depth-first, both in
//! **readdir order of the SOURCE tree** (`GLOB_NOSORT`) — reproduced here by
//! plain `read_dir` (hidden names skipped, like glob). Module iteration
//! order is **registration order** (composer `autoload_files.php`, then
//! `app/code` sorted) — NOT `config.php` order; verified against the golden
//! `sri-hashes.json` entry order, which is the deployment order.
//!
//! This order matters for exactly one artifact: `sri-hashes.json` keys.
//! File CONTENT is order-independent (fileIds are namespaced per module).
//!
//! ## Per-file pipeline (`DeployPackage::processFile` — publish path)
//!
//! - non-partial `.less` → LESS-compile at its logical path (theme entries,
//!   `mage/gallery/gallery.less`, module `hljs.less`), deployed as `.css`;
//!   `_*.less` partials are never deployed (`checkFileSkip`);
//! - `.css` → byte copy + the css pre-processor notation passes
//!   (VariableNotation then ModuleNotation — [`super::cssnotation`]; the
//!   LESS pipeline already applies VariableNotation to compiled output);
//! - everything else → byte copy (the pre-processor pool defaults to
//!   `Passthrough`; `js_translation` is inert under the default `dictionary`
//!   strategy);
//! - minified mode (`dev/{js,css}/minify_files`): `js_min`/`css_min` run last,
//!   and every name is signed — see [`minify_package`] and
//!   [`super::minification`].
//!
//! **Always the publish path, never the parent-package copy**: quick
//! deploy's `checkIfCanCopy` requires `origPackage === parentPackage`,
//! which virtual-package-originated files never satisfy; and even where a
//! pub/static→pub/static copy occurs it is byte-identical to publishing
//! from the same source. We regenerate every file from source.
//!
//! ## Generated files
//!
//! After the package files: `requirejs-config.js` +
//! `requirejs-min-resolver.js` (DeployRequireJsConfig), `js-translation.json`
//! (DeployTranslationsDictionary — the merged js dictionary: modules, then
//! LANGUAGE packs, then the deployed theme's own chain; empty on locales
//! where no phrase translates differently, serialized as PHP
//! `json_encode([])` = the literal `[]`), `js/bundle/bundle<N>.js`
//! ([`super::bundle`], shared `.min`-sibling cache across the themes of one
//! run — the bundler deliberately keeps its own merged js/html view of the
//! package instead of consuming this resolver: that view is locked by the
//! 14-bundle byte gate and needs a merged MAP in deployed-tree glob order,
//! not this resolver's provenance-ordered entry list; both are gated
//! against the same golden deploy). `sri-hashes.json` is NOT a package file:
//! `Magento_Csp` writes ONE per AREA at the static root, and each of its three
//! producing phases runs across every package before the next starts — so it
//! lists all packages' published js, then all their `requirejs-config.js`
//! (never the min-resolver), then all their bundles; sha256-base64, PHP
//! `json_encode` with escaped slashes.
//! `deployed_version.txt` (pub/static root, run-scoped) is written only when
//! the caller supplies a version — never an invented timestamp.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::bundle::{self, MinSiblingCache, OrderMode};
use super::cssnotation;
use super::less::{
    is_module_segment, theme_chain, LessDeployOptions, LessOrchestrator, ModuleRef, ThemeRef,
};
use super::minification::{Minification, MinifyCache, MinifyRequest};
use super::requirejs;

/// Faults reuse the static-deploy error shape (entry/module/file provenance).
pub type FilesError = super::less::LessDeployError;

/// `Magento\Translation\Model\Js\Config::DICTIONARY_FILE_NAME`.
pub const DICTIONARY_FILE_NAME: &str = "js-translation.json";

/// `Csp\Model\SubresourceIntegrity\Storage\File::FILENAME`.
pub const SRI_HASHES_FILE_NAME: &str = "sri-hashes.json";

/// `pub/static/deployed_version.txt` (Version\Storage\File, app/etc/di.xml).
pub const DEPLOYED_VERSION_FILE_NAME: &str = "deployed_version.txt";

// ---------------------------------------------------------------------------
// Module registration order
// ---------------------------------------------------------------------------

/// Order `modules` like `ComponentRegistrar` sees them: composer packages in
/// `vendor/composer/autoload_files.php` order (the order the
/// `registration.php` files execute), then the non-composer `app/code`
/// modules in sorted-glob order (`NonComposerComponentRegistration`), then
/// anything unmatched in the given order. The DI/config `config.php` order
/// is NOT the registration order — the golden `sri-hashes.json` proves the
/// deployment iterates modules in registration order.
/// The module dirs ONE `registration.php` registers, in registration order.
///
/// Usually that is just its own directory. But a composer package may be a
/// LOADER that pulls in many modules — Magestore ships a "synthesized
/// superpackage" whose `registration.php` holds a list of
/// `app/code/<Vendor>/<Module>/registration.php` paths and `require_once
/// __DIR__ . '/' . $file`s each. Those modules register at the SUPERPACKAGE's
/// autoload position, in the listed order, so ignoring the indirection would
/// strand every one of them in the unmatched tail and corrupt the deployment
/// order (visible in `sri-hashes.json` key order). We follow the same rule PHP
/// does: every `…/registration.php` string literal in the file, resolved
/// against the file's own directory.
fn registered_dirs(reg_file: &Path) -> Vec<PathBuf> {
    let Some(base) = reg_file.parent() else { return Vec::new() };
    let mut out = vec![base.to_path_buf()];
    let Ok(src) = std::fs::read_to_string(reg_file) else { return out };
    for quote in ['\'', '"'] {
        let mut rest = src.as_str();
        while let Some(at) = rest.find(quote) {
            rest = &rest[at + 1..];
            let Some(end) = rest.find(quote) else { break };
            let lit = &rest[..end];
            rest = &rest[end + 1..];
            if let Some(dir) = lit.strip_suffix("/registration.php") {
                let p = base.join(dir);
                if p.is_dir() {
                    out.push(p);
                }
            }
        }
    }
    out
}

pub fn registration_order(root: &Path, modules: &[ModuleRef]) -> Vec<ModuleRef> {
    use rayon::prelude::*;
    let autoload = root.join("vendor").join("composer").join("autoload_files.php");
    let vendor = root.join("vendor");
    // Collect the raw registration dirs first, then canonicalize them in
    // parallel: `canonicalize` is a per-path syscall walk and there are ~700 of
    // them plus one per module — a serial storm on the deploy's serial prepare
    // step. `par_iter().collect()` preserves order, so `reg_dirs` keeps its
    // autoload (deployment) order — the order that drives `out` below.
    let mut reg_raw: Vec<PathBuf> = Vec::new();
    if let Ok(src) = std::fs::read_to_string(&autoload) {
        // Lines look like: `'<hash>' => $vendorDir . '/pkg/path/registration.php',`
        let mut rest = src.as_str();
        while let Some(at) = rest.find("$vendorDir . '") {
            rest = &rest[at + "$vendorDir . '".len()..];
            let Some(end) = rest.find('\'') else { break };
            let rel = &rest[..end];
            rest = &rest[end..];
            if rel.ends_with("/registration.php") {
                reg_raw.extend(registered_dirs(&vendor.join(rel.trim_start_matches('/'))));
            }
        }
    }
    let reg_dirs: Vec<PathBuf> = reg_raw
        .par_iter()
        .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()))
        .collect();
    let canon: Vec<(PathBuf, usize)> = modules
        .par_iter()
        .enumerate()
        .map(|(i, m)| (std::fs::canonicalize(&m.dir).unwrap_or_else(|_| m.dir.clone()), i))
        .collect();
    let by_dir: HashMap<&Path, usize> = canon.iter().map(|(p, i)| (p.as_path(), *i)).collect();

    let mut out: Vec<ModuleRef> = Vec::with_capacity(modules.len());
    let mut taken = vec![false; modules.len()];
    for dir in &reg_dirs {
        if let Some(&i) = by_dir.get(dir.as_path()) {
            if !taken[i] {
                taken[i] = true;
                out.push(modules[i].clone());
            }
        }
    }
    // Then the non-composer components, in `NonComposerComponentRegistration`
    // order: each pattern of `app/etc/registration_globlist.php` expanded with
    // **GLOB_NOSORT** — readdir order, which that file disables sorting for
    // "performance improvement". NOT alphabetical: on a store with several
    // app/code vendors the readdir order decides which vendor's modules deploy
    // first, and that is directly observable in `sri-hashes.json` key order.
    for dir in noncomposer_registration_dirs(root) {
        let canon = std::fs::canonicalize(&dir).unwrap_or(dir);
        if let Some(&i) = by_dir.get(canon.as_path()) {
            if !taken[i] {
                taken[i] = true;
                out.push(modules[i].clone());
            }
        }
    }
    // Anything still unmatched keeps the caller's order (a module registered by
    // a mechanism we do not model is better placed than dropped).
    out.extend(
        modules
            .iter()
            .enumerate()
            .filter(|(i, _)| !taken[*i])
            .map(|(_, m)| m.clone()),
    );
    out
}

/// Expand `app/etc/registration_globlist.php`'s patterns the way
/// `NonComposerComponentRegistration` does — `glob(..., GLOB_NOSORT)`, i.e.
/// **readdir order at every wildcard level** — and return the directory of each
/// matched `registration.php`, in order. Patterns are literal segments and
/// single `*` segments only, which is all that file ever holds.
fn noncomposer_registration_dirs(root: &Path) -> Vec<PathBuf> {
    /// What `app/etc/registration_globlist.php` ships with, used when that file
    /// is unreadable so a non-standard checkout still orders app/code sanely.
    const DEFAULT_PATTERNS: &[&str] = &[
        "app/code/*/*/registration.php",
        "app/design/*/*/*/registration.php",
        "app/i18n/*/*/registration.php",
        "lib/internal/*/*/registration.php",
        "lib/internal/*/*/*/registration.php",
        "setup/src/*/*/registration.php",
    ];

    let list = root.join("app").join("etc").join("registration_globlist.php");
    let src = std::fs::read_to_string(&list).unwrap_or_default();
    let mut patterns: Vec<&str> = Vec::new();
    let mut rest = src.as_str();
    // The file is a plain `return [ '<pattern>', … ];` array of single-quoted
    // strings; take every literal that names a php file.
    while let Some(at) = rest.find('\'') {
        rest = &rest[at + 1..];
        let Some(end) = rest.find('\'') else { break };
        let lit = &rest[..end];
        rest = &rest[end + 1..];
        if lit.ends_with(".php") && lit.contains('/') {
            patterns.push(lit);
        }
    }

    if patterns.is_empty() {
        patterns = DEFAULT_PATTERNS.to_vec();
    }

    let mut out = Vec::new();
    for pattern in patterns {
        let segs: Vec<&str> = pattern.split('/').collect();
        let mut level: Vec<PathBuf> = vec![root.to_path_buf()];
        for (i, seg) in segs.iter().enumerate() {
            let last = i + 1 == segs.len();
            let mut next = Vec::new();
            for base in &level {
                if *seg == "*" {
                    // readdir order — no sort, exactly what GLOB_NOSORT yields.
                    let Ok(rd) = std::fs::read_dir(base) else { continue };
                    for e in rd.flatten() {
                        let name = e.file_name();
                        // glob never matches a leading-dot name with `*`.
                        if name.to_string_lossy().starts_with('.') {
                            continue;
                        }
                        let p = e.path();
                        if last {
                            if p.is_file() {
                                next.push(p);
                            }
                        } else if p.is_dir() {
                            next.push(p);
                        }
                    }
                } else {
                    let p = base.join(seg);
                    let ok = if last { p.is_file() } else { p.is_dir() };
                    if ok {
                        next.push(p);
                    }
                }
            }
            level = next;
        }
        // Only `registration.php` registers components; `cli_commands.php`
        // shares the glob list but registers nothing.
        for f in level {
            if f.file_name().is_some_and(|n| n == "registration.php") {
                if let Some(d) = f.parent() {
                    out.push(d.to_path_buf());
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// The source glob (Files::getFiles order)
// ---------------------------------------------------------------------------

/// `Files::getFiles([dir], '*')`: per directory, files first, then each
/// subdirectory depth-first — both in **readdir order** (`GLOB_NOSORT`);
/// hidden (leading-dot) names never match. Returns `(relative_path, file)`
/// pairs with `/` separators. Missing dirs yield nothing.
fn glob_files(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    fn rec(dir: &Path, rel: &str, out: &mut Vec<(String, PathBuf)>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let mut files: Vec<(String, PathBuf)> = Vec::new();
        let mut dirs: Vec<(String, PathBuf)> = Vec::new();
        for e in rd.flatten() {
            let Some(name) = e.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let path = e.path();
            if path.is_dir() {
                dirs.push((name, path));
            } else {
                files.push((name, path));
            }
        }
        for (name, path) in files {
            let r = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            out.push((r, path));
        }
        for (name, path) in dirs {
            let r = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            rec(&path, &r, out);
        }
    }
    rec(dir, "", &mut out);
    out
}

// ---------------------------------------------------------------------------
// Package resolution (ordered fileId map)
// ---------------------------------------------------------------------------

/// One resolved package file, in deployment order.
#[derive(Debug, Clone)]
pub struct PackageEntry {
    /// Package-relative deployed path (`css/styles-m.css`,
    /// `Magento_Catalog/js/price-box.js`) — `.less` renamed to `.css`.
    pub deployed: String,
    /// The winning physical source file.
    pub source: PathBuf,
    /// Compile via the LESS pipeline (non-partial `.less` source)?
    pub less: bool,
    /// The logical path for the LESS resolver / provenance
    /// (`css/styles-m.less`, `Magento_PageBuilder/css/source/hljs/hljs.less`).
    pub logical: String,
}

/// The ordered fileId → source map with the deploy's two override rules:
/// among AGGREGATED ancestor files (PHP `array_merge` over the ancestor
/// maps) a later add replaces the value but keeps the earliest position
/// ([`OrderedFiles::add`]); the package's OWN files (its `i18n/<locale>`
/// overlays, collected before `Package::aggregate` runs) come first and are
/// never overridden — `aggregate` skips fileIds the package already has
/// ([`OrderedFiles::add_own`]).
#[derive(Default)]
struct OrderedFiles {
    order: Vec<(String, PathBuf)>, // (fileId, source)
    index: HashMap<String, usize>,
    owned: std::collections::HashSet<String>,
}

impl OrderedFiles {
    /// An aggregated (inherited) file: later wins, position kept — unless
    /// the fileId is one of the package's own.
    fn add(&mut self, file_id: String, source: PathBuf) {
        if self.owned.contains(&file_id) {
            return;
        }
        match self.index.get(&file_id) {
            Some(&i) => self.order[i].1 = source,
            None => {
                self.index.insert(file_id.clone(), self.order.len());
                self.order.push((file_id, source));
            }
        }
    }

    /// One of the package's own files (pre-aggregate): keeps its value
    /// against every later aggregated add.
    fn add_own(&mut self, file_id: String, source: PathBuf) {
        self.add(file_id.clone(), source);
        self.owned.insert(file_id);
    }
}

/// The `i18n/<locale>/rest` prefix parse of a theme/module web path (the
/// collectors only treat a TOP-LEVEL `i18n/` segment as a locale overlay).
fn split_i18n(rel: &str) -> Option<(&str, &str)> {
    let rest = rel.strip_prefix("i18n/")?;
    let (locale, path) = rest.split_once('/')?;
    Some((locale, path))
}

/// Resolve the full package file list for `(area, chain, locale)` in
/// deployment order. `modules` must already be in REGISTRATION order (see
/// [`registration_order`]). The chain is child-first (as [`theme_chain`]
/// returns it).
pub fn resolve_package(
    root: &Path,
    area: &str,
    chain: &[ThemeRef],
    modules: &[ModuleRef],
    locale: &str,
    unprefixed_modules: &[String],
) -> Vec<PackageEntry> {
    let mut files = OrderedFiles::default();
    let enabled: std::collections::HashSet<&str> =
        modules.iter().map(|m| m.name.as_str()).collect();

    // A theme layer: `web/**` then each `*_*` module context's `web/**`
    // (theme-dir readdir order, like the collector's `*_*/web` glob).
    // A context for a module that is NOT enabled is dropped whole —
    // `Collector::collect` skips every module-attributed file whose module
    // fails `Manager::isEnabled` (Collector.php:93), theme-context files
    // included (backend-real: the theme ships a `Magento_Analytics/` context
    // but no such module is installed; its icon never deploys).
    // `with_i18n` selects the locale overlay (stripped path) or the plain
    // files; both passes walk the same glob stream, preserving its order.
    // `own` marks the deployed package's own files (its locale overlays).
    let theme_layer = |files: &mut OrderedFiles, t: &ThemeRef, with_i18n: bool, own: bool| {
        let mut contexts: Vec<(String, PathBuf)> = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&t.dir) {
            for e in rd.flatten() {
                let Some(name) = e.file_name().to_str().map(str::to_string) else {
                    continue;
                };
                if name.starts_with('.') || !is_module_segment(&name) {
                    continue;
                }
                if !enabled.contains(name.as_str()) {
                    continue;
                }
                let path = e.path();
                if path.is_dir() {
                    contexts.push((name, path));
                }
            }
        }
        let mut layer = |ctx: Option<&str>, web: &Path| {
            for (rel, src) in glob_files(web) {
                let (is_ours, path) = match split_i18n(&rel) {
                    Some((loc, path)) => (with_i18n && loc == locale, path),
                    None => (!with_i18n, rel.as_str()),
                };
                if !is_ours {
                    continue;
                }
                let fid = match ctx {
                    Some(c) => format!("{c}::{path}"),
                    None => path.to_string(),
                };
                if own {
                    files.add_own(fid, src);
                } else {
                    files.add(fid, src);
                }
            }
        };
        layer(None, &t.dir.join("web"));
        for (name, path) in &contexts {
            layer(Some(name), &path.join("web"));
        }
    };

    // Own package first: the deployed theme's `i18n/<locale>` overlays are
    // its own collected files, positioned before everything aggregated and
    // never overridden by it (`aggregate` skips already-present fileIds).
    if let Some(own) = chain.first() {
        theme_layer(&mut files, own, true, true);
    }

    // base/./.: lib/web (minus css/docs — Source\Lib's one exclusion) …
    for (rel, src) in glob_files(&root.join("lib").join("web")) {
        if rel.starts_with("css/docs") {
            continue;
        }
        files.add(rel, src);
    }
    // … then module `view/base/web` (registration order).
    for m in modules {
        for (rel, src) in glob_files(&m.dir.join("view").join("base").join("web")) {
            files.add(format!("{}::{rel}", m.name), src);
        }
    }
    // base/./<locale>: module base i18n overlays (stripped path).
    for m in modules {
        let base = m.dir.join("view").join("base").join("web").join("i18n").join(locale);
        for (rel, src) in glob_files(&base) {
            files.add(format!("{}::{rel}", m.name), src);
        }
    }
    // <area>/./.: module `view/<area>/web`.
    for m in modules {
        for (rel, src) in glob_files(&m.dir.join("view").join(area).join("web")) {
            files.add(format!("{}::{rel}", m.name), src);
        }
    }
    // <area>/./<locale>: module area i18n overlays.
    for m in modules {
        let base = m.dir.join("view").join(area).join("web").join("i18n").join(locale);
        for (rel, src) in glob_files(&base) {
            files.add(format!("{}::{rel}", m.name), src);
        }
    }
    // Theme ancestors, root-first; each ancestor's plain files, then its
    // i18n overlays (the ancestor's own real package in the ancestor walk).
    for (i, t) in chain.iter().enumerate().rev() {
        theme_layer(&mut files, t, false, false);
        if i > 0 {
            theme_layer(&mut files, t, true, false);
        }
        // i == 0 (the deployed theme): its i18n overlays were added first.
    }

    // Project fileIds to deployed entries: `Module::p` → `Module/p`, skip
    // `_*.less` partials (checkFileSkip), rename non-partial `.less` → `.css`.
    let mut out = Vec::with_capacity(files.order.len());
    for (fid, source) in files.order {
        // `PackageFile::setModule('')` (Hyva_Email's plugin): the module's files
        // deploy at the THEME root, so the `Vendor_Module/` segment disappears
        // from both the deployed path and the logical one — which is what puts
        // their `@import` resolution on the NON-modular fallback.
        let fid = match fid.split_once("::") {
            Some((m, rest)) if unprefixed_modules.iter().any(|u| u == m) => rest.to_string(),
            _ => fid,
        };
        let logical = fid.replacen("::", "/", 1);
        let basename = logical.rsplit('/').next().unwrap_or(&logical);
        let is_less = basename.ends_with(".less");
        if is_less && basename.starts_with('_') {
            continue;
        }
        let deployed = if is_less {
            format!("{}.css", &logical[..logical.len() - ".less".len()])
        } else {
            logical.clone()
        };
        out.push(PackageEntry {
            deployed,
            source,
            less: is_less,
            logical,
        });
    }

    // A real `.css` source beats compiling a same-named `.less`
    // (`Asset\PreProcessor\AlternativeSource`: the LESS alternative is only
    // consulted when the requested `.css` does not resolve). Both are separate
    // fileIds and both stay in the collection, but they publish the SAME
    // bytes — the `.css` ones — so the `.less` entry contributes nothing.
    // Magestore ships `css/common.{css,less}` pairs whose contents differ
    // wildly, which is where this stops being academic.
    let plain_css: HashSet<&str> = out
        .iter()
        .filter(|e| !e.less)
        .map(|e| e.deployed.as_str())
        .collect();
    let shadowed: HashSet<String> = out
        .iter()
        .filter(|e| e.less && plain_css.contains(e.deployed.as_str()))
        .map(|e| e.deployed.clone())
        .collect();
    out.retain(|e| !(e.less && shadowed.contains(&e.deployed)));
    out
}

/// Drop the package files a registered `Deploy\Package\Package` plugin removes
/// (see [`deploy_plugin_effects`]).
///
/// The plugin matches on `PackageFile::getFilePath()`, which is
/// `"<Module>/<fileName>"` for a module file and the bare `fileName` for a
/// theme-level one. So a prefix like `tailwind/` matches ONLY theme files: a
/// module that ships its own `tailwind/` directory (Hyva_CmsLiveviewEditor does,
/// in adminhtml) keeps it, and stripping the module segment before comparing
/// would wrongly delete it.
fn apply_package_exclusions(entries: &mut Vec<PackageEntry>, prefixes: &[String]) {
    if prefixes.is_empty() {
        return;
    }
    entries.retain(|e| !prefixes.iter().any(|p| e.deployed.starts_with(p.as_str())));
}

// ---------------------------------------------------------------------------
// PHP json_encode (default flags — slashes escaped)
// ---------------------------------------------------------------------------

/// PHP `json_encode($map)` with DEFAULT flags over an ordered string map:
/// like [`bundle::php_json_encode_map`] but with `/` escaped as `\/`
/// (`sri-hashes.json` is written without `JSON_UNESCAPED_SLASHES`). An empty
/// map is PHP's empty ARRAY and serializes as `[]`.
pub fn php_json_encode_map_default(entries: &[(&str, &str)]) -> String {
    if entries.is_empty() {
        return "[]".to_string();
    }
    bundle::php_json_encode_map_opts(entries, true)
}

/// The `js-translation.json` payload for a dictionary (phrase →
/// translation, `ksort`ed by the caller): PHP `json_encode` of the array —
/// the literal `[]` when empty (the en_US case: no phrase translates
/// differently), an escaped-slash object otherwise.
pub fn dictionary_json(entries: &[(&str, &str)]) -> String {
    php_json_encode_map_default(entries)
}

/// Which `sri-hashes.json` a store's Magento_Csp produces, and where.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SriLayout {
    /// None at all. Csp has no `SubresourceIntegrity` writer — the feature
    /// arrived in 2.4.7, and before that a real deploy produces no such file
    /// (the module is present and enabled either way, so its presence proves
    /// nothing).
    None,
    /// One `<area>/sri-hashes.json` at the static root. Hashes were collected
    /// by plugins on asset CREATION, which saw `requirejs-config.js` but not
    /// `requirejs-min-resolver.js`, and the save context was the area.
    ///
    /// The transitional Csp (100.4.7-p3, on 2.4.8 patch releases) lands here
    /// too: its `Integrity` post-processor hashes each package's own files but
    /// saves them into the AREA's repository, and the creation plugins still
    /// add `requirejs-config.js` and the bundles. The phases come out in the
    /// same order. Its post-processor runs inside each `-j` worker, so a real
    /// parallel deploy can lose whole packages' entries to a load/merge/save
    /// race; we write the complete file a race-free run produces, and
    /// `static verify` recognizes the race.
    PerArea,
    /// One `sri-hashes.json` inside every
    /// `<area>/<Vendor>/<theme>/<locale>` package. The newer Csp registers a
    /// `Deploy\Package\Package` post-processor that walks each finished
    /// package and saves under `$package->getPath()`, so it hashes EVERY `.js`
    /// the package published — the min-resolver included.
    PerPackage,
}

/// Probe a store for its [`SriLayout`] by class resolution — the same
/// technique as the rest of the deploy's version detection, and cheap enough
/// to do once per run.
///
/// `RemoveAllAssetIntegrityHashes` states the newer arrangement outright
/// ("SRI hashes are now stored by area/vendor/theme/locale", and it deletes
/// them by glob), so the post-processor's presence IS the layout.
pub fn sri_layout(magento: &magequery_core::Magento) -> SriLayout {
    let has = |class: &str| {
        magento
            .class_file(&magequery_core::ClassName::new(class))
            .is_some()
    };
    if !has("Magento\\Csp\\Model\\SubresourceIntegrity\\Storage\\File") {
        return SriLayout::None;
    }
    let post_processor = magequery_core::ClassName::new(
        "Magento\\Csp\\Model\\Deploy\\Package\\Processor\\PostProcessor\\Integrity",
    );
    let Some(file) = magento.class_file(&post_processor) else {
        return SriLayout::PerArea;
    };
    // A transitional Csp (100.4.7-p3, on 2.4.8 patch releases) already has the
    // post-processor but still saves into the AREA's repository:
    //
    //     $area = explode('/', $package->getPath())[0];
    //     $this->repositoryPool->get($area)->saveBunch($collectedData);
    //
    // and keeps the asset-creation plugins wired, so its file is the area
    // layout, phases and all.
    match magento.read_source(&file) {
        Ok(src) if saves_into_area_repository(&src) => SriLayout::PerArea,
        _ => SriLayout::PerPackage,
    }
}

/// Whether a Csp `Integrity` post-processor's source saves into the area's
/// repository (the transitional Csp) rather than the package's.
fn saves_into_area_repository(src: &str) -> bool {
    let compact: String = src.chars().filter(|c| !c.is_whitespace()).collect();
    compact.contains("explode('/',$package->getPath())[0]")
}

/// Write one package's `sri-hashes.json` beside the js it covers, in
/// deployment order: the package's own files, then the generated
/// `requirejs-config.js`, then `requirejs-min-resolver.js`, then the bundles.
/// [`SriLayout::PerPackage`] only — the caller decides.
pub fn write_package_sri(target: &Path, sri: &PackageSri) -> std::io::Result<()> {
    let entries: Vec<(String, String)> = sri
        .package
        .iter()
        .chain(sri.requirejs.iter())
        .chain(sri.min_resolver.iter())
        .chain(sri.bundles.iter())
        .cloned()
        .collect();
    std::fs::write(
        target.join(SRI_HASHES_FILE_NAME),
        sri_hashes_json(&entries),
    )
}

/// `sri-hashes.json`: `path → "sha256-<base64>"` in deployment order.
pub fn sri_hashes_json(entries: &[(String, String)]) -> String {
    let refs: Vec<(&str, &str)> = entries
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    php_json_encode_map_default(&refs)
}

/// `sha256-<base64(raw sha256)>` (Csp HashGenerator).
pub fn sri_hash(content: &[u8]) -> String {
    use base64::Engine as _;
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(content);
    format!(
        "sha256-{}",
        base64::engine::general_purpose::STANDARD.encode(digest)
    )
}

/// Run-scoped memo of LESS entry compiles, shared by every locale group.
///
/// A compiled entry is a function of the orchestrator's inputs — area, theme
/// chain, modules, the area's plugin effects — plus the run's compress/profile
/// options and the entry's logical path. None of these depend on the locale
/// ([`LessOrchestrator::compile_entry`] models no `web/i18n/<locale>` overlay),
/// so `(area, theme, entry)` is the full key and a multi-locale run compiles
/// each entry once instead of once per locale. If an i18n overlay is ever
/// modeled, the locale must join the key.
///
/// The one locale-derived input is the text DIRECTION, on a store that
/// registers Swissup's modrtl plugin ([`LessOrchestrator::direction`]): an RTL
/// locale compiles different CSS, so the direction is the key's fourth part
/// (`None` everywhere else, which keeps the one-compile-per-entry sharing).
///
/// Each key holds a `OnceLock`, so groups racing on the same entry (they run
/// in lockstep) wait for one compile instead of all doing it. Blocking is safe
/// under rayon: a compile never waits on pool work (it evaluates on its own
/// scoped OS thread), so the thread that owns a cell always makes progress.
#[derive(Debug, Clone, Default)]
pub struct LessCache(std::sync::Arc<std::sync::Mutex<LessCacheMap>>);

type LessCacheKey = (String, String, String, Option<bool>);
type LessCacheMap = HashMap<LessCacheKey, std::sync::Arc<std::sync::OnceLock<RenderedEntry>>>;

impl LessCache {
    fn get_or_compile(
        &self,
        area: &str,
        theme_path: &str,
        logical: &str,
        direction: Option<bool>,
        compile: impl FnOnce() -> RenderedEntry,
    ) -> RenderedEntry {
        let cell = {
            let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
            let key = (area.to_string(), theme_path.to_string(), logical.to_string(), direction);
            map.entry(key).or_default().clone()
        };
        cell.get_or_init(compile).clone()
    }
}

/// Run-scoped memo of [`sri_hash`] for pure copies, keyed by source file. A
/// [`PlacedKind::Copy`]'s bytes are its source verbatim, and the same source
/// deploys once per locale and per inheriting theme — on a multi-locale store
/// nearly every `.js` hash is a repeat. Cloned handles share one map; build a
/// fresh one per run (sources may change between runs of a long-lived process).
#[derive(Debug, Clone, Default)]
pub struct SriCache(std::sync::Arc<std::sync::Mutex<HashMap<PathBuf, (usize, String)>>>);

impl SriCache {
    /// `sri_hash(&f.content)`, reused across packages for a pure copy. The
    /// stored length is a cheap guard on the "verbatim" invariant.
    pub fn hash(&self, f: &PlacedFile) -> String {
        let Some(src) = f.source.as_ref().filter(|_| f.kind == PlacedKind::Copy) else {
            return sri_hash(&f.content);
        };
        let lock = || self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((len, h)) = lock().get(src) {
            if *len == f.content.len() {
                return h.clone();
            }
        }
        let h = sri_hash(&f.content);
        lock().insert(src.clone(), (f.content.len(), h.clone()));
        h
    }
}

/// Run-scoped memo of source file bytes, keyed by path. A source file deploys
/// once per locale and per inheriting theme, so a store with thirty themes and
/// two locales would otherwise read (and allocate for) each file sixty times:
/// on the bench shop that was 576,000 reads, 7.6 GB, of 12,500 distinct files
/// holding 165 MB. Every package shares the one `Arc` instead. Cloned handles
/// share one map; build a fresh one per run (sources may change between runs
/// of a long-lived process).
#[derive(Debug, Clone, Default)]
pub struct SourceCache(std::sync::Arc<SourceShards>);

/// Sharded so a deploy on every core does not queue on one lock.
#[derive(Debug)]
struct SourceShards {
    bytes: [std::sync::Mutex<HashMap<PathBuf, std::sync::Arc<[u8]>>>; SOURCE_SHARDS],
    text: [std::sync::Mutex<HashMap<PathBuf, std::sync::Arc<str>>>; SOURCE_SHARDS],
}

const SOURCE_SHARDS: usize = 64;

impl Default for SourceShards {
    fn default() -> Self {
        SourceShards {
            bytes: std::array::from_fn(|_| Default::default()),
            text: std::array::from_fn(|_| Default::default()),
        }
    }
}

impl SourceCache {
    fn shard(path: &Path) -> usize {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        path.hash(&mut h);
        h.finish() as usize % SOURCE_SHARDS
    }

    /// `std::fs::read(path)`, once per run. Two threads that miss together
    /// both read; the first to store wins and the other's copy is dropped.
    pub fn read(&self, path: &Path) -> std::io::Result<std::sync::Arc<[u8]>> {
        let shard = &self.0.bytes[Self::shard(path)];
        let lock = || shard.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = lock().get(path) {
            return Ok(hit.clone());
        }
        let bytes: std::sync::Arc<[u8]> = std::fs::read(path)?.into();
        Ok(lock().entry(path.to_path_buf()).or_insert(bytes).clone())
    }

    /// [`Self::read`] as text, invalid UTF-8 replaced lossily — what the
    /// bundler embeds. Kept apart from the bytes: a lossy conversion is not
    /// the file's content.
    pub fn read_text(&self, path: &Path) -> std::io::Result<std::sync::Arc<str>> {
        let shard = &self.0.text[Self::shard(path)];
        let lock = || shard.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = lock().get(path) {
            return Ok(hit.clone());
        }
        let bytes = self.read(path)?;
        let text: std::sync::Arc<str> = String::from_utf8_lossy(&bytes).into();
        Ok(lock().entry(path.to_path_buf()).or_insert(text).clone())
    }
}

// ---------------------------------------------------------------------------
// Placement
// ---------------------------------------------------------------------------

/// How a placed file was produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlacedKind {
    /// Byte copy of a source file.
    Copy,
    /// Byte copy whose css notation pass changed the content.
    CssProcessed,
    /// LESS-compiled css.
    LessCompiled,
    /// A generated requirejs artifact.
    RequireJs,
    /// The js dictionary.
    Translation,
    /// A js bundle.
    Bundle,
    /// A file minified for a minified-mode deploy (`x.js` → `x.min.js`).
    Minified,
    /// The Csp integrity map.
    SriHashes,
}

/// One file of the deployed package, in write order.
#[derive(Debug)]
pub struct PlacedFile {
    /// Package-relative path (`css/styles-m.css`, `js/bundle/bundle0.js`).
    pub path: String,
    pub content: std::sync::Arc<[u8]>,
    pub kind: PlacedKind,
    /// The winning physical source file, set ONLY for [`PlacedKind::Copy`] —
    /// the one kind whose deployed bytes equal a single source file verbatim.
    /// [`Symlink::ToSource`] uses it to emit a relative symlink instead of a
    /// byte copy; every derived kind (LESS-compiled, css-processed, generated)
    /// has no 1:1 source and stays `None` (always a real file). `content` is
    /// still populated even for a symlinked file — the sri-hashes step hashes
    /// its `.js` bytes regardless of how it lands on disk.
    pub source: Option<PathBuf>,
}

/// One package's `sri-hashes.json` contribution, split by the deploy phase that
/// produced it.
#[derive(Debug, Clone, Default)]
pub struct PackageSri {
    /// Package files published by `DeployPackage` (phase 0).
    pub package: Vec<(String, String)>,
    /// The generated `requirejs-config.js` (phase 1).
    pub requirejs: Vec<(String, String)>,
    /// `requirejs-min-resolver.js` (phase 1, after the config). Kept apart
    /// because only the NEWER Csp hashes it: the `Integrity` package
    /// post-processor walks every `.js` in the package, where the older
    /// `GenerateAssetIntegrity` plugged `afterCreateRequireJsConfigAsset` and
    /// so saw just the config. [`super::deploy::execute_to_disk`] decides
    /// which, from one store probe.
    pub min_resolver: Vec<(String, String)>,
    /// The JS bundles, lexicographic (phase 2).
    pub bundles: Vec<(String, String)>,
}

/// One theme's fully placed package.
#[derive(Debug)]
pub struct ThemePackage {
    /// The theme id as given (`Magento/blank`).
    pub theme: String,
    /// Bare theme path (`Magento/blank`) — the `pub/static` segment.
    pub theme_path: String,
    /// Child-first fallback chain.
    pub chain: Vec<ThemeRef>,
    /// Every file of the package, in deployment/write order.
    pub files: Vec<PlacedFile>,
    /// Compiler warnings from the LESS entries (logical path, message).
    pub warnings: Vec<(String, String)>,
    /// This package's `sri-hashes.json` entries, split by the deploy PHASE
    /// that produced them. Never one of `files`: where it is WRITTEN depends on
    /// the store's Csp (see [`SriLayout`]). Under
    /// [`SriLayout::PerPackage`] it lands in the package directory in phase
    /// order ([`write_package_sri`]); under [`SriLayout::PerArea`] every
    /// package's phases are concatenated into one `<area>/sri-hashes.json`,
    /// each phase running across EVERY package before the next begins — so
    /// that file lists all packages' phase 0, then all their phase 1, then all
    /// their phase 2 (see [`super::deploy::area_sri_path`]).
    pub sri: PackageSri,
    /// Minified-mode files deployed UNMINIFIED under their `.min` name because
    /// the minifier could not process them safely: `(deployed path, why)`.
    pub minify_fallbacks: Vec<(String, String)>,
}

impl ThemePackage {
    /// Count files of a kind.
    pub fn count(&self, kind: PlacedKind) -> usize {
        self.files.iter().filter(|f| f.kind == kind).count()
    }

    /// Total content bytes.
    pub fn bytes(&self) -> usize {
        self.files.iter().map(|f| f.content.len()).sum()
    }
}

/// How a deployed file is materialized to disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Symlink {
    /// Every deployed file is a real byte copy — the default, self-contained
    /// output that depends on nothing at serve time.
    #[default]
    None,
    /// Pure-copy files ([`PlacedKind::Copy`]) become RELATIVE symlinks back to
    /// their `vendor/`/`app/design/`/`lib/web/` source; derived files
    /// (LESS-compiled, css-processed, generated) stay real. Smaller output +
    /// faster write (no bytes copied), but the source tree must be present
    /// under a shared ancestor at serve time — true inside a build artifact
    /// that ships `vendor` beside `pub/static`, false for a bare `pub/static`.
    /// The web server must follow symlinks (nginx `disable_symlinks off`, the
    /// default). Emitted relative so the tree survives extraction to any path
    /// and an atomic `current → releases/N` swap.
    ToSource,
    /// Every package directory (`Magento_Catalog/`, `js/`, …) whose files are
    /// byte-identical to another deployed directory becomes ONE relative
    /// symlink to it, at the highest level where it matches. Across locales
    /// and sibling themes most module directories repeat verbatim, so this
    /// writes a small fraction of the entries. The real copy of each content
    /// is the one at the smallest path, so the layout is the same on every run
    /// whatever order the packages finished in. Everything stays inside
    /// `pub/static` (unlike [`Symlink::ToSource`]); the web server must follow
    /// symlinks, and editing a deployed file in place would show in every
    /// package that links to it.
    IdenticalDirs,
}

/// Run-scoped registry for [`Symlink::IdenticalDirs`]. While packages are
/// written it maps each directory content key to the first directory deployed
/// with it (identical directories after it are not written), and records every
/// directory's key; once the run is done, [`DirLinkState`] is settled into the
/// canonical layout and the links are made. Cloned handles share one
/// registry; build a fresh one per run.
#[derive(Debug, Clone, Default)]
pub struct DirLinks(std::sync::Arc<std::sync::Mutex<DirLinkState>>);

/// What [`DirLinks`] has recorded so far.
#[derive(Debug, Default)]
pub struct DirLinkState {
    /// Content key → the directory holding the real copy.
    pub owners: HashMap<[u8; 32], PathBuf>,
    /// Every deployed package directory (absolute) and its content key,
    /// linked or not, at every depth.
    pub dirs: Vec<(PathBuf, [u8; 32])>,
}

impl DirLinks {
    /// The directory already deployed with `key`, or `None` after recording
    /// `dir` as the one that will be (the caller then writes it).
    pub fn claim(&self, key: [u8; 32], dir: &Path) -> Option<PathBuf> {
        let mut state = self.lock();
        match state.owners.get(&key) {
            Some(first) => Some(first.clone()),
            None => {
                state.owners.insert(key, dir.to_path_buf());
                None
            }
        }
    }

    /// Record the content keys of one package's directories.
    pub fn record(&self, dirs: impl IntoIterator<Item = (PathBuf, [u8; 32])>) {
        self.lock().dirs.extend(dirs);
    }

    /// Take everything recorded, leaving the registry empty.
    pub fn take(&self) -> DirLinkState {
        std::mem::take(&mut *self.lock())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, DirLinkState> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Deploy options.
#[derive(Debug, Clone)]
pub struct PlacementOptions {
    /// Compress LESS-compiled css (`Less_Parser` `compress=true` — what a
    /// default/production-mode SCD produces). Default ON.
    pub compress: bool,
    /// Bundle-internal iteration order (the deployed-tree glob simulation).
    pub order: OrderMode,
    /// What the store's registered deploy plugins do to this run, PER AREA
    /// (see [`deploy_plugin_effects`]). All-empty on a store with no such
    /// plugin — derived from the store's own di.xml, never assumed.
    pub plugins: AreaPluginEffects,
    /// `--no-less`: skip LESS compilation (no `.css` emitted for `.less`
    /// entries; plain `.css` still copied).
    pub no_less: bool,
    /// `--no-js-bundle`: skip `js/bundle/bundle<N>.js` generation.
    pub no_js_bundle: bool,
    /// `--symlink`: whether pure-copy files symlink to source instead of being
    /// copied (see [`Symlink`]). Default [`Symlink::None`].
    pub symlink: Symlink,
    /// The less.php dialect the store runs (from its `wikimedia/less.php`
    /// version). Selects the math mode; see [`detect_less_profile`].
    pub less_profile: super::less::LessProfile,
    /// Shared `sri-hashes.json` hash memo for this run (see [`SriCache`]).
    pub sri_cache: SriCache,
    /// Shared LESS compile memo for this run (see [`LessCache`]).
    pub less_cache: LessCache,
    /// Shared source file memo for this run (see [`SourceCache`]).
    pub source_cache: SourceCache,
    /// The [`Symlink::IdenticalDirs`] registry for this run.
    pub dir_links: DirLinks,
    /// `--minify`: how to decide whether js/css deploy minified (see
    /// [`super::minification`]). Read by [`DeployInputs::prepare`].
    pub minify: MinifyRequest,
    /// Shared minified-content memo for this run (see [`MinifyCache`]).
    pub minify_cache: MinifyCache,
}

impl Default for PlacementOptions {
    fn default() -> Self {
        PlacementOptions {
            compress: true,
            order: OrderMode::Sorted,
            plugins: AreaPluginEffects::default(),
            no_less: false,
            no_js_bundle: false,
            symlink: Symlink::None,
            less_profile: super::less::LessProfile::default(),
            sri_cache: SriCache::default(),
            less_cache: LessCache::default(),
            source_cache: SourceCache::default(),
            dir_links: DirLinks::default(),
            minify: MinifyRequest::Auto,
            minify_cache: MinifyCache::default(),
        }
    }
}

/// A rendered entry: its content and how it was produced (`None` = the entry
/// deploys no file), plus LESS warnings (`(logical path, message)`).
type RenderedEntry = (Option<(std::sync::Arc<[u8]>, PlacedKind)>, Vec<(String, String)>);

/// Render ONE package entry to bytes — a pure per-file function (fan-out
/// friendly): LESS entries compile through `orchestrator` (which applies the
/// VariableNotation pass to compiled css) + the ModuleNotation pass; plain
/// css gets both notation passes; everything else is a byte copy.
fn render_entry(
    entry: &PackageEntry,
    orchestrator: &LessOrchestrator,
    less_opts: &LessDeployOptions,
    less_cache: &LessCache,
    source_cache: &SourceCache,
    area: &str,
    theme_path: &str,
) -> Result<RenderedEntry, FilesError> {
    if entry.less {
        let direction = orchestrator.direction();
        return Ok(less_cache.get_or_compile(area, theme_path, &entry.logical, direction, || {
            compile_less_entry(entry, orchestrator, less_opts)
        }));
    }
    let bytes = source_cache.read(&entry.source).map_err(|e| FilesError {
        entry: Some(entry.logical.clone()),
        module: None,
        file: Some(entry.source.clone()),
        message: format!("read failed: {e}"),
    })?;
    if entry.deployed.ends_with(".css") {
        // The publish pipeline's css pre-processor chain (variable_notation
        // then module_notation; css_min inert). Non-UTF-8 css would round-
        // trip lossily — process only when valid, else copy verbatim.
        if let Ok(css) = std::str::from_utf8(&bytes) {
            let processed = cssnotation::variable_notation(css, area, theme_path);
            let processed = cssnotation::module_notation(&processed, &entry.deployed);
            if processed.as_bytes() != &*bytes {
                return Ok((Some((processed.into_bytes().into(), PlacedKind::CssProcessed)), Vec::new()));
            }
        }
    }
    Ok((Some((bytes, PlacedKind::Copy)), Vec::new()))
}

/// Compile one LESS package entry (the uncached half of [`render_entry`]).
fn compile_less_entry(
    entry: &PackageEntry,
    orchestrator: &LessOrchestrator,
    less_opts: &LessDeployOptions,
) -> RenderedEntry {
    // A LESS entry that will not compile is a per-file diagnostic, not a fatal
    // run: `DeployPackage` catches the `ContentProcessorException`, logs it and
    // deploys the rest of the package, leaving no file behind. Third-party
    // stylesheets that compile on no install are common (Hyva_Email's
    // `email-inline.less` imports a lib path that resolves in no fallback
    // layer, and is absent from every real deploy on this machine's stores),
    // so a hard error here would let one of them sink an otherwise complete
    // deploy.
    let compiled = match orchestrator.compile_entry(&entry.logical, less_opts) {
        Ok(c) => c,
        Err(e) => return (None, vec![(entry.logical.clone(), format!("{e}"))]),
    };
    let css = cssnotation::module_notation(&compiled.css, &entry.deployed);
    let warnings = compiled.warnings.into_iter().map(|w| (entry.logical.clone(), w)).collect();
    (Some((css.into_bytes().into(), PlacedKind::LessCompiled)), warnings)
}

/// Place one theme's full package. `modules` is the enabled set in
/// **config.php load order** (what the LESS `//@magento_import` expansion,
/// requirejs assembly and view.xml merges consume); `reg_modules` the SAME
/// set in **registration order** (what the source collectors iterate — the
/// deployment order, see [`registration_order`]). `min_cache` is the
/// run-scoped `.min`-sibling bundle cache (share across themes);
/// `min_resolver` the assembled `requirejs-min-resolver.js` body
/// (theme-independent).
/// A package rendered up to — but not including — the bundle + sri step: the
/// theme-INDEPENDENT work (source resolution, per-file render/LESS, requirejs,
/// js-translation). This is the expensive part (LESS compilation dominates)
/// and it shares no state between a group's themes, so it fans out across
/// rayon. Only the bundle step reads/mutates the ordered `.min`-sibling cache
/// and must run serially, in theme order — that's [`finalize_theme`].
struct PrebuiltPackage {
    theme_id: String,
    theme_path: String,
    chain: Vec<ThemeRef>,
    /// Package files + the two requirejs artifacts + js-translation.json, in
    /// deployment order (no bundles, no sri yet).
    files: Vec<PlacedFile>,
    warnings: Vec<(String, String)>,
    /// The generated requirejs artifacts the bundler consumes as package files.
    generated: Vec<(String, String)>,
    /// The theme-independent half of the bundle step, planned here so it runs
    /// in parallel with the other themes; `None` under `--no-js-bundle`.
    bundle_plan: Option<bundle::BundlePlan>,
    /// The deployed name of `requirejs-min-resolver.js` (`.min.js` when
    /// minified), which the sri step tells apart.
    resolver_name: String,
    /// See [`ThemePackage::minify_fallbacks`].
    minify_fallbacks: Vec<(String, String)>,
}

/// The theme-independent render (source resolution + per-file pipeline +
/// requirejs + js-translation). Pure w.r.t. other themes, so a group's themes
/// run this concurrently; the bundle step ([`finalize_theme`]) is the only
/// part that must stay ordered.
#[allow(clippy::too_many_arguments)]
fn build_theme_prebundle(
    root: &Path,
    area: &str,
    theme_id: &str,
    locale: &str,
    themes: &[(String, PathBuf)],
    modules: &[ModuleRef],
    reg_modules: &[ModuleRef],
    min_resolver: &str,
    js_translation: &str,
    min: &Minification,
    opts: &PlacementOptions,
) -> Result<PrebuiltPackage, FilesError> {
    let chain = theme_chain(area, theme_id, themes)?;
    let theme_path = chain[0]
        .id
        .strip_prefix(&format!("{area}/"))
        .unwrap_or(&chain[0].id)
        .to_string();

    let plugins = opts.plugins.for_area(area);
    let mut entries = resolve_package(
        root,
        area,
        &chain,
        reg_modules,
        locale,
        &plugins.unprefixed_modules,
    );
    apply_package_exclusions(&mut entries, &plugins.exclude_prefixes);

    let orchestrator = LessOrchestrator::new(root, area, theme_id, themes, modules.to_vec())?
        .with_extra_web_dirs(&plugins.extra_web_dirs)
        .with_compat_modules(&plugins.compat_modules, &plugins.hyva_base_themes)
        .with_modrtl(plugins.modrtl, locale);
    let less_opts = LessDeployOptions {
        skip_broken_modules: false,
        compress: opts.compress,
        profile: opts.less_profile,
    };

    // Render every package entry to bytes. Each entry is an independent pure
    // function of its source (LESS compiles carry a fresh resolver; the shared
    // `orchestrator` is immutable), so fan out across rayon — LESS compilation
    // dominates a package's wall time and its entries are the parallelism.
    // `collect` into an indexed Vec preserves entry order, so the deployed file
    // order (hence `sri-hashes.json` deployment order) is identical to serial,
    // and a `--jobs 1` run (one-thread pool) is byte-identical.
    use rayon::prelude::*;
    let no_less = opts.no_less;
    let rendered: Vec<(Option<PlacedFile>, Vec<(String, String)>)> = entries
        .par_iter()
        .map(|entry| {
            // `--no-less`: don't compile `.less` entry points (their `.css` is
            // not deployed). Plain `.css` — including a Hyvä theme's pre-built
            // Tailwind `styles.css` — is a non-LESS entry and still copies.
            if no_less && entry.less {
                return Ok((None, Vec::new()));
            }
            let (rendered, warns) = render_entry(
                entry, &orchestrator, &less_opts, &opts.less_cache, &opts.source_cache, area,
                &theme_path,
            )?;
            let placed = rendered.map(|(content, kind)| PlacedFile {
                path: entry.deployed.clone(),
                content,
                // Only a verbatim byte copy has a single source file to point a
                // symlink at; every processed/compiled kind is derived.
                source: (kind == PlacedKind::Copy).then(|| entry.source.clone()),
                kind,
            });
            Ok((placed, warns))
        })
        .collect::<Result<Vec<_>, FilesError>>()?;
    let mut files: Vec<PlacedFile> = Vec::with_capacity(entries.len() + 16);
    let mut warnings: Vec<(String, String)> = Vec::new();
    for (pf, mut warns) in rendered {
        // `None` = the entry deploys no file (a LESS entry that would not
        // compile); its diagnostic rides along in `warns`.
        if let Some(pf) = pf {
            files.push(pf);
        }
        warnings.append(&mut warns);
    }

    // Two package entries can share a DEPLOYED path: `css/common.less` and
    // `css/common.css` are distinct fileIds (`Package::addFile` keys on
    // fileId), so both survive collection, and both are written to
    // `css/common.css`. `DeployPackage` writes them sequentially, so the one
    // collected LAST wins on disk while the PHP array keeps the first's
    // position. Collapse to that here: writing both would race (our writes fan
    // out across rayon) and pick a winner at random — the observed symptom was
    // a Magestore module deploying its compiled LESS on one run and its
    // hand-written CSS on the next.
    {
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut collapsed: Vec<PlacedFile> = Vec::with_capacity(files.len());
        for f in files.drain(..) {
            match seen.get(&f.path) {
                Some(&i) => collapsed[i] = f,
                None => {
                    seen.insert(f.path.clone(), collapsed.len());
                    collapsed.push(f);
                }
            }
        }
        files = collapsed;
    }

    let prefix = format!("{area}/{theme_path}/{locale}");
    let mut minify_fallbacks: Vec<(String, String)> = Vec::new();
    if min.is_active() {
        let module_names: HashSet<&str> = modules.iter().map(|m| m.name.as_str()).collect();
        files = minify_package(files, &prefix, &module_names, min, &opts.minify_cache, &mut minify_fallbacks);
    }

    // The requirejs artifacts (DeployRequireJsConfig, post-package). Minified
    // mode: `Config::getConfigFileName`/`getMinResolverRelativePath` sign the
    // BARE names, and `getConfig`/`getMinResolverCode` minify the content when
    // `isEnabled('js')`.
    let rjs = requirejs::build(root, area, theme_id, themes, modules)?;
    let config_name = min.add_minified_sign(requirejs::CONFIG_FILE_NAME);
    let resolver_name = min.add_minified_sign(requirejs::MIN_RESOLVER_FILE_NAME);
    let mut config_js: std::sync::Arc<[u8]> = rjs.js.into_bytes().into();
    let mut resolver_js: std::sync::Arc<[u8]> = min_resolver.as_bytes().into();
    if min.is_enabled("js") {
        for (name, content) in [(&config_name, &mut config_js), (&resolver_name, &mut resolver_js)] {
            let out = opts.minify_cache.minify(content, true, name);
            if let Some(why) = out.fallback {
                minify_fallbacks.push((name.clone(), why));
            }
            *content = out.content;
        }
    }
    files.push(PlacedFile {
        path: config_name.clone(),
        content: config_js,
        kind: PlacedKind::RequireJs,
        source: None,
    });
    files.push(PlacedFile {
        path: resolver_name.clone(),
        content: resolver_js,
        kind: PlacedKind::RequireJs,
        source: None,
    });

    // js-translation.json (DeployTranslationsDictionary): the merged js
    // dictionary — precomputed per (area, locale) by [`super::jstranslation`]
    // (theme-independent) and passed in; the constant `[]` on en_US.
    files.push(PlacedFile {
        path: DICTIONARY_FILE_NAME.to_string(),
        content: js_translation.as_bytes().into(),
        kind: PlacedKind::Translation,
        source: None,
    });

    // The generated requirejs artifacts the bundler needs as package files.
    let generated_content = |name: &str| {
        files
            .iter()
            .find(|f| f.path == name)
            .map(|f| String::from_utf8_lossy(&f.content).into_owned())
            .unwrap_or_default()
    };
    let generated = vec![
        (config_name.clone(), generated_content(&config_name)),
        (resolver_name.clone(), generated_content(&resolver_name)),
    ];

    // js/bundle (Service\Bundle), theme-independent half: the virtual
    // deployed tree, its glob order, the view config. The bundler resolves its
    // own js/html view of the package (proven byte-exact by its own gate) and
    // needs the generated requirejs artifacts as package files. `--no-js-bundle`
    // skips the whole step (Hyvä doesn't use RequireJS bundles).
    let rename = |p: &str| min.deployed_name(&prefix, p);
    let bundle_plan = if opts.no_js_bundle {
        None
    } else {
        Some(bundle::plan_theme(
            root,
            area,
            theme_id,
            locale,
            themes,
            modules,
            &generated,
            &opts.order,
            &plugins.exclude_prefixes,
            min.is_active().then_some(&rename as &dyn Fn(&str) -> String),
        )?)
    };

    Ok(PrebuiltPackage {
        theme_id: theme_id.to_string(),
        theme_path,
        chain,
        files,
        warnings,
        generated,
        bundle_plan,
        resolver_name,
        minify_fallbacks,
    })
}

/// Rename and minify a rendered package for a minified-mode deploy — the
/// `File::getPath()` signing plus the minification fallback resolver and the
/// `js_min`/`css_min` pre-processors (see [`super::minification`]).
///
/// Per file, in deployment order, two independent questions:
///
/// - **its name**: `File::getPath()` signs the FULL static path, so an
///   exclude like `/hugerte/` keeps `hugerte/x.js` plain;
/// - **its content**: the minification fallback resolver signs the path
///   WITHIN its module context (`js/x.js`, `hugerte/x.js` — no area, no
///   `/hugerte/` match) and resolves a shipped `x.min.<ext>` twin first. A
///   twin is deployed as-is (the pre-processor leaves an already-minified
///   origin alone) — even under a plain, excluded name, which is how a real
///   deploy's `hugerte/plugins/link/plugin.js` holds the minified plugin.
///   Without a twin, a file that gains `.min` is minified; one that keeps its
///   name is untouched.
///
/// Two files landing on one name keep the earlier position.
fn minify_package(
    files: Vec<PlacedFile>,
    prefix: &str,
    modules: &HashSet<&str>,
    min: &Minification,
    cache: &MinifyCache,
    fallbacks: &mut Vec<(String, String)>,
) -> Vec<PlacedFile> {
    use rayon::prelude::*;
    let index: HashMap<&str, usize> = files.iter().enumerate().map(|(i, f)| (f.path.as_str(), i)).collect();
    // The twin a file's content resolves to, if the package ships one.
    let twin = |path: &str| -> Option<usize> {
        let (module, rel) = match path.split_once('/') {
            Some((m, rel)) if modules.contains(m) => (Some(m), rel),
            _ => (None, path),
        };
        let signed = min.add_minified_sign(rel);
        if signed == rel {
            return None;
        }
        let twin = match module {
            Some(m) => format!("{m}/{signed}"),
            None => signed,
        };
        index.get(twin.as_str()).copied()
    };
    let plan: Vec<(String, Option<usize>)> =
        files.iter().map(|f| (min.deployed_name(prefix, &f.path), twin(&f.path))).collect();
    // Minify every file that gains `.min` and has no twin, in parallel.
    let minified: Vec<Option<super::minification::Minified>> = files
        .par_iter()
        .zip(plan.par_iter())
        .map(|(f, (target, twin))| {
            if *target == f.path || twin.is_some() {
                return None;
            }
            Some(cache.minify(&f.content, target.ends_with(".js"), &f.path))
        })
        .collect();
    drop(index);
    let twin_content: Vec<Option<PlacedFile>> = plan
        .iter()
        .map(|(_, t)| {
            t.map(|i| PlacedFile {
                path: String::new(),
                content: files[i].content.clone(),
                kind: files[i].kind,
                source: files[i].source.clone(),
            })
        })
        .collect();

    let mut out: Vec<PlacedFile> = Vec::with_capacity(files.len());
    let mut slot: HashMap<String, usize> = HashMap::new();
    for (((f, (target, _)), m), twin) in files.into_iter().zip(plan).zip(minified).zip(twin_content) {
        let placed = match (m, twin) {
            (Some(m), _) => {
                if let Some(why) = &m.fallback {
                    fallbacks.push((target.clone(), why.clone()));
                }
                PlacedFile { path: target.clone(), content: m.content, kind: PlacedKind::Minified, source: None }
            }
            // The twin's bytes under this file's deployed name.
            (None, Some(twin)) => PlacedFile { path: target.clone(), ..twin },
            (None, None) => f,
        };
        match slot.get(&target) {
            Some(&i) => out[i] = placed,
            None => {
                slot.insert(target, out.len());
                out.push(placed);
            }
        }
    }
    out
}

/// The ORDERED step of a group: run a theme's bundle candidates through the
/// group's shared `.min`-sibling cache (blank-before-luma poisoning) and return
/// the survivors' indices for [`finalize_theme`]. Must be called in the
/// group's theme order; it is string-set work only, so doing it serially costs
/// next to nothing.
fn select_bundle_files(pre: &PrebuiltPackage, min_cache: &mut MinSiblingCache) -> Vec<usize> {
    pre.bundle_plan.as_ref().map(|plan| plan.select(min_cache)).unwrap_or_default()
}

/// Finish a [`PrebuiltPackage`]: the JS bundles (Service\Bundle) followed by
/// `sri-hashes.json`. `kept` is this theme's [`select_bundle_files`] result —
/// the only input that depends on the other themes — so themes finalize in
/// parallel.
#[allow(clippy::too_many_arguments)]
fn finalize_theme(
    pre: PrebuiltPackage,
    area: &str,
    locale: &str,
    kept: &[usize],
    min: &Minification,
    sri_cache: &SriCache,
    source_cache: &SourceCache,
) -> Result<ThemePackage, FilesError> {
    let PrebuiltPackage {
        theme_id,
        theme_path,
        chain,
        mut files,
        warnings,
        generated,
        bundle_plan,
        resolver_name,
        minify_fallbacks,
    } = pre;
    let prefix = format!("{area}/{theme_path}/{locale}");

    // js/bundle/bundle<N>.js: read the survivors and flush them into bundle
    // files. With no Bundle files the sri-hashes step below emits none.
    if let Some(plan) = bundle_plan {
        // Minified mode bundles the DEPLOYED bytes under signed keys, and
        // signs the bundle file names (`startNewBundleFile` signs the full
        // static path).
        let deployed: HashMap<String, std::sync::Arc<[u8]>> = if min.is_active() {
            files.iter().map(|f| (f.path.clone(), f.content.clone())).collect()
        } else {
            HashMap::new()
        };
        let sign_key = |p: &str| min.add_minified_sign(p);
        let view = bundle::DeployedView { content: &deployed, sign_key: &sign_key };
        let bundles = plan.render(kept, &generated, source_cache, min.is_active().then_some(&view))?;
        for b in bundles.files {
            let path = min.deployed_name(&prefix, &format!("{}/{}", bundle::BUNDLE_JS_DIR, b.name));
            files.push(PlacedFile {
                path,
                content: b.content.into_bytes().into(),
                kind: PlacedKind::Bundle,
                source: None,
            });
        }
    }

    // sri-hashes.json (Magento_Csp Integrity + the requirejs/bundle
    // collector plugins): every deployed `.js`, full static-relative paths,
    // in deployment order — EXCEPT the bundles: GenerateBundleAssetIntegrity
    // runs after `Bundle::deploy` and lists them via
    // `$pubStaticDir->search("<pkg>/js/bundle/*.js")`, a SORTING glob, so
    // their entries are lexicographic (`bundle10` between `bundle1` and
    // `bundle2`). Invisible on the frontend's 7 bundles; real on the
    // backend's 11.
    let is_js = |f: &&PlacedFile| {
        f.path
            .rsplit('/')
            .next()
            .and_then(|b| b.rsplit_once('.'))
            .is_some_and(|(stem, ext)| !stem.is_empty() && ext.eq_ignore_ascii_case("js"))
    };
    // `requirejs-min-resolver.js` is hashed only on the newer Csp, so it is
    // collected into its own field rather than this one — see
    // [`PackageSri::min_resolver`].
    let hashed = |f: &&PlacedFile| is_js(f) && f.path != resolver_name;
    let hash_all = |v: Vec<&PlacedFile>| -> Vec<(String, String)> {
        v.into_iter().map(|f| (format!("{prefix}/{}", f.path), sri_cache.hash(f))).collect()
    };
    // Phase 0 — the package files, as `DeployPackage` publishes them.
    let package_js: Vec<&PlacedFile> = files
        .iter()
        .filter(|f| !matches!(f.kind, PlacedKind::Bundle | PlacedKind::RequireJs))
        .filter(hashed)
        .collect();
    // Phase 1 — `DeployRequireJsConfig`'s generated config asset.
    let requirejs_js: Vec<&PlacedFile> =
        files.iter().filter(|f| f.kind == PlacedKind::RequireJs).filter(hashed).collect();
    // Phase 2 — `Service\Bundle`, whose collector lists the bundles via
    // `$pubStaticDir->search("<pkg>/js/bundle/*.js")`, a SORTING glob, so their
    // entries are lexicographic (`bundle10` between `bundle1` and `bundle2`).
    let mut bundle_js: Vec<&PlacedFile> =
        files.iter().filter(|f| f.kind == PlacedKind::Bundle).filter(hashed).collect();
    bundle_js.sort_by(|a, b| a.path.cmp(&b.path));
    // Phase 1's second artifact. `Integrity` reads it off the package like any
    // other `.js`, so it lands directly after the config.
    let min_resolver_js: Vec<&PlacedFile> = files
        .iter()
        .filter(|f| f.path == resolver_name)
        .filter(is_js)
        .collect();
    let sri = PackageSri {
        package: hash_all(package_js),
        requirejs: hash_all(requirejs_js),
        min_resolver: hash_all(min_resolver_js),
        bundles: hash_all(bundle_js),
    };

    Ok(ThemePackage {
        theme: theme_id,
        theme_path,
        chain,
        files,
        warnings,
        sri,
        minify_fallbacks,
    })
}

/// Place one theme's full package: [`build_theme_prebundle`] then
/// [`finalize_theme`]. The two-phase form exists so a group's themes can render
/// in parallel and bundle in order (see [`build_group`]), which every real
/// caller goes through; this wrapper keeps the single-theme path one call for
/// the tests that exercise placement on a synthetic root.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn build_theme(
    root: &Path,
    area: &str,
    theme_id: &str,
    locale: &str,
    themes: &[(String, PathBuf)],
    modules: &[ModuleRef],
    reg_modules: &[ModuleRef],
    min_resolver: &str,
    js_translation: &str,
    opts: &PlacementOptions,
    min_cache: &mut MinSiblingCache,
) -> Result<ThemePackage, FilesError> {
    let min = Minification::disabled();
    let pre = build_theme_prebundle(
        root, area, theme_id, locale, themes, modules, reg_modules, min_resolver, js_translation, &min, opts,
    )?;
    let kept = select_bundle_files(&pre, min_cache);
    finalize_theme(pre, area, locale, &kept, &min, &opts.sri_cache, &opts.source_cache)
}

/// The run-scoped, area/locale-INDEPENDENT inputs a deploy needs, computed
/// once from an open handle and shared across every `(area, theme, locale)`
/// group of a `static deploy` fan-out (so the themes/modules/min-resolver
/// aren't re-derived per group). Cheap to clone the refs; the owned data is
/// held once by the caller.
pub struct DeployInputs {
    /// `root` of the checkout.
    pub root: PathBuf,
    /// All discovered themes as `(id, dir)` (`frontend/Vendor/name`).
    pub themes: Vec<(String, PathBuf)>,
    /// Enabled modules in config.php load order (di/view/less consumers).
    pub modules: Vec<ModuleRef>,
    /// The same set in registration (deployment) order.
    pub reg_modules: Vec<ModuleRef>,
    /// Every module (enabled or not) for the js/html translation scan — the
    /// real deploy's `ComponentRegistrar` sees all installed modules.
    pub scan_modules: Vec<super::jstranslation::ScanModule>,
    /// Every discovered language package (`ComponentRegistrar::LANGUAGE`) —
    /// the `_loadPackTranslation` source, invisible to the module and theme
    /// collectors.
    pub language_packs: Vec<super::jstranslation::LanguagePack>,
    /// The assembled `requirejs-min-resolver.js` body (theme-independent,
    /// unminified).
    pub min_resolver: String,
    /// Whether, and how, this run deploys minified js/css.
    pub minification: Minification,
    /// Whether this store's Magento_Csp ships the SubresourceIntegrity feature
    /// (`Storage\File`, the `sri-hashes.json` writer). Added in 2.4.7; absent
    /// on older stores, which then produce no `sri-hashes.json` at all.
    pub sri: SriLayout,
}

/// Extension points whose plugins we MODEL. An unrecognized plugin on one of
/// these certainly changes what a deploy produces, so it is a loud warning.
const MODELLED_TARGETS: &[&str] = &[
    "Magento\\Deploy\\Package\\Package",
    "Magento\\Deploy\\Package\\PackageFile",
    "Magento\\Framework\\View\\Design\\Fallback\\Rule\\ModularSwitch",
];

/// Plugins on an [`UNMODELLED_TARGETS`] type whose deploy effect we DO
/// reproduce, just not through a generic model of that extension point. They
/// are the `sri-hashes.json` pipeline: the per-area wipe before a CLI deploy,
/// the per-package accumulation, and the bundle phase — all implemented in
/// [`super::deploy`] and [`finalize_theme`]. Reporting them would train the
/// reader to ignore the very list that is supposed to catch a real divergence.
const RECOGNIZED_DEPLOY_PLUGINS: &[&str] = &[
    "Magento\\Csp\\Plugin\\RemoveAllAssetIntegrityHashes",
    "Magento\\Csp\\Plugin\\StoreAssetIntegrityHashes",
    "Magento\\Csp\\Plugin\\GenerateAssetIntegrity",
    "Magento\\Csp\\Plugin\\GenerateBundleAssetIntegrity",
    "Magento\\Csp\\Plugin\\GenerateMergedAssetIntegrity",
];

/// `Asset\Source` is not modelled as an extension point (it is one of the
/// [`UNMODELLED_TARGETS`]), but this ONE plugin on it is: it rewrites LESS
/// sources before they compile, and every Swissup Breeze stylesheet depends on
/// the rewrite ([`super::less::LessOrchestrator::with_modrtl`]).
const ASSET_SOURCE: &str = "Magento\\Framework\\View\\Asset\\Source";
const SWISSUP_MODRTL_PLUGIN: &str = "Swissup\\Rtl\\Plugin\\AssetSource";

/// Extension points on the deploy path that we do not model AT ALL. A plugin
/// here MAY change the output, but plugins on these types are common and often
/// deploy-irrelevant (Amasty hangs a runtime meta-tag plugin on
/// `Asset\Repository`), so warning unconditionally would be noise the reader
/// learns to skip — which is how a real divergence gets missed. These surface
/// under `--verbose` instead.
const UNMODELLED_TARGETS: &[&str] = &[
    "Magento\\Deploy\\Service\\DeployStaticContent",
    "Magento\\Deploy\\Service\\DeployPackage",
    "Magento\\Deploy\\Service\\Bundle",
    "Magento\\Deploy\\Collector\\Collector",
    "Magento\\Framework\\View\\Asset\\Source",
    "Magento\\Framework\\View\\Asset\\Repository",
    "Magento\\Framework\\App\\Utility\\Files",
];

/// What the modelled plugins do to a deploy, derived from the store's di.xml.
///
/// A third-party plugin on the deploy pipeline can change the file set, the
/// deployed paths, or the static fallback — and a pure-static tool cannot run
/// it. So we never assume: each effect applies only when the store's own merged
/// di.xml actually registers that plugin, enabled.
///
/// The three modelled today ship with Hyvä, which is why a Hyvä store's deploy
/// diverges so visibly without them: `web/tailwind/` (node_modules and all,
/// ~11k files per theme) is dropped from every package, and `Hyva_Email`'s
/// assets deploy at the THEME root rather than under `Hyva_Email/` — which in
/// turn makes their `@import 'source/lib/…'` resolve through the non-modular
/// fallback (`lib/web`) instead of the module's own tree.
#[derive(Debug, Clone, Default)]
pub struct DeployPluginEffects {
    /// Package-file path prefixes dropped from every package.
    pub exclude_prefixes: Vec<String>,
    /// Modules whose files deploy WITHOUT their `Vendor_Module/` path segment,
    /// i.e. at the theme root (`PackageFile::setModule('')`).
    pub unprefixed_modules: Vec<String>,
    /// Extra directories appended to the NON-modular static fallback, after
    /// `lib/web` (`ModularSwitch::getPatternDirs` `$result[] = …`).
    pub extra_web_dirs: Vec<PathBuf>,
    /// Plugins on a [`MODELLED_TARGETS`] type whose effect we do NOT model.
    pub unknown: Vec<String>,
    /// Plugins on an [`UNMODELLED_TARGETS`] type (`--verbose` notices).
    pub unmodelled_surface: Vec<String>,
    /// `Hyva\CompatModuleFallback`: `original module -> compat module dirs`, in
    /// registry order. A compat module's copy of a modular asset SHADOWS the
    /// original's — see [`super::less::CompatFallback`]. Empty unless the
    /// plugin is registered for this area.
    pub compat_modules: Vec<(String, Vec<PathBuf>)>,
    /// Theme paths (`Vendor/name`, area stripped) that make a theme "Hyvä" —
    /// `HyvaThemes`' `hyvaBaseThemes` argument. The compat fallback applies
    /// only when the DEPLOYED theme's chain intersects this set.
    pub hyva_base_themes: Vec<String>,
    /// `Swissup\Rtl\Plugin\AssetSource` is registered: every `// @modrtl`
    /// placeholder in a LESS source expands to Swissup_Rtl's direction-aware
    /// mixins — see [`super::less::LessOrchestrator::with_modrtl`].
    pub modrtl: bool,
}

impl DeployPluginEffects {
    fn tidy(&mut self) {
        for v in [&mut self.exclude_prefixes, &mut self.unprefixed_modules] {
            v.sort();
            v.dedup();
        }
        self.extra_web_dirs.sort();
        self.extra_web_dirs.dedup();
        self.unknown.sort();
        self.unknown.dedup();
        self.unmodelled_surface.sort();
        self.unmodelled_surface.dedup();
    }
}

/// Plugin effects PER AREA.
///
/// Area matters: a deploy plugin declared in `etc/frontend/di.xml` applies to
/// frontend packages only, and querying just the global config misses it
/// entirely — which is how `Hyva\CompatModuleFallback`'s `ModularSwitch` plugin
/// went unseen by both the modelling and the unmodelled-plugin warning.
#[derive(Debug, Clone, Default)]
pub struct AreaPluginEffects {
    per_area: Vec<(String, DeployPluginEffects)>,
    /// Used for an area we did not compute (never in practice — static deploy
    /// only has two).
    empty: DeployPluginEffects,
}

impl AreaPluginEffects {
    /// This area's effects (global base already merged in).
    pub fn for_area(&self, area: &str) -> &DeployPluginEffects {
        self.per_area
            .iter()
            .find(|(a, _)| a == area)
            .map(|(_, e)| e)
            .unwrap_or(&self.empty)
    }

    /// Every unmodelled plugin on a MODELLED extension point, deduped across
    /// areas, tagged with the areas it affects.
    pub fn unknown(&self) -> Vec<String> {
        self.collect(|e| &e.unknown)
    }

    /// Every plugin on a deploy-path type we do not model (`--verbose`).
    pub fn unmodelled_surface(&self) -> Vec<String> {
        self.collect(|e| &e.unmodelled_surface)
    }

    fn collect(&self, pick: impl Fn(&DeployPluginEffects) -> &Vec<String>) -> Vec<String> {
        let mut by_entry: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (area, eff) in &self.per_area {
            for entry in pick(eff) {
                by_entry.entry(entry.as_str()).or_default().push(area.as_str());
            }
        }
        by_entry
            .into_iter()
            .map(|(entry, areas)| format!("{entry} [{}]", areas.join(", ")))
            .collect()
    }
}

/// The `compatModules` argument of `Hyva\CompatModuleFallback\Model\CompatModuleRegistry`:
/// a list of `{original_module, compat_module}` pairs, which the registry folds
/// into `original -> [compat, …]` in declaration order. Resolved to the compat
/// modules' DIRECTORIES here, dropping any that is not installed (the plugin's
/// own `array_filter` over `getDir`).
fn compat_module_dirs(
    di: &magequery_core::DiExport,
    module_dir: &impl Fn(&str) -> Option<PathBuf>,
) -> Vec<(String, Vec<PathBuf>)> {
    use magequery_core::ArgValue;
    const REGISTRY: &str = "Hyva\\CompatModuleFallback\\Model\\CompatModuleRegistry";

    let mut out: Vec<(String, Vec<PathBuf>)> = Vec::new();
    for arg in di.arguments.iter().filter(|a| {
        a.type_name.as_str().trim_start_matches('\\') == REGISTRY && a.arg == "compatModules"
    }) {
        let ArgValue::Array(entries) = &arg.value else { continue };
        for entry in entries {
            let ArgValue::Array(fields) = &entry.value else { continue };
            let field = |name: &str| -> Option<&str> {
                fields.iter().find(|f| f.key == name).and_then(|f| match &f.value {
                    ArgValue::Scalar { text, .. } => Some(text.as_str()),
                    _ => None,
                })
            };
            let (Some(orig), Some(compat)) = (field("original_module"), field("compat_module"))
            else {
                continue;
            };
            let Some(dir) = module_dir(compat) else { continue };
            match out.iter_mut().find(|(m, _)| m == orig) {
                Some((_, dirs)) => dirs.push(dir),
                None => out.push((orig.to_string(), vec![dir])),
            }
        }
    }
    out
}

/// The `hyvaBaseThemes` argument of `Hyva\Theme\Service\HyvaThemes` — the keys
/// whose value is truthy (`keys(filter($hyvaBaseThemes))`).
fn hyva_base_themes(di: &magequery_core::DiExport) -> Vec<String> {
    use magequery_core::ArgValue;
    const SERVICE: &str = "Hyva\\Theme\\Service\\HyvaThemes";

    let mut out = Vec::new();
    for arg in di.arguments.iter().filter(|a| {
        a.type_name.as_str().trim_start_matches('\\') == SERVICE && a.arg == "hyvaBaseThemes"
    }) {
        let ArgValue::Array(items) = &arg.value else { continue };
        for item in items {
            let truthy = match &item.value {
                // PHP truthiness on the values this argument ever holds.
                ArgValue::Scalar { text, .. } => {
                    !matches!(text.trim(), "" | "0" | "false" | "null")
                }
                ArgValue::Null => false,
                _ => true,
            };
            if truthy {
                out.push(item.key.clone());
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Select the less.php dialect from the store's installed `wikimedia/less.php`
/// version, read straight from `vendor/composer/installed.json`.
///
/// The 5.x major is the less.js 3.13 port (parens-division, Magento 2.4.8+);
/// everything before it — 3.x on 2.4.7 stores, and the 1.x/2.x/4.x majors —
/// ports less.js 2.5.3 or earlier, all `math=always`. So the rule is simply
/// major < 5 ⇒ [`LessProfile::Magento247`]. If the package is not found (it is
/// always a Magento dependency, so this is unexpected) we keep the modern
/// default rather than guess an old dialect, and say so.
pub fn detect_less_profile(root: &Path) -> (super::less::LessProfile, Option<String>) {
    use super::less::LessProfile;
    let path = root.join("vendor").join("composer").join("installed.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return (LessProfile::Magento248, Some(format!("could not read {}", path.display())));
    };
    let Some(version) = installed_package_version(&text, "wikimedia/less.php") else {
        return (
            LessProfile::Magento248,
            Some("wikimedia/less.php not found in installed.json".to_string()),
        );
    };
    match major_version(&version) {
        Some(major) if major < 5 => (LessProfile::Magento247, None),
        Some(_) => (LessProfile::Magento248, None),
        None => (
            LessProfile::Magento248,
            Some(format!("could not parse wikimedia/less.php version {version:?}")),
        ),
    }
}

/// The `version` string of one package in `installed.json` (Composer 2 wraps
/// packages in `{"packages":[…]}`; Composer 1 is a bare array — both have the
/// same `{"name":…, "version":…}` objects, so a scan finds it either way).
fn installed_package_version(text: &str, name: &str) -> Option<String> {
    let needle = format!("\"name\":\"{name}\"");
    // Tolerate whitespace variants of the name field.
    let pos = text
        .find(&needle)
        .or_else(|| text.find(&format!("\"name\": \"{name}\"")))?;
    // The version field of the SAME object. Composer writes `"name"` before
    // `"version"`, so take the FIRST version field after the name (bounded, so
    // a name with no version does not borrow the next package's) — and only
    // fall back to a small backward window for the rare reversed order.
    let forward = &text[pos..(pos + 400).min(text.len())];
    for key in ["\"version\":\"", "\"version\": \""] {
        if let Some(i) = forward.find(key) {
            let rest = &forward[i + key.len()..];
            if let Some(j) = rest.find('"') {
                return Some(rest[..j].to_string());
            }
        }
    }
    None
}

/// The leading integer of a `vX.Y.Z` / `X.Y.Z` version, ignoring a `v` prefix.
fn major_version(version: &str) -> Option<u32> {
    version.trim_start_matches('v').split('.').next()?.parse().ok()
}

/// Read the store's merged di.xml — per area, so area-scoped `etc/<area>/di.xml`
/// declarations are seen — and derive the effects.
pub fn deploy_plugin_effects(magento: &magequery_core::Magento) -> AreaPluginEffects {
    use magequery_core::Area;
    let module_dir = |name: &str| -> Option<PathBuf> {
        magento.modules().iter().find(|m| m.name.as_str() == name).map(|m| m.path.clone())
    };

    let mut per_area = Vec::new();
    // `di_export(area)` is the base overlaid by that area's files, and is
    // cached per area, so this costs one build each rather than a re-merge.
    for (name, area) in [("frontend", Area::Frontend), ("adminhtml", Area::Adminhtml)] {
        let di = magento.di_export(area);
        let mut out = DeployPluginEffects::default();
        for p in di.plugins.iter().filter(|p| !p.disabled) {
            let target = p.target.as_str().trim_start_matches('\\');
            let modelled = MODELLED_TARGETS.contains(&target);
            if !modelled && !UNMODELLED_TARGETS.contains(&target) {
                continue;
            }
            let Some(class) = p.class.as_ref() else { continue };
            let class = class.as_str().trim_start_matches('\\');
            if class == SWISSUP_MODRTL_PLUGIN && target == ASSET_SOURCE {
                out.modrtl = true;
                continue;
            }
            if !modelled {
                if !RECOGNIZED_DEPLOY_PLUGINS.contains(&class) {
                    out.unmodelled_surface.push(format!("{class} (on {target})"));
                }
                continue;
            }
            match class {
                "Hyva\\CompatModuleFallback\\Plugin\\ViewFileOverride" => {
                    // Both halves come from DI arguments, so a store that
                    // registers no compat modules gets an inert effect.
                    out.compat_modules = compat_module_dirs(&di, &module_dir);
                    out.hyva_base_themes = hyva_base_themes(&di);
                }
                "Hyva\\Theme\\Plugin\\Deploy\\Package\\ExcludeTailwindPlugin" => {
                    out.exclude_prefixes.push("tailwind/".to_string());
                }
                "Hyva\\Email\\Plugin\\PackageFilePlugin" => {
                    out.unprefixed_modules.push("Hyva_Email".to_string());
                }
                "Hyva\\Email\\Plugin\\FallbackRulePlugin" => {
                    if let Some(dir) = module_dir("Hyva_Email") {
                        out.extra_web_dirs.push(dir.join("view").join("frontend").join("web"));
                    }
                }
                other => out.unknown.push(format!("{other} (on {target})")),
            }
        }
        out.tidy();
        per_area.push((name.to_string(), out));
    }
    AreaPluginEffects { per_area, empty: DeployPluginEffects::default() }
}

impl DeployInputs {
    /// Derive the shared inputs from an open handle.
    pub fn prepare(magento: &magequery_core::Magento, minify: MinifyRequest) -> Result<Self, FilesError> {
        let themes = magento.themes();
        let modules: Vec<ModuleRef> = magento
            .modules()
            .iter()
            .filter(|m| m.enabled)
            .map(|m| ModuleRef {
                name: m.name.to_string(),
                dir: m.path.clone(),
            })
            .collect();
        let reg_modules = registration_order(magento.root(), &modules);
        // All installed modules (enabled or not) for the phrase scan.
        let scan_modules: Vec<super::jstranslation::ScanModule> = magento
            .modules()
            .iter()
            .map(|m| super::jstranslation::ScanModule { dir: m.path.clone() })
            .collect();
        let language_packs = super::jstranslation::discover_language_packs(magento.root());
        let excludes = requirejs::min_resolver_excludes_from_magento(magento)?;
        let min_resolver = requirejs::min_resolver_code(&excludes);
        let minification = Minification::from_magento(magento, minify, &excludes, &modules)
            .map_err(|message| FilesError { entry: None, module: None, file: None, message })?;
        // `sri-hashes.json` is written by `Csp\…\SubresourceIntegrity\Storage\File`,
        // which Magento_Csp only gained in 2.4.7 — older stores (Csp enabled or
        // not) produce no such file. Gate on the writer class resolving.
        let sri = sri_layout(magento);
        Ok(DeployInputs {
            root: magento.root().to_path_buf(),
            themes,
            modules,
            reg_modules,
            scan_modules,
            language_packs,
            min_resolver,
            minification,
            sri,
        })
    }

    /// The theme dirs (roots) belonging to `area`, in discovery order.
    pub fn area_theme_dirs(&self, area: &str) -> Vec<PathBuf> {
        let prefix = format!("{area}/");
        self.themes
            .iter()
            .filter(|(id, _)| id.starts_with(&prefix))
            .map(|(_, dir)| dir.clone())
            .collect()
    }
}

/// The `js-translation.json` body for `(area, locale)` — theme-independent, so
/// compute once per group.
///
/// The js/html phrase scan (`extract_area_phrases`) is the expensive half, but
/// it only ever FILTERS the dictionary: with an empty dictionary the result is
/// `[]` no matter what the phrases are (the en_US case — no `i18n/en_US.csv`
/// ships). So build the dictionary FIRST (a cheap `i18n/<locale>.csv` stat
/// storm) and scan phrases only when it is non-empty. This skips the scan
/// outright for source-locale deploys, and — because this runs inside the
/// parallel group task — overlaps it across areas/groups when it is needed.
/// The area's extracted js/html phrase set — `DataProvider::getData` ignores
/// its `$themePath` argument, so this scan is theme-INDEPENDENT and is hoisted
/// out of the per-theme dictionary build (it is the expensive half).
pub fn area_phrases_for(
    inputs: &DeployInputs,
    area: &str,
) -> std::collections::HashSet<String> {
    super::jstranslation::extract_area_phrases(
        &inputs.root,
        area,
        &inputs.scan_modules,
        &inputs.area_theme_dirs(area),
    )
}

/// The deployed theme's own ancestry, as directories — what
/// `_loadThemeTranslation` walks for `i18n/<locale>.csv`.
fn theme_chain_dirs(inputs: &DeployInputs, area: &str, theme_id: &str) -> Vec<PathBuf> {
    theme_chain(area, theme_id, &inputs.themes)
        .map(|chain| {
            chain
                .iter()
                .filter_map(|t| {
                    inputs.themes.iter().find(|(tid, _)| tid == &t.id).map(|(_, d)| d.clone())
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The merged js-translation dictionary for one theme chain and locale.
fn js_dictionary(
    inputs: &DeployInputs,
    locale: &str,
    theme_chain_dirs: &[PathBuf],
) -> BTreeMap<String, String> {
    // The dictionary uses the ENABLED modules in config.php load order (the
    // real `Translate::_moduleList->getNames()`), NOT the wider registration
    // scan set — the identity-delete merge is order-sensitive.
    let dict_modules: Vec<super::jstranslation::ScanModule> = inputs
        .modules
        .iter()
        .map(|m| super::jstranslation::ScanModule { dir: m.dir.clone() })
        .collect();
    super::jstranslation::merged_dictionary(
        &dict_modules,
        &inputs.language_packs,
        theme_chain_dirs,
        locale,
    )
}

/// Whether any `(theme, locale)` here has a non-empty dictionary, i.e. whether
/// [`js_translation_for`] will consult the area's phrase set at all. When it
/// won't (a source-locale-only deploy, en_US), the scan — the expensive half —
/// can be skipped outright. The dictionary build is a cheap stat storm by
/// comparison, and `any` stops at the first non-empty one.
pub fn needs_area_phrases<'a>(
    inputs: &DeployInputs,
    area: &str,
    pairs: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> bool {
    pairs.into_iter().any(|(theme_id, locale)| {
        !js_dictionary(inputs, locale, &theme_chain_dirs(inputs, area, theme_id)).is_empty()
    })
}

/// `js-translation.json` for ONE deployed theme. The phrase SET is theme-
/// independent (`area_phrases`), but the DICTIONARY is not: `_loadThemeTranslation`
/// walks the deployed theme's own ancestry, so a child theme with its own
/// `i18n/<locale>.csv` emits different bytes than its parent. `area_phrases`
/// is only read when the dictionary is non-empty (see [`needs_area_phrases`]).
pub fn js_translation_for(
    inputs: &DeployInputs,
    locale: &str,
    theme_chain_dirs: &[PathBuf],
    area_phrases: &std::collections::HashSet<String>,
) -> String {
    let dict = js_dictionary(inputs, locale, theme_chain_dirs);
    if dict.is_empty() {
        // No translations for this locale => `[]`.
        return dictionary_json(&[]);
    }
    super::jstranslation::js_translation_json(&dict, area_phrases)
}

/// Phase A for one theme: the theme-independent render (source resolution +
/// per-file pipeline + requirejs + js-translation, where LESS compilation
/// dominates) and the theme-independent half of the bundle step.
fn prebuild_theme(
    inputs: &DeployInputs,
    area: &str,
    theme_id: &str,
    locale: &str,
    area_phrases: &std::collections::HashSet<String>,
    opts: &PlacementOptions,
) -> Result<PrebuiltPackage, FilesError> {
    // Per THEME: `_loadThemeTranslation` walks the deployed theme's own
    // ancestry, so a child with its own `i18n/<locale>.csv` gets different
    // bytes than its parent.
    let chain_dirs = theme_chain_dirs(inputs, area, theme_id);
    let js_translation = js_translation_for(inputs, locale, &chain_dirs, area_phrases);
    build_theme_prebundle(
        &inputs.root,
        area,
        theme_id,
        locale,
        &inputs.themes,
        &inputs.modules,
        &inputs.reg_modules,
        &inputs.min_resolver,
        &js_translation,
        &inputs.minification,
        opts,
    )
}

/// Place a sequence of themes exactly like one deploy sub-run for a single
/// `(area, locale)`: given theme order, ONE shared `.min`-sibling bundle
/// cache (blank-before-luma poisoning honored), the shared inputs, and the
/// area's phrase set. Collects every package; see [`build_group_each`] for
/// the streaming form the deploy uses.
pub fn build_group(
    inputs: &DeployInputs,
    area: &str,
    theme_ids: &[String],
    locale: &str,
    area_phrases: &std::collections::HashSet<String>,
    opts: &PlacementOptions,
) -> Result<Vec<ThemePackage>, FilesError> {
    let slots: std::sync::Mutex<Vec<Option<ThemePackage>>> =
        std::sync::Mutex::new((0..theme_ids.len()).map(|_| None).collect());
    build_group_each(inputs, area, theme_ids, locale, area_phrases, opts, |i, pkg| {
        slots.lock().expect("package slots")[i] = Some(pkg);
        Ok(())
    })?;
    Ok(slots
        .into_inner()
        .expect("package slots")
        .into_iter()
        .map(|p| p.expect("every theme finalized"))
        .collect())
}

/// [`build_group`], streaming: hand each finished package to `sink` (with its
/// index in `theme_ids`) as soon as it is ready, instead of holding the whole
/// group. Packages reach `sink` concurrently and in no particular order; the
/// index is how a caller restores theme order.
///
/// Three steps per theme:
///
/// - **A** ([`prebuild_theme`]) is independent per theme. Themes start in
///   order, at most one per pool thread in flight (built but not yet through
///   `sink`), so finished packages do not pile up in memory behind the disk.
/// - **B** ([`select_bundle_files`]) reads and mutates the group's ONE
///   `.min`-sibling cache, so it runs in theme order (blank-before-luma
///   poisoning preserved): theme `i` is selected as soon as A has finished for
///   themes `0..=i`. It is string-set work only.
/// - **C** ([`finalize_theme`] + `sink`) is independent again and is spawned
///   right after B, so writing early themes overlaps building later ones, and
///   a package's bytes are dropped once `sink` returns.
///
/// The result is identical to running A, B and C serially. The first error
/// stops new work and is returned once the in-flight tasks drain.
pub fn build_group_each<F>(
    inputs: &DeployInputs,
    area: &str,
    theme_ids: &[String],
    locale: &str,
    area_phrases: &std::collections::HashSet<String>,
    opts: &PlacementOptions,
    sink: F,
) -> Result<(), FilesError>
where
    F: Fn(usize, ThemePackage) -> Result<(), FilesError> + Sync,
{
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::mpsc::{self, TryRecvError};
    use std::sync::Mutex;

    let n = theme_ids.len();
    let failed = AtomicBool::new(false);
    let first_err: Mutex<Option<FilesError>> = Mutex::new(None);
    let fail = |e: FilesError| {
        failed.store(true, Ordering::Relaxed);
        first_err.lock().expect("first error").get_or_insert(e);
    };
    // Packages built but not yet written are the deploy's memory. Writing is
    // the bottleneck, so starting every theme at once only queues finished
    // packages in memory; start the next theme's build once fewer than
    // `window` of this group's packages are in flight. One per pool thread
    // keeps every thread busy and scales with the machine (a bigger host has
    // more threads and, as a rule, more memory). Themes start in index order,
    // so the in-order step never waits on a theme that was not started.
    let window = rayon::current_num_threads().max(1);
    let done = AtomicUsize::new(0); // packages finished (written, failed or skipped)
    let (failed, fail, sink, done) = (&failed, &fail, &sink, &done);

    rayon::in_place_scope(|s| {
        let (tx, rx) = mpsc::channel::<(usize, Result<PrebuiltPackage, FilesError>)>();
        let mut started = 0usize;
        let start_more = |started: &mut usize| {
            while *started < n && *started - done.load(Ordering::Acquire) < window {
                let (i, theme_id, tx) = (*started, &theme_ids[*started], tx.clone());
                s.spawn(move |_| {
                    if failed.load(Ordering::Relaxed) {
                        return;
                    }
                    let pre = prebuild_theme(inputs, area, theme_id, locale, area_phrases, opts);
                    let _ = tx.send((i, pre));
                });
                *started += 1;
            }
        };

        // The ordered step, on this thread. It must not BLOCK waiting for the
        // spawned work: under `--jobs 1` (or a pool whose every thread is a
        // group's consumer) nothing else would run it. So poll, and while
        // there is nothing to consume, run pending pool work ourselves.
        let mut pending: BTreeMap<usize, PrebuiltPackage> = BTreeMap::new();
        let mut next = 0usize;
        let mut min_cache = MinSiblingCache::new();
        while next < n && !failed.load(Ordering::Relaxed) {
            start_more(&mut started);
            match rx.try_recv() {
                Ok((i, Ok(pre))) => {
                    pending.insert(i, pre);
                    while let Some(pre) = pending.remove(&next) {
                        let kept = select_bundle_files(&pre, &mut min_cache);
                        let idx = next;
                        next += 1;
                        s.spawn(move |_| {
                            if !failed.load(Ordering::Relaxed) {
                                if let Err(e) =
                                    finalize_theme(
                                        pre,
                                        area,
                                        locale,
                                        &kept,
                                        &inputs.minification,
                                        &opts.sri_cache,
                                        &opts.source_cache,
                                    )
                                        .and_then(|pkg| sink(idx, pkg))
                                {
                                    fail(e);
                                }
                            }
                            done.fetch_add(1, Ordering::Release);
                        });
                    }
                }
                Ok((_, Err(e))) => fail(e),
                Err(TryRecvError::Empty) => match rayon::yield_now() {
                    Some(rayon::Yield::Executed) => {}
                    _ => std::thread::sleep(std::time::Duration::from_micros(200)),
                },
                // Unreachable while this loop holds `tx`; kept for clarity.
                Err(TryRecvError::Disconnected) => break,
            }
        }
    });

    match first_err.into_inner().expect("first error") {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Place a sequence of themes exactly like one deploy run: given order, one
/// shared `.min`-sibling bundle cache, one min-resolver assembly. The
/// `js-translation.json` is generated faithfully for the locale (empty `[]`
/// for locales without a dictionary, like en_US).
pub fn build_from_magento(
    magento: &magequery_core::Magento,
    area: &str,
    theme_ids: &[String],
    locale: &str,
    opts: &PlacementOptions,
) -> Result<Vec<ThemePackage>, FilesError> {
    let inputs = DeployInputs::prepare(magento, opts.minify)?;
    // Theme chain dirs for the dictionary: use the first theme's chain when
    // present, else no theme overlay. Theme i18n rarely differs; the extracted
    // set is theme-independent regardless.
    let pairs = theme_ids.iter().map(|t| (t.as_str(), locale));
    let area_phrases = if needs_area_phrases(&inputs, area, pairs) {
        area_phrases_for(&inputs, area)
    } else {
        Default::default()
    };
    build_group(&inputs, area, theme_ids, locale, &area_phrases, opts)
}

/// The deployed package root:
/// `<static root>/<area>/<Vendor>/<theme>/<locale>`.
pub fn package_dir(static_root: &Path, area: &str, theme_id: &str, locale: &str) -> PathBuf {
    let theme_path = theme_id
        .strip_prefix(&format!("{area}/"))
        .unwrap_or(theme_id);
    static_root.join(area).join(theme_path).join(locale)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> String {
        v.to_string()
    }

    // ---- json --------------------------------------------------------------

    /// PHP json_encode DEFAULT flags: `/` escaped, empty map = `[]` (the
    /// js-translation.json en_US bytes), object otherwise.
    #[test]
    fn php_default_json_escapes_slashes() {
        assert_eq!(php_json_encode_map_default(&[]), "[]");
        assert_eq!(dictionary_json(&[]), "[]");
        assert_eq!(
            php_json_encode_map_default(&[("a/b.js", "sha256-x/y=")]),
            r#"{"a\/b.js":"sha256-x\/y="}"#
        );
        assert_eq!(
            dictionary_json(&[("Add to Cart", "In den Warenkorb")]),
            r#"{"Add to Cart":"In den Warenkorb"}"#
        );
    }

    /// The Csp hash format over known bytes.
    #[test]
    fn sri_hash_format() {
        // sha256("") = e3b0c442... → base64 47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=
        assert_eq!(
            sri_hash(b""),
            "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU="
        );
    }

    // ---- deploy plugin effects ---------------------------------------------

    fn effects(entries: &[(&str, DeployPluginEffects)]) -> AreaPluginEffects {
        AreaPluginEffects {
            per_area: entries.iter().map(|(a, e)| (a.to_string(), e.clone())).collect(),
            empty: DeployPluginEffects::default(),
        }
    }

    /// A deploy plugin declared in `etc/frontend/di.xml` applies to frontend
    /// packages only, so effects are looked up PER AREA — reading one merged
    /// config would either miss it or apply it everywhere.
    #[test]
    fn effects_are_looked_up_per_area() {
        let front = DeployPluginEffects {
            exclude_prefixes: vec!["tailwind/".into()],
            ..Default::default()
        };
        let e = effects(&[("frontend", front), ("adminhtml", DeployPluginEffects::default())]);
        assert_eq!(e.for_area("frontend").exclude_prefixes, vec!["tailwind/".to_string()]);
        assert!(e.for_area("adminhtml").exclude_prefixes.is_empty());
        // An area we never computed must be inert, never a panic.
        assert!(e.for_area("crontab").exclude_prefixes.is_empty());
    }

    /// Diagnostics are deduped across areas and tagged with the areas they
    /// affect, so a plugin registered globally reads as one line, not two.
    #[test]
    fn diagnostics_dedupe_across_areas_and_name_them() {
        let one = DeployPluginEffects {
            unknown: vec!["Acme\\P (on T)".into()],
            unmodelled_surface: vec!["Acme\\Q (on U)".into()],
            ..Default::default()
        };
        let two = DeployPluginEffects {
            unknown: vec!["Acme\\P (on T)".into()],
            ..Default::default()
        };
        let e = effects(&[("frontend", one), ("adminhtml", two)]);
        assert_eq!(e.unknown(), vec!["Acme\\P (on T) [frontend, adminhtml]".to_string()]);
        assert_eq!(e.unmodelled_surface(), vec!["Acme\\Q (on U) [frontend]".to_string()]);
    }

    /// The two tiers are distinct: an unrecognized plugin on a MODELLED
    /// extension point is a warning, one on a deploy-path type we model nothing
    /// of is a `--verbose` notice, and the Csp plugins whose effect we DO
    /// reproduce are neither.
    #[test]
    fn target_tiers_are_classified_separately() {
        assert!(MODELLED_TARGETS.contains(&"Magento\\Deploy\\Package\\Package"));
        assert!(UNMODELLED_TARGETS.contains(&"Magento\\Deploy\\Service\\DeployStaticContent"));
        // No target may sit in both tiers, or its plugins would be reported twice.
        for t in MODELLED_TARGETS {
            assert!(!UNMODELLED_TARGETS.contains(t), "{t} is in both tiers");
        }
        // The sri pipeline is reproduced, so it must not be reported at all.
        assert!(RECOGNIZED_DEPLOY_PLUGINS.contains(&"Magento\\Csp\\Plugin\\StoreAssetIntegrityHashes"));
    }

    // ---- registration order ------------------------------------------------

    #[test]
    fn registration_order_prefers_autoload_files() {
        let td = tempfile::tempdir().unwrap();
        let r = td.path();
        let w = |rel: &str, content: &str| {
            let p = r.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, content).unwrap();
        };
        w("vendor/acme/module-b/registration.php", "<?php");
        w("vendor/acme/module-a/registration.php", "<?php");
        w("app/code/Zeta/Widgets/registration.php", "<?php");
        w("app/code/Alpha/Widgets/registration.php", "<?php");
        w(
            "vendor/composer/autoload_files.php",
            "<?php\nreturn array(\n\
             'h1' => $vendorDir . '/acme/module-b/registration.php',\n\
             'h2' => $vendorDir . '/acme/module-a/registration.php',\n\
             'h3' => $vendorDir . '/other/files.php',\n\
             );\n",
        );
        // Input in config.php-ish order (NOT registration order).
        let modules = vec![
            ModuleRef { name: s("Acme_A"), dir: r.join("vendor/acme/module-a") },
            ModuleRef { name: s("Zeta_Widgets"), dir: r.join("app/code/Zeta/Widgets") },
            ModuleRef { name: s("Acme_B"), dir: r.join("vendor/acme/module-b") },
            ModuleRef { name: s("Alpha_Widgets"), dir: r.join("app/code/Alpha/Widgets") },
        ];
        let ordered = registration_order(r, &modules);
        let names: Vec<&str> = ordered.iter().map(|m| m.name.as_str()).collect();
        // Composer packages first, in autoload_files order (b before a).
        assert_eq!(&names[..2], &["Acme_B", "Acme_A"]);
        // Then the app/code modules. `NonComposerComponentRegistration` globs
        // them with GLOB_NOSORT, so their relative order is the filesystem's
        // readdir order — asserting a specific one here would only pin this
        // machine's. What must hold is that both arrive, after the composer set.
        let rest: HashSet<&str> = names[2..].iter().copied().collect();
        assert_eq!(rest, HashSet::from(["Alpha_Widgets", "Zeta_Widgets"]));
    }

    // ---- resolution over a synthetic tree ----------------------------------

    /// A synthetic root exercising the collector layers for NON-js types.
    fn synth_root() -> tempfile::TempDir {
        let td = tempfile::tempdir().unwrap();
        let r = td.path();
        let w = |rel: &str, content: &str| {
            let p = r.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, content).unwrap();
        };
        // lib: root file, css/docs exclusion, a `.min` name (copied
        // verbatim, no sibling synthesis).
        w("lib/web/spacer.gif", "GIF-LIB");
        w("lib/web/css/docs/docs.less", "EXCLUDED");
        w("lib/web/legacy-build.min.js", "MIN-LIB");
        // module: base + area css, a partial, an i18n overlay of a css.
        w("app/code/Acme/Widgets/etc/module.xml", "<config/>");
        w("app/code/Acme/Widgets/view/base/web/css/w.css", "BASE-CSS");
        w("app/code/Acme/Widgets/view/frontend/web/css/_part.less", "PARTIAL");
        w("app/code/Acme/Widgets/view/frontend/web/img/logo.svg", "SVG-PLAIN");
        w(
            "app/code/Acme/Widgets/view/frontend/web/i18n/nl_NL/img/logo.svg",
            "SVG-NL",
        );
        // theme: overrides lib file; own plain css with a placeholder url;
        // module context override; theme i18n overlay.
        w("vendor/acme/theme-base/theme.xml", "<theme><title>B</title></theme>");
        w("vendor/acme/theme-base/web/spacer.gif", "GIF-THEME");
        w(
            "vendor/acme/theme-base/web/css/mail.css",
            "@import url(\"{{base_url_path}}/css/f.css\");",
        );
        w("vendor/acme/theme-base/Acme_Widgets/web/css/w.css", "THEME-CSS");
        w(
            "vendor/acme/theme-base/web/i18n/nl_NL/css/local.css",
            "NL-ONLY",
        );
        w("vendor/acme/theme-base/web/css/local.css", "PLAIN-LOCAL");
        td
    }

    fn refs(r: &Path) -> (Vec<(String, PathBuf)>, Vec<ModuleRef>) {
        (
            vec![(s("frontend/Acme/base"), r.join("vendor/acme/theme-base"))],
            vec![ModuleRef {
                name: s("Acme_Widgets"),
                dir: r.join("app/code/Acme/Widgets"),
            }],
        )
    }

    fn entry<'a>(entries: &'a [PackageEntry], path: &str) -> &'a PackageEntry {
        entries
            .iter()
            .find(|e| e.deployed == path)
            .unwrap_or_else(|| panic!("no entry {path}"))
    }

    /// Layering + skip rules: lib override keeps the lib POSITION with the
    /// theme SOURCE; partials skipped; css/docs pruned; `.min` names copied
    /// as-is with no sibling synthesis; theme context overrides module css.
    #[test]
    fn resolve_package_layers_and_skips() {
        let td = synth_root();
        let r = td.path();
        let (themes, modules) = refs(r);
        let chain = theme_chain("frontend", "Acme/base", &themes).unwrap();
        let entries = resolve_package(r, "frontend", &chain, &modules, "en_US", &[]);
        let paths: Vec<&str> = entries.iter().map(|e| e.deployed.as_str()).collect();

        // Theme override of a lib file: value = theme source, position = lib's.
        let spacer = entry(&entries, "spacer.gif");
        assert!(spacer.source.ends_with("theme-base/web/spacer.gif"));
        assert!(
            paths.iter().position(|p| *p == "spacer.gif").unwrap()
                < paths.iter().position(|p| *p == "Acme_Widgets/css/w.css").unwrap(),
            "lib position kept on theme override"
        );
        // Context override of the module css.
        assert!(entry(&entries, "Acme_Widgets/css/w.css")
            .source
            .ends_with("theme-base/Acme_Widgets/web/css/w.css"));
        // Partials and css/docs never deploy.
        assert!(!paths.iter().any(|p| p.contains("_part") || p.contains("css/docs")));
        // `.min` source name deploys verbatim; no plain sibling appears.
        assert!(paths.contains(&"legacy-build.min.js"));
        assert!(!paths.contains(&"legacy-build.js"));
        // Other locales' i18n overlays don't deploy for en_US.
        assert_eq!(
            entry(&entries, "css/local.css").source,
            r.join("vendor/acme/theme-base/web/css/local.css")
        );
    }

    /// The i18n overlay for a NON-js type: the nl_NL build resolves the
    /// module's translated svg and the theme's locale-only css.
    #[test]
    fn i18n_overlay_for_non_js_types() {
        let td = synth_root();
        let r = td.path();
        let (themes, modules) = refs(r);
        let chain = theme_chain("frontend", "Acme/base", &themes).unwrap();
        let nl = resolve_package(r, "frontend", &chain, &modules, "nl_NL", &[]);
        assert!(entry(&nl, "Acme_Widgets/img/logo.svg")
            .source
            .ends_with("i18n/nl_NL/img/logo.svg"));
        // The theme's own i18n overlay wins over its plain file…
        assert!(entry(&nl, "css/local.css").source.ends_with("i18n/nl_NL/css/local.css"));
        // …and the en_US build sees the plain file (asserted above).
        let en = resolve_package(r, "frontend", &chain, &modules, "en_US", &[]);
        assert!(entry(&en, "Acme_Widgets/img/logo.svg")
            .source
            .ends_with("frontend/web/img/logo.svg"));
    }

    /// End-to-end placement over the synthetic root: the plain-copy engine,
    /// the notation pass on a plain css, the generated artifacts and the
    /// sri map (js only, deployment order, escaped slashes).
    #[test]
    fn placement_end_to_end() {
        let td = synth_root();
        let r = td.path();
        let (themes, modules) = refs(r);
        let mut cache = MinSiblingCache::new();
        let pkg = build_theme(
            r,
            "frontend",
            "Acme/base",
            "en_US",
            &themes,
            &modules,
            &modules,
            "RESOLVER",
            "[]",
            &PlacementOptions::default(),
            &mut cache,
        )
        .expect("build");

        let by_path = |p: &str| {
            pkg.files
                .iter()
                .find(|f| f.path == p)
                .unwrap_or_else(|| panic!("no file {p}"))
        };
        // Plain copy.
        assert_eq!(&*by_path("spacer.gif").content, b"GIF-THEME");
        assert_eq!(by_path("spacer.gif").kind, PlacedKind::Copy);
        // The VariableNotation pass on a plain css.
        assert_eq!(
            String::from_utf8_lossy(&by_path("css/mail.css").content),
            "@import url(\"{{base_url_path}}frontend/Acme/base/{{locale}}/css/f.css\");"
        );
        assert_eq!(by_path("css/mail.css").kind, PlacedKind::CssProcessed);
        // Generated artifacts present.
        assert_eq!(&*by_path(DICTIONARY_FILE_NAME).content, b"[]");
        assert_eq!(&*by_path("requirejs-min-resolver.js").content, b"RESOLVER");
        assert!(by_path("requirejs-config.js").kind == PlacedKind::RequireJs);
        // sri rides on `pkg.sri`, never as a file inside the package: WHERE it
        // is written depends on the store's Csp, so the placement is the
        // caller's call.
        assert!(!pkg.files.iter().any(|f| f.path == SRI_HASHES_FILE_NAME));

        // PerPackage (newer Csp): `Integrity` walks every `.js` the package
        // published, so the min-resolver IS hashed — right after the config.
        // Exercised through the real writer, which is what the deploy calls.
        let pkg_dir = td.path().join("sri-out");
        std::fs::create_dir_all(&pkg_dir).unwrap();
        write_package_sri(&pkg_dir, &pkg.sri).expect("write package sri");
        let per_package =
            std::fs::read_to_string(pkg_dir.join(SRI_HASHES_FILE_NAME)).unwrap();
        assert!(per_package
            .contains(r#""frontend\/Acme\/base\/en_US\/legacy-build.min.js":"sha256-"#));
        assert!(!per_package.contains("spacer.gif"), "only .js is hashed");
        let a = per_package.find("legacy-build.min.js").unwrap();
        let b = per_package.find("requirejs-config.js").unwrap();
        let c = per_package.find("requirejs-min-resolver.js").unwrap();
        assert!(
            a < b && b < c,
            "deployment order: package js, then the generated config, then the min-resolver"
        );

        // PerArea (older Csp): collection hung off asset CREATION, which saw
        // the config and never the min-resolver.
        let per_area = sri_hashes_json(
            &pkg.sri
                .package
                .iter()
                .chain(pkg.sri.requirejs.iter())
                .chain(pkg.sri.bundles.iter())
                .cloned()
                .collect::<Vec<_>>(),
        );
        assert!(per_area.contains("requirejs-config.js"));
        assert!(
            !per_area.contains("requirejs-min-resolver.js"),
            "the older layout must not gain an entry the old mechanism could not see"
        );
    }

    #[test]
    fn no_less_and_no_js_bundle_skip_their_steps() {
        let td = synth_root();
        let r = td.path();
        // A trivial compilable LESS entry so the default build has a
        // LESS-compiled `.css` to skip under `--no-less`.
        std::fs::write(
            r.join("app/code/Acme/Widgets/view/frontend/web/css/lean.less"),
            ".lean { color: #fff; }\n",
        )
        .unwrap();
        let (themes, modules) = refs(r);

        // Control: the default build compiles LESS and emits bundles.
        let mut c1 = MinSiblingCache::new();
        let base = build_theme(
            r, "frontend", "Acme/base", "en_US", &themes, &modules, &modules, "RESOLVER",
            "[]", &PlacementOptions::default(), &mut c1,
        )
        .expect("build");
        assert!(
            base.files.iter().any(|f| f.kind == PlacedKind::LessCompiled),
            "fixture must compile some LESS by default"
        );
        assert!(
            base.files.iter().any(|f| f.kind == PlacedKind::Bundle),
            "fixture must bundle some JS by default"
        );

        // With --no-less + --no-js-bundle: neither step runs.
        let mut c2 = MinSiblingCache::new();
        let opts = PlacementOptions {
            no_less: true,
            no_js_bundle: true,
            ..PlacementOptions::default()
        };
        let lean = build_theme(
            r, "frontend", "Acme/base", "en_US", &themes, &modules, &modules, "RESOLVER",
            "[]", &opts, &mut c2,
        )
        .expect("build");
        assert!(
            !lean.files.iter().any(|f| f.kind == PlacedKind::LessCompiled),
            "--no-less must emit no LESS-compiled css"
        );
        assert!(
            !lean.files.iter().any(|f| f.kind == PlacedKind::Bundle)
                && !lean.files.iter().any(|f| f.path.starts_with("js/bundle/")),
            "--no-js-bundle must emit no bundles"
        );
        // Plain assets still copy (a Hyvä theme's Tailwind styles.css is one).
        assert!(lean.files.iter().any(|f| f.path == "spacer.gif"));
        assert!(lean.files.iter().any(|f| f.path == "css/mail.css"));
    }

    /// One run's locales share LESS compiles: the second locale is served from
    /// the cache and places byte-identical css, keyed per (area, theme, entry).
    #[test]
    fn less_cache_shares_compiles_across_locales() {
        let td = synth_root();
        let r = td.path();
        std::fs::write(
            r.join("app/code/Acme/Widgets/view/frontend/web/css/lean.less"),
            "@c: #fff; .lean { color: @c; }\n",
        )
        .unwrap();
        let (themes, modules) = refs(r);
        let opts = PlacementOptions::default();
        let build = |locale: &str| {
            let mut c = MinSiblingCache::new();
            build_theme(
                r, "frontend", "Acme/base", locale, &themes, &modules, &modules, "RESOLVER",
                "[]", &opts, &mut c,
            )
            .expect("build")
        };
        let less_css = |pkg: &ThemePackage| -> Vec<(String, Vec<u8>)> {
            pkg.files
                .iter()
                .filter(|f| f.kind == PlacedKind::LessCompiled)
                .map(|f| (f.path.clone(), f.content.to_vec()))
                .collect()
        };

        let en = build("en_US");
        let cached = opts.less_cache.0.lock().unwrap().len();
        assert!(cached > 0, "the first locale must populate the cache");
        let nl = build("nl_NL");
        assert_eq!(
            opts.less_cache.0.lock().unwrap().len(),
            cached,
            "a second locale must reuse every entry, not add new ones"
        );
        assert_eq!(less_css(&en), less_css(&nl));
        assert!(less_css(&en).iter().any(|(_, css)| css.starts_with(b".lean")));

        // Fresh options are a fresh run: nothing carries over.
        assert_eq!(PlacementOptions::default().less_cache.0.lock().unwrap().len(), 0);
    }

    /// A LESS entry that will not compile must not sink the package: a real
    /// `setup:static-content:deploy` logs the `ContentProcessorException` and
    /// deploys everything else, leaving no file for it. Third-party stylesheets
    /// that compile on no install exist in the wild (Hyva_Email's
    /// `email-inline.less`), so the failure has to be a per-entry warning.
    #[test]
    fn broken_less_entry_warns_and_deploys_the_rest() {
        let td = synth_root();
        let r = td.path();
        std::fs::write(
            r.join("app/code/Acme/Widgets/view/frontend/web/css/broken.less"),
            "@import 'no/such/_partial.less';\n",
        )
        .unwrap();
        let (themes, modules) = refs(r);
        let mut cache = MinSiblingCache::new();
        let pkg = build_theme(
            r,
            "frontend",
            "Acme/base",
            "en_US",
            &themes,
            &modules,
            &modules,
            "RESOLVER",
            "[]",
            &PlacementOptions::default(),
            &mut cache,
        )
        .expect("a broken LESS entry must not fail the build");

        // No file for the entry that would not compile...
        assert!(!pkg.files.iter().any(|f| f.path == "Acme_Widgets/css/broken.css"));
        // ...but a warning naming it, carrying the compiler's diagnostic.
        let warn = pkg
            .warnings
            .iter()
            .find(|(logical, _)| logical.contains("broken"))
            .expect("the failure is reported as a warning");
        assert!(warn.1.contains("no/such/_partial.less"), "diagnostic kept: {}", warn.1);
        // ...and the rest of the package is untouched.
        assert!(pkg.files.iter().any(|f| f.path == "spacer.gif"));
        assert!(!pkg.sri.package.is_empty());
    }

    #[test]
    fn less_profile_from_installed_json_version() {
        use super::super::less::LessProfile;
        let td = tempfile::tempdir().unwrap();
        let r = td.path();
        let write_installed = |ver: &str| {
            let p = r.join("vendor/composer/installed.json");
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(
                p,
                format!(
                    r#"{{"packages":[{{"name":"magento/framework","version":"103.0.0"}},{{"name":"wikimedia/less.php","version":"{ver}"}}]}}"#
                ),
            )
            .unwrap();
        };

        // 3.x / older majors are the less.js 2.5.3 dialect (math=always).
        write_installed("v3.2.1");
        assert_eq!(detect_less_profile(r).0, LessProfile::Magento247);
        write_installed("1.8.2");
        assert_eq!(detect_less_profile(r).0, LessProfile::Magento247);
        write_installed("v4.3.0");
        assert_eq!(detect_less_profile(r).0, LessProfile::Magento247);
        // 5.x is the modern parens-division dialect.
        write_installed("v5.5.1");
        assert_eq!(detect_less_profile(r).0, LessProfile::Magento248);

        // Package absent, or file missing: keep the modern default, with a note
        // (never silently assume an old dialect).
        std::fs::write(
            r.join("vendor/composer/installed.json"),
            r#"{"packages":[{"name":"magento/framework","version":"103.0.0"}]}"#,
        )
        .unwrap();
        let (profile, note) = detect_less_profile(r);
        assert_eq!(profile, LessProfile::Magento248);
        assert!(note.is_some(), "an unexpected absence must be surfaced");
    }

    #[test]
    fn package_dir_shape() {
        assert_eq!(
            package_dir(Path::new("/srv/pub/static"), "frontend", "Magento/luma", "en_US"),
            PathBuf::from("/srv/pub/static/frontend/Magento/luma/en_US")
        );
    }

    /// The transitional Csp's post-processor saves into the area's repository;
    /// the newer one into the package's. Whitespace must not matter.
    #[test]
    fn the_transitional_integrity_post_processor_is_told_apart() {
        let transitional = "$area = explode('/', $package->getPath())[0];\n\
                            $this->repositoryPool->get($area)->saveBunch($collectedData);";
        assert!(saves_into_area_repository(transitional));
        assert!(saves_into_area_repository("$area = explode( '/' , $package->getPath() )[0];"));
        let newer = "$this->repositoryPool->get($package->getPath())->saveBunch($collectedData);";
        assert!(!saves_into_area_repository(newer));
    }

    #[test]
    fn source_cache_reads_a_file_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.js");
        std::fs::write(&path, b"ONE\xff").unwrap();
        let cache = SourceCache::default();
        let first = cache.read(&path).unwrap();
        assert_eq!(&*first, b"ONE\xff");
        // Clones share the map, and a later read is the same allocation, not
        // a second look at the disk.
        std::fs::write(&path, b"TWO").unwrap();
        let again = cache.clone().read(&path).unwrap();
        assert!(std::sync::Arc::ptr_eq(&first, &again));
        // The text form replaces invalid UTF-8 and leaves the bytes alone.
        assert_eq!(&*cache.read_text(&path).unwrap(), "ONE\u{fffd}");
        assert_eq!(&*cache.read(&path).unwrap(), b"ONE\xff");
        assert!(cache.read(&dir.path().join("missing.js")).is_err());
        assert_eq!(&*SourceCache::default().read(&path).unwrap(), b"TWO");
    }

    /// Minified mode: names are signed on the full static path, content comes
    /// from a shipped `.min` twin when the module-relative lookup finds one,
    /// and two files landing on one name keep the earlier position.
    #[test]
    fn minify_package_signs_names_and_prefers_twins() {
        use super::super::minification::Flags;
        let min = Minification::new(Flags { js: true, css: true }, Flags::NONE, &["/libx/".to_string()], &[]);
        let f = |path: &str, body: &str| PlacedFile {
            path: path.into(),
            content: body.as_bytes().into(),
            kind: PlacedKind::Copy,
            source: None,
        };
        let files = vec![
            f("a.js", "var answer = 1 + 1;\n"),
            f("libx/p.js", "PLAIN"),
            f("libx/p.min.js", "MIN"),
            f("b.js", "PLAIN-B"),
            f("b.min.js", "BMIN"),
            f("Vendor_M/js/c.js", "var c = 2;\n"),
            f("Vendor_M/js/d.js", "PLAIN-D"),
            f("Vendor_M/js/d.min.js", "DMIN"),
            f("x.png", "PNG"),
        ];
        let modules: HashSet<&str> = ["Vendor_M"].into_iter().collect();
        let mut fallbacks = Vec::new();
        let out = minify_package(files, "frontend/V/t/en_US", &modules, &min, &MinifyCache::default(), &mut fallbacks);
        let got: Vec<(&str, &str, PlacedKind)> =
            out.iter().map(|p| (p.path.as_str(), std::str::from_utf8(&p.content).unwrap(), p.kind)).collect();
        assert_eq!(got[0].0, "a.min.js");
        assert_eq!(got[0].2, PlacedKind::Minified);
        assert_ne!(got[0].1, "var answer = 1 + 1;\n");
        assert_eq!(&got[1..5], &[
            // excluded on the full path, so plain — but its content resolves
            // through the module-relative twin lookup
            ("libx/p.js", "MIN", PlacedKind::Copy),
            ("libx/p.min.js", "MIN", PlacedKind::Copy),
            // one file at the earlier position, the twin's bytes, unminified
            ("b.min.js", "BMIN", PlacedKind::Copy),
            ("Vendor_M/js/c.min.js", got[4].1, PlacedKind::Minified),
        ]);
        assert_eq!(&got[5..], &[("Vendor_M/js/d.min.js", "DMIN", PlacedKind::Copy), ("x.png", "PNG", PlacedKind::Copy)]);
        assert!(fallbacks.is_empty());
    }

    #[test]
    fn sri_cache_reuses_copies_only() {
        let file = |content: &[u8], kind, source: Option<&str>| PlacedFile {
            path: "js/x.js".into(),
            content: content.into(),
            kind,
            source: source.map(PathBuf::from),
        };
        let cache = SriCache::default();
        let shared = cache.clone();
        let a = file(b"AAA", PlacedKind::Copy, Some("/src/x.js"));
        assert_eq!(cache.hash(&a), sri_hash(b"AAA"));
        // A clone shares the map: the same source is served from the memo.
        assert_eq!(shared.hash(&a), sri_hash(b"AAA"));
        assert_eq!(cache.0.lock().unwrap().len(), 1);
        // A length mismatch (broken "verbatim" invariant) is rehashed.
        assert_eq!(cache.hash(&file(b"BBBB", PlacedKind::Copy, Some("/src/x.js"))), sri_hash(b"BBBB"));
        // Derived kinds are never memoized.
        let generated = file(b"CCC", PlacedKind::Bundle, None);
        assert_eq!(cache.hash(&generated), sri_hash(b"CCC"));
        assert_eq!(cache.0.lock().unwrap().len(), 1);
    }
}
