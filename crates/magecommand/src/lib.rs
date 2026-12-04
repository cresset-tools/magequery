//! magecommand — the write-side companion to magequery.
//!
//! magequery reads (nouns: inspect a Magento entity); magecommand writes (acts
//! on the codebase). The grammar is `magecommand <group> <subcommand>` (two
//! tokens; see `docs/command-surface.md`). Built today: the `di` group —
//! `di compile` (generate generated/code + metadata), `di verify` (the archive
//! oracle every milestone is accepted against), `di watch`, `di digest`; the
//! `static` group; and the upgrade gates `db status`, `config status`, `theme
//! status`, `queue status` (see `status.rs`).

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};

pub mod static_deploy;
mod dev;
mod status;
mod style;
mod watch;

#[derive(Parser)]
#[command(
    name = "magecommand",
    version,
    about = "Act on a Magento 2 codebase: fast DI compilation.",
    arg_required_else_help = true
)]
struct Cli {
    /// Path to the Magento root (defaults to the current directory).
    #[arg(long, global = true, value_name = "PATH")]
    root: Option<PathBuf>,

    /// Machine-readable JSON output.
    #[arg(long, global = true)]
    json: bool,

    /// Color the human-readable reports: `auto` colors a terminal and CI job
    /// logs (GitLab, GitHub), and honors NO_COLOR. JSON is never colored.
    #[arg(long, global = true, value_enum, default_value_t, value_name = "WHEN")]
    color: style::ColorChoice,

    #[command(subcommand)]
    command: Command,
}

/// Top-level groups. The grammar is `magecommand <group> <subcommand>` — two
/// tokens, mirroring magequery's nouns (magequery reads a noun, magecommand
/// writes it). Bare `magecommand` and bare `magecommand <group>` print help
/// (`arg_required_else_help`). The `di`, `static` and status groups are built; the planned
/// groups (`static`, `i18n`, `make`, `module`/`mode`/…, `product`/…) are
/// documented in `docs/command-surface.md` but not yet wired.
#[derive(Subcommand)]
enum Command {
    /// DI compilation — reproduce `setup:di:compile` (generated/code + metadata).
    #[command(arg_required_else_help = true)]
    Di {
        #[command(subcommand)]
        command: DiCommand,
    },
    /// Static content — reproduce `setup:static-content:deploy` artifacts.
    #[command(name = "static", arg_required_else_help = true)]
    Static {
        #[command(subcommand)]
        command: StaticCommand,
    },
    /// Database — does `setup:upgrade` have schema or patches to apply?
    #[command(arg_required_else_help = true)]
    Db {
        #[command(subcommand)]
        command: DbCommand,
    },
    /// Deployment config — does `app:config:import` have work to do?
    #[command(arg_required_else_help = true)]
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Themes — does `setup:upgrade` have a theme to register?
    #[command(arg_required_else_help = true)]
    Theme {
        #[command(subcommand)]
        command: ThemeCommand,
    },
    /// Message queues — does `setup:upgrade` have a database queue to add?
    #[command(arg_required_else_help = true)]
    Queue {
        #[command(subcommand)]
        command: QueueCommand,
    },
    /// Development shortcuts — a fast `setup:upgrade`.
    #[command(arg_required_else_help = true)]
    Dev {
        #[command(subcommand)]
        command: DevCommand,
    },

    // Tooling meta-command: it describes the CLI itself rather than acting on a
    // Magento codebase, so it sits outside the groups and is hidden from help
    // (still `--help`-discoverable and tab-completable), like magequery's.
    /// Print the agent skill (SKILL.md) to stdout, for `.claude/skills/`.
    #[command(hide = true)]
    Skill,
}

#[derive(Subcommand)]
enum DbCommand {
    /// Whether the database needs `setup:upgrade`: a native `bin/magento
    /// setup:db:status`. Exits 0 when up to date, 2 when an upgrade is
    /// required, 1 on error.
    ///
    /// For an integration-test install, point it at the sandbox:
    /// `--config-dir dev/tests/integration/tmp/sandbox-<hash>/etc
    /// --extra-app-code dev/tests/integration/_files`.
    Status(DbStatusArgs),
}

/// `db status`'s options. Public so magequery's deprecated `db status` takes
/// exactly the same ones.
#[derive(clap::Args, Clone, Default)]
pub struct DbStatusArgs {
    /// Read env.php, config.php and the primary db_schema.xml from this
    /// directory instead of app/etc (Magento's config directory, which an
    /// integration-test sandbox moves to `<sandbox>/etc`). Relative to the
    /// root.
    #[arg(long, value_name = "DIR")]
    config_dir: Option<PathBuf>,
    #[command(flatten)]
    modules: ModuleArgs,
}

/// `magecommand db status`: prints the report (or JSON) and returns the exit
/// code, `bin/magento setup:db:status`'s: 0 up to date, 2 upgrade required. An
/// error such as a store with no install date is `Err` (exit 1).
pub fn db_status(root: &Path, args: &DbStatusArgs, json: bool) -> anyhow::Result<u8> {
    let mut opts = args.modules.options(root)?;
    if let Some(dir) = &args.config_dir {
        let dir = if dir.is_absolute() { dir.clone() } else { root.join(dir) };
        anyhow::ensure!(dir.is_dir(), "--config-dir: no such directory: {}", dir.display());
        opts.config_dir = Some(dir);
    }
    status::db(root, &opts, json)
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// Whether `app:config:import` has work to do, as `bin/magento
    /// app:config:status` decides it. Exits 2 when an import is needed.
    Status,
}

#[derive(Subcommand)]
enum ThemeCommand {
    /// Whether a theme is not registered yet: a native Mage-OS
    /// `theme:registration:status`. Exits 2 when one is missing.
    Status,
}

#[derive(Subcommand)]
enum DevCommand {
    /// `bin/magento setup:upgrade` for development, natively: writes app/etc
    /// config.php, cleans caches and generated files, and does the core
    /// recurring setup work. PHP runs only for PHP code: the recurring scripts
    /// it cannot do natively (third-party ones), or the whole setup:upgrade for a
    /// schema change, patch or config import. Without PHP it reports that work
    /// and exits 2. Refuses production mode.
    Upgrade {
        /// Leave generated/ and pub/static alone, as `setup:upgrade --keep-generated`.
        #[arg(long)]
        keep_generated: bool,
        /// The command that runs PHP, split on whitespace (also
        /// MAGECOMMAND_PHP_COMMAND). Default: `bougie run -- php` in a bougie
        /// project, else `php` from PATH.
        #[arg(long, value_name = "CMD")]
        php_command: Option<String>,
        /// Always run the whole setup:upgrade in PHP.
        #[arg(long)]
        full: bool,
        /// Print how long each step took, why PHP ran, and which lines of
        /// PHP's output its time went to (also when MAGECOMMAND_PROFILE is
        /// set). With --json, a `timings` object.
        #[arg(long)]
        timings: bool,
    },
}

#[derive(Subcommand)]
enum QueueCommand {
    /// Whether a database queue is missing: the MysqlMq part of Mage-OS's
    /// `queue:config:status`, plus the AMQP topology fingerprint. Exits 2 when
    /// a queue is missing.
    Status,
}

/// `--symlink` strategies.
#[derive(Clone, Copy, Debug, clap::ValueEnum)]
enum SymlinkMode {
    /// Each byte-identical asset becomes a relative symlink to its source.
    File,
    /// Each package directory identical to one already deployed (the same
    /// module across locales and sibling themes) becomes a relative symlink to
    /// that first copy, inside `pub/static`.
    Dir,
}

