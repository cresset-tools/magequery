//! `magecommand static deploy` — the finale: reproduce a whole
//! `setup:static-content:deploy` run over a **per-theme locale matrix**,
//! fanning out the independent `(area, theme, locale)` package builds across
//! rayon while honoring the one cross-theme dependency (the shared
//! `.min`-sibling bundle cache). Library-first: this module plans and builds;
//! the CLI in `lib.rs` renders/writes.
//!
//! ## The matrix
//!
//! Positional locales are the DEFAULT locale set. A `--theme id:loc,loc`
//! overrides that one theme's locales; a bare `--theme id` inherits the
//! defaults; no `--theme` at all means Magento's default deployable set —
//! every registered physical theme (`Options::THEME` default `['all']`,
//! `PackagePool` iterates the theme collection; a theme deploys only in the
//! area it belongs to). `--area` restricts which areas run (default: all,
//! matching `Options::AREA` default `['all']`).
//!
//! ## The work grouping (and why)
//!
//! The `.min`-sibling cache lives on the deploy's Bundle service and poisons
//! plain names for LATER themes in the same sub-run (blank-before-luma: real
//! effect on `vimeo/player.js` etc.). Every golden was captured as an
//! independent per-`(area, locale)` `scd` invocation, so the faithful — and
//! trivially deterministic — unit of work is the **`(area, locale)` group**:
//! its themes build sequentially (given order) sharing one fresh cache
//! ([`super::files::build_group`]); different groups are fully independent
//! (disjoint output paths, disjoint caches) and fan out across rayon. Thus
//! the parallel deploy is byte-identical to a forced-serial one, and the
//! blank-before-luma ordering is preserved WITHIN each group regardless of
//! completion order.
//!
//! ## Scope of the shared cache (a deliberate divergence)
//!
//! Real Magento shares ONE `Bundle` `$excludedCache` across the WHOLE
//! `setup:static-content:deploy` process — every area AND every locale — so in
//! a single combined `bin/magento` invocation a `.min` sibling seen in the
//! first-processed package poisons the plain name for every later package,
//! across areas and locales alike. We scope the shared cache to the
//! `(area, locale)` group instead. This is intentional: it makes fan-out
//! trivially deterministic (a run-global cache would reintroduce completion-
//! order dependence), and it matches how every golden was captured — as an
//! independent per-`(area, locale)` `scd`. The one observable consequence is
//! that a combined `static deploy en_US fr_FR` (or frontend+adminhtml at once)
//! keeps a `.min`-shadowed plain file (e.g. `vimeo/player.js`) in each group's
//! first theme, whereas one real combined `bin/magento` command keeps it in at
//! most a single package. It equals N separate per-`(area, locale)` real
//! deploys, NOT one combined command.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use rayon::prelude::*;

use super::files::{self, DeployInputs, PlacementOptions, Symlink, ThemePackage};

/// Magento's allowed-locale set — the curated `Locale\Config::$_allowedLocales`
/// list (`array_keys(Setup\Lists::getLocaleList())` before the ICU-availability
/// filter, which only ever REMOVES entries, so this stays a safe superset of
/// what any given install accepts). `setup:static-content:deploy` runs every
/// `--language` value through `Validator\Locale::isValid` in `InputValidator`
/// and aborts on an unknown code before doing any work; we mirror that. Sorted
/// for `binary_search`.
const ALLOWED_LOCALES: &[&str] = &[
    "af_ZA",    "ar_DZ",    "ar_EG",    "ar_KW",    "ar_MA",    "ar_SA",    "az_Latn_AZ",    "be_BY",
    "bg_BG",    "bn_BD",    "bs_Latn_BA",    "ca_ES",    "cs_CZ",    "cy_GB",    "da_DK",    "de_AT",
    "de_CH",    "de_DE",    "de_LU",    "el_GR",    "en_AU",    "en_CA",    "en_GB",    "en_IE",
    "en_NZ",    "en_US",    "es_AR",    "es_BO",    "es_CL",    "es_CO",    "es_CR",    "es_ES",
    "es_MX",    "es_PA",    "es_PE",    "es_US",    "es_VE",    "et_EE",    "eu_ES",    "fa_IR",
    "fi_FI",    "fil_PH",    "fr_BE",    "fr_CA",    "fr_CH",    "fr_FR",    "fr_LU",    "gl_ES",
    "gu_IN",    "he_IL",    "hi_IN",    "hr_HR",    "hu_HU",    "id_ID",    "is_IS",    "it_CH",
    "it_IT",    "ja_JP",    "ka_GE",    "km_KH",    "ko_KR",    "lo_LA",    "lt_LT",    "lv_LV",
    "mk_MK",    "mn_Cyrl_MN",    "ms_Latn_MY",    "ms_MY",    "nb_NO",    "nl_BE",    "nl_NL",    "nn_NO",
    "pl_PL",    "pt_BR",    "pt_PT",    "ro_RO",    "ru_RU",    "sk_SK",    "sl_SI",    "sq_AL",
    "sr_Cyrl_RS",    "sr_Latn_RS",    "sv_FI",    "sv_SE",    "sw_KE",    "th_TH",    "tr_TR",    "uk_UA",
    "vi_VN",    "zh_Hans_CN",    "zh_Hant_HK",    "zh_Hant_TW",
];

/// Is `loc` a locale `setup:static-content:deploy` would accept? Rejecting an
/// unknown code here also blocks a locale carrying path separators / `..`,
/// which [`files::package_dir`] would otherwise splice verbatim into the output
/// path (a deploy writing outside `--out`).
pub fn is_allowed_locale(loc: &str) -> bool {
    ALLOWED_LOCALES.binary_search(&loc).is_ok()
}

/// How the shared bundle-cache `.min`-sibling ordering is resolved — the
/// `magecommand static deploy --order` choice, as a typed value for in-process
/// callers.
#[derive(Debug, Clone)]
pub enum Order {
    /// Deterministic byte-sorted ordering (no minification probe).
    Sorted,
    /// Probe real minification, using the given scratch dir (`None` = the static
    /// root itself).
    Probe(Option<PathBuf>),
}

/// A whole `setup:static-content:deploy` run as a linkable request. Mirrors the
/// `magecommand static deploy` CLI arguments so an in-process caller (e.g.
/// magebuild) gets byte-identical matrix orchestration without shelling out.
#[derive(Debug, Clone)]
pub struct DeployRequest {
    /// The positional/default locale set — at least one required.
    pub locales: Vec<String>,
    /// Theme matrix entries: a bare/area-qualified `id`, or `id:loc1,loc2` to
    /// override that theme's locales. Empty ⇒ every discovered theme with the
    /// default locales.
    pub themes: Vec<String>,
    /// Area include filter (`frontend` / `adminhtml`); empty ⇒ both.
    pub areas: Vec<String>,
    /// Static-root override; `None` ⇒ `<root>/pub/static`.
    pub out: Option<PathBuf>,
    /// Bundle `.min`-sibling ordering strategy.
    pub order: Order,
    /// Don't walk theme `<parent>` fallbacks when discovering the default set.
    pub no_parent: bool,
    /// `deployed_version.txt` contents written once at the static root; `None` ⇒
    /// don't write it (never an invented timestamp).
    pub deployed_version: Option<String>,
    /// rayon job cap: `None` ⇒ rayon default, `Some(1)` ⇒ serial.
    pub jobs: Option<usize>,
    /// Skip gzip/brotli pre-compression of text assets.
    pub no_compress: bool,
    /// Skip LESS compilation — the deploy emits no `.css` for `.less` entry
    /// points (plain `.css`, incl. a Hyvä theme's pre-built Tailwind
    /// `styles.css`, is still copied). Magento's `--no-less`.
    pub no_less: bool,
    /// Skip the `js/bundle/bundle<N>.js` generation step. Magento's
    /// `--no-js-bundle`. (Hyvä doesn't use RequireJS bundles.)
    pub no_js_bundle: bool,
    /// Accept Magento's `--no-html-minify` for parity — a no-op here:
    /// magecommand byte-copies `.html` templates and never minifies them, so
    /// this is already the behavior.
    pub no_html_minify: bool,
    /// Materialize pure-copy files as relative symlinks to source instead of
    /// byte copies (see [`Symlink`]). Default [`Symlink::None`].
    pub symlink: Symlink,
    /// Whether js/css deploy minified: from the store's config by default
    /// (see [`super::minification`]).
    pub minify: super::minification::MinifyRequest,
}

/// The result of [`deploy_to_disk`] — everything the CLI renders, so an
/// in-process caller can report identically.
#[derive(Debug, Clone)]
pub struct DeploySummary {
    /// The static root everything was written under.
    pub static_root: PathBuf,
    /// The planned `(area, locale)` groups, in build order.
    pub groups: Vec<Group>,
    /// Themes dropped for a dangling `<parent>` chain (non-fatal diagnostics).
    pub skipped: Vec<SkippedTheme>,
    /// Per-`(area, theme, locale)` placement stats.
    pub stats: Vec<TupleStat>,
    /// Wall-clock of the execute (write-to-disk) phase.
    pub elapsed: std::time::Duration,
    /// Plugins on an extension point we DO model whose effect we do not
    /// recognize — these certainly change the output, so the CLI always warns.
    pub plugin_warnings: Vec<String>,
    /// Plugins on a deploy-path type we do not model at all. Often
    /// deploy-irrelevant, so the CLI surfaces them only under `--verbose`.
    pub plugin_notices: Vec<String>,
}

