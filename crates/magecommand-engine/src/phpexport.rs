//! Byte-exact `var_export` serialization — the format Magento writes its
//! compiled metadata in (`<?php return array ( … );`). Parity is byte-level,
//! so every quirk is deliberate: the trailing space after `=>` on array
//! lines, nested `array (` at the key's indent, uppercase `NULL`, `\` and
//! `'` as the only string escapes, and no trailing newline after `);`.

/// A PHP value as var_export represents it.
#[derive(Debug, Clone, PartialEq)]
pub enum PhpValue {
    Str(String),
    Int(i64),
    /// var_export prints floats at shortest-roundtrip precision, with a
    /// `.0` suffix on whole values.
    Float(f64),
    Bool(bool),
    Null,
    /// A verbatim PHP expression emitted UNQUOTED — a class-constant / enum-case
    /// reference like `\Vendor\Enum::CASE`. Magento's compiled config keeps a
    /// constructor default that is an enum case as the constant reference (an
    /// enum case is an object, not a scalar it can fold). The caller is
    /// responsible for the string already being valid, fully-qualified PHP.
    Raw(String),
    /// Entries in output order — the caller owns ordering (ksort or
    /// insertion order, whatever the Magento generator being mirrored does).
    Array(Vec<(PhpKey, PhpValue)>),
    /// An object: `\Fqcn::__set_state(array(…))` with its initialized
    /// properties in PHP's property-table order. Names may repeat — a
    /// parent's private property and a child's same-named one are two slots,
    /// and var_export prints both.
    Object {
        /// Declared-case FQCN, no leading backslash.
        class: String,
        props: Vec<(String, PhpValue)>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum PhpKey {
    Int(i64),
    Str(String),
}

impl PhpValue {
    pub fn str(s: impl Into<String>) -> Self {
        PhpValue::Str(s.into())
    }
}

impl PhpKey {
    pub fn str(s: impl Into<String>) -> Self {
        PhpKey::Str(s.into())
    }
}

/// The full metadata file: `<?php return <var_export>;` — no trailing newline.
pub fn to_php_file(value: &PhpValue) -> String {
    let mut out = String::with_capacity(4096);
    out.push_str("<?php return ");
    export(value, 0, &mut out);
    out.push(';');
    out
}

/// PHP's `serialize()` of `value` — the format a runtime cache entry holds.
/// `None` for what this does not reproduce (floats, raw expressions, objects).
/// A string key PHP would store as an integer (`"12"`, `"-3"`) is written as
/// one, the way the array would have held it.
pub fn to_serialized(value: &PhpValue) -> Option<String> {
    fn str_into(out: &mut String, s: &str) {
        out.push_str(&format!("s:{}:\"", s.len()));
        out.push_str(s);
        out.push_str("\";");
    }
    fn go(v: &PhpValue, out: &mut String) -> Option<()> {
        match v {
            PhpValue::Str(s) => str_into(out, s),
            PhpValue::Int(i) => out.push_str(&format!("i:{i};")),
            PhpValue::Bool(b) => out.push_str(if *b { "b:1;" } else { "b:0;" }),
            PhpValue::Null => out.push_str("N;"),
            PhpValue::Float(_) | PhpValue::Raw(_) | PhpValue::Object { .. } => return None,
            PhpValue::Array(items) => {
                out.push_str(&format!("a:{}:{{", items.len()));
                for (k, v) in items {
                    match k {
                        PhpKey::Int(i) => out.push_str(&format!("i:{i};")),
                        PhpKey::Str(s) => match php_int_key(s) {
                            Some(i) => out.push_str(&format!("i:{i};")),
                            None => str_into(out, s),
                        },
                    }
                    go(v, out)?;
                }
                out.push('}');
            }
        }
        Some(())
    }
    let mut out = String::new();
    go(value, &mut out)?;
    Some(out)
}

/// One PHP `json_encode` string literal, appended to `out`. Runs of bytes that need no
/// escaping (printable ASCII) are copied as whole slices; escapes are written
/// without a per-character `format!` — this encodes every bundled file's body.
pub fn php_json_string(s: &str, out: &mut String, escape_slashes: bool) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    fn push_u(out: &mut String, cp: u32) {
        out.push_str("\\u");
        for shift in [12, 8, 4, 0] {
            out.push(HEX[((cp >> shift) & 0xF) as usize] as char);
        }
    }
    out.push('"');
    let bytes = s.as_bytes();
    let mut run = 0; // start of the pending unescaped run
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let plain = (0x20..0x80).contains(&b) && b != b'"' && b != b'\\'
            && !(escape_slashes && b == b'/');
        if plain {
            i += 1;
            continue;
        }
        out.push_str(&s[run..i]);
        if b < 0x80 {
            match b {
                b'"' => out.push_str("\\\""),
                b'\\' => out.push_str("\\\\"),
                b'/' => out.push_str("\\/"),
                0x08 => out.push_str("\\b"),
                0x09 => out.push_str("\\t"),
                0x0a => out.push_str("\\n"),
                0x0c => out.push_str("\\f"),
                0x0d => out.push_str("\\r"),
                _ => push_u(out, b as u32), // the remaining control chars
            }
            i += 1;
        } else {
            // A non-ASCII char starts here (`i` is on a char boundary: every
            // byte before it was consumed as ASCII or as a whole char).
            let c = s[i..].chars().next().expect("char boundary");
            let cp = c as u32;
            if cp <= 0xFFFF {
                push_u(out, cp);
            } else {
                let v = cp - 0x1_0000;
                push_u(out, 0xD800 + (v >> 10));
                push_u(out, 0xDC00 + (v & 0x3FF));
            }
            i += c.len_utf8();
        }
        run = i;
    }
    out.push_str(&s[run..]);
    out.push('"');
}

