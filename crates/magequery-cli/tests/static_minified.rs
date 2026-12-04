//! The minified-mode gate for `magecommand static deploy`: deploy blank, luma
//! and the backend theme from a store with `dev/{js,css}/minify_files = 1` and
//! check the tree against a real minified `setup:static-content:deploy` with
//! `static verify`.
//!
//! The comparison is `static verify`'s, not bytes: our minifier is not
//! Magento's (`static_deploy/minify.rs`), so the `.min` files and the bundles
//! built from them are compared by re-minifying both sides. Everything else —
//! the file set, every unminified file, a shipped `.min` twin deployed as-is —
//! must still match byte for byte, and nothing may be `changed`.
//!
//! **Environment-dependent, and SKIPPED (not failed) when the environment is
//! absent** — CI has no Magento install. The store defaults to
//! `/home/jelle/mg-install-310-scd-min` (`MAGECOMMAND_MINIFIED_CORPUS`), the
//! reference to `/home/jelle/mg-scd-goldens/minified`
//! (`MAGECOMMAND_MINIFIED_GOLDENS`; its README says how it was captured).

use std::path::PathBuf;
use std::process::Command;

fn magecommand() -> Command {
    Command::new(env!("CARGO_BIN_EXE_magecommand"))
}

fn env_dir(var: &str, default: &str) -> PathBuf {
    PathBuf::from(std::env::var(var).unwrap_or_else(|_| default.to_owned()))
}

fn present() -> Option<(PathBuf, PathBuf)> {
    let root = env_dir("MAGECOMMAND_MINIFIED_CORPUS", "/home/jelle/mg-install-310-scd-min");
    let goldens = env_dir("MAGECOMMAND_MINIFIED_GOLDENS", "/home/jelle/mg-scd-goldens/minified");
    if !root.join("app/etc/config.php").is_file() || !goldens.join("frontend").is_dir() {
        println!(
            "SKIP: minified store ({}) or goldens ({}) not present",
            root.display(),
            goldens.display()
        );
        return None;
    }
    Some((root, goldens))
}

fn deploy(root: &PathBuf, out: &std::path::Path, extra: &[&str]) {
    let run = magecommand()
        .args(["static", "deploy", "--root"])
        .arg(root)
        .arg("--out")
        .arg(out)
        .args(extra)
        .output()
        .expect("run magecommand");
    assert!(
        run.status.success(),
        "static deploy {extra:?} failed:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn minified_deploy_matches_the_real_one() {
    let Some((root, goldens)) = present() else { return };
    let td = tempfile::tempdir().expect("tempdir");
    let out = td.path().join("static");

    // The goldens were two invocations; so are these.
    deploy(&root, &out, &["--area", "frontend", "--theme", "Magento/blank", "--theme", "Magento/luma", "en_US"]);
    deploy(&root, &out, &["--area", "adminhtml", "en_US"]);

    let run = magecommand()
        .args(["static", "verify", "--json", "--root"])
        .arg(&root)
        .arg("--reference")
        .arg(&goldens)
        .arg("--output")
        .arg(&out)
        .output()
        .expect("run verify");
    let doc: serde_json::Value = serde_json::from_slice(&run.stdout).expect("verify json");
    let totals = &doc["totals"];
    let changed: Vec<String> = doc["buckets"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|b| b["changed"].as_array().cloned().unwrap_or_default())
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    assert_eq!(doc["clean"], true, "differs from the real minified deploy: {totals}\nchanged: {changed:?}");
    assert_eq!(totals["missing"], 0, "{totals}");
    assert_eq!(totals["extra"], 0, "{totals}");
    // The gate means something only if it compared minified files at all.
    assert!(totals["minified"].as_u64().unwrap_or(0) > 1000, "{totals}");

    // Generated artifacts carry the `.min` name, plain ones are gone.
    let blank = out.join("frontend/Magento/blank/en_US");
    for name in ["requirejs-config.min.js", "requirejs-min-resolver.min.js", "js/bundle/bundle0.min.js", "css/styles-m.min.css"] {
        assert!(blank.join(name).is_file(), "{name} missing");
    }
    for name in ["requirejs-config.js", "css/styles-m.css", "mage/apply/main.js"] {
        assert!(!blank.join(name).exists(), "{name} should deploy minified");
    }
    // An excluded library keeps its plain name, holding its shipped twin.
    let plugin = blank.join("hugerte/plugins/link/plugin.js");
    let twin = blank.join("hugerte/plugins/link/plugin.min.js");
    assert_eq!(std::fs::read(&plugin).unwrap(), std::fs::read(&twin).unwrap());
}

/// `--minify off` deploys the same store unminified, whatever its config says.
#[test]
fn minify_off_overrides_the_store() {
    let Some((root, _)) = present() else { return };
    let td = tempfile::tempdir().expect("tempdir");
    let out = td.path().join("static");
    deploy(&root, &out, &["--area", "frontend", "--theme", "Magento/blank", "--minify", "off", "en_US"]);
    let blank = out.join("frontend/Magento/blank/en_US");
    assert!(blank.join("requirejs-config.js").is_file());
    assert!(blank.join("css/styles-m.css").is_file());
    assert!(!blank.join("requirejs-config.min.js").exists());
}