/// Reproduce a whole `setup:static-content:deploy` run over the
/// theme × locale × area matrix, writing every package under the static root.
/// This is the one in-process entry point: `magecommand static deploy` and
/// magebuild both call it, and the CLI adds only argument parsing and result
/// rendering on top. Fatal problems (bad root, invalid locale/area, an empty
/// plan, a write failure) return `Err`; a theme skipped for a dangling parent
/// chain is a non-fatal [`DeploySummary::skipped`] entry.
pub fn deploy_to_disk(root: &Path, req: &DeployRequest) -> anyhow::Result<DeploySummary> {
    use anyhow::Context as _;

    if req.locales.is_empty() {
        anyhow::bail!("no locales given — pass at least one, e.g. `static deploy en_US`");
    }
    for a in &req.areas {
        if a != "frontend" && a != "adminhtml" {
            anyhow::bail!("--area must be `frontend` and/or `adminhtml`, got `{a}`");
        }
    }

    let root = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
    let magento = magequery_core::Magento::open(&root)
        .with_context(|| format!("not a Magento root: {}", root.display()))?;

    let static_root = match &req.out {
        Some(dir) => dir.clone(),
        None => root.join("pub").join("static"),
    };

    // Parse the theme matrix: `id` or `id:loc1,loc2`.
    let theme_specs: Vec<ThemeSpec> = req
        .themes
        .iter()
        .map(|raw| match raw.split_once(':') {
            Some((id, locs)) => ThemeSpec {
                id: id.to_string(),
                locales: Some(
                    locs.split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect(),
                ),
            },
            None => ThemeSpec { id: raw.to_string(), locales: None },
        })
        .collect();

    let inputs = DeployInputs::prepare(&magento, req.minify).map_err(|e| anyhow::anyhow!("{e}"))?;
    for w in inputs.minification.warnings() {
        eprintln!("{} {w}", crate::style::stderr::warning("warning:"));
    }
    let Plan { groups, skipped } = plan(&inputs, &req.locales, &theme_specs, &req.areas, req.no_parent)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    if groups.is_empty() {
        // Every candidate theme was skipped (dangling parent chain) or the area
        // filter matched nothing — fold the skip reasons into the error so the
        // diagnostic survives even without a summary to carry it.
        if skipped.is_empty() {
            anyhow::bail!("nothing to deploy (no theme matches the area filter)");
        }
        let detail = skipped
            .iter()
            .map(|s| format!("{} ({})", s.id, s.reason))
            .collect::<Vec<_>>()
            .join("; ");
        anyhow::bail!("nothing to deploy — every candidate theme was skipped: {detail}");
    }

    let order_mode = match &req.order {
        Order::Sorted => super::bundle::OrderMode::Sorted,
        Order::Probe(scratch) => {
            let scratch = scratch.clone().unwrap_or_else(|| static_root.clone());
            std::fs::create_dir_all(&scratch)
                .with_context(|| format!("create probe scratch {}", scratch.display()))?;
            super::bundle::OrderMode::probe(scratch)
        }
    };
    // File-set exclusions contributed by DI plugins on `Deploy\Package\Package`
    // (Hyva's tailwind drop). Read from THIS store's di.xml, never assumed.
    let plugins = files::deploy_plugin_effects(&magento);
    let (plugin_warnings, plugin_notices) = (plugins.unknown(), plugins.unmodelled_surface());
    // Which less.php dialect the store runs — decides the math mode. An
    // unexpected detection (package absent/unparseable) is surfaced, not
    // silently defaulted.
    let (less_profile, less_note) = files::detect_less_profile(&root);
    if let Some(note) = less_note {
        eprintln!(
            "{} assuming less.php 5.x (parens-division) — {note}",
            crate::style::stderr::warning("warning:")
        );
    }
    let opts = PlacementOptions {
        compress: !req.no_compress,
        order: order_mode,
        plugins,
        no_less: req.no_less,
        no_js_bundle: req.no_js_bundle,
        symlink: req.symlink,
        less_profile,
        sri_cache: files::SriCache::default(),
        less_cache: files::LessCache::default(),
        source_cache: files::SourceCache::default(),
        dir_links: files::DirLinks::default(),
        minify: req.minify,
        minify_cache: Default::default(),
    };

    // deployed_version.txt — ONE file at the static root, written first (only
    // with an explicit version, never an invented timestamp).
    if let Some(version) = &req.deployed_version {
        std::fs::create_dir_all(&static_root)
            .with_context(|| format!("mkdir {}", static_root.display()))?;
        let p = static_root.join(files::DEPLOYED_VERSION_FILE_NAME);
        std::fs::write(&p, version.as_bytes())
            .with_context(|| format!("write {}", p.display()))?;
    }

    let started = std::time::Instant::now();
    let stats = execute_to_disk(&inputs, &groups, &static_root, &opts, req.jobs)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let elapsed = started.elapsed();

    Ok(DeploySummary {
        static_root,
        groups,
        skipped,
        stats,
        elapsed,
        plugin_warnings,
        plugin_notices,
    })
}

/// One requested theme with its resolved locale set.
#[derive(Debug, Clone)]
pub struct ThemeSpec {
    /// Bare theme id (`Magento/luma`) or area-qualified (`frontend/Magento/luma`).
    pub id: String,
    /// `None` = inherit the default locale set; `Some` = this theme's override.
    pub locales: Option<Vec<String>>,
}

/// A planned unit of work: the themes of one area+locale, built together with
/// one shared bundle cache in the given order.
#[derive(Debug, Clone)]
pub struct Group {
    pub area: String,
    pub locale: String,
    /// Area-qualified theme ids (`frontend/Magento/blank`), in build order.
    pub theme_ids: Vec<String>,
}

/// A discovered theme dropped from the **default** (all-themes) deploy because
/// its `theme.xml` `<parent>` fallback chain dangles — an ancestor is absent on
/// disk (e.g. a project theme inheriting from a Hyvä/vendor theme that isn't
/// installed). Per the project's Error-vs-Diagnostic split, a single broken
/// theme is a diagnostic, not a fatal error: the rest of the run proceeds. An
/// explicitly-named `--theme` still fails loud (you named it).
#[derive(Debug, Clone)]
pub struct SkippedTheme {
    /// Area-qualified id (`adminhtml/Vendor/theme`).
    pub id: String,
    /// Why it was skipped (the theme-chain error message).
    pub reason: String,
}

/// The output of [`plan`]: the deployable `(area, locale)` groups plus any
/// discovered themes skipped for a dangling parent chain.
#[derive(Debug, Clone)]
pub struct Plan {
    pub groups: Vec<Group>,
    pub skipped: Vec<SkippedTheme>,
}

/// Per-package placement stats (the deploy summary rows) — no bytes retained,
/// so a large matrix stays memory-bounded when [`execute_to_disk`] writes each
/// group as it finishes.
#[derive(Debug, Clone)]
pub struct TupleStat {
    pub area: String,
    pub theme: String,
    pub locale: String,
    pub output: PathBuf,
    pub files: usize,
    pub bytes: usize,
    pub copied: usize,
    pub css_processed: usize,
    pub less_compiled: usize,
    pub requirejs: usize,
    pub bundles: usize,
    /// Files minified for a minified-mode deploy.
    pub minified: usize,
    /// Compiler warnings `(logical path, message)`.
    pub warnings: Vec<(String, String)>,
    /// `(deployed path, why)` of minified-mode files shipped unminified.
    pub minify_fallbacks: Vec<(String, String)>,
}

/// A deploy planning/execution error.
pub type DeployError = super::less::LessDeployError;

fn err(message: String) -> DeployError {
    DeployError {
        entry: None,
        module: None,
        file: None,
        message,
    }
}

/// Area of a discovered/qualified theme id — the segment before the first `/`.
fn area_of(id: &str) -> Option<&str> {
    id.split_once('/').map(|(a, _)| a)
}

/// Normalize a theme id to its area-qualified form, given the discovered set.
/// A bare `Magento/luma` resolves to whichever area's theme matches (there is
/// only ever one physical theme per `Vendor/name` per area on a stock
/// install); an already-qualified id passes through if it exists.
fn qualify(id: &str, themes: &[(String, PathBuf)]) -> Result<String, DeployError> {
    if area_of(id).is_some_and(|a| a == "frontend" || a == "adminhtml") {
        // already qualified
        if themes.iter().any(|(tid, _)| tid == id) {
            return Ok(id.to_string());
        }
        return Err(err(format!("theme not found on disk: {id}")));
    }
    let matches: Vec<&String> = themes
        .iter()
        .map(|(tid, _)| tid)
        .filter(|tid| tid.strip_prefix("frontend/").is_some_and(|r| r == id)
            || tid.strip_prefix("adminhtml/").is_some_and(|r| r == id))
        .collect();
    match matches.len() {
        0 => Err(err(format!(
            "theme not found on disk: {id} (try an area-qualified id like frontend/{id})"
        ))),
        1 => Ok(matches[0].clone()),
        _ => Err(err(format!(
            "ambiguous theme {id} across areas: {}; qualify it (e.g. frontend/{id})",
            matches.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
        ))),
    }
}

