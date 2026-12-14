//! `dev upgrade`: a development `bin/magento setup:upgrade` done natively. The
//! decisions live in magequery-core's `devupgrade`; this runs them in
//! `setup:upgrade`'s order. PHP runs only for what is PHP code: the recurring
//! scripts with no native port (piped to PHP, see `dev_recurring.php`), or the
//! whole `setup:upgrade` for a schema change, patch or config import. With no PHP
//! to run, it says what is left and exits 2.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use magequery_core::Magento;
use magequery_core::devupgrade::{CacheType, ConfigPhpUpdate, DevUpgradeCheck, EnvPhpUpdate, RecurringNeed, empty_dir};

use crate::style;

/// What `Installer::cleanupGeneratedFiles` empties, unless `--keep-generated`.
const GENERATED: &[&str] = &["generated/code", "generated/metadata", "pub/static", "var/view_preprocessed"];

/// Runs the given modules' recurring scripts the way the Installer does.
const RECURRING_RUNNER: &str = include_str!("dev_recurring.php");

pub struct Options {
    pub keep_generated: bool,
    pub php_command: Option<String>,
    pub full: bool,
    pub timings: bool,
}

/// Wall time per step, for `--timings`.
struct Phases {
    last: Instant,
    list: Vec<(String, Duration)>,
}

impl Phases {
    fn new(start: Instant) -> Self {
        Self { last: start, list: Vec::new() }
    }

    /// Ends the step running since the previous mark.
    fn mark(&mut self, name: &str) {
        let now = Instant::now();
        self.list.push((name.to_owned(), now - self.last));
        self.last = now;
    }
}

/// Open the project the way the developer-mode runtime reads it. The plugin
/// list this command prefills is the one `PluginList` builds on a
/// `primary`-scope load, which reads module `global` before `primary` on
/// every platform — whatever order the installed `setup:di:compile` uses.
fn open_runtime(root: &Path) -> Result<Magento> {
    let mut opts = magequery_core::OpenOptions::default();
    opts.plugin_scope_order = Some(magequery_core::PluginScopeOrder::ModulesFirst);
    Magento::open_with_options(root, &opts).map_err(|e| anyhow!(e))
}

