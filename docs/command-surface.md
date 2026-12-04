# magecommand — command surface (organization — LOCKED)

magecommand is the **write-side companion to magequery**. magequery *reads* a Magento
entity (a noun); magecommand *writes* it — generate artifacts, mutate config, create
data. The two share a noun vocabulary: `magequery product <sku>` reads a product,
`magecommand product create …` writes one.

**The one grammar rule: `magecommand <group> <subcommand> [args] [flags]`.** Always
exactly two tokens — a `group` (a noun/namespace) then a `subcommand` (a verb or a
type). This is deliberately *not* `bin/magento`'s sprawling `namespace:command`
surface; it is a curated, grep-able set. Bare `magecommand` and bare `magecommand
<group>` print that level's help (clap `arg_required_else_help`), never a default
action. Global flags (`--root <path>`, `--json`) apply to every command.

**The `di` group, the `static` group's LESS + requirejs + bundle + minify + files + deploy + verify pipelines, and the upgrade gates are built today.** Everything
else is the planned surface — documented here so the grammar is fixed before scripts
and muscle memory depend on it, but not yet wired in `main.rs`. New commands MUST slot
into a group under this grammar, never appear as a bare top-level verb.

```
GENERATE   (static, byte-exact reproducible — a real `bin/magento` run is the oracle)
  di       compile | verify | watch | digest      # setup:di:compile              (BUILT)
  static   less | cssdiff | requirejs | bundle | minify | files
           deploy | verify                        # SCD artifacts + full package (BUILT)
           watch                                  # deploy-in-place orchestration (planned)
  i18n     collect                                # i18n:collect-phrases          (planned)

GATES      (read-only: does `setup:upgrade` / `app:config:import` have work? exit 2 = yes)
  db       status                                 # setup:db:status               (BUILT)
  config   status                                 # app:config:status             (BUILT)
  theme    status                                 # theme:registration:status     (BUILT)
  queue    status                                 # queue:config:status (MysqlMq) (BUILT)

DEV        (development shortcuts; refuse production mode)
  dev      upgrade                                # setup:upgrade, PHP only when needed (BUILT)

SCAFFOLD   (Laravel make: — template codegen, no Magento bootstrap, no DB)         (planned)
  make     module | controller | block | model | plugin | observer | command
           | cron | graphql-resolver | ui-component | …

PROJECT    (edit config.php / env.php / flags / cache)                             (planned)
  module   enable <name…> | disable <name…>       mode set <developer|production|default>
  maintenance  enable | disable                   config set <path> <value> [--scope]
  cache    clean [type…] | flush                  # no-bootstrap: Redis/file via env.php

DATA       (live DB — write counterpart to magequery's read cards)                (planned)
  product | order | customer | category | …   create | update <id> | delete <id>
```

**Meta-command, outside the grammar:** `magecommand skill` prints the agent skill
(`assets/skill/magecommand/SKILL.md`, embedded via `include_str!`) to stdout, for
`.claude/skills/magecommand/SKILL.md`. It describes the CLI itself rather than acting on a
codebase, so it is a single token, `#[command(hide = true)]`, and dispatched before
anything touches a Magento root — mirroring magequery's `skill`/`completions`/`man`/`lsp`.
It does not take a group, and no future group may be named `skill`.

## The `di` group (built)

Reproduces `setup:di:compile` byte-for-byte (`generated/code` + `generated/metadata`).
Global flags plus:

