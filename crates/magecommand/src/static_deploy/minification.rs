//! Minified-mode deploys — `Magento\Framework\View\Asset\Minification`, the
//! one class every part of a minified `setup:static-content:deploy` asks
//! "what is this file called once deployed?".
//!
//! ## What minification changes in a deploy
//!
//! With `dev/js/minify_files` / `dev/css/minify_files` set (and the store not
//! in developer mode), every deployed `.js`/`.css` path goes through
//! [`Minification::add_minified_sign`]: `x.js` deploys as `x.min.js`, unless
//! the path matches one of the type's `dev/<type>/minify_exclude` regexes or
//! already carries `.min.`. Verified against a real minified deploy of
//! blank/luma/backend (`mg-scd-goldens/minified`):
//!
//! - **package files** ([`super::files`]): `File::getPath()` signs the full
//!   static path. The source is resolved by the minification fallback
//!   resolver, which looks for a shipped `x.min.js` FIRST — so a library that
//!   ships its own minified twin deploys that twin, unminified by us — and
//!   only then `x.js`, which the `js_min`/`css_min` pre-processor minifies
//!   (after the css notation passes). LESS entries compile, then minify, to
//!   `x.min.css`;
//! - **requirejs** ([`super::requirejs`]): `requirejs-config.min.js` and
//!   `requirejs-min-resolver.min.js`, both with minified content;
//! - **bundles** ([`super::bundle`]): `bundle<N>.min.js`, built from the
//!   DEPLOYED (minified) files, keyed by their `.min` names — so their split
//!   points follow the minified sizes;
//! - **css urls** ([`super::cssurls`]): every lookup and rewrite target is
//!   signed, and a `{{base_url_path}}` url to a stylesheet gains `.min`.
//!
//! ## The flags, and where they are read
//!
//! PHP reads the enable flag at TWO scopes, chosen by the first segment of the
//! path it is asked about (`isEnabledForArea`): a path under `adminhtml/` reads
//! the `default` scope, anything else — including bare names like
//! `requirejs-config.js` and package-relative bundle keys — the `store` scope,
//! which in a CLI deploy is the default store view. Both are kept here and
//! chosen the same way, which is why callers pass exactly the string PHP
//! passes: full static path, package-relative or bare.
//!
//! Like every other config read in `static deploy` the values come from the
//! STATIC sources — module `config.xml`, `config.php`/`env.php` `system`,
//! `CONFIG__*` env vars — never the database. A store that enables
//! minification only in the admin (`core_config_data`) must say so with
//! `--minify js,css`; see [`MinifyRequest`].
//!
//! ## Where we deliberately differ
//!
//! The minifier itself is ours ([`super::minify`]: oxc + lightningcss, not
//! JShrink + cssmin), so `.min` bytes and therefore bundle split points differ
//! from a real deploy; `static verify` compares them semantically. And where
//! Magento would fail a file — a JS parse error, or CSS the minifier could only
//! read by dropping declarations — we deploy the UNMINIFIED content under the
//! `.min` name and warn, because a missing `.min` file is a broken page while
//! an unminified one is merely larger.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use fancy_regex::Regex;

/// Which content types minify.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Flags {
    pub js: bool,
    pub css: bool,
}

impl Flags {
    pub const NONE: Flags = Flags { js: false, css: false };

    fn get(self, ext: &str) -> bool {
        match ext {
            "js" => self.js,
            "css" => self.css,
            // `dev/<ext>/minify_files` exists for js and css only; PHP reads an
            // unset path for every other extension (case-sensitive), so false.
            _ => false,
        }
    }

    fn any(self) -> bool {
        self.js || self.css
    }
}

/// How the caller wants the minification flags decided.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MinifyRequest {
    /// From the store's static config and deploy mode, as Magento would.
    #[default]
    Auto,
    /// Never minify, whatever the config says.
    Off,
    /// Minify these types in every area, whatever the config and mode say —
    /// for a store whose flags live only in the database.
    Force(Flags),
}