/// Build the deploy plan (the ordered list of `(area, locale)` groups) from
/// the matrix. `default_locales` is the positional locale set; `theme_specs`
/// empty ⇒ all discovered themes with the defaults. `areas` is the include
/// filter (empty ⇒ both frontend and adminhtml).
pub fn plan(
    inputs: &DeployInputs,
    default_locales: &[String],
    theme_specs: &[ThemeSpec],
    areas: &[String],
    no_parent: bool,
) -> Result<Plan, DeployError> {
    let area_ok = |a: &str| areas.is_empty() || areas.iter().any(|x| x == a);
    let mut skipped: Vec<SkippedTheme> = Vec::new();

    // Validate every requested locale against Magento's allowed set before any
    // work (real SCD's InputValidator does this) — and, as a corollary, reject
    // a locale that would escape the output root as a path segment.
    let mut to_check: Vec<&String> = default_locales.iter().collect();
    for spec in theme_specs {
        if let Some(locs) = &spec.locales {
            to_check.extend(locs.iter());
        }
    }
    for loc in to_check {
        if !is_allowed_locale(loc) {
            return Err(err(format!(
                "'{loc}' is not a valid locale — pass a supported code like en_US \
                 (Magento's info:language:list)"
            )));
        }
    }

    // Resolve the requested (theme, locales) list — preserving order.
    let resolved: Vec<(String, Vec<String>)> = if theme_specs.is_empty() {
        // Default deployable set: every discovered theme, default locales.
        // A discovered theme whose `<parent>` chain dangles (an ancestor absent
        // on disk) would abort the entire multi-theme/locale run when its
        // package is built — so validate the chain here and skip the broken
        // theme with a diagnostic instead, mirroring Magento (an unresolvable
        // parent is left unlinked; the rest still deploys). Any theme reaching a
        // missing ancestor is dropped, so no child is left orphaned.
        let mut v = Vec::with_capacity(inputs.themes.len());
        for (id, _) in &inputs.themes {
            if let Some(area) = area_of(id) {
                if let Err(e) = super::less::theme_chain(area, id, &inputs.themes) {
                    skipped.push(SkippedTheme { id: id.clone(), reason: e.message });
                    continue;
                }
            }
            v.push((id.clone(), default_locales.to_vec()));
        }
        v
    } else {
        let mut v = Vec::with_capacity(theme_specs.len());
        for spec in theme_specs {
            let id = qualify(&spec.id, &inputs.themes)?;
            let locales = match &spec.locales {
                // An explicitly-named theme resolving to no locales is a
                // footgun (`--theme id:` with a trailing colon / shell-stripped
                // list) — fail loudly instead of silently dropping it.
                Some(l) if l.is_empty() => {
                    return Err(err(format!(
                        "theme {} has an empty locale override — nothing to deploy for it",
                        spec.id
                    )));
                }
                Some(l) => l.clone(),
                None => default_locales.to_vec(),
            };
            // Real quick-strategy SCD always deploys a child theme's ancestors
            // too (PackagePool retains the parent; QuickDeploy's
            // `parentCompilationRequested` defaults on). `--no-parent` opts out
            // (Magento's NO_PARENT). Emit the chain root-first so a parent
            // poisons the child's `.min` siblings before the child is built.
            if !no_parent {
                if let Some(area) = area_of(&id) {
                    let chain = super::less::theme_chain(area, &id, &inputs.themes)?;
                    for anc in chain.iter().rev() {
                        v.push((anc.id.clone(), locales.clone()));
                    }
                    continue;
                }
            }
            v.push((id, locales));
        }
        v
    };

    if resolved.iter().all(|(_, l)| l.is_empty()) {
        return Err(err(
            "no locales to deploy (pass at least one positional locale, e.g. en_US)".into(),
        ));
    }

    // Group by (area, locale), preserving theme insertion order within a group.
    // BTreeMap key orders groups deterministically (area, then locale).
    let mut groups: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for (id, locales) in &resolved {
        let Some(area) = area_of(id) else { continue };
        if !area_ok(area) {
            continue;
        }
        for locale in locales {
            let entry = groups.entry((area.to_string(), locale.clone())).or_default();
            if !entry.contains(id) {
                entry.push(id.clone());
            }
        }
    }

    let groups = groups
        .into_iter()
        .map(|((area, locale), theme_ids)| Group {
            area,
            locale,
            theme_ids,
        })
        .collect();
    Ok(Plan { groups, skipped })
}

/// The js/html phrase set of every area in `groups` that needs one — the
/// expensive half of `js-translation.json`. It depends on the area only
/// (`DataProvider::getData` ignores its theme), so each area is scanned ONCE
/// for the whole run rather than once per locale group, and an area whose
/// themes and locales all have an empty dictionary (an en_US-only deploy) is
/// not scanned at all — see [`files::needs_area_phrases`].
///
/// Computed before the groups fan out, not lazily inside them: the scan runs
/// its own rayon fan-out, and a pool thread blocked on a lazy cell while the
/// initializer is running could steal a task that waits on that same cell.
fn area_phrase_sets(
    inputs: &DeployInputs,
    groups: &[Group],
) -> Vec<(String, HashSet<String>)> {
    let mut areas: Vec<&str> = Vec::new();
    for g in groups {
        if !areas.contains(&g.area.as_str()) {
            areas.push(&g.area);
        }
    }
    areas
        .into_par_iter()
        .map(|area| {
            let pairs = groups
                .iter()
                .filter(|g| g.area == area)
                .flat_map(|g| g.theme_ids.iter().map(|t| (t.as_str(), g.locale.as_str())));
            let set = if files::needs_area_phrases(inputs, area, pairs) {
                files::area_phrases_for(inputs, area)
            } else {
                Default::default()
            };
            (area.to_string(), set)
        })
        .collect()
}

/// Wrap a fan-out closure in the requested thread pool. `--jobs 1` forces
/// serial (the determinism baseline); `None`/0 uses the global rayon pool.
fn with_pool<F, T>(jobs: Option<usize>, run: F) -> Result<T, DeployError>
where
    F: FnOnce() -> Result<T, DeployError> + Send,
    T: Send,
{
    match jobs {
        Some(n) if n >= 1 => {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(n)
                .build()
                .map_err(|e| err(format!("thread pool: {e}")))?;
            pool.install(run)
        }
        _ => run(),
    }
}

/// `<static root>/<area>/sri-hashes.json` — the ONE integrity file per AREA
/// (`Csp\Model\SubresourceIntegrity\Storage\File::resolveFilePath`, whose
/// `$context` is the area name), never a per-package artifact.
///
/// The OLDER Csp layout only; the newer one writes a `sri-hashes.json` inside
/// each package directory instead (see [`DeployInputs::sri_per_package`]).
pub fn area_sri_path(static_root: &std::path::Path, area: &str) -> PathBuf {
    static_root.join(area).join(files::SRI_HASHES_FILE_NAME)
}