```
di compile [--dry-run] [--force] [--incremental] [--fail-on <KIND>,…] [--fused]
           [--target-php <V>] [--target-platform <P>] [--area-config full|diff]
           [--all-modules] [--extra-app-code <DIR>]...
    Generate the DI config + generated code. --dry-run previews the work plan;
    --force overwrites an existing generated tree; --incremental skips the whole
    compile when no input or setting changed since the last run (stat-fingerprint short-circuit);
    --fused emits fused interceptors (see below).
    --target-php and --target-platform describe the store when the checkout does not.
    --area-config picks the area-file layout: `full` writes every area whole, `diff`
    (Mage-OS 4.0+ only, its default) writes every area but global as its differences
    from global, which the 4.0 runtime merges back: less OPcache memory and disk.
    --all-modules ignores app/etc/config.php (it need not exist) and enables every
    module on disk, ordered as Magento's installer would write them (a port of
    ModuleList\Loader::sortBySequence). --extra-app-code reads modules from a
    directory laid out like app/code and compiles them as if deployed there. Together
    they compile for an integration-test sandbox without installing the root:
    `--all-modules --extra-app-code dev/tests/integration/_files`. `di digest` takes
    the same two flags. Refuses when a module name is defined in two directories
    (doctor E1007), as Magento would: it doesn't boot with a module registered twice.
    Also refuses, writing nothing and exiting 1, the di.xml `setup:di:compile`
    refuses, in Magento's words plus the file and line at fault: a preference whose
    type (followed through further preferences) is not a class, or is outside every
    compiled path, and a plugin that is not disabled whose class (through a virtual
    type) is not a class. Nothing else is refused: a preference FOR a missing class,
    a `<type>` or virtual type of one, a preference to such a virtual type and an
    object argument of one all compile under Magento too, and fail at runtime if at all.
    --fail-on fails (exit 1, the tree still written) on a result Magento accepts but
    that breaks the store at runtime, for a CI gate. `lost-arguments`: types whose
    di.xml arguments the compiled config leaves out (named on stderr either way). An
    up-to-date --incremental run reports and fails on the last compile's results.
    Missing classes elsewhere in di.xml are `magequery doctor`'s (E2003, E2006).

di verify --archive <DIR> --output <DIR> [--fail-on-diff] [--sample <N>]
          [--no-explain] [--strict-ordering] [--show-residual <FILE>]
    Diff a generated tree against an archived ground truth (`generated/_code`,
    `generated/_metadata`) — the oracle every milestone is accepted against.
    Known/expected divergences are classified and explained unless --no-explain;
    --fail-on-diff exits non-zero on any UNEXPLAINED diff; --strict-ordering counts
    PHP-reflection method-order differences as changed; --show-residual pinpoints why
    one metadata file stays unexplained. (Was `compare` before the group rename.)
    The text report lists UNEXPLAINED differences first, split into DI config
    (metadata) and generated code, each changed file with its first divergence;
    EXPLAINED groups are one line each, linking to docs/di-verify-differences.md.
    Colored on a terminal and in GitLab/GitHub CI logs (global --color
    auto|always|never; NO_COLOR honored; --json never colored).

di watch [--once]
    Long-running compile server: build once, keep the parsed index in memory, and
    recompile on file change writing only the delta. The fast edit loop.
    A configuration `di compile` refuses is reported and the last tree kept until
    an edit makes it compile.

di digest [--stat] [--fused] [--target-php <V>] [--target-platform <P>] [--area-config <L>]
    Print the content-addressed digest of the compile inputs and settings — a CI cache
    key for `generated/`. Since compile is a pure function of the source tree and its
    settings, an unchanged digest means the last output is still valid. Pass the same
    settings flags as `di compile`. --stat fingerprints by mtime+size
    (fast, local-only; not a portable CI key). See docs/incremental-compile.md.
```

**`di compile --fused` (built) — the fused-interceptor profile.** An opt-in mode that
emits creatuity-style *fused* interceptors (the plugin chain unrolled into the method
body, no runtime `PluginList` lookup) instead of Magento's stock interceptors. It reuses
the same oracle-validated resolution and changes only interceptor rendering, so the
default stays stock/byte-exact and the archive-verify gate stays meaningful. Validated
byte-exact against a fixed-creatuity `di:compile` across a full codebase (2489 fused
interceptors, every edge case). The `default` switch branch runs the **global** chain —
guarding against creatuity's issue #28 (global plugins silently not firing in
CLI/`primary` scope). Credit: the fused technique is creatuity's prior art
(github.com/creatuity/magento2-interceptors), reimplemented clean-room.

## The `static` group (LESS + requirejs + bundle + minify + files + deploy + verify built)

The pure-Rust half of `setup:static-content:deploy` (no PHP, no node). Global
flags plus:

```
static less --theme <VENDOR/NAME> [--locale <L>] [--entry <NAME>…] [--out <DIR>]
            [--stdout] [--compress] [--skip-broken-modules]
    Assemble and compile a theme's LESS entry points (theme fallback chain,
    //@magento_import expansion, Vendor_Module:: resolution) into
    pub/static/<area>/<theme>/<locale>/css/. --out redirects the writes;
    --stdout prints a single --entry's CSS instead. --skip-broken-modules drops a
    broken module's partial and re-splices instead of failing the entry point.

static less --file <PATH> [--out <DIR>] [--stdout] [--compress]
    Per-file mode — the interface the Magento bridge adapter shells out to
    (Css\PreProcessor\Adapter\Less\Processor parity): compile ONE materialized
    .less file (var/view_preprocessed — //@magento_import and module notation
    already expanded), relative imports resolved from its directory, under the
    Magento production profile (relativeUrls=false, parens-division math).
    Prints to stdout unless --out (written as <stem>.css). Mutually exclusive
    with --theme/--entry. A compile error exits non-zero with the compiler's
    rendering (file, line, column, source excerpt) verbatim on stderr — the PHP
    adapter shows that message as-is.

    --compress (both modes) sets the compress serializer — Less_Parser
    compress=true, what Magento's adapter uses outside developer mode.

static requirejs --theme <VENDOR/NAME> [--locale <L>] [--out <DIR>] [--stdout]
    Emit a theme's requirejs deploy artifacts into
    pub/static/<area>/<theme>/<locale>/ at their deployed relative paths, one
    report line each:
    - requirejs-config.js — a TEXTUAL concatenation, not a semantic JS merge
      (Framework\RequireJs\Config::getConfig): each collected
      requirejs-config.js is wrapped in an IIFE and the whole thing in one
      outer IIFE. Collector order: lib/web → module contexts (view/base then
      view/<area>, config.php load order) → theme layers ancestor-first (each
      theme's <Vendor_Module>/ contexts in load order, then its own file).
    - requirejs-min-resolver.js — Config::getMinResolverCode: the fixed IIFE
      template whose only variable part is the exclude condition —
      url.indexOf(baseUrl)===0 plus one !url.match(/<regex>/) per
      dev/js/minify_exclude value (Minification::getExcludes('js'); module
      config.xml <default> merge in load order; only / is escaped, as \/),
      joined with &&. Unminified — the default-mode artifact.
    - mage/requirejs/mixins.js — a verbatim byte copy of
      lib/web/mage/requirejs/mixins.js.
    --out redirects the writes (same relative paths under <DIR>); --stdout
    prints ONLY requirejs-config.js and writes nothing — the sibling artifacts
    are not emitted (backward compatible with the original config-only mode).
    The global --json claims stdout for the ordered source list (file, module,
    theme, origin) — the "which module contributed what, in what order" view —
    plus the min-resolver's excludes and the mixins source, so it replaces the
    raw JS: with --json the files are still written unless --stdout is also
    given, in which case nothing is written at all.

static bundle --theme <VENDOR/NAME>... [--locale <L>] [--out <DIR>]
              [--order probe|sorted] [--probe-dir <DIR>]
    Generate a theme's js/bundle/bundle<N>.js files (SCD JS bundling —
    Deploy\Service\Bundle + Package\Bundle\RequireJs) from the SOURCE tree.
    The real deploy bundles the DEPLOYED package, so the command first
    resolves that view of the world: the js/html subset of static-deploy
    file resolution (lib/web at the package root minus css/docs; per enabled
    module view/base + view/<area> web files plus i18n/<locale> overlays;
    theme chain ancestor-first — theme web/ at the root, <Vendor_Module>/web/
    contexts, i18n overlays — later layers win), plus the two generated
    requirejs artifacts (both are bundled on real deploys). Then Magento's
    exact pipeline: recursive *.* glob order (files of a dir before its
    subdirs), js→jsbuild / html→text pools, the order-dependent .min-sibling
    drop rule, theme etc/view.xml <exclude> items (Lib:: → package root,
    raw-prefix directory matches), Js_Bundle/bundle_size splitting (strict >,
    fractional KB of CHARACTER count), continuous bundle numbering across
    pools, PHP json_encode(JSON_UNESCAPED_SLASHES) maps, and the RequireJS
    init snippet on the last file. Byte-exact against a real bundled deploy
    (goldens gate: blank + luma, 7 bundles each).
    --theme is repeatable and ordered: one invocation = one deploy run — the
    .min-sibling cache is SHARED across the run's themes (upstream keeps it
    on the service object), so bundling blank then luma drops luma's plain
    variants whose .min siblings blank iterated first, exactly like Magento.
    --order probe (default) reproduces the output filesystem's readdir order
    (what PHP's GLOB_NOSORT glob yields; a pure function of each directory's
    name set on ext4-htree-style filesystems) by probing scratch dirs —
    --probe-dir must be on the deploy target's filesystem (default: the
    output base). --order sorted is the portable lexicographic fallback
    (deterministic everywhere, but not what a PHP deploy produced on a
    hash-ordered filesystem). --out writes
    <DIR>/<Vendor>/<name>/js/bundle/bundle<N>.js instead of pub/static;
    existing bundle dirs are cleared first (the deploy's clear()). --json
    prints per-theme bundle stats (pool, entries, bytes) instead of the
    human summary.
    Not modeled (documented limits): minified-mode bundling (only `static
    files`/`static deploy` build minified bundles — they need the minified
    package to bundle from), the compact-strategy result_map.json input
    branch, and non-frontend areas.

static files --theme <VENDOR/NAME>... [--locale <L>] [--out <DIR>]
             [--order probe|sorted] [--probe-dir <DIR>]
             [--deployed-version <V>] [--minify auto|off|js,css] [--no-compress]
    Deploy a theme's FULL static-file package — everything a real
    setup:static-content:deploy (quick strategy, the default) writes,
    byte-faithful (whole-tree gate: blank 1590 + luma 1602 files vs fresh
    stock-SCD goldens; the only tolerated deltas are the 6 golden-side PHP
    float-print css artifacts). Composes the built pipelines instead of
    duplicating them: LESS entries (every non-partial .less — the theme css/
    entries, lib's mage/gallery/gallery.less, module less like PageBuilder's
    hljs) compile via `static less` semantics (compressed by default — the
    default/production-mode SCD output; --no-compress for the developer-mode
    form); requirejs artifacts via `static requirejs`; bundles via
    `static bundle` (one shared .min-sibling cache across the run's themes).
    On top: the plain-copy engine (Magento's source collectors — lib/web
    minus css/docs, per-module view/base + view/<area> web files with
    i18n/<locale> overlays, theme chain web/ + <Vendor_Module>/ contexts +
    i18n overlays; _*.less partials never deploy; fileId-keyed aggregation
    where a later layer overrides the value but keeps the earliest position,
    and the deployed theme's own i18n overlays are never overridden), the
    css notation processors on every published css (VariableNotation — the
    {{base_url_path}} static-path injection that closes email-inline.css —
    then ModuleNotation Module::path → context-relative urls),
    the CssUrls package post-processor (Magento\Deploy's deploy-ONLY pass:
    a relative url() that does not resolve inside its own package is
    repointed at the parent package that owns the file — the theme ladder
    at the default locale, then Magento/base, then the same under the
    `base` area, closest ancestor first, falling back to the base-theme
    package on disk; an url that already resolves is left verbatim.
    Nothing about compiling a stylesheet reveals it, and on a real store's
    admin theme it was the last file between us and byte-parity),
    js-translation.json (the js dictionary; the literal 2-byte `[]` whenever
    no phrase translates differently — the en_US case; phrase extraction for
    locales with a non-empty dictionary is a documented gap), and
    sri-hashes.json (Magento_Csp: sha256-base64 of every deployed .js, keys
    in DEPLOYMENT order — package js, then the requirejs artifacts, then the
    bundles — PHP default json_encode with escaped slashes). Where that file
    goes depends on the store's Csp, probed per run: the newer one registers a
    package post-processor and writes one inside EVERY
    <area>/<Vendor>/<theme>/<locale> (hashing all the package's .js, the
    min-resolver included); the older collected on asset creation and wrote one
    <area>/sri-hashes.json (no min-resolver, which that mechanism never saw);
    before 2.4.7 there is no such file at all. Deployment
    order itself follows the SOURCE tree's readdir order with modules in
    REGISTRATION order (composer autoload_files.php + app/code sorted — NOT
    config.php order; only sri-hashes key order depends on it).
    --deployed-version <V> writes <static root>/deployed_version.txt with
    exactly V (the deploy's --content-version); omitted = no file, because
    the real value is a per-run timestamp and inventing one would fake a run
    that never happened. --out replaces pub/static as the static root
    (<DIR>/<area>/<Vendor>/<name>/<locale>/…). --order/--probe-dir as in
    `static bundle` (bundle-internal order only). --json prints per-theme
    placement stats (files, bytes, per-kind counts).
    --minify (also on `static deploy`) reproduces a MINIFIED deploy
    (static_deploy/minification.rs). `auto` (default) follows the store:
    dev/js/minify_files and dev/css/minify_files from config.xml,
    config.php/env.php `system` and CONFIG__* — never the database — off in
    developer mode, the `adminhtml` area reading the default scope and
    everything else the default store view, as Magento does. Every .js/.css
    then deploys as .min.js/.min.css unless a dev/<type>/minify_exclude regex
    matches its full static path; a library's shipped x.min.js twin deploys
    as-is (also under an excluded plain name), anything else is minified with
    `static minify`'s settings after the css notation passes; LESS entries
    compile then minify; requirejs-config.min.js and
    requirejs-min-resolver.min.js are minified; bundles are
    js/bundle/bundle<N>.min.js built from the minified files under their .min
    keys; the CssUrls pass signs its lookups and targets, and a
    {{base_url_path}} url to a stylesheet gains .min. `off` never minifies;
    `js`, `css` or `js,css` force those types on, for a store whose flags live
    only in the database. A file our minifier cannot process without dropping
    content (lightningcss error recovery: star hacks like `*zoom:1`, a
    truncated stylesheet) deploys UNMINIFIED under its .min name with a
    warning — Magento would fail it instead. Gated against a real minified
    deploy of blank, luma and backend with `static verify` (0 changed).
    Not modeled (documented limits): non-frontend areas, the compact/standard strategy artifacts (map.json /
    requirejs-map.js / result_map.json), non-empty js dictionaries, and the
    parent-package copy fast path (always publishes from source — byte-
    identical here; a theme inheriting a {{base_url_path}} css it does NOT
    recompile would differ, which no stock theme does).

static minify (--css <FILE> | --js <FILE>) [--out <FILE>] [--stdout]
    Minify ONE CSS or JS file — the .min.* building block of a minified
    `static deploy`, and the ONE pipeline piece that deliberately does NOT
    chase byte-parity with Magento (which uses tubalmartin/cssmin v4.1.1 and
    JShrink): a .min artifact's only contract is semantic equivalence, gated
    semantically (see static_deploy/minify.rs — the gates and the pinned
    tool versions live there).
    - CSS: lightningcss, serialization-only — StyleSheet::minify (the
      rule-merging/downleveling optimizer) is never called, targets stay
      empty (no prefix add/strip), error_recovery is ON with every recovery
      surfaced as a warning on stderr, output iterated to the printer's own
      fixpoint (re-minifying a .min.css is a no-op). Leading /*! license
      comments are kept, and an `@import url(…)` keeps its url() form (the
      deploy's CssUrls pass only sees url()).
    - JS: the oxc suite (parse → compress+mangle → codegen) pinned to an ES5
      output floor (no `??`/`?.`/template-literal injection into the AMD
      corpus), require/exports/module reserved from mangling (RequireJS
      CJS-sugar scans factory.toString() for literal require("…") calls),
      /*! and @license/@preserve comments kept, `debugger;` kept, and a
      span-precise output fixup that (a) rewrites codegen's backtick string
      quoting back to plain quotes and (b) re-expands oxc's
      `"a.b".split(".")` array substitution inside define(/require( calls so
      dependency arrays stay literally scannable.
    Default output: the input's .min.* sibling (Minification::addMinifiedSign
    naming — already-.min names are refused); --out writes an exact path;
    --stdout prints only the minified content. Parse errors exit non-zero
    with the file name on stderr.

static cssdiff <expected.css> <actual.css> [--limit <N>]
    Semantic CSS diff (order-preserving; normalizes only non-semantic formatting:
    whitespace, hex case/shorthand, leading zeros, comments). Exit 0 when
    semantically identical — every remaining finding is a real residual.

static verify --reference <DIR> --output <DIR> [--fail-on-diff] [--byte-exact-css]
              [--all] [--sample <N>]
    Diff a deployed static tree against a real `setup:static-content:deploy`
    reference — what `di verify` is to the DI half, and the gate static parity is
    accepted against. Deploy with `static deploy --out <DIR>` first, then point
    --reference at the store's `pub/static`. Differences are grouped by the
    deploy's own units (the `<area>/<Vendor>/<theme>/<locale>` packages and the
    area-level artifacts), because a whole-theme divergence names its bug while a
    flat file list does not. A css file differing only in non-semantic formatting
    is `equivalent` (clean) unless --byte-exact-css (formerly --strict, still accepted); `deployed_version.txt` is skipped
    (per-run timestamp). A package whose bundles hold exactly the same modules
    split across different files is `re-split` (clean): bundle boundaries depend
    on a `.min`-sibling cache Magento shares process-wide, so the same input can
    legitimately pack differently — the contract is the module SET, verified
    per package, and one module more or less is still a real difference.
    A minified file (.min.js/.min.css, and a minified package's bundles,
    compared by module set) whose bytes differ only because Magento minifies
    with JShrink/cssmin and we do not is `minified` (clean): both sides are
    re-minified with ours, comments dropped, and must then match (js) or leave
    the semantic css differ nothing beyond cssmin's own respellings
    (`opacity = 60` → `opacity=60`, `0%` → `0`).
    `sri-hashes.json` is checked for presence only: Magento's parallel workers
    overwrite each other's entries in it, so the reference differs between two
    runs of the same tree, and its content says nothing about ours. By default only the packages the OUTPUT contains are
    compared, so verifying a one-theme deploy against a whole `pub/static` reports
    that theme rather than every other — --all requires full coverage.
    --fail-on-diff exits non-zero on any difference.
```

