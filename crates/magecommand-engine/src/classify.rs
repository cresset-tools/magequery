//! Explain the *known, expected* divergences in a [`CompareReport`].
//!
//! When the archive was produced by a different Magento than magecommand
//! targets (Mage-OS 3.1.0 / 2.4.9), some differences are not bugs — they are
//! deliberate upstream improvements magecommand faithfully reproduces, or pure
//! environment artifacts. Most people don't know this, so `compare` shouldn't
//! just list opaque "missing/extra" paths: it should recognize each known
//! pattern, *verify* the divergence actually matches it, and explain why it
//! differs and why the newer form is better. Whatever matches nothing stays
//! flagged as a genuine, unexplained divergence to investigate.
//!
//! Every classifier is conservative: it only claims a divergence is expected
//! when the evidence is unambiguous (an exact scope permutation, a
//! case-only path pair, an interceptor whose module is provably disabled), so a
//! real regression is never silently absorbed into the "known" bucket.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::compare::CompareReport;

/// A category of known/expected difference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[non_exhaustive]
pub enum KnownKind {
    /// Plugin-list cache filename scope ordering (sorted vs load-order).
    PluginListScopeOrder,
    /// A renamed plugin-list pair whose archive side is magecommand's own list
    /// re-derived reading `primary` before module `global`: the order Magento
    /// Open Source's `setup:di:compile` writes in, into files its runtime
    /// never loads (magento/magento2#40407).
    PluginListPrimaryFirst,
    /// A generated artifact (interceptor, proxy or factory) for a class in a
    /// module that is disabled in config.php.
    DisabledModuleInterceptor,
    /// A metadata DI-config file (`global.php`, `<area>.php`) that is identical
    /// once the top-level entries for classes in disabled modules are removed.
    DisabledModuleMetadata,
    /// An entry for a class whose FILE lies outside every path the compile
    /// scans — a composer package that registers itself as a MODULE from
    /// `registration.php` but ships no `etc/module.xml` and is absent from
    /// config.php, so it is not an enabled module.
    OutsideScanPaths,
    /// A type the archive's compile reached ONLY by way of a disabled module —
    /// its own name belongs to an enabled module (so the name-prefix rule can't
    /// see it), but nothing in the enabled universe pulls it into the compile:
    /// only a disabled module declares it, or names it as a parent class or
    /// implemented interface.
    DisabledModuleReachableType,
    /// A generated artifact (usually a factory) named after an ENABLED module
    /// that only a DISABLED module's constructor type-hints — the file-level
    /// twin of [`KnownKind::DisabledModuleReachableType`].
    DisabledModuleReachableArtifact,
    /// A metadata DI-config file the output only extends with the allowlisted
    /// additions (a lazy-ghost section the archive's compile did not write, the
    /// archive lacking that compiler-chain step, and `interception.php` rows
    /// asserting `false`) — see
    /// `drop_allowed_additions`. Any other addition keeps the file flagged.
    ExtraMetadata,
    /// A metadata DI-config file whose only substantive difference (once
    /// disabled-module entries and the allowlisted additions are accounted for) is the
    /// generated ClassesScanner directory-exclusion regex — a literal alternation
    /// of every enabled module's directory, so a stale archive with a different
    /// module set lists different members.
    ClassScannerExcludeRegex,
    /// Two paths differing only by letter case (case-insensitive filesystem).
    FilenameCasing,
    /// Interceptor/proxy content that differs only in the code generator's
    /// formatting between the archive's Magento and magecommand's 2.4.9 target
    /// (return-type spacing, explicit nullable defaults, proxy `__clone`/
    /// `_resetState` null-guards, added `__debugInfo`). Behavior-preserving.
    GeneratorVersionFormatting,
    /// A class the output leaves out of `arguments` while the archive has a
    /// row, and that di.xml configures no argument for — Magento's runtime
    /// factory reflects its constructor and builds it the same way. A warning,
    /// not an explanation: the compile could not read that constructor.
    RuntimeResolvedArguments,
    /// A setup-application class (its file under `setup/src`) the output's
    /// DI config has and the archive's lacks, from a checkout whose
    /// `setup:di:compile` does not scan `setup/src` for the area config — the
    /// pre-2.4.8 behavior (magento/magento2#33161 added it).
    SetupAreaConfig,
    /// Mage-OS's `lazyTypes` allow-list, where every class the output lets be
    /// lazy the reference does too, but the reference has more. A warning: a
    /// class missing from the list is built eagerly, which is always safe and
    /// only loses the lazy-ghost speed-up.
    FewerLazyTypes,
}

/// The document that explains every [`KnownKind`], one section per kind. The
/// text report links each group here instead of printing the explanation
/// inline, so the CLI output stays focused on what still needs investigating.
pub const DIFFERENCES_DOC_URL: &str =
    "https://github.com/cresset-tools/magequery/blob/main/docs/di-verify-differences.md";

/// Anchor (in [`DIFFERENCES_DOC_URL`]) of the ordering-only section — the
/// `reordered` bucket, which is not a [`KnownKind`] but is explained there too.
pub const ORDERING_ONLY_SLUG: &str = "ordering-only";

impl KnownKind {
    /// Every kind, for exhaustive checks (e.g. that each has a doc section).
    pub const ALL: [KnownKind; 14] = [
        KnownKind::PluginListScopeOrder,
        KnownKind::PluginListPrimaryFirst,
        KnownKind::DisabledModuleInterceptor,
        KnownKind::DisabledModuleMetadata,
        KnownKind::OutsideScanPaths,
        KnownKind::DisabledModuleReachableType,
        KnownKind::DisabledModuleReachableArtifact,
        KnownKind::ExtraMetadata,
        KnownKind::ClassScannerExcludeRegex,
        KnownKind::FilenameCasing,
        KnownKind::GeneratorVersionFormatting,
        KnownKind::RuntimeResolvedArguments,
        KnownKind::SetupAreaConfig,
        KnownKind::FewerLazyTypes,
    ];

    /// Stable anchor of this kind's section in [`DIFFERENCES_DOC_URL`]. Each is
    /// the GitHub heading slug of a `## <slug>` heading, so renaming one means
    /// renaming the heading too (a unit test holds the two together).
    pub fn slug(self) -> &'static str {
        match self {
            KnownKind::PluginListScopeOrder => "plugin-list-scope-order",
            KnownKind::PluginListPrimaryFirst => "plugin-list-primary-first",
            KnownKind::DisabledModuleInterceptor => "disabled-module-artifacts",
            KnownKind::DisabledModuleMetadata => "disabled-module-metadata",
            KnownKind::OutsideScanPaths => "outside-scan-paths",
            KnownKind::DisabledModuleReachableType => "disabled-module-reachable-types",
            KnownKind::DisabledModuleReachableArtifact => "disabled-module-reachable-artifacts",
            KnownKind::ExtraMetadata => "extra-metadata",
            KnownKind::ClassScannerExcludeRegex => "class-scanner-exclude-regex",
            KnownKind::FilenameCasing => "filename-casing",
            KnownKind::GeneratorVersionFormatting => "generator-version-formatting",
            KnownKind::RuntimeResolvedArguments => "runtime-resolved-arguments",
            KnownKind::SetupAreaConfig => "setup-area-config",
            KnownKind::FewerLazyTypes => "fewer-lazy-types",
        }
    }

    /// Link to this kind's explanation.
    pub fn doc_url(self) -> String {
        format!("{DIFFERENCES_DOC_URL}#{}", self.slug())
    }

    fn title(self) -> &'static str {
        match self {
            KnownKind::PluginListScopeOrder => "Plugin-list cache filename scope ordering",
            KnownKind::PluginListPrimaryFirst => {
                "Plugin lists read primary-first (Magento Open Source, never loaded at runtime)"
            }
            KnownKind::DisabledModuleInterceptor => {
                "Generated artifacts for disabled modules (Magento 2.4.9 behavior)"
            }
            KnownKind::DisabledModuleMetadata => {
                "DI-config entries for disabled modules (Magento 2.4.9 behavior)"
            }
            KnownKind::OutsideScanPaths => {
                "Classes outside the compile's scan paths (not an enabled module)"
            }
            KnownKind::DisabledModuleReachableType => {
                "Types reachable only through disabled modules (Magento 2.4.9 behavior)"
            }
            KnownKind::DisabledModuleReachableArtifact => {
                "Generated artifacts only disabled modules asked for"
            }
            KnownKind::ExtraMetadata => {
                "Extra DI-config metadata (output superset — the lazy-ghost pass on PHP 8.4)"
            }
            KnownKind::ClassScannerExcludeRegex => {
                "ClassesScanner directory-exclusion regex (enabled-module set differs)"
            }
            KnownKind::FilenameCasing => "Filename letter-casing (case-insensitive filesystem)",
            KnownKind::GeneratorVersionFormatting => {
                "Code-generator formatting (Magento version, behavior-preserving)"
            }
            KnownKind::RuntimeResolvedArguments => {
                "Constructor arguments left to runtime reflection (no di.xml arguments)"
            }
            KnownKind::SetupAreaConfig => {
                "Setup application classes in DI config (Magento 2.4.8 behavior)"
            }
            KnownKind::FewerLazyTypes => {
                "Classes the reference lets be lazy and the output builds eagerly"
            }
        }
    }
}

/// One recognized group of expected differences, with its explanation.
#[derive(Debug, serde::Serialize)]
#[non_exhaustive]
pub struct KnownGroup {
    pub kind: KnownKind,
    pub title: String,
    /// Why the two sides differ and why the magecommand/2.4.9 form is better.
    pub explanation: String,
    /// One human line per member (the path, or the archive↔output pairing).
    pub items: Vec<String>,
    /// True when the classifier positively confirmed the pattern beyond the
    /// filename (e.g. the two plugin-list files are byte-identical, so it is
    /// provably only a rename). Informational; a group is only emitted when it
    /// already matched its pattern.
    pub verified: bool,
}

/// A compare report split into explained (known) groups and the unexplained
/// remainder — the differences that still warrant investigation.
#[derive(Debug, Default, serde::Serialize)]
#[non_exhaustive]
pub struct Classified {
    pub known: Vec<KnownGroup>,
    pub missing: Vec<String>,
    pub extra: Vec<String>,
    pub changed: Vec<String>,
    /// Plugin-list files whose rename is the expected one (magecommand always
    /// sorts the scope names) but whose CONTENT differs. Unexplained, like
    /// `changed`: the name is accounted for, the content is a real bug.
    pub renamed_changed: Vec<RenamedChange>,
    /// Classes the output writes as `NULL` in `arguments` while the archive has
    /// a constructor row — a runtime fatal, never an expected difference. Their
    /// files are always in `changed`, whatever rule would otherwise claim them.
    pub null_arguments: Vec<NullArguments>,
    /// Classes the output leaves out of `arguments` although di.xml configures
    /// arguments for them (or no checkout was given to check). Magento builds
    /// them by runtime reflection, which never reads di.xml, so that
    /// configuration is lost. Their files are always in `changed`.
    pub lost_arguments: Vec<RuntimeArguments>,
    /// Groups worth a look that neither fail the verify nor count as explained:
    /// [`KnownKind::FilenameCasing`] on a case-insensitive filesystem, where the
    /// two spellings cannot be told apart, and
    /// [`KnownKind::RuntimeResolvedArguments`].
    pub warnings: Vec<KnownGroup>,
    /// Classes the output's `lazyTypes` lets be lazy where the archive's keeps
    /// them eager: a lazy ghost postpones the constructor to first use, so a
    /// constructor with side effects the reference's compiler would not trust
    /// runs late or never. Never explained: their files stay in `changed`.
    pub unsafe_lazy_types: Vec<RuntimeArguments>,
}

/// A class whose `arguments` entry is `NULL` in the output but a non-empty row
/// in the archive (the reference compile).
///
/// `NULL` does NOT mean "resolve at runtime". `ObjectManager\Config\Compiled::
/// getArguments()` turns a present `NULL` into `[]`, and
/// `ObjectManager\Factory\Compiled::create()` answers `[]` with `new $type()`
/// — so a class with a required constructor parameter dies with
/// `ArgumentCountError`, and one with only optional parameters silently loses
/// every argument di.xml configures. Only a key ABSENT from `arguments` sends
/// the factory to runtime reflection. This was once classified as expected for
/// eval-obfuscated vendor source, on exactly that wrong reading, and shipped a
/// store-breaking compile past a green verify.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[non_exhaustive]
pub struct NullArguments {
    /// The class, unescaped (`Vendor\Module\Class`).
    pub class: String,
    /// The metadata files (relative paths) carrying the bad entry.
    pub files: Vec<String>,
    /// The file in the class's `extends` chain whose class declaration only
    /// exists inside an `eval()` (encrypted vendor source), when that is why
    /// magecommand could not see the constructor.
    pub eval_source: Option<PathBuf>,
}

/// A class the output leaves out of `arguments` while the archive (the
/// reference compile) gives it a constructor row.
///
/// Leaving the key out is what magecommand does when it cannot resolve a
/// constructor statically. Unlike a `NULL` entry it is safe: an absent key is
/// the one case where `Compiled::getArguments()` returns null, and the factory
/// then reflects the real constructor at runtime. What the runtime branch never
/// reads is di.xml `<argument>` configuration, so the omission is harmless
/// exactly when di.xml configures nothing for the class.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[non_exhaustive]
pub struct RuntimeArguments {
    /// The class (or virtual type), unescaped (`Vendor\Module\Class`).
    pub class: String,
    /// The metadata files (relative paths) whose `arguments` lack the key.
    pub files: Vec<String>,
    /// Whether di.xml configures an argument for the class, a type it inherits
    /// configuration from, or (for a virtual type) its base chain. `None` when
    /// verify ran without a checkout and could not tell.
    pub configured: Option<bool>,
}

impl RuntimeArguments {
    /// The key as it appears in a metadata file (`Vendor\\Class`).
    pub fn key(&self) -> String {
        self.class.replace('\\', "\\\\")
    }

    /// Safe to set aside as a warning: proven to lose no configuration.
    pub fn harmless(&self) -> bool {
        self.configured == Some(false)
    }
}

/// One file the two trees store under different names for a known reason,
/// whose content nevertheless differs. Reported as a single changed file
/// rather than as an unrelated `missing` + `extra` pair, which hides that the
/// two are the same file.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[non_exhaustive]
pub struct RenamedChange {
    /// The path in the archive (the reference compile).
    pub archive: String,
    /// The path in the magecommand output.
    pub output: String,
}

impl Classified {
    /// Total differences we recognized and explained.
    pub fn known_count(&self) -> usize {
        self.known.iter().map(|g| g.items.len()).sum()
    }

    /// Differences that matched no known pattern — the real signal.
    pub fn unexplained_count(&self) -> usize {
        self.missing.len() + self.extra.len() + self.changed.len() + self.renamed_changed.len()
    }
}

/// Inputs the classifiers need beyond the report: the two trees (to verify
/// paired-file content) and the set of disabled module names (from config.php).
pub struct ClassifyCtx<'a> {
    pub archive: &'a Path,
    pub output: &'a Path,
    /// `--strict-ordering`: require renamed pairs to be byte-identical rather
    /// than merely equal once a plugin-list's key order is canonicalized.
    pub strict_ordering: bool,
    /// `--strict-fallback`: no class may be left to runtime reflection, so even a
    /// [`RuntimeArguments`] entry proven harmless stays unexplained.
    pub forbid_runtime_fallback: bool,
    pub disabled_modules: &'a HashSet<String>,
    /// `arguments` entries the output nulled where the archive has a row — see
    /// [`null_argument_entries`]. Never explained: their files stay unexplained.
    pub null_arguments: &'a [NullArguments],
    /// `arguments` keys the output leaves out where the archive has a row —
    /// see [`runtime_argument_entries`]. The harmless ones are stripped like an
    /// expected key and reported as a warning; the rest stay unexplained.
    pub runtime_arguments: &'a [RuntimeArguments],
    /// Output-only entries of setup-application classes, section-qualified
    /// ([`section_key`]), from a checkout whose compile skips `setup/src` for
    /// the area config — see [`setup_area_config_types`].
    pub setup_area_config: &'a HashSet<String>,
    /// Type keys (escaped `Vendor\\\\Class` metadata form) the archive's compile
    /// reached only through a disabled module, though the name itself belongs to
    /// an enabled one — see [`disabled_reachable_types`].
    pub disabled_reachable: &'a HashSet<String>,
    /// Every type a disabled module declares, inherits from, or type-hints —
    /// see [`disabled_module_types`]. The evidence behind `disabled_reachable`,
    /// also consulted directly to explain a missing generated FILE.
    ///
    /// **Lowercased.** PHP class names are case-insensitive, and the two sides
    /// genuinely disagree in the wild — Page Builder type-hints `GT\\Dom\\Document`
    /// while phpgt declares `Gt\\Dom\\Document`. Look names up with
    /// `to_ascii_lowercase`.
    pub disabled_types: &'a HashSet<String>,
    /// Entry keys (escaped metadata form) whose class file lies outside every
    /// path the compile scans — see [`outside_scan_types`].
    pub outside_scan: &'a HashSet<String>,
    /// Missing generated-artifact PATHS whose subject class lies outside every
    /// scan path — see [`outside_scan_artifacts`].
    pub outside_scan_files: &'a HashSet<String>,
    /// The trees live on a case-insensitive filesystem (macOS). Only there are
    /// paths differing in letter case set aside as a warning; on Linux the two
    /// spellings are two files, and a case mismatch is a real difference — the
    /// autoloader asks for one exact spelling.
    pub case_insensitive_fs: bool,
    /// A directory holding this checkout's plugin lists re-derived in both
    /// scope orders (`pluginlist::ScopeOrderPluginLists`), when its own
    /// `setup:di:compile` reads `primary` before module `global`. Asked
    /// for only when a renamed plugin-list pair differs in content — building
    /// it is a compile. `None` everywhere else. See
    /// [`KnownKind::PluginListPrimaryFirst`].
    pub primary_first_plugin_lists: Option<&'a dyn Fn() -> Option<&'a Path>>,
}

impl ClassifyCtx<'_> {
    /// The runtime-resolved entries set aside as a warning: the harmless ones,
    /// or none under `--strict-fallback`.
    pub fn excused_runtime(&self) -> impl Iterator<Item = &RuntimeArguments> {
        let forbid = self.forbid_runtime_fallback;
        self.runtime_arguments.iter().filter(move |r| !forbid && r.harmless())
    }

    /// [`strip_expected_entries`] on both sides of one file pair, with this
    /// context's expected-key sets. A disabled module's key is only stripped
    /// where the OUTPUT lacks it — see [`strip_expected_entries`].
    fn strip_pair(&self, archive: &str, output: &str) -> ((String, bool), (String, bool)) {
        let present = section_entry_keys(output);
        let strip = |text: &str| {
            strip_expected_entries(
                text,
                self.disabled_modules,
                self.disabled_reachable,
                self.outside_scan,
                &present,
            )
        };
        let runtime: HashSet<String> = self
            .excused_runtime()
            .map(RuntimeArguments::key)
            .chain(self.setup_area_config.iter().cloned())
            .collect();
        let (archive, output) = set_aside_lazy_subset(archive, output);
        let (archive, output) = (archive.as_ref(), output.as_ref());
        if runtime.is_empty() {
            return (strip(archive), strip(output));
        }
        // The harmless runtime-resolved keys and the setup-application keys, as
        // a second pass: they are no disabled module's, so the first pass's
        // interceptor rewrite is moot.
        let none = HashSet::new();
        let again = |(text, stripped): (String, bool)| {
            let (text, more) = strip_expected_entries(&text, &none, &runtime, &none, &present);
            (text, stripped || more)
        };
        (again(strip(archive)), again(strip(output)))
    }
}