/// Execute the plan and WRITE each package under `static_root` as soon as it
/// is finalized — the memory-bounded path the CLI uses: a package's bytes live
/// only from its build until its write, and writing early themes overlaps
/// building later ones (see [`files::build_group_each`]). Fan-out over groups
/// and, within a group, over themes; writes are to disjoint package dirs so
/// they never race. Returns per-`(area, theme, locale)` stats.
pub fn execute_to_disk(
    inputs: &DeployInputs,
    groups: &[Group],
    static_root: &std::path::Path,
    opts: &PlacementOptions,
    jobs: Option<usize>,
) -> Result<Vec<TupleStat>, DeployError> {
    // Per group: the stat rows plus this group's contribution to its area's
    // `sri-hashes.json`. `par_iter().map().collect()` preserves group order, so
    // the accumulated integrity entries land in the run's deployment order —
    // the order a real deploy's successive `saveBunch` calls produce.
    type GroupOut = (Vec<TupleStat>, Vec<(String, files::PackageSri)>);
    let collected: Vec<GroupOut> = with_pool(jobs, || {
        let phrases = area_phrase_sets(inputs, groups);
        let out = groups
            .par_iter()
            .map(|g| {
                let area_phrases = &phrases
                    .iter()
                    .find(|(a, _)| *a == g.area)
                    .expect("phrase set for every planned area")
                    .1;
                // Each package is written the moment it is finalized (while
                // later themes are still building) and its bytes dropped
                // then; only its stat row and sri entries are kept, slotted by
                // theme index so the group's output order stays the plan's.
                let slots: std::sync::Mutex<Vec<Option<(TupleStat, files::PackageSri)>>> =
                    std::sync::Mutex::new((0..g.theme_ids.len()).map(|_| None).collect());
                files::build_group_each(
                    inputs,
                    &g.area,
                    &g.theme_ids,
                    &g.locale,
                    area_phrases,
                    opts,
                    |i, pkg| {
                        let row = write_and_post_process(inputs, g, &pkg, static_root, opts)?;
                        slots.lock().expect("package slots")[i] = Some((row, pkg.sri));
                        Ok(())
                    },
                )?;
                let mut rows = Vec::with_capacity(g.theme_ids.len());
                let mut sri = Vec::with_capacity(g.theme_ids.len());
                for slot in slots.into_inner().expect("package slots") {
                    let (row, pkg_sri) = slot.expect("every package written");
                    rows.push(row);
                    sri.push((g.area.clone(), pkg_sri));
                }
                Ok((rows, sri))
            })
            .collect::<Result<Vec<_>, DeployError>>()?;
        if opts.symlink == Symlink::IdenticalDirs {
            settle_dir_links(&opts.dir_links)?;
        }
        Ok(out)
    })?;

    // The OLDER Csp's layout: one `sri-hashes.json` per area at the static
    // root. `RemoveAllAssetIntegrityHashes` wipes each area's file before a CLI
    // deploy and the run then accumulates into it, so writing exactly this
    // run's entries reproduces the result. Each SRI phase runs across EVERY
    // package before the next starts, so the file lists all packages' published
    // js, THEN all their `requirejs-config.js`, THEN all their bundles — not
    // one package's three phases at a time. (`requirejs-min-resolver.js` is
    // absent here: this mechanism collected on asset creation and never saw
    // it.)
    let mut by_area: Vec<(String, Vec<&files::PackageSri>)> = Vec::new();
    for (_, groups_sri) in &collected {
        for (area, pkg_sri) in groups_sri {
            match by_area.iter_mut().find(|(a, _)| a == area) {
                Some((_, acc)) => acc.push(pkg_sri),
                None => by_area.push((area.clone(), vec![pkg_sri])),
            }
        }
    }
    // Only when the store's Csp ships the SRI writer (2.4.7+); older stores
    // produce no `sri-hashes.json`.
    for (area, pkgs) in by_area
        .iter()
        .filter(|_| inputs.sri == files::SriLayout::PerArea)
    {
        let entries: Vec<(String, String)> = pkgs
            .iter()
            .flat_map(|p| p.package.iter())
            .chain(pkgs.iter().flat_map(|p| p.requirejs.iter()))
            .chain(pkgs.iter().flat_map(|p| p.bundles.iter()))
            .cloned()
            .collect();
        let path = area_sri_path(static_root, area);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| err(format!("mkdir {}: {e}", parent.display())))?;
        }
        std::fs::write(&path, files::sri_hashes_json(&entries))
            .map_err(|e| err(format!("write {}: {e}", path.display())))?;
    }

    Ok(collected.into_iter().flat_map(|(rows, _)| rows).collect())
}

/// Put one finished package on disk the way the real deploy does, and return
/// its stat row: the files, then `CssUrls` (which runs AFTER the package is on
/// disk, as Magento does, because its "does this url resolve?" checks read the
/// static tree), then — on the newer Csp — the package's own
/// `sri-hashes.json`. Packages are independent here: `CssUrls` consults only
/// this package and the never-deployed `Magento/base/default` ladder, so
/// packages may be written in any order and concurrently.
fn write_and_post_process(
    inputs: &DeployInputs,
    g: &Group,
    pkg: &files::ThemePackage,
    static_root: &std::path::Path,
    opts: &PlacementOptions,
) -> Result<TupleStat, DeployError> {
    use files::PlacedKind as K;

    let target = files::package_dir(static_root, &g.area, &pkg.theme, &g.locale);
    if opts.symlink == Symlink::IdenticalDirs {
        // The css url pass runs BEFORE writing here: a directory can only be
        // linked to an identical one if its final bytes are known up front, and
        // the pass's result can differ per package (step 3 is per locale).
        let in_memory: Vec<(String, Option<PathBuf>, &[u8])> = pkg
            .files
            .iter()
            .map(|f| (f.path.clone(), f.source.clone(), &*f.content))
            .collect();
        let rewritten: std::collections::HashMap<String, String> =
            super::cssurls::rewrite_package_css_in_memory(
                &in_memory,
                static_root,
                &g.area,
                &pkg.theme_path,
                &g.locale,
                &inputs.minification,
            )
            .into_iter()
            .collect();
        write_package(pkg, &target, opts.symlink, &rewritten, &opts.dir_links)?;
    } else {
        let none = std::collections::HashMap::new();
        write_package(pkg, &target, opts.symlink, &none, &opts.dir_links)?;
        let css_files: Vec<(String, Option<PathBuf>)> =
            pkg.files.iter().map(|f| (f.path.clone(), f.source.clone())).collect();
        super::cssurls::process_package(
            &css_files,
            &target,
            static_root,
            &g.area,
            &pkg.theme_path,
            &g.locale,
            &inputs.minification,
        )
        .map_err(|e| err(format!("css url post-process: {e}")))?;
    }
    // `Csp\…\PostProcessor\Integrity` runs per package and saves under
    // `$package->getPath()`, so the file is a sibling of the js it covers. It
    // holds only this package's entries.
    if inputs.sri == files::SriLayout::PerPackage {
        files::write_package_sri(&target, &pkg.sri)
            .map_err(|e| err(format!("write package sri-hashes.json: {e}")))?;
    }
    Ok(TupleStat {
        area: g.area.clone(),
        // Bare `Vendor/name` (the area is a separate field).
        theme: pkg.theme_path.clone(),
        locale: g.locale.clone(),
        output: target,
        files: pkg.files.len(),
        bytes: pkg.bytes(),
        copied: pkg.count(K::Copy),
        css_processed: pkg.count(K::CssProcessed),
        less_compiled: pkg.count(K::LessCompiled),
        requirejs: pkg.count(K::RequireJs),
        bundles: pkg.count(K::Bundle),
        minified: pkg.count(K::Minified),
        warnings: pkg.warnings.clone(),
        minify_fallbacks: pkg.minify_fallbacks.clone(),
    })
}

/// Write one theme package to `target` (the real deploy's per-package
/// `bundle` clear, then every file in write order). Mirrors the CLI's
/// `static files` writer. Under [`Symlink::ToSource`], a [`PlacedKind::Copy`]
/// file lands as a relative symlink to its source instead of a byte copy;
/// every other kind is always a real file.
fn write_package(
    pkg: &ThemePackage,
    target: &std::path::Path,
    symlink: Symlink,
    rewritten: &std::collections::HashMap<String, String>,
    dir_links: &files::DirLinks,
) -> Result<(), DeployError> {
    // A previous `--symlink dir` run may have left directory SYMLINKS at any
    // depth, and nothing may be written THROUGH one (that would change the
    // package it points at). The mkdir pass below replaces any link it meets
    // with a real directory; the bundle dir is only cleared when it is real.
    let bundle_dir = target.join(super::bundle::BUNDLE_JS_DIR);
    let is_symlink =
        |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink());
    if bundle_dir.is_dir()
        && !is_symlink(&bundle_dir)
        && !bundle_dir.parent().is_some_and(is_symlink)
    {
        std::fs::remove_dir_all(&bundle_dir)
            .map_err(|e| err(format!("clear {}: {e}", bundle_dir.display())))?;
    }
    // Create every directory ONCE up front (a package's ~1600 files share ~100
    // dirs). Each file's parent AND its ancestors, sorted so a parent always
    // precedes its children: then every directory is exactly one `mkdir`
    // (EEXIST on a re-deploy). A per-dir `create_dir_all` in hash order first
    // failed on missing parents and re-`stat`ed existing ones — directory
    // operations are the contended cost of a deploy. Then the writes themselves
    // are independent (distinct paths) and I/O-bound, so fan them out: writing a
    // package is otherwise a serial syscall storm on the deploy's critical path.
    if symlink != Symlink::None || !pkg.files.is_empty() {
        std::fs::create_dir_all(target)
            .map_err(|e| err(format!("mkdir {}: {e}", target.display())))?;
    }
    // Symlink modes compute each link relative to its parent, so they need the
    // package dir as an ABSOLUTE base (a relative `target` would yield a
    // relative-to-cwd link parent and a wrong `..` count). Canonicalize it ONCE
    // — the per-file `src` canonicalize below is the only other realpath.
    let target_abs = match symlink {
        Symlink::ToSource | Symlink::IdenticalDirs => {
            target.canonicalize().unwrap_or_else(|_| target.to_path_buf())
        }
        Symlink::None => PathBuf::new(),
    };
    // `--symlink dir`: a directory identical to one this run already deployed
    // (at the highest level where it matches) is not written at all, nor is
    // anything under it; [`settle_dir_links`] makes it a link once the run is
    // done. Only its parent is created here.
    let linked = if symlink == Symlink::IdenticalDirs {
        plan_dir_links(pkg, rewritten, &target_abs, dir_links)
    } else {
        HashSet::new()
    };
    let is_linked = |path: &str| {
        !linked.is_empty() && path.match_indices('/').any(|(i, _)| linked.contains(&path[..i]))
    };
    let mut dirs: BTreeSet<&Path> = BTreeSet::new();
    let real_parents = pkg
        .files
        .iter()
        .filter(|f| !is_linked(&f.path))
        .filter_map(|f| Path::new(&f.path).parent())
        .chain(linked.iter().filter_map(|d| Path::new(*d).parent()));
    for parent in real_parents {
        let mut p = Some(parent);
        // Stop at the first already-known dir: its ancestors are known too.
        while let Some(d) = p.filter(|d| !d.as_os_str().is_empty()) {
            if !dirs.insert(d) {
                break;
            }
            p = d.parent();
        }
    }
    for d in &dirs {
        let dir = target.join(d);
        match std::fs::create_dir(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                match std::fs::symlink_metadata(&dir) {
                    Ok(m) if m.is_dir() => {}
                    // A directory link from an earlier `--symlink dir` run: this
                    // package needs a real directory here.
                    Ok(m) if m.file_type().is_symlink() => remove_link(&dir)
                        .and_then(|()| std::fs::create_dir(&dir))
                        .map_err(|e| err(format!("mkdir {}: {e}", dir.display())))?,
                    _ => return Err(err(format!("mkdir {}: {e}", dir.display()))),
                }
            }
            Err(e) => return Err(err(format!("mkdir {}: {e}", dir.display()))),
        }
    }
    pkg.files.par_iter().filter(|f| !is_linked(&f.path)).try_for_each(|f| {
        let path = target.join(&f.path);
        match (symlink, &f.source) {
            // A pure copy in symlink mode: point a RELATIVE symlink at the
            // source instead of writing its bytes. Remove any prior entry first
            // so a re-deploy is idempotent AND so we never write THROUGH a
            // symlink a previous run left (which would clobber the vendor file).
            (Symlink::ToSource, Some(src)) => {
                let src_abs = src.canonicalize().unwrap_or_else(|_| src.clone());
                let link_parent = match std::path::Path::new(&f.path).parent() {
                    Some(p) if !p.as_os_str().is_empty() => target_abs.join(p),
                    _ => target_abs.clone(),
                };
                let rel = relative_path(&link_parent, &src_abs);
                replace_existing(&path, || symlink_file(&rel, &path)).map_err(|e| {
                    err(format!("symlink {} -> {}: {e}", path.display(), rel.display()))
                })
            }
            // A derived file, or symlinking off: a real byte copy into a NEW
            // file. `create_new` (O_EXCL) also fails on a leftover symlink from a
            // previous `--symlink` run, so the write never goes THROUGH a link
            // into the vendor source; on such a re-deploy the entry is removed
            // and the create retried.
            _ => replace_existing(&path, || write_new(&path, content_of(f, rewritten)))
                .map_err(|e| err(format!("write {}: {e}", path.display()))),
        }
    })
}