pub fn upgrade(root: Option<PathBuf>, json: bool, opts: &Options) -> Result<ExitCode> {
    let start = Instant::now();
    limit_threads();
    let root = root.unwrap_or_else(|| PathBuf::from("."));
    let mut mage = open_runtime(&root)?;
    if mage.info().mode.as_deref() == Some("production") {
        bail!("MAGE_MODE is production: `magecommand dev upgrade` is for development; run bin/magento setup:upgrade");
    }
    let php = php_command(mage.root(), opts.php_command.as_deref())?;
    let mut phases = Phases::new(start);
    phases.mark("open project");

    let mut needs_php: Vec<String> = Vec::new();
    let mut done: Vec<String> = Vec::new();
    if opts.full {
        needs_php.push("--full".into());
    }

    // `checkFilePermissionsForDbUpgrade`: Magento fails the upgrade on this, so
    // fail before touching anything.
    check_writable(mage.root())?;

    // 1. env.php: `DbInitStatementsCleanup`.
    match mage.cleaned_env_php().map_err(|e| anyhow!(e))? {
        EnvPhpUpdate::Unchanged => {}
        EnvPhpUpdate::Rewrite(contents) => {
            let path = mage.root().join("app/etc/env.php");
            std::fs::write(&path, contents).with_context(|| format!("writing {}", path.display()))?;
            done.push("env.php: removed the deprecated SET NAMES utf8".into());
            mage = open_runtime(&root)?;
        }
        EnvPhpUpdate::CannotReproduce(why) => needs_php.push(why),
    }
    phases.mark("env.php");

    // 2. config.php, before anything reads the module list (as Installer does).
    match mage.upgraded_config_php().map_err(|e| anyhow!(e))? {
        ConfigPhpUpdate::Unchanged => {}
        ConfigPhpUpdate::Rewrite { contents, added, removed, reordered } => {
            let path = mage.root().join("app/etc/config.php");
            std::fs::write(&path, contents).with_context(|| format!("writing {}", path.display()))?;
            let mut what = Vec::new();
            if !added.is_empty() {
                what.push(format!("added {}", added.join(", ")));
            }
            if !removed.is_empty() {
                what.push(format!("removed {}", removed.join(", ")));
            }
            if reordered {
                what.push("reordered".into());
            }
            done.push(format!("config.php: {}", what.join("; ")));
            mage = open_runtime(&root)?;
        }
        ConfigPhpUpdate::CannotReproduce(why) => needs_php.push(why),
    }
    phases.mark("config.php");

    // 3. Everything that would need PHP.
    let check = if needs_php.is_empty() {
        mage.dev_upgrade_check().map_err(|e| anyhow!(e))?
    } else {
        DevUpgradeCheck::default()
    };
    needs_php.extend(check.needs_php.iter().cloned());
    phases.mark("upgrade check");

    // 4. Caches; then the whole setup:upgrade when anything outside the
    //    recurring scripts needs PHP.
    if needs_php.is_empty() {
        match mage.clean_caches() {
            Ok(lines) => done.extend(lines),
            Err(e) => needs_php.push(e.to_string()),
        }
        phases.mark("clean caches");
    }
    if !needs_php.is_empty() {
        needs_php.extend(check.recurring_php.iter().map(|n| format!("{}: {}", n.module, n.reason)));
        let report = Report { json, done: &done, skipped: &check.recurring_skipped, start, opts, php: php.as_deref(), phases: phases.list };
        return whole_upgrade(mage.root(), php.as_deref(), opts, &needs_php, &report);
    }

    // 5. The native steps: generated files, the core recurring writes. What
    //    generated/code held is remembered first: those are the classes the
    //    store's requests ask for, which step 6 writes back fresh.
    let mut previous = Vec::new();
    if !opts.keep_generated {
        previous = generated_class_names(&mage.root().join("generated/code"));
        let mut n = 0;
        for dir in GENERATED {
            let path = mage.root().join(dir);
            n += empty_dir(&path).with_context(|| format!("emptying {}", path.display()))?;
        }
        done.push(format!("generated files: emptied {} ({n} entries)", GENERATED.join(", ")));
        phases.mark("empty generated files");
    }
    done.extend(mage.dev_upgrade_apply(&check).map_err(|e| anyhow!(e))?);
    phases.mark("native recurring work");

    // 6. The recurring scripts only PHP can run. Its boot would regenerate the
    //    code and rebuild the caches just emptied, slowly; write what it would
    //    write first. Without PHP to run, the store's next request benefits.
    let php_boots = !check.recurring_php.is_empty() && php.is_some();
    if php_boots || !opts.keep_generated {
        match prepare_runtime(&mage, previous, php_boots) {
            Ok(lines) => done.extend(lines),
            Err(why) => done.push(format!("generated code and config cache: left for PHP to build ({why})")),
        }
        phases.mark("generated code and config caches");
    }
    let report = Report { json, done: &done, skipped: &check.recurring_skipped, start, opts, php: php.as_deref(), phases: phases.list };
    if !check.recurring_php.is_empty() {
        return recurring_scripts(mage.root(), php.as_deref(), &check, &report);
    }
    let ms = start.elapsed().as_millis();
    if json {
        let out = serde_json::json!({
            "php": false,
            "php_work": "none",
            "done": done,
            "recurring_skipped": check.recurring_skipped,
            "elapsed_ms": ms,
            "timings": report.timings_json(&[], &[]),
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        report.print_done();
        println!("{}", style::pass(&format!("Nothing to upgrade; done natively in {ms} ms.")));
        report.print_timings(&[], &[]);
    }
    Ok(ExitCode::SUCCESS)
}

/// The cache entries whose rebuild dominates a cold PHP boot, computed natively:
/// `interception` (which types have plugins), as `Interception\Config\Config`
/// saves it in developer mode, and `global::DiConfig` (the merged global
/// di.xml), as `ObjectManager\ConfigLoader` does. An entry that cannot be
/// reproduced exactly is left for PHP to build.
///
/// Before that, the generated classes: those the config names and `previous`
/// (what `generated/code` held), as the autoloader would generate them. Only
/// kinds rendered byte-identical to PHP's generators are written; PHP
/// generates the rest when first asked, as it would have anyway.
fn prepare_runtime(mage: &Magento, previous: Vec<String>, caches: bool) -> std::result::Result<Vec<String>, String> {
    let (mut defs, scopes, files) =
        magecommand_engine::interception::runtime_definitions_generating(mage, mage.root(), previous)?;
    let mut lines = Vec::new();
    if !files.is_empty() {
        let base = mage.root().join("generated/code");
        write_generated(&base, &files).map_err(|e| format!("writing {}: {e}", base.display()))?;
        lines.push(format!("generated files: wrote {} natively", files.len()));
    }
    if !caches {
        return Ok(lines);
    }
    let map = magecommand_engine::interception::runtime_interception_map(&defs, &scopes);
    let mut entries = vec![(
        "interception",
        CacheType::Config,
        magequery_core::devupgrade::php_json_bool_map(map.iter().map(|(k, v)| (k.as_str(), *v))),
    )];
    let mut notes = Vec::new();
    match magecommand_engine::pluginlist::runtime_primary_plugin_list(mage, &mut defs) {
        Ok(serialized) => entries.push(("GLOBAL_PRIMARY_PLUGIN_LIST", CacheType::CompiledConfig, serialized)),
        Err(why) => notes.push(format!("config cache: GLOBAL_PRIMARY_PLUGIN_LIST left for PHP to build ({why})")),
    }
    match magecommand_engine::runtimecache::global_di_config(mage, defs) {
        Ok(serialized) => entries.push(("GLOBAL__DICONFIG", CacheType::Config, serialized)),
        Err(why) => notes.push(format!("config cache: GLOBAL__DICONFIG left for PHP to build ({why})")),
    }
    // `Event\Config\Data` caches each scope's own events.xml merge, under
    // `<scope>::event_config_cache`, in the compiled-config cache.
    let mut scopes: Vec<String> = magecommand_engine::areaconfig::AREA_CODES.iter().map(|(_, c)| c.to_string()).collect();
    scopes.extend(magecommand_engine::areaconfig::custom_area_codes(mage));
    let event_ids: Vec<(String, String)> =
        scopes.iter().map(|scope| (cache_id(&format!("{scope}::event_config_cache")), scope.clone())).collect();
    for (id, scope) in &event_ids {
        match magecommand_engine::eventconfig::event_config_json(mage, scope) {
            Ok(json) => entries.push((id.as_str(), CacheType::CompiledConfig, json)),
            Err(why) => notes.push(format!("config cache: {id} left for PHP to build ({why})")),
        }
    }
    lines.extend(mage.fill_config_cache(&entries)?);
    lines.extend(notes);
    Ok(lines)
}

/// `Cache\Core::_unifyId` minus the prefix: uppercased, every character
/// outside `[a-zA-Z0-9_]` replaced by `_`.
fn cache_id(id: &str) -> String {
    id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c.to_ascii_uppercase() } else { '_' }).collect()
}

