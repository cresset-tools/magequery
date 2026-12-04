//! `magecommand static verify` — diff a deployed static tree against a real
//! `setup:static-content:deploy` reference, the oracle harness the DI half has
//! had since M0 (`magecommand di verify`) and this half never did.
//!
//! ## Why this exists
//!
//! The unit and fixture suites are green whether or not the deploy is faithful:
//! they exercise pure functions, not a whole package. Every parity defect found
//! so far — `sri-hashes.json` written in the wrong place for the store, language
//! packs missing from the js dictionary, PHP float printing, `GLOB_NOSORT`
//! registration order, a Hyvä plugin dropping `tailwind/` — was invisible to
//! them and visible only in a full-tree diff against a real deploy. This turns
//! that diff into a command, so the parity is reproducible and can gate CI.
//!
//! ## Shape
//!
//! Deliberately the same as `di verify`: compare two trees that already exist,
//! rather than running a deploy. The caller deploys with `--out <DIR>` and
//! points `--reference` at the real `pub/static`. That keeps verification
//! independent of a live store, and lets a captured reference tree be archived
//! and re-used.
//!
//! ## Buckets
//!
//! Files are grouped into the deploy's own units — `<area>/<Vendor>/<theme>/
//! <locale>` packages, plus any area-level artifacts and the run-level
//! `deployed_version.txt` — because "12 files differ" is not actionable while
//! "every file under one theme differs" names the bug. A per-package
//! `sri-hashes.json` buckets with the package it covers (5 segments), and an
//! older store's `<area>/sri-hashes.json` with its area (2) — see
//! [`super::files::SriLayout`].
//!
//! `deployed_version.txt` holds a per-run timestamp, so it is never a
//! difference worth reporting and is excluded from the comparison entirely.
//!
//! A changed `.css` is re-checked with [`super::cssdiff`]: one that differs only
//! in non-semantic formatting is reported as `equivalent`, not `changed`. That
//! mirrors `di verify`'s `reordered` bucket — a real difference in bytes, but
//! not one that changes behavior, so it does not make the report unclean unless
//! `--byte-exact-css` asks for identical bytes.
//!
//! `sri-hashes.json` is checked for presence only, never for content. Magento's
//! own copy differs from run to run of the same tree: its parallel workers each
//! load, merge and save the shared file, so the last save drops what the others
//! wrote, and it hashes bundles whose split shifts with the filesystem. Matching
//! the reference therefore said more about the reference than about our deploy.
//! Ours hashes the files it wrote, so it covers every one of them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Written once per run with a timestamp value, so it can never match and says
/// nothing about fidelity.
const RUN_SCOPED: &str = "deployed_version.txt";

/// Which deploy unit a file belongs to.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Bucket {
    /// A theme package: `<area>/<Vendor>/<theme>/<locale>`.
    Package(String),
    /// An area-level artifact — an older store's `<area>/sri-hashes.json`.
    Area(String),
    /// Anything outside both shapes — reported rather than silently pooled.
    Other,
}

impl Bucket {
    /// Classify a static-root-relative path.
    fn of(rel: &str) -> Bucket {
        let seg: Vec<&str> = rel.split('/').collect();
        // `<area>/<Vendor>/<theme>/<locale>/…` — a package needs a file under it.
        if seg.len() > 4 {
            return Bucket::Package(seg[..4].join("/"));
        }
        // `<area>/<file>` — an area-level artifact.
        if seg.len() == 2 {
            return Bucket::Area(seg[0].to_string());
        }
        Bucket::Other
    }

    /// The label used in reports.
    pub fn label(&self) -> String {
        match self {
            Bucket::Package(p) => p.clone(),
            Bucket::Area(a) => format!("{a} (area artifacts)"),
            Bucket::Other => "(unclassified)".to_string(),
        }
    }
}