/// Partition `report`'s differences into explained known groups and the
/// unexplained remainder.
pub fn classify(report: &CompareReport, ctx: &ClassifyCtx) -> Classified {
    // Work on owned, consumable sets so each path is claimed by at most one
    // classifier.
    let mut missing: Vec<String> = report.missing.clone();
    let mut extra: Vec<String> = report.extra.clone();
    let mut changed: Vec<String> = report.changed.clone();
    let mut known: Vec<KnownGroup> = Vec::new();
    let mut renamed_changed: Vec<RenamedChange> = Vec::new();

    // 0. Files carrying a nulled `arguments` row are a runtime fatal. Hold them
    //    out of every rule below so none can explain them away — an expected-key
    //    strip or an "output only adds lines" pass could otherwise claim the file
    //    around the bad entry — and put them back as unexplained at the end.
    //    A key the output leaves out while di.xml configures it is held the same
    //    way: it builds, but without that configuration. Under `--strict-fallback`, so is
    //    every key left to runtime reflection.
    let excused: HashSet<&str> = ctx.excused_runtime().map(|r| r.class.as_str()).collect();
    let lost_arguments: Vec<RuntimeArguments> = ctx
        .runtime_arguments
        .iter()
        .filter(|r| !excused.contains(r.class.as_str()))
        .cloned()
        .collect();
    let null_files: HashSet<&str> = ctx
        .null_arguments
        .iter()
        .flat_map(|n| n.files.iter().map(String::as_str))
        .chain(lost_arguments.iter().flat_map(|r| r.files.iter().map(String::as_str)))
        .collect();
    let mut held: Vec<String> = Vec::new();
    changed.retain(|path| {
        if null_files.contains(path.as_str()) {
            held.push(path.clone());
            false
        } else {
            true
        }
    });

    // 1. Plugin-list scope ordering: pair a missing `a|b|…|plugin-list.php`
    //    with an extra file whose scope tokens are the same multiset in a
    //    different order. A pair whose content also differs is taken out of
    //    missing/extra too, but stays unexplained as one renamed change.
    if let Some(group) = plugin_list_scope_order(&mut missing, &mut extra, &mut renamed_changed, ctx) {
        known.push(group);
    }
    if let Some(group) = plugin_list_primary_first(&mut renamed_changed, ctx) {
        known.push(group);
    }

    // 2. Filename casing: pair a remaining missing path with a remaining extra
    //    path that is identical apart from ASCII case — a warning, and only on a
    //    case-insensitive filesystem. Elsewhere the pair stays missing + extra.
    let mut warnings: Vec<KnownGroup> = Vec::new();
    if ctx.case_insensitive_fs {
        if let Some(group) = filename_casing(&mut missing, &mut extra) {
            warnings.push(group);
        }
    }

    // 3. Disabled-module interceptors: a remaining missing interceptor whose
    //    owning module is disabled in config.php (no extra counterpart —
    //    magecommand simply doesn't generate it).
    if let Some(group) = disabled_module_interceptors(&mut missing, ctx) {
        known.push(group);
    }

    // 3b. Generated artifacts named after an enabled module that only a disabled
    //    module ever asks for (a factory behind a switched-off constructor's
    //    type-hint) — the file-level twin of rule 5a.
    if let Some(group) = disabled_reachable_artifacts(&mut missing, ctx) {
        known.push(group);
    }

    // 4. Code-generator version formatting: a changed file whose only difference
    //    is the generator formatting Magento changed between the archive's
    //    version and magecommand's 2.4.9 target (verified by normalizing both
    //    sides to byte-equality).
    if let Some(group) = generator_version_formatting(&mut changed, ctx) {
        known.push(group);
    }

    // 5c. Classes whose file sits outside every scan path — a component that
    //    registers as a module without being one. Stripped inside 5b–7 too, and
    //    the same component's generated artifacts are claimed out of `missing`
    //    here so the two halves never disagree.
    let mut outside_files: Vec<String> = Vec::new();
    missing.retain(|m| {
        if ctx.outside_scan_files.contains(m) {
            outside_files.push(m.clone());
            false
        } else {
            true
        }
    });
    if !ctx.outside_scan.is_empty() || !outside_files.is_empty() {
        let mut items: Vec<String> =
            ctx.outside_scan.iter().map(|k| k.replace("\\\\", "\\")).collect();
        items.extend(outside_files);
        items.sort();
        known.push(KnownGroup {
            kind: KnownKind::OutsideScanPaths,
            title: KnownKind::OutsideScanPaths.title().to_owned(),
            explanation:
                "These classes live in a composer package that registers itself as a MODULE from \
`registration.php` but ships no `etc/module.xml` and never appears in app/etc/config.php, so it is \
not an enabled module. The archive's compiler walks the ComponentRegistrar paths directly and \
compiled the package anyway; magecommand discovers modules by module.xml plus the enabled list, \
and since 2.4.9 compiles only enabled modules. Verified by location, not by name: each class \
resolves to a real file under none of the compile's scan roots (enabled module directories, the \
framework library paths, setup/src), so a missing framework or module entry still fails the diff."
                    .to_owned(),
            items,
            verified: true,
        });
    }

    // 5a. Types the archive reached only through a disabled module. Like rule 5c,
    //    their entries are stripped inside rules 5b–7's comparisons so the files
    //    claim under their natural patterns; this group carries the WHY.
    if !ctx.disabled_reachable.is_empty() {
        let mut items: Vec<String> =
            ctx.disabled_reachable.iter().map(|k| k.replace("\\\\", "\\")).collect();
        items.sort();
        let mut module_list: Vec<String> = ctx.disabled_modules.iter().cloned().collect();
        module_list.sort();
        known.push(KnownGroup {
            kind: KnownKind::DisabledModuleReachableType,
            title: KnownKind::DisabledModuleReachableType.title().to_owned(),
            explanation: format!(
                "These types are named after an ENABLED module, so the disabled-module rule \
does not recognize them — but nothing in the enabled codebase pulls them into the compile. Each \
one is declared by, or named as a parent class / implemented interface of, a class in a module \
disabled in app/etc/config.php ({}). The archive was produced by a Magento that compiled every \
module on disk, so those disabled classes dragged their interfaces into the interception walk; \
since 2.4.9 only enabled modules are compiled, so magecommand correctly leaves them out. The \
classic shape is an interface in a core module whose only implementations ship in a disabled \
payment module. Verified against the disabled modules' own source, one PHP header parse per file.",
                module_list.join(", ")
            ),
            items,
            verified: true,
        });
    }

    // 5b. Disabled-module DI-config entries: a changed metadata file (`global.php`,
    //    `<area>.php`) that becomes byte-identical once the top-level entries for
    //    classes in disabled modules are removed from both sides — the metadata
    //    analog of rule 3.
    if let Some(group) = disabled_module_metadata(&mut changed, ctx) {
        known.push(group);
    }

    // 5c'. Fewer lazy types: an archive `lazyTypes` allow-list that holds every
    //    class the output's does, and more. Set aside inside every metadata rule
    //    (see `set_aside_lazy_subset`); here the files whose only difference it
    //    is, and the warning naming the classes either way.
    if let Some(group) = fewer_lazy_types(&mut changed, ctx) {
        warnings.push(group);
    }

    // 6. Extra metadata: a changed metadata file that equals the archive once
    //    the allowlisted 2.4.9 additions are set aside (chiefly the `nonLazyTypes`
    //    section) — magecommand's target being ahead of the older archive.
    //    Disabled-module entries are stripped first so a file mixing disabled
    //    removals with those additions still qualifies.
    if let Some(group) = extra_metadata(&mut changed, ctx) {
        known.push(group);
    }

    // 7. ClassesScanner exclude-regex: a changed metadata file whose only
    //    remaining difference (after disabled removals + additions) is the
    //    generated directory-exclusion regex, whose alternation enumerates the
    //    enabled-module dirs — a stale archive lists a different set. Runs last so
    //    rules 5/6 claim the files where the regex was not the blocker.
    if let Some(group) = class_scanner_exclude_regex(&mut changed, ctx) {
        known.push(group);
    }

    // 7b. Setup-application classes a pre-2.4.8 reference never put in its area
    //    config. Stripped inside every metadata rule above like rule 5c's keys;
    //    here the files whose only difference they are, and the group naming
    //    the classes either way.
    if let Some(group) = setup_area_config(&mut changed, ctx) {
        known.push(group);
    }

    // 8. Constructor arguments left to runtime reflection, for classes di.xml
    //    configures nothing for. Their keys are stripped inside every metadata
    //    rule above, so a file mixing them with another pattern claims there;
    //    here the files whose ONLY difference they are, and the warning that
    //    names the classes either way.
    if let Some(group) = runtime_resolved_arguments(&mut changed, ctx) {
        warnings.push(group);
    }

    changed.extend(held);
    changed.sort();
    Classified {
        known,
        missing,
        extra,
        changed,
        renamed_changed,
        null_arguments: ctx.null_arguments.to_vec(),
        lost_arguments,
        warnings,
        unsafe_lazy_types: unsafe_lazy_types(&report.changed, ctx),
    }
}

/// The `lazyTypes` section of a metadata file: the byte range of the whole
/// section (header to closing `  ),\n`) and its keys as written (escaped).
fn lazy_types_section(text: &str) -> Option<(std::ops::Range<usize>, Vec<&str>)> {
    const HEADER: &str = "\n  'lazyTypes' => \n  array (\n";
    const CLOSE: &str = "  ),\n";
    let start = text.find(HEADER)? + 1;
    let body = start + HEADER.len() - 1;
    let rest = &text[body..];
    let close = if rest.starts_with(CLOSE) { 0 } else { rest.find(&format!("\n{CLOSE}"))? + 1 };
    let keys = rest[..close]
        .lines()
        .filter_map(|l| l.trim().strip_prefix('\'')?.strip_suffix("' => true,"))
        .collect();
    Some((start..body + close + CLOSE.len(), keys))
}

/// The two sides' `lazyTypes` keys, when both have the section and they differ
/// (as a set or in order).
fn lazy_types_pair<'a>(archive: &'a str, output: &'a str) -> Option<(Vec<&'a str>, Vec<&'a str>)> {
    let (_, a) = lazy_types_section(archive)?;
    let (_, b) = lazy_types_section(output)?;
    (a != b).then_some((a, b))
}

/// Both sides with their `lazyTypes` section removed, when the output's
/// allow-list is a subset of the archive's: every class the output may build
/// as a lazy ghost the reference may too, so what is left is only classes the
/// output builds eagerly — always safe. Anything else is left in place.
fn set_aside_lazy_subset<'a>(
    archive: &'a str,
    output: &'a str,
) -> (std::borrow::Cow<'a, str>, std::borrow::Cow<'a, str>) {
    use std::borrow::Cow;
    let subset = lazy_types_pair(archive, output).is_some_and(|(a, b)| {
        let a: HashSet<&str> = a.into_iter().collect();
        b.iter().all(|k| a.contains(k))
    });
    if !subset {
        return (Cow::Borrowed(archive), Cow::Borrowed(output));
    }
    let without = |text: &'a str| -> Cow<'a, str> {
        let (range, _) = lazy_types_section(text).expect("checked above");
        Cow::Owned(format!("{}{}", &text[..range.start], &text[range.end..]))
    };
    (without(archive), without(output))
}

/// Rule 5c': the archive's `lazyTypes` lists every class the output's does,
/// plus some. A warning, not a failure: a class absent from the allow-list is
/// constructed eagerly, which is how every class was built before the pass.
fn fewer_lazy_types(changed: &mut Vec<String>, ctx: &ClassifyCtx) -> Option<KnownGroup> {
    let mut files: HashSet<String> = HashSet::new();
    let mut classes: std::collections::BTreeSet<String> = Default::default();
    for c in changed.iter().filter(|c| c.starts_with("metadata/")) {
        let (Ok(a), Ok(b)) =
            (fs::read_to_string(ctx.archive.join(c)), fs::read_to_string(ctx.output.join(c)))
        else {
            continue;
        };
        let Some((ka, kb)) = lazy_types_pair(&a, &b) else { continue };
        let kb: HashSet<&str> = kb.into_iter().collect();
        let ka_set: HashSet<&str> = ka.iter().copied().collect();
        if !kb.iter().all(|k| ka_set.contains(k)) {
            continue;
        }
        files.insert(c.clone());
        classes.extend(ka.iter().filter(|k| !kb.contains(*k)).map(|k| k.replace("\\\\", "\\")));
    }
    if files.is_empty() {
        return None;
    }
    let files_ref: HashSet<&str> = files.iter().map(String::as_str).collect();
    claim_stripped(changed, ctx, Some(&files_ref));
    Some(KnownGroup {
        kind: KnownKind::FewerLazyTypes,
        title: KnownKind::FewerLazyTypes.title().to_owned(),
        explanation: "The reference's `lazyTypes` allow-list holds every class the output's \
does, and these as well (or the same classes in another order). Mage-OS's compiled factory builds \
a class as a PHP 8.4 lazy ghost only when it is on the list, so these are constructed eagerly \
instead: always correct, only slower."
            .to_owned(),
        items: classes.into_iter().collect(),
        verified: true,
    })
}

/// Classes the output's `lazyTypes` has and the archive's lacks, with the files
/// where. The reference keeps them eager, typically because its compiler could
/// not prove the constructor free of side effects.
fn unsafe_lazy_types(changed: &[String], ctx: &ClassifyCtx) -> Vec<RuntimeArguments> {
    let mut by_class: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for c in changed.iter().filter(|c| c.starts_with("metadata/")) {
        let (Ok(a), Ok(b)) =
            (fs::read_to_string(ctx.archive.join(c)), fs::read_to_string(ctx.output.join(c)))
        else {
            continue;
        };
        let Some((ka, kb)) = lazy_types_pair(&a, &b) else { continue };
        let ka: HashSet<&str> = ka.into_iter().collect();
        for k in kb.into_iter().filter(|k| !ka.contains(k)) {
            by_class.entry(k.replace("\\\\", "\\")).or_default().push(c.clone());
        }
    }
    by_class
        .into_iter()
        .map(|(class, files)| RuntimeArguments { class, files, configured: None })
        .collect()
}

/// Claim each changed file that is equal once `keys` are stripped (with the
/// output's allowlisted 2.4.9 additions set aside) — the files a key-set rule
/// fully explains.
fn claim_stripped(changed: &mut Vec<String>, ctx: &ClassifyCtx, files: Option<&HashSet<&str>>) {
    changed.retain(|c| {
        if files.is_some_and(|f| !f.contains(c.as_str())) || !c.starts_with("metadata/") {
            return true;
        }
        let (Ok(a), Ok(b)) =
            (fs::read_to_string(ctx.archive.join(c)), fs::read_to_string(ctx.output.join(c)))
        else {
            return true;
        };
        let ((sa, _), (sb, _)) = ctx.strip_pair(&a, &b);
        !(sa == sb || drop_allowed_additions(&sa, &sb) == sa)
    });
}

fn setup_area_config(changed: &mut Vec<String>, ctx: &ClassifyCtx) -> Option<KnownGroup> {
    if ctx.setup_area_config.is_empty() {
        return None;
    }
    claim_stripped(changed, ctx, None);
    let mut items: Vec<String> = ctx
        .setup_area_config
        .iter()
        .map(|k| k.split(SECTION_SEP).nth(1).unwrap_or(k).replace("\\\\", "\\"))
        .collect();
    items.sort();
    items.dedup();
    Some(KnownGroup {
        kind: KnownKind::SetupAreaConfig,
        title: KnownKind::SetupAreaConfig.title().to_owned(),
        explanation: "These classes are the setup application's own (their files are under \
setup/src). Since Magento 2.4.8 (magento/magento2#33161), setup:di:compile scans setup/src for the \
per-area DI config too, so magecommand, targeting 2.4.9, writes their `arguments` rows. The \
archive was built by a Magento that scanned setup/src only for code generation: this checkout's \
own DiCompileCommand leaves `setup` out of the AREA_CONFIG_GENERATOR paths. Verified by location \
and by that source, so a setup class a 2.4.8+ reference lacks still fails the diff."
            .to_owned(),
        items,
        verified: true,
    })
}

fn runtime_resolved_arguments(changed: &mut Vec<String>, ctx: &ClassifyCtx) -> Option<KnownGroup> {
    let harmless: Vec<&RuntimeArguments> = ctx.excused_runtime().collect();
    if harmless.is_empty() {
        return None;
    }
    let files: HashSet<&str> =
        harmless.iter().flat_map(|r| r.files.iter().map(String::as_str)).collect();
    claim_stripped(changed, ctx, Some(&files));
    let mut items: Vec<String> = harmless.iter().map(|r| r.class.clone()).collect();
    items.sort();
    Some(KnownGroup {
        kind: KnownKind::RuntimeResolvedArguments,
        title: KnownKind::RuntimeResolvedArguments.title().to_owned(),
        explanation: "magecommand could not resolve these constructors statically (an \
unreadable parent, such as a PHP built-in or eval-obfuscated vendor source, or a default it cannot \
evaluate), so it left the classes out of `arguments`. An absent key makes Magento's compiled \
factory reflect the constructor at runtime, which builds the class correctly; it never reads \
di.xml `<argument>` config, and none of these classes has any, so nothing is lost. Each costs a \
reflection on first use instead of a cached row."
            .to_owned(),
        items,
        verified: true,
    })
}

/// Scope tokens of a plugin-list cache filename, e.g.
/// `adminhtml|global|primary|plugin-list.php` -> `{adminhtml, global, primary}`
/// as a *sorted* vector (the order-insensitive identity). `None` if the
/// basename isn't a plugin-list cache file.
fn plugin_list_scopes(rel: &str) -> Option<Vec<String>> {
    let base = rel.rsplit('/').next().unwrap_or(rel);
    let inner = base.strip_suffix("|plugin-list.php")?;
    if inner.is_empty() {
        return None;
    }
    let mut scopes: Vec<String> = inner.split('|').map(str::to_owned).collect();
    scopes.sort();
    Some(scopes)
}

fn plugin_list_scope_order(
    missing: &mut Vec<String>,
    extra: &mut Vec<String>,
    renamed_changed: &mut Vec<RenamedChange>,
    ctx: &ClassifyCtx,
) -> Option<KnownGroup> {
    let mut items: Vec<String> = Vec::new();
    let mut claimed_missing: HashSet<String> = HashSet::new();
    let mut claimed_extra: HashSet<String> = HashSet::new();

    for m in missing.iter() {
        let Some(m_scopes) = plugin_list_scopes(m) else { continue };
        // Find an extra plugin-list file with the same scope multiset but a
        // different actual name (the reorder).
        let hit = extra.iter().find(|e| {
            !claimed_extra.contains(*e)
                && plugin_list_scopes(e).as_ref() == Some(&m_scopes)
                && *e != m
        });
        let Some(e) = hit else { continue };
        let e = e.clone();
        claimed_missing.insert(m.clone());
        claimed_extra.insert(e.clone());
        if !pair_is_equivalent(&ctx.archive.join(m), &ctx.output.join(&e), ctx.strict_ordering) {
            // The RENAME is explained; a content difference is not, and the two
            // are independent. Filing the pair under this group would hide a
            // content bug from `--fail-on-diff`, which is how six truncated
            // plugin lists per Adobe store went unreported for the tool's whole
            // life. Listing it as an unrelated missing + extra hides that the
            // two are one file. So it becomes one unexplained renamed change.
            renamed_changed.push(RenamedChange { archive: m.clone(), output: e });
            continue;
        }
        items.push(format!("{m}  ->  {e}"));
    }

    missing.retain(|m| !claimed_missing.contains(m));
    extra.retain(|e| !claimed_extra.contains(e));
    if items.is_empty() {
        return None;
    }

    let mut verified_note =
        "The paired files are byte-identical — only the cache-id filename differs. ".to_owned();
    if !renamed_changed.is_empty() {
        verified_note.push_str(&format!(
            "{} further pair(s) are the same rename but differ in content; they are listed as \
unexplained renamed changes. ",
            renamed_changed.len()
        ));
    }
    Some(KnownGroup {
        kind: KnownKind::PluginListScopeOrder,
        title: KnownKind::PluginListScopeOrder.title().to_owned(),
        explanation: format!(
            "The plugin-list cache filename encodes the config scopes it was compiled from. \
magecommand sorts those scope names alphabetically (e.g. `global|primary`), matching Mage-OS; \
the archive lists them in the order the generator built its scope scheme (e.g. `primary|global`). \
{verified_note}\
Deterministic, sorted names mean the same scope set always maps to one cache file regardless of \
the order scopes are requested in — magento/magento2#40408 by Jakub Winkler, which Mage-OS \
merged and Adobe did not."
        ),
        items,
        verified: true,
    })
}

/// Renamed plugin-list pairs whose content differs only because the archive's
/// generator read `primary` before module `global`: the archive side matches
/// the output's list re-derived in that order.
///
/// Magento Open Source's `PluginListGenerator::write()` only appends a scope,
/// so its compile reads `[primary, global]`; where a type has plugins in both
/// `app/etc/di.xml` and a module, ties on `sortOrder` then run `app/etc`'s
/// first, and a module's re-declaration wins. Its runtime never loads those
/// files (magento/magento2#40407) and rebuilds the lists module `global`
/// first — the order magecommand writes. So the archive side describes no
/// behaviour, and the pair is explained only when the re-derivation
/// reproduces it exactly; any other content difference stays unexplained.
fn plugin_list_primary_first(renamed_changed: &mut Vec<RenamedChange>, ctx: &ClassifyCtx) -> Option<KnownGroup> {
    if renamed_changed.is_empty() {
        return None;
    }
    let dir = (ctx.primary_first_plugin_lists?)()?;
    let mut items: Vec<String> = Vec::new();
    renamed_changed.retain(|r| {
        // Flat by file name: the trees may be whole `generated/` dirs or the
        // `metadata/` dirs themselves.
        let Some(file) = Path::new(&r.output).file_name() else { return true };
        let primary_first = dir.join(crate::pluginlist::PRIMARY_FIRST_DIR).join(file);
        let modules_first = dir.join(crate::pluginlist::MODULES_FIRST_DIR).join(file);
        // Both sides: the archive is Magento's order, AND the output is what
        // magecommand compiles from this checkout — or a wrong output would
        // hide behind a correct archive.
        let explained = primary_first.is_file()
            && modules_first.is_file()
            && pair_is_equivalent(&ctx.archive.join(&r.archive), &primary_first, ctx.strict_ordering)
            && pair_is_equivalent(&ctx.output.join(&r.output), &modules_first, ctx.strict_ordering);
        if explained {
            items.push(format!("{}  ->  {}", r.archive, r.output));
            false
        } else {
            true
        }
    });
    if items.is_empty() {
        return None;
    }
    Some(KnownGroup {
        kind: KnownKind::PluginListPrimaryFirst,
        title: KnownKind::PluginListPrimaryFirst.title().to_owned(),
        explanation: "The archive's generator (Magento Open Source) reads `app/etc/di.xml` before the \
modules' `di.xml`; magecommand, like the runtime, reads the modules first. On a type with plugins in \
both, that changes which declaration wins and the order of plugins tied on sortOrder. Each archive \
file is identical to magecommand's own list re-derived in the archive's order, and each output \
file to the list magecommand compiles from this checkout, so nothing else differs. Magento never loads these archive files — their cache ids do not match the ones its \
runtime asks for (magento/magento2#40407) — and rebuilds the lists in magecommand's order."
            .to_owned(),
        items,
        verified: true,
    })
}