/// Run `create` — an exclusive create of `path` — and, only if an entry is
/// already there, remove it and try once more. On a fresh target this is one
/// syscall per file instead of an `unlink` (ENOENT) plus the create: directory
/// entry operations are the dominant cost of writing ~300k files.
fn replace_existing(
    path: &Path,
    create: impl Fn() -> std::io::Result<()>,
) -> std::io::Result<()> {
    match create() {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            std::fs::remove_file(path)?;
            create()
        }
        r => r,
    }
}

/// The [`Symlink::IdenticalDirs`] plan for one package: the package-relative
/// directories that match one already deployed, and so are not written.
///
/// Every directory gets a content key, bottom-up: SHA-256 over its files'
/// names and contents and its subdirectories' names and keys. A pure copy is
/// keyed by its source file instead of its bytes (its bytes ARE the source's,
/// and hashing every copy would cost more than it saves); anything derived or
/// rewritten by a hash of its content. Then top-down, each top-level directory
/// is looked up: a match becomes a link, and only a directory that does NOT
/// match is descended into — so each link sits at the highest level possible.
/// Every directory that is written for real is registered for later packages.
fn plan_dir_links<'a>(
    pkg: &'a ThemePackage,
    rewritten: &std::collections::HashMap<String, String>,
    target_abs: &Path,
    dir_links: &files::DirLinks,
) -> HashSet<&'a str> {
    use sha2::Digest as _;
    let mut files_in: std::collections::HashMap<&str, Vec<&files::PlacedFile>> =
        std::collections::HashMap::new();
    let mut children: std::collections::HashMap<&str, BTreeSet<&str>> =
        std::collections::HashMap::new();
    let mut tops: BTreeSet<&str> = BTreeSet::new();
    for f in &pkg.files {
        let Some((dir, _)) = f.path.rsplit_once('/') else { continue };
        files_in.entry(dir).or_default().push(f);
        // Register the dir and its ancestors as parent → child edges.
        let mut d = dir;
        loop {
            match d.rsplit_once('/') {
                Some((parent, _)) => {
                    if !children.entry(parent).or_default().insert(d) {
                        break;
                    }
                    d = parent;
                }
                None => {
                    tops.insert(d);
                    break;
                }
            }
        }
    }
    // Bottom-up keys: deepest directories first.
    let mut all: Vec<&str> = files_in.keys().chain(children.keys()).copied().collect();
    all.sort();
    all.dedup();
    all.sort_by_key(|d| std::cmp::Reverse(d.matches('/').count()));
    let mut keys: std::collections::HashMap<&str, [u8; 32]> = std::collections::HashMap::new();
    for d in all {
        let mut h = sha2::Sha256::new();
        let mut fs: Vec<&files::PlacedFile> = files_in.get(d).cloned().unwrap_or_default();
        fs.sort_by(|a, b| a.path.cmp(&b.path));
        for f in fs {
            h.update(b"F");
            h.update(&f.path.as_bytes()[d.len() + 1..]);
            h.update([0]);
            match (&f.source, f.kind == files::PlacedKind::Copy && !rewritten.contains_key(&f.path))
            {
                (Some(src), true) => {
                    h.update(b"S");
                    h.update(src.as_os_str().as_encoded_bytes());
                    h.update([0]);
                    h.update((f.content.len() as u64).to_le_bytes());
                }
                _ => {
                    h.update(b"C");
                    h.update(sha2::Sha256::digest(content_of(f, rewritten)));
                }
            }
        }
        for c in children.get(d).into_iter().flatten() {
            h.update(b"D");
            h.update(&c.as_bytes()[d.len() + 1..]);
            h.update([0]);
            h.update(keys[c]);
        }
        keys.insert(d, h.finalize().into());
    }
    dir_links.record(keys.iter().map(|(d, k)| (target_abs.join(d), *k)));
    // Top-down: link at the highest match, descend only where none.
    let mut linked = HashSet::new();
    let mut stack: Vec<&str> = tops.into_iter().rev().collect();
    while let Some(d) = stack.pop() {
        match dir_links.claim(keys[d], &target_abs.join(d)) {
            Some(_) => {
                linked.insert(d);
            }
            None => stack.extend(children.get(d).into_iter().flatten().rev()),
        }
    }
    linked
}

/// Finish a [`Symlink::IdenticalDirs`] run: put every real copy in its
/// canonical place and make the links, so the layout does not depend on which
/// package happened to be written first.
///
/// During the run the FIRST directory written with some content holds the real
/// copy and later identical ones are skipped. Canonically, the real copy of
/// each content is the one at the smallest path, and every other directory with
/// that content is a link to it at the highest level where it matches. (That
/// smallest copy never sits under a linked ancestor: the ancestor's own target
/// would hold an identical copy at a smaller path.) Every content has exactly
/// one real copy either way, so this only moves real directories (one `rename`
/// each, never a copy), then creates each link once.
fn settle_dir_links(dir_links: &files::DirLinks) -> Result<(), DeployError> {
    let files::DirLinkState { owners, mut dirs } = dir_links.take();
    // `Path` orders by component, so sorting gives every directory before its
    // descendants, and the first directory seen with a content is its smallest.
    dirs.sort();
    let mut canon_owner: std::collections::HashMap<[u8; 32], &Path> =
        std::collections::HashMap::new();
    for (d, k) in &dirs {
        canon_owner.entry(*k).or_insert(d);
    }
    // Where each content's real copy is now; moving a directory carries its
    // real subdirectories along, so their entries are re-rooted with it.
    let mut physical = owners;
    let mut under_link: Option<&Path> = None;
    let mut links: Vec<(&Path, &Path)> = Vec::new();
    for (d, k) in &dirs {
        if under_link.is_some_and(|l| d.starts_with(l)) {
            continue;
        }
        let owner = canon_owner[k];
        if owner != d.as_path() {
            links.push((d, owner));
            under_link = Some(d);
            continue;
        }
        let Some(from) = physical.get(k).cloned() else {
            return Err(err(format!("settle links: no deployed copy of {}", d.display())));
        };
        if from == *d {
            continue;
        }
        // The canonical spot was skipped this run, so anything there is left
        // over from an earlier deploy.
        if std::fs::symlink_metadata(d).is_ok() {
            remove_entry(d).map_err(|e| err(format!("clear {}: {e}", d.display())))?;
        }
        std::fs::rename(&from, d)
            .map_err(|e| err(format!("move {} -> {}: {e}", from.display(), d.display())))?;
        for p in physical.values_mut() {
            if let Ok(rest) = p.strip_prefix(&from) {
                *p = d.join(rest);
            }
        }
    }
    // Distinct paths in directories that now all exist: independent, and
    // directory entry operations are the deploy's contended cost.
    links.par_iter().try_for_each(|(l, owner)| {
        let rel = relative_path(l.parent().unwrap_or(l), owner);
        replace_dir_entry(l, || symlink_dir(&rel, l))
            .map_err(|e| err(format!("symlink {} -> {}: {e}", l.display(), rel.display())))
    })
}