/// One bucket's tally.
#[derive(Debug, Default, Clone)]
pub struct BucketReport {
    /// In the reference, absent from ours.
    pub missing: Vec<String>,
    /// In ours, absent from the reference — invented files.
    pub extra: Vec<String>,
    /// Present in both, bytes differ, and the difference is real.
    pub changed: Vec<String>,
    /// Present in both, bytes differ, but a semantic CSS diff finds nothing —
    /// formatting only. Clean unless `byte_exact_css`.
    pub equivalent: Vec<String>,
    /// Bundle files whose only difference is WHICH bundle each module landed
    /// in — see [`bundle_scope_equivalent`]. Clean, and not affected by
    /// `byte_exact_css`: the modules and their sources are identical, so there is no
    /// stricter reading under which these are a defect.
    pub resplit: Vec<String>,
    /// Minified files (`.min.js`, `.min.css`, a minified package's bundles)
    /// whose bytes differ only because the minifiers do: re-minifying both
    /// sides with ours gives the same js, or css the semantic differ finds
    /// nothing in — see [`minified_equivalent`]. Clean: byte parity with
    /// JShrink/cssmin is a non-goal ([`super::minify`]).
    pub minified: Vec<String>,
    /// `sri-hashes.json` files both sides have, whose content is not compared
    /// — see the module docs. A missing or extra one is still reported.
    pub sri_unchecked: Vec<String>,
    /// Present in both, byte-identical.
    pub identical: usize,
}

impl BucketReport {
    /// Files the reference has in this bucket.
    pub fn reference_total(&self) -> usize {
        self.identical
            + self.changed.len()
            + self.equivalent.len()
            + self.resplit.len()
            + self.minified.len()
            + self.sri_unchecked.len()
            + self.missing.len()
    }

    fn is_clean(&self, byte_exact_css: bool) -> bool {
        self.missing.is_empty()
            && self.extra.is_empty()
            && self.changed.is_empty()
            && (!byte_exact_css || self.equivalent.is_empty())
    }
}

/// The whole comparison, bucket by bucket in path order.
#[derive(Debug, Default)]
pub struct VerifyReport {
    pub buckets: Vec<(Bucket, BucketReport)>,
    /// Packages the reference has that the output does not contain at all —
    /// i.e. simply not part of this deploy. Reported, never counted as
    /// missing files, unless the caller asked for full coverage.
    pub not_deployed: Vec<Bucket>,
    /// Byte-exact required (`equivalent` counts as a difference).
    pub byte_exact_css: bool,
}

impl VerifyReport {
    /// Sum across buckets.
    pub fn totals(&self) -> BucketReport {
        let mut t = BucketReport::default();
        for (_, b) in &self.buckets {
            t.missing.extend(b.missing.iter().cloned());
            t.extra.extend(b.extra.iter().cloned());
            t.changed.extend(b.changed.iter().cloned());
            t.equivalent.extend(b.equivalent.iter().cloned());
            t.resplit.extend(b.resplit.iter().cloned());
            t.minified.extend(b.minified.iter().cloned());
            t.sri_unchecked.extend(b.sri_unchecked.iter().cloned());
            t.identical += b.identical;
        }
        t
    }

    /// Does our tree reproduce the reference?
    pub fn is_clean(&self) -> bool {
        self.buckets.iter().all(|(_, b)| b.is_clean(self.byte_exact_css))
    }
}

/// Errors the comparison itself can raise (a missing tree, unreadable dir).
pub type VerifyError = super::less::LessDeployError;

fn err(message: String) -> VerifyError {
    VerifyError { entry: None, module: None, file: None, message }
}

/// Every file under `root`, as static-root-relative path → absolute path.
/// `BTreeMap` keeps the report deterministic regardless of readdir order.
fn collect(root: &Path) -> Result<BTreeMap<String, PathBuf>, VerifyError> {
    let mut out = BTreeMap::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let rd = std::fs::read_dir(&dir)
            .map_err(|e| err(format!("read dir {}: {e}", dir.display())))?;
        for entry in rd {
            let entry = entry.map_err(|e| err(format!("read dir {}: {e}", dir.display())))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
            let ty = entry
                .file_type()
                .map_err(|e| err(format!("stat {}: {e}", entry.path().display())))?;
            if ty.is_dir() {
                stack.push((entry.path(), rel));
            } else if rel != RUN_SCOPED {
                out.insert(rel, entry.path());
            }
        }
    }
    Ok(out)
}