/// Missing generated artifacts whose own name belongs to an ENABLED module, but
/// which the archive only holds because a DISABLED module asked for them.
///
/// The file-level twin of [`disabled_reachable_types`]. A factory is emitted
/// because some constructor type-hints it, and the hint may live in a module
/// that is switched off: `code/Magento/Checkout/Model/Type/OnepageFactory.php`
/// is named after enabled `Magento_Checkout`, so [`disabled_artifact_module`]
/// cannot see it, yet the only class asking for it is disabled
/// `Magento_Paypal`'s `Express\Checkout`. Same evidence, same conservatism: no
/// disabled module naming the type means the file stays flagged.
fn disabled_reachable_artifacts(
    missing: &mut Vec<String>,
    ctx: &ClassifyCtx,
) -> Option<KnownGroup> {
    if ctx.disabled_types.is_empty() {
        return None;
    }
    let mut items: Vec<String> = Vec::new();
    let mut claimed: HashSet<String> = HashSet::new();

    for m in missing.iter() {
        let stripped = m.strip_prefix("code/").unwrap_or(m);
        if !is_generated_artifact_path(stripped) {
            continue;
        }
        let Some(ty) = generated_artifact_type(m) else { continue };
        if ctx.disabled_types.contains(&ty.to_ascii_lowercase()) {
            items.push(m.clone());
            claimed.insert(m.clone());
        }
    }

    if items.is_empty() {
        return None;
    }
    missing.retain(|m| !claimed.contains(m));
    items.sort();

    Some(KnownGroup {
        kind: KnownKind::DisabledModuleReachableArtifact,
        title: KnownKind::DisabledModuleReachableArtifact.title().to_owned(),
        explanation:
            "These artifacts are named after an ENABLED module, so the disabled-module rule does \
not recognize them — but the only code that asks for them is switched off. A factory is generated \
because some constructor type-hints it, and here every such type-hint lives in a module disabled \
in app/etc/config.php. The archive was produced by a Magento that compiled every module on disk, \
so those constructors were read and the factories emitted; since 2.4.9 only enabled modules are \
compiled, and nothing left in the codebase can ask for these. Verified against the disabled \
modules' own source, one PHP header parse per file."
                .to_owned(),
        items,
        verified: true,
    })
}

fn filename_casing(missing: &mut Vec<String>, extra: &mut Vec<String>) -> Option<KnownGroup> {
    let mut items: Vec<String> = Vec::new();
    let mut claimed_missing: HashSet<String> = HashSet::new();
    let mut claimed_extra: HashSet<String> = HashSet::new();

    for m in missing.iter() {
        let m_lower = m.to_ascii_lowercase();
        let hit = extra
            .iter()
            .find(|e| !claimed_extra.contains(*e) && e.to_ascii_lowercase() == m_lower && *e != m);
        let Some(e) = hit else { continue };
        items.push(format!("{m}  ->  {e}"));
        claimed_missing.insert(m.clone());
        claimed_extra.insert(e.clone());
    }

    if items.is_empty() {
        return None;
    }
    missing.retain(|m| !claimed_missing.contains(m));
    extra.retain(|e| !claimed_extra.contains(e));

    Some(KnownGroup {
        kind: KnownKind::FilenameCasing,
        title: KnownKind::FilenameCasing.title().to_owned(),
        explanation:
            "These paths differ only in letter case (e.g. `Tierprice` vs `TierPrice`). On this \
case-insensitive filesystem (macOS) a tree cannot hold both spellings, so which one each side kept \
can depend on creation order, and the two cannot be compared here. Not counted as a failure; \
verify on Linux, where a case mismatch IS a difference — the autoloader asks for one exact \
spelling."
                .to_owned(),
        items,
        verified: true,
    })
}

/// The type a generated-code path stands for, as a PHP name.
///
/// Best-effort, and deliberately fail-closed: Magento maps BOTH `\\` and `_` to
/// `/` when it writes the file, so a path cannot always be inverted (a segment
/// could have been either). A name that inverts wrongly simply will not be found
/// in the disabled-module evidence set, so the file stays flagged rather than
/// being claimed on a bad name.
///
/// `code/Magento/Swagger/Controller/Index/Interceptor.php` ->
/// `Magento\Swagger\Controller\Index\Interceptor`. The leading `code/` is
/// optional: `di verify` is pointed at a whole `generated/` tree as often as at
/// its `code/` half, and a path parsed with the prefix still attached used to
/// read its vendor as the literal `code`. That is what silently disabled the
/// disabled-module rule for every whole-tree comparison — the shape CI runs.
fn generated_artifact_type(rel: &str) -> Option<String> {
    let rel = rel.strip_prefix("code/").unwrap_or(rel);
    let stem = rel.strip_suffix(".php")?;
    if stem.is_empty() || stem.contains('.') {
        return None;
    }
    Some(stem.replace('/', "\\"))
}

/// Module owning a generated artifact, if that module is disabled.
///
/// The artifact's path mirrors its PHP namespace, so the first two segments are
/// `Vendor/Module` — `Magento/Swagger/Controller/Index/Interceptor.php` ->
/// `Magento_Swagger`. Covers every kind the compile emits, not just
/// interceptors: a disabled module's `*Factory.php` and `*/Proxy.php` are just
/// as absent from a 2.4.9 compile, and used to be reported raw (60 of them on
/// the store that surfaced this).
fn disabled_artifact_module(rel: &str, disabled: &HashSet<String>) -> Option<String> {
    let rel = rel.strip_prefix("code/").unwrap_or(rel);
    if !is_generated_artifact_path(rel) {
        return None;
    }
    let mut segs = rel.split('/');
    let vendor = segs.next()?;
    let module = segs.next()?;
    let name = format!("{vendor}_{module}");
    disabled.contains(&name).then_some(name)
}

/// Whether a generated-code path names one of the artifact kinds the compile
/// emits.
///
/// Asks the code generator's own `generatedEntities` registry rather than
/// listing suffixes here. Hand-listing them is what made this incomplete twice:
/// first only `/Interceptor.php` (missing every disabled module's factories and
/// proxies), then those three (missing `…Extension` and `…ExtensionInterface`,
/// which is 46 files on one store and 50 on another once MSI is switched off).
/// The registry has fourteen entries — repositories, mappers, persistors,
/// search-results and the rest — and a new one now needs no change here.
///
/// The WHOLE path-derived name is classified, not its last segment: the registry
/// requires a non-empty dispatch source before the suffix, so a bare
/// `Interceptor` (which is exactly what an interceptor's last segment is) does
/// not classify, while `Magento\Inventory\…\Collection\Interceptor` does.
fn is_generated_artifact_path(rel: &str) -> bool {
    generated_artifact_type(rel).is_some_and(|name| crate::codegen::classify(&name).is_some())
}

fn disabled_module_interceptors(missing: &mut Vec<String>, ctx: &ClassifyCtx) -> Option<KnownGroup> {
    if ctx.disabled_modules.is_empty() {
        return None;
    }
    let mut items: Vec<String> = Vec::new();
    let mut claimed: HashSet<String> = HashSet::new();
    let mut modules: HashSet<String> = HashSet::new();

    for m in missing.iter() {
        if let Some(module) = disabled_artifact_module(m, ctx.disabled_modules) {
            items.push(format!("{m}  ({module}, disabled)"));
            claimed.insert(m.clone());
            modules.insert(module);
        }
    }

    if items.is_empty() {
        return None;
    }
    missing.retain(|m| !claimed.contains(m));

    let mut module_list: Vec<String> = modules.into_iter().collect();
    module_list.sort();
    Some(KnownGroup {
        kind: KnownKind::DisabledModuleInterceptor,
        title: KnownKind::DisabledModuleInterceptor.title().to_owned(),
        explanation: format!(
            "These generated artifacts — interceptors, proxies and factories — belong to classes \
in modules disabled in app/etc/config.php ({}). Since Magento 2.4.9, setup:di:compile compiles \
only enabled modules, so magecommand — which targets 2.4.9 / Mage-OS 3.1.0 — correctly omits them. \
The archive was produced by an older Magento (2.4.8 or earlier) that compiled every module on disk \
regardless of enable-state. Skipping disabled modules is the improvement: it never generates code \
that can't run.",
            module_list.join(", ")
        ),
        items,
        verified: true,
    })
}

/// The `Vendor_Module` owning a DI-config entry key, if that module is disabled.
///
/// Keys in a `var_export`ed metadata file are double-backslash escaped, e.g.
/// `BigBridge\\TaxExceptions\\Helper\\ConfigHelper` -> `BigBridge_TaxExceptions`.
/// Virtual types and other non-FQCN keys (no `\\`) never match a module name.
fn metadata_entry_module_disabled(key: &str, disabled: &HashSet<String>) -> bool {
    let mut segs = key.split("\\\\");
    let (Some(vendor), Some(module)) = (segs.next(), segs.next()) else {
        return false;
    };
    if vendor.is_empty() || module.is_empty() {
        return false;
    }
    disabled.contains(&format!("{vendor}_{module}"))
}

/// The class key of a *top-level* DI-config entry, if `line` is one.
///
/// `var_export` indents each nesting level by two spaces. Two file shapes carry
/// class-keyed entries: the sectioned area files (`global.php`, `<area>.php`),
/// where a class is a child of an `arguments`/`preferences`/`instanceTypes`/
/// `nonLazyTypes` section and so sits at **four** spaces; and the flat
/// `interception.php` map, whose class keys sit at **two**. Both are accepted.
/// A two-space *section header* (`  'arguments' =>`) also matches here, but it has
/// no `\\`, so [`metadata_entry_module_disabled`] never treats it as a module
/// class — only real `Vendor\\Module\\…` keys are ever stripped. Deeper argument
/// lines (six-plus spaces) have a space, not a quote, at the tested position and
/// are rejected.
/// Every top-level entry key of a metadata file — see [`top_level_entry_key`].
fn entry_keys(text: &str) -> HashSet<&str> {
    text.lines().filter_map(top_level_entry_key).collect()
}

/// Every top-level entry key with the section it sits in: `(section, key)`. In
/// an area file the indent-two keys open sections (`arguments`, `preferences`,
/// `nonLazyTypes`, …) and the entries sit at indent four under them; a flat
/// file's indent-two entries get the empty section. Keyed this way, a class the
/// output lists only in `nonLazyTypes` does not count as present in `arguments`.
fn section_entry_keys(text: &str) -> HashSet<(&str, &str)> {
    let mut keys = HashSet::new();
    let mut section = "";
    for line in text.lines() {
        if let Some((sec, key)) = sectioned_key(line, &mut section) {
            keys.insert((sec, key));
        }
    }
    keys
}

/// Separates the section from the key in a section-qualified expected entry,
/// which [`strip_expected_entries`] matches only inside that section.
const SECTION_SEP: char = '\u{1f}';

/// The expected-set entry for `key` inside `section` only (`preferences␟K`).
/// A bare key in an expected set is stripped from every section; this one is
/// not, so a rule can excuse one kind of entry without hiding a different one
/// that happens to share the key.
pub fn section_key(section: &str, key: &str) -> String {
    format!("{section}{SECTION_SEP}{key}")
}

/// [`section_key`] narrowed to one inline value (`preferences␟K␟'V'`, the value
/// as written), so only that exact entry is excused.
pub fn section_value_key(section: &str, key: &str, value: &str) -> String {
    format!("{section}{SECTION_SEP}{key}{SECTION_SEP}{value}")
}

/// [`top_level_entry_key`], plus the section the key belongs to; `section`
/// tracks the most recent indent-two block opener across calls.
fn sectioned_key<'t>(line: &'t str, section: &mut &'t str) -> Option<(&'t str, &'t str)> {
    let key = top_level_entry_key(line)?;
    if line.starts_with("    ") {
        return Some((*section, key));
    }
    if line.ends_with("=>") || line.ends_with("=> ") {
        *section = key;
    } else {
        *section = "";
    }
    Some(("", key))
}

fn top_level_entry_key(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("    '").or_else(|| line.strip_prefix("  '"))?;
    let end = rest.find("' =>")?;
    Some(&rest[..end])
}