/// The classes `generated/code` holds, named by each file's own declaration
/// (a path cannot be read back: `Io` turns `_` into a directory as well as `\`),
/// oldest first: the order PHP generated them in.
fn generated_class_names(dir: &Path) -> Vec<String> {
    use rayon::prelude::*;
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            match entry.file_type() {
                Ok(t) if t.is_dir() => walk(&path, out),
                Ok(_) if path.extension().is_some_and(|x| x == "php") => out.push(path),
                _ => {}
            }
        }
    }
    let mut files = Vec::new();
    walk(dir, &mut files);
    let mut named: Vec<(std::time::SystemTime, String)> = files
        .par_iter()
        .filter_map(|f| {
            let modified = std::fs::metadata(f).and_then(|m| m.modified()).ok()?;
            Some((modified, declared_class(&std::fs::read_to_string(f).ok()?)?))
        })
        .collect();
    named.sort();
    named.into_iter().map(|(_, name)| name).collect()
}

/// `Ns\Name` from a generated file's `namespace Ns;` and `class Name …` lines.
fn declared_class(src: &str) -> Option<String> {
    let mut namespace = None;
    for line in src.lines() {
        if let Some(ns) = line.strip_prefix("namespace ") {
            namespace = Some(ns.trim_end_matches(';').trim());
            continue;
        }
        let decl = line.trim_start_matches("abstract ").trim_start_matches("final ");
        if let Some(rest) = decl.strip_prefix("class ").or_else(|| decl.strip_prefix("interface ")) {
            let name = rest.split_whitespace().next()?;
            return Some(match namespace {
                Some(ns) => format!("{ns}\\{name}"),
                None => name.to_owned(),
            });
        }
    }
    None
}