/// Are two files byte-identical? Compares length first, then contents.
fn same_bytes(a: &Path, b: &Path) -> Result<bool, VerifyError> {
    let (ma, mb) = (
        std::fs::metadata(a).map_err(|e| err(format!("stat {}: {e}", a.display())))?,
        std::fs::metadata(b).map_err(|e| err(format!("stat {}: {e}", b.display())))?,
    );
    if ma.len() != mb.len() {
        return Ok(false);
    }
    let (ca, cb) = (
        std::fs::read(a).map_err(|e| err(format!("read {}: {e}", a.display())))?,
        std::fs::read(b).map_err(|e| err(format!("read {}: {e}", b.display())))?,
    );
    Ok(ca == cb)
}

/// Does a changed `.css` differ only in non-semantic formatting? Non-UTF-8 or
/// non-css files are never equivalent.
fn css_equivalent(rel: &str, a: &Path, b: &Path) -> bool {
    if !rel.ends_with(".css") {
        return false;
    }
    let (Ok(x), Ok(y)) = (std::fs::read(a), std::fs::read(b)) else {
        return false;
    };
    let (Ok(x), Ok(y)) = (String::from_utf8(x), String::from_utf8(y)) else {
        return false;
    };
    super::cssdiff::diff(&x, &y).is_clean()
}

/// Does a changed minified file differ only by minifier? Both sides are
/// re-minified with ours: JS must then match byte for byte (oxc's output is a
/// function of the AST, and JShrink only strips whitespace and comments), CSS
/// must leave the semantic differ nothing to report (lightningcss reprints
/// both sides in one canonical spelling, which absorbs cssmin's rewrites).
fn minified_equivalent(rel: &str, a: &Path, b: &Path) -> bool {
    if !super::minification::Minification::is_minified_filename(rel) {
        return false;
    }
    let (Ok(x), Ok(y)) = (std::fs::read(a), std::fs::read(b)) else {
        return false;
    };
    let (Ok(x), Ok(y)) = (String::from_utf8(x), String::from_utf8(y)) else {
        return false;
    };
    if rel.ends_with(".js") {
        js_equivalent(&x, &y, rel)
    } else if rel.ends_with(".css") {
        match (super::minify::minify_css(&x), super::minify::minify_css(&y)) {
            (Ok(p), Ok(q)) => super::cssdiff::diff(&p.css, &q.css)
                .findings
                .iter()
                .all(cssmin_respelling),
            _ => false,
        }
    } else {
        false
    }
}

/// A declaration cssmin respells in a way lightningcss cannot absorb: it drops
/// the spaces around `=` in a legacy IE value (`alpha(opacity = 60)` →
/// `alpha(opacity=60)`), and writes a whole-value `0%` as `0`. Neither carries
/// meaning in the declarations it does this to, so the values are compared
/// without them; anything else is a real finding.
fn cssmin_respelling(finding: &super::cssdiff::Finding) -> bool {
    let super::cssdiff::Finding::DeclChanged { expected, actual, .. } = finding else {
        return false;
    };
    let squeeze = |v: &str| {
        let mut out = String::with_capacity(v.len());
        for part in v.split('=') {
            if !out.is_empty() {
                out.truncate(out.trim_end().len());
                out.push('=');
                out.push_str(part.trim_start());
            } else {
                out.push_str(part);
            }
        }
        out
    };
    // cssmin also writes a zero percentage as a bare `0` (`margin-left: 0%`).
    let zero = |v: &str| if v == "0%" { "0".to_string() } else { v.to_string() };
    squeeze(&zero(expected)) == squeeze(&zero(actual))
}

/// Two scripts minify to the same bytes.
fn js_equivalent(x: &str, y: &str, name: &str) -> bool {
    x == y
        || matches!(
            (super::minify::minify_js_canonical(x, name), super::minify::minify_js_canonical(y, name)),
            (Ok(p), Ok(q)) if p == q
        )
}