/// Remove every top-level DI-config entry whose class key belongs to a disabled
/// module — or is in one of the expected-key sets (a type only a disabled module
/// reached, one outside the scan paths) — so two metadata files can be compared
/// modulo that expected noise.
///
/// A disabled module's key is stripped only when the output (`in_output`, the
/// output file's keys by section) does not have it in the same section. The excuse is that a 2.4.9 compile
/// emits nothing for a disabled module, while the archive's older compiler did;
/// a key the OUTPUT carries is outside that excuse — magecommand compiled the
/// module after all, or enabled code builds the class — and stripping it from
/// both sides would hide whatever its value is. The expected-key sets need no
/// such guard: they are built from archive-only keys to begin with.
///
/// The block a key introduces is either a single inline line (`'K' => NULL,`) or
/// a `var_export` array spanning to its own indent-four `    ),` close; both are
/// dropped in full. Lines are re-joined with `\n`; the same transform on both
/// sides keeps any surviving difference intact for an exact comparison.
fn strip_expected_entries(
    text: &str,
    disabled: &HashSet<String>,
    expected: &HashSet<String>,
    reachable: &HashSet<String>,
    in_output: &HashSet<(&str, &str)>,
) -> (String, bool) {
    let mut out = String::with_capacity(text.len());
    let mut stripped = false;
    let mut section = "";
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if let Some((sec, key)) = sectioned_key(line, &mut section) {
            if (metadata_entry_module_disabled(key, disabled) && !in_output.contains(&(sec, key)))
                || expected.contains(key)
                || (!sec.is_empty()
                    && (expected.contains(&section_key(sec, key))
                        || expected.contains(&section_value_key(sec, key, entry_value(line)))))
                || reachable.contains(key)
            {
                stripped = true;
                // A block value (`'K' =>` with the value on the following lines)
                // runs to a `)` at the key's own indentation; an inline value is
                // just `line`. (Flat-map interception entries are always inline
                // scalars, so the block branch only ever fires for area files.)
                if line.ends_with("=>") || line.ends_with("=> ") {
                    let indent = line.len() - line.trim_start().len();
                    let close = format!("{}),", " ".repeat(indent));
                    for inner in lines.by_ref() {
                        if inner == close {
                            break;
                        }
                    }
                }
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    let (out, rewrote) = canonicalize_disabled_interceptor_refs(&out, disabled);
    (out, stripped || rewrote)
}

/// Rewrite `'Vendor\\Module\\…\\Interceptor'` to the plain class it wraps, for
/// every DISABLED module — the value-level twin of the entry strip.
///
/// A disabled module's class can still be injected into an ENABLED one: on a
/// store where `Magento_PaypalGraphQl` is on while `Magento_Paypal` is off, the
/// resolver's constructor type-hints `…\Payflow\Transparent`, whose file is
/// composer-installed and autoloadable whatever config.php says. The archive's
/// compiler merged the disabled module's di.xml, found plugins on that class and
/// recorded `Transparent\Interceptor`; magecommand, compiling only enabled
/// modules, sees no plugins on it, generates no interceptor, and records plain
/// `Transparent` — which is both correct for 2.4.9 and the only reference that
/// resolves against the tree it just wrote. Equating the two is what lets such a
/// file claim.
///
/// Only disabled modules are rewritten, and only the interceptor suffix, so an
/// enabled class losing its interceptor still shows up as a real difference.
fn canonicalize_disabled_interceptor_refs(
    text: &str,
    disabled: &HashSet<String>,
) -> (String, bool) {
    // Escaped `\Interceptor` as it appears inside a var_export'ed string.
    const SUFFIX: &str = "\\\\Interceptor";
    if disabled.is_empty() || !text.contains(SUFFIX) {
        return (text.to_owned(), false);
    }
    let mut out = String::with_capacity(text.len());
    let mut rewrote = false;
    let mut rest = text;
    while let Some(open) = rest.find('\'') {
        let (head, tail) = rest.split_at(open + 1);
        out.push_str(head);
        let Some(close) = tail.find('\'') else {
            rest = tail;
            break;
        };
        let (literal, after) = tail.split_at(close);
        match literal
            .strip_suffix(SUFFIX)
            .filter(|subject| metadata_entry_module_disabled(subject, disabled))
        {
            Some(subject) => {
                out.push_str(subject);
                rewrote = true;
            }
            None => out.push_str(literal),
        }
        rest = after;
    }
    out.push_str(rest);
    (out, rewrote)
}

/// Types the archive's compile reached **only by way of a disabled module**.
///
/// The name-prefix rule ([`metadata_entry_module_disabled`]) explains an
/// archive-only entry when the key *itself* is named after a disabled module.
/// It misses the indirect case: `Magento\Payment\Model\Method\TransparentInterface`
/// is owned by the enabled `Magento_Payment`, yet the only class implementing it
/// lives in the disabled `Magento_Paypal`. The archive's compiler scanned every
/// module on disk, so implementing it pulled the interface into
/// `Interception\Config\Config::_inheritInterception`'s walk; magecommand
/// compiles only enabled modules, so nothing reaches it. Before this, one such
/// entry left the whole of `interception.php` flagged as unexplained.
///
/// Evidence is positive and drawn from the disabled modules' own source: a
/// candidate is claimed only when a disabled module **declares** the type, or
/// **names it as a parent** (`extends`/`implements`) of something it declares —
/// which is exactly how Magento's `Relations::getParents` would have reached it.
/// A candidate no disabled module touches stays flagged.
///
/// Candidates are archive-only keys, and only those absent from *every* output
/// file, so stripping the key from both sides can never mask a changed value.
/// (The one thing this cannot rule out is a type an enabled module *should* have
/// reached through its own ancestry and didn't — that path is what produced the
/// output being checked, so it can't also serve as independent evidence.)
pub fn disabled_reachable_types(
    report: &CompareReport,
    archive: &Path,
    output: &Path,
    disabled_modules: &HashSet<String>,
    reached: &HashSet<String>,
) -> HashSet<String> {
    if disabled_modules.is_empty() || reached.is_empty() {
        return HashSet::new();
    }
    archive_only_entry_keys(report, archive, output, disabled_modules)
        .into_iter()
        .filter(|k| reached.contains(&k.replace("\\\\", "\\").to_ascii_lowercase()))
        .collect()
}

/// The class names in a resolved type expression: `?A\B` -> `A\B`,
/// `A\B|C\D` -> both, and scalars/`self`/`static` -> nothing. The parser has
/// already resolved each name against the file's namespace and `use` imports, so
/// these are FQCNs.
///
/// Global-namespace names are kept, not just namespaced ones: `\DOMDocument` is
/// a perfectly good hint, and the interception map carries an entry for it. They
/// are told apart from scalars by an explicit keyword list rather than by the
/// presence of a separator.
fn hinted_type_names(ty: &str) -> Vec<String> {
    const KEYWORDS: &[&str] = &[
        "array", "callable", "bool", "float", "int", "string", "iterable", "object", "mixed",
        "never", "void", "null", "false", "true", "self", "static", "parent",
    ];
    ty.split(['|', '&'])
        .map(|part| part.trim().trim_start_matches('?').trim_start_matches('\\'))
        .filter(|part| {
            !part.is_empty() && !KEYWORDS.contains(&part.to_ascii_lowercase().as_str())
        })
        .map(str::to_owned)
        .collect()
}

/// Top-level DI-config entry keys the archive has and the output lacks, across
/// the changed `var_export`ed metadata files — the candidate set for
/// [`disabled_reachable_types`], minus what the name-prefix rule already covers.
///
/// Only type-shaped keys qualify — see [`is_type_shaped_key`]. A key present in
/// *any* output file is dropped,
/// even if some other file lacks it — stripping such a key from both sides could
/// mask a changed value (`=> true` vs `=> false`), and the strip is per-key, not
/// per-file.
fn archive_only_entry_keys(
    report: &CompareReport,
    archive: &Path,
    output: &Path,
    disabled_modules: &HashSet<String>,
) -> HashSet<String> {
    let mut candidates: HashSet<String> = HashSet::new();
    let mut in_output: HashSet<String> = HashSet::new();
    for rel in &report.changed {
        let (Ok(a), Ok(b)) =
            (fs::read_to_string(archive.join(rel)), fs::read_to_string(output.join(rel)))
        else {
            continue;
        };
        if !a.starts_with("<?php return array (") {
            continue;
        }
        let b_keys: HashSet<&str> = b.lines().filter_map(top_level_entry_key).collect();
        in_output.extend(b_keys.iter().map(|k| (*k).to_owned()));
        for key in a.lines().filter_map(top_level_entry_key) {
            if !b_keys.contains(key)
                && is_type_shaped_key(key)
                && !metadata_entry_module_disabled(key, disabled_modules)
            {
                candidates.insert(key.to_owned());
            }
        }
    }
    candidates.retain(|k| !in_output.contains(k));
    candidates
}

/// [`crate::interception::internal_relations`] keyed case-insensitively: the
/// evidence set is lowercased, the table is written in PHP's declared case.
fn internal_relations_ci(lower: &str) -> Option<&'static [&'static str]> {
    const BUILTINS: &[&str] = &[
        "DOMDocument", "FilterIterator", "IteratorIterator", "RecursiveFilterIterator",
        "SplFileObject", "SplTempFileObject", "SplFileInfo", "ArrayIterator", "ArrayObject",
        "SessionHandler", "SimpleXMLElement", "Exception", "RuntimeException", "LogicException",
        "ErrorException", "JsonException", "InvalidArgumentException", "DomainException",
        "LengthException", "BadFunctionCallException", "BadMethodCallException",
        "OutOfRangeException", "OutOfBoundsException", "RangeException", "OverflowException",
        "UnderflowException", "UnexpectedValueException", "DateTime", "DateTimeImmutable",
    ];
    let declared = BUILTINS.iter().find(|n| n.eq_ignore_ascii_case(lower))?;
    crate::interception::internal_relations(declared)
}

/// Whether a metadata entry key could name a PHP type.
///
/// A namespaced `Vendor\\Class` obviously can. So can a GLOBAL-namespace class:
/// `DOMDocument`, `DOMNode` and `DOMParentNode` all get interception entries, and
/// on a store with Page Builder switched off they are reachable only through it —
/// requiring a namespace separator left exactly those three unexplained.
///
/// The two things at this indentation that are NOT types are told apart by their
/// first character: `var_export` section headers (`arguments`, `preferences`,
/// `instanceTypes`, `nonLazyTypes`) and Magento's virtual types (written
/// lowercase-initial by convention) both begin lowercase, while a PHP class name
/// begins uppercase. Membership in the disabled-module evidence set is still the
/// real gate; this only keeps obvious non-types out of the candidate pool.
fn is_type_shaped_key(key: &str) -> bool {
    key.contains("\\\\") || key.chars().next().is_some_and(|c| c.is_ascii_uppercase())
}

/// Archive-only entries whose class FILE lies outside every path the compile
/// scans.
///
/// A composer package can call
/// `ComponentRegistrar::register(ComponentRegistrar::MODULE, 'Vendor_Name', …)`
/// from `registration.php` while shipping no `etc/module.xml` and never
/// appearing in `config.php` — bigbridge/deployersupport does exactly this. The
/// archive's compiler walks the ComponentRegistrar paths directly, so it scans
/// and compiles the package; magecommand discovers modules by `etc/module.xml`
/// and an enabled-list entry, so it does not. Neither is an enabled module by
/// 2.4.9's rules, and its classes cannot be instantiated through the compiled
/// config anyway.
///
/// Evidence is the file's location, not the name: the key is claimed only when
/// the class resolves to a real file that sits under none of the compile's scan
/// roots (enabled module directories, the framework library paths, `setup/src`).
/// A class the resolver cannot place, or one inside those roots, stays flagged —
/// so a genuinely missing framework or module entry is never absorbed.
/// Every path the compile scans: the ENABLED modules, the framework library
/// paths, `setup/src`, and `generated/`.
///
/// `generated/` belongs here because it is compile OUTPUT, not a package outside
/// the module system. Omitting it made every generated factory resolve "outside
/// the scan" and be absorbed by the broad rule instead of the specific one that
/// actually explains it.
fn scan_roots(magento: &magequery_core::Magento) -> Vec<std::path::PathBuf> {
    let mut roots: Vec<std::path::PathBuf> = magento
        .modules()
        .iter()
        .filter(|m| m.enabled)
        .map(|m| m.path.clone())
        .collect();
    roots.extend(magento.library_paths().iter().cloned());
    roots.push(magento.root().join("setup/src"));
    roots.push(magento.root().join("generated"));
    roots
}

/// Whether `name` resolves to a real file that sits outside every scan root.
///
/// A GENERATED name (`…\Interceptor`, `…Factory`, `…\Proxy`) has no source file
/// of its own, so it is resolved through its dispatch subject instead. Both the
/// metadata keys and the artifact paths need this: the same component shows up
/// as `Foo\Bar` in one place and `Foo\Bar\Interceptor` in the other, and
/// resolving only the literal name explained one and left the other to fail the
/// build.
fn resolves_outside_scan(
    magento: &magequery_core::Magento,
    roots: &[std::path::PathBuf],
    name: &str,
) -> bool {
    let outside = |n: &str| {
        let class = magequery_core::ClassName::new(n.to_owned());
        magento
            .class_file(&class)
            .is_some_and(|file| !roots.iter().any(|r| file.starts_with(r)))
    };
    outside(name)
        || crate::codegen::classify(name).is_some_and(|(_, subject)| outside(&subject))
}

/// Missing generated ARTIFACTS whose SUBJECT class lives outside every scan path
/// — the file-level twin of [`outside_scan_types`].
///
/// An artifact has no source file of its own, so resolving its own name always
/// fails and [`outside_scan_types`] cannot see it. Its subject does resolve: for
/// `…\Controller\Post\Livewire\Interceptor` the generator's dispatch source is
/// `…\Controller\Post\Livewire`, and if THAT sits outside the scan paths the
/// artifact was only ever emitted because the archive compiled a component the
/// module system does not enable.
///
/// Without this the two rules disagreed about one component: 84 of its entries
/// were explained and 3 of its generated artifacts still failed the build, which
/// is the worst of both — most of the evidence hidden, a remnant left to chase.
pub fn outside_scan_artifacts(
    report: &CompareReport,
    magento: Option<&magequery_core::Magento>,
) -> HashSet<String> {
    let Some(magento) = magento else { return HashSet::new() };
    let roots = scan_roots(magento);
    report
        .missing
        .iter()
        .filter(|rel| {
            generated_artifact_type(rel)
                .is_some_and(|name| resolves_outside_scan(magento, &roots, &name))
        })
        .cloned()
        .collect()
}

pub fn outside_scan_types(
    report: &CompareReport,
    archive: &Path,
    output: &Path,
    magento: Option<&magequery_core::Magento>,
    disabled_modules: &HashSet<String>,
    already_explained: &HashSet<String>,
) -> HashSet<String> {
    let Some(magento) = magento else { return HashSet::new() };
    let candidates = archive_only_entry_keys(report, archive, output, disabled_modules);
    if candidates.is_empty() {
        return HashSet::new();
    }

    let roots = scan_roots(magento);

    candidates
        .into_iter()
        // A more specific rule has first claim, so the attribution stays honest.
        .filter(|key| !already_explained.contains(key))
        .filter(|key| resolves_outside_scan(magento, &roots, &key.replace("\\\\", "\\")))
        .collect()
}

/// Every type the DISABLED modules put in front of the archive's compiler.
///
/// Three ways a disabled module drags a type into a compile that scans every
/// module on disk, all read from one PHP header parse per file (never an
/// execution), the modules walked in parallel under the same exclusion rules as
/// the real scan:
///
/// - it **declares** the type;
/// - it names the type as a **parent** (`extends`/`implements`) — this is how
///   `Relations::getParents` reaches a core interface whose only implementations
///   ship in a disabled payment module;
/// - it **type-hints** the type in a signature — which is how the compiler
///   decides to emit a `…Factory`. `Magento\Checkout\Model\Type\OnepageFactory`
///   exists in the archive for exactly one reason: disabled `Magento_Paypal`'s
///   `Express\Checkout` constructor asks for it.
///
/// Transitivity needs no closure pass: a parent that is itself declared in a
/// disabled module contributes its own parents when that file is parsed, and a
/// chain leaving the disabled set lands on an enabled class whose ancestry the
/// compile already walks.
///
/// "Disabled" here is [`disabled_module_names`]'s two shapes — switched off in
/// `config.php`, or dropped from it entirely — not just the `=> 0` half.
pub fn disabled_module_types(
    magento: Option<&magequery_core::Magento>,
    disabled: &HashSet<String>,
) -> HashSet<String> {
    let Some(magento) = magento else { return HashSet::new() };
    if disabled.is_empty() {
        return HashSet::new();
    }
    disabled_module_type_closure(magento, disabled)
}

/// Every module the compile will NOT compile, by name — the single definition
/// of "off" the classifiers share.
///
/// A module is off in two shapes, and nothing downstream can tell them apart:
/// `'Vendor_Module' => 0` in `app/etc/config.php`, or **no entry at all**. The
/// second is how a module is normally switched off once its package stays
/// installed — `composer remove` is a separate decision, so the line goes and
/// the code stays on disk. Only the first reaches [`Magento::modules`]; the
/// second is reported apart as `module_check().on_disk_not_in_config`, so
/// reading `!enabled` alone makes a whole removed module invisible here, and
/// every artifact only it asked for lands unexplained.
///
/// [`Magento::modules`]: magequery_core::Magento::modules
pub fn disabled_module_names(magento: Option<&magequery_core::Magento>) -> HashSet<String> {
    let Some(magento) = magento else { return HashSet::new() };
    magento
        .modules()
        .iter()
        .filter(|m| !m.enabled)
        .map(|m| m.name.to_string())
        .chain(
            magento
                .module_check()
                .on_disk_not_in_config
                .iter()
                .map(|m| m.name.to_string()),
        )
        .collect()
}

fn disabled_module_type_closure(
    magento: &magequery_core::Magento,
    disabled: &HashSet<String>,
) -> HashSet<String> {
    use rayon::prelude::*;

    let dirs: Vec<std::path::PathBuf> = magento
        .modules()
        .iter()
        .filter(|m| !m.enabled && disabled.contains(&m.name.to_string()))
        .map(|m| m.path.clone())
        // A module dropped from config.php never reaches `modules()` at all —
        // see [`disabled_module_names`]. Its source is still on disk and still
        // the reason the archive holds artifacts nothing enabled asks for, so
        // it has to be walked like any other switched-off module.
        .chain(
            magento
                .module_check()
                .on_disk_not_in_config
                .iter()
                .filter(|m| disabled.contains(&m.name.to_string()))
                .map(|m| m.path.clone()),
        )
        .collect();

    let mut reached: HashSet<String> = dirs
        .par_iter()
        .map(|dir| {
            let mut files = Vec::new();
            crate::definitions::collect_included(
                dir,
                dir,
                crate::definitions::PathKind::Module,
                &mut files,
            );
            let mut out: HashSet<String> = HashSet::new();
            for file in files {
                let Ok(src) = fs::read(&file) else { continue };
                for decl in magecommand_php::parse_file(&src).declarations {
                    let mut add = |name: String| {
                        out.insert(name.to_ascii_lowercase());
                    };
                    add(decl.fqcn);
                    decl.extends.into_iter().for_each(&mut add);
                    decl.implements.into_iter().for_each(&mut add);
                    for method in &decl.methods {
                        for param in &method.params {
                            let Some(ty) = param.ty.as_deref() else { continue };
                            hinted_type_names(ty).into_iter().for_each(&mut add);
                        }
                    }
                }
            }
            out
        })
        .reduce(HashSet::new, |mut a, b| {
            a.extend(b);
            a
        });

    // A PHP built-in drags its own parents into the interception walk, and those
    // have no file to parse: `DOMDocument` is type-hinted by a disabled module,
    // but `DOMParentNode` is reachable only as its interface, through the
    // engine's relations table. Close over that table so the whole branch counts
    // as evidence, not just the name the source happens to mention.
    let mut queue: Vec<String> = reached.iter().cloned().collect();
    while let Some(name) = queue.pop() {
        let Some(relations) = internal_relations_ci(&name) else { continue };
        for relation in relations {
            let lower = relation.to_ascii_lowercase();
            if reached.insert(lower.clone()) {
                queue.push(lower);
            }
        }
    }
    reached
}

/// Every `arguments` entry the output writes as `NULL` (or an empty row) where the archive has a
/// non-empty row — see [`NullArguments`] for why that is always a runtime bug.
///
/// Scans each changed metadata file's `arguments` section on both sides. An
/// archive entry that is `NULL` or an empty `array ()` is equivalent to the
/// output's `NULL` (both reach `new $type()`), so only a real row counts. With a
/// checkout, each class's `extends` chain is walked through real files to name
/// the eval-obfuscated source behind it, when that is the cause.
pub fn null_argument_entries(
    report: &CompareReport,
    archive: &Path,
    output: &Path,
    magento: Option<&magequery_core::Magento>,
) -> Vec<NullArguments> {
    let mut by_key: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for rel in &report.changed {
        if !rel.starts_with("metadata/") {
            continue;
        }
        let (Ok(a), Ok(b)) =
            (fs::read_to_string(archive.join(rel)), fs::read_to_string(output.join(rel)))
        else {
            continue;
        };
        let archive_rows = argument_rows(&a);
        for (key, out_has_row) in argument_rows(&b) {
            // An empty `array ()` reaches `new $type()` exactly like NULL.
            if !out_has_row && archive_rows.get(key) == Some(&true) {
                by_key.entry(key.to_owned()).or_default().push(rel.clone());
            }
        }
    }

    let mut verdict = std::collections::HashMap::new();
    by_key
        .into_iter()
        .map(|(key, mut files)| {
            files.sort();
            let class = key.replace("\\\\", "\\");
            let eval_source =
                magento.and_then(|m| chain_eval_source(&class, m, &mut verdict, 0));
            NullArguments { class, files, eval_source }
        })
        .collect()
}

/// Each key of a metadata file's `arguments` section -> whether it carries a
/// non-empty row (`NULL` and an empty `array ()` both count as no row).
fn argument_rows(text: &str) -> std::collections::HashMap<&str, bool> {
    let mut rows = std::collections::HashMap::new();
    let mut in_arguments = false;
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        // Section headers sit at indent two: `  'arguments' => `.
        if let Some(rest) = line.strip_prefix("  '") {
            in_arguments = rest.starts_with("arguments' =>");
            continue;
        }
        if !in_arguments {
            continue;
        }
        let Some(rest) = line.strip_prefix("    '") else { continue };
        let Some(end) = rest.find("' =>") else { continue };
        let key = &rest[..end];
        let has_row = if line.trim_end().ends_with("=> NULL,") {
            false
        } else {
            // `'K' => ` / `    array (` / either `    ),` (empty) or a row.
            let _open = lines.next();
            lines.peek().is_some_and(|next| *next != "    ),")
        };
        rows.insert(key, has_row);
    }
    rows
}

/// Every `arguments` key the archive gives a constructor row that the output
/// leaves out altogether — see [`RuntimeArguments`].
///
/// Keys another rule already accounts for are skipped: a disabled module's, and
/// those in `already_explained` (types only a disabled module reached, classes
/// outside the scan paths). With a checkout, each class is checked against the
/// merged di.xml of every area for configured arguments; without one,
/// `configured` is `None` and the class stays unexplained.
pub fn runtime_argument_entries(
    report: &CompareReport,
    archive: &Path,
    output: &Path,
    magento: Option<&magequery_core::Magento>,
    disabled_modules: &HashSet<String>,
    already_explained: &HashSet<String>,
) -> Vec<RuntimeArguments> {
    let mut by_key: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for rel in &report.changed {
        if !rel.starts_with("metadata/") {
            continue;
        }
        let (Ok(a), Ok(b)) =
            (fs::read_to_string(archive.join(rel)), fs::read_to_string(output.join(rel)))
        else {
            continue;
        };
        let output_rows = argument_rows(&b);
        for (key, archive_has_row) in argument_rows(&a) {
            if archive_has_row
                && !output_rows.contains_key(key)
                && !already_explained.contains(key)
                && !metadata_entry_module_disabled(key, disabled_modules)
            {
                by_key.entry(key.to_owned()).or_default().push(rel.clone());
            }
        }
    }
    if by_key.is_empty() {
        return Vec::new();
    }

    // Every type an `<arguments>` block sits on, and every virtual type's base,
    // across the areas — the inputs of ObjectManager's configuration merge.
    let mut configured_types: HashSet<String> = HashSet::new();
    let mut vtype_base: std::collections::HashMap<String, String> = Default::default();
    if let Some(m) = magento {
        for area in magequery_core::Area::ALL {
            let export = m.di_export_ref(area);
            configured_types.extend(export.arguments.iter().map(|d| d.type_name.as_str().to_owned()));
            for v in &export.virtual_types {
                vtype_base.insert(v.name.as_str().to_owned(), v.base.as_str().to_owned());
            }
        }
    }
    let configures = |m: &magequery_core::Magento, class: &str| -> bool {
        // A virtual type inherits its base chain's config, a class its
        // ancestors' (parents and interfaces alike).
        let mut current = class.to_owned();
        let mut seen = HashSet::new();
        loop {
            if configured_types.contains(&current) {
                return true;
            }
            match vtype_base.get(&current) {
                Some(base) if seen.insert(current.clone()) => current = base.clone(),
                _ => break,
            }
        }
        m.ancestors(&magequery_core::ClassName::new(current))
            .iter()
            .any(|a| configured_types.contains(a.as_str()))
    };

    by_key
        .into_iter()
        .map(|(key, mut files)| {
            files.sort();
            let class = key.replace("\\\\", "\\");
            let configured = magento.map(|m| configures(m, &class));
            RuntimeArguments { class, files, configured }
        })
        .collect()
}

/// Whether `DiCompileCommand`'s source passes `setup` to the area-config step:
/// the `OperationFactory::AREA_CONFIG_GENERATOR => [ … ]` entry of
/// `getOperationsConfiguration()`. `None` when the entry isn't there to read.
fn area_config_scans_setup(src: &str) -> Option<bool> {
    let start = src.find("OperationFactory::AREA_CONFIG_GENERATOR => [")?;
    // The entry closes on its own `],` line; each path inside also ends in `],`
    // (`$compiledPathsList['library'],`), so match the whole line.
    let mut lines = src[start..].lines().skip(1);
    let mut scans = false;
    loop {
        let line = lines.next()?.trim();
        if line == "]," || line == "]" {
            return Some(scans);
        }
        scans |= line.contains("$compiledPathsList['setup']");
    }
}

/// Output-only entries of setup-application classes (their file under
/// `setup/src`), as section-qualified expected keys (see [`section_key`]):
/// `arguments` rows, and the InterceptorSubstitution preference to the class's
/// own interceptor. Only when the
/// checkout's `setup:di:compile` does not scan `setup/src` for the area config
/// (before Magento 2.4.8). The archive is taken to come from this checkout;
/// with no checkout, or a source that does scan setup (or can't be read),
/// nothing is expected.
pub fn setup_area_config_types(
    report: &CompareReport,
    archive: &Path,
    output: &Path,
    magento: Option<&magequery_core::Magento>,
) -> HashSet<String> {
    let Some(magento) = magento else { return HashSet::new() };
    let command = magento.root().join("setup/src/Magento/Setup/Console/Command/DiCompileCommand.php");
    let scans = fs::read_to_string(command).ok().and_then(|src| area_config_scans_setup(&src));
    if scans != Some(false) {
        return HashSet::new();
    }
    let setup_root = magento.root().join("setup/src");
    let in_setup = |name: &str| {
        let under = |n: &str| {
            magento
                .class_file(&magequery_core::ClassName::new(n.to_owned()))
                .is_some_and(|f| f.starts_with(&setup_root))
        };
        // A generated name (`…Factory`) has no file; its subject does.
        under(name) || crate::codegen::classify(name).is_some_and(|(_, subject)| under(&subject))
    };

    let mut keys = HashSet::new();
    let mut verdict: std::collections::HashMap<String, bool> = Default::default();
    let mut is_setup = |key: &str| {
        *verdict.entry(key.to_owned()).or_insert_with(|| in_setup(&key.replace("\\\\", "\\")))
    };
    for rel in &report.changed {
        if !rel.starts_with("metadata/") {
            continue;
        }
        let (Ok(a), Ok(b)) =
            (fs::read_to_string(archive.join(rel)), fs::read_to_string(output.join(rel)))
        else {
            continue;
        };
        let in_archive = section_entry_keys(&a);
        let mut section = "";
        for line in b.lines() {
            let Some((sec, key)) = sectioned_key(line, &mut section) else { continue };
            if in_archive.contains(&(sec, key)) {
                continue;
            }
            // The class's own row, and the `X => X\Interceptor` preference the
            // compiler chain's InterceptorSubstitution adds for that row. Any
            // other entry keyed by a setup class is not this pattern.
            let entry = match sec {
                "arguments" => section_key(sec, key),
                "preferences" if entry_value(line) == format!("'{key}\\\\Interceptor'") => {
                    section_value_key(sec, key, entry_value(line))
                }
                _ => continue,
            };
            if is_setup(key) {
                keys.insert(entry);
            }
        }
    }
    keys
}

/// The first file up `fqcn`'s `extends` chain that matches the eval-obfuscation
/// signature (`eval(` and `base64_decode` in one source): a class declared only
/// inside an encrypted payload, whose constructor no static parse can see.
fn chain_eval_source(
    fqcn: &str,
    magento: &magequery_core::Magento,
    verdict: &mut std::collections::HashMap<String, Option<PathBuf>>,
    depth: usize,
) -> Option<PathBuf> {
    if depth > 8 {
        return None;
    }
    if let Some(v) = verdict.get(fqcn) {
        return v.clone();
    }
    verdict.insert(fqcn.to_owned(), None); // cycle guard
    let file = magento.class_file(&magequery_core::ClassName::new(fqcn.to_owned()))?;
    let src = fs::read(&file).ok()?;
    let text = String::from_utf8_lossy(&src);
    let hit = if text.contains("eval(") && text.contains("base64_decode") {
        Some(file)
    } else {
        let meta = magecommand_php::parse_file(&src);
        meta.declarations
            .iter()
            .find(|d| d.fqcn.eq_ignore_ascii_case(fqcn))
            .or(meta.declarations.first())
            .and_then(|d| d.extends.first().cloned())
            .and_then(|parent| chain_eval_source(&parent, magento, verdict, depth + 1))
    };
    verdict.insert(fqcn.to_owned(), hit.clone());
    hit
}

fn disabled_module_metadata(changed: &mut Vec<String>, ctx: &ClassifyCtx) -> Option<KnownGroup> {
    if ctx.disabled_modules.is_empty() {
        return None;
    }
    let mut items: Vec<String> = Vec::new();
    let mut claimed: HashSet<String> = HashSet::new();

    for c in changed.iter() {
        let (Ok(a), Ok(b)) =
            (fs::read_to_string(ctx.archive.join(c)), fs::read_to_string(ctx.output.join(c)))
        else {
            continue;
        };
        // Only the `var_export`ed DI-config metadata files — never a generated
        // interceptor/proxy, whose top-level-looking lines aren't config entries.
        if !a.starts_with("<?php return array (") {
            continue;
        }
        let ((sa, stripped_a), (sb, stripped_b)) = ctx.strip_pair(&a, &b);
        let (sa, dropped) = drop_inert_interception_misses(c, &sa, &sb);
        let stripped_a = stripped_a || dropped;
        // Claim only when removing disabled-module entries (from at least one
        // side) makes the files identical — so any *other* difference keeps the
        // file flagged.
        if (stripped_a || stripped_b) && sa == sb {
            items.push(c.clone());
            claimed.insert(c.clone());
        }
    }

    if items.is_empty() {
        return None;
    }
    changed.retain(|c| !claimed.contains(c));

    let mut module_list: Vec<String> = ctx.disabled_modules.iter().cloned().collect();
    module_list.sort();
    Some(KnownGroup {
        kind: KnownKind::DisabledModuleMetadata,
        title: KnownKind::DisabledModuleMetadata.title().to_owned(),
        explanation:
            "These metadata DI-config files are byte-identical once the top-level entries for \
classes in modules disabled in app/etc/config.php are removed from both sides. Since Magento \
2.4.9, setup:di:compile compiles only enabled modules, so magecommand — which targets 2.4.9 / \
Mage-OS 3.1.0 — correctly omits those entries. The archive was produced before the modules were \
disabled (or by an older Magento that compiled every module on disk regardless of enable-state). \
Omitting disabled modules is the improvement: the config never references code that can't run."
                .to_owned(),
        items,
        verified: true,
    })
}