/// `magecommand static <subcommand>` — the static-content group. Only the
/// LESS pipeline is built today; JS/requirejs come later.
#[derive(Subcommand)]
enum StaticCommand {
    /// Assemble and compile a theme's LESS entry points (pure Rust — no PHP,
    /// no node; theme fallback + `//@magento_import` + `Vendor_Module::`
    /// resolution handled by the orchestration layer).
    Less {
        /// Theme id, e.g. `Magento/luma` (or `frontend/Magento/luma`).
        #[arg(long, value_name = "VENDOR/NAME", required_unless_present = "file")]
        theme: Option<String>,
        /// Area of the theme (`frontend` or `adminhtml`).
        #[arg(long, default_value = "frontend",
              value_parser = ["frontend", "adminhtml"])]
        area: String,
        /// Locale for the `pub/static` placement.
        #[arg(long, default_value = "en_US")]
        locale: String,
        /// Entry point(s) to compile (`styles-m`, `styles`, or a logical
        /// path like `mage/gallery/gallery`). Default: every entry the theme
        /// chain itself provides (its top-level `web/css/*` files — blank's
        /// `styles-m`/`styles-l`/`print`/`email` set, backend's
        /// `styles`/`styles-old`).
        #[arg(long, value_name = "NAME")]
        entry: Vec<String>,
        /// Compile ONE materialized `.less` file instead of a theme's entry
        /// points — the per-file mode the Magento bridge adapter shells out
        /// to. Relative imports resolve from the file's directory (the
        /// `//@magento_import`/module-notation expansion is assumed already
        /// materialized, as in `var/view_preprocessed`). Prints the CSS to
        /// stdout unless `--out` is given.
        #[arg(long, value_name = "PATH",
              conflicts_with_all = ["theme", "area", "entry", "locale", "skip_broken_modules"])]
        file: Option<PathBuf>,
        /// Write compiled CSS under this directory instead of `pub/static`
        /// (with `--file`: as `<stem>.css`).
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// Print the compiled CSS to stdout (no writes). Theme mode needs
        /// exactly one --entry; the default with `--file`.
        #[arg(long, conflicts_with = "out")]
        stdout: bool,
        /// Compress the output CSS (`Less_Parser` `compress=true` — what
        /// Magento's PHP adapter sets outside developer mode).
        #[arg(long)]
        compress: bool,
        /// Drop a broken module's LESS partial and re-splice instead of
        /// failing the entry point (default: fail loudly naming the module).
        #[arg(long)]
        skip_broken_modules: bool,
    },
    /// Emit a theme's requirejs deploy artifacts (pure Rust — no PHP, no
    /// node): `requirejs-config.js` (textual IIFE concatenation in collector
    /// order — lib → module contexts in load order → theme layers
    /// ancestor-first), `requirejs-min-resolver.js` (the fixed template with
    /// the `dev/js/minify_exclude` condition), and `mage/requirejs/mixins.js`
    /// (a verbatim copy of the lib source).
    Requirejs {
        /// Theme id, e.g. `Magento/luma` (or `frontend/Magento/luma`).
        #[arg(long, value_name = "VENDOR/NAME")]
        theme: String,
        /// Area of the theme (`frontend` or `adminhtml`).
        #[arg(long, default_value = "frontend",
              value_parser = ["frontend", "adminhtml"])]
        area: String,
        /// Locale for the `pub/static` placement.
        #[arg(long, default_value = "en_US")]
        locale: String,
        /// Write the artifacts under this directory instead of `pub/static`,
        /// at their deployed relative paths (`<DIR>/requirejs-config.js`,
        /// `<DIR>/requirejs-min-resolver.js`,
        /// `<DIR>/mage/requirejs/mixins.js`).
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// Print ONLY the assembled `requirejs-config.js` to stdout (no
        /// writes; the two sibling artifacts are not emitted — backward
        /// compatible with the config-only behavior). Mutually exclusive
        /// with the global `--json` (which claims stdout for the
        /// source-list document).
        #[arg(long, conflicts_with = "out")]
        stdout: bool,
    },
    /// Generate a theme's `js/bundle/bundle<N>.js` files (SCD JS bundling,
    /// pure Rust): resolves the deployed package's js/html view from the
    /// SOURCE tree (theme fallback + module/i18n layers + the generated
    /// requirejs artifacts), applies the theme `view.xml` excludes and the
    /// `.min`-sibling rule, and splits into `bundle_size`-capped RequireJS
    /// config maps — byte-faithful to a real deploy (see `--order`).
    Bundle {
        /// Theme id, e.g. `Magento/luma` (or `frontend/Magento/luma`).
        /// Repeatable: themes are processed in the given order with the
        /// deploy's shared `.min`-sibling cache, exactly like one
        /// multi-theme `setup:static-content:deploy` run.
        #[arg(long, value_name = "VENDOR/NAME", required = true)]
        theme: Vec<String>,
        /// Area of the theme(s) (`frontend` or `adminhtml`).
        #[arg(long, default_value = "frontend",
              value_parser = ["frontend", "adminhtml"])]
        area: String,
        /// Locale of the package.
        #[arg(long, default_value = "en_US")]
        locale: String,
        /// Write bundles under this directory (as
        /// `<DIR>/<Vendor>/<name>/js/bundle/bundle<N>.js`) instead of
        /// `pub/static/<area>/<theme>/<locale>/js/bundle`.
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// In-bundle ordering: `probe` reproduces the output filesystem's
        /// readdir order (what PHP's `GLOB_NOSORT` glob over the deployed
        /// tree yields — byte-faithful on hash-ordered filesystems like
        /// ext4); `sorted` is portable lexicographic order.
        #[arg(long, value_name = "probe|sorted", default_value = "probe")]
        order: String,
        /// Scratch directory for `--order probe` (must be on the same
        /// filesystem the deploy would write to). Default: the output base
        /// directory.
        #[arg(long, value_name = "DIR")]
        probe_dir: Option<PathBuf>,
    },
    /// Deploy a theme's FULL static-file package (everything a real
    /// `setup:static-content:deploy` writes, quick strategy): the plain-copy
    /// engine over the source collectors (lib/module/theme layers + i18n
    /// overlays), LESS-compiled css (compressed — the default/production-mode
    /// output) with the VariableNotation/ModuleNotation css processors, the
    /// requirejs artifacts, `js-translation.json`, the js bundles and
    /// `sri-hashes.json` — byte-faithful to a real deploy.
    Files {
        /// Theme id, e.g. `Magento/luma` (or `frontend/Magento/luma`).
        /// Repeatable: themes are processed in the given order with the
        /// deploy's shared `.min`-sibling bundle cache, like one multi-theme
        /// `setup:static-content:deploy` run.
        #[arg(long, value_name = "VENDOR/NAME", required = true)]
        theme: Vec<String>,
        /// Area of the theme(s) (`frontend` or `adminhtml`).
        #[arg(long, default_value = "frontend",
              value_parser = ["frontend", "adminhtml"])]
        area: String,
        /// Locale of the package. The `js-translation.json` dictionary merges
        /// modules, then LANGUAGE packs, then the theme chain — as
        /// `Translate::loadData` does — so every locale is byte-faithful.
        #[arg(long, default_value = "en_US")]
        locale: String,
        /// Write the packages under this static root (as
        /// `<DIR>/<area>/<Vendor>/<name>/<locale>/…`) instead of
        /// `pub/static`.
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// Bundle ordering: `probe` reproduces the output filesystem's readdir
        /// order (byte-faithful on hash-ordered filesystems like ext4).
        /// `sorted` is a portable, filesystem-independent DETERMINISM aid, not
        /// a faithful reproduction: because `.min`-sibling exclusion is
        /// readdir-order-dependent, sorting changes which files are bundled
        /// (e.g. it wrongly bundles PageBuilder libs a real deploy excludes),
        /// so its output matches no real deploy — use it only to compare two
        /// magecommand runs. (Package deployment order itself follows the
        /// SOURCE tree's readdir order — no probe involved.)
        #[arg(long, value_name = "probe|sorted", default_value = "probe")]
        order: String,
        /// Scratch directory for `--order probe` (must be on the same
        /// filesystem the deploy would write to). Default: the output base
        /// directory.
        #[arg(long, value_name = "DIR")]
        probe_dir: Option<PathBuf>,
        /// Write `<static root>/deployed_version.txt` with this exact value
        /// (the deploy's `--content-version`). Omitted = no file: the real
        /// value is a per-run timestamp, and inventing one here would only
        /// masquerade as a run that never happened.
        #[arg(long, value_name = "VERSION")]
        deployed_version: Option<String>,
        /// Deploy js/css minified (`x.js` → `x.min.js`). `auto` follows the
        /// store: `dev/js/minify_files` / `dev/css/minify_files` from
        /// config.xml, config.php, env.php and `CONFIG__*` (never the
        /// database), off in developer mode. `off` never minifies; `js`,
        /// `css` or `js,css` minifies those types regardless — use it when
        /// the flags are set only in the admin.
        #[arg(long, value_name = "auto|off|js,css", default_value = "auto")]
        minify: static_deploy::minification::MinifyRequest,
        /// Compile LESS uncompressed (developer-mode output) instead of the
        /// default/production-mode compressed css.
        #[arg(long)]
        no_compress: bool,
    },
    /// Reproduce `setup:static-content:deploy` over a MATRIX of themes ×
    /// locales × areas, fanning the independent package builds out across
    /// rayon. Positional locales are the default set; a `--theme id:loc,loc`
    /// overrides that theme's locales; a child `--theme` also deploys its
    /// parent (Magento's quick strategy; `--no-parent` opts out); no `--theme`
    /// deploys every registered theme; `--area` restricts areas (default:
    /// all). Everything a real quick-strategy deploy writes, byte-faithful
    /// (incl. a correct per-locale `js-translation.json`) plus one run-scoped
    /// `deployed_version.txt`. The `.min`-sibling bundle cache is scoped per
    /// `(area, locale)` group, so a multi-area/multi-locale run equals N
    /// separate `bin/magento` deploys — not one combined invocation (which
    /// shares a single cache across the whole run); see `--order`.
    Deploy {
        /// Default locale set (repeatable positional), e.g. `en_US fr_FR`.
        /// Empty is an error — pass at least one.
        #[arg(value_name = "LOCALE")]
        locales: Vec<String>,
        /// Theme to deploy, optionally with a per-theme locale override
        /// appended as `:loc1,loc2` (`Magento/luma:de_DE,fr_FR`). Repeatable.
        /// A bare id inherits the default locales. Omit ALL `--theme` flags to
        /// deploy every registered physical theme (Magento's default set).
        #[arg(long, value_name = "VENDOR/NAME[:loc,loc]")]
        theme: Vec<String>,
        /// Restrict to these areas (comma-separated `frontend,adminhtml`).
        /// A theme only deploys in the area it belongs to. Default: all.
        #[arg(long, value_name = "frontend,adminhtml", value_delimiter = ',')]
        area: Vec<String>,
        /// Write the packages under this static root instead of `pub/static`.
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// Bundle ordering. `probe` = deployed-tree readdir order, byte-
        /// faithful on hash-ordered filesystems. `sorted` = portable
        /// lexicographic, each `.min` file before its plain sibling — the same
        /// on every machine, and a library shipped with its minified twin is
        /// bundled once, minified. The `.min`-sibling exclusion depends on
        /// readdir order, so it matches a real deploy only where that deploy
        /// also listed the `.min` files first. Default: `probe`.
        #[arg(long, value_name = "probe|sorted", default_value = "probe")]
        order: String,
        /// Do NOT auto-deploy a `--theme`'s parent theme(s) (Magento's
        /// `--no-parent`). By default a child theme pulls in its ancestors, as
        /// a real quick-strategy deploy does.
        #[arg(long)]
        no_parent: bool,
        /// Scratch directory for `--order probe` (same filesystem as `--out`).
        #[arg(long, value_name = "DIR")]
        probe_dir: Option<PathBuf>,
        /// Write ONE `<static root>/deployed_version.txt` with this exact
        /// value (the deploy's `--content-version`). Omitted = no file: the
        /// real value is a per-run timestamp and inventing one would only
        /// masquerade as a run that never happened.
        #[arg(long, value_name = "VERSION")]
        deployed_version: Option<String>,
        /// Cap the rayon fan-out to N threads (`1` = forced serial, the
        /// determinism baseline). Default: the rayon default (num CPUs).
        #[arg(long, value_name = "N")]
        jobs: Option<usize>,
        /// Compile LESS uncompressed (developer-mode) instead of the default
        /// production-mode compressed css.
        #[arg(long)]
        no_compress: bool,
        /// Skip LESS compilation — emit no css for `.less` entries (plain css,
        /// incl. a Hyvä theme's pre-built Tailwind `styles.css`, still copies).
        /// Magento's `--no-less`.
        #[arg(long)]
        no_less: bool,
        /// Skip `js/bundle/bundle<N>.js` generation. Magento's `--no-js-bundle`
        /// (Hyvä doesn't use RequireJS bundles).
        #[arg(long)]
        no_js_bundle: bool,
        /// Deploy js/css minified (`x.js` → `x.min.js`). `auto` follows the
        /// store: `dev/js/minify_files` / `dev/css/minify_files` from
        /// config.xml, config.php, env.php and `CONFIG__*` (never the
        /// database), off in developer mode. `off` never minifies; `js`,
        /// `css` or `js,css` minifies those types regardless — use it when
        /// the flags are set only in the admin.
        #[arg(long, value_name = "auto|off|js,css", default_value = "auto")]
        minify: static_deploy::minification::MinifyRequest,
        /// Accepted for parity with Magento's `--no-html-minify`; a no-op here
        /// (magecommand byte-copies `.html` and never minifies it).
        #[arg(long)]
        no_html_minify: bool,
        /// Write symlinks instead of copies. `file`: each byte-identical asset
        /// becomes a RELATIVE symlink to its vendor/app/lib source (the source
        /// tree must ship alongside `pub/static`; derived files stay real).
        /// `dir`: each package directory identical to one already deployed —
        /// the same module across locales and sibling themes — becomes a
        /// relative symlink to that first copy (self-contained in
        /// `pub/static`; far fewer files written). Either way the web server
        /// must follow symlinks. Omit for a plain byte copy.
        #[arg(long, value_name = "file|dir", value_enum)]
        symlink: Option<SymlinkMode>,
        /// Print per-entry LESS compiler diagnostics ("extend has no matches",
        /// complex-selector notes) and any un-compilable entry that was skipped.
        /// Off by default: a real `setup:static-content:deploy` prints none of
        /// these to the console (they only reach var/log), so silence is the
        /// parity default.
        #[arg(long, short = 'v')]
        verbose: bool,
    },
    /// Minify ONE CSS or JS file (the `.min.*` building block of the future
    /// `static deploy`). Deliberately NOT byte-parity with Magento's
    /// cssmin/JShrink — semantic equivalence via lightningcss (CSS,
    /// serialization-only: no rule merging, no downleveling) and oxc (JS,
    /// ES5 output floor, AMD-safe). Errors exit non-zero on stderr.
    Minify {
        /// The CSS file to minify.
        #[arg(long, value_name = "FILE", required_unless_present = "js",
              conflicts_with = "js")]
        css: Option<PathBuf>,
        /// The JS file to minify.
        #[arg(long, value_name = "FILE")]
        js: Option<PathBuf>,
        /// Write the minified output to this exact path (default: the
        /// `.min.*` sibling of the input, Magento's `addMinifiedSign`).
        #[arg(long, value_name = "FILE", conflicts_with = "stdout")]
        out: Option<PathBuf>,
        /// Print ONLY the minified content to stdout (no writes).
        #[arg(long)]
        stdout: bool,
    },
    /// Semantic CSS diff (plan §7.7): compare a golden `.css` (real SCD
    /// output) against ours, normalizing only non-semantic formatting
    /// (whitespace, hex case/shorthand, leading zeros, comments) —
    /// order-preserving; every remaining difference is a real residual.
    Cssdiff {
        /// The golden CSS (the expected side, e.g. real SCD output).
        expected: PathBuf,
        /// Our CSS (the actual side).
        actual: PathBuf,
        /// Print at most N findings (0 = all).
        #[arg(long, default_value_t = 40, value_name = "N")]
        limit: usize,
    },
    /// Verify a deployed static tree against a real
    /// `setup:static-content:deploy` reference — the oracle harness for the
    /// static half (what `di verify` is for the DI half). Deploy with
    /// `--out <DIR>` first, then point `--reference` at the real `pub/static`.
    /// Differences are grouped by the deploy's own units — the
    /// `<area>/<Vendor>/<theme>/<locale>` packages and the area-level
    /// artifacts — because a whole-theme divergence names its bug while a flat
    /// file list does not. `deployed_version.txt` is skipped: its value is a
    /// per-run timestamp.
    Verify {
        /// The real-deploy reference static root (e.g. a store's `pub/static`).
        #[arg(long, value_name = "DIR")]
        reference: PathBuf,
        /// The static root to check (what `static deploy --out` wrote).
        #[arg(long, value_name = "DIR")]
        output: PathBuf,
        /// Exit non-zero unless the trees match.
        #[arg(long)]
        fail_on_diff: bool,
        /// Require byte-exact css: count files that differ only in
        /// non-semantic formatting as `changed` rather than `equivalent`.
        #[arg(long, alias = "strict")]
        byte_exact_css: bool,
        /// Require FULL coverage: a package the reference has and the output
        /// does not counts as missing. Default is to verify only the packages
        /// the output actually contains, so checking a one-theme deploy
        /// against a whole `pub/static` reports that theme, not every other.
        #[arg(long)]
        all: bool,
        /// How many paths to list per bucket (text output).
        #[arg(long, default_value_t = 10, value_name = "N")]
        sample: usize,
    },
}

/// `magecommand di <subcommand>` — the DI-compile group. `compile` generates,
/// `verify` diffs against an archived ground truth, `watch` is the long-running
/// server, `digest` fingerprints the inputs.
#[derive(Subcommand)]
enum DiCommand {
    /// Compile DI configuration and generated code.
    Compile {
        /// Report what would be generated without writing anything.
        #[arg(long)]
        dry_run: bool,
        /// Overwrite existing generated files.
        #[arg(long)]
        force: bool,
        /// Skip the compile entirely when no compile input changed since the
        /// last run (a stat-fingerprint of the input tree), and neither did the
        /// settings (`--fused`, `--target-*`, `--area-config`, as resolved). On
        /// any change, does a normal full compile. The fast path for a tight edit-compile loop.
        #[arg(long)]
        incremental: bool,
        /// Fail (exit 1) on a result Magento's own compile accepts but that
        /// breaks the store at runtime, for a CI gate. `lost-arguments`: types
        /// whose di.xml arguments the compiled config leaves out. The tree is
        /// still written. Comma-separated or repeated.
        #[arg(
            long,
            value_name = "KIND",
            value_delimiter = ',',
            value_parser = clap::builder::TypedValueParser::map(clap::builder::PossibleValuesParser::new(
                magecommand_engine::build::FailOn::names()
            ), |s| s.parse::<magecommand_engine::build::FailOn>().expect("a listed name")),
        )]
        fail_on: Vec<magecommand_engine::build::FailOn>,
        #[command(flatten)]
        settings: CompileSettings,
        #[command(flatten)]
        modules: ModuleArgs,
    },
    /// Long-running compile server: build once, then keep the parsed index in
    /// memory and recompile on file changes, writing only the delta. The fast
    /// edit loop (kills the re-scan and the full re-write on each change).
    Watch {
        /// Recompile once after the first change, then exit (for testing).
        #[arg(long)]
        once: bool,
    },
    /// Verify a generated tree against an archived ground truth
    /// (`generated/_code`, `generated/_metadata`).
    Verify {
        /// The archived ground-truth directory.
        #[arg(long, value_name = "DIR")]
        archive: PathBuf,
        /// The generated output directory to check.
        #[arg(long, value_name = "DIR")]
        output: PathBuf,
        /// Exit non-zero unless the trees are identical.
        #[arg(long)]
        fail_on_diff: bool,
        /// How many paths to list per difference bucket (text output).
        #[arg(long, default_value_t = 10, value_name = "N")]
        sample: usize,
        /// Don't recognize or explain known/expected differences; list every
        /// divergence as a raw bucket (the pre-classification behavior).
        #[arg(long)]
        no_explain: bool,
        /// Require exact bytes: count interceptors that differ only in method
        /// order as `changed`. By default such files (behaviorally identical;
        /// PHP 8.4 vs 8.5 reflection order) are reported as `reordered`.
        #[arg(long)]
        strict_ordering: bool,
        /// Fail on every class the output leaves to runtime reflection (no
        /// `arguments` entry where the archive has one), even one whose di.xml
        /// configures nothing and so builds correctly. By default those are a
        /// warning.
        #[arg(long)]
        strict_fallback: bool,
        /// Diagnostic: for one changed metadata file (relative path, e.g.
        /// `frontend.php`), apply the classifier normalizations (strip
        /// disabled-module entries, canonicalize the ClassesScanner regex) to both
        /// sides and print the first genuine divergence with context. Pinpoints why
        /// a lone file stays unexplained.
        #[arg(long, value_name = "FILE")]
        show_residual: Option<PathBuf>,
    },
    /// Print a digest of the compile inputs and settings — a content-addressed
    /// key for the generated output. Since the compile is a pure function of the
    /// source tree and its settings, an unchanged digest means the last compile
    /// is still valid: use it as a CI cache key for `generated/` (see
    /// docs/incremental-compile.md). Pass the settings flags `di compile` gets.
    Digest {
        /// Fingerprint by mtime+size instead of file contents — fast, but mtime
        /// is unreliable after a fresh `git checkout`, so this matches the local
        /// `--incremental` short-circuit and is NOT a portable CI key.
        #[arg(long)]
        stat: bool,
        /// The settings the compile runs with: the same output needs the same.
        #[command(flatten)]
        settings: CompileSettings,
        #[command(flatten)]
        modules: ModuleArgs,
    },
}