/// Whether a MINIFIED package's bundles hold the same modules with equivalent
/// sources. Their split points follow the minified sizes, which differ between
/// minifiers, so which bundle a module lands in is not compared — only the
/// union, as [`bundle_scope_equivalent`] does for the cache-scope case.
fn minified_bundles_equivalent(reference: &Path, output: &Path, package: &str) -> bool {
    let want = bundle_modules(&reference.join(package).join("js/bundle"));
    let got = bundle_modules(&output.join(package).join("js/bundle"));
    if want.is_empty() || want.len() != got.len() {
        return false;
    }
    let decode = |raw: &str| serde_json::from_str::<String>(&format!("\"{raw}\"")).ok();
    want.iter().all(|(name, source)| {
        let Some(ours) = got.get(name) else { return false };
        if ours == source {
            return true;
        }
        match (decode(source), decode(ours)) {
            (Some(x), Some(y)) if name.ends_with(".js") => js_equivalent(&x, &y, name),
            _ => false,
        }
    })
}

/// Compare our deployed tree against a real-deploy reference.
///
/// Both paths are static ROOTS (the `pub/static` equivalent), so the relative
/// paths carry `<area>/<Vendor>/<theme>/<locale>/…` and bucket naturally.
/// `require_full_coverage` decides what a package present only in the
/// reference means. A partial deploy (one theme, one locale) is the normal
/// case — verifying it should compare what it produced, not drown the report
/// in thousands of files belonging to packages the caller never asked for. So
/// by default such packages are listed as `not_deployed` and skipped; with
/// full coverage they count as missing, which is what verifying a COMPLETE
/// deploy means.
/// Every module a package's bundles define, as `name -> source literal`.
///
/// The bundles are RequireJS config maps: `"Vendor_Module/js/thing.js":
/// "<source>"`. Which bundle a module lands in is a size-capped split, so the
/// interesting content is the union across the package, not the per-file bytes.
fn bundle_modules(bundle_dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(bundle_dir) else { return out };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("bundle") && n.ends_with(".js"))
        })
        .collect();
    files.sort();
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        let b = text.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] != b'"' {
                i += 1;
                continue;
            }
            // A quoted string: `"…"`, backslash-escaped.
            let Some(end) = quoted_end(b, i) else { break };
            // A module entry is `"<name>":"<source>"`; anything else is skipped
            // and rescanned from just after this string.
            if b.get(end + 1) == Some(&b':') && b.get(end + 2) == Some(&b'"') {
                let Some(src_end) = quoted_end(b, end + 2) else { break };
                let name = &text[i + 1..end];
                out.entry(name.to_owned())
                    .or_insert_with(|| text[end + 3..src_end].to_owned());
                i = src_end + 1;
            } else {
                i = end + 1;
            }
        }
    }
    out
}

/// Index of the closing quote of the string opening at `start`, honouring
/// backslash escapes.
fn quoted_end(b: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'"' => return Some(i),
            _ => i += 1,
        }
    }
    None
}

/// Whether a package's bundle differences are only the `.min`-sibling cache
/// SCOPE, not a defect.
///
/// Magento shares one `.min`-sibling cache across a whole
/// `setup:static-content:deploy` process, so in a combined multi-locale
/// invocation the first locale poisons the plain name for every later one — its
/// bundles then drop files a solo deploy of that same locale keeps. magecommand
/// scopes the cache per `(area, locale)`, which is deterministic and equals N
/// separate deploys. Neither output is wrong: a module dropped from the bundle
/// is fetched from its `.min` sibling, which is deployed either way.
///
/// Claimed only on positive evidence, so a genuine bundling defect still fails:
///
/// - every module the reference bundles must be in ours with byte-identical
///   source (a MISSING module is a real defect, never this);
/// - every module we bundle that the reference does not must have a deployed
///   `.min` sibling — the only reason the reference could have dropped it.
fn bundle_scope_equivalent(reference: &Path, output: &Path, package: &str) -> bool {
    let want = bundle_modules(&reference.join(package).join("js/bundle"));
    let got = bundle_modules(&output.join(package).join("js/bundle"));
    if want.is_empty() || got.is_empty() {
        return false;
    }
    for (name, source) in &want {
        if got.get(name) != Some(source) {
            return false;
        }
    }
    got.keys().filter(|n| !want.contains_key(*n)).all(|name| {
        name.strip_suffix(".js").is_some_and(|stem| {
            output.join(package).join(format!("{stem}.min.js")).is_file()
        })
    })
}

/// Is `rel` an integrity file, area- or package-level?
fn is_sri_file(rel: &str) -> bool {
    rel.rsplit('/').next() == Some("sri-hashes.json")
}