/// Drop archive-only `'X' => false,` rows from `interception.php`.
///
/// The backstop for a chase with no natural end. The oracle compiled every
/// module on disk, so its interception map also names whatever the DISABLED
/// modules' dependency closure dragged in — the module's own classes (stripped
/// by name), the core interfaces they implement (the evidence rules), and then
/// their vendor libraries' ancestors and PHP's own built-ins, which live in no
/// module directory at all. Following every hop of that graph is unbounded; on
/// one store it went module source -> `Gt\Dom` -> Guzzle -> `Psr\Http\Message`.
///
/// What makes stopping safe is the VALUE. `false` records "this type has no
/// plugins", and `Interception\Config\Config::hasPlugins()` recomputes when a key
/// is absent, so a missing `false` row costs a cache entry and changes no
/// behaviour. A missing `true` row is the opposite — interception silently off —
/// and is deliberately NOT dropped, so a real regression still fails the diff.
///
/// Narrow by construction: only this one file, only rows the output lacks
/// entirely, and only when the store HAS disabled modules — a fully-enabled
/// store is still compared exactly. A class magecommand missed outright would
/// also lose its generated files and its `arguments` entries, and those stay
/// flagged; the inert `false` row was never the load-bearing signal.
fn drop_inert_interception_misses(rel: &str, archive: &str, output: &str) -> (String, bool) {
    if !rel.ends_with("interception.php") {
        return (archive.to_owned(), false);
    }
    let mut present: HashSet<&str> = HashSet::new();
    for line in output.lines() {
        let Some(key) = top_level_entry_key(line) else { continue };
        present.insert(key);
    }

    let mut out = String::with_capacity(archive.len());
    let mut dropped = false;
    for line in archive.lines() {
        if let Some(key) = top_level_entry_key(line) {
            // An inert `false` row the output simply lacks. (A config spelling
            // that differs in case from the declaration is not excused here:
            // magecommand writes both keys, as the oracle does.)
            if !present.contains(key) && entry_value(line) == "false" {
                dropped = true;
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    (out, dropped)
}

/// The scalar of a flat `'Key' => value,` row, or `""` if the line is not one.
fn entry_value(line: &str) -> &str {
    line.trim_end().strip_suffix(',').unwrap_or("").rsplit("=> ").next().unwrap_or("")
}


/// The output additions a 2.4.9 compile makes over an older archive, removed
/// from the normalized output so the two can be compared for EQUALITY.
///
/// An allowlist, deliberately. The earlier rule accepted any file where the
/// output only added lines, which also accepted an extra plugin in a plugin
/// list, an extra preference, an extra `arguments` row (where Magento would
/// otherwise reflect at runtime), or an argument inserted into an existing row
/// — shifting every later positional argument. Each allowed addition is
/// specific:
///
/// - the top-level `nonLazyTypes` section and the `NonLazyTypes` step of the
///   compiler's `ModificationChain` argument — the `Chain\NonLazyTypes` pass of
///   2.4.9 on PHP 8.4. Only when the archive has neither: an archive that ran the
///   pass must match it exactly.
/// - an output-only `'X' => false,` row in `interception.php`. A missing key
///   makes `Interception\Config\Config::hasPlugins()` recompute, so the row only
///   asserts "no plugins"; were that wrong, the type's interceptor and its
///   plugin-list entries would be missing too, and those stay flagged.
fn drop_allowed_additions(archive: &str, output: &str) -> String {
    // Per name: whether the archive has that lazy-ghost section, and that step.
    let has_section = |name: &str| archive.contains(&format!("\n  '{name}' => "));
    let has_step =
        |name: &str| archive.contains(&format!("Compiler\\\\Config\\\\Chain\\\\{name}'"));
    let sections: Vec<String> = ["lazyTypes", "nonLazyTypes"]
        .into_iter()
        .filter(|n| !has_section(n))
        .map(|n| format!("  '{n}' => "))
        .collect();
    let steps: Vec<&str> = ["LazyTypes", "NonLazyTypes"].into_iter().filter(|n| !has_step(n)).collect();
    // `interception.php` is the one flat class => bool map; the area files open
    // with a section header and the plugin lists with `  0 => `.
    let is_interception = archive
        .lines()
        .nth(1)
        .is_some_and(|l| matches!(entry_value(l), "true" | "false"));
    let archive_keys = if is_interception { entry_keys(archive) } else { HashSet::new() };

    let mut out = String::with_capacity(output.len());
    let mut lines = output.lines().peekable();
    'lines: while let Some(line) = lines.next() {
        {
            // `  'lazyTypes' => ` … `  ),`
            if sections.iter().any(|s| s == line) {
                for inner in lines.by_ref() {
                    if inner == "  )," {
                        break;
                    }
                }
                continue;
            }
        }
        for step in &steps {
            // `<indent>'LazyTypes' => ` / `array (` / `'_i_' => '…\LazyTypes',` / `),`
            let key = format!("'{step}' =>");
            if line.trim() == key || line.trim_end().ends_with(&key) {
                let indent = line.len() - line.trim_start().len();
                let block: Vec<&str> = lines.clone().take(3).collect();
                let pad = " ".repeat(indent);
                if block.len() == 3
                    && block[0] == format!("{pad}array (")
                    && block[1].trim()
                        == format!(
                            "'_i_' => 'Magento\\\\Setup\\\\Module\\\\Di\\\\Compiler\\\\Config\\\\Chain\\\\{step}',"
                        )
                    && block[2] == format!("{pad}),")
                {
                    lines.nth(2);
                    continue 'lines;
                }
            }
        }
        if is_interception {
            if let Some(key) = top_level_entry_key(line) {
                if entry_value(line) == "false" && !archive_keys.contains(key) {
                    continue;
                }
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn extra_metadata(changed: &mut Vec<String>, ctx: &ClassifyCtx) -> Option<KnownGroup> {
    let mut items: Vec<String> = Vec::new();
    let mut claimed: HashSet<String> = HashSet::new();

    for c in changed.iter() {
        let (Ok(a), Ok(b)) =
            (fs::read_to_string(ctx.archive.join(c)), fs::read_to_string(ctx.output.join(c)))
        else {
            continue;
        };
        if !a.starts_with("<?php return array (") {
            continue;
        }
        let ((sa, _), (sb, _)) = ctx.strip_pair(&a, &b);
        let (sa, _) = drop_inert_interception_misses(c, &sa, &sb);
        // Claim only when the output's allowed additions are ALL that separate
        // the two. `sa != sb` rules out the equal case (rule 5 owns it).
        let trimmed = drop_allowed_additions(&sa, &sb);
        if sa != sb && trimmed == sa {
            items.push(c.clone());
            claimed.insert(c.clone());
        }
    }

    if items.is_empty() {
        return None;
    }
    changed.retain(|c| !claimed.contains(c));

    Some(KnownGroup {
        kind: KnownKind::ExtraMetadata,
        title: KnownKind::ExtraMetadata.title().to_owned(),
        explanation:
            "In these files the output equals the archive once two specific additions are set \
aside: a Mage-OS lazy-ghost section (`lazyTypes` or `nonLazyTypes`) or its `ModificationChain` \
step that the archive lacks — its compile ran on PHP < 8.4, where the pass writes nothing, or \
predates the pass, while magecommand assumes 8.4 unless told otherwise (`di compile --target-php`) — \
and `interception.php` rows asserting `false` (no plugins) for types the archive left to \
runtime. Any other addition — a plugin, a preference, an arguments row or a single argument — \
keeps the file flagged."
                .to_owned(),
        items,
        verified: true,
    })
}

/// Replace the generated ClassesScanner directory-exclusion regex value with a
/// fixed placeholder on any line that carries it, leaving every other line intact.
///
/// The regex is a literal alternation of every enabled module's directory —
/// `#^(?:…/vendor/<pkg>…|…/app/code/<Vendor>/<Module>…)/Test#` and its `/tests#`
/// sibling — emitted by the DI compiler from the module set on disk. It is a pure
/// function of *which* modules are enabled, so a stale archive compiled from a
/// different set lists different members (and order). Canonicalizing both sides
/// lets the surrounding entries be compared without that membership drift masking
/// them. The line is recognized by its exact signature (a `#^(?:` value ending in
/// `/Test#` or `/tests#`), never an arbitrary regex, so an unrelated changed value
/// is left alone to keep its file flagged.
fn canonicalize_class_scanner_regex(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        match canonical_scanner_regex_line(line) {
            Some(canon) => out.push_str(&canon),
            None => out.push_str(line),
        }
        out.push('\n');
    }
    out
}

/// The canonicalized form of `line` if it is a ClassesScanner exclusion-regex
/// value line (`<indent><key> => '#^(?:…)/Test#',`), else `None`.
fn canonical_scanner_regex_line(line: &str) -> Option<String> {
    let arrow = line.find("=> '#^(?:")?;
    if !line.ends_with("/Test#',") && !line.ends_with("/tests#',") {
        return None;
    }
    // Keep everything through `=> ` (indent + array-index key), swap the value.
    let head = &line[..arrow + "=> ".len()];
    Some(format!("{head}'<class-scanner-exclude-regex>',"))
}

/// A changed metadata file whose only substantive difference — after removing
/// disabled-module entries and the allowlisted additions — is the generated
/// ClassesScanner directory-exclusion regex. Canonicalizing that one line on both
/// sides and re-checking equality confirms it; any *other* changed or added value
/// leaves the sides unequal, so the file stays flagged.
///
/// Runs after rules 5/6 so pure disabled-module and pure-additions files are
/// already claimed — a file only reaches here because the regex line was the
/// blocker.
fn class_scanner_exclude_regex(
    changed: &mut Vec<String>,
    ctx: &ClassifyCtx,
) -> Option<KnownGroup> {
    let mut items: Vec<String> = Vec::new();
    let mut claimed: HashSet<String> = HashSet::new();

    for c in changed.iter() {
        let (Ok(a), Ok(b)) =
            (fs::read_to_string(ctx.archive.join(c)), fs::read_to_string(ctx.output.join(c)))
        else {
            continue;
        };
        if !a.starts_with("<?php return array (") {
            continue;
        }
        let ((sa, _), (sb, _)) = ctx.strip_pair(&a, &b);
        let (sa, _) = drop_inert_interception_misses(c, &sa, &sb);
        let ca = canonicalize_class_scanner_regex(&sa);
        let cb = canonicalize_class_scanner_regex(&sb);
        // Only relevant when a scanner regex was actually present and differed;
        // if canonicalizing changed nothing, rules 5/6 already own this file.
        if ca == sa && cb == sb {
            continue;
        }
        let matches = ca == cb || drop_allowed_additions(&ca, &cb) == ca;
        if matches {
            items.push(c.clone());
            claimed.insert(c.clone());
        }
    }

    if items.is_empty() {
        return None;
    }
    changed.retain(|c| !claimed.contains(c));

    Some(KnownGroup {
        kind: KnownKind::ClassScannerExcludeRegex,
        title: KnownKind::ClassScannerExcludeRegex.title().to_owned(),
        explanation:
            "These files match once the generated ClassesScanner directory-exclusion regex is \
normalized (and disabled-module entries removed). That regex — `#^(?:…/vendor/<pkg>…|…/app/code/\
<Vendor>/<Module>…)/Test#` and its `/tests#` sibling — is a literal alternation of every enabled \
module's directory, so an archive compiled from a different module set lists different members (and \
order). magecommand builds it from the same module discovery it uses everywhere, and it is \
byte-identical to a matched-version compile (the oracle), so a membership/order difference here is a \
stale-archive artifact, never a bug. After canonicalizing it, the only remaining differences are \
disabled-module removals and the allowed 2.4.9 additions (see Extra metadata) — any other changed or \
added value keeps the file flagged."
                .to_owned(),
        items,
        verified: true,
    })
}

fn generator_version_formatting(
    changed: &mut Vec<String>,
    ctx: &ClassifyCtx,
) -> Option<KnownGroup> {
    let mut items: Vec<String> = Vec::new();
    let mut claimed: HashSet<String> = HashSet::new();

    for c in changed.iter() {
        let (Ok(a), Ok(b)) =
            (fs::read_to_string(ctx.archive.join(c)), fs::read_to_string(ctx.output.join(c)))
        else {
            continue;
        };
        // Claim only when the two parse to the same class modulo exactly the
        // known generator changes — compared as structure, not rewritten text,
        // so a dropped default or any other real change stays flagged. Method
        // order is irrelevant there (methods are matched by name).
        if crate::genequiv::generator_equivalent(&a, &b) {
            items.push(c.clone());
            claimed.insert(c.clone());
        }
    }

    if items.is_empty() {
        return None;
    }
    changed.retain(|c| !claimed.contains(c));

    Some(KnownGroup {
        kind: KnownKind::GeneratorVersionFormatting,
        title: KnownKind::GeneratorVersionFormatting.title().to_owned(),
        explanation:
            "These files parse to the same class once exactly the code generator's \
version-specific changes are allowed — compared as structure (signatures, resolved types, method \
bodies as tokens), so formatting, docblocks and method order never count, and nothing else may \
differ. The allowed changes, all made by Magento between the archive's version and magecommand's \
2.4.9 / Mage-OS 3.1.0 target: explicit nullable defaults (`?T $x` -> `?T $x = null`, the PHP 8.4 \
compat form), and in proxies the laziness hardening (null-guards in `__clone` and `_resetState` so \
cloning/resetting an unused proxy no longer forces instantiation, plus an added `__debugInfo`). \
Run magecommand against a 2.4.9 store and these vanish."
                .to_owned(),
        items,
        verified: true,
    })
}

/// Diagnostic for a changed metadata file that did *not* classify: apply the same
/// normalizations the classifiers use (strip disabled-module entries, canonicalize
/// the ClassesScanner exclusion regex), then report the first place the archive
/// stops being an in-order subsequence of the output — the first genuine change,
/// reorder, or drop — with context from both sides. This is what the `compare
/// --show-residual` flag prints so a lone unexplained file can be pinpointed
/// without hand-rolling the block-aware disabled-strip in a shell.
pub fn residual_report(
    archive_text: &str,
    output_text: &str,
    disabled: &HashSet<String>,
    expected: &HashSet<String>,
) -> String {
    // ONE union of every expected-key set, not a positional list of them. This
    // diagnostic misled three times — first with no sets, then with `reachable`
    // but not `blocked`, then again when `outside_scan` was added — because each
    // new set had to be remembered at this call site. A single `expected`
    // parameter makes forgetting one impossible.
    let (na, nb) = normalize_metadata(archive_text, output_text, disabled, expected);
    let a: Vec<&str> = na.lines().collect();
    let b: Vec<&str> = nb.lines().collect();

    // Greedy forward subsequence match of the normalized archive against the
    // normalized output — the exact test the classifiers use.
    let mut j = 0usize;
    for (i, a_line) in a.iter().enumerate() {
        let start = j;
        while j < b.len() && b[j] != *a_line {
            j += 1;
        }
        if j == b.len() {
            // `a_line` has no match forward from `start`: the divergence point.
            let mut out = format!(
                "normalized archive is NOT a subsequence of output.\n\
                 first unmatched archive line (normalized index {i}):\n  {a_line}\n\n\
                 --- archive, from the divergence (next 22 lines) ---\n"
            );
            for l in a.iter().skip(i).take(22) {
                out.push_str("  ");
                out.push_str(l);
                out.push('\n');
            }
            out.push_str("\n--- output, from where the archive last matched (next 22 lines) ---\n");
            for l in b.iter().skip(start.saturating_sub(2)).take(22) {
                out.push_str("  ");
                out.push_str(l);
                out.push('\n');
            }
            return out;
        }
        j += 1;
    }
    "normalized archive IS a subsequence of output — after stripping disabled-module \
     entries and canonicalizing the ClassesScanner regex, the output only adds lines. \
     (This file would classify as additive/superset; if compare still flags it, the \
     difference is a pure line-count/order artifact.)"
        .to_string()
}

/// The classifiers' metadata normalization of one file pair: strip every
/// expected entry (the disabled-module ones and the `expected` key union), drop
/// the output's allowed additions, then canonicalize the ClassesScanner regex. Shared by [`residual_report`] and [`first_divergence`]
/// so the two diagnostics can never disagree about what was already explained.
fn normalize_metadata(
    archive: &str,
    output: &str,
    disabled: &HashSet<String>,
    expected: &HashSet<String>,
) -> (String, String) {
    let empty = HashSet::new();
    let present = section_entry_keys(output);
    let strip = |text: &str| strip_expected_entries(text, disabled, expected, &empty, &present).0;
    let (sa, sb) = (strip(archive), strip(output));
    let sb = drop_allowed_additions(&sa, &sb);
    (canonicalize_class_scanner_regex(&sa), canonicalize_class_scanner_regex(&sb))
}

/// Where an unexplained changed file first diverges, as one line from each side.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[non_exhaustive]
pub struct Divergence {
    /// The first archive line the output does not reproduce (`None` when the
    /// output only adds lines).
    pub archive_line: Option<String>,
    /// The output line at that point (`None` when the output ends there).
    pub output_line: Option<String>,
}

/// The first genuine difference in one changed file — the one-line answer to
/// "what actually differs here", printed inline under each unexplained file.
///
/// Metadata files (`is_metadata`) get the same normalization the classifiers
/// apply, then the same in-order subsequence test as [`residual_report`], so the
/// reported line is a real divergence, never an already-explained disabled-module
/// entry. Generated code is compared line by line as-is. `None` = no difference
/// survives normalization.
/// [`first_divergence`] for a plugin-list cache: both sides are first put in
/// the canonical section-entry order `--strict-ordering`-free comparison uses
/// (`compare::canonical_map_order`), so the reported line is a real content
/// difference rather than the first of many entries that merely sit elsewhere.
/// Falls back to the raw text when a side isn't plugin-list shaped.
pub fn first_plugin_list_divergence(
    archive_text: &str,
    output_text: &str,
    disabled: &HashSet<String>,
    expected: &HashSet<String>,
) -> Option<Divergence> {
    let canonical = |text: &str| {
        crate::compare::canonical_map_order(text.as_bytes())
            .and_then(|b| String::from_utf8(b).ok())
            .unwrap_or_else(|| text.to_owned())
    };
    first_divergence(&canonical(archive_text), &canonical(output_text), true, disabled, expected)
}

pub fn first_divergence(
    archive_text: &str,
    output_text: &str,
    is_metadata: bool,
    disabled: &HashSet<String>,
    expected: &HashSet<String>,
) -> Option<Divergence> {
    let (na, nb) = if is_metadata {
        normalize_metadata(archive_text, output_text, disabled, expected)
    } else {
        (archive_text.to_owned(), output_text.to_owned())
    };
    let a: Vec<&str> = na.lines().collect();
    let b: Vec<&str> = nb.lines().collect();

    if !is_metadata {
        let i = (0..a.len().max(b.len())).find(|&i| a.get(i) != b.get(i))?;
        return Some(Divergence {
            archive_line: a.get(i).map(|l| l.trim().to_owned()),
            output_line: b.get(i).map(|l| l.trim().to_owned()),
        });
    }

    // Greedy forward subsequence match, as in `residual_report`.
    let mut j = 0usize;
    let mut matched = Vec::with_capacity(a.len());
    for a_line in &a {
        let start = j;
        while j < b.len() && b[j] != *a_line {
            j += 1;
        }
        if j == b.len() {
            return Some(Divergence {
                archive_line: Some(a_line.trim().to_owned()),
                output_line: b.get(start).map(|l| l.trim().to_owned()),
            });
        }
        matched.push(j);
        j += 1;
    }
    // The archive survives intact: report the first line the output adds.
    let mut next = 0usize;
    for (idx, line) in b.iter().enumerate() {
        if matched.get(next) == Some(&idx) {
            next += 1;
        } else {
            return Some(Divergence { archive_line: None, output_line: Some(line.trim().to_owned()) });
        }
    }
    None
}

fn same_bytes(a: &Path, b: &Path) -> bool {
    match (fs::read(a), fs::read(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// Whether a renamed pair carries the same compiled content.
///
/// Byte equality, or — unless `--strict-ordering` — equality once a plugin-list's
/// key order is canonicalized. `PluginList` reads those sections only by key and
/// never iterates them, so their order is unobservable; the same leniency
/// `compare_dirs` applies to same-named files has to apply here, or a pure
/// rename reads as a content bug. What must NOT pass is a real difference in the
/// entries themselves.
fn pair_is_equivalent(archive: &Path, output: &Path, strict_ordering: bool) -> bool {
    if same_bytes(archive, output) {
        return true;
    }
    !strict_ordering && crate::compare::same_modulo_ordering(archive, output).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn no_blocked() -> &'static HashSet<String> {
        static EMPTY: std::sync::OnceLock<HashSet<String>> = std::sync::OnceLock::new();
        EMPTY.get_or_init(HashSet::new)
    }

    fn ctx<'a>(disabled: &'a HashSet<String>, dir: &'a Path) -> ClassifyCtx<'a> {
        ClassifyCtx {
            archive: dir,
            output: dir,
            disabled_modules: disabled,
            null_arguments: &[],
            runtime_arguments: &[],
            setup_area_config: no_blocked(),
            disabled_reachable: no_blocked(),
            disabled_types: no_blocked(),
            outside_scan: no_blocked(),
            outside_scan_files: no_blocked(),
            strict_ordering: false,
            forbid_runtime_fallback: false,
            primary_first_plugin_lists: None,
            case_insensitive_fs: false,
        }
    }

    fn report(missing: &[&str], extra: &[&str], changed: &[&str]) -> CompareReport {
        CompareReport {
            missing: missing.iter().map(|s| s.to_string()).collect(),
            extra: extra.iter().map(|s| s.to_string()).collect(),
            changed: changed.iter().map(|s| s.to_string()).collect(),
            reordered: Vec::new(),
            identical: 0,
        }
    }

    // A renamed pair is claimed ONLY when the two files are byte-identical.
    // Claiming one whose contents differ files a real content bug under a
    // filename group and hides it from `--fail-on-diff`.
    // Not run on Windows: the test writes real files, and a plugin-list cache
    // name joins its scopes with `|`, which is reserved in a Windows filename —
    // the same reason the `di_compile_*` fixtures are `cfg(not(windows))`.
    #[cfg(not(windows))]
    #[test]
    fn pairs_plugin_list_scope_reorder_only_when_contents_match() {
        let disabled = HashSet::new();
        let dir = std::env::temp_dir().join("mc-classify-plugin-list-pairs");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // A pure rename: same bytes either side.
        fs::write(dir.join("primary|global|frontend|plugin-list.php"), b"same").unwrap();
        fs::write(dir.join("frontend|global|primary|plugin-list.php"), b"same").unwrap();
        // Same scope set, but the output lost its global plugin baseline.
        fs::write(dir.join("primary|global|crontab|plugin-list.php"), b"baseline+overlay").unwrap();
        fs::write(dir.join("crontab|global|primary|plugin-list.php"), b"overlay").unwrap();

        let r = report(
            &[
                "primary|global|frontend|plugin-list.php",
                "primary|global|crontab|plugin-list.php",
            ],
            &[
                "frontend|global|primary|plugin-list.php",
                "crontab|global|primary|plugin-list.php",
            ],
            &[],
        );
        let c = classify(&r, &ctx(&disabled, &dir));

        assert_eq!(c.known.len(), 1);
        assert_eq!(c.known[0].kind, KnownKind::PluginListScopeOrder);
        assert_eq!(c.known[0].items.len(), 1, "only the identical pair is claimed");
        assert!(c.known[0].items[0].contains("frontend"));
        assert!(c.known[0].verified);
        assert!(c.known[0].explanation.contains("differ in content"));

        // The truncated pair stays unexplained, so --fail-on-diff fails on it,
        // but as ONE renamed change rather than an unrelated missing + extra.
        assert!(c.missing.is_empty() && c.extra.is_empty());
        assert_eq!(
            c.renamed_changed,
            vec![RenamedChange {
                archive: "primary|global|crontab|plugin-list.php".to_string(),
                output: "crontab|global|primary|plugin-list.php".to_string(),
            }]
        );
        assert_eq!(c.unexplained_count(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    /// A renamed pair is explained only when the archive side matches the list
    /// re-derived reading `primary` first AND the output side matches the list
    /// magecommand compiles (modules first). A wrong output behind a correct
    /// archive, or an archive the scope order does not account for, stays a
    /// renamed change. Without a re-derivation (any other platform) nothing
    /// changes. Not run on Windows: plugin-list names contain `|` (see above).
    #[cfg(not(windows))]
    #[test]
    fn claims_a_renamed_plugin_list_pair_only_when_both_orders_reproduce_it() {
        let disabled = HashSet::new();
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("trees");
        let rederived = tmp.path().join("rederived");
        let pf = rederived.join(crate::pluginlist::PRIMARY_FIRST_DIR);
        let mf = rederived.join(crate::pluginlist::MODULES_FIRST_DIR);
        for d in [dir.join("metadata"), pf.clone(), mf.clone()] {
            fs::create_dir_all(d).unwrap();
        }
        // Only the scope order differs. The trees are whole `generated/` dirs
        // here (a `metadata/` prefix); the re-derivation is flat by file name.
        fs::write(dir.join("metadata/primary|global|plugin-list.php"), b"global, primary first").unwrap();
        fs::write(dir.join("metadata/global|primary|plugin-list.php"), b"global, modules first").unwrap();
        fs::write(pf.join("global|primary|plugin-list.php"), b"global, primary first").unwrap();
        fs::write(mf.join("global|primary|plugin-list.php"), b"global, modules first").unwrap();
        // The archive is Magento's order, but the output is truncated.
        fs::write(dir.join("metadata/primary|global|frontend|plugin-list.php"), b"frontend, primary first").unwrap();
        fs::write(dir.join("metadata/frontend|global|primary|plugin-list.php"), b"truncated").unwrap();
        fs::write(pf.join("frontend|global|primary|plugin-list.php"), b"frontend, primary first").unwrap();
        fs::write(mf.join("frontend|global|primary|plugin-list.php"), b"frontend, modules first").unwrap();
        // The archive differs in a way the scope order does not account for.
        fs::write(dir.join("metadata/primary|global|crontab|plugin-list.php"), b"baseline+overlay").unwrap();
        fs::write(dir.join("metadata/crontab|global|primary|plugin-list.php"), b"crontab, modules first").unwrap();
        fs::write(pf.join("crontab|global|primary|plugin-list.php"), b"crontab, primary first").unwrap();
        fs::write(mf.join("crontab|global|primary|plugin-list.php"), b"crontab, modules first").unwrap();

        let r = report(
            &[
                "metadata/primary|global|plugin-list.php",
                "metadata/primary|global|frontend|plugin-list.php",
                "metadata/primary|global|crontab|plugin-list.php",
            ],
            &[
                "metadata/global|primary|plugin-list.php",
                "metadata/frontend|global|primary|plugin-list.php",
                "metadata/crontab|global|primary|plugin-list.php",
            ],
            &[],
        );
        let asked = std::cell::Cell::new(0);
        let provider = || {
            asked.set(asked.get() + 1);
            Some(rederived.as_path())
        };
        let c = classify(
            &r,
            &ClassifyCtx { primary_first_plugin_lists: Some(&provider), ..ctx(&disabled, &dir) },
        );

        let group = c.known.iter().find(|g| g.kind == KnownKind::PluginListPrimaryFirst).unwrap();
        assert_eq!(
            group.items,
            vec!["metadata/primary|global|plugin-list.php  ->  metadata/global|primary|plugin-list.php"]
        );
        assert!(group.verified);
        let mut left: Vec<&str> = c.renamed_changed.iter().map(|r| r.output.as_str()).collect();
        left.sort();
        assert_eq!(
            left,
            [
                "metadata/crontab|global|primary|plugin-list.php",
                "metadata/frontend|global|primary|plugin-list.php",
            ],
            "a truncated output and an unaccounted archive both stay unexplained"
        );
        assert_eq!(c.unexplained_count(), 2);
        assert_eq!(asked.get(), 1);

        // No re-derivation: every pair stays a renamed change.
        let c = classify(&r, &ctx(&disabled, &dir));
        assert!(c.known.iter().all(|g| g.kind != KnownKind::PluginListPrimaryFirst));
        assert_eq!(c.renamed_changed.len(), 3);
    }

    // Entries that merely sit in another order must not be reported as the
    // divergence of a plugin list: the type blocks are canonicalized first, so
    // the line shown is the real content difference.
    #[test]
    fn plugin_list_divergence_skips_entry_order() {
        let entry = |ty: &str, body: &str| format!("    '{ty}' => \n    array (\n{body}    ),\n");
        let plugin = |name: &str| format!("      '{name}' => \n      array (\n        'sortOrder' => 0,\n      ),\n");
        let file = |entries: &[String]| {
            format!("<?php return array (\n  0 => \n  array (\n{}  ),\n);\n", entries.concat())
        };
        // `A` loses its plugin in the output; `B` only moves.
        let archive = file(&[entry("A", &plugin("pa")), entry("B", &plugin("pb"))]);
        let output = file(&[entry("B", &plugin("pb")), entry("A", "")]);

        let none = HashSet::new();
        let d = first_plugin_list_divergence(&archive, &output, &none, &none).unwrap();
        assert_eq!(d.archive_line.as_deref(), Some("'pa' =>"));
    }

    #[test]
    fn classifies_disabled_module_interceptor() {
        let mut disabled = HashSet::new();
        disabled.insert("Magento_Swagger".to_string());
        let dir = Path::new("/x");
        let r = report(
            &[
                "Magento/Swagger/Controller/Index/Index/Interceptor.php",
                "Magento/Catalog/Model/Product/Interceptor.php", // enabled -> stays
            ],
            &[],
            &[],
        );
        let c = classify(&r, &ctx(&disabled, dir));
        assert_eq!(c.known.len(), 1);
        assert_eq!(c.known[0].kind, KnownKind::DisabledModuleInterceptor);
        assert_eq!(c.known[0].items.len(), 1);
        // The enabled-module interceptor is NOT absorbed — it stays unexplained.
        assert_eq!(c.missing, vec!["Magento/Catalog/Model/Product/Interceptor.php"]);
    }

    #[test]
    fn classifies_disabled_module_metadata() {
        let archive = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let write = |root: &Path, rel: &str, c: &str| {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, c).unwrap();
        };
        // `global.php`: the archive additionally carries a block entry and an
        // inline entry for the disabled `Bad\Mod`; the enabled `Good\Mod` entry
        // is shared. Removing the disabled entries makes the two identical.
        let shared = "  'arguments' => \n  array (\n    'Good\\\\Mod\\\\A' => \n    array (\n      'x' => \n      array (\n        '_v_' => 1,\n      ),\n    ),\n";
        let archive_global = format!(
            "<?php return array (\n{shared}    'Bad\\\\Mod\\\\B' => \n    array (\n      'y' => \n      array (\n        '_v_' => 2,\n      ),\n    ),\n    'Bad\\\\Mod\\\\C' => NULL,\n  ),\n);\n"
        );
        let output_global = format!("<?php return array (\n{shared}  ),\n);\n");
        write(archive.path(), "global.php", &archive_global);
        write(output.path(), "global.php", &output_global);
        // `crontab.php`: an *enabled*-module difference remains after stripping,
        // so it must stay flagged.
        write(archive.path(), "crontab.php", "<?php return array (\n  'arguments' => \n  array (\n    'Good\\\\Mod\\\\A' => NULL,\n  ),\n);\n");
        write(output.path(), "crontab.php", "<?php return array (\n  'arguments' => \n  array (\n    'Good\\\\Mod\\\\A' => false,\n  ),\n);\n");

        let mut disabled = HashSet::new();
        disabled.insert("Bad_Mod".to_string());
        let ctx = ClassifyCtx {
            archive: archive.path(),
            output: output.path(),
            disabled_modules: &disabled,
            null_arguments: &[],
            runtime_arguments: &[],
            setup_area_config: no_blocked(),
            disabled_reachable: no_blocked(),
            disabled_types: no_blocked(),
            outside_scan: no_blocked(),
            outside_scan_files: no_blocked(),
            strict_ordering: false,
            forbid_runtime_fallback: false,
            primary_first_plugin_lists: None,
            case_insensitive_fs: false,
        };
        let r = report(&[], &[], &["global.php", "crontab.php"]);
        let c = classify(&r, &ctx);
        assert_eq!(c.known.len(), 1);
        assert_eq!(c.known[0].kind, KnownKind::DisabledModuleMetadata);
        assert_eq!(c.known[0].items, vec!["global.php"]);
        // The enabled-module change is NOT absorbed.
        assert_eq!(c.changed, vec!["crontab.php"]);
    }

    #[test]
    fn a_nulled_arguments_row_is_never_explained() {
        // The shape that shipped a broken store past a green verify: the archive
        // has a constructor row, the output writes NULL. Magento reads a present
        // NULL as `[]` and calls `new X()` — a fatal, so no rule may absorb it.
        let archive = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let write = |root: &Path, rel: &str, c: &str| {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, c).unwrap();
        };
        let row = "    array (\n      'context' => \n      array (\n        '_i_' => 'Magento\\\\Framework\\\\App\\\\Helper\\\\Context',\n      ),\n    ),\n";
        // `Bad\Mod` is disabled, so without the guard the disabled-module rule
        // strips the entry from both sides and calls the file explained.
        let args = |body: &str| {
            format!("<?php return array (\n  'arguments' => \n  array (\n{body}  ),\n);\n")
        };
        write(archive.path(), "metadata/global.php", &args(&format!("    'Bad\\\\Mod\\\\B' => \n{row}")));
        write(output.path(), "metadata/global.php", &args("    'Bad\\\\Mod\\\\B' => NULL,\n"));
        // Not findings: an empty archive row is equivalent to NULL, and a NULL
        // outside `arguments` is some other difference.
        write(
            archive.path(),
            "metadata/frontend.php",
            "<?php return array (\n  'arguments' => \n  array (\n    'Good\\\\Mod\\\\Empty' => \n    array (\n    ),\n  ),\n  'preferences' => \n  array (\n    'Good\\\\Mod\\\\P' => 'x',\n  ),\n);\n",
        );
        write(
            output.path(),
            "metadata/frontend.php",
            "<?php return array (\n  'arguments' => \n  array (\n    'Good\\\\Mod\\\\Empty' => NULL,\n  ),\n  'preferences' => \n  array (\n    'Good\\\\Mod\\\\P' => NULL,\n  ),\n);\n",
        );
        let r = report(&[], &[], &["metadata/frontend.php", "metadata/global.php"]);
        let nulls = null_argument_entries(&r, archive.path(), output.path(), None);
        assert_eq!(nulls.len(), 1, "{nulls:?}");
        assert_eq!(nulls[0].class, "Bad\\Mod\\B");
        assert_eq!(nulls[0].files, vec!["metadata/global.php"]);
        assert_eq!(nulls[0].eval_source, None);

        let mut disabled = HashSet::new();
        disabled.insert("Bad_Mod".to_string());
        let mut ctx = ctx(&disabled, archive.path());
        ctx.output = output.path();
        ctx.null_arguments = &nulls;
        let c = classify(&r, &ctx);
        assert!(c.known.is_empty(), "explained away: {:?}", c.known);
        assert_eq!(c.changed, vec!["metadata/frontend.php", "metadata/global.php"]);
        assert_eq!(c.null_arguments, nulls);
    }

    #[test]
    fn an_omitted_arguments_key_warns_only_when_di_xml_configures_nothing() {
        // magecommand leaves a class out of `arguments` when it cannot read its
        // constructor. An absent key gets runtime reflection, which builds the
        // class correctly but never reads di.xml — so it is a warning when di.xml
        // configures nothing, and a failure when it does.
        let archive = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let write = |root: &Path, rel: &str, c: &str| {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, c).unwrap();
        };
        let args = |body: &str| format!("<?php return array (\n  'arguments' => \n  array (\n{body}  ),\n);\n");
        let row = |class: &str, v: u8| {
            format!("    '{class}' => \n    array (\n      'y' => \n      array (\n        '_v_' => {v},\n      ),\n    ),\n")
        };
        // Only the harmless key is gone: the file is claimed, the class warned.
        write(archive.path(), "metadata/ok.php", &args(&row("Acme\\\\Ok", 1)));
        write(output.path(), "metadata/ok.php", &args(""));
        // The configured key is gone: unexplained.
        write(archive.path(), "metadata/lost.php", &args(&row("Acme\\\\Lost", 1)));
        write(output.path(), "metadata/lost.php", &args(""));
        // The harmless key is gone AND another row differs: still unexplained.
        write(
            archive.path(),
            "metadata/mixed.php",
            &args(&(row("Acme\\\\Ok", 1) + &row("Acme\\\\Other", 1))),
        );
        write(output.path(), "metadata/mixed.php", &args(&row("Acme\\\\Other", 2)));
        // An empty archive row is not a constructor row: nothing to report.
        write(
            archive.path(),
            "metadata/empty.php",
            &args("    'Acme\\\\Empty' => \n    array (\n    ),\n"),
        );
        write(output.path(), "metadata/empty.php", &args(""));

        let r = report(
            &[],
            &[],
            &["metadata/empty.php", "metadata/lost.php", "metadata/mixed.php", "metadata/ok.php"],
        );
        let none = HashSet::new();
        // Without a checkout nothing can be proven harmless.
        let found = runtime_argument_entries(&r, archive.path(), output.path(), None, &none, &none);
        let classes: Vec<&str> = found.iter().map(|f| f.class.as_str()).collect();
        assert_eq!(classes, vec!["Acme\\Lost", "Acme\\Ok"]);
        assert!(found.iter().all(|f| f.configured.is_none()));
        assert_eq!(found[1].files, vec!["metadata/mixed.php", "metadata/ok.php"]);

        let entries = vec![
            RuntimeArguments {
                class: "Acme\\Lost".into(),
                files: vec!["metadata/lost.php".into()],
                configured: Some(true),
            },
            RuntimeArguments {
                class: "Acme\\Ok".into(),
                files: vec!["metadata/mixed.php".into(), "metadata/ok.php".into()],
                configured: Some(false),
            },
        ];
        let mut ctx = ctx(&none, archive.path());
        ctx.output = output.path();
        ctx.runtime_arguments = &entries;
        let c = classify(&r, &ctx);
        assert_eq!(c.changed, vec!["metadata/empty.php", "metadata/lost.php", "metadata/mixed.php"]);
        assert_eq!(c.lost_arguments, vec![entries[0].clone()]);
        assert!(c.known.is_empty(), "{:?}", c.known);
        assert_eq!(c.warnings.len(), 1);
        assert_eq!(c.warnings[0].kind, KnownKind::RuntimeResolvedArguments);
        assert_eq!(c.warnings[0].items, vec!["Acme\\Ok"]);

        // `--strict-fallback`: the harmless one is no longer excused either.
        ctx.forbid_runtime_fallback = true;
        let c = classify(&r, &ctx);
        assert!(c.changed.contains(&"metadata/ok.php".to_string()), "{:?}", c.changed);
        assert_eq!(c.lost_arguments, entries);
        assert!(c.warnings.is_empty(), "{:?}", c.warnings);
        ctx.forbid_runtime_fallback = false;

        // Unproven (no checkout): unexplained like a configured one.
        let unproven = vec![RuntimeArguments { configured: None, ..entries[1].clone() }];
        ctx.runtime_arguments = &unproven;
        let c = classify(&r, &ctx);
        assert!(c.changed.contains(&"metadata/ok.php".to_string()), "{:?}", c.changed);
        assert!(c.warnings.is_empty());
    }

    #[test]
    fn a_disabled_module_key_the_output_has_is_not_stripped() {
        // The excuse is "2.4.9 emits nothing for a disabled module". A key the
        // OUTPUT carries is outside it, so a different value must stay flagged
        // rather than vanish from both sides.
        let archive = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let write = |root: &Path, rel: &str, c: &str| fs::write(root.join(rel), c).unwrap();
        let args = |body: &str| format!("<?php return array (\n  'arguments' => \n  array (\n{body}  ),\n);\n");
        let row = |v: u8| format!("    'Bad\\\\Mod\\\\B' => \n    array (\n      'y' => \n      array (\n        '_v_' => {v},\n      ),\n    ),\n");
        // Both sides have it, with different values: flagged.
        write(archive.path(), "both.php", &args(&row(1)));
        write(output.path(), "both.php", &args(&row(2)));
        // Only the archive has it: the excuse applies.
        write(archive.path(), "archive_only.php", &args(&row(1)));
        write(output.path(), "archive_only.php", &args(""));
        // The output names it only in its 2.4.9 `nonLazyTypes` section: still
        // absent from `arguments`, so the excuse still applies there.
        write(archive.path(), "nonlazy_only.php", &args(&row(1)));
        write(
            output.path(),
            "nonlazy_only.php",
            &format!(
                "{}  'nonLazyTypes' => \n  array (\n    'Bad\\\\Mod\\\\B' => true,\n  ),\n);\n",
                args("").trim_end_matches(");\n")
            ),
        );

        let mut disabled = HashSet::new();
        disabled.insert("Bad_Mod".to_string());
        let mut ctx = ctx(&disabled, archive.path());
        ctx.output = output.path();
        let c = classify(
            &report(&[], &[], &["archive_only.php", "both.php", "nonlazy_only.php"]),
            &ctx,
        );
        assert_eq!(c.changed, vec!["both.php"]);
        let kinds: Vec<(KnownKind, &[String])> =
            c.known.iter().map(|g| (g.kind, g.items.as_slice())).collect();
        assert_eq!(
            kinds,
            vec![
                (KnownKind::DisabledModuleMetadata, &["archive_only.php".to_string()][..]),
                // The disabled row is stripped, the added section is allowlisted.
                (KnownKind::ExtraMetadata, &["nonlazy_only.php".to_string()][..]),
            ]
        );
    }

    /// Lazy-ghost sections: one the archive lacks is an allowed addition; with
    /// both present, an output allow-list that is a subset of the archive's is
    /// a warning, and any class only the output lets be lazy stays unexplained.
    /// https://github.com/cresset-tools/magequery/issues/219
    #[test]
    fn compares_lazy_types_by_direction() {
        let archive = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let write = |root: &Path, rel: &str, c: &str| {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, c).unwrap();
        };
        let args = "<?php return array (\n  'arguments' => \n  array (\n  ),\n";
        let lazy = |keys: &[&str]| {
            let rows: String = keys.iter().map(|k| format!("    'Good\\\\Mod\\\\{k}' => true,\n")).collect();
            format!("{args}  'lazyTypes' => \n  array (\n{rows}  ),\n);\n")
        };
        let none = format!("{args});\n");

        // The archive's compile wrote no section (PHP < 8.4): allowed.
        write(archive.path(), "metadata/added.php", &none);
        write(output.path(), "metadata/added.php", &lazy(&["A"]));
        // Fewer lazy classes: safe, a warning.
        write(archive.path(), "metadata/fewer.php", &lazy(&["A", "B"]));
        write(output.path(), "metadata/fewer.php", &lazy(&["A"]));
        // An empty allow-list (4.0 before the scanner port): every class eager.
        write(archive.path(), "metadata/empty.php", &lazy(&["A", "C"]));
        write(output.path(), "metadata/empty.php", &lazy(&[]));
        // Same set, other order.
        write(archive.path(), "metadata/reordered.php", &lazy(&["A", "B"]));
        write(output.path(), "metadata/reordered.php", &lazy(&["B", "A"]));
        // Lazy where the reference is eager: unsafe, unexplained.
        write(archive.path(), "metadata/more.php", &lazy(&["A"]));
        write(output.path(), "metadata/more.php", &lazy(&["A", "D"]));

        let disabled = HashSet::new();
        let mut ctx = ctx(&disabled, archive.path());
        ctx.output = output.path();
        let c = classify(
            &report(&[], &[], &["metadata/added.php", "metadata/empty.php", "metadata/fewer.php", "metadata/more.php", "metadata/reordered.php"]),
            &ctx,
        );

        assert_eq!(c.changed, vec!["metadata/more.php"]);
        let unsafe_lazy: Vec<(&str, &[String])> =
            c.unsafe_lazy_types.iter().map(|r| (r.class.as_str(), r.files.as_slice())).collect();
        assert_eq!(unsafe_lazy, vec![("Good\\Mod\\D", &["metadata/more.php".to_string()][..])]);

        let known: Vec<(KnownKind, &[String])> =
            c.known.iter().map(|g| (g.kind, g.items.as_slice())).collect();
        assert_eq!(known, vec![(KnownKind::ExtraMetadata, &["metadata/added.php".to_string()][..])]);
        let warnings: Vec<(KnownKind, Vec<&str>)> = c
            .warnings
            .iter()
            .map(|g| (g.kind, g.items.iter().map(String::as_str).collect()))
            .collect();
        assert_eq!(
            warnings,
            vec![(KnownKind::FewerLazyTypes, vec!["Good\\Mod\\A", "Good\\Mod\\B", "Good\\Mod\\C"])]
        );
    }

    #[test]
    fn classifies_extra_metadata_additions() {
        let archive = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let write = |root: &Path, rel: &str, c: &str| {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, c).unwrap();
        };
        // The shared `arguments` body, without the section/root close so entries
        // can be appended cleanly.
        let args_open = "<?php return array (\n  'arguments' => \n  array (\n    'Good\\\\Mod\\\\A' => \n    array (\n      'x' => \n      array (\n        '_v_' => 1,\n      ),\n    ),\n";
        let close = "  ),\n);\n"; // close arguments, then root
        // additions.php: output keeps every archive line and appends a whole new
        // section — pure additions — plus a disabled-module removal (stripped first).
        write(
            archive.path(),
            "additions.php",
            &format!("{args_open}    'Bad\\\\Mod\\\\B' => NULL,\n{close}"),
        );
        write(
            output.path(),
            "additions.php",
            &format!("{args_open}  ),\n  'nonLazyTypes' => \n  array (\n    'Good\\\\Mod\\\\A' => true,\n  ),\n);\n"),
        );
        // changed.php: the output *changes* an archive value — must stay flagged.
        write(archive.path(), "changed.php", &format!("{args_open}{close}"));
        write(
            output.path(),
            "changed.php",
            &format!("{args_open}{close}").replace("'_v_' => 1,", "'_v_' => 2,"),
        );
        // removed.php: the output *drops* an archive entry — must stay flagged.
        write(
            archive.path(),
            "removed.php",
            &format!("{args_open}    'Good\\\\Mod\\\\Z' => NULL,\n{close}"),
        );
        write(output.path(), "removed.php", &format!("{args_open}{close}"));
        // Additions outside the allowlist — each passed the old "output only adds
        // lines" rule, and each changes behaviour — must stay flagged.
        let row = |key: &str| format!("    '{key}' => \n    array (\n      'x' => \n      array (\n        '_v_' => 1,\n      ),\n    ),\n");
        // An extra arguments row: Magento would otherwise reflect at runtime.
        write(archive.path(), "extra_row.php", &format!("{args_open}{close}"));
        write(output.path(), "extra_row.php", &format!("{args_open}{}{close}", row("Good\\\\Mod\\\\New")));
        // An argument inserted into an existing row: shifts every later positional one.
        write(archive.path(), "inserted_arg.php", &format!("{args_open}{close}"));
        write(
            output.path(),
            "inserted_arg.php",
            &format!("{args_open}{close}").replace(
                "    array (\n      'x' => ",
                "    array (\n      'w' => \n      array (\n        '_v_' => 0,\n      ),\n      'x' => ",
            ),
        );
        // interception.php: an output-only `false` row is allowed, a `true` row is not.
        let icpt = |rows: &str| format!("<?php return array (\n  'Good\\\\Mod\\\\A' => true,\n{rows});\n");
        write(archive.path(), "interception.php", &icpt(""));
        write(output.path(), "interception.php", &icpt("  'Good\\\\Mod\\\\B' => false,\n"));
        write(archive.path(), "interception_true.php", &icpt(""));
        write(output.path(), "interception_true.php", &icpt("  'Good\\\\Mod\\\\B' => true,\n"));
        // An archive that ran the NonLazyTypes pass must match it: a section the
        // output adds to there is a real difference.
        let lazy = |rows: &str| format!("{args_open}  ),\n  'nonLazyTypes' => \n  array (\n    'Good\\\\Mod\\\\A' => true,\n{rows}  ),\n);\n");
        write(archive.path(), "lazy_changed.php", &lazy(""));
        write(output.path(), "lazy_changed.php", &lazy("    'Good\\\\Mod\\\\B' => true,\n"));

        let mut disabled = HashSet::new();
        disabled.insert("Bad_Mod".to_string());
        let ctx = ClassifyCtx {
            archive: archive.path(),
            output: output.path(),
            disabled_modules: &disabled,
            null_arguments: &[],
            runtime_arguments: &[],
            setup_area_config: no_blocked(),
            disabled_reachable: no_blocked(),
            disabled_types: no_blocked(),
            outside_scan: no_blocked(),
            outside_scan_files: no_blocked(),
            strict_ordering: false,
            forbid_runtime_fallback: false,
            primary_first_plugin_lists: None,
            case_insensitive_fs: false,
        };
        let flagged = [
            "changed.php",
            "removed.php",
            "extra_row.php",
            "inserted_arg.php",
            "interception_true.php",
            "lazy_changed.php",
        ];
        let mut all = vec!["additions.php", "interception.php"];
        all.extend(flagged);
        let r = report(&[], &[], &all);
        let c = classify(&r, &ctx);
        let extra: Vec<_> =
            c.known.iter().filter(|g| g.kind == KnownKind::ExtraMetadata).collect();
        assert_eq!(extra.len(), 1);
        assert_eq!(extra[0].items, vec!["additions.php", "interception.php"]);
        for f in flagged {
            assert!(c.changed.contains(&f.to_string()), "{f} was absorbed");
        }
    }

    #[test]
    fn pairs_case_only_paths() {
        let disabled = HashSet::new();
        let dir = Path::new("/x");
        let r = report(
            &["Magento/Catalog/Model/Backend/Tierprice/Interceptor.php"],
            &["Magento/Catalog/Model/Backend/TierPrice/Interceptor.php"],
            &[],
        );
        // Case-sensitive filesystem (Linux): two spellings are two files, so the
        // pair is a real missing + extra.
        let c = classify(&r, &ctx(&disabled, dir));
        assert!(c.known.is_empty() && c.warnings.is_empty());
        assert_eq!((c.missing.len(), c.extra.len()), (1, 1));

        // Case-insensitive (macOS): set aside as a warning — neither explained
        // nor a failure.
        let mut insensitive = ctx(&disabled, dir);
        insensitive.case_insensitive_fs = true;
        let c = classify(&r, &insensitive);
        assert!(c.known.is_empty());
        assert_eq!(c.warnings.len(), 1);
        assert_eq!(c.warnings[0].kind, KnownKind::FilenameCasing);
        assert!(c.missing.is_empty() && c.extra.is_empty());
        assert_eq!(c.unexplained_count(), 0);
    }

    #[test]
    fn genuine_difference_stays_unexplained() {
        let disabled = HashSet::new();
        let dir = Path::new("/x");
        let r = report(&["Vendor/Mod/Real/Interceptor.php"], &["Vendor/Mod/Other.php"], &["global.php"]);
        let c = classify(&r, &ctx(&disabled, dir));
        assert!(c.known.is_empty());
        assert_eq!(c.unexplained_count(), 3);
    }

    #[test]
    fn classifies_formatting_absorbs_only_matching_files() {
        let archive = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let write = |root: &Path, rel: &str, c: &str| {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, c).unwrap();
        };
        let class = |method: &str| {
            format!("<?php\nnamespace A;\n\nclass Interceptor extends \\A\\Base\n{{\n    {method}\n    {{\n    }}\n}}\n")
        };
        // formatting-only difference -> should be absorbed
        write(archive.path(), "A/Interceptor.php", &class("public function g() : void"));
        write(output.path(), "A/Interceptor.php", &class("public function g(): void"));
        // genuine difference -> stays changed
        write(archive.path(), "B/Interceptor.php", &class("public function g(\\Laminas\\Uri\\Uri $u)"));
        write(output.path(), "B/Interceptor.php", &class("public function g(\\Zend\\Uri\\Uri $u)"));

        let disabled = HashSet::new();
        let ctx = ClassifyCtx {
            archive: archive.path(),
            output: output.path(),
            disabled_modules: &disabled,
            null_arguments: &[],
            runtime_arguments: &[],
            setup_area_config: no_blocked(),
            disabled_reachable: no_blocked(),
            disabled_types: no_blocked(),
            outside_scan: no_blocked(),
            outside_scan_files: no_blocked(),
            strict_ordering: false,
            forbid_runtime_fallback: false,
            primary_first_plugin_lists: None,
            case_insensitive_fs: false,
        };
        let r = report(&[], &[], &["A/Interceptor.php", "B/Interceptor.php"]);
        let c = classify(&r, &ctx);
        assert_eq!(c.known.len(), 1);
        assert_eq!(c.known[0].kind, KnownKind::GeneratorVersionFormatting);
        assert_eq!(c.known[0].items, vec!["A/Interceptor.php"]);
        assert_eq!(c.changed, vec!["B/Interceptor.php"]);
    }

    #[test]
    fn formatting_classifier_absorbs_a_proxy_that_also_reordered() {
        // A proxy whose only differences are a formatting delta (return-type
        // spacing) AND a method reorder — the real-world Yireo case. Neither the
        // reordered bucket (bytes still differ after sorting) nor a plain
        // formatting compare (order still differs) catches it alone; composing the
        // two does.
        let archive = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let write = |root: &Path, rel: &str, c: &str| {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, c).unwrap();
        };
        // Shared header + two method blocks. Archive: `alpha`,`beta` with the old
        // `() : T` spacing; output: `beta`,`alpha` with the new `(): T` spacing.
        let head = "<?php\nnamespace Foo;\n\nclass Proxy extends \\Foo\\Bar implements \
\\Magento\\Framework\\ObjectManager\\NoninterceptableInterface\n{\n    protected $_subject = null;";
        let m = |name: &str, spaced: bool| {
            let colon = if spaced { ") : " } else { "): " };
            format!("\n\n    public function {name}({colon}string\n    {{\n        return '{name}';\n    }}")
        };
        let arch = format!("{head}{}{}\n}}\n", m("alpha", true), m("beta", true));
        let mc = format!("{head}{}{}\n}}\n", m("beta", false), m("alpha", false));
        write(archive.path(), "P/Proxy.php", &arch);
        write(output.path(), "P/Proxy.php", &mc);

        let disabled = HashSet::new();
        let ctx = ClassifyCtx {
            archive: archive.path(),
            output: output.path(),
            disabled_modules: &disabled,
            null_arguments: &[],
            runtime_arguments: &[],
            setup_area_config: no_blocked(),
            disabled_reachable: no_blocked(),
            disabled_types: no_blocked(),
            outside_scan: no_blocked(),
            outside_scan_files: no_blocked(),
            strict_ordering: false,
            forbid_runtime_fallback: false,
            primary_first_plugin_lists: None,
            case_insensitive_fs: false,
        };
        let r = report(&[], &[], &["P/Proxy.php"]);
        let c = classify(&r, &ctx);
        assert_eq!(c.known.len(), 1);
        assert_eq!(c.known[0].kind, KnownKind::GeneratorVersionFormatting);
        assert_eq!(c.known[0].items, vec!["P/Proxy.php"]);
        assert!(c.changed.is_empty());
    }

    #[test]
    fn classifies_flat_interception_disabled_entries() {
        // `interception.php` is a FLAT two-space map (class -> bool), not the
        // sectioned four-space shape of the area files. The archive lists classes
        // from a disabled module the current (smaller) enabled set omits; removing
        // them makes the two identical.
        let archive = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let write = |root: &Path, rel: &str, c: &str| {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, c).unwrap();
        };
        write(
            archive.path(),
            "interception.php",
            "<?php return array (\n  'Good\\\\Mod\\\\A' => true,\n  'Bad\\\\Mod\\\\B' => false,\n  'Bad\\\\Mod\\\\C' => true,\n);",
        );
        write(
            output.path(),
            "interception.php",
            "<?php return array (\n  'Good\\\\Mod\\\\A' => true,\n);",
        );
        let mut disabled = HashSet::new();
        disabled.insert("Bad_Mod".to_string());
        let ctx = ClassifyCtx {
            archive: archive.path(),
            output: output.path(),
            disabled_modules: &disabled,
            null_arguments: &[],
            runtime_arguments: &[],
            setup_area_config: no_blocked(),
            disabled_reachable: no_blocked(),
            disabled_types: no_blocked(),
            outside_scan: no_blocked(),
            outside_scan_files: no_blocked(),
            strict_ordering: false,
            forbid_runtime_fallback: false,
            primary_first_plugin_lists: None,
            case_insensitive_fs: false,
        };
        let r = report(&[], &[], &["interception.php"]);
        let c = classify(&r, &ctx);
        assert_eq!(c.known.len(), 1);
        assert_eq!(c.known[0].kind, KnownKind::DisabledModuleMetadata);
        assert_eq!(c.known[0].items, vec!["interception.php"]);
        assert!(c.changed.is_empty());
        // A two-space *section header* is never mistaken for a module class.
        assert!(!metadata_entry_module_disabled("arguments", &disabled));
    }

    #[test]
    fn disabled_artifacts_claim_under_a_code_prefix_and_across_artifact_kinds() {
        // `di verify` is pointed at a whole `generated/` tree as often as at its
        // `code/` half. Parsing `code/Bad/Mod/X/Interceptor.php` without allowing
        // for the prefix read the vendor as `code`, so NOTHING claimed — the
        // shape CI runs, and the reason 308 correct omissions were reported raw.
        // Proxies and factories count too: a disabled module's are just as absent.
        let archive = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let mut disabled = HashSet::new();
        disabled.insert("Bad_Mod".to_string());
        let ctx = ClassifyCtx {
            archive: archive.path(),
            output: output.path(),
            disabled_modules: &disabled,
            null_arguments: &[],
            runtime_arguments: &[],
            setup_area_config: no_blocked(),
            disabled_reachable: no_blocked(),
            disabled_types: no_blocked(),
            outside_scan: no_blocked(),
            outside_scan_files: no_blocked(),
            strict_ordering: false,
            forbid_runtime_fallback: false,
            primary_first_plugin_lists: None,
            case_insensitive_fs: false,
        };
        let missing = [
            "code/Bad/Mod/Block/Thing/Interceptor.php",
            "code/Bad/Mod/Api/PoolInterface/Proxy.php",
            "code/Bad/Mod/Model/ThingFactory.php",
            // No `code/` prefix: the half-tree layout must keep working.
            "Bad/Mod/Other/Interceptor.php",
            // An enabled module's artifact is never claimed by this rule.
            "code/Good/Mod/Block/Thing/Interceptor.php",
        ];
        let r = report(&missing, &[], &[]);
        let c = classify(&r, &ctx);
        assert_eq!(c.known.len(), 1);
        assert_eq!(c.known[0].kind, KnownKind::DisabledModuleInterceptor);
        assert_eq!(c.known[0].items.len(), 4);
        assert_eq!(c.missing, vec!["code/Good/Mod/Block/Thing/Interceptor.php"]);
    }

    #[test]
    fn inert_interception_misses_drop_but_a_missing_true_row_survives() {
        // The backstop: an archive-only `=> false` row is a cache entry Magento
        // recomputes when absent, so dropping it is safe. An archive-only
        // `=> true` row means interception silently off — it must survive.
        let archive = "  'A\\\\B' => false,\n  'C\\\\D' => true,\n  'E\\\\F' => false,\n";
        let output = "  'E\\\\F' => false,\n";
        let (out, dropped) = drop_inert_interception_misses("interception.php", archive, output);
        assert!(dropped);
        assert_eq!(out, "  'C\\\\D' => true,\n  'E\\\\F' => false,\n");

        // Scoped to that one file: an area config is never touched.
        let (out, dropped) = drop_inert_interception_misses("global.php", archive, output);
        assert!(!dropped);
        assert_eq!(out, archive);
    }

    #[test]
    fn global_namespace_types_can_be_candidates_but_lowercase_keys_cannot() {
        // `DOMDocument` has no namespace separator yet is a real interception
        // entry; requiring one left it unexplained. Section headers and
        // Magento's lowercase-initial virtual types must still be excluded.
        assert!(is_type_shaped_key("DOMDocument"));
        assert!(is_type_shaped_key("Magento\\\\Catalog\\\\Model\\\\Product"));
        assert!(!is_type_shaped_key("arguments"));
        assert!(!is_type_shaped_key("nonLazyTypes"));
        assert!(!is_type_shaped_key("adminhtmlConfigScope"));
    }

    #[test]
    fn type_hints_keep_global_names_and_drop_scalars() {
        assert_eq!(hinted_type_names("\\\\DOMDocument"), vec!["DOMDocument"]);
        assert_eq!(hinted_type_names("?DOMDocument"), vec!["DOMDocument"]);
        assert!(hinted_type_names("string").is_empty());
        assert!(hinted_type_names("?int").is_empty());
        assert!(hinted_type_names("self").is_empty());
    }

    #[test]
    fn a_generated_name_resolves_through_its_dispatch_subject() {
        // The outside-scan rules resolve a class to a FILE, and a generated name
        // has none of its own. Both the metadata key
        // `Foo\\Bar\\Controller\\Livewire\\Interceptor` and the artifact path
        // `code/Foo/Bar/Controller/Livewire/Interceptor.php` must fall back to the
        // same subject, or one half of a component is explained and the other
        // fails the build — which is exactly what happened.
        let from_path =
            generated_artifact_type("code/Foo/Bar/Controller/Livewire/Interceptor.php").unwrap();
        assert_eq!(from_path, "Foo\\Bar\\Controller\\Livewire\\Interceptor");

        let (_, subject) = crate::codegen::classify(&from_path).unwrap();
        assert_eq!(subject, "Foo\\Bar\\Controller\\Livewire");

        // A factory dispatches on the name minus `Factory`.
        let (_, subject) =
            crate::codegen::classify("Foo\\Bar\\Model\\Event\\EmitMetaDataFactory").unwrap();
        assert_eq!(subject, "Foo\\Bar\\Model\\Event\\EmitMetaData");

        // A plain class is not generated, so there is no subject to fall back to
        // and only its own file can place it.
        assert!(crate::codegen::classify("Foo\\Bar\\Component\\Form").is_none());
    }

    #[test]
    fn every_generator_kind_counts_as_an_artifact_not_just_interceptors() {
        // Driven by the codegen registry, so the kinds this recognizes cannot
        // drift from the kinds the compile emits. `…Extension` /
        // `…ExtensionInterface` are the ones that were missing: 46 files on one
        // store, 50 on another, once MSI is switched off.
        for rel in [
            "code/Bad/Mod/Block/Thing/Interceptor.php",
            "code/Bad/Mod/Api/Data/SourceExtension.php",
            "code/Bad/Mod/Api/Data/SourceExtensionInterface.php",
            "code/Bad/Mod/Api/Data/SourceExtensionInterfaceFactory.php",
            "code/Bad/Mod/Api/PoolInterface/Proxy.php",
            "code/Bad/Mod/Model/ThingFactory.php",
            "code/Bad/Mod/Model/ThingRepository.php",
            "code/Bad/Mod/Model/ThingSearchResults.php",
        ] {
            assert!(is_generated_artifact_path(rel), "should classify: {rel}");
        }
        // A bare `Interceptor` with no subject before it is not a generatable
        // name — the registry requires a non-empty dispatch source.
        assert!(!is_generated_artifact_path("Interceptor.php"));
        assert!(!is_generated_artifact_path("code/Bad/Mod/etc/module.xml"));
    }

    #[test]
    fn disabled_interceptor_refs_are_equated_with_the_plain_class() {
        // A disabled module's class injected into an ENABLED one: the archive
        // records `…\Transparent\Interceptor` (its compile merged the disabled
        // di.xml and found plugins), magecommand records plain `…\Transparent`
        // (no plugins, so no interceptor, so nothing to reference). Equating the
        // two is what lets the file claim.
        let disabled = HashSet::from(["Bad_Mod".to_string()]);
        let archive = "  'x' => 'Bad\\\\Mod\\\\Model\\\\Thing\\\\Interceptor',\n";
        let (out, rewrote) = canonicalize_disabled_interceptor_refs(archive, &disabled);
        assert!(rewrote);
        assert_eq!(out, "  'x' => 'Bad\\\\Mod\\\\Model\\\\Thing',\n");

        // An ENABLED module's interceptor reference is left alone — losing that
        // one is a real difference, not an expected one.
        let enabled_ref = "  'x' => 'Good\\\\Mod\\\\Model\\\\Thing\\\\Interceptor',\n";
        let (out, rewrote) = canonicalize_disabled_interceptor_refs(enabled_ref, &disabled);
        assert!(!rewrote);
        assert_eq!(out, enabled_ref);

        // Text with no interceptor reference is returned untouched, and a
        // disabled class that is NOT an interceptor reference keeps its name.
        let plain = "  'x' => 'Bad\\\\Mod\\\\Model\\\\Thing',\n";
        let (out, rewrote) = canonicalize_disabled_interceptor_refs(plain, &disabled);
        assert!(!rewrote);
        assert_eq!(out, plain);
    }

    #[test]
    fn an_enabled_named_artifact_needs_disabled_evidence_to_claim() {
        // A factory named after an ENABLED module that only a disabled module's
        // constructor type-hints. Without the evidence it must stay flagged —
        // this rule absorbs 6 files on a real store, so it has to be the
        // evidence doing the work, not the filename shape.
        let archive = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let disabled = HashSet::from(["Bad_Mod".to_string()]);
        let missing = ["code/Good/Mod/Model/Type/OnepageFactory.php"];

        let bare = ClassifyCtx {
            archive: archive.path(),
            output: output.path(),
            disabled_modules: &disabled,
            null_arguments: &[],
            runtime_arguments: &[],
            setup_area_config: no_blocked(),
            disabled_reachable: no_blocked(),
            disabled_types: no_blocked(),
            outside_scan: no_blocked(),
            outside_scan_files: no_blocked(),
            strict_ordering: false,
            forbid_runtime_fallback: false,
            primary_first_plugin_lists: None,
            case_insensitive_fs: false,
        };
        let c = classify(&report(&missing, &[], &[]), &bare);
        assert_eq!(c.missing, vec!["code/Good/Mod/Model/Type/OnepageFactory.php"]);

        // The evidence set is lowercased — PHP class names are case-insensitive.
        let types = HashSet::from(["good\\mod\\model\\type\\onepagefactory".to_string()]);
        let ctx = ClassifyCtx { disabled_types: &types, ..bare };
        let c = classify(&report(&missing, &[], &[]), &ctx);
        assert!(c.missing.is_empty());
        assert_eq!(c.known[0].kind, KnownKind::DisabledModuleReachableArtifact);

        // A DIFFERENT type in the evidence set must not claim this file.
        let other = HashSet::from(["good\\mod\\model\\type\\somethingelse".to_string()]);
        let ctx = ClassifyCtx { disabled_types: &other, ..bare };
        let c = classify(&report(&missing, &[], &[]), &ctx);
        assert_eq!(c.missing, vec!["code/Good/Mod/Model/Type/OnepageFactory.php"]);
    }

    /// `DiCompileCommand::getOperationsConfiguration()`'s area-config entry, as
    /// magento/magento2 ships it before and after PR #33161 (2.4.8).
    const AREA_CONFIG_2_4_7: &str = "            OperationFactory::AREA_CONFIG_GENERATOR => [
                $compiledPathsList['application'],
                $compiledPathsList['library'],
                $compiledPathsList['generated_helpers'],
            ],
            OperationFactory::INTERCEPTION_CACHE => [
                $compiledPathsList['application'],
                $compiledPathsList['library'],
                $compiledPathsList['generated_helpers'],
            ],";
    const AREA_CONFIG_2_4_8: &str = "            OperationFactory::AREA_CONFIG_GENERATOR => [
                $compiledPathsList['application'],
                $compiledPathsList['library'],
                $compiledPathsList['setup'],
                $compiledPathsList['generated_helpers'],
            ],
            OperationFactory::INTERCEPTION_CACHE => [
                $compiledPathsList['application'],
                $compiledPathsList['library'],
                $compiledPathsList['generated_helpers'],
            ],";

    #[test]
    fn reads_whether_the_area_config_step_scans_setup() {
        assert_eq!(area_config_scans_setup(AREA_CONFIG_2_4_7), Some(false));
        assert_eq!(area_config_scans_setup(AREA_CONFIG_2_4_8), Some(true));
        // The NEXT operation reading `setup` must not count for this one.
        let next_only = AREA_CONFIG_2_4_7.replacen(
            "OperationFactory::INTERCEPTION_CACHE => [\n",
            "OperationFactory::INTERCEPTION_CACHE => [\n                $compiledPathsList['setup'],\n",
            1,
        );
        assert_eq!(area_config_scans_setup(&next_only), Some(false));
        // A source we cannot read is not evidence either way.
        assert_eq!(area_config_scans_setup("<?php class DiCompileCommand {}"), None);
    }

    #[test]
    fn setup_classes_only_the_output_has_are_explained_when_the_reference_skips_setup() {
        // Before 2.4.8 the area-config step did not scan setup/src, so a reference
        // built there lacks every setup application class magecommand (2.4.9)
        // writes. Verified by location: the class must resolve to a file under
        // setup/src, and the checkout's own DiCompileCommand must not scan it.
        let build = |area_config: &str| {
            let root = tempfile::tempdir().unwrap();
            let write = |rel: &str, c: &str| {
                let p = root.path().join(rel);
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(p, c).unwrap();
            };
            write("app/etc/config.php", "<?php\nreturn ['modules' => ['Acme_Mod' => 1]];\n");
            write(
                "app/code/Acme/Mod/etc/module.xml",
                "<?xml version=\"1.0\"?>\n<config><module name=\"Acme_Mod\"/></config>\n",
            );
            write("app/code/Acme/Mod/Model/Other.php", "<?php\nnamespace Acme\\Mod\\Model;\nclass Other {}\n");
            write(
                "composer.json",
                r#"{"autoload": {"psr-4": {"Magento\\Setup\\": "setup/src/Magento/Setup/"}}}"#,
            );
            write(
                "setup/src/Magento/Setup/Model/Thing.php",
                "<?php\nnamespace Magento\\Setup\\Model;\nclass Thing {}\n",
            );
            write(
                "setup/src/Magento/Setup/Console/Command/DiCompileCommand.php",
                &format!("<?php\nclass DiCompileCommand {{\n    private function x() {{\n        return [\n{area_config}\n        ];\n    }}\n}}\n"),
            );
            root
        };

        let archive = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let write = |root: &Path, rel: &str, c: &str| {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, c).unwrap();
        };
        let args = |body: &str| format!("<?php return array (\n  'arguments' => \n  array (\n{body}  ),\n);\n");
        let shared = "    'Acme\\\\Mod\\\\Shared' => NULL,\n";
        let prefs = |body: &str| format!("  'preferences' => \n  array (\n{body}  ),\n");
        let with_prefs = |args_body: &str, prefs_body: &str| {
            format!("{}{});\n", args(args_body).trim_end_matches(");\n"), prefs(prefs_body))
        };
        // Only a setup class added: explained — with the preference the chain's
        // InterceptorSubstitution adds once that class's row is keyed by its
        // interceptor.
        write(archive.path(), "metadata/global.php", &with_prefs(shared, ""));
        write(
            output.path(),
            "metadata/global.php",
            &with_prefs(
                &format!("{shared}    'Magento\\\\Setup\\\\Model\\\\Thing\\\\Interceptor' => NULL,\n"),
                "    'Magento\\\\Setup\\\\Model\\\\Thing' => 'Magento\\\\Setup\\\\Model\\\\Thing\\\\Interceptor',\n",
            ),
        );
        // A setup-keyed preference to anything else is not that: unexplained.
        write(archive.path(), "metadata/adminhtml.php", &with_prefs(shared, ""));
        write(
            output.path(),
            "metadata/adminhtml.php",
            &with_prefs(shared, "    'Magento\\\\Setup\\\\Model\\\\Thing' => 'Acme\\\\Mod\\\\Model\\\\Other',\n"),
        );
        // A non-setup class added beside it: still unexplained.
        write(archive.path(), "metadata/frontend.php", &args(shared));
        write(
            output.path(),
            "metadata/frontend.php",
            &args(&format!(
                "    'Acme\\\\Mod\\\\Model\\\\Other' => NULL,\n{shared}    'Magento\\\\Setup\\\\Model\\\\Thing' => NULL,\n"
            )),
        );
        let r = report(
            &[],
            &[],
            &["metadata/adminhtml.php", "metadata/frontend.php", "metadata/global.php"],
        );
        let none = HashSet::new();

        // A 2.4.7 checkout: the setup class is the expected difference.
        let root = build(AREA_CONFIG_2_4_7);
        let magento = magequery_core::Magento::open(root.path()).unwrap();
        let setup = setup_area_config_types(&r, archive.path(), output.path(), Some(&magento));
        assert_eq!(
            setup,
            HashSet::from([
                section_key("arguments", "Magento\\\\Setup\\\\Model\\\\Thing"),
                section_key("arguments", "Magento\\\\Setup\\\\Model\\\\Thing\\\\Interceptor"),
                section_value_key(
                    "preferences",
                    "Magento\\\\Setup\\\\Model\\\\Thing",
                    "'Magento\\\\Setup\\\\Model\\\\Thing\\\\Interceptor'",
                ),
            ]),
            "the rows and the substitution preference — not adminhtml's other preference"
        );

        let mut ctx = ctx(&none, archive.path());
        ctx.output = output.path();
        ctx.setup_area_config = &setup;
        let c = classify(&r, &ctx);
        assert_eq!(c.changed, vec!["metadata/adminhtml.php", "metadata/frontend.php"]);
        assert_eq!(c.known.len(), 1, "{:?}", c.known);
        assert_eq!(c.known[0].kind, KnownKind::SetupAreaConfig);
        assert_eq!(
            c.known[0].items,
            vec!["Magento\\Setup\\Model\\Thing", "Magento\\Setup\\Model\\Thing\\Interceptor"]
        );

        // A 2.4.8 checkout scans setup itself: nothing is expected, so a
        // reference lacking the class is a real difference.
        let root = build(AREA_CONFIG_2_4_8);
        let magento = magequery_core::Magento::open(root.path()).unwrap();
        assert!(setup_area_config_types(&r, archive.path(), output.path(), Some(&magento)).is_empty());
        // And without a checkout nothing can be verified.
        assert!(setup_area_config_types(&r, archive.path(), output.path(), None).is_empty());
    }

    #[test]
    fn a_module_dropped_from_config_php_still_counts_as_off() {
        // Switching a module off by DELETING its config.php line — the normal
        // move once the package stays installed — is the shape that broke.
        // Such a module is absent from `modules()` altogether, so reading
        // `!enabled` alone made it invisible, and the factories only its
        // constructors type-hint went out unexplained.
        let root = tempfile::tempdir().unwrap();
        let write = |rel: String, c: &str| {
            let p = root.path().join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, c).unwrap();
        };
        write(
            "app/etc/config.php".to_owned(),
            "<?php\nreturn ['modules' => ['Acme_On' => 1, 'Acme_Zero' => 0]];\n",
        );
        for m in ["On", "Zero", "Gone"] {
            write(
                format!("app/code/Acme/{m}/etc/module.xml"),
                &format!("<?xml version=\"1.0\"?>\n<config><module name=\"Acme_{m}\"/></config>\n"),
            );
            write(format!("app/code/Acme/{m}/registration.php"), "<?php\n");
        }
        // The only constructor asking for the factory lives in the dropped
        // module, and the factory is named after an ENABLED one — so nothing
        // but this evidence can explain it.
        write(
            "app/code/Acme/Gone/Controller/AddToCart.php".to_owned(),
            "<?php\nnamespace Acme\\Gone\\Controller;\nclass AddToCart {\n    public function __construct(\\Magento\\Checkout\\Model\\SessionFactory $f) {}\n}\n",
        );

        let magento = magequery_core::Magento::open(root.path()).unwrap();
        let names = disabled_module_names(Some(&magento));
        assert!(names.contains("Acme_Zero"), "`=> 0` is off: {names:?}");
        assert!(names.contains("Acme_Gone"), "no entry at all is off too: {names:?}");
        assert!(!names.contains("Acme_On"));

        let types = disabled_module_types(Some(&magento), &names);
        assert!(
            types.contains("magento\\checkout\\model\\sessionfactory"),
            "the dropped module's type-hint is evidence: {types:?}"
        );
    }

    #[test]
    fn type_hint_names_split_out_of_a_resolved_expression() {
        assert_eq!(hinted_type_names("?A\\B"), vec!["A\\B"]);
        assert_eq!(hinted_type_names("A\\B|C\\D"), vec!["A\\B", "C\\D"]);
        assert_eq!(hinted_type_names("\\A\\B"), vec!["A\\B"]);
        // Scalars, `self`, and unqualified names carry no namespace: not types
        // a factory could be generated for.
        assert!(hinted_type_names("string").is_empty());
        assert!(hinted_type_names("self").is_empty());
        assert!(hinted_type_names("?int").is_empty());
    }

    #[test]
    fn reachable_type_strip_claims_the_file_and_leaves_a_real_miss_flagged() {
        // The indirect case: the archive holds an entry named after an ENABLED
        // module (a core interface) that only a disabled module implemented, so
        // the name-prefix rule cannot explain it. Feeding it through
        // `disabled_reachable` makes the file claim; an archive-only entry with
        // no such evidence must keep the file flagged.
        let archive = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let write = |root: &Path, rel: &str, c: &str| {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, c).unwrap();
        };
        // A `=> true` row: `drop_inert_interception_misses` deliberately leaves
        // those alone, so this exercises the evidence rule and not the backstop.
        write(
            archive.path(),
            "interception.php",
            "<?php return array (\n  'Good\\\\Mod\\\\A' => true,\n  'Good\\\\Mod\\\\IfaceOnlyBadImplements' => true,\n);",
        );
        write(
            output.path(),
            "interception.php",
            "<?php return array (\n  'Good\\\\Mod\\\\A' => true,\n);",
        );
        let mut disabled = HashSet::new();
        disabled.insert("Bad_Mod".to_string());

        // Without the evidence the file stays unexplained.
        let bare = ClassifyCtx {
            archive: archive.path(),
            output: output.path(),
            disabled_modules: &disabled,
            null_arguments: &[],
            runtime_arguments: &[],
            setup_area_config: no_blocked(),
            disabled_reachable: no_blocked(),
            disabled_types: no_blocked(),
            outside_scan: no_blocked(),
            outside_scan_files: no_blocked(),
            strict_ordering: false,
            forbid_runtime_fallback: false,
            primary_first_plugin_lists: None,
            case_insensitive_fs: false,
        };
        let c = classify(&report(&[], &[], &["interception.php"]), &bare);
        assert_eq!(c.changed, vec!["interception.php"]);

        // With it, the type is reported as its own group and the file claims.
        let mut reachable = HashSet::new();
        reachable.insert("Good\\\\Mod\\\\IfaceOnlyBadImplements".to_string());
        let ctx = ClassifyCtx {
            archive: archive.path(),
            output: output.path(),
            disabled_modules: &disabled,
            null_arguments: &[],
            runtime_arguments: &[],
            setup_area_config: no_blocked(),
            disabled_reachable: &reachable,
            disabled_types: no_blocked(),
            outside_scan: no_blocked(),
            outside_scan_files: no_blocked(),
            strict_ordering: false,
            forbid_runtime_fallback: false,
            primary_first_plugin_lists: None,
            case_insensitive_fs: false,
        };
        let c = classify(&report(&[], &[], &["interception.php"]), &ctx);
        assert!(c.changed.is_empty());
        let kinds: Vec<KnownKind> = c.known.iter().map(|g| g.kind).collect();
        assert!(kinds.contains(&KnownKind::DisabledModuleReachableType));
        assert!(kinds.contains(&KnownKind::DisabledModuleMetadata));
        // The group names the unescaped type, so the reader can grep for it.
        let g = c.known.iter().find(|g| g.kind == KnownKind::DisabledModuleReachableType).unwrap();
        assert_eq!(g.items, vec!["Good\\Mod\\IfaceOnlyBadImplements"]);
    }

    #[test]
    fn every_known_kind_has_a_doc_section() {
        // GitHub's heading slug: lowercase, punctuation dropped (hyphens kept),
        // spaces to hyphens. A renamed heading must break this, not the link.
        let doc = include_str!("../../../docs/di-verify-differences.md");
        let slugs: HashSet<String> = doc
            .lines()
            .filter_map(|l| l.strip_prefix("## "))
            .map(|h| {
                h.to_lowercase()
                    .chars()
                    .filter(|c| c.is_alphanumeric() || *c == '-' || *c == ' ')
                    .map(|c| if c == ' ' { '-' } else { c })
                    .collect()
            })
            .collect();
        for kind in KnownKind::ALL {
            assert!(slugs.contains(kind.slug()), "no doc section for {kind:?} (#{})", kind.slug());
        }
        assert!(slugs.contains(ORDERING_ONLY_SLUG));
    }

    #[test]
    fn first_divergence_reports_the_changed_line() {
        let none = HashSet::new();
        // Generated code: plain line-by-line.
        let d = first_divergence("a\nb\nc\n", "a\nX\nc\n", false, &none, &none).unwrap();
        assert_eq!(d.archive_line.as_deref(), Some("b"));
        assert_eq!(d.output_line.as_deref(), Some("X"));
        assert_eq!(first_divergence("a\n", "a\n", false, &none, &none), None);

        // Metadata: a changed value is the archive line the output lacks.
        let d = first_divergence(
            "  'A' => 1,\n  'B' => 2,\n",
            "  'A' => 1,\n  'B' => 3,\n",
            true,
            &none,
            &none,
        )
        .unwrap();
        assert_eq!(d.archive_line.as_deref(), Some("'B' => 2,"));
        assert_eq!(d.output_line.as_deref(), Some("'B' => 3,"));

        // Metadata, output only adds: no archive line, the first added line.
        let d = first_divergence("  'A' => 1,\n", "  'A' => 1,\n  'Z' => 9,\n", true, &none, &none)
            .unwrap();
        assert_eq!(d.archive_line, None);
        assert_eq!(d.output_line.as_deref(), Some("'Z' => 9,"));
    }

    #[test]
    fn reachable_candidates_never_include_a_key_the_output_also_has() {
        // The soundness guard: a key present in ANY output file is not
        // archive-only, so it must never become a strip candidate — stripping it
        // from both sides would mask a changed value (`=> true` vs `=> false`).
        let archive = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let write = |root: &Path, rel: &str, c: &str| {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, c).unwrap();
        };
        write(
            archive.path(),
            "interception.php",
            "<?php return array (\n  'Good\\\\Mod\\\\A' => true,\n);",
        );
        write(
            output.path(),
            "interception.php",
            "<?php return array (\n  'Good\\\\Mod\\\\A' => false,\n);",
        );
        let mut disabled = HashSet::new();
        disabled.insert("Bad_Mod".to_string());
        let got = archive_only_entry_keys(
            &report(&[], &[], &["interception.php"]),
            archive.path(),
            output.path(),
            &disabled,
        );
        assert!(got.is_empty(), "a key the output also has must not be a candidate: {got:?}");

        // A key the output genuinely lacks IS a candidate (so the emptiness
        // above is the guard firing, not the scan finding nothing at all).
        fs::write(
            archive.path().join("interception.php"),
            "<?php return array (\n  'Good\\\\Mod\\\\A' => false,\n  'Good\\\\Mod\\\\B' => true,\n);",
        )
        .unwrap();
        let got = archive_only_entry_keys(
            &report(&[], &[], &["interception.php"]),
            archive.path(),
            output.path(),
            &disabled,
        );
        assert_eq!(got, HashSet::from(["Good\\\\Mod\\\\B".to_string()]));
    }

    #[test]
    fn canonicalizes_only_the_scanner_exclude_regex() {
        let scanner = "        0 => '#^(?:/v/foo/module-a|/v/bar/module-b)/Test#',";
        assert_eq!(
            canonical_scanner_regex_line(scanner).as_deref(),
            Some("        0 => '<class-scanner-exclude-regex>',")
        );
        // A different `#^(?:` regex that is not the test-dir exclusion is left alone.
        assert!(canonical_scanner_regex_line("      'pattern' => '#^(?:foo|bar)$#',").is_none());
        // An ordinary value line is left alone.
        assert!(canonical_scanner_regex_line("        '_v_' => 'x',").is_none());
    }

    #[test]
    fn classifies_class_scanner_exclude_regex_membership() {
        // The 2.4.8 store shape in miniature: a `global.php` where, relative to the
        // stale archive, the output (a) drops a disabled module's entry and (b)
        // lists a different member set in the generated ClassesScanner exclusion
        // regex. Only after normalizing that one regex line do the sides reconcile
        // — so the file must land in the regex group, not stay flagged. A third
        // file also ADDS an arguments entry: that is not a regex difference and
        // must stay flagged (an extra row replaces Magento's runtime reflection).
        let archive = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let write = |root: &Path, rel: &str, c: &str| {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, c).unwrap();
        };
        let file = |members: &str, entries: &[&str]| {
            let mut s = String::from(
                "<?php return array (\n  'arguments' => \n  array (\n    'Magento\\\\Setup\\\\Module\\\\Di\\\\Code\\\\Reader\\\\ClassesScanner' => \n    array (\n      'excludePatterns' => \n      array (\n",
            );
            s.push_str(&format!("        0 => '#^(?:{members})/Test#',\n"));
            s.push_str(&format!("        1 => '#^(?:{members})/tests#',\n"));
            s.push_str("      ),\n    ),\n");
            for e in entries {
                s.push_str(&format!("    '{e}' => NULL,\n"));
            }
            s.push_str("  ),\n);");
            s
        };
        write(archive.path(), "global.php", &file("/v/foo/module-a", &["Bad\\\\Mod\\\\X"]));
        write(output.path(), "global.php", &file("/v/foo/module-a|/v/foo/module-b", &[]));
        write(archive.path(), "added.php", &file("/v/foo/module-a", &["Bad\\\\Mod\\\\X"]));
        write(
            output.path(),
            "added.php",
            &file("/v/foo/module-a|/v/foo/module-b", &["New\\\\Enabled\\\\Class"]),
        );
        // Control: a genuine changed value (no scanner regex) must stay flagged.
        write(archive.path(), "other.php", "<?php return array (\n  'arguments' => \n  array (\n    'X' => \n    array (\n      '_v_' => 1,\n    ),\n  ),\n);");
        write(output.path(), "other.php", "<?php return array (\n  'arguments' => \n  array (\n    'X' => \n    array (\n      '_v_' => 2,\n    ),\n  ),\n);");

        let mut disabled = HashSet::new();
        disabled.insert("Bad_Mod".to_string());
        let ctx = ClassifyCtx {
            archive: archive.path(),
            output: output.path(),
            disabled_modules: &disabled,
            null_arguments: &[],
            runtime_arguments: &[],
            setup_area_config: no_blocked(),
            disabled_reachable: no_blocked(),
            disabled_types: no_blocked(),
            outside_scan: no_blocked(),
            outside_scan_files: no_blocked(),
            strict_ordering: false,
            forbid_runtime_fallback: false,
            primary_first_plugin_lists: None,
            case_insensitive_fs: false,
        };
        let r = report(&[], &[], &["added.php", "global.php", "other.php"]);
        let c = classify(&r, &ctx);
        let regex_groups: Vec<_> = c
            .known
            .iter()
            .filter(|g| g.kind == KnownKind::ClassScannerExcludeRegex)
            .collect();
        assert_eq!(regex_groups.len(), 1);
        assert_eq!(regex_groups[0].items, vec!["global.php"]);
        // The added entry and the genuine value change are NOT absorbed.
        assert_eq!(c.changed, vec!["added.php", "other.php"]);
    }
}