/// Remove whatever entry is at `path`: a directory tree, a file, or a link.
fn remove_entry(path: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(path)?.is_dir() {
        return std::fs::remove_dir_all(path);
    }
    remove_link(path)
}

/// Remove a file or a symlink. Windows removes a DIRECTORY symlink only as a
/// directory (`remove_file` is denied), so fall back to that.
fn remove_link(path: &Path) -> std::io::Result<()> {
    std::fs::remove_file(path).or_else(|e| std::fs::remove_dir(path).map_err(|_| e))
}

/// The bytes a file is written with: its css-url-rewritten form when the pass
/// ran in memory ([`Symlink::IdenticalDirs`]), else its placed content.
fn content_of<'a>(
    f: &'a files::PlacedFile,
    rewritten: &'a std::collections::HashMap<String, String>,
) -> &'a [u8] {
    rewritten.get(&f.path).map_or(&*f.content, |css| css.as_bytes())
}

/// Like [`replace_existing`] for a directory entry: on `AlreadyExists` remove
/// whatever is there (a real directory from an earlier run, or a link) and
/// retry once.
fn replace_dir_entry(
    path: &Path,
    create: impl Fn() -> std::io::Result<()>,
) -> std::io::Result<()> {
    match create() {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            remove_entry(path)?;
            create()
        }
        r => r,
    }
}

/// Write `content` to a file that must not exist yet (O_CREAT|O_EXCL: fails on
/// any existing entry, a dangling or live symlink included).
fn write_new(path: &Path, content: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?
        .write_all(content)
}

/// The relative path from directory `from_dir` to `to` — both must be absolute.
/// Pure path arithmetic (no filesystem access): walk `..` up to the common
/// prefix, then down into `to`. Used to emit relocatable symlinks that survive
/// artifact extraction to any path and a `current → releases/N` swap.
fn relative_path(from_dir: &Path, to: &Path) -> PathBuf {
    let from: Vec<_> = from_dir.components().collect();
    let to: Vec<_> = to.components().collect();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut rel = PathBuf::new();
    for _ in common..from.len() {
        rel.push("..");
    }
    for c in &to[common..] {
        rel.push(c.as_os_str());
    }
    rel
}

