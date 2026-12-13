//! `di compile` reads `vendor/composer/installed.json` the way Composer does,
//! and says so when it cannot.
//!
//! Not built on Windows, for the same reason as the sibling `di compile`
//! fixtures: the metadata filenames join their cache scope with `|`.
//!
//! Everything the compile knows about vendor libraries comes from that file:
//! the `magento2-library` paths it scans and the PSR-4 maps that find their
//! classes. When the file does not parse, modules still turn up through a scan
//! of `vendor/`, but every preference to a library class then "does not exist".
//! <https://github.com/cresset-tools/magequery/issues/271>

#![cfg(not(windows))]

use std::path::PathBuf;
use std::process::{Command, Output};

struct Fixture(PathBuf);

impl Fixture {
    /// A module whose interface is implemented by a `magento2-library` class it
    /// prefers, the shape of every `Magento\Framework` preference in a real
    /// store. `installed` is `vendor/composer/installed.json`.
    fn new(name: &str, installed: &str) -> Self {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = std::fs::remove_dir_all(&root);
        let fx = Fixture(root);
        fx.write("app/etc/config.php", "<?php\nreturn ['modules' => ['Acme_Probe' => 1]];\n");
        fx.write(
            "app/code/Acme/Probe/etc/module.xml",
            "<?xml version=\"1.0\"?>\n<config><module name=\"Acme_Probe\"/></config>\n",
        );
        fx.write(
            "app/code/Acme/Probe/Model/ApiInterface.php",
            "<?php\nnamespace Acme\\Probe\\Model;\n\ninterface ApiInterface\n{\n}\n",
        );
        fx.write(
            "app/code/Acme/Probe/etc/di.xml",
            "<?xml version=\"1.0\"?>\n<config xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\n\
             <preference for=\"Acme\\Probe\\Model\\ApiInterface\" type=\"Acme\\Lib\\Impl\"/>\n</config>\n",
        );
        fx.write("vendor/acme/lib/registration.php", "<?php\n");
        fx.write("vendor/acme/lib/functions.php", "<?php\n");
        fx.write(
            "vendor/acme/lib/Impl.php",
            "<?php\nnamespace Acme\\Lib;\n\nclass Impl implements \\Acme\\Probe\\Model\\ApiInterface\n{\n}\n",
        );
        fx.write("vendor/open-telemetry/sdk/_autoload.php", "<?php\n");
        fx.write("vendor/composer/installed.json", installed);
        fx
    }

    fn write(&self, rel: &str, content: &str) {
        let path = self.0.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn compile(&self) -> (Output, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_magecommand"))
            .args(["di", "compile", "--force", "--fused", "--root"])
            .arg(&self.0)
            .output()
            .expect("run magecommand");
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        (out, stderr)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `installed.json` with the library, and an OpenTelemetry SDK entry whose
/// `autoload.files` is `files`.
fn installed(library_files: &str, sdk_files: &str) -> String {
    format!(
        r#"{{"packages": [
    {{"name": "open-telemetry/sdk", "type": "library", "install-path": "../open-telemetry/sdk",
     "autoload": {{"files": {sdk_files}, "psr-4": {{"OpenTelemetry\\SDK\\": ""}}}}}},
    {{"name": "acme/lib", "type": "magento2-library", "install-path": "../acme/lib",
     "autoload": {{"files": {library_files}, "psr-4": {{"Acme\\Lib\\": ""}}}}}}
], "dev": false}}"#
    )
}

/// tbachert/spi prunes `_register.php` from the SDK's `autoload.files` with
/// `array_diff()`, which keeps the keys, so `json_encode` writes the list as an
/// object. Composer reads it like the list; so must the compile.
#[test]
fn a_keyed_object_for_autoload_files_compiles() {
    let fx = Fixture::new(
        "mq-installed-files-object",
        &installed(
            r#"{"0": "registration.php", "2": "functions.php"}"#,
            r#"{"0": "Common/Util/functions.php", "2": "Common/Dev/Compatibility/_load.php", "3": "_autoload.php"}"#,
        ),
    );
    let (out, stderr) = fx.compile();
    assert!(out.status.success(), "Composer reads this installed.json, so di compile must too:\n{stderr}");
    assert!(!stderr.contains("installed.json"), "installed.json was read:\n{stderr}");
    assert!(fx.0.join("generated/metadata/global.php").is_file(), "the compile wrote its output");
}

/// The same store with the list Composer itself writes, as the control.
#[test]
fn the_list_composer_writes_compiles() {
    let fx = Fixture::new(
        "mq-installed-files-list",
        &installed(r#"["registration.php", "functions.php"]"#, r#"["_autoload.php"]"#),
    );
    let (out, stderr) = fx.compile();
    assert!(out.status.success(), "{stderr}");
}

/// An installed.json that still does not parse loses the library, and the
/// output says that is why, instead of blaming the store's configuration.
#[test]
fn an_unreadable_installed_json_is_named() {
    let fx = Fixture::new(
        "mq-installed-unreadable",
        &installed(r#"["registration.php"]"#, r#"42"#),
    );
    let (out, stderr) = fx.compile();
    assert_eq!(out.status.code(), Some(1), "the library class is lost, so the preference fails:\n{stderr}");
    assert!(
        stderr.contains("warning:") && stderr.contains("could not read vendor/composer/installed.json"),
        "warns on open:\n{stderr}"
    );
    assert!(
        stderr.contains(r#"as "Acme\Lib\Impl", but the latter does not exist."#),
        "the preference is what fails:\n{stderr}"
    );
    assert!(
        stderr.contains("vendor/composer/installed.json could not be read")
            && !stderr.contains("setup:di:compile refuses this configuration too"),
        "the summary blames installed.json, not the configuration:\n{stderr}"
    );
    assert!(!fx.0.join("generated/metadata/global.php").exists(), "a refused compile writes no output");
}