/// The integer PHP's array keys turn a decimal string into: canonical form
/// only (no leading `+`, zeros or whitespace; `-0` stays a string), in range.
fn php_int_key(s: &str) -> Option<i64> {
    let digits = s.strip_prefix('-').unwrap_or(s);
    let canonical = !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
        && s != "-0";
    if canonical { s.parse().ok() } else { None }
}

/// Emit a `var_export` single-quoted string literal (only `\` and `'` are
/// escaped) — the [`PhpValue::Str`] rendering, factored out so a borrowed `&str`
/// can be serialized without wrapping it in an owned `PhpValue` first.
fn push_php_str(out: &mut String, s: &str) {
    out.push('\'');
    for ch in s.chars() {
        if ch == '\\' || ch == '\'' {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('\'');
}

/// Serialize a compiled **area file** (`global.php`, `frontend.php`, …) directly
/// from its four borrowed sections — byte-identical to building a
/// `PhpValue::Array` of `arguments`/`preferences`/`instanceTypes` and the lazy section
/// and calling [`to_php_file`], but WITHOUT deep-cloning the (large) argument
/// tree only to serialize and drop it. Each argument value is written in place by
/// reference. Locked byte-for-byte against the old path by `render_matches_clone`
/// below (and, end-to-end, by `di verify`).
///
/// `extends` writes Mage-OS 4.0's `'_extends' => '<area>'` first, for a file
/// that holds only its differences from that area (see [`crate::arealayout`]).
pub fn area_file_to_php<'a>(
    extends: Option<&str>,
    arguments: impl ExactSizeIterator<Item = (&'a String, &'a PhpValue)>,
    preferences: &[(String, String)],
    instance_types: &[(String, String)],
    lazy: Option<(&str, &[String])>,
) -> String {
    // Each section renders as `  '<name>' => \n  array (\n <entries@indent 4> \n
    // ),\n` — the enclosing PhpValue::Array places its four (array) values each on
    // its own line at indent 2, exactly as var_export does.
    fn open(out: &mut String, name: &str) {
        out.push_str("  ");
        push_php_str(out, name);
        out.push_str(" => \n  array (\n");
    }
    fn close(out: &mut String) {
        out.push_str("  ),\n");
    }
    fn str_entries(out: &mut String, entries: &[(String, String)]) {
        for (k, v) in entries {
            out.push_str("    ");
            push_php_str(out, k);
            out.push_str(" => ");
            push_php_str(out, v);
            out.push_str(",\n");
        }
    }

    // A capacity hint (a re-alloc if wrong, never a correctness issue); the
    // argument section dominates. Measured on a 1,087-module store: 21 MB for
    // 39,570 rows, 530 bytes a row. At the 64 this used to assume, the buffer
    // was grown, and copied, four times on its way there.
    let mut out = String::with_capacity(576 * arguments.len() + 4096);
    out.push_str("<?php return array (\n");
    if let Some(base) = extends {
        out.push_str("  ");
        push_php_str(&mut out, crate::arealayout::EXTENDS_KEY);
        out.push_str(" => ");
        push_php_str(&mut out, base);
        out.push_str(",\n");
    }

    open(&mut out, "arguments");
    for (k, v) in arguments {
        out.push_str("    ");
        push_php_str(&mut out, k);
        out.push_str(" => ");
        // var_export puts an array/object value on its own line at the key indent.
        if on_own_line(v) {
            out.push_str("\n    ");
        }
        export(v, 4, &mut out);
        out.push_str(",\n");
    }
    close(&mut out);

    open(&mut out, "preferences");
    str_entries(&mut out, preferences);
    close(&mut out);

    open(&mut out, "instanceTypes");
    str_entries(&mut out, instance_types);
    close(&mut out);

    // `lazyTypes` / `nonLazyTypes`: absent when the pass did not run (no pass
    // in the checkout, or a PHP < 8.4 target).
    if let Some((name, types)) = lazy {
        open(&mut out, name);
        for k in types {
            out.push_str("    ");
            push_php_str(&mut out, k);
            out.push_str(" => true,\n");
        }
        close(&mut out);
    }

    out.push_str(");");
    out
}

/// var_export starts arrays and objects — including enum cases, a `Raw`
/// bareword like `\Enum::CASE` — on their own line, after a trailing space on
/// the key line.
fn on_own_line(value: &PhpValue) -> bool {
    matches!(value, PhpValue::Array(_) | PhpValue::Raw(_) | PhpValue::Object { .. })
}

fn export(value: &PhpValue, indent: usize, out: &mut String) {
    match value {
        PhpValue::Str(s) => push_php_str(out, s),
        PhpValue::Int(i) => out.push_str(&i.to_string()),
        PhpValue::Float(f) => {
            // Metadata is `var_export` output, and Magento sets
            // `serialize_precision = 14` in app/bootstrap.php:67 before any of
            // it runs — so a float carries 14 SIGNIFICANT digits and
            // `0.1 + 0.2` is written `0.3`, not `0.30000000000000004`.
            //
            // The same 14 governs generated CODE, but via `precision`
            // (bootstrap.php:66) and through a different renderer, and the two
            // disagree on integral floats: code writes `256`, var_export keeps
            // the trailing `.0`.
            if f.fract() == 0.0 && f.is_finite() && f.abs() < 1e15 {
                out.push_str(&format!("{f:.1}"));
            } else {
                out.push_str(&crate::laminas::format_g(*f, 14));
            }
        }
        PhpValue::Bool(true) => out.push_str("true"),
        PhpValue::Bool(false) => out.push_str("false"),
        PhpValue::Null => out.push_str("NULL"),
        PhpValue::Raw(expr) => out.push_str(expr),
        PhpValue::Array(entries) => {
            out.push_str("array (\n");
            let inner = indent + 2;
            for (key, val) in entries {
                for _ in 0..inner {
                    out.push(' ');
                }
                match key {
                    PhpKey::Int(i) => out.push_str(&i.to_string()),
                    PhpKey::Str(s) => export(&PhpValue::Str(s.clone()), inner, out),
                }
                out.push_str(" => ");
                if on_own_line(val) {
                    // var_export puts nested arrays — and objects, which includes
                    // enum cases (a `Raw` bareword like `\Enum::CASE`) — on their
                    // own line at the key's indent, after a trailing space on the
                    // key line.
                    out.push('\n');
                    for _ in 0..inner {
                        out.push(' ');
                    }
                }
                export(val, inner, out);
                out.push_str(",\n");
            }
            for _ in 0..indent {
                out.push(' ');
            }
            out.push(')');
        }
        PhpValue::Object { class, props } => {
            // php_var_export_ex: an object's properties sit ONE column deeper
            // than an array's entries would (`level + 2` against `level + 1`),
            // and a nested value is exported at that same level — so its own
            // line starts one column left of the property names.
            out.push('\\');
            out.push_str(class);
            out.push_str("::__set_state(array(\n");
            for (name, val) in props {
                for _ in 0..indent + 3 {
                    out.push(' ');
                }
                push_php_str(out, name);
                out.push_str(" => ");
                if on_own_line(val) {
                    out.push('\n');
                    for _ in 0..indent + 2 {
                        out.push(' ');
                    }
                }
                export(val, indent + 2, out);
                out.push_str(",\n");
            }
            for _ in 0..indent {
                out.push(' ');
            }
            out.push_str("))");
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn serialized_matches_php() {
        // PHP: serialize([0 => ['a' => 'é', '7' => true, '07' => null, '-0' => 1, '-3' => false]])
        let v = PhpValue::Array(vec![(
            PhpKey::Int(0),
            PhpValue::Array(vec![
                (PhpKey::str("a"), PhpValue::str("é")),
                (PhpKey::str("7"), PhpValue::Bool(true)),
                (PhpKey::str("07"), PhpValue::Null),
                (PhpKey::str("-0"), PhpValue::Int(1)),
                (PhpKey::str("-3"), PhpValue::Bool(false)),
            ]),
        )]);
        assert_eq!(
            to_serialized(&v).as_deref(),
            Some(r#"a:1:{i:0;a:5:{s:1:"a";s:2:"é";i:7;b:1;s:2:"07";N;s:2:"-0";i:1;i:-3;b:0;}}"#)
        );
        assert_eq!(to_serialized(&PhpValue::Float(1.5)), None);
    }

    /// Magento's metadata is `var_export` output, and `app/bootstrap.php:67`
    /// sets `ini_set('serialize_precision', 14)` before any of it runs — so a
    /// float is written with 14 SIGNIFICANT digits, not PHP's default
    /// round-trip precision. `0.1 + 0.2` is therefore `0.3` in a compiled
    /// metadata file, while a bare `var_export` outside Magento would write
    /// `0.30000000000000004`.
    ///
    /// Found by differential fuzzing. Note this is the same 14 as the
    /// generated-code path but reached by a different ini setting
    /// (`precision` there, `serialize_precision` here), and the two disagree
    /// on integral floats: code writes `256`, metadata writes `256.0`.
    #[test]
    fn floats_use_magentos_serialize_precision_of_14() {
        let f = |v: f64| to_php_file(&PhpValue::Float(v));
        assert!(f(0.1 + 0.2).contains("0.3;"), "got {}", f(0.1 + 0.2));
        assert!(f(1.0 / 3.0).contains("0.33333333333333;"), "got {}", f(1.0 / 3.0));
        // Integral floats keep var_export's trailing `.0`.
        assert!(f(256.0).contains("256.0;"), "got {}", f(256.0));
        assert!(f(-0.0).contains("-0.0;"), "got {}", f(-0.0));
        assert!(f(1000.0).contains("1000.0;"), "got {}", f(1000.0));
        // A value that already needs few digits is unchanged.
        assert!(f(1.5).contains("1.5;"), "got {}", f(1.5));
    }

    use super::*;

    #[test]
    fn scalar_map_matches_var_export() {
        let v = PhpValue::Array(vec![
            (
                PhpKey::str("magento\\a\\b"),
                PhpValue::str("Magento\\A\\B"),
            ),
            (PhpKey::Int(0), PhpValue::Bool(false)),
            (PhpKey::str("n"), PhpValue::Null),
            (PhpKey::str("i"), PhpValue::Int(42)),
        ]);
        let expected = "<?php return array (\n  'magento\\\\a\\\\b' => 'Magento\\\\A\\\\B',\n  0 => false,\n  'n' => NULL,\n  'i' => 42,\n);";
        assert_eq!(to_php_file(&v), expected);
    }

    #[test]
    fn nested_arrays_match_var_export_layout() {
        let v = PhpValue::Array(vec![(
            PhpKey::str("arguments"),
            PhpValue::Array(vec![(
                PhpKey::str("fileName"),
                PhpValue::Array(vec![(PhpKey::str("_v_"), PhpValue::str("x.xml"))]),
            )]),
        )]);
        // Note the trailing space after `=>` before each nested array.
        let expected = "<?php return array (\n  'arguments' => \n  array (\n    'fileName' => \n    array (\n      '_v_' => 'x.xml',\n    ),\n  ),\n);";
        assert_eq!(to_php_file(&v), expected);
    }

    #[test]
    fn raw_renders_unquoted_bareword() {
        // An enum-case default is emitted as a verbatim `\Enum::CASE` reference,
        // NOT a quoted string (G4) — and, like any object, var_export places it on
        // its own line at the key's indent (trailing space after `=>`).
        let v = PhpValue::Array(vec![(
            PhpKey::str("_v_"),
            PhpValue::Raw("\\Vendor\\Enum::CASE".to_owned()),
        )]);
        assert_eq!(
            to_php_file(&v),
            "<?php return array (\n  '_v_' => \n  \\Vendor\\Enum::CASE,\n);"
        );
    }

    /// `['k' => ['_v_' => $obj]]` — the shape an object default takes in a
    /// metadata file.
    fn in_v(obj: PhpValue) -> PhpValue {
        PhpValue::Array(vec![(
            PhpKey::str("k"),
            PhpValue::Array(vec![(PhpKey::str("_v_"), obj)]),
        )])
    }

    fn obj(class: &str, props: Vec<(&str, PhpValue)>) -> PhpValue {
        PhpValue::Object {
            class: class.to_owned(),
            props: props.into_iter().map(|(n, v)| (n.to_owned(), v)).collect(),
        }
    }

    /// Ground truth from PHP 8.4 `var_export` (`php -r`), copied byte for
    /// byte: an object with no properties still opens and closes its
    /// `array(` on separate lines, and `))` closes at the object's indent.
    #[test]
    fn empty_object_matches_var_export() {
        assert_eq!(
            to_php_file(&in_v(obj("N\\E", vec![]))),
            "<?php return array (\n  'k' => \n  array (\n    '_v_' => \n    \\N\\E::__set_state(array(\n    )),\n  ),\n);"
        );
        // Top level: no leading newline, no indent.
        assert_eq!(
            to_php_file(&obj("N\\E", vec![])),
            "<?php return \\N\\E::__set_state(array(\n));"
        );
        // Inside one more array level the whole block shifts by two.
        let nested = PhpValue::Array(vec![(
            PhpKey::str("k"),
            PhpValue::Array(vec![(
                PhpKey::str("_v_"),
                PhpValue::Array(vec![(PhpKey::str("x"), obj("N\\E", vec![]))]),
            )]),
        )]);
        assert_eq!(
            to_php_file(&nested),
            "<?php return array (\n  'k' => \n  array (\n    '_v_' => \n    array (\n      'x' => \n      \\N\\E::__set_state(array(\n      )),\n    ),\n  ),\n);"
        );
    }

    /// PHP 8.4 ground truth for scalar, null, float and nested-array
    /// properties: property names sit at the object's indent + 3 (one column
    /// deeper than array entries), and an array-valued property starts its
    /// own line at indent + 2.
    #[test]
    fn object_properties_match_var_export() {
        let v = in_v(obj(
            "N\\C",
            vec![
                ("pa", PhpValue::Int(1)),
                ("pb", PhpValue::str("x")),
                ("pc", PhpValue::Null),
                (
                    "own",
                    PhpValue::Array(vec![
                        (PhpKey::Int(0), PhpValue::Int(1)),
                        (
                            PhpKey::str("a"),
                            PhpValue::Array(vec![
                                (PhpKey::Int(0), PhpValue::Bool(true)),
                                (PhpKey::Int(1), PhpValue::Null),
                            ]),
                        ),
                        (PhpKey::str("b"), PhpValue::Array(vec![])),
                    ]),
                ),
                ("pc", PhpValue::Float(2.5)),
                ("f", PhpValue::Float(3.0)),
                ("neg", PhpValue::Int(-1)),
            ],
        ));
        // One string per line: the trailing space after `=>` is part of it.
        let expected = [
            "<?php return array (",
            "  'k' => ",
            "  array (",
            "    '_v_' => ",
            "    \\N\\C::__set_state(array(",
            "       'pa' => 1,",
            "       'pb' => 'x',",
            "       'pc' => NULL,",
            "       'own' => ",
            "      array (",
            "        0 => 1,",
            "        'a' => ",
            "        array (",
            "          0 => true,",
            "          1 => NULL,",
            "        ),",
            "        'b' => ",
            "        array (",
            "        ),",
            "      ),",
            "       'pc' => 2.5,",
            "       'f' => 3.0,",
            "       'neg' => -1,",
            "    )),",
            "  ),",
            ");",
        ]
        .join("\n");
        assert_eq!(to_php_file(&v), expected);
    }

    #[test]
    fn quotes_are_escaped() {
        let v = PhpValue::Array(vec![(PhpKey::str("k"), PhpValue::str("it's"))]);
        assert_eq!(
            to_php_file(&v),
            "<?php return array (\n  'k' => 'it\\'s',\n);"
        );
    }

    #[test]
    fn area_file_to_php_matches_wrapper_path() {
        // Lock the reference-based area serializer byte-for-byte against the old
        // "wrap in PhpValue::Array + to_php_file" path, across every value shape:
        // a nested-array argument, a Raw (enum-case) argument, a scalar argument,
        // an empty section, and strings needing escaping.
        use std::collections::BTreeMap;
        let mut arguments: BTreeMap<String, PhpValue> = BTreeMap::new();
        arguments.insert(
            "Magento\\A\\B".to_owned(),
            PhpValue::Array(vec![(
                PhpKey::str("fileName"),
                PhpValue::Array(vec![(PhpKey::str("_v_"), PhpValue::str("x.xml"))]),
            )]),
        );
        arguments.insert(
            "It's\\Odd".to_owned(),
            PhpValue::Raw("\\Vendor\\Enum::CASE".to_owned()),
        );
        arguments.insert("plain".to_owned(), PhpValue::str("scalar"));
        arguments.insert(
            "With\\Object".to_owned(),
            in_v(obj("N\\C", vec![("a", PhpValue::Array(vec![])), ("b", PhpValue::Int(1))])),
        );
        let preferences =
            vec![("IfaceA".to_owned(), "ImplA".to_owned()), ("IfaceB".to_owned(), "ImplB".to_owned())];
        let instance_types: Vec<(String, String)> = Vec::new(); // empty section
        let non_lazy = vec!["Cls\\One".to_owned(), "Cls\\Two".to_owned()];

        let pairs = |entries: &[(String, String)]| {
            PhpValue::Array(
                entries
                    .iter()
                    .map(|(k, v)| (PhpKey::str(k.clone()), PhpValue::str(v.clone())))
                    .collect(),
            )
        };
        let wrapper = PhpValue::Array(vec![
            (
                PhpKey::str("arguments"),
                PhpValue::Array(
                    arguments.iter().map(|(k, v)| (PhpKey::str(k.clone()), v.clone())).collect(),
                ),
            ),
            (PhpKey::str("preferences"), pairs(&preferences)),
            (PhpKey::str("instanceTypes"), pairs(&instance_types)),
            (
                PhpKey::str("nonLazyTypes"),
                PhpValue::Array(
                    non_lazy.iter().map(|k| (PhpKey::str(k.clone()), PhpValue::Bool(true))).collect(),
                ),
            ),
        ]);
        assert_eq!(
            area_file_to_php(None, arguments.iter(), &preferences, &instance_types, Some(("nonLazyTypes", &non_lazy))),
            to_php_file(&wrapper)
        );
    }

    #[test]
    fn empty_array_value() {
        let v = PhpValue::Array(vec![(PhpKey::str("k"), PhpValue::Array(vec![]))]);
        assert_eq!(
            to_php_file(&v),
            "<?php return array (\n  'k' => \n  array (\n  ),\n);"
        );
    }
}