impl std::str::FromStr for MinifyRequest {
    type Err = String;

    /// `auto`, `off` (or `none`), or a comma-separated set of `js`/`css`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "auto" => return Ok(MinifyRequest::Auto),
            "off" | "none" => return Ok(MinifyRequest::Off),
            _ => {}
        }
        let mut flags = Flags::NONE;
        for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            match part {
                "js" => flags.js = true,
                "css" => flags.css = true,
                other => {
                    return Err(format!(
                        "unknown minify type `{other}` (expected auto, off, or a list of js,css)"
                    ))
                }
            }
        }
        if !flags.any() {
            return Err("empty minify list (expected auto, off, or a list of js,css)".into());
        }
        Ok(MinifyRequest::Force(flags))
    }
}

/// One `dev/<type>/minify_exclude` value and its compiled pattern. PHP wraps
/// the value as `/<value>/` (escaping `/`) and `preg_match`es; a value PCRE
/// would reject matches nothing there, and one we cannot compile matches
/// nothing here (reported by [`Minification::warnings`]).
#[derive(Debug, Clone)]
struct Exclude {
    re: Option<Regex>,
}

impl Exclude {
    fn new(value: &str) -> (Self, Option<String>) {
        match Regex::new(value) {
            Ok(re) => (Exclude { re: Some(re) }, None),
            Err(e) => (Exclude { re: None }, Some(format!("minify_exclude `{value}` is not a usable regex ({e}); it excludes nothing"))),
        }
    }

    fn matches(&self, path: &str) -> bool {
        self.re.as_ref().is_some_and(|re| re.is_match(path).unwrap_or(false))
    }
}

/// The resolved minification settings of one deploy run.
#[derive(Debug, Clone, Default)]
pub struct Minification {
    /// `Minification::isEnabled` — the `store` scope (default store view).
    store: Flags,
    /// `isEnabledForArea` for an `adminhtml/…` path — the `default` scope.
    admin: Flags,
    js_excludes: Vec<Exclude>,
    css_excludes: Vec<Exclude>,
    warnings: Vec<String>,
}

/// PHP `pathinfo($path, PATHINFO_EXTENSION)`: the text after the last `.` of
/// the last path segment, empty when that segment has no dot.
fn extension(path: &str) -> &str {
    let base = path.rsplit('/').next().unwrap_or(path);
    base.rsplit_once('.').map(|(_, e)| e).unwrap_or("")
}

impl Minification {
    /// Minification off: every path is its own deployed name.
    pub fn disabled() -> Self {
        Self::default()
    }

    /// Build from already-resolved flags and exclude values.
    pub fn new(store: Flags, admin: Flags, js_excludes: &[String], css_excludes: &[String]) -> Self {
        let mut warnings = Vec::new();
        let mut compile = |values: &[String]| -> Vec<Exclude> {
            values
                .iter()
                .map(|v| {
                    let (ex, warn) = Exclude::new(v);
                    warnings.extend(warn);
                    ex
                })
                .collect()
        };
        let js_excludes = compile(js_excludes);
        let css_excludes = compile(css_excludes);
        Minification { store, admin, js_excludes, css_excludes, warnings }
    }

    /// Resolve for an open store. `js_excludes` is the full js list (config +
    /// statically evaluated `getExcludes` plugins — the one the min-resolver
    /// embeds), so it is computed once by the caller.
    pub fn from_magento(
        magento: &magequery_core::Magento,
        request: MinifyRequest,
        js_excludes: &[String],
        modules: &[super::less::ModuleRef],
    ) -> Result<Self, String> {
        let auto = request == MinifyRequest::Auto && magento.deploy_mode().as_deref() != Some("developer");
        if request == MinifyRequest::Off || (request == MinifyRequest::Auto && !auto) {
            return Ok(Self::disabled());
        }
        let config = magento.config(false).map_err(|e| format!("system config unreadable: {e}"))?;
        let (store, admin) = match request {
            MinifyRequest::Force(f) => (f, f),
            _ => {
                let store_scope = config
                    .default_store()
                    .map(|code| format!("stores/{code}"))
                    .unwrap_or_else(|| "default".to_string());
                let flag = |scope: &str, ty: &str| {
                    config
                        .get(scope, &format!("dev/{ty}/minify_files"))
                        .is_some_and(|v| php_is_set_flag(&v.value))
                };
                (
                    Flags { js: flag(&store_scope, "js"), css: flag(&store_scope, "css") },
                    Flags { js: flag("default", "js"), css: flag("default", "css") },
                )
            }
        };
        if !store.any() && !admin.any() {
            return Ok(Self::disabled());
        }
        let css_excludes = super::requirejs::minify_excludes(&config, modules, "dev/css/minify_exclude");
        Ok(Self::new(store, admin, js_excludes, &css_excludes))
    }