/// Is `rel` one of a package's bundle files?
fn is_bundle_file(rel: &str) -> bool {
    rel.contains("/js/bundle/")
        && rel.rsplit('/').next().is_some_and(|n| n.starts_with("bundle") && n.ends_with(".js"))
}

pub fn verify(
    reference: &Path,
    output: &Path,
    byte_exact_css: bool,
    require_full_coverage: bool,
) -> Result<VerifyReport, VerifyError> {
    if !reference.is_dir() {
        return Err(err(format!("reference is not a directory: {}", reference.display())));
    }
    if !output.is_dir() {
        return Err(err(format!("output is not a directory: {}", output.display())));
    }
    let want = collect(reference)?;
    let got = collect(output)?;

    // Which packages does the output actually contain?
    let produced: BTreeSet<Bucket> = got.keys().map(|r| Bucket::of(r)).collect();

    let mut buckets: BTreeMap<Bucket, BucketReport> = BTreeMap::new();
    let mut not_deployed: BTreeSet<Bucket> = BTreeSet::new();
    for (rel, a) in &want {
        let bucket = Bucket::of(rel);
        if !require_full_coverage && !produced.contains(&bucket) {
            not_deployed.insert(bucket);
            continue;
        }
        let b_entry = buckets.entry(bucket).or_default();
        match got.get(rel) {
            None => b_entry.missing.push(rel.clone()),
            Some(_) if is_sri_file(rel) => b_entry.sri_unchecked.push(rel.clone()),
            Some(b) => {
                if same_bytes(a, b)? {
                    b_entry.identical += 1;
                } else if css_equivalent(rel, a, b) {
                    b_entry.equivalent.push(rel.clone());
                } else if !is_bundle_file(rel) && minified_equivalent(rel, a, b) {
                    b_entry.minified.push(rel.clone());
                } else {
                    b_entry.changed.push(rel.clone());
                }
            }
        }
    }
    let known: BTreeSet<&String> = want.keys().collect();
    for rel in got.keys() {
        if !known.contains(rel) {
            buckets.entry(Bucket::of(rel)).or_default().extra.push(rel.clone());
        }
    }

    // Bundle re-splits: a package whose ONLY differing files are bundles, and
    // whose bundled modules are the same or a superset with identical sources,
    // differs by the `.min`-sibling cache scope alone.
    for (bucket, entry) in buckets.iter_mut() {
        let Bucket::Package(package) = bucket else { continue };
        // Only the BUNDLE files move: whatever else differs in the package (css,
        // say) is an unrelated cause and must keep failing on its own merits.
        let touches_bundles = entry
            .changed
            .iter()
            .chain(entry.extra.iter())
            .chain(entry.missing.iter())
            .any(|r| is_bundle_file(r));
        if !touches_bundles {
            continue;
        }
        // A minified package's bundles are `bundle<N>.min.js`; theirs and ours
        // split differently by construction.
        let minified = entry
            .changed
            .iter()
            .chain(entry.extra.iter())
            .chain(entry.missing.iter())
            .filter(|r| is_bundle_file(r))
            .all(|r| super::minification::Minification::is_minified_filename(r));
        let into_minified = minified && minified_bundles_equivalent(reference, output, package);
        if !into_minified && !bundle_scope_equivalent(reference, output, package) {
            continue;
        }
        for list in [&mut entry.changed, &mut entry.extra, &mut entry.missing] {
            let (bundles, rest): (Vec<String>, Vec<String>) =
                list.drain(..).partition(|r| is_bundle_file(r));
            if into_minified {
                entry.minified.extend(bundles);
            } else {
                entry.resplit.extend(bundles);
            }
            *list = rest;
        }
        entry.resplit.sort();
        entry.minified.sort();
    }

    Ok(VerifyReport {
        buckets: buckets.into_iter().collect(),
        not_deployed: not_deployed.into_iter().collect(),
        byte_exact_css,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(root: &Path, rel: &str, body: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }

    /// Paths bucket into the deploy's own units, so a report names the theme
    /// rather than listing loose files.
    #[test]
    fn paths_bucket_by_package_and_area() {
        assert_eq!(
            Bucket::of("frontend/Magento/blank/nl_NL/css/styles-m.css"),
            Bucket::Package("frontend/Magento/blank/nl_NL".into())
        );
        assert_eq!(
            Bucket::of("frontend/Magento/blank/nl_NL/Magento_Ui/js/x.js"),
            Bucket::Package("frontend/Magento/blank/nl_NL".into())
        );
        assert_eq!(Bucket::of("frontend/sri-hashes.json"), Bucket::Area("frontend".into()));
        assert_eq!(Bucket::of("stray.txt"), Bucket::Other);
    }

    /// An identical pair of trees is clean, and `deployed_version.txt` is
    /// ignored on both sides — its value is a per-run timestamp.
    #[test]
    fn identical_trees_are_clean_and_ignore_the_run_version() {
        let td = tempfile::tempdir().unwrap();
        let (a, b) = (td.path().join("ref"), td.path().join("out"));
        for root in [&a, &b] {
            w(root, "frontend/Magento/blank/nl_NL/css/x.css", ".a{color:red}");
            w(root, "frontend/sri-hashes.json", "{}");
        }
        w(&a, RUN_SCOPED, "1784729141");
        w(&b, RUN_SCOPED, "9999999999");

        let r = verify(&a, &b, false, false).unwrap();
        assert!(r.is_clean(), "{r:?}");
        assert_eq!(r.totals().identical, 1);
        assert_eq!(r.totals().sri_unchecked, vec!["frontend/sri-hashes.json".to_string()]);
    }

    /// Missing, extra and changed files land in their own package's bucket.
    #[test]
    fn differences_are_reported_under_their_package() {
        let td = tempfile::tempdir().unwrap();
        let (a, b) = (td.path().join("ref"), td.path().join("out"));
        w(&a, "frontend/Magento/blank/nl_NL/css/x.css", ".a{color:red}");
        w(&a, "frontend/Magento/blank/nl_NL/js/gone.js", "//");
        w(&b, "frontend/Magento/blank/nl_NL/css/x.css", ".a{color:blue}");
        w(&b, "frontend/Magento/blank/nl_NL/js/new.js", "//");

        let r = verify(&a, &b, false, false).unwrap();
        assert!(!r.is_clean());
        let (bucket, rep) = &r.buckets[0];
        assert_eq!(bucket.label(), "frontend/Magento/blank/nl_NL");
        assert_eq!(rep.changed, vec!["frontend/Magento/blank/nl_NL/css/x.css"]);
        assert_eq!(rep.missing, vec!["frontend/Magento/blank/nl_NL/js/gone.js"]);
        assert_eq!(rep.extra, vec!["frontend/Magento/blank/nl_NL/js/new.js"]);
    }

    /// Build a package whose bundles hold `mods`, plus a deployed `.min`
    /// sibling for each name in `min_siblings`.
    fn bundle_pkg(root: &Path, mods: &[(&str, &str)], min_siblings: &[&str]) {
        const PKG: &str = "adminhtml/Magento/backend/nl_NL";
        // Two bundles, so a differing split is representable.
        for (n, chunk) in mods.chunks(2).enumerate() {
            let body: Vec<String> =
                chunk.iter().map(|(k, v)| format!("\"{k}\":\"{v}\"")).collect();
            w(
                root,
                &format!("{PKG}/js/bundle/bundle{n}.js"),
                &format!("require.config({{\"bundles\":{{\"x\":{{{}}}}}}});", body.join(",")),
            );
        }
        for name in min_siblings {
            let stem = name.strip_suffix(".js").unwrap();
            w(root, &format!("{PKG}/{stem}.min.js"), "// minified\n");
        }
    }

    /// The combined-invocation case: Magento shares one `.min`-sibling cache
    /// across a multi-locale run, so its bundles DROP files a per-locale deploy
    /// keeps. Ours is a superset with identical sources and every extra has a
    /// deployed `.min` sibling — same modules, different split, both correct.
    #[test]
    fn a_superset_bundle_split_with_min_siblings_is_a_resplit() {
        let td = tempfile::tempdir().unwrap();
        let (r, o) = (td.path().join("ref"), td.path().join("out"));
        bundle_pkg(&r, &[("A_M/js/a.js", "srcA"), ("A_M/js/b.js", "srcB")], &["A_M/js/c.js"]);
        bundle_pkg(
            &o,
            &[("A_M/js/a.js", "srcA"), ("A_M/js/b.js", "srcB"), ("A_M/js/c.js", "srcC")],
            &["A_M/js/c.js"],
        );

        let rep = verify(&r, &o, false, false).unwrap().totals();
        assert!(rep.changed.is_empty(), "bundles must not be `changed`: {:?}", rep.changed);
        assert!(rep.extra.is_empty(), "the extra bundle must not be `extra`: {:?}", rep.extra);
        assert!(!rep.resplit.is_empty(), "it must be reported as a re-split");
    }

    /// Negative control: a module the reference bundles and we do NOT is a real
    /// defect — the split explanation must not cover it.
    #[test]
    fn a_missing_bundled_module_is_never_a_resplit() {
        let td = tempfile::tempdir().unwrap();
        let (r, o) = (td.path().join("ref"), td.path().join("out"));
        bundle_pkg(&r, &[("A_M/js/a.js", "srcA"), ("A_M/js/b.js", "srcB")], &[]);
        bundle_pkg(&o, &[("A_M/js/a.js", "srcA")], &[]);

        let rep = verify(&r, &o, false, false).unwrap().totals();
        assert!(rep.resplit.is_empty(), "a dropped module is not a re-split");
        assert!(!rep.changed.is_empty() || !rep.missing.is_empty(), "it must still fail");
    }

    /// Negative control: an extra bundled module with NO `.min` sibling had no
    /// reason to be dropped by the reference, so it is not the cache scope.
    #[test]
    fn an_extra_module_without_a_min_sibling_is_never_a_resplit() {
        let td = tempfile::tempdir().unwrap();
        let (r, o) = (td.path().join("ref"), td.path().join("out"));
        bundle_pkg(&r, &[("A_M/js/a.js", "srcA")], &[]);
        bundle_pkg(&o, &[("A_M/js/a.js", "srcA"), ("A_M/js/z.js", "srcZ")], &[]);

        let rep = verify(&r, &o, false, false).unwrap().totals();
        assert!(rep.resplit.is_empty(), "no `.min` sibling means no cache-scope explanation");
    }

    /// Negative control: same module names, different SOURCE. The split is
    /// irrelevant — the content is wrong.
    #[test]
    fn a_changed_module_source_is_never_a_resplit() {
        let td = tempfile::tempdir().unwrap();
        let (r, o) = (td.path().join("ref"), td.path().join("out"));
        bundle_pkg(&r, &[("A_M/js/a.js", "srcA")], &[]);
        bundle_pkg(&o, &[("A_M/js/a.js", "TAMPERED")], &[]);

        let rep = verify(&r, &o, false, false).unwrap().totals();
        assert!(rep.resplit.is_empty(), "differing module source is a real change");
        assert!(!rep.changed.is_empty(), "it must still fail");
    }

    /// A css file differing only in formatting is `equivalent` — clean by
    /// default, a difference under `--byte-exact-css`.
    #[test]
    fn formatting_only_css_is_equivalent_until_byte_exact() {
        let td = tempfile::tempdir().unwrap();
        let (a, b) = (td.path().join("ref"), td.path().join("out"));
        w(&a, "frontend/Magento/blank/nl_NL/css/x.css", ".a {\n  color: #FF0000;\n}\n");
        w(&b, "frontend/Magento/blank/nl_NL/css/x.css", ".a{color:#ff0000}");

        let lenient = verify(&a, &b, false, false).unwrap();
        assert!(lenient.is_clean(), "{lenient:?}");
        assert_eq!(lenient.totals().equivalent.len(), 1);
        assert!(lenient.totals().changed.is_empty());

        let byte_exact_css = verify(&a, &b, true, false).unwrap();
        assert!(!byte_exact_css.is_clean(), "byte-exact mode must flag it");
    }

    /// A non-css file that differs is always `changed` — the semantic escape
    /// hatch is css-only, so a js or image difference is never explained away.
    #[test]
    fn non_css_differences_are_never_equivalent() {
        let td = tempfile::tempdir().unwrap();
        let (a, b) = (td.path().join("ref"), td.path().join("out"));
        w(&a, "frontend/Magento/blank/nl_NL/js/x.js", "var a = 1;");
        w(&b, "frontend/Magento/blank/nl_NL/js/x.js", "var a=1;");
        let r = verify(&a, &b, false, false).unwrap();
        assert_eq!(r.totals().changed.len(), 1);
        assert!(r.totals().equivalent.is_empty());
    }

    /// Verifying a PARTIAL deploy against a whole `pub/static` compares what
    /// was deployed and lists the rest as not-deployed — otherwise a one-theme
    /// check drowns in files belonging to themes nobody asked for. `--all`
    /// turns those back into missing, which is what verifying a COMPLETE
    /// deploy means.
    #[test]
    fn undeployed_packages_are_skipped_unless_full_coverage() {
        let td = tempfile::tempdir().unwrap();
        let (a, b) = (td.path().join("ref"), td.path().join("out"));
        w(&a, "frontend/Magento/blank/nl_NL/css/x.css", ".a{}");
        w(&a, "frontend/Magento/luma/nl_NL/css/y.css", ".b{}");
        w(&a, "frontend/Magento/luma/de_DE/css/y.css", ".b{}");
        w(&b, "frontend/Magento/blank/nl_NL/css/x.css", ".a{}");

        let partial = verify(&a, &b, false, false).unwrap();
        assert!(partial.is_clean(), "{partial:?}");
        assert_eq!(partial.totals().identical, 1);
        assert_eq!(partial.not_deployed.len(), 2, "both luma packages");
        assert!(partial.totals().missing.is_empty());

        let full = verify(&a, &b, false, true).unwrap();
        assert!(!full.is_clean(), "--all must demand every package");
        assert_eq!(full.totals().missing.len(), 2);
        assert!(full.not_deployed.is_empty());
    }

    /// A missing tree is an error, not an empty clean report — otherwise a
    /// typo'd path would read as "parity achieved".
    #[test]
    fn a_missing_tree_is_an_error() {
        let td = tempfile::tempdir().unwrap();
        let a = td.path().join("ref");
        w(&a, "frontend/Magento/blank/nl_NL/css/x.css", ".a{}");
        assert!(verify(&a, &td.path().join("nope"), false, false).is_err());
        assert!(verify(&td.path().join("nope"), &a, false, false).is_err());
    }

    /// Magento's integrity file differs between two runs of the same tree,
    /// so its content is never compared: a differing one is listed as
    /// unchecked and the report stays clean.
    #[test]
    fn sri_hashes_content_is_not_compared() {
        let td = tempfile::tempdir().unwrap();
        let (r, o) = (td.path().join("ref"), td.path().join("out"));
        for (root, hash) in [(&r, "sha256-one"), (&o, "sha256-two")] {
            w(root, "adminhtml/Acme/admin/en_US/A_M/js/a.js", "//");
            w(root, "adminhtml/sri-hashes.json", &format!("{{\"x.js\":\"{hash}\"}}"));
            w(root, "adminhtml/Acme/admin/en_US/sri-hashes.json", &format!("{{\"{hash}\":1}}"));
        }

        let rep = verify(&r, &o, false, false).unwrap();
        assert!(rep.is_clean(), "{rep:?}");
        let totals = rep.totals();
        assert_eq!(totals.sri_unchecked.len(), 2, "area and package level");
        assert!(totals.changed.is_empty());
    }

    /// Negative control: one in the wrong place is still a difference — only
    /// the content is skipped, not where the file is written.
    #[test]
    fn a_misplaced_sri_hashes_file_still_fails() {
        let td = tempfile::tempdir().unwrap();
        let (r, o) = (td.path().join("ref"), td.path().join("out"));
        for root in [&r, &o] {
            w(root, "adminhtml/Acme/admin/en_US/A_M/js/a.js", "//");
        }
        w(&r, "adminhtml/sri-hashes.json", "{}");
        w(&o, "adminhtml/Acme/admin/en_US/sri-hashes.json", "{}");

        let rep = verify(&r, &o, false, false).unwrap();
        assert!(!rep.is_clean());
        let totals = rep.totals();
        assert_eq!(totals.extra, vec!["adminhtml/Acme/admin/en_US/sri-hashes.json".to_string()]);
    }
}