/// Write each `(path under generated/code, bytes)` the way `Code\Generator\Io`
/// does: a temporary file renamed into place, so a concurrent request never
/// includes half a class.
fn write_generated(base: &Path, files: &[(String, String)]) -> std::io::Result<()> {
    use rayon::prelude::*;
    files.par_iter().try_for_each(|(rel, bytes)| {
        let path = base.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension(format!("php.{}.tmp", std::process::id()));
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, &path)
    })
}

/// At most 8 worker threads, unless `RAYON_NUM_THREADS` says otherwise. The
/// work here is short and allocation-bound: on a 32-core host the extra threads
/// cost more in start-up and contention for fresh memory than they add (the
/// whole command 266 ms → 185 ms measured, filling the caches).
fn limit_threads() {
    if std::env::var_os("RAYON_NUM_THREADS").is_some() {
        return;
    }
    let n = std::thread::available_parallelism().map_or(8, |n| n.get().min(8));
    // Fails only when the pool already exists; then it keeps its size.
    let _ = rayon::ThreadPoolBuilder::new().num_threads(n).build_global();
}

struct Report<'a> {
    json: bool,
    done: &'a [String],
    skipped: &'a [String],
    start: Instant,
    opts: &'a Options,
    php: Option<&'a [String]>,
    /// The native steps' wall times, in order.
    phases: Vec<(String, Duration)>,
}

/// PHP output lines that took at least this long are listed in the timings.
const SLOW_LINE: Duration = Duration::from_millis(50);