    /// Does anything minify, in any area?
    pub fn is_active(&self) -> bool {
        self.store.any() || self.admin.any()
    }

    /// `Minification::isEnabled($contentType)` — the store-scope flag.
    pub fn is_enabled(&self, content_type: &str) -> bool {
        self.store.get(content_type)
    }

    /// Problems found while building (unusable exclude patterns).
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// `isEnabledForArea`: the first path segment picks the scope.
    fn is_enabled_for_area(&self, path: &str) -> bool {
        let area = path.split('/').next().unwrap_or("");
        let flags = if area == "adminhtml" { self.admin } else { self.store };
        flags.get(extension(path))
    }

    /// `Minification::isExcluded`: any exclude of the path's type matches.
    pub fn is_excluded(&self, path: &str) -> bool {
        let list = match extension(path) {
            "js" => &self.js_excludes,
            "css" => &self.css_excludes,
            _ => return false,
        };
        list.iter().any(|e| e.matches(path))
    }

    /// `Minification::isMinifiedFilename`, quirks included:
    /// `substr($f, strrpos($f, '.') - 4, 5) == '.min.'` — the LAST dot, and a
    /// negative start counts from the end.
    pub fn is_minified_filename(path: &str) -> bool {
        let Some(dot) = path.rfind('.') else {
            // `strrpos` false → `false - 4` = -4: the last four bytes, never
            // five, so never `.min.`.
            return false;
        };
        let len = path.len() as i64;
        let mut start = dot as i64 - 4;
        if start < 0 {
            start = (len + start).max(0);
        }
        let start = start as usize;
        let end = (start + 5).min(path.len());
        path.as_bytes().get(start..end) == Some(b".min.".as_slice())
    }

    /// `Minification::addMinifiedSign`: `x.js` → `x.min.js` when the path's
    /// type minifies in its area, it is not excluded, and it is not already a
    /// `.min.` name. Pass the SAME string PHP passes — full static path,
    /// package-relative or bare — since both the scope and the excludes read
    /// it.
    pub fn add_minified_sign(&self, path: &str) -> String {
        if self.is_enabled_for_area(path) && !self.is_excluded(path) && !Self::is_minified_filename(path) {
            let ext = extension(path);
            format!("{}min.{ext}", &path[..path.len() - ext.len()])
        } else {
            path.to_string()
        }
    }

    /// `Minification::removeMinifiedSign`: the inverse, under the same
    /// conditions (a `.min.` name of a minifying, non-excluded type).
    pub fn remove_minified_sign(&self, path: &str) -> String {
        if self.is_enabled_for_area(path) && !self.is_excluded(path) && Self::is_minified_filename(path) {
            let ext = extension(path);
            let cut = path.len() - ext.len() - 4; // drop `min.` + ext, keep the dot
            format!("{}{ext}", &path[..cut])
        } else {
            path.to_string()
        }
    }

    /// The deployed name of a package-relative path in the package at
    /// `prefix` (`frontend/Magento/blank/en_US`) — `File::getPath()` signs the
    /// full static path, so that is what the scope and excludes see.
    pub fn deployed_name(&self, prefix: &str, rel: &str) -> String {
        if !self.is_active() {
            return rel.to_string();
        }
        let full = format!("{prefix}/{rel}");
        let signed = self.add_minified_sign(&full);
        match signed.strip_prefix(prefix).and_then(|s| s.strip_prefix('/')) {
            Some(r) => r.to_string(),
            None => rel.to_string(),
        }
    }
}