/// What the output depends on besides the input tree: `di compile` builds
/// with these, and `di digest` folds them into its key.
#[derive(clap::Args, Clone, Default)]
struct CompileSettings {
    /// Emit fused interceptors (inlined plugin chains) instead of stock
    /// runtime-dispatch ones — creatuity's technique. Global-only classes
    /// only for now; multi-area classes still emit stock interceptors.
    #[arg(long)]
    pub fused: bool,
    /// The PHP version the store runs (`8.4`, `8.3.12`). Mage-OS's
    /// lazy-ghost pass writes its `lazyTypes` section only on PHP 8.4+, so
    /// the output depends on the PHP `setup:di:compile` would run on.
    /// Defaults to composer.json's `config.platform.php`, else 8.4+.
    #[arg(long, value_name = "VERSION")]
    pub target_php: Option<String>,
    /// The platform the store runs, instead of reading it off the
    /// checkout's `setup/`. One name per lazy-ghost pass, not an exact
    /// version: `magento-2.4.9` (no pass), `mageos-3.0` (3.0–3.2, the
    /// `nonLazyTypes` deny-list), `mageos-3.3` (3.3–3.x, the `lazyTypes`
    /// allow-list), `mageos-4.0` (4.0+). It selects that pass and the
    /// default `--area-config`.
    #[arg(
        long,
        value_name = "PLATFORM",
        value_parser = clap::builder::TypedValueParser::map(clap::builder::PossibleValuesParser::new(
            magecommand_engine::lazytypes::Platform::names()
        ), |s| s.parse::<magecommand_engine::lazytypes::Platform>().expect("a listed name")),
    )]
    pub target_platform: Option<magecommand_engine::lazytypes::Platform>,
    /// How the area files are laid out: `full` writes every area whole;
    /// `diff` writes `global` whole and every other area as what differs
    /// from it, which a Mage-OS 4.0+ runtime merges back (less OPcache
    /// memory and disk, a little more work per request). Defaults to what
    /// the platform's own compiler writes: `diff` on 4.0+, else `full`.
    /// `diff` is refused for a platform whose runtime cannot read it.
    #[arg(
        long,
        value_name = "LAYOUT",
        value_parser = clap::builder::TypedValueParser::map(clap::builder::PossibleValuesParser::new(
            magecommand_engine::arealayout::AreaLayout::names()
        ), |s| s.parse::<magecommand_engine::arealayout::AreaLayout>().expect("a listed name")),
    )]
    pub area_config: Option<magecommand_engine::arealayout::AreaLayout>,
}

impl CompileSettings {
    fn target(&self) -> magecommand_engine::lazytypes::Target<'_> {
        magecommand_engine::lazytypes::Target {
            php: self.target_php.as_deref(),
            platform: self.target_platform,
            area_layout: self.area_config,
        }
    }
}

/// Refuse `--area-config diff` for a platform whose runtime cannot read it.
fn check_area_layout(root: &std::path::Path, target: &magecommand_engine::lazytypes::Target) -> anyhow::Result<()> {
    if magecommand_engine::arealayout::AreaLayout::resolve(root, target).is_none() {
        anyhow::bail!(
            "--area-config diff: this platform's runtime cannot read area files written as \
differences from global (Mage-OS 4.0+ only; it would drop global's configuration). \
Pass --target-platform mageos-4.0 if the store runs 4.0, or drop the flag."
        );
    }
    Ok(())
}

/// Which modules a compile sees, for a root that was never installed.
#[derive(clap::Args, Clone, Default)]
pub(crate) struct ModuleArgs {
    /// Ignore app/etc/config.php (it may not exist) and enable every module on
    /// disk, in the order Magento's installer would write them. For a root that
    /// is never installed itself, such as the one integration tests run from.
    #[arg(long)]
    all_modules: bool,
    /// A directory laid out like app/code (`<Vendor>/<Module>/etc/module.xml`).
    /// Its modules are compiled as if deployed under app/code, without copying
    /// them there. Repeatable. For integration tests:
    /// `--extra-app-code dev/tests/integration/_files`.
    #[arg(long, value_name = "DIR")]
    extra_app_code: Vec<PathBuf>,
}

impl ModuleArgs {
    fn options(&self, root: &std::path::Path) -> anyhow::Result<magequery_core::OpenOptions> {
        let mut opts = magequery_core::OpenOptions::default();
        opts.all_modules = self.all_modules;
        for dir in &self.extra_app_code {
            let dir = if dir.is_absolute() { dir.clone() } else { root.join(dir) };
            anyhow::ensure!(dir.is_dir(), "--extra-app-code: no such directory: {}", dir.display());
            opts.extra_app_code.push(dir);
        }
        Ok(opts)
    }

    fn open(&self, root: &std::path::Path) -> anyhow::Result<magequery_core::Magento> {
        let opts = self.options(root)?;
        let hint = if self.all_modules || root.join("app/etc/config.php").is_file() {
            ""
        } else {
            " (no app/etc/config.php; pass --all-modules to compile every module on disk)"
        };
        let magento = magequery_core::Magento::open_with_options(root, &opts)
            .with_context(|| format!("not a Magento root: {}{hint}", root.display()))?;
        refuse_duplicate_modules(&magento)?;
        Ok(magento)
    }
}

/// Magento won't boot with a module name registered twice (`ComponentRegistrar`
/// throws), so neither would its own compiler. Output built from one of the two
/// copies would describe a store that can't run.
fn refuse_duplicate_modules(magento: &magequery_core::Magento) -> anyhow::Result<()> {
    let duplicates = &magento.module_check().duplicates;
    if duplicates.is_empty() {
        return Ok(());
    }
    let list: Vec<String> = duplicates
        .iter()
        .map(|d| format!("  {}\n    {}\n    {}", d.name, d.kept.display(), d.ignored.display()))
        .collect();
    anyhow::bail!(
        "{} module(s) defined in two directories; Magento refuses to register a module twice, \
so the store won't boot. Remove one copy of each:\n{}",
        duplicates.len(),
        list.join("\n")
    )
}

/// The whole `magecommand` CLI. Lives in this lib crate; the actual `[[bin]]`
/// is a shim in the `magequery` package, so both binaries ship from the one
/// dist app (single `magequery-v<version>` release tag) without two workspace
/// packages racing to produce a `magecommand` artifact.
pub fn cli_main() -> anyhow::Result<ExitCode> {
    // Restore the default SIGPIPE disposition: piping into `head`/`less` and
    // quitting early should terminate us cleanly like any Unix tool. Rust
    // otherwise ignores SIGPIPE, turning a closed reader into a write error
    // that `println!` unwraps into a panic. (Same fix as magequery's main.)
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }

    // Help is printed during parsing, so clap's colors follow `--color` read ahead.
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let matches = Cli::command()
        .styles(style::HELP)
        .color(style::clap_color(style::choice_from_args(&args)))
        .get_matches_from(args);
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    style::init(cli.color);

    // Dispatched before anything touches a Magento root: the skill describes the
    // binary, not a codebase, so it works from any directory.
    if matches!(cli.command, Command::Skill) {
        // The canonical SKILL.md is embedded so it always matches this binary's
        // command surface; `magecommand skill > .claude/skills/magecommand/SKILL.md`.
        print!("{}", include_str!("../../../assets/skill/magecommand/SKILL.md"));
        return Ok(ExitCode::SUCCESS);
    }

    match cli.command {
        Command::Skill => unreachable!("handled above"),
        Command::Db { command: DbCommand::Status(args) } => {
            let root = cli.root.clone().unwrap_or_else(|| PathBuf::from("."));
            db_status(&root, &args, cli.json).map(ExitCode::from)
        }
        Command::Config { command: ConfigCommand::Status } => status::config(cli.root, cli.json),
        Command::Theme { command: ThemeCommand::Status } => status::theme(cli.root, cli.json),
        Command::Queue { command: QueueCommand::Status } => status::queue(cli.root, cli.json),
        Command::Dev { command: DevCommand::Upgrade { keep_generated, php_command, full, timings } } => {
            let timings = timings || std::env::var_os("MAGECOMMAND_PROFILE").is_some();
            dev::upgrade(cli.root, cli.json, &dev::Options { keep_generated, php_command, full, timings })
        }
        Command::Di { command } => match command {
            DiCommand::Compile {
                dry_run,
                force,
                incremental,
                ref fail_on,
                ref settings,
                ref modules,
            } => compile(
                cli.root,
                cli.json,
                dry_run,
                force,
                incremental,
                fail_on,
                settings.fused,
                settings.target(),
                modules,
            ),
            DiCommand::Digest { stat, ref settings, ref modules } => digest(cli.root, stat, settings, modules),
            DiCommand::Watch { once } => watch::watch(cli.root, cli.json, once),
            DiCommand::Verify {
                ref archive,
                ref output,
                fail_on_diff,
                sample,
                no_explain,
                strict_ordering,
                strict_fallback,
                ref show_residual,
            } => compare(
                cli.root,
                archive,
                output,
                cli.json,
                fail_on_diff,
                sample,
                no_explain,
                strict_ordering,
                strict_fallback,
                show_residual.as_deref(),
            ),
        },
        Command::Static { command } => match command {
            StaticCommand::Less {
                ref theme,
                ref area,
                ref locale,
                ref entry,
                ref file,
                ref out,
                stdout,
                compress,
                skip_broken_modules,
            } => match file {
                Some(f) => static_less_file(f, out.as_deref(), compress),
                None => static_less(
                    cli.root,
                    theme.as_deref().expect("clap: --theme required without --file"),
                    area,
                    locale,
                    entry,
                    out.as_deref(),
                    stdout,
                    compress,
                    skip_broken_modules,
                ),
            },
            StaticCommand::Requirejs { ref theme, ref area, ref locale, ref out, stdout } => {
                static_requirejs(cli.root, theme, area, locale, out.as_deref(), stdout, cli.json)
            }
            StaticCommand::Bundle {
                ref theme,
                ref area,
                ref locale,
                ref out,
                ref order,
                ref probe_dir,
            } => static_bundle(
                cli.root,
                theme,
                area,
                locale,
                out.as_deref(),
                order,
                probe_dir.as_deref(),
                cli.json,
            ),
            StaticCommand::Files {
                ref theme,
                ref area,
                ref locale,
                ref out,
                ref order,
                ref probe_dir,
                ref deployed_version,
                minify,
                no_compress,
            } => static_files(
                cli.root,
                theme,
                area,
                locale,
                out.as_deref(),
                order,
                probe_dir.as_deref(),
                deployed_version.as_deref(),
                minify,
                no_compress,
                cli.json,
            ),
            StaticCommand::Deploy {
                ref locales,
                ref theme,
                ref area,
                ref out,
                ref order,
                no_parent,
                ref probe_dir,
                ref deployed_version,
                jobs,
                no_compress,
                no_less,
                no_js_bundle,
                minify,
                no_html_minify,
                symlink,
                verbose,
            } => static_deploy(
                cli.root,
                locales,
                theme,
                area,
                out.as_deref(),
                order,
                no_parent,
                probe_dir.as_deref(),
                deployed_version.as_deref(),
                jobs,
                no_compress,
                no_less,
                no_js_bundle,
                minify,
                no_html_minify,
                symlink,
                verbose,
                cli.json,
            ),
            StaticCommand::Minify { ref css, ref js, ref out, stdout } => {
                static_minify(css.as_deref(), js.as_deref(), out.as_deref(), stdout)
            }
            StaticCommand::Cssdiff { ref expected, ref actual, limit } => {
                static_cssdiff(expected, actual, limit, cli.json)
            }
            StaticCommand::Verify {
                ref reference,
                ref output,
                fail_on_diff,
                byte_exact_css,
                all,
                sample,
            } => static_verify(reference, output, fail_on_diff, byte_exact_css, all, sample, cli.json),
        },
    }
}

/// `magecommand static verify` — diff a deployed tree against a real-deploy
/// reference and render the result. Exit code is success unless
/// `--fail-on-diff` and the trees differ, so the command is usable both as a
/// report and as a CI gate.
#[allow(clippy::too_many_arguments)]
fn static_verify(
    reference: &Path,
    output: &Path,
    fail_on_diff: bool,
    byte_exact_css: bool,
    all: bool,
    sample: usize,
    json: bool,
) -> anyhow::Result<ExitCode> {
    use static_deploy::verify as sv;

    let report = match sv::verify(reference, output, byte_exact_css, all) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{} {e}", style::stderr::error("error:"));
            return Ok(ExitCode::FAILURE);
        }
    };
    let totals = report.totals();
    let clean = report.is_clean();

    if json {
        let buckets: Vec<_> = report
            .buckets
            .iter()
            .map(|(b, r)| {
                serde_json::json!({
                    "bucket": b.label(),
                    "reference_files": r.reference_total(),
                    "identical": r.identical,
                    "changed": r.changed,
                    "equivalent": r.equivalent,
                    "resplit": r.resplit,
                    "minified": r.minified,
                    "sri_unchecked": r.sri_unchecked,
                    "missing": r.missing,
                    "extra": r.extra,
                })
            })
            .collect();
        let doc = serde_json::json!({
            "reference": reference.display().to_string(),
            "output": output.display().to_string(),
            "byte_exact_css": byte_exact_css,
            "full_coverage": all,
            "clean": clean,
            "not_deployed": report.not_deployed.iter().map(|b| b.label()).collect::<Vec<_>>(),
            "totals": {
                "reference_files": totals.reference_total(),
                "identical": totals.identical,
                "changed": totals.changed.len(),
                "equivalent": totals.equivalent.len(),
                "resplit": totals.resplit.len(),
                "minified": totals.minified.len(),
                "sri_unchecked": totals.sri_unchecked.len(),
                "missing": totals.missing.len(),
                "extra": totals.extra.len(),
            },
            "buckets": buckets,
        });
        println!("{}", serde_json::to_string_pretty(&doc)?);
    } else {
        for (bucket, r) in &report.buckets {
            // Only name a bucket that has something to say; a clean run then
            // prints just the totals line.
            if r.changed.is_empty() && r.missing.is_empty() && r.extra.is_empty()
                && r.equivalent.is_empty() && r.resplit.is_empty() && r.minified.is_empty()
            {
                continue;
            }
            println!("{}", style::heading(&bucket.label()));
            let show = |label: String, paths: &[String]| {
                if paths.is_empty() {
                    return;
                }
                println!("  {label} {}", paths.len());
                for p in paths.iter().take(sample) {
                    println!("      {p}");
                }
                if paths.len() > sample {
                    println!("      … {} more", paths.len() - sample);
                }
            };
            show(style::changed("changed"), &r.changed);
            show(style::removed("missing (reference only)"), &r.missing);
            show(style::added("extra (ours only)"), &r.extra);
            // Never hidden, but marked as not-a-defect outside --byte-exact-css.
            show(style::dim("bundle re-split (.min-sibling cache scope)"), &r.resplit);
            show(style::dim("minified (equivalent, different minifier)"), &r.minified);
            show(
                if byte_exact_css {
                    style::changed("equivalent (counted: --byte-exact-css)")
                } else {
                    style::dim("equivalent (formatting only)")
                },
                &r.equivalent,
            );
        }
        let mut line = format!(
            "reference: {} file(s) · identical {} · changed {} · missing {} · extra {}{}",
            totals.reference_total(),
            totals.identical,
            totals.changed.len(),
            totals.missing.len(),
            totals.extra.len(),
            if totals.resplit.is_empty() {
                String::new()
            } else {
                format!(" · re-split {}", totals.resplit.len())
            }
        );
        if !totals.equivalent.is_empty() {
            line.push_str(&format!(" · equivalent {}", totals.equivalent.len()));
        }
        if !totals.minified.is_empty() {
            line.push_str(&format!(" · minified {}", totals.minified.len()));
        }
        if !totals.sri_unchecked.is_empty() {
            line.push_str(&format!(" · sri-hashes.json not compared {}", totals.sri_unchecked.len()));
        }
        if !report.not_deployed.is_empty() {
            println!(
                "not in this deploy: {} package(s) skipped (pass --all to require full coverage)",
                report.not_deployed.len()
            );
        }
        println!("{line}");
        println!(
            "{}",
            if clean {
                style::pass("MATCHES the reference deploy")
            } else {
                style::fail("DIFFERS from the reference deploy")
            }
        );
    }

    Ok(if fail_on_diff && !clean { ExitCode::FAILURE } else { ExitCode::SUCCESS })
}