impl Report<'_> {
    fn print_done(&self) {
        for d in self.done {
            println!("{d}");
        }
        if !self.skipped.is_empty() {
            println!("{}", style::dim(&format!("recurring scripts with nothing to do: {}", self.skipped.join(", "))));
        }
    }

    /// The PHP output lines worth listing, slowest first, each with the
    /// reason PHP ran its module when the line names one
    /// (`Module 'X': running …`).
    fn slow_lines<'r>(&self, php_lines: &'r [(String, Duration)], reasons: &'r [String]) -> Vec<(&'r str, Duration, Option<&'r str>)> {
        let mut slow: Vec<(&str, Duration, Option<&str>)> = php_lines
            .iter()
            .filter(|(_, d)| *d >= SLOW_LINE)
            .map(|(line, d)| {
                let module = line.strip_prefix("Module '").and_then(|r| r.split_once('\'')).map(|(m, _)| m);
                // A module can have both kinds; pair `data recurring` with
                // the RecurringData reason and `schema recurring` with the other.
                let data = line.contains("data recurring");
                let reason = module.and_then(|m| {
                    let of_module: Vec<&str> =
                        reasons.iter().filter_map(|r| r.strip_prefix(m).and_then(|r| r.strip_prefix(": "))).collect();
                    of_module.iter().find(|r| r.contains("RecurringData") == data).or(of_module.first()).copied()
                });
                (line.as_str(), *d, reason)
            })
            .collect();
        slow.sort_by(|a, b| b.1.cmp(&a.1));
        slow
    }

    /// `--timings` for `--json`: `null` without it.
    fn timings_json(&self, php_lines: &[(String, Duration)], reasons: &[String]) -> serde_json::Value {
        if !self.opts.timings {
            return serde_json::Value::Null;
        }
        let php_total: Duration = php_lines.iter().map(|(_, d)| *d).sum();
        serde_json::json!({
            "magecommand_version": env!("CARGO_PKG_VERSION"),
            "php_command": self.php.map(|p| p.join(" ")),
            "steps_ms": self.phases.iter().map(|(n, d)| serde_json::json!([n, d.as_millis()])).collect::<Vec<_>>(),
            "php_ms": php_total.as_millis(),
            "php_reasons": reasons,
            "php_lines_ms": self.slow_lines(php_lines, reasons).iter()
                .map(|(l, d, r)| serde_json::json!({"line": l, "ms": d.as_millis(), "reason": r}))
                .collect::<Vec<_>>(),
            "total_ms": self.start.elapsed().as_millis(),
        })
    }

    /// `--timings` for people: to stderr, after the run.
    fn print_timings(&self, php_lines: &[(String, Duration)], reasons: &[String]) {
        if !self.opts.timings {
            return;
        }
        let php = self.php.map(|p| p.join(" ")).unwrap_or_else(|| "none".to_owned());
        eprintln!();
        eprintln!("timings (magecommand {}, php: {php}):", env!("CARGO_PKG_VERSION"));
        for (name, d) in &self.phases {
            eprintln!("  {:>7} ms  {name}", d.as_millis());
        }
        if !php_lines.is_empty() {
            let total: Duration = php_lines.iter().map(|(_, d)| *d).sum();
            eprintln!("  {:>7} ms  PHP", total.as_millis());
        }
        eprintln!("  {:>7} ms  total", self.start.elapsed().as_millis());
        if !reasons.is_empty() {
            eprintln!("why PHP ran:");
            for r in reasons {
                eprintln!("  {r}");
            }
        }
        let slow = self.slow_lines(php_lines, reasons);
        if !slow.is_empty() {
            eprintln!("PHP time by output line (from the line until the next, {} ms or more):", SLOW_LINE.as_millis());
            for (line, d, reason) in slow {
                match reason {
                    Some(r) => eprintln!("  {:>7} ms  {line}  [{r}]", d.as_millis()),
                    None => eprintln!("  {:>7} ms  {line}", d.as_millis()),
                }
            }
        }
    }
}

/// Runs PHP. With `--timings` its stdout is read line by line (and passed
/// on), each line timed until the next one; the time before the first line
/// is PHP's boot. Without, PHP keeps the terminal as before.
fn run_php(mut cmd: Command, stdin: Option<&str>, report: &Report) -> Result<(std::process::ExitStatus, Vec<(String, Duration)>)> {
    if stdin.is_some() {
        cmd.stdin(Stdio::piped());
    }
    if !report.opts.timings {
        if report.json {
            cmd.stdout(std::io::stderr());
        }
        let mut child = cmd.spawn()?;
        if let Some(input) = stdin {
            child.stdin.take().context("PHP's stdin")?.write_all(input.as_bytes()).context("piping to PHP")?;
        }
        return Ok((child.wait()?, Vec::new()));
    }
    cmd.stdout(Stdio::piped());
    let mut child = cmd.spawn()?;
    if let Some(input) = stdin {
        child.stdin.take().context("PHP's stdin")?.write_all(input.as_bytes()).context("piping to PHP")?;
    }
    let stdout = child.stdout.take().context("PHP's stdout")?;
    let mut lines = Vec::new();
    let mut label = "(PHP boot, before its first line of output)".to_owned();
    let mut last = Instant::now();
    // PHP's output is passed on byte for byte (it need not be UTF-8); only
    // the timing labels are decoded, lossily.
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line).context("reading PHP's output")? == 0 {
            break;
        }
        let forwarded = if report.json {
            let mut err = std::io::stderr().lock();
            err.write_all(&line).and_then(|()| err.flush())
        } else {
            let mut out = std::io::stdout().lock();
            out.write_all(&line).and_then(|()| out.flush())
        };
        forwarded.context("passing on PHP's output")?;
        let now = Instant::now();
        let text = String::from_utf8_lossy(&line).trim().to_owned();
        lines.push((std::mem::replace(&mut label, text), now - last));
        last = now;
    }
    let status = child.wait()?;
    lines.push((label, last.elapsed()));
    Ok((status, lines))
}