/// PHP `ScopeConfig::isSetFlag` — `(bool)` of the stored string: empty and
/// `"0"` are false, anything else true.
fn php_is_set_flag(value: &str) -> bool {
    !(value.is_empty() || value == "0")
}

/// The result of minifying one file.
#[derive(Debug, Clone)]
pub struct Minified {
    pub content: Arc<[u8]>,
    /// Set when the file could not be minified safely and `content` is the
    /// unminified input (see the module docs).
    pub fallback: Option<String>,
}

/// `(sha256 of the input, is js)` → its minified form.
type MinifyMemo = HashMap<([u8; 32], bool), Minified>;

/// Run-scoped memo of minified content, keyed by content hash and type: the
/// same library file deploys into every theme and locale.
#[derive(Debug, Clone, Default)]
pub struct MinifyCache(Arc<Mutex<MinifyMemo>>);

impl MinifyCache {
    /// Minify `content` as JS (`js = true`) or CSS. `name` labels warnings.
    pub fn minify(&self, content: &Arc<[u8]>, js: bool, name: &str) -> Minified {
        use sha2::{Digest, Sha256};
        let key: [u8; 32] = Sha256::digest(content).into();
        if let Some(hit) = self.lock().get(&(key, js)) {
            return hit.clone();
        }
        let result = minify_uncached(content, js, name);
        self.lock().insert((key, js), result.clone());
        result
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, MinifyMemo> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn minify_uncached(content: &Arc<[u8]>, js: bool, name: &str) -> Minified {
    let keep = |why: String| Minified { content: content.clone(), fallback: Some(why) };
    let Ok(text) = std::str::from_utf8(content) else {
        return keep("not UTF-8".into());
    };
    if js {
        match super::minify::minify_js(text, name) {
            Ok(out) => Minified { content: out.into_bytes().into(), fallback: None },
            Err(e) => keep(e.message),
        }
    } else {
        match super::minify::minify_css(text) {
            // Recovery drops whole declaration blocks (see `minify.rs`), so a
            // file that needed it is not safe to ship minified.
            Ok(out) if out.warnings.is_empty() => {
                Minified { content: out.css.into_bytes().into(), fallback: None }
            }
            Ok(out) => keep(format!("the css minifier would drop content: {}", out.warnings.join("; "))),
            Err(e) => keep(e.message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on() -> Minification {
        Minification::new(
            Flags { js: true, css: true },
            Flags { js: true, css: false },
            &["/hugerte/".to_string(), "\\/v1\\/songbird".to_string()],
            &["/hugerte/".to_string()],
        )
    }

    #[test]
    fn signs_like_php() {
        let m = on();
        assert_eq!(m.add_minified_sign("frontend/M/b/en_US/mage/x.js"), "frontend/M/b/en_US/mage/x.min.js");
        assert_eq!(m.add_minified_sign("frontend/M/b/en_US/css/s.css"), "frontend/M/b/en_US/css/s.min.css");
        // already minified, other types, excludes
        assert_eq!(m.add_minified_sign("frontend/M/b/en_US/x.min.js"), "frontend/M/b/en_US/x.min.js");
        assert_eq!(m.add_minified_sign("frontend/M/b/en_US/x.html"), "frontend/M/b/en_US/x.html");
        assert_eq!(m.add_minified_sign("frontend/M/b/en_US/x.JS"), "frontend/M/b/en_US/x.JS");
        assert_eq!(m.add_minified_sign("frontend/M/b/en_US/hugerte/p.js"), "frontend/M/b/en_US/hugerte/p.js");
        assert_eq!(m.add_minified_sign("x/v1/songbird.js"), "x/v1/songbird.js");
        // a package-relative path no longer contains `/hugerte/`
        assert_eq!(m.add_minified_sign("hugerte/p.js"), "hugerte/p.min.js");
        // bare names read the store scope
        assert_eq!(m.add_minified_sign("requirejs-config.js"), "requirejs-config.min.js");
    }

    #[test]
    fn adminhtml_paths_read_the_default_scope() {
        let m = on();
        assert_eq!(m.add_minified_sign("adminhtml/M/backend/en_US/css/s.css"), "adminhtml/M/backend/en_US/css/s.css");
        assert_eq!(m.add_minified_sign("adminhtml/M/backend/en_US/x.js"), "adminhtml/M/backend/en_US/x.min.js");
    }

    #[test]
    fn removes_the_sign() {
        let m = on();
        assert_eq!(m.remove_minified_sign("a/b/x.min.js"), "a/b/x.js");
        assert_eq!(m.remove_minified_sign("a/b/x.js"), "a/b/x.js");
        assert_eq!(m.remove_minified_sign("a/hugerte/x.min.js"), "a/hugerte/x.min.js");
    }

    #[test]
    fn minified_filename_quirks() {
        assert!(Minification::is_minified_filename("x.min.js"));
        assert!(Minification::is_minified_filename("a/b.c/x.min.css"));
        assert!(!Minification::is_minified_filename("x.js"));
        assert!(!Minification::is_minified_filename("min.js"));
        assert!(!Minification::is_minified_filename("noext"));
        // only the LAST dot counts
        assert!(!Minification::is_minified_filename("x.min.js.map"));
    }

    #[test]
    fn disabled_is_identity() {
        let m = Minification::disabled();
        assert!(!m.is_active());
        assert_eq!(m.add_minified_sign("frontend/a/b/c/x.js"), "frontend/a/b/c/x.js");
        assert_eq!(m.deployed_name("frontend/a/b/c", "x.js"), "x.js");
    }

    #[test]
    fn deployed_name_signs_the_full_path() {
        let m = on();
        assert_eq!(m.deployed_name("frontend/M/b/en_US", "mage/x.js"), "mage/x.min.js");
        assert_eq!(m.deployed_name("frontend/M/b/en_US", "hugerte/x.js"), "hugerte/x.js");
    }

    #[test]
    fn parses_requests() {
        assert_eq!("auto".parse::<MinifyRequest>(), Ok(MinifyRequest::Auto));
        assert_eq!("off".parse::<MinifyRequest>(), Ok(MinifyRequest::Off));
        assert_eq!("js".parse::<MinifyRequest>(), Ok(MinifyRequest::Force(Flags { js: true, css: false })));
        assert_eq!("css,js".parse::<MinifyRequest>(), Ok(MinifyRequest::Force(Flags { js: true, css: true })));
        assert!("html".parse::<MinifyRequest>().is_err());
        assert!("".parse::<MinifyRequest>().is_err());
    }

    #[test]
    fn unusable_excludes_warn_and_match_nothing() {
        let m = Minification::new(Flags { js: true, css: false }, Flags::NONE, &["(".to_string()], &[]);
        assert_eq!(m.warnings().len(), 1);
        assert_eq!(m.add_minified_sign("x(.js"), "x(.min.js");
    }

    #[test]
    fn set_flag() {
        assert!(php_is_set_flag("1"));
        assert!(php_is_set_flag("true"));
        assert!(!php_is_set_flag("0"));
        assert!(!php_is_set_flag(""));
    }

    #[test]
    fn unsafe_files_fall_back_to_their_input() {
        let cache = MinifyCache::default();
        let bad: Arc<[u8]> = b"function ( {".as_slice().into();
        let r = cache.minify(&bad, true, "bad.js");
        assert!(r.fallback.is_some());
        assert_eq!(&*r.content, &*bad);
        let good: Arc<[u8]> = b"var a = 1 ;\n".as_slice().into();
        let r = cache.minify(&good, true, "good.js");
        assert!(r.fallback.is_none());
        assert_ne!(&*r.content, &*good);
    }
}