/// Create a file symlink `link` → `original` (platform-portable). On Windows a
/// file symlink needs elevation or Developer Mode; the deploy targets are Linux
/// build hosts, but the arm keeps the crate cross-compiling.
#[cfg(unix)]
fn symlink_file(original: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(original, link)
}
#[cfg(windows)]
fn symlink_file(original: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(original, link)
}
/// A directory symlink `link` → `original` (Windows distinguishes the two).
#[cfg(unix)]
fn symlink_dir(original: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(original, link)
}
#[cfg(windows)]
fn symlink_dir(original: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(original, link)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `write_package` without the in-memory css rewrite, on a fresh registry.
    fn write_pkg(pkg: &ThemePackage, target: &Path, symlink: Symlink) -> Result<(), DeployError> {
        write_package(pkg, target, symlink, &std::collections::HashMap::new(), &files::DirLinks::default())
    }

    fn inputs_with_themes(themes: &[&str]) -> DeployInputs {
        DeployInputs {
            root: PathBuf::from("/nonexistent"),
            themes: themes.iter().map(|t| (t.to_string(), PathBuf::from("/x"))).collect(),
            modules: Vec::new(),
            reg_modules: Vec::new(),
            scan_modules: Vec::new(),
            language_packs: Vec::new(),
            min_resolver: String::new(),
            minification: Default::default(),
            sri: files::SriLayout::PerPackage,
        }
    }

    #[test]
    fn default_theme_set_all_areas() {
        let inp = inputs_with_themes(&[
            "frontend/Magento/blank",
            "frontend/Magento/luma",
            "adminhtml/Magento/backend",
        ]);
        let groups = plan(&inp, &["en_US".into()], &[], &[], false).unwrap().groups;
        // one frontend group (blank+luma) + one adminhtml group (backend).
        assert_eq!(groups.len(), 2);
        let fe = groups.iter().find(|g| g.area == "frontend").unwrap();
        assert_eq!(fe.theme_ids, vec!["frontend/Magento/blank", "frontend/Magento/luma"]);
        let adm = groups.iter().find(|g| g.area == "adminhtml").unwrap();
        assert_eq!(adm.theme_ids, vec!["adminhtml/Magento/backend"]);
    }

    #[test]
    fn default_skips_theme_with_dangling_parent() {
        // A discovered theme whose theme.xml `<parent>` points at a theme that
        // isn't on disk (a project theme inheriting from a vendor theme that
        // isn't installed) must NOT abort the whole default run: it's dropped
        // with a reason, and the healthy siblings still deploy.
        let td = tempfile::tempdir().unwrap();
        let child = td.path().join("child");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::write(child.join("theme.xml"), "<theme><parent>Vendor/gone</parent></theme>").unwrap();
        let ok = td.path().join("ok");
        std::fs::create_dir_all(&ok).unwrap();
        std::fs::write(ok.join("theme.xml"), "<theme><title>OK</title></theme>").unwrap();

        let inp = DeployInputs {
            root: td.path().to_path_buf(),
            themes: vec![
                ("frontend/Vendor/child".into(), child),
                ("frontend/Vendor/ok".into(), ok),
            ],
            modules: Vec::new(),
            reg_modules: Vec::new(),
            scan_modules: Vec::new(),
            language_packs: Vec::new(),
            min_resolver: String::new(),
            minification: Default::default(),
            sri: files::SriLayout::PerPackage,
        };
        let p = plan(&inp, &["en_US".into()], &[], &[], false).unwrap();
        assert_eq!(p.skipped.len(), 1);
        assert_eq!(p.skipped[0].id, "frontend/Vendor/child");
        assert!(
            p.skipped[0].reason.contains("parent theme 'frontend/Vendor/gone'"),
            "{}",
            p.skipped[0].reason
        );
        // The healthy theme still deploys — one broken theme never blinds the run.
        assert_eq!(p.groups.len(), 1);
        assert_eq!(p.groups[0].theme_ids, vec!["frontend/Vendor/ok"]);
    }

    #[test]
    fn area_filter_restricts() {
        let inp = inputs_with_themes(&["frontend/Magento/luma", "adminhtml/Magento/backend"]);
        let groups = plan(&inp, &["en_US".into()], &[], &["frontend".into()], false).unwrap().groups;
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].area, "frontend");
    }

    #[test]
    fn per_theme_locale_override() {
        let inp = inputs_with_themes(&["frontend/Magento/blank", "frontend/Magento/luma"]);
        let specs = vec![
            ThemeSpec { id: "Magento/blank".into(), locales: Some(vec!["en_US".into()]) },
            ThemeSpec { id: "Magento/luma".into(), locales: Some(vec!["de_DE".into()]) },
        ];
        let groups = plan(&inp, &["en_US".into()], &specs, &[], false).unwrap().groups;
        // Two groups: (frontend, en_US)=[blank], (frontend, de_DE)=[luma].
        // (Fake theme dirs have no readable theme.xml, so no parent expansion.)
        assert_eq!(groups.len(), 2);
        let en = groups.iter().find(|g| g.locale == "en_US").unwrap();
        assert_eq!(en.theme_ids, vec!["frontend/Magento/blank"]);
        let de = groups.iter().find(|g| g.locale == "de_DE").unwrap();
        assert_eq!(de.theme_ids, vec!["frontend/Magento/luma"]);
    }

    #[test]
    fn bare_theme_inherits_defaults() {
        let inp = inputs_with_themes(&["frontend/Magento/blank", "frontend/Magento/luma"]);
        let specs = vec![
            ThemeSpec { id: "Magento/blank".into(), locales: None },
            ThemeSpec { id: "Magento/luma".into(), locales: Some(vec!["fr_FR".into()]) },
        ];
        let groups = plan(&inp, &["en_US".into(), "nl_NL".into()], &specs, &[], false).unwrap().groups;
        // blank in en_US and nl_NL; luma only fr_FR → 3 groups.
        assert_eq!(groups.len(), 3);
        let en = groups.iter().find(|g| g.locale == "en_US").unwrap();
        assert_eq!(en.theme_ids, vec!["frontend/Magento/blank"]);
        let nl = groups.iter().find(|g| g.locale == "nl_NL").unwrap();
        assert_eq!(nl.theme_ids, vec!["frontend/Magento/blank"]);
        let fr = groups.iter().find(|g| g.locale == "fr_FR").unwrap();
        assert_eq!(fr.theme_ids, vec!["frontend/Magento/luma"]);
    }

    #[test]
    fn ambiguous_bare_theme_errors() {
        let inp = inputs_with_themes(&["frontend/Vendor/x", "adminhtml/Vendor/x"]);
        let specs = vec![ThemeSpec { id: "Vendor/x".into(), locales: None }];
        let e = plan(&inp, &["en_US".into()], &specs, &[], false).unwrap_err();
        assert!(e.message.contains("ambiguous"), "{}", e.message);
    }

    #[test]
    fn unknown_theme_errors() {
        let inp = inputs_with_themes(&["frontend/Magento/luma"]);
        let specs = vec![ThemeSpec { id: "Magento/nope".into(), locales: None }];
        let e = plan(&inp, &["en_US".into()], &specs, &[], false).unwrap_err();
        assert!(e.message.contains("not found"), "{}", e.message);
    }

    #[test]
    fn invalid_locale_is_rejected() {
        let inp = inputs_with_themes(&["frontend/Magento/blank"]);
        // Positional locale.
        let e = plan(&inp, &["zz_ZZ".into()], &[], &[], false).unwrap_err();
        assert!(e.message.contains("not a valid locale"), "{}", e.message);
        // Per-theme override locale.
        let specs = vec![ThemeSpec { id: "Magento/blank".into(), locales: Some(vec!["zz_ZZ".into()]) }];
        let e = plan(&inp, &["en_US".into()], &specs, &[], false).unwrap_err();
        assert!(e.message.contains("not a valid locale"), "{}", e.message);
        // Path-traversal locale (the SM-4 escape) is rejected as invalid.
        let e = plan(&inp, &["../../../etc".into()], &[], &[], false).unwrap_err();
        assert!(e.message.contains("not a valid locale"), "{}", e.message);
    }

    #[test]
    fn empty_locale_override_errors_not_drops() {
        let inp = inputs_with_themes(&["frontend/Magento/blank", "frontend/Magento/luma"]);
        // luma named with an empty override, blank carries the run: must error,
        // never silently drop luma.
        let specs = vec![
            ThemeSpec { id: "Magento/blank".into(), locales: None },
            ThemeSpec { id: "Magento/luma".into(), locales: Some(vec![]) },
        ];
        let e = plan(&inp, &["en_US".into()], &specs, &[], false).unwrap_err();
        assert!(e.message.contains("empty locale override"), "{}", e.message);
    }

    #[test]
    fn allowlist_is_sorted_for_binary_search() {
        let mut sorted = ALLOWED_LOCALES.to_vec();
        sorted.sort_unstable();
        assert_eq!(sorted, ALLOWED_LOCALES, "ALLOWED_LOCALES must stay sorted");
        assert!(is_allowed_locale("en_US") && is_allowed_locale("zh_Hant_TW"));
        assert!(!is_allowed_locale("zz_ZZ"));
    }

    #[test]
    fn relative_path_walks_up_then_down() {
        assert_eq!(
            relative_path(
                Path::new("/root/pub/static/frontend/V/t/en_US/js"),
                Path::new("/root/vendor/v/mod/view/frontend/web/js/x.js"),
            ),
            // 7 dirs from root down to `.../en_US/js`, then down into vendor/.
            PathBuf::from("../../../../../../../vendor/v/mod/view/frontend/web/js/x.js"),
        );
        // Sibling dirs: one `..` then down.
        assert_eq!(
            relative_path(Path::new("/a/b/c"), Path::new("/a/b/d/f")),
            PathBuf::from("../d/f"),
        );
    }

    fn placed(path: &str, content: &[u8], kind: files::PlacedKind, source: Option<PathBuf>) -> files::PlacedFile {
        files::PlacedFile { path: path.into(), content: content.into(), kind, source }
    }

    fn pkg_with(files: Vec<files::PlacedFile>) -> ThemePackage {
        ThemePackage {
            theme: "Vendor/t".into(),
            theme_path: "Vendor/t".into(),
            chain: Vec::new(),
            files,
            warnings: Vec::new(),
            sri: files::PackageSri::default(),
            minify_fallbacks: Vec::new(),
        }
    }

    #[test]
    fn symlink_to_source_links_copies_keeps_generated_real() {
        // A source tree with one real asset, and a `pub/static` target beside it
        // under a shared root — the artifact layout where relative symlinks work.
        let td = tempfile::tempdir().unwrap();
        let root = td.path();
        let src = root.join("vendor/v/mod/view/frontend/web/js/x.js");
        std::fs::create_dir_all(src.parent().unwrap()).unwrap();
        std::fs::write(&src, b"SOURCE-BYTES").unwrap();
        let target = root.join("pub/static/frontend/Vendor/t/en_US");

        let pkg = pkg_with(vec![
            // a pure copy (has a source) and a generated file (no source)
            placed("js/x.js", b"SOURCE-BYTES", files::PlacedKind::Copy, Some(src.clone())),
            placed("js-translation.json", b"[]", files::PlacedKind::Translation, None),
        ]);
        write_pkg(&pkg, &target, Symlink::ToSource).unwrap();

        // The copy is a RELATIVE symlink that resolves to the source bytes.
        let link = target.join("js/x.js");
        let meta = std::fs::symlink_metadata(&link).unwrap();
        assert!(meta.file_type().is_symlink(), "js/x.js should be a symlink");
        assert!(std::fs::read_link(&link).unwrap().is_relative(), "symlink must be relative");
        assert_eq!(std::fs::read(&link).unwrap(), b"SOURCE-BYTES");

        // The generated file is a real file with its own content.
        let generated = target.join("js-translation.json");
        assert!(!std::fs::symlink_metadata(&generated).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read(&generated).unwrap(), b"[]");
    }

    #[test]
    fn redeploy_over_symlink_never_writes_through_to_source() {
        // Deploy in symlink mode, then re-deploy the SAME file as a normal byte
        // copy into the same target: the write must land on a fresh real file,
        // never follow the leftover symlink and clobber the vendor source.
        let td = tempfile::tempdir().unwrap();
        let root = td.path();
        let src = root.join("vendor/v/mod/web/js/x.js");
        std::fs::create_dir_all(src.parent().unwrap()).unwrap();
        std::fs::write(&src, b"PRISTINE").unwrap();
        let target = root.join("pub/static/frontend/Vendor/t/en_US");

        write_pkg(
            &pkg_with(vec![placed("js/x.js", b"PRISTINE", files::PlacedKind::Copy, Some(src.clone()))]),
            &target,
            Symlink::ToSource,
        )
        .unwrap();
        // Now a plain deploy (symlinking off) of new bytes to the same path.
        write_pkg(
            &pkg_with(vec![placed("js/x.js", b"REBUILT", files::PlacedKind::Copy, Some(src.clone()))]),
            &target,
            Symlink::None,
        )
        .unwrap();

        let out = target.join("js/x.js");
        assert!(!std::fs::symlink_metadata(&out).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read(&out).unwrap(), b"REBUILT");
        // The source file is untouched — the symlink was never written through.
        assert_eq!(std::fs::read(&src).unwrap(), b"PRISTINE");
    }

    #[test]
    fn redeploy_replaces_existing_entries() {
        // Writes are exclusive creates; an entry already at the path (a real
        // file, or a symlink from a symlink-mode run) is replaced, not an error.
        let td = tempfile::tempdir().unwrap();
        let root = td.path();
        let src = root.join("vendor/v/mod/web/js/x.js");
        std::fs::create_dir_all(src.parent().unwrap()).unwrap();
        std::fs::write(&src, b"SRC").unwrap();
        let target = root.join("pub/static/frontend/Vendor/t/en_US");
        let deploy = |content: &[u8], symlink| {
            let pkg = pkg_with(vec![
                placed("js/x.js", content, files::PlacedKind::Copy, Some(src.clone())),
                placed("gen.json", content, files::PlacedKind::Translation, None),
            ]);
            write_pkg(&pkg, &target, symlink).unwrap();
        };

        deploy(b"ONE", Symlink::None);
        deploy(b"TWO", Symlink::None); // real file over real file
        assert_eq!(std::fs::read(target.join("js/x.js")).unwrap(), b"TWO");
        assert_eq!(std::fs::read(target.join("gen.json")).unwrap(), b"TWO");

        deploy(b"SRC", Symlink::ToSource); // symlink over real file
        deploy(b"SRC", Symlink::ToSource); // symlink over symlink
        let link = target.join("js/x.js");
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read(&link).unwrap(), b"SRC");
        assert_eq!(std::fs::read(&src).unwrap(), b"SRC");
    }

    #[test]
    fn symlink_dir_links_identical_package_dirs() {
        // Two packages (locales) with the same module dir and the same `js/`, but
        // a different root file and a different `css/`: the repeats become ONE
        // relative symlink each, the differences stay real.
        let td = tempfile::tempdir().unwrap();
        let root = td.path();
        let src = root.join("vendor/v/mod/web/js/x.js");
        std::fs::create_dir_all(src.parent().unwrap()).unwrap();
        std::fs::write(&src, b"X").unwrap();
        let links = files::DirLinks::default();
        let none = std::collections::HashMap::new();
        let pkg = |locale_css: &[u8], root_file: &[u8]| {
            pkg_with(vec![
                placed("Vendor_Mod/js/x.js", b"X", files::PlacedKind::Copy, Some(src.clone())),
                placed("Vendor_Mod/template/a.html", b"<a/>", files::PlacedKind::Copy, None),
                placed("js/app.js", b"APP", files::PlacedKind::RequireJs, None),
                placed("css/styles.css", locale_css, files::PlacedKind::LessCompiled, None),
                placed("js-translation.json", root_file, files::PlacedKind::Translation, None),
            ])
        };
        let en = root.join("pub/static/frontend/V/t/en_US");
        let nl = root.join("pub/static/frontend/V/t/nl_NL");
        write_package(&pkg(b"EN", b"[]"), &en, Symlink::IdenticalDirs, &none, &links).unwrap();
        write_package(&pkg(b"NL", b"{}"), &nl, Symlink::IdenticalDirs, &none, &links).unwrap();
        settle_dir_links(&links).unwrap();

        let is_link = |p: &Path| std::fs::symlink_metadata(p).unwrap().file_type().is_symlink();
        // The first package is all real.
        assert!(!is_link(&en.join("Vendor_Mod")) && !is_link(&en.join("js")));
        // The second links the identical dirs, relatively, and keeps the rest.
        assert!(is_link(&nl.join("Vendor_Mod")) && is_link(&nl.join("js")));
        assert_eq!(std::fs::read_link(nl.join("js")).unwrap(), Path::new("../en_US/js"));
        assert!(!is_link(&nl.join("css")) && !is_link(&nl.join("js-translation.json")));
        // Content reads the same through the links.
        assert_eq!(std::fs::read(nl.join("Vendor_Mod/js/x.js")).unwrap(), b"X");
        assert_eq!(std::fs::read(nl.join("css/styles.css")).unwrap(), b"NL");
        assert_eq!(std::fs::read(nl.join("js-translation.json")).unwrap(), b"{}");
    }

    #[test]
    fn redeploy_never_writes_through_a_linked_dir() {
        // A `--symlink dir` run links nl_NL/js -> en_US/js. A later plain run
        // writing DIFFERENT js for nl_NL must replace the link with a real dir,
        // leaving en_US untouched.
        let td = tempfile::tempdir().unwrap();
        let root = td.path();
        let links = files::DirLinks::default();
        let none = std::collections::HashMap::new();
        let pkg = |js: &[u8]| pkg_with(vec![placed("js/app.js", js, files::PlacedKind::RequireJs, None)]);
        let en = root.join("s/en_US");
        let nl = root.join("s/nl_NL");
        write_package(&pkg(b"SAME"), &en, Symlink::IdenticalDirs, &none, &links).unwrap();
        write_package(&pkg(b"SAME"), &nl, Symlink::IdenticalDirs, &none, &links).unwrap();
        settle_dir_links(&links).unwrap();
        assert!(std::fs::symlink_metadata(nl.join("js")).unwrap().file_type().is_symlink());

        write_pkg(&pkg(b"DIFFERENT"), &nl, Symlink::None).unwrap();
        assert!(!std::fs::symlink_metadata(nl.join("js")).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read(nl.join("js/app.js")).unwrap(), b"DIFFERENT");
        assert_eq!(std::fs::read(en.join("js/app.js")).unwrap(), b"SAME");

        // And the reverse: a real dir from a plain run becomes a link again.
        let links2 = files::DirLinks::default();
        write_package(&pkg(b"SAME"), &en, Symlink::IdenticalDirs, &none, &links2).unwrap();
        write_package(&pkg(b"SAME"), &nl, Symlink::IdenticalDirs, &none, &links2).unwrap();
        settle_dir_links(&links2).unwrap();
        assert!(std::fs::symlink_metadata(nl.join("js")).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read(nl.join("js/app.js")).unwrap(), b"SAME");
    }

    /// Every entry under `dir`, without following links: `(relative path,
    /// "D" | "F:<content>" | "L:<target>")`, sorted.
    fn layout(dir: &Path) -> Vec<(PathBuf, String)> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap() {
                let p = e.unwrap().path();
                let rel = p.strip_prefix(dir).unwrap().to_path_buf();
                let ft = std::fs::symlink_metadata(&p).unwrap().file_type();
                let what = if ft.is_symlink() {
                    // `/`-joined components, whatever the platform separator.
                    let target = std::fs::read_link(&p).unwrap();
                    let parts: Vec<_> =
                        target.components().map(|c| c.as_os_str().to_string_lossy()).collect();
                    format!("L:{}", parts.join("/"))
                } else if ft.is_dir() {
                    stack.push(p);
                    "D".to_string()
                } else {
                    format!("F:{}", String::from_utf8_lossy(&std::fs::read(&p).unwrap()))
                };
                out.push((rel, what));
            }
        }
        out.sort();
        out
    }

    #[test]
    fn symlink_dir_layout_does_not_depend_on_write_order() {
        // `aa` and `cc` share a whole module, `bb` only its `js/`. Written in
        // either order, the settled tree is the same: the smallest path holds
        // each real copy, so a run that wrote `cc` first has its copies MOVED
        // to `aa` (nested `js/` along with its module) and the links re-pointed.
        let pkg = |tpl: &[u8]| {
            pkg_with(vec![
                placed("Vendor_Mod/js/x.js", b"X", files::PlacedKind::RequireJs, None),
                placed("Vendor_Mod/template/t.html", tpl, files::PlacedKind::Translation, None),
            ])
        };
        let none = std::collections::HashMap::new();
        let deploy = |root: &Path, order: &[(&str, &[u8])]| {
            let links = files::DirLinks::default();
            for (locale, tpl) in order {
                let target = root.join(locale);
                write_package(&pkg(tpl), &target, Symlink::IdenticalDirs, &none, &links).unwrap();
            }
            settle_dir_links(&links).unwrap();
            layout(root)
        };
        let forward_order: &[(&str, &[u8])] = &[("aa", b"A"), ("bb", b"B"), ("cc", b"A")];
        let backward_order: &[(&str, &[u8])] = &[("cc", b"A"), ("bb", b"B"), ("aa", b"A")];
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let forward = deploy(a.path(), forward_order);
        assert_eq!(forward, deploy(b.path(), backward_order));
        // Re-deploying in the other order over an existing tree: the stale
        // copy at the canonical spot is replaced by this run's.
        assert_eq!(forward, deploy(a.path(), backward_order));
        assert_eq!(forward, deploy(a.path(), forward_order));
        let entry = |p: &str| forward.iter().find(|(r, _)| r == Path::new(p)).unwrap().1.clone();
        assert_eq!(entry("aa/Vendor_Mod"), "D");
        assert_eq!(entry("aa/Vendor_Mod/js/x.js"), "F:X");
        assert_eq!(entry("bb/Vendor_Mod"), "D");
        assert_eq!(entry("bb/Vendor_Mod/js"), "L:../../aa/Vendor_Mod/js");
        assert_eq!(entry("cc/Vendor_Mod"), "L:../aa/Vendor_Mod");
        assert_eq!(forward.iter().filter(|(_, w)| w.starts_with('L')).count(), 2);
    }

    #[test]
    fn symlink_dir_links_at_the_highest_matching_level() {
        // The module differs in one file, so it stays real, but its `js/`
        // subtree is identical and becomes a link one level down. A plain
        // re-deploy must then replace that NESTED link, not write through it.
        let td = tempfile::tempdir().unwrap();
        let root = td.path();
        let links = files::DirLinks::default();
        let none = std::collections::HashMap::new();
        let pkg = |tpl: &[u8], js: &[u8]| {
            pkg_with(vec![
                placed("Vendor_Mod/js/a/x.js", js, files::PlacedKind::RequireJs, None),
                placed("Vendor_Mod/js/y.js", b"Y", files::PlacedKind::RequireJs, None),
                placed("Vendor_Mod/template/t.html", tpl, files::PlacedKind::Translation, None),
            ])
        };
        let en = root.join("s/en_US");
        let nl = root.join("s/nl_NL");
        write_package(&pkg(b"EN", b"X"), &en, Symlink::IdenticalDirs, &none, &links).unwrap();
        write_package(&pkg(b"NL", b"X"), &nl, Symlink::IdenticalDirs, &none, &links).unwrap();
        settle_dir_links(&links).unwrap();

        let is_link = |p: &Path| std::fs::symlink_metadata(p).unwrap().file_type().is_symlink();
        assert!(!is_link(&nl.join("Vendor_Mod")), "differs as a whole: stays real");
        assert!(is_link(&nl.join("Vendor_Mod/js")), "identical subtree: linked");
        assert_eq!(
            std::fs::read_link(nl.join("Vendor_Mod/js")).unwrap(),
            Path::new("../../en_US/Vendor_Mod/js")
        );
        assert_eq!(std::fs::read(nl.join("Vendor_Mod/js/a/x.js")).unwrap(), b"X");
        assert_eq!(std::fs::read(nl.join("Vendor_Mod/template/t.html")).unwrap(), b"NL");

        // Plain re-deploy with different js: the nested link becomes a real dir.
        write_pkg(&pkg(b"NL", b"CHANGED"), &nl, Symlink::None).unwrap();
        assert!(!is_link(&nl.join("Vendor_Mod/js")));
        assert_eq!(std::fs::read(nl.join("Vendor_Mod/js/a/x.js")).unwrap(), b"CHANGED");
        assert_eq!(std::fs::read(en.join("Vendor_Mod/js/a/x.js")).unwrap(), b"X");
    }
}