/// How to run PHP, when something has to: `--php-command`, else
/// `MAGECOMMAND_PHP_COMMAND`, else `bougie run -- php` in a bougie project,
/// else `php` from PATH. `None` when there is none.
fn php_command(root: &Path, explicit: Option<&str>) -> Result<Option<Vec<String>>> {
    let explicit = explicit
        .map(str::to_owned)
        .or_else(|| std::env::var("MAGECOMMAND_PHP_COMMAND").ok().filter(|v| !v.trim().is_empty()));
    if let Some(cmd) = explicit {
        let words: Vec<String> = cmd.split_whitespace().map(str::to_owned).collect();
        if words.is_empty() {
            bail!("--php-command is empty");
        }
        return Ok(Some(words));
    }
    if root.join("bougie.toml").is_file() && on_path("bougie") {
        return Ok(Some(["bougie", "run", "--", "php"].map(str::to_owned).to_vec()));
    }
    Ok(on_path("php").then(|| vec!["php".to_owned()]))
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
}

/// Without PHP: say what is left, exit 2 (work to do).
fn no_php(report: &Report, work: &str, reasons: &[String], recurring: &[RecurringNeed]) -> Result<ExitCode> {
    let ms = report.start.elapsed().as_millis();
    if report.json {
        let out = serde_json::json!({
            "php": false,
            "php_work": work,
            "php_missing": true,
            "needs_php": reasons,
            "recurring_php": recurring,
            "done": report.done,
            "recurring_skipped": report.skipped,
            "elapsed_ms": ms,
            "timings": report.timings_json(&[], reasons),
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        report.print_done();
        report.print_timings(&[], reasons);
        eprintln!("{}", style::warn(&format!("PHP is needed for {work}, and none was found:")));
        for r in reasons {
            eprintln!("  {r}");
        }
        eprintln!(
            "{}",
            style::dim(
                "Pass --php-command (or MAGECOMMAND_PHP_COMMAND), work in a bougie project, or put php on PATH; \
                 or run bin/magento setup:upgrade yourself."
            )
        );
    }
    Ok(ExitCode::from(2))
}

/// Run the given modules' recurring scripts in PHP (the rest is done).
fn recurring_scripts(root: &Path, php: Option<&[String]>, check: &DevUpgradeCheck, report: &Report) -> Result<ExitCode> {
    let reasons: Vec<String> = check.recurring_php.iter().map(|n| format!("{}: {}", n.module, n.reason)).collect();
    let Some(php) = php else {
        return no_php(report, "recurring setup scripts", &reasons, &check.recurring_php);
    };
    if !report.json {
        report.print_done();
        eprintln!("{}", style::warn("recurring setup scripts need PHP:"));
        for r in &reasons {
            eprintln!("  {r}");
        }
    }
    let modules = serde_json::to_string(&check.recurring_modules())?;
    let mut cmd = Command::new(&php[0]);
    cmd.args(&php[1..]).arg("--").arg(&modules).current_dir(root);
    // Keep stdout for the JSON report; PHP's output goes to stderr then.
    let (status, lines) = run_php(cmd, Some(RECURRING_RUNNER), report)
        .with_context(|| format!("running the recurring runner with {}", php.join(" ")))?;
    finish(report, "recurring setup scripts", &reasons, Some(&check.recurring_php), status, &lines)
}

/// The whole `setup:upgrade`, terminal attached, after saying why.
fn whole_upgrade(
    root: &Path,
    php: Option<&[String]>,
    opts: &Options,
    reasons: &[String],
    report: &Report,
) -> Result<ExitCode> {
    let Some(php) = php else {
        return no_php(report, "setup:upgrade", reasons, &[]);
    };
    let mut cmd = Command::new(&php[0]);
    cmd.args(&php[1..]).arg("bin/magento").arg("setup:upgrade").current_dir(root);
    if opts.keep_generated {
        cmd.arg("--keep-generated");
    }
    if !report.json {
        report.print_done();
        eprintln!("{}", style::warn("setup:upgrade needs PHP:"));
        for r in reasons {
            eprintln!("  {r}");
        }
    }
    let (status, lines) =
        run_php(cmd, None, report).with_context(|| format!("running {} bin/magento setup:upgrade", php.join(" ")))?;
    finish(report, "setup:upgrade", reasons, None, status, &lines)
}

fn finish(
    report: &Report,
    work: &str,
    reasons: &[String],
    recurring: Option<&[RecurringNeed]>,
    status: std::process::ExitStatus,
    php_lines: &[(String, Duration)],
) -> Result<ExitCode> {
    let ms = report.start.elapsed().as_millis();
    if report.json {
        let out = serde_json::json!({
            "php": true,
            "php_work": work,
            "needs_php": reasons,
            "recurring_php": recurring.unwrap_or_default(),
            "done": report.done,
            "recurring_skipped": report.skipped,
            "php_exit_code": status.code(),
            "elapsed_ms": ms,
            "timings": report.timings_json(php_lines, reasons),
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        if status.success() {
            eprintln!("{}", style::pass(&format!("Done in {ms} ms ({work} in PHP).")));
        } else {
            eprintln!("{}", style::warn(&format!("{work} failed in PHP after {ms} ms")));
        }
        report.print_timings(php_lines, reasons);
    }
    Ok(match status.code() {
        Some(0) => ExitCode::SUCCESS,
        Some(c) => ExitCode::from(u8::try_from(c).unwrap_or(1)),
        None => ExitCode::FAILURE,
    })
}

/// `FilePermissions::getMissingWritableDirectoriesForDbUpgrade`: app/etc and var
/// must be writable. Only when one is not does Magento look inside it, two levels
/// deep (var/session excluded, symlinks ignored), and only report it when something
/// there is not writable either.
fn check_writable(root: &Path) -> Result<()> {
    let mut missing = Vec::new();
    for dir in ["app/etc", "var"] {
        let path = root.join(dir);
        if is_writable_dir(&path) {
            continue;
        }
        if !children_writable(&path, &root.join("var/session"), 0) {
            missing.push(path.display().to_string());
        }
    }
    if missing.is_empty() {
        Ok(())
    } else {
        bail!("Missing write permissions to the following paths:\n{}", missing.join("\n"))
    }
}

fn is_writable_dir(path: &Path) -> bool {
    path.is_dir() && access(path, libc_flags::R_OK) && access(path, libc_flags::W_OK)
}

fn children_writable(dir: &Path, excluded: &Path, depth: usize) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    let mut ok = true;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.starts_with(excluded) {
            continue;
        }
        let is_link = entry.file_type().is_ok_and(|t| t.is_symlink());
        if !is_link && !access(&path, libc_flags::W_OK) {
            ok = false;
        }
        if depth < 1 && !is_link && path.is_dir() && !children_writable(&path, excluded, depth + 1) {
            ok = false;
        }
    }
    ok
}

#[cfg(unix)]
mod libc_flags {
    pub const R_OK: i32 = libc::R_OK;
    pub const W_OK: i32 = libc::W_OK;
}
#[cfg(not(unix))]
mod libc_flags {
    pub const R_OK: i32 = 4;
    pub const W_OK: i32 = 2;
}

/// PHP's is_writable()/is_readable(): access(2).
#[cfg(unix)]
fn access(path: &Path, mode: i32) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
    unsafe { libc::access(c.as_ptr(), mode) == 0 }
}

#[cfg(not(unix))]
fn access(path: &Path, mode: i32) -> bool {
    std::fs::metadata(path).is_ok_and(|m| mode != libc_flags::W_OK || !m.permissions().readonly())
}