/// `magecommand static less --file` — compile ONE materialized `.less` file
/// (the interface the Magento bridge adapter shells out to). Relative imports
/// resolve from the file's directory; output goes to `--out <DIR>/<stem>.css`
/// or stdout. A compile error exits non-zero with the compiler's rendering
/// (file, line, column, source excerpt) VERBATIM on stderr — the PHP adapter
/// shows that message as-is.
fn static_less_file(file: &Path, out: Option<&Path>, compress: bool) -> anyhow::Result<ExitCode> {
    use static_deploy::less as sdless;

    let compiled = match sdless::compile_file(file, compress) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return Ok(ExitCode::FAILURE);
        }
    };
    for w in &compiled.warnings {
        eprintln!("warning: {}: {w}", compiled.file.display());
    }
    match out {
        Some(dir) => {
            let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or("out");
            let target = dir.join(format!("{stem}.css"));
            std::fs::create_dir_all(dir)
                .with_context(|| format!("mkdir {}", dir.display()))?;
            std::fs::write(&target, &compiled.css)
                .with_context(|| format!("write {}", target.display()))?;
            println!(
                "{}: {} bytes -> {}",
                compiled.file.display(),
                compiled.css.len(),
                target.display()
            );
        }
        None => print!("{}", compiled.css),
    }
    Ok(ExitCode::SUCCESS)
}

/// `magecommand static minify` — minify one CSS or JS file. Bare content on
/// stdout with `--stdout`; otherwise written to `--out` or the input's
/// `.min.*` sibling ([`static_deploy::minify::min_path`]). CSS recovery
/// warnings go to stderr; any error exits non-zero.
fn static_minify(
    css: Option<&Path>,
    js: Option<&Path>,
    out: Option<&Path>,
    to_stdout: bool,
) -> anyhow::Result<ExitCode> {
    use static_deploy::minify as sdmin;

    let input = css.or(js).expect("clap: --css or --js required");
    let source = std::fs::read_to_string(input)
        .with_context(|| format!("read {}", input.display()))?;
    let minified = if css.is_some() {
        match sdmin::minify_css(&source) {
            Ok(m) => {
                for w in &m.warnings {
                    eprintln!("{} {}: {w}", style::stderr::warning("warning:"), input.display());
                }
                m.css
            }
            Err(e) => {
                eprintln!("{} {}: {e}", style::stderr::error("error:"), input.display());
                return Ok(ExitCode::FAILURE);
            }
        }
    } else {
        match sdmin::minify_js(&source, &input.display().to_string()) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("{} {e}", style::stderr::error("error:"));
                return Ok(ExitCode::FAILURE);
            }
        }
    };

    if to_stdout {
        print!("{minified}");
        return Ok(ExitCode::SUCCESS);
    }
    let target = match out {
        Some(p) => p.to_path_buf(),
        None => {
            let t = sdmin::min_path(input);
            if t == input {
                anyhow::bail!(
                    "{} already carries the .min sign; pass --out or --stdout",
                    input.display()
                );
            }
            t
        }
    };
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("mkdir {}", parent.display()))?;
        }
    }
    std::fs::write(&target, &minified)
        .with_context(|| format!("write {}", target.display()))?;
    println!(
        "{}: {} bytes -> {} bytes -> {}",
        style::name(&input.display().to_string()),
        source.len(),
        minified.len(),
        style::dim(&target.display().to_string())
    );
    Ok(ExitCode::SUCCESS)
}

/// `magecommand static less` — compile a theme's LESS entry points into
/// `pub/static/<area>/<theme>/<locale>/css/` (or `--out`/`--stdout`).
#[allow(clippy::too_many_arguments)]
fn static_less(
    root: Option<PathBuf>,
    theme: &str,
    area: &str,
    locale: &str,
    entries: &[String],
    out: Option<&Path>,
    to_stdout: bool,
    compress: bool,
    skip_broken_modules: bool,
) -> anyhow::Result<ExitCode> {
    use static_deploy::less as sdless;

    let root = root.unwrap_or_else(|| PathBuf::from("."));
    let root = std::path::absolute(&root).unwrap_or(root);
    let magento = magequery_core::Magento::open(&root)
        .with_context(|| format!("not a Magento root: {}", root.display()))?;
    refuse_duplicate_modules(&magento)?;
    // The one deploy plugin that rewrites LESS SOURCES; without it a store
    // with Swissup_Rtl compiles no theme stylesheet at all.
    let modrtl = static_deploy::files::deploy_plugin_effects(&magento).for_area(area).modrtl;
    let orch = sdless::LessOrchestrator::from_magento(&magento, area, theme)
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .with_modrtl(modrtl, locale);

    eprintln!(
        "{} {}",
        style::stderr::dim("theme fallback chain:"),
        orch.chain()
            .iter()
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>()
            .join(" -> ")
    );

    let opts = sdless::LessDeployOptions {
        skip_broken_modules,
        compress,
        profile: static_deploy::files::detect_less_profile(&root).0,
    };
    let names: Vec<String> = if entries.is_empty() {
        // Every entry the theme chain itself provides (its top-level
        // `web/css/*` files — blank's standard six + luma's `critical.css`,
        // backend's `styles`/`styles-old`). A chain with no discoverable
        // entries falls back to the standard frontend list, whose members
        // are each skipped-with-a-note when absent.
        let discovered = sdless::discover_entries(orch.chain());
        if discovered.is_empty() {
            sdless::ENTRY_POINTS
                .iter()
                .map(|n| n.to_string())
                .collect()
        } else {
            discovered
        }
    } else {
        entries.to_vec()
    };
    if to_stdout && names.len() != 1 {
        anyhow::bail!("--stdout needs exactly one --entry");
    }

    let mut failed = false;
    for name in &names {
        match orch.compile_entry(name, &opts) {
            Ok(compiled) => {
                for (module, err) in &compiled.skipped_modules {
                    eprintln!(
                        "{} skipped broken module {module}: {err}",
                        style::stderr::warning("warning:"),
                    );
                }
                for w in &compiled.warnings {
                    eprintln!("{} {}: {w}", style::stderr::warning("warning:"), compiled.entry);
                }
                if to_stdout {
                    print!("{}", compiled.css);
                    continue;
                }
                let target = match out {
                    Some(dir) => dir.join(format!("{name}.css")),
                    None => {
                        let full = if theme.contains('/') && !theme.starts_with(area) {
                            format!("{area}/{theme}")
                        } else {
                            theme.to_string()
                        };
                        sdless::output_path(&root, area, &full, locale, name)
                    }
                };
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)
                        .with_context(|| format!("mkdir {}", parent.display()))?;
                }
                std::fs::write(&target, &compiled.css)
                    .with_context(|| format!("write {}", target.display()))?;
                println!(
                    "{}: {} ({} bytes) -> {}",
                    style::name(name),
                    style::dim(&compiled.entry_file.display().to_string()),
                    compiled.css.len(),
                    style::dim(&target.display().to_string())
                );
            }
            Err(e) => {
                // A theme legitimately lacking an entry (no default requested
                // file) is a hard error only when explicitly requested.
                let missing = e.message.starts_with("entry point not found");
                if missing && entries.is_empty() {
                    eprintln!(
                        "{}: {}",
                        style::stderr::name(name),
                        style::stderr::dim("skipped (not provided by the theme chain)")
                    );
                    continue;
                }
                eprintln!("{} {e}", style::stderr::error("error:"));
                failed = true;
            }
        }
    }
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// `magecommand static requirejs` — emit a theme's requirejs deploy artifacts
/// into `pub/static/<area>/<theme>/<locale>/` (or `--out`): the assembled
/// `requirejs-config.js`, the generated `requirejs-min-resolver.js`, and the
/// verbatim `mage/requirejs/mixins.js` copy, each at its deployed relative
/// path. `--stdout` prints ONLY the config (no writes, config-only — the
/// original behavior). `--json` renders the ordered source list plus the
/// sibling artifacts instead of the summary lines — the "which module
/// contributed what, in what order" view.
fn static_requirejs(
    root: Option<PathBuf>,
    theme: &str,
    area: &str,
    locale: &str,
    out: Option<&Path>,
    to_stdout: bool,
    json: bool,
) -> anyhow::Result<ExitCode> {
    use static_deploy::requirejs as sdrjs;

    let root = root.unwrap_or_else(|| PathBuf::from("."));
    let root = std::path::absolute(&root).unwrap_or(root);
    let magento = magequery_core::Magento::open(&root)
        .with_context(|| format!("not a Magento root: {}", root.display()))?;
    refuse_duplicate_modules(&magento)?;
    let cfg = match sdrjs::build_from_magento(&magento, area, theme) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{} {e}", style::stderr::error("error:"));
            return Ok(ExitCode::FAILURE);
        }
    };

    eprintln!(
        "{} {}",
        style::stderr::dim("theme fallback chain:"),
        cfg.chain
            .iter()
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>()
            .join(" -> ")
    );

    if to_stdout && !json {
        print!("{}", cfg.js);
        return Ok(ExitCode::SUCCESS);
    }

    // The two sibling artifacts (write modes and --json only; plain --stdout
    // above stays config-only). The excludes come from the static ConfigSet.
    let excludes = match sdrjs::min_resolver_excludes_from_magento(&magento) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("{} {e}", style::stderr::error("error:"));
            return Ok(ExitCode::FAILURE);
        }
    };
    let resolver = sdrjs::min_resolver_code(&excludes);
    let mixins_src = sdrjs::mixins_source_path(&root);
    // Required to write; merely reported (null bytes) in `--json --stdout`.
    let mixins = std::fs::read(&mixins_src).ok();

    let targets = if to_stdout {
        None
    } else {
        let mixins = mixins
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("read {}", mixins_src.display()))?;
        let base = match out {
            Some(dir) => dir.to_path_buf(),
            None => {
                let full = if theme.contains('/') && !theme.starts_with(area) {
                    format!("{area}/{theme}")
                } else {
                    theme.to_string()
                };
                sdrjs::output_path(&root, area, &full, locale)
                    .parent()
                    .expect("output path has a parent")
                    .to_path_buf()
            }
        };
        let config_t = base.join(sdrjs::CONFIG_FILE_NAME);
        let resolver_t = base.join(sdrjs::MIN_RESOLVER_FILE_NAME);
        let mixins_t = base.join(sdrjs::MIXINS_FILE_NAME);
        for (t, bytes) in [
            (&config_t, cfg.js.as_bytes()),
            (&resolver_t, resolver.as_bytes()),
            (&mixins_t, mixins),
        ] {
            if let Some(parent) = t.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("mkdir {}", parent.display()))?;
            }
            std::fs::write(t, bytes)
                .with_context(|| format!("write {}", t.display()))?;
        }
        Some((config_t, resolver_t, mixins_t))
    };

    if json {
        let (config_t, resolver_t, mixins_t) = match &targets {
            Some((c, r, m)) => (Some(c), Some(r), Some(m)),
            None => (None, None, None),
        };
        let doc = serde_json::json!({
            "theme_chain": cfg.chain.iter().map(|t| t.id.clone()).collect::<Vec<_>>(),
            "sources": cfg.sources.iter().map(|s| serde_json::json!({
                "file":   s.file.display().to_string(),
                "module": s.module,
                "theme":  s.theme,
                "origin": s.origin.tag(),
            })).collect::<Vec<_>>(),
            "bytes":  cfg.js.len(),
            "output": config_t.map(|t| t.display().to_string()),
            "min_resolver": {
                "excludes": excludes,
                "bytes":    resolver.len(),
                "output":   resolver_t.map(|t| t.display().to_string()),
            },
            "mixins": {
                "source": mixins_src.display().to_string(),
                "bytes":  mixins.as_ref().map(|m| m.len()),
                "output": mixins_t.map(|t| t.display().to_string()),
            },
        });
        println!("{}", serde_json::to_string_pretty(&doc)?);
        return Ok(ExitCode::SUCCESS);
    }
    let (config_t, resolver_t, mixins_t) =
        targets.expect("non-stdout mode always writes");
    println!(
        "{}: {} source file(s) ({} bytes) -> {}",
        style::name("requirejs-config.js"),
        cfg.sources.len(),
        cfg.js.len(),
        style::dim(&config_t.display().to_string())
    );
    println!(
        "{}: {} exclude(s) ({} bytes) -> {}",
        style::name("requirejs-min-resolver.js"),
        excludes.len(),
        resolver.len(),
        style::dim(&resolver_t.display().to_string())
    );
    println!(
        "{}: verbatim copy ({} bytes) -> {}",
        style::name("mage/requirejs/mixins.js"),
        mixins.map(|m| m.len()).expect("write mode read the mixins source"),
        style::dim(&mixins_t.display().to_string())
    );
    Ok(ExitCode::SUCCESS)
}