## Which groups earn their keep, and in what order

The grammar absorbs everything above, but the groups differ wildly in difficulty — an
implementation-ordering concern, not a naming one:

- **Easy, no fidelity bar:** `make`, `cache`, `module`/`mode`/`maintenance`. Best early
  wins — `make` especially (template codegen; it can't produce "wrong" output the way a
  reproduction command can).
- **Medium:** `static` / `i18n` — a byte-exact oracle exists, but `static` drags in
  LESS/requirejs/minification (a large surface).
- **Hard / risky:** the `DATA` group. Creating a product/order correctly means
  replicating Magento's write logic (EAV across value tables, `url_rewrite`, sequences,
  stock items, indexer invalidation) with **no byte-exact oracle** — a fundamentally
  harder and riskier class than the reproduction commands, and where the no-bootstrap
  promise is most tempting to abandon. Lands last, and behind a clear "raw writes, you
  own the consistency" understanding.

## The global dev watcher (planned)

Bare `magecommand watch` (no group) is the dev-loop orchestrator: it watches the whole
project and, per change, regenerates the affected artifact **and** purges only the cache
that change invalidated — no bootstrap, cache cleared straight through env.php's
Redis/file backend (the config magequery already reads). The per-artifact `di watch` /
`static watch` remain scoped single-artifact watchers; `cache clean` is also usable
standalone. The change→reaction map is what makes it smart rather than a blunt
clean-everything:

| file changed | regenerate | clean cache |
|---|---|---|
| `di.xml`, PHP class ctor/hierarchy | `di compile` (incremental) | `config` |
| `layout` / `*.phtml` / `less` / `ui_component` | `static deploy` (delta) | `layout`, `block_html`, `full_page` |
| `config.xml`, `system.xml` | — | `config` |
| `i18n/*.csv` | `i18n collect` | `translate` |