/// `magecommand static bundle` — generate `js/bundle/bundle<N>.js` per theme,
/// exactly as one multi-theme deploy run would (shared `.min`-sibling cache,
/// theme order as given). Existing bundle dirs are cleared first (the real
/// deploy's `clear()`).
#[allow(clippy::too_many_arguments)]
fn static_bundle(
    root: Option<PathBuf>,
    themes: &[String],
    area: &str,
    locale: &str,
    out: Option<&Path>,
    order: &str,
    probe_dir: Option<&Path>,
    json: bool,
) -> anyhow::Result<ExitCode> {
    use static_deploy::bundle as sdb;

    let root = root.unwrap_or_else(|| PathBuf::from("."));
    let root = std::path::absolute(&root).unwrap_or(root);
    let magento = magequery_core::Magento::open(&root)
        .with_context(|| format!("not a Magento root: {}", root.display()))?;
    refuse_duplicate_modules(&magento)?;

    // Per-theme target dirs, decided up front so the probe can default to
    // the output filesystem (order must match what a deploy THERE produces).
    let targets: Vec<PathBuf> = themes
        .iter()
        .map(|t| match out {
            Some(dir) => {
                let theme_path = t.strip_prefix(&format!("{area}/")).unwrap_or(t);
                dir.join(theme_path).join(sdb::BUNDLE_JS_DIR)
            }
            None => sdb::output_dir(&root, area, t, locale),
        })
        .collect();

    let order_mode = match order {
        "sorted" => sdb::OrderMode::Sorted,
        "probe" => {
            let scratch = match probe_dir {
                Some(d) => d.to_path_buf(),
                None => match out {
                    Some(dir) => dir.to_path_buf(),
                    None => root.join("pub").join("static"),
                },
            };
            std::fs::create_dir_all(&scratch)
                .with_context(|| format!("create probe scratch {}", scratch.display()))?;
            sdb::OrderMode::probe(scratch)
        }
        other => anyhow::bail!("--order must be `probe` or `sorted`, got `{other}`"),
    };

    let bundles = match sdb::build_from_magento(&magento, area, themes, locale, &order_mode) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("{} {e}", style::stderr::error("error:"));
            return Ok(ExitCode::FAILURE);
        }
    };

    for (tb, target) in bundles.iter().zip(&targets) {
        // The real deploy's clear(): delete the bundle dir before writing.
        if target.is_dir() {
            std::fs::remove_dir_all(target)
                .with_context(|| format!("clear {}", target.display()))?;
        }
        std::fs::create_dir_all(target)
            .with_context(|| format!("mkdir {}", target.display()))?;
        for f in &tb.files {
            std::fs::write(target.join(&f.name), f.content.as_bytes())
                .with_context(|| format!("write {}", target.join(&f.name).display()))?;
        }
    }

    if json {
        let doc = serde_json::json!({
            "themes": bundles.iter().zip(&targets).map(|(tb, target)| {
                serde_json::json!({
                    "theme": tb.theme,
                    "chain": tb.chain.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
                    "max_size_kb": tb.max_size_kb,
                    "tree_files": tb.tree_files,
                    "pooled": { "jsbuild": tb.pooled.0, "text": tb.pooled.1 },
                    "output": target.display().to_string(),
                    "bundles": tb.files.iter().map(|f| serde_json::json!({
                        "name": f.name,
                        "pool": f.pool,
                        "entries": f.keys.len(),
                        "bytes": f.content.len(),
                    })).collect::<Vec<_>>(),
                })
            }).collect::<Vec<_>>(),
        });
        println!("{}", serde_json::to_string_pretty(&doc)?);
        return Ok(ExitCode::SUCCESS);
    }

    for (tb, target) in bundles.iter().zip(&targets) {
        eprintln!(
            "{} {}",
            style::stderr::dim("theme fallback chain:"),
            tb.chain
                .iter()
                .map(|t| t.id.as_str())
                .collect::<Vec<_>>()
                .join(" -> ")
        );
        println!(
            "{}: {} js/html file(s) -> {} jsbuild + {} text -> {} bundle(s) (max {} KB) -> {}",
            style::name(&tb.theme),
            tb.tree_files,
            tb.pooled.0,
            tb.pooled.1,
            tb.files.len(),
            tb.max_size_kb,
            style::dim(&target.display().to_string())
        );
        for f in &tb.files {
            println!(
                "  {}  {}  {} entr{}  {} bytes",
                style::name(&f.name),
                f.pool,
                f.keys.len(),
                if f.keys.len() == 1 { "y" } else { "ies" },
                f.content.len()
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// `magecommand static files` — deploy the FULL static-file package per
/// theme, exactly as one multi-theme quick-strategy deploy run would (shared
/// `.min`-sibling bundle cache, theme order as given). Existing files are
/// overwritten in place; the bundle dirs are cleared (the real deploy's
/// `clear()`); nothing else is deleted.
#[allow(clippy::too_many_arguments)]
fn static_files(
    root: Option<PathBuf>,
    themes: &[String],
    area: &str,
    locale: &str,
    out: Option<&Path>,
    order: &str,
    probe_dir: Option<&Path>,
    deployed_version: Option<&str>,
    minify: static_deploy::minification::MinifyRequest,
    no_compress: bool,
    json: bool,
) -> anyhow::Result<ExitCode> {
    use static_deploy::bundle as sdb;
    use static_deploy::files as sdf;

    let root = root.unwrap_or_else(|| PathBuf::from("."));
    let root = std::path::absolute(&root).unwrap_or(root);
    let magento = magequery_core::Magento::open(&root)
        .with_context(|| format!("not a Magento root: {}", root.display()))?;
    refuse_duplicate_modules(&magento)?;

    let static_root = match out {
        Some(dir) => dir.to_path_buf(),
        None => root.join("pub").join("static"),
    };

    let order_mode = match order {
        "sorted" => sdb::OrderMode::Sorted,
        "probe" => {
            let scratch = match probe_dir {
                Some(d) => d.to_path_buf(),
                None => static_root.clone(),
            };
            std::fs::create_dir_all(&scratch)
                .with_context(|| format!("create probe scratch {}", scratch.display()))?;
            sdb::OrderMode::probe(scratch)
        }
        other => anyhow::bail!("--order must be `probe` or `sorted`, got `{other}`"),
    };

    let opts = sdf::PlacementOptions {
        compress: !no_compress,
        order: order_mode,
        plugins: sdf::deploy_plugin_effects(&magento),
        no_less: false,
        no_js_bundle: false,
        symlink: sdf::Symlink::None,
        less_profile: sdf::detect_less_profile(&root).0,
        sri_cache: sdf::SriCache::default(),
        less_cache: sdf::LessCache::default(),
        source_cache: sdf::SourceCache::default(),
        dir_links: sdf::DirLinks::default(),
        minify,
        minify_cache: Default::default(),
    };
    let sri = sdf::sri_layout(&magento);
    let packages = match sdf::build_from_magento(&magento, area, themes, locale, &opts) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{} {e}", style::stderr::error("error:"));
            return Ok(ExitCode::FAILURE);
        }
    };

    // deployed_version.txt is written FIRST on a real run — only with an
    // explicit version (never an invented timestamp).
    if let Some(version) = deployed_version {
        std::fs::create_dir_all(&static_root)
            .with_context(|| format!("mkdir {}", static_root.display()))?;
        let p = static_root.join(sdf::DEPLOYED_VERSION_FILE_NAME);
        std::fs::write(&p, version.as_bytes())
            .with_context(|| format!("write {}", p.display()))?;
    }

    for pkg in &packages {
        let target = sdf::package_dir(&static_root, area, &pkg.theme, locale);
        // The real deploy's bundle clear().
        let bundle_dir = target.join(sdb::BUNDLE_JS_DIR);
        if bundle_dir.is_dir() {
            std::fs::remove_dir_all(&bundle_dir)
                .with_context(|| format!("clear {}", bundle_dir.display()))?;
        }
        for f in &pkg.files {
            let path = target.join(&f.path);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("mkdir {}", parent.display()))?;
            }
            std::fs::write(&path, &f.content)
                .with_context(|| format!("write {}", path.display()))?;
        }
        // The newer Csp's `Integrity` post-processor writes a package's
        // `sri-hashes.json` as part of deploying that package, so it belongs
        // here with the package's own files. (The older per-AREA layout is a
        // cross-package artifact one `static files` invocation cannot own —
        // it spans every theme and locale — so `static deploy` writes that
        // one. Hence the summary line below names sri-hashes only when this
        // run actually produced it.)
        if sri == sdf::SriLayout::PerPackage {
            sdf::write_package_sri(&target, &pkg.sri)
                .with_context(|| format!("write {}", target.join(sdf::SRI_HASHES_FILE_NAME).display()))?;
        }
        for (logical, warning) in &pkg.warnings {
            eprintln!("{} {logical}: {warning}", style::stderr::warning("warning:"));
        }
    }

    if json {
        use static_deploy::files::PlacedKind as K;
        let doc = serde_json::json!({
            "deployed_version": deployed_version,
            "themes": packages.iter().map(|pkg| {
                let target = sdf::package_dir(&static_root, area, &pkg.theme, locale);
                serde_json::json!({
                    "theme": pkg.theme,
                    "theme_path": pkg.theme_path,
                    "chain": pkg.chain.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
                    "output": target.display().to_string(),
                    "files": pkg.files.len(),
                    "bytes": pkg.bytes(),
                    "copied": pkg.count(K::Copy),
                    "css_processed": pkg.count(K::CssProcessed),
                    "less_compiled": pkg.count(K::LessCompiled),
                    "requirejs": pkg.count(K::RequireJs),
                    "bundles": pkg.count(K::Bundle),
                })
            }).collect::<Vec<_>>(),
        });
        println!("{}", serde_json::to_string_pretty(&doc)?);
        return Ok(ExitCode::SUCCESS);
    }

    for pkg in &packages {
        use static_deploy::files::PlacedKind as K;
        let target = sdf::package_dir(&static_root, area, &pkg.theme, locale);
        eprintln!(
            "{} {}",
            style::stderr::dim("theme fallback chain:"),
            pkg.chain
                .iter()
                .map(|t| t.id.as_str())
                .collect::<Vec<_>>()
                .join(" -> ")
        );
        println!(
            "{}: {} file(s) ({} copied, {} css-processed, {} less-compiled, \
             {} requirejs, {} bundle(s), js-translation{}) \
             {:.1} MB -> {}",
            style::name(&pkg.theme),
            pkg.files.len(),
            pkg.count(K::Copy),
            pkg.count(K::CssProcessed),
            pkg.count(K::LessCompiled),
            pkg.count(K::RequireJs),
            pkg.count(K::Bundle),
            if sri == sdf::SriLayout::PerPackage { " + sri-hashes" } else { "" },
            pkg.bytes() as f64 / (1024.0 * 1024.0),
            style::dim(&target.display().to_string())
        );
    }
    if let Some(version) = deployed_version {
        println!(
            "{}: {version} -> {}",
            style::name(sdf::DEPLOYED_VERSION_FILE_NAME),
            style::dim(&static_root.join(sdf::DEPLOYED_VERSION_FILE_NAME).display().to_string())
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// `magecommand static deploy` — reproduce a whole `setup:static-content:deploy`
/// run over a per-theme locale × area matrix, fanning the independent package
/// builds out across rayon (grouped by `(area, locale)` so the shared
/// `.min`-sibling bundle-cache ordering is honored). One run-scoped
/// `deployed_version.txt`.
#[allow(clippy::too_many_arguments)]
fn static_deploy(
    root: Option<PathBuf>,
    locales: &[String],
    theme_args: &[String],
    areas: &[String],
    out: Option<&Path>,
    order: &str,
    no_parent: bool,
    probe_dir: Option<&Path>,
    deployed_version: Option<&str>,
    jobs: Option<usize>,
    no_compress: bool,
    no_less: bool,
    no_js_bundle: bool,
    minify: static_deploy::minification::MinifyRequest,
    no_html_minify: bool,
    symlink: Option<SymlinkMode>,
    verbose: bool,
    json: bool,
) -> anyhow::Result<ExitCode> {
    use static_deploy::deploy as sdd;
    use static_deploy::files as sdf;

    // Translate the CLI's `--order` string into the typed request enum (the
    // one bit of arg validation that stays CLI-side; every other check lives in
    // the shared `deploy_to_disk`).
    let order = match order {
        "sorted" => sdd::Order::Sorted,
        "probe" => sdd::Order::Probe(probe_dir.map(|p| p.to_path_buf())),
        other => anyhow::bail!("--order must be `probe` or `sorted`, got `{other}`"),
    };

    let req = sdd::DeployRequest {
        locales: locales.to_vec(),
        themes: theme_args.to_vec(),
        areas: areas.to_vec(),
        out: out.map(|p| p.to_path_buf()),
        order,
        no_parent,
        deployed_version: deployed_version.map(str::to_string),
        jobs,
        no_compress,
        no_less,
        no_js_bundle,
        no_html_minify,
        minify,
        symlink: match symlink {
            Some(SymlinkMode::File) => sdf::Symlink::ToSource,
            Some(SymlinkMode::Dir) => sdf::Symlink::IdenticalDirs,
            None => sdf::Symlink::None,
        },
    };

    // The whole matrix orchestration is now the linkable in-process engine call
    // (magebuild uses the same entry); the CLI adds only rendering below.
    let root = root.unwrap_or_else(|| PathBuf::from("."));
    let summary = match sdd::deploy_to_disk(&root, &req) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{} {e:#}", style::stderr::error("error:"));
            return Ok(ExitCode::FAILURE);
        }
    };

    // A discovered theme with a dangling `<parent>` was dropped from the default
    // all-themes run (not fatal) — surface each so the exclusion is never
    // silent; name the theme with `--theme` to force it (and fail loud).
    for s in &summary.skipped {
        eprintln!(
            "{} skipping theme {} — {} (use --theme {} to force)",
            style::stderr::warning("warning:"),
            s.id,
            s.reason,
            s.id,
        );
    }
    // A plugin on an extension point we model, whose effect we don't recognize,
    // certainly changes the output — never silent.
    for class in &summary.plugin_warnings {
        eprintln!(
            "{} unmodelled deploy plugin {class} — it may change which files \
             deploy, or where, in ways we cannot reproduce",
            style::stderr::warning("warning:")
        );
    }
    // Plugins on deploy-path types we model nothing of. Common and usually
    // deploy-irrelevant, so warning unconditionally would be noise the reader
    // learns to skip — which is how a real divergence gets missed.
    if verbose {
        for class in &summary.plugin_notices {
            eprintln!(
                "{} plugin on an unmodelled deploy extension point: {class}",
                style::stderr::note("note:"),
            );
        }
    }

    let sdd::DeploySummary {
        static_root,
        groups,
        skipped,
        stats,
        elapsed,
        plugin_warnings,
        plugin_notices,
    } = summary;

    if json {
        let doc = serde_json::json!({
            "deployed_version": deployed_version,
            "jobs": jobs,
            "elapsed_ms": elapsed.as_millis(),
            "plugin_warnings": plugin_warnings,
            "plugin_notices": plugin_notices,
            "groups": groups.iter().map(|g| serde_json::json!({
                "area": g.area,
                "locale": g.locale,
                "themes": g.theme_ids,
            })).collect::<Vec<_>>(),
            "skipped": skipped.iter().map(|s| serde_json::json!({
                "theme": s.id,
                "reason": s.reason,
            })).collect::<Vec<_>>(),
            "packages": stats.iter().map(|s| serde_json::json!({
                "area": s.area,
                "theme": s.theme,
                "locale": s.locale,
                "output": s.output.display().to_string(),
                "files": s.files,
                "bytes": s.bytes,
                "copied": s.copied,
                "css_processed": s.css_processed,
                "less_compiled": s.less_compiled,
                "requirejs": s.requirejs,
                "bundles": s.bundles,
                "minified": s.minified,
                "unminified": s.minify_fallbacks.iter().map(|(path, why)| serde_json::json!({
                    "path": path,
                    "reason": why,
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        });
        println!("{}", serde_json::to_string_pretty(&doc)?);
        return Ok(ExitCode::SUCCESS);
    }

    let mut total_files = 0usize;
    let mut total_bytes = 0usize;
    for s in &stats {
        // A real `setup:static-content:deploy` prints no per-entry LESS
        // diagnostics to the console (they only reach var/log), so stay silent
        // for parity unless `--verbose` asks for them.
        if verbose {
            for (logical, warning) in &s.warnings {
                eprintln!(
                    "{} {}/{} [{}]: {logical}: {warning}",
                    style::stderr::warning("warning:"),
                    s.area,
                    s.theme,
                    s.locale,
                );
            }
        }
        // A file the minifier could not process safely ships unminified under
        // its `.min` name. Magento would have failed it instead, so say so —
        // the count always, the files under `--verbose`.
        if !s.minify_fallbacks.is_empty() {
            eprintln!(
                "{} {}/{} [{}]: {} file(s) deployed unminified — the minifier could not \
                 process them without dropping content{}",
                style::stderr::warning("warning:"),
                s.area,
                s.theme,
                s.locale,
                s.minify_fallbacks.len(),
                if verbose { ":" } else { " (--verbose lists them)" },
            );
            if verbose {
                for (path, why) in &s.minify_fallbacks {
                    eprintln!("    {path}: {why}");
                }
            }
        }
        let minified = if s.minified > 0 { format!(", {} minified", s.minified) } else { String::new() };
        println!(
            "{}/{} [{}]: {} file(s) ({} copied, {} css-processed, {} less-compiled, \
             {} requirejs, {} bundle(s){minified}, js-translation + sri-hashes) {:.1} MB -> {}",
            style::area(&s.area),
            style::name(&s.theme),
            s.locale,
            s.files,
            s.copied,
            s.css_processed,
            s.less_compiled,
            s.requirejs,
            s.bundles,
            s.bytes as f64 / (1024.0 * 1024.0),
            style::dim(&s.output.display().to_string())
        );
        total_files += s.files;
        total_bytes += s.bytes;
    }
    if let Some(version) = deployed_version {
        println!(
            "{}: {version} -> {}",
            style::name(sdf::DEPLOYED_VERSION_FILE_NAME),
            style::dim(&static_root.join(sdf::DEPLOYED_VERSION_FILE_NAME).display().to_string())
        );
    }
    println!(
        "{} {} package(s), {} file(s), {:.1} MB in {:.2}s ({})",
        style::heading("total:"),
        stats.len(),
        total_files,
        total_bytes as f64 / (1024.0 * 1024.0),
        elapsed.as_secs_f64(),
        match jobs {
            Some(1) => "serial".to_string(),
            Some(n) if n > 1 => format!("{n} jobs"),
            _ => "rayon default".to_string(),
        }
    );
    Ok(ExitCode::SUCCESS)
}

/// `magecommand static cssdiff` — the §7.7 semantic differ. Exit 0 when the
/// two files are semantically identical, 1 when any residual remains.
fn static_cssdiff(
    expected: &Path,
    actual: &Path,
    limit: usize,
    json: bool,
) -> anyhow::Result<ExitCode> {
    use static_deploy::cssdiff;

    let exp = std::fs::read_to_string(expected)
        .with_context(|| format!("read {}", expected.display()))?;
    let act = std::fs::read_to_string(actual)
        .with_context(|| format!("read {}", actual.display()))?;
    let d = cssdiff::diff(&exp, &act);

    if json {
        let findings: Vec<String> = d.findings.iter().map(|f| f.to_string()).collect();
        let doc = serde_json::json!({
            "expected":       expected.display().to_string(),
            "actual":         actual.display().to_string(),
            "rules_expected": d.rules_expected,
            "rules_actual":   d.rules_actual,
            "findings":       findings,
        });
        println!("{}", serde_json::to_string_pretty(&doc)?);
    } else {
        // Left plain: scripts grep this report for "0 finding".
        let shown = if limit == 0 { d.findings.len() } else { limit.min(d.findings.len()) };
        for f in &d.findings[..shown] {
            println!("{f}");
        }
        if shown < d.findings.len() {
            println!("… and {} more finding(s)", d.findings.len() - shown);
        }
        println!(
            "{} rule(s) expected, {} actual — {} finding(s)",
            d.rules_expected,
            d.rules_actual,
            d.findings.len()
        );
    }
    Ok(if d.is_clean() { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

// The final `lap!` resets `t` without a subsequent read — expected for a
// timing macro whose last call closes the sequence.
#[allow(unused_assignments, clippy::too_many_arguments)]
fn compile(
    root: Option<PathBuf>,
    json: bool,
    dry_run: bool,
    force: bool,
    incremental: bool,
    fail_on: &[magecommand_engine::build::FailOn],
    fused: bool,
    target: magecommand_engine::lazytypes::Target,
    modules: &ModuleArgs,
) -> anyhow::Result<ExitCode> {
    use magequery_core::Area;

    // Magento's `BP` is always an absolute path, and it is baked verbatim into
    // several generated arguments (the dev/test path-exclusion regexes in the
    // area files). Absolutize a relative or defaulted root so `compile` is
    // byte-identical regardless of the working directory it is invoked from
    // (`.` from inside the store would otherwise emit `./setup/src` and empty
    // module-path regexes). `absolute` (not `canonicalize`) mirrors `BP`: it
    // does not resolve symlinks.
    let root = root.unwrap_or_else(|| PathBuf::from("."));
    let root = std::path::absolute(&root).unwrap_or(root);

    check_area_layout(&root, &target)?;

    // Phase timing (stderr) when MAGECOMMAND_PROFILE is set — `lap!("label")`
    // prints the time since the previous lap and resets the clock.
    let prof = std::env::var_os("MAGECOMMAND_PROFILE").is_some();
    let mut t = std::time::Instant::now();
    macro_rules! lap {
        ($label:expr) => {
            if prof {
                eprintln!(
                    "  {} {:<26} {:>8.1} ms",
                    style::stderr::dim("[profile]"),
                    $label,
                    t.elapsed().as_secs_f64() * 1000.0
                );
                t = std::time::Instant::now();
            }
        };
    }

    let magento = modules.open(&root)?;
    lap!("open + discovery");

    // Incremental short-circuit (the CAS design — see manifest.rs). Load the
    // previous manifest; if `--incremental` and no compile INPUT changed since it
    // was written (stat-fingerprint match), the current output is already correct
    // — skip the entire compile (scan + compute + write) before doing any of it.
    // On ANY input change we fall through to a FULL compile below: a partial
    // reconcile is a net loss on APFS (rename ≈ write, and the compute needs the
    // old tree absent), so the win is entirely in this no-op skip. The digest is
    // computed ONCE here and reused as the new manifest's digest on a miss, so
    // the input tree is never fingerprinted twice. `--force` bypasses; a dry-run
    // always reports.
    let bp = root.to_string_lossy().to_string();
    let settings = magecommand_engine::manifest::compile_settings(&root, fused, &target);
    let code_dir = root.join("generated/code");
    let prev_manifest = if incremental && !force && dir_has_files(&code_dir) {
        magecommand_engine::manifest::Manifest::load(&root, &bp)
    } else {
        None
    };
    // The change-detection walk's result, reused for the manifest on a miss.
    let mut input_digest: Option<String> = None;
    if !dry_run {
        if let Some(prev) = prev_manifest.as_ref() {
            let current = magecommand_engine::manifest::input_digest(
                &magento,
                &root,
                magecommand_engine::manifest::FingerprintMode::Stat,
            );
            lap!("input digest (short-circuit check)");
            // The same inputs under other settings are a different output.
            if current == prev.inputs_digest && prev.settings == settings {
                // The tree on disk is current, so it must survive the next
                // `bin/magento` boot just like a fresh write (see below).
                consume_regenerate_flag(&root)?;
                if json {
                    println!("{{\"status\":\"up-to-date\",\"reason\":\"no input changed\"}}");
                } else {
                    println!(
                        "{} {}",
                        style::pass("up to date"),
                        style::dim("— no compile input or setting changed (use --force to rebuild)")
                    );
                }
                // The output is the last compile's, and so are its results.
                warn_lost_arguments(&prev.lost_arguments);
                return Ok(gate(fail_on, &prev.lost_arguments));
            }
            input_digest = Some(current);
        }
    }

    let modules = magento.modules();
    let enabled = modules.iter().filter(|m| m.enabled).count();

    // The work plan reports the config-derived DECLARATION COUNTS only. The
    // compile itself also scans the PHP universe (op 4, PhpScanner: factories
    // and proxies named in constructor signatures) — that half has no cheap
    // count to print without doing the scan, so it is summarized by the file
    // count at the end rather than here.
    const AREAS: [Area; 7] = [
        Area::Global,
        Area::Frontend,
        Area::Adminhtml,
        Area::Crontab,
        Area::WebapiRest,
        Area::WebapiSoap,
        Area::Graphql,
    ];
    // The work-plan summary needs only declaration COUNTS, so it uses the cheap
    // `di_summary` (counts straight off the merged config) rather than seven full
    // `di_export`s (clone + multi-key sort of the whole config, ~40 ms wall here).
    // The real exports are materialized — and memoized — inside `compute_outputs`.
    let summaries: Vec<_> = AREAS.iter().map(|&a| (a, magento.di_summary(a))).collect();
    let extended_types = magento.extension_attributes(None).len();
    lap!("di_summary x7 (work plan)");

    if json {
        let plan = serde_json::json!({
            "root": root.display().to_string(),
            "modules": modules.len(),
            "enabled": enabled,
            "extension_attribute_types": extended_types,
            "areas": summaries.iter().map(|(area, s)| {
                serde_json::json!({
                    "area": area,
                    "preferences": s.preferences,
                    "virtual_types": s.virtual_types,
                    "plugin_declarations": s.plugin_declarations,
                    "plugged_targets": s.plugged_targets,
                    "argument_declarations": s.arguments,
                })
            }).collect::<Vec<_>>(),
        });
        println!("{}", serde_json::to_string_pretty(&plan)?);
    } else {
        println!(
            "magento root: {} · {} modules ({} enabled)",
            style::dim(&root.display().to_string()),
            modules.len(),
            enabled
        );
        println!(
            "{} {}",
            style::heading("work plan"),
            style::dim("— config-derived declarations (the PHP scan adds more):")
        );
        for (area, s) in &summaries {
            println!(
                "  {} {:>4} preferences · {:>3} virtual types · {:>4} plugin decls on {:>3} targets · {:>4} argument decls",
                // Pad before coloring: escapes would count toward the width.
                style::area(&format!("{:<12}", format!("{:?}", area).to_lowercase())),
                s.preferences,
                s.virtual_types,
                s.plugin_declarations,
                s.plugged_targets,
                s.arguments
            );
        }
        println!("  extension-attribute types: {extended_types}");
    }

    if !dry_run {
        // A clean compile, like `setup:di:compile`: refuse to clobber an
        // existing output tree unless --force, then wipe generated/code +
        // generated/metadata and regenerate both from scratch. (The archive
        // dirs `_code`/`_metadata` are never touched.) `--incremental` is an
        // intentional overwrite (it only reaches here on a detected change), so
        // it skips the guard. `bp` and `code_dir` were computed above.
        let meta_dir = root.join("generated/metadata");
        if !force && !incremental && (dir_has_files(&code_dir) || dir_has_files(&meta_dir)) {
            anyhow::bail!(
                "generated/code or generated/metadata is non-empty; pass --force to overwrite"
            );
        }

        // The compute must see generated/code ABSENT: stale generated artifacts
        // otherwise leak into the scan universe AND the class resolver,
        // perturbing which factories/interceptors get emitted. Clearing first
        // (as `setup:di:compile` does) is what makes every path — full, forced,
        // or incremental-on-change — produce a byte-identical tree.
        magecommand_engine::manifest::Manifest::forget(&root)?;
        magecommand_engine::metadata::clear_generated_dir(&root, "code")?;
        magecommand_engine::metadata::clear_generated_dir(&root, "metadata")?;
        lap!("clear generated dirs");

        // The class universe scans a generated-code tree so reflection over
        // generated artifacts (a proxy's source, an interceptor's subject)
        // resolves. Reproduction mode prefers the frozen archive `_code` (the
        // oracle's own output) over the live `generated/code` we just cleared:
        // a self-consistent bring-up. A true from-empty compile would scan our
        // freshly generated tree instead; that swap is a later refinement.
        let generated_code = if root.join("generated/_code").is_dir() {
            root.join("generated/_code")
        } else {
            root.join("generated/code")
        };
        let mut defs = magecommand_engine::definitions::Definitions::scan(
            &magento,
            &root,
            &generated_code,
        );
        lap!("scan php universe");
        // The whole compile compute (extend_hierarchy → area files →
        // interception → plugin-lists → generated/code), as one in-memory output
        // set. This is the exact path `watch` runs, so the two emit identical
        // bytes. Per-phase timings print under MAGECOMMAND_PROFILE from inside.
        let out =
            magecommand_engine::build::compute_outputs_with(&magento, &mut defs, &root, fused, &target);
        lap!("compute outputs (in memory)");
        if !out.rejections.is_empty() {
            report_rejections(&out.rejections, "nothing was written");
            return Ok(ExitCode::FAILURE);
        }
        // Write the whole tree (the compute cleared it first). Direct parallel
        // write, no reconcile — on APFS reusing unchanged files costs more than
        // rewriting them (see manifest.rs).
        let written = magecommand_engine::metadata::write_generated(&root, &out.files)?;
        lap!("write generated (disk)");
        // Record the input fingerprint so the next --incremental run can
        // short-circuit when nothing changed. Reuse the digest computed by the
        // short-circuit check (the inputs didn't change during the compile — it
        // only writes generated/, which is not an input); compute it fresh only
        // for a --force / first run that skipped that check. Stat-based to match.
        let digest = match input_digest {
            Some(d) => d,
            None => magecommand_engine::manifest::input_digest(
                &magento,
                &root,
                magecommand_engine::manifest::FingerprintMode::Stat,
            ),
        };
        magecommand_engine::manifest::Manifest::new(&bp, digest, settings)
            .with_lost_arguments(out.lost_arguments.clone())
            .save(&root)?;
        lap!("write manifest + input digest");
        consume_regenerate_flag(&root)?;
        println!("{} {written} generated/ file(s)", style::pass("wrote"));
        warn_case_collapse(&root, &out.files);
        warn_lost_arguments(&out.lost_arguments);
        if !out.findings.is_empty() {
            eprintln!(
                "{} {} compile finding(s), first: {}",
                style::stderr::note("note:"),
                out.findings.len(),
                out.findings.first().map(String::as_str).unwrap_or("")
            );
        }
        return Ok(gate(fail_on, &out.lost_arguments));
    }
    Ok(ExitCode::SUCCESS)
}

/// The exit code `--fail-on` gives a compile whose output has `lost`, saying
/// which rule failed it; the results themselves are reported already.
fn gate(fail_on: &[magecommand_engine::build::FailOn], lost: &[(String, String)]) -> ExitCode {
    use magecommand_engine::build::FailOn;
    let failed: Vec<FailOn> = fail_on
        .iter()
        .copied()
        .filter(|kind| match kind {
            FailOn::LostArguments => !lost.is_empty(),
        })
        .collect();
    if failed.is_empty() {
        return ExitCode::SUCCESS;
    }
    for kind in failed {
        eprintln!("{} --fail-on {}", style::stderr::error("di compile failed:"), kind.name());
    }
    ExitCode::FAILURE
}

/// The di.xml `setup:di:compile` refuses, one line each, then `consequence`:
/// what the run did about it.
pub(crate) fn report_rejections(rejections: &[magecommand_engine::rejects::Rejection], consequence: &str) {
    for r in rejections {
        eprintln!("{} {r}", style::stderr::error("error:"));
    }
    eprintln!(
        "{} setup:di:compile refuses this configuration too, so {consequence} ({} error(s))",
        style::stderr::error("di compile failed:"),
        rejections.len()
    );
}

/// Name every type the compile left to runtime reflection although di.xml
/// configures its arguments. Magento's runtime branch never reads that config,
/// so each of these is built without it. A required non-object argument set
/// only in di.xml then throws `Missing required argument`; an object argument
/// gets its type-hinted class and an optional one its PHP default.
pub(crate) fn warn_lost_arguments(lost: &[(String, String)]) {
    if lost.is_empty() {
        return;
    }
    eprintln!(
        "{} {} type(s) lose their di.xml arguments: their constructor could not be \
resolved statically, so Magento builds them by runtime reflection, which ignores di.xml. \
A required non-object argument set only in di.xml makes that throw `Missing required argument`",
        style::stderr::warning("warning:"),
        lost.len()
    );
    for (name, why) in lost {
        eprintln!("  {}  ({why})", style::stderr::name(name));
    }
}

/// Remove `var/.regenerate` so the next `bin/magento` boot keeps the tree we
/// just wrote (see `metadata::consume_regenerate_flag`), and say so on stderr:
/// a build log should show why the flag a `composer install` left is gone.
fn consume_regenerate_flag(root: &std::path::Path) -> anyhow::Result<()> {
    if magecommand_engine::metadata::consume_regenerate_flag(root)? {
        eprintln!(
            "{} removed var/.regenerate, as setup:di:compile does, so the next \
             bin/magento command keeps generated/",
            style::stderr::note("note:")
        );
    }
    Ok(())
}

/// After a bulk write, surface case-collision hazards in the output tree.
///
/// FILE-level collisions (two artifacts whose full paths differ only in
/// case) warn on EVERY platform: PHP class names are case-insensitive, so
/// the two generated classes are the same class to PHP — the source declares
/// case-variant duplicates, only one can ever load per request (whichever
/// spelling is referenced first), and on a case-insensitive volume one
/// artifact silently overwrote the other.
///
/// DIRECTORY-level collisions warn only when the output volume is actually
/// case-insensitive: on Linux both spellings coexist (Magento core ships
/// deliberate pairs like Backend\Tierprice vs Backend\TierPrice), but here
/// they collapsed into one physical dir (first writer wins), leaving files
/// at paths PSR-4 can't resolve on a case-sensitive host. Real
/// `setup:di:compile` on macOS collapses identically — a build-host
/// warning, not a compile error: fine for local inspection, wrong to deploy.
fn warn_case_collapse(root: &std::path::Path, files: &[(String, String)]) {
    let collisions = magecommand_engine::metadata::case_collisions(files);
    if !collisions.files.is_empty() {
        eprintln!();
        eprintln!(
            "{} {} generated file group(s) differ only in letter case — PHP treats\n\
             their classes as THE SAME class (class names are case-insensitive), so the\n\
             source likely declares case-variant duplicates of one class. Which file\n\
             autoloads depends on the first reference's spelling, on every platform.",
            style::stderr::warning("WARNING:"),
            collisions.files.len()
        );
        for group in &collisions.files {
            eprintln!("  {} {}", style::stderr::dim("same class:"), group.join("  <->  "));
        }
    }
    let collapsed_dirs = !collisions.dirs.is_empty()
        && files.first().is_some_and(|(sample, _)| {
            magecommand_engine::metadata::output_fs_is_case_insensitive(root, sample)
        });
    if collapsed_dirs {
        eprintln!();
        eprintln!(
            "{} this filesystem is case-insensitive, and {} output path group(s) that\n\
             differ only in letter case collapsed into single directories (first writer wins).\n\
             Some files now sit at a path whose case does not match their class namespace, so\n\
             PSR-4 CANNOT AUTOLOAD them on a case-sensitive host. Do NOT deploy this generated/\n\
             tree to Linux — compile on the target host (or a case-sensitive volume) instead.",
            style::stderr::warning("WARNING:"),
            collisions.dirs.len()
        );
        for group in &collisions.dirs {
            eprintln!("  {} {}", style::stderr::dim("collided:"), group.join("  <->  "));
        }
    }
    if !collisions.files.is_empty() || collapsed_dirs {
        eprintln!();
    }
}

/// `magecommand di digest [--stat]` — print the digest of the compile's inputs
/// and settings, and exit.
fn digest(
    root: Option<PathBuf>,
    stat: bool,
    settings: &CompileSettings,
    modules: &ModuleArgs,
) -> anyhow::Result<ExitCode> {
    let root = root.unwrap_or_else(|| PathBuf::from("."));
    let root = std::path::absolute(&root).unwrap_or(root);
    let target = settings.target();
    check_area_layout(&root, &target)?;
    let magento = modules.open(&root)?;
    let mode = if stat {
        magecommand_engine::manifest::FingerprintMode::Stat
    } else {
        magecommand_engine::manifest::FingerprintMode::Content
    };
    let settings = magecommand_engine::manifest::compile_settings(&root, settings.fused, &target);
    println!("{}", magecommand_engine::manifest::output_digest(&magento, &root, mode, &settings));
    Ok(ExitCode::SUCCESS)
}

/// Whether a directory exists and contains at least one entry.
fn dir_has_files(dir: &std::path::Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some())
}

#[allow(clippy::too_many_arguments)]
fn compare(
    root: Option<PathBuf>,
    archive: &PathBuf,
    output: &PathBuf,
    json: bool,
    fail_on_diff: bool,
    sample: usize,
    no_explain: bool,
    strict_ordering: bool,
    strict_fallback: bool,
    show_residual: Option<&std::path::Path>,
) -> anyhow::Result<ExitCode> {
    // Area files written as diffs from global (Mage-OS 4.0) compare by the
    // configuration they hold, whichever layout each tree used.
    let trees = magecommand_engine::arealayout::CompareTrees::new(archive, output)
        .context("preparing the area files for comparison")?;
    let (archive, output) = (&trees.archive, &trees.output);
    if trees.archive_diffs != trees.output_diffs && !json {
        let side = |diffs| if diffs { "differences from global" } else { "whole files" };
        eprintln!(
            "{}",
            style::stderr::dim(&format!(
                "note: the archive's area files are {}, the output's {}; compared by the configuration they hold",
                side(trees.archive_diffs),
                side(trees.output_diffs)
            ))
        );
    }
    let report = magecommand_engine::compare_dirs(archive, output, strict_ordering)?;

    // The disabled-module explanations need the checkout (and the nulled-row
    // check uses it to name an eval-obfuscated cause).
    // Best-effort: if the root isn't a Magento checkout (comparing two loose
    // trees), skip them — those differences simply stay unexplained rather
    // than misclassified.
    let magento: Option<magequery_core::Magento> = if no_explain {
        None
    } else {
        let root = std::path::absolute(root.unwrap_or_else(|| PathBuf::from("."))).unwrap_or_default();
        magequery_core::Magento::open(&root).ok()
    };
    let disabled_modules: std::collections::HashSet<String> =
        magecommand_engine::disabled_module_names(magento.as_ref());

    // Diagnostic mode: pinpoint one file's residual difference and stop. It must
    // apply the SAME normalizations the classifiers do — including the
    // disabled-reachable strip — or it reports a divergence that was in fact
    // explained and sends the reader chasing a non-issue.
    if let Some(rel) = show_residual {
        let a = std::fs::read_to_string(archive.join(rel))
            .with_context(|| format!("reading archive {}", archive.join(rel).display()))?;
        let b = std::fs::read_to_string(output.join(rel))
            .with_context(|| format!("reading output {}", output.join(rel).display()))?;
        let report = magecommand_engine::compare_dirs(archive, output, strict_ordering)?;
        let disabled_types =
            magecommand_engine::disabled_module_types(magento.as_ref(), &disabled_modules);
        let reachable = magecommand_engine::disabled_reachable_types(
            &report,
            archive,
            output,
            &disabled_modules,
            &disabled_types,
        );
        let outside = magecommand_engine::outside_scan_types(
            &report,
            archive,
            output,
            magento.as_ref(),
            &disabled_modules,
            &reachable,
        );
        let runtime = magecommand_engine::runtime_argument_entries(
            &report,
            archive,
            output,
            magento.as_ref(),
            &disabled_modules,
            &reachable.union(&outside).cloned().collect(),
        );
        // Every expected-key set, unioned — see `residual_report`.
        let mut expected = reachable;
        expected.extend(outside);
        expected.extend(runtime.iter().filter(|r| !strict_fallback && r.harmless()).map(|r| r.key()));
        expected.extend(magecommand_engine::setup_area_config_types(
            &report,
            archive,
            output,
            magento.as_ref(),
        ));
        print!(
            "{}",
            magecommand_engine::residual_report(&a, &b, &disabled_modules, &expected)
        );
        return Ok(ExitCode::SUCCESS);
    }

    let total = report.archive_total();
    let mut summary = format!(
        "archive: {} file(s) · identical {} · changed {} · missing {} · extra {}",
        total,
        report.identical,
        report.changed.len(),
        report.missing.len(),
        report.extra.len()
    );
    if !report.reordered.is_empty() {
        summary.push_str(&format!(" · reordered {}", report.reordered.len()));
    }

    // Raw mode (or --json, which stays the machine-readable byte-level report):
    // no classification.
    if no_explain {
        if json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            println!("{summary}");
            print_bucket(&Bucket::Changed.paint("changed"), &report.changed, sample);
            print_bucket(&Bucket::Missing.paint("missing"), &report.missing, sample);
            print_bucket(&Bucket::Extra.paint("extra"), &report.extra, sample);
            print_bucket(&style::dim("reordered"), &report.reordered, sample);
            if report.is_clean() && report.reordered.is_empty() {
                println!("{}", style::pass("output reproduces the archive exactly"));
            } else if report.is_clean() {
                println!(
                    "{}",
                    style::pass(&format!(
                        "output matches the archive; {} file(s) differ only in method order",
                        report.reordered.len()
                    ))
                );
            }
        }
        return Ok(fail_exit(fail_on_diff, !report.is_clean()));
    }

    let null_arguments =
        magecommand_engine::null_argument_entries(&report, archive, output, magento.as_ref());
    // One parallel walk of the disabled modules' source, shared by the metadata
    // rule and the generated-artifact rule.
    let disabled_types =
        magecommand_engine::disabled_module_types(magento.as_ref(), &disabled_modules);
    let disabled_reachable = magecommand_engine::disabled_reachable_types(
        &report,
        archive,
        output,
        &disabled_modules,
        &disabled_types,
    );
    let outside_scan = magecommand_engine::outside_scan_types(
        &report,
        archive,
        output,
        magento.as_ref(),
        &disabled_modules,
        &disabled_reachable,
    );
    let outside_scan_files =
        magecommand_engine::outside_scan_artifacts(&report, magento.as_ref());
    let runtime_arguments = magecommand_engine::runtime_argument_entries(
        &report,
        archive,
        output,
        magento.as_ref(),
        &disabled_modules,
        &disabled_reachable.union(&outside_scan).cloned().collect(),
    );
    let setup_area_config =
        magecommand_engine::setup_area_config_types(&report, archive, output, magento.as_ref());
    let ctx = magecommand_engine::ClassifyCtx {
        archive,
        output,
        disabled_modules: &disabled_modules,
        null_arguments: &null_arguments,
        runtime_arguments: &runtime_arguments,
        setup_area_config: &setup_area_config,
        // macOS filesystems are case-insensitive by default; only there do two
        // spellings of one path collapse into one file.
        case_insensitive_fs: cfg!(target_os = "macos"),
        disabled_reachable: &disabled_reachable,
        disabled_types: &disabled_types,
        outside_scan: &outside_scan,
        outside_scan_files: &outside_scan_files,
        strict_ordering,
        forbid_runtime_fallback: strict_fallback,
    };
    let classified = magecommand_engine::classify(&report, &ctx);

    if json {
        let out = serde_json::json!({ "report": report, "classified": classified });
        println!("{}", serde_json::to_string_pretty(&out)?);
        // Under --json, "clean" ignores explained differences too, so scripts
        // can gate on genuine regressions only.
        return Ok(fail_exit(fail_on_diff, classified.unexplained_count() > 0));
    }

    println!("{summary}");

    // The genuine, unexplained differences first — the signal — split by the
    // tree they live in, each changed file with its first real divergence.
    let unexplained = classified.unexplained_count();
    if unexplained > 0 {
        let expected: std::collections::HashSet<String> = disabled_reachable
            .iter()
            .chain(&outside_scan)
            .cloned()
            .chain(ctx.excused_runtime().map(|r| r.key()))
            .chain(setup_area_config.iter().cloned())
            .collect();
        println!(
            "\n{} matching no known pattern — investigate these",
            style::fail(&format!("✗ UNEXPLAINED: {unexplained} difference(s)"))
        );
        // A nulled arguments row is a fatal the moment the class is built, so it
        // leads, by class, before the per-file listing.
        if !classified.null_arguments.is_empty() {
            println!(
                "\n  {}",
                style::fail(&format!(
                    "{} class(es) get NO constructor arguments: Magento builds them with `new X()` \
                     (ArgumentCountError, or di.xml arguments silently dropped)",
                    classified.null_arguments.len()
                ))
            );
            for n in classified.null_arguments.iter().take(sample) {
                println!(
                    "    {}  {}",
                    style::class(&n.class),
                    style::dim(&format!("NULL in {} file(s); the archive has a row", n.files.len()))
                );
                if let Some(src) = &n.eval_source {
                    let src = magento
                        .as_ref()
                        .and_then(|m| src.strip_prefix(m.root()).ok())
                        .unwrap_or(src);
                    println!(
                        "               {}",
                        style::dim(&format!(
                            "constructor hidden in eval()'d source: {}",
                            src.display()
                        ))
                    );
                }
            }
            if classified.null_arguments.len() > sample {
                println!("    … {} more", classified.null_arguments.len() - sample);
            }
        }
        // Left to runtime reflection where that is not acceptable: it loses
        // di.xml configuration, or `--strict-fallback` forbids the fallback outright.
        if !classified.lost_arguments.is_empty() {
            println!(
                "\n  {}",
                style::fail(&format!(
                    "{} class(es) left to runtime reflection: the output has no `arguments` key, \
                     so Magento reflects the constructor at runtime and ignores di.xml",
                    classified.lost_arguments.len()
                ))
            );
            for r in classified.lost_arguments.iter().take(sample) {
                let why = match r.configured {
                    Some(true) => "di.xml configures its arguments, which are lost",
                    Some(false) => "builds correctly, but --strict-fallback forbids it",
                    None => "no checkout to check its di.xml against (pass --root)",
                };
                println!(
                    "    {}  {}",
                    style::class(&r.class),
                    style::dim(&format!("absent from {} file(s); {why}", r.files.len()))
                );
            }
            if classified.lost_arguments.len() > sample {
                println!("    … {} more", classified.lost_arguments.len() - sample);
            }
        }
        // Lazy where the reference is eager: the constructor would run late or never.
        if !classified.unsafe_lazy_types.is_empty() {
            println!(
                "\n  {}",
                style::fail(&format!(
                    "{} class(es) in the output's lazyTypes that the reference keeps eager: \
                     built as lazy ghosts, their constructors run late or never",
                    classified.unsafe_lazy_types.len()
                ))
            );
            for r in classified.unsafe_lazy_types.iter().take(sample) {
                println!(
                    "    {}  {}",
                    style::class(&r.class),
                    style::dim(&format!("lazy in {} file(s)", r.files.len()))
                );
            }
            if classified.unsafe_lazy_types.len() > sample {
                println!("    … {} more", classified.unsafe_lazy_types.len() - sample);
            }
        }
        // The first real divergence between two versions of one file.
        let no_entries = std::collections::HashSet::new();
        let print_divergence = |archive_rel: &str, output_rel: &str, tree: Tree| {
            let texts = std::fs::read_to_string(archive.join(archive_rel))
                .ok()
                .zip(std::fs::read_to_string(output.join(output_rel)).ok());
            // `disabled`/`expected` empty = compare every entry as-is.
            let diverge = |disabled: &std::collections::HashSet<String>,
                           expected: &std::collections::HashSet<String>| {
                texts.as_ref().and_then(|(a, b)| {
                    if output_rel.ends_with("plugin-list.php") {
                        magecommand_engine::first_plugin_list_divergence(a, b, disabled, expected)
                    } else {
                        magecommand_engine::first_divergence(a, b, tree == Tree::Metadata, disabled, expected)
                    }
                })
            };
            let print = |d: magecommand_engine::Divergence| {
                let a = side_line(d.archive_line.as_deref(), "(nothing: output only adds lines)");
                let b = side_line(d.output_line.as_deref(), "(ends here)");
                println!("               {}", style::removed(&format!("- archive: {a}")));
                println!("               {}", style::added(&format!("+ output:  {b}")));
            };
            // A plugin list is a set of lookup maps keyed by type: name the types
            // whose entries differ, flagging those of disabled modules, then show
            // the first real line difference.
            if output_rel.ends_with("plugin-list.php") {
                if let Some(entries) =
                    texts.as_ref().and_then(|(a, b)| magecommand_engine::map_entry_diff(a, b))
                {
                    print_entry_diffs(&entries, &disabled_modules, sample);
                    if let Some(d) = diverge(&disabled_modules, &expected) {
                        print(d);
                    }
                    return;
                }
            }
            if let Some(d) = diverge(&disabled_modules, &expected) {
                print(d);
            } else if let Some(d) = diverge(&no_entries, &no_entries) {
                // Every difference left is an entry the other rules expect to
                // differ — types of disabled modules, or ones unresolvable
                // statically — yet the file as a whole matched no rule. Say so,
                // and show the first one: it is the lead.
                println!(
                    "               {}",
                    style::dim("only entries for disabled-module or statically unresolvable types differ; the first:")
                );
                print(d);
            } else {
                println!("               {}", style::dim("(no line-level divergence after normalization)"));
            }
        };
        for tree in [Tree::Metadata, Tree::Code] {
            let changed = in_tree(&classified.changed, tree);
            let renamed: Vec<&magecommand_engine::RenamedChange> = classified
                .renamed_changed
                .iter()
                .filter(|r| Tree::of(&r.archive) == tree)
                .collect();
            let missing = in_tree(&classified.missing, tree);
            let extra = in_tree(&classified.extra, tree);
            let counts: Vec<String> = [
                (Bucket::Changed, changed.len() + renamed.len()),
                (Bucket::Missing, missing.len()),
                (Bucket::Extra, extra.len()),
            ]
            .iter()
            .filter(|(_, n)| *n > 0)
            .map(|(bucket, n)| bucket.paint(&format!("{n} {}", bucket.word())))
            .collect();
            if counts.is_empty() {
                continue;
            }
            println!("\n  {}: {}", style::heading(tree.heading()), counts.join(", "));
            for path in changed.iter().take(sample) {
                println!("    {}  {}", Bucket::Changed.label(), tree.display(path));
                print_divergence(path, path, tree);
            }
            if changed.len() > sample {
                println!("    {}  … {} more", Bucket::Changed.label(), changed.len() - sample);
            }
            // A plugin-list file whose name differs only because magecommand
            // sorts the scope names: one file, so one entry, with the rename
            // called out as expected and the CONTENT divergence as the finding.
            for r in renamed.iter().take(sample) {
                println!("    {}  {}", Bucket::Changed.label(), tree.display(&r.archive));
                println!(
                    "               {}",
                    style::dim(&format!(
                        "written as {} (expected: magecommand sorts the scope names)",
                        r.output.rsplit('/').next().unwrap_or(&r.output)
                    ))
                );
                print_divergence(&r.archive, &r.output, tree);
            }
            if renamed.len() > sample {
                println!("    {}  … {} more", Bucket::Changed.label(), renamed.len() - sample);
            }
            for (bucket, paths) in [(Bucket::Missing, &missing), (Bucket::Extra, &extra)] {
                for path in paths.iter().take(sample) {
                    println!("    {}  {}", bucket.label(), tree.display(path));
                }
                if paths.len() > sample {
                    println!("    {}  … {} more", bucket.label(), paths.len() - sample);
                }
            }
        }
        println!(
            "\n  {}",
            style::dim(
                "missing = only in the archive (the reference compile), extra = only in the magecommand output."
            )
        );
        if let Some(path) = classified
            .changed
            .iter()
            .find(|p| Tree::of(p) == Tree::Metadata)
        {
            println!("  More context for one DI-config file:");
            println!(
                "    {}",
                style::heading(&format!(
                    "magecommand di verify --archive {} --output {} --show-residual {path}",
                    archive.display(),
                    output.display()
                ))
            );
        }
    }

    // Then everything that IS explained: one line per group plus a link to its
    // write-up, a couple of examples, and --json for the full lists.
    let reordered = report.reordered.len();
    let explained = classified.known_count() + reordered;
    if explained > 0 {
        println!(
            "\n{} {}",
            style::pass(&format!("✓ EXPLAINED: {explained} expected difference(s)")),
            style::dim("(not bugs; --json lists the files)")
        );
        const ORDERING_TITLE: &str = "Ordering only (method / plugin-list key order)";
        // Pad titles (plain, before coloring) so the links form a column.
        let width = classified
            .known
            .iter()
            .map(|g| g.title.chars().count())
            .chain((reordered > 0).then(|| ORDERING_TITLE.chars().count()))
            .max()
            .unwrap_or(0);
        for group in &classified.known {
            print_known_group(group.items.len(), &group.title, width, &group.kind.doc_url());
        }
        if reordered > 0 {
            print_known_group(
                reordered,
                ORDERING_TITLE,
                width,
                &format!(
                    "{}#{}",
                    magecommand_engine::DIFFERENCES_DOC_URL,
                    magecommand_engine::ORDERING_ONLY_SLUG
                ),
            );
        }
    }

    // Warnings: neither explained nor failing (filename casing on macOS).
    let warned: usize = classified.warnings.iter().map(|g| g.items.len()).sum();
    if warned > 0 {
        println!(
            "\n{} {}",
            style::warn(&format!("⚠ WARNING: {warned} difference(s) not comparable here")),
            style::dim("(not counted as failures; --json lists the files)")
        );
        let width = classified.warnings.iter().map(|g| g.title.chars().count()).max().unwrap_or(0);
        for group in &classified.warnings {
            print_known_group(group.items.len(), &group.title, width, &group.kind.doc_url());
        }
    }
    let warned_note =
        if warned > 0 { format!(" · {warned} warning(s)") } else { String::new() };

    // Verdict.
    if report.is_clean() && reordered == 0 {
        println!("\n{}", style::pass("OK: output reproduces the archive exactly"));
    } else if unexplained == 0 {
        println!(
            "\n{}",
            style::pass(&format!(
                "OK: every difference is explained ({explained} expected{warned_note})"
            ))
        );
    } else {
        println!(
            "\n{} {}",
            style::fail(&format!("FAIL: {unexplained} unexplained difference(s)")),
            style::dim(&format!("· {explained} expected{warned_note}"))
        );
    }

    Ok(fail_exit(fail_on_diff, classified.unexplained_count() > 0))
}

fn fail_exit(fail_on_diff: bool, has_diff: bool) -> ExitCode {
    if fail_on_diff && has_diff {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// The two halves of a `generated/` tree, which matter differently: metadata
/// is how Magento wires objects, code is the PHP that runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tree {
    Metadata,
    Code,
}

impl Tree {
    /// Whole-tree compares carry a `metadata/`/`code/` prefix. Half-tree
    /// compares don't; there, metadata files are the lowercase-named ones
    /// (`global.php`, `primary|global|plugin-list.php`) and code paths start
    /// with a capitalized vendor directory.
    fn of(path: &str) -> Tree {
        if path.starts_with("metadata/") {
            Tree::Metadata
        } else if path.starts_with("code/") || path.starts_with(|c: char| c.is_ascii_uppercase()) {
            Tree::Code
        } else {
            Tree::Metadata
        }
    }

    fn heading(self) -> &'static str {
        match self {
            Tree::Metadata => "DI config (generated/metadata)",
            Tree::Code => "generated code (generated/code)",
        }
    }

    /// A generated-code path is shown with the class it holds, which is what
    /// you'd search the codebase for.
    fn display(self, path: &str) -> String {
        if self == Tree::Metadata {
            return path.to_owned();
        }
        let class = path
            .strip_prefix("code/")
            .unwrap_or(path)
            .strip_suffix(".php")
            .unwrap_or(path)
            .replace('/', "\\");
        format!("{}  {}", style::class(&class), style::dim(&format!("({path})")))
    }
}

/// The three kinds of unexplained difference, colored by diff convention.
#[derive(Clone, Copy)]
enum Bucket {
    Changed,
    Missing,
    Extra,
}

impl Bucket {
    fn word(self) -> &'static str {
        match self {
            Bucket::Changed => "changed",
            Bucket::Missing => "missing",
            Bucket::Extra => "extra",
        }
    }

    fn paint(self, s: &str) -> String {
        match self {
            Bucket::Changed => style::changed(s),
            Bucket::Missing => style::removed(s),
            Bucket::Extra => style::added(s),
        }
    }

    /// The per-line label, padded before coloring so the paths align.
    fn label(self) -> String {
        self.paint(&format!("{:<7}", self.word()))
    }
}

/// The types whose plugin-list entries differ, one line each (a type changed in
/// several sections is listed once), tagged when the type belongs to a module
/// disabled in config.php — the interactions magecommand gets wrong most often.
fn print_entry_diffs(
    entries: &[magecommand_engine::EntryDiff],
    disabled_modules: &std::collections::HashSet<String>,
    sample: usize,
) {
    // The processed-chain section keys a type per method (`Foo_match___self`):
    // fold those into the type, so a type is listed once.
    let type_of = |key: &str| -> String {
        match key.strip_suffix("___self").and_then(|k| k.rsplit_once('_')) {
            Some((ty, _method)) => ty.to_owned(),
            None => key.to_owned(),
        }
    };
    let mut seen = std::collections::HashSet::new();
    let unique: Vec<(String, &magecommand_engine::EntryDiff)> = entries
        .iter()
        .map(|e| (type_of(&e.key), e))
        .filter(|(ty, _)| seen.insert(ty.clone()))
        .collect();
    println!(
        "               {}",
        style::dim(&format!("{} type(s) with differing entries:", unique.len()))
    );
    for (ty, e) in unique.iter().take(sample) {
        let class = ty.replace("\\\\", "\\");
        let module: String = class.split('\\').take(2).collect::<Vec<_>>().join("_");
        let tag = if disabled_modules.contains(&module) {
            style::changed(&format!("  (disabled module {module})"))
        } else {
            String::new()
        };
        let bucket = match e.change {
            magecommand_engine::EntryChange::Missing => Bucket::Missing,
            magecommand_engine::EntryChange::Extra => Bucket::Extra,
            _ => Bucket::Changed,
        };
        println!("                 {}  {}{tag}", bucket.label(), style::class(&class));
    }
    if unique.len() > sample {
        println!("                 … {} more (--json lists the files)", unique.len() - sample);
    }
}

fn in_tree(paths: &[String], tree: Tree) -> Vec<String> {
    paths.iter().filter(|p| Tree::of(p) == tree).cloned().collect()
}

/// One side of a first-divergence pair, truncated: metadata lines can be
/// thousands of characters (the ClassesScanner regex).
fn side_line(line: Option<&str>, absent: &str) -> String {
    const MAX: usize = 140;
    match line {
        None => absent.to_owned(),
        Some(l) if l.chars().count() > MAX => {
            format!("{}…", l.chars().take(MAX).collect::<String>())
        }
        Some(l) => l.to_owned(),
    }
}

/// One line per explained group: the count, what it is, and where the
/// explanation lives. The files themselves are in `--json`.
fn print_known_group(count: usize, title: &str, width: usize, url: &str) {
    println!(
        "  {}  {title:<width$}  {}",
        style::pass(&format!("{count:>5}")),
        style::link(url)
    );
}

fn print_bucket(label: &str, paths: &[String], sample: usize) {
    if paths.is_empty() {
        return;
    }
    for path in paths.iter().take(sample) {
        println!("  {label}: {path}");
    }
    if paths.len() > sample {
        println!("  {label}: … {} more", paths.len() - sample);
    }
}
