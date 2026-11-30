//! The `<scope>::event_config_cache` entries (`GLOBAL__EVENT_CONFIG_CACHE`,
//! `FRONTEND__EVENT_CONFIG_CACHE`, …) that `Magento\Framework\Event\Config\Data`
//! saves the first time a scope's observers are asked for.
//!
//! `Config\Data\Scoped::_loadScopedData` reads each scope on its own (the
//! area entry holds only `etc/<area>/events.xml`, never the global files),
//! and saves `json_encode($reader->read($scope))`. The reader merges the
//! enabled modules' files in `config.php` order with `Config\Dom` on
//! `/config/event[@name]` and `/config/event/observer[@name]`, and
//! `Event\Config\Converter` turns the merged document into
//! `[lowercased event => [observer name => [instance, method, disabled,
//! shared, name]]]`.
//!
//! Anything this does not reproduce exactly (a nameless node, a `Dom` merge
//! that would throw, an integer-like key, a file that does not parse) is an
//! `Err`, so PHP builds the entry itself.

use std::path::Path;

use magequery_core::Magento;

use crate::phpexport::php_json_string;

/// One `<observer>` in the merged document: its name and its attributes in
/// document order (a later file's value replaces an earlier one in place;
/// a new attribute is appended, as `DOMElement::setAttribute` does).
#[derive(Debug, Clone)]
struct ObserverNode {
    name: String,
    attrs: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
struct EventNode {
    name: String,
    observers: Vec<ObserverNode>,
}

impl ObserverNode {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    fn merge_attrs(&mut self, attrs: Vec<(String, String)>) {
        for (k, v) in attrs {
            match self.attrs.iter_mut().find(|(ek, _)| *ek == k) {
                Some(slot) => slot.1 = v,
                None => self.attrs.push((k, v)),
            }
        }
    }
}

/// The JSON `Event\Config\Data` caches for `scope`: `global` reads
/// `etc/events.xml`, any other scope `etc/<scope>/events.xml`.
pub fn event_config_json(magento: &Magento, scope: &str) -> Result<String, String> {
    let mut doc: Option<Vec<EventNode>> = None;
    for module in magento.modules().iter().filter(|m| m.enabled) {
        let etc = module.path.join("etc");
        let file = if scope == "global" { etc.join("events.xml") } else { etc.join(scope).join("events.xml") };
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        let events = parse(&text).map_err(|why| format!("{}: {why}", display(&file, magento.root())))?;
        match &mut doc {
            // The first file is the initial document, taken as is.
            None => doc = Some(events),
            Some(doc) => merge(doc, events).map_err(|why| format!("{}: {why}", display(&file, magento.root())))?,
        }
    }
    let doc = doc.unwrap_or_default();
    check_keys(&doc)?;
    Ok(encode(&doc))
}

fn display(file: &Path, root: &Path) -> String {
    file.strip_prefix(root).unwrap_or(file).display().to_string()
}

/// `Config\Dom::_mergeNode` for one file's events: an event or observer
/// whose id matches exactly one node merges into it (attributes, then its
/// element children); none appends the whole node; more than one throws.
fn merge(doc: &mut Vec<EventNode>, events: Vec<EventNode>) -> Result<(), String> {
    for event in events {
        let mut matched = doc.iter().enumerate().filter(|(_, e)| e.name == event.name).map(|(i, _)| i);
        let Some(i) = matched.next() else {
            doc.push(event);
            continue;
        };
        if matched.next().is_some() {
            return Err(format!("more than one event `{}` to merge into", event.name));
        }
        let target = &mut doc[i];
        for observer in event.observers {
            let mut hits = target.observers.iter().enumerate().filter(|(_, o)| o.name == observer.name).map(|(i, _)| i);
            match hits.next() {
                None => target.observers.push(observer),
                Some(j) => {
                    if hits.next().is_some() {
                        return Err(format!("more than one observer `{}` on `{}`", observer.name, event.name));
                    }
                    target.observers[j].merge_attrs(observer.attrs);
                }
            }
        }
    }
    Ok(())
}

/// The `<event>` elements directly under `<config>` and their `<observer>`
/// children. Other elements are carried by `Dom` but never read by the
/// converter, so they are skipped.
fn parse(text: &str) -> Result<Vec<EventNode>, String> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(text);
    reader.config_mut().expand_empty_elements = true;
    let mut events: Vec<EventNode> = Vec::new();
    // Element names from the root down to the current element.
    let mut stack: Vec<String> = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let tag = e.name().as_ref().to_owned();
                let path: Vec<&str> = stack.iter().map(String::as_str).chain([tag.as_str()]).collect();
                match path.as_slice() {
                    ["config", "event"] => {
                        let attrs = attributes(&e)?;
                        let name = named(&attrs, "event")?;
                        events.push(EventNode { name, observers: Vec::new() });
                    }
                    ["config", "event", "observer"] => {
                        let attrs = attributes(&e)?;
                        let name = named(&attrs, "observer")?;
                        let event = events.last_mut().expect("inside an event");
                        event.observers.push(ObserverNode { name, attrs });
                    }
                    [first, ..] if *first != "config" => return Err("the root element is not <config>".into()),
                    [_, "event", "observer", ..] if path.len() == 4 => {
                        return Err("an <observer> with child elements".into());
                    }
                    _ => {}
                }
                stack.push(tag);
            }
            Ok(Event::End(_)) => {
                stack.pop();
            }
            Ok(Event::Text(t)) => {
                // Text inside an observer would make `Dom` treat it as a
                // text node on merge; whitespace between elements is fine.
                if stack.len() == 3 && !t.bytes().all(|b| b.is_ascii_whitespace()) {
                    return Err("text inside an <observer>".into());
                }
            }
            Ok(Event::DocType(_)) => return Err("a DOCTYPE".into()),
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("does not parse: {e}")),
            _ => {}
        }
    }
    Ok(events)
}

/// The element's attributes as `DOMNode::nodeValue` reads them: entities
/// resolved, and literal tabs and line breaks normalized to spaces.
fn attributes(e: &quick_xml::events::BytesStart<'_>) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for attr in e.attributes() {
        let attr = attr.map_err(|e| format!("bad attribute: {e}"))?;
        let key = attr.key.as_ref().to_owned();
        let raw: &str = &attr.value;
        let normalized = raw.replace("\r\n", " ").replace(['\r', '\n', '\t'], " ");
        let value = quick_xml::escape::unescape(&normalized).map_err(|e| format!("bad attribute value: {e}"))?;
        out.push((key, value.into_owned()));
    }
    Ok(out)
}

fn named(attrs: &[(String, String)], what: &str) -> Result<String, String> {
    attrs
        .iter()
        .find(|(k, _)| k == "name")
        .map(|(_, v)| v.clone())
        .ok_or_else(|| format!("an <{what}> without a name"))
}

/// `json_encode` of the converter's array; [`check_keys`] has already
/// refused the keys PHP would not write the same way.
fn encode(doc: &[EventNode]) -> String {
    // The converter's output: event keys lowercased, a repeated key keeping
    // its first position with the last value (PHP array assignment).
    let mut out: Vec<(String, &EventNode)> = Vec::new();
    for event in doc {
        let key = event.name.to_lowercase();
        match out.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = event,
            None => out.push((key, event)),
        }
    }
    if out.is_empty() {
        return "[]".to_owned();
    }
    let mut json = String::from("{");
    for (i, (key, event)) in out.iter().enumerate() {
        if i > 0 {
            json.push(',');
        }
        php_json_string(key, &mut json, true);
        json.push(':');
        encode_observers(event, &mut json);
    }
    json.push('}');
    json
}

fn encode_observers(event: &EventNode, json: &mut String) {
    let mut observers: Vec<&ObserverNode> = Vec::new();
    for o in &event.observers {
        match observers.iter_mut().find(|e| e.name == o.name) {
            Some(slot) => *slot = o,
            None => observers.push(o),
        }
    }
    if observers.is_empty() {
        json.push_str("[]");
        return;
    }
    json.push('{');
    for (i, o) in observers.iter().enumerate() {
        if i > 0 {
            json.push(',');
        }
        php_json_string(&o.name, json, true);
        json.push_str(":{");
        let mut fields: Vec<(&str, String)> = Vec::new();
        let string = |s: &str| {
            let mut v = String::new();
            php_json_string(s, &mut v, true);
            v
        };
        if let Some(v) = o.attr("instance") {
            fields.push(("instance", string(v)));
        }
        if let Some(v) = o.attr("method") {
            fields.push(("method", string(v)));
        }
        if o.attr("disabled") == Some("true") {
            fields.push(("disabled", "true".to_owned()));
        }
        if o.attr("shared") == Some("false") {
            fields.push(("shared", "false".to_owned()));
        }
        fields.push(("name", string(&o.name)));
        for (j, (k, v)) in fields.iter().enumerate() {
            if j > 0 {
                json.push(',');
            }
            php_json_string(k, json, true);
            json.push(':');
            json.push_str(v);
        }
        json.push('}');
    }
    json.push('}');
}

/// Whether PHP would store `key` as an integer array key (a canonical
/// decimal in `i64` range), which changes how `json_encode` writes the array.
fn int_like(key: &str) -> bool {
    let digits = key.strip_prefix('-').unwrap_or(key);
    !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
        && key != "-0"
        && key.parse::<i64>().is_ok()
}

/// Names `encode` cannot write the way PHP would.
fn check_keys(doc: &[EventNode]) -> Result<(), String> {
    for event in doc {
        if !event.name.is_ascii() || int_like(&event.name.to_lowercase()) {
            return Err(format!("event name `{}`", event.name));
        }
        for o in &event.observers {
            if int_like(&o.name) {
                return Err(format!("observer name `{}`", o.name));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(files: &[&str]) -> String {
        let mut doc: Option<Vec<EventNode>> = None;
        for f in files {
            let events = parse(f).unwrap();
            match &mut doc {
                None => doc = Some(events),
                Some(d) => merge(d, events).unwrap(),
            }
        }
        let doc = doc.unwrap_or_default();
        check_keys(&doc).unwrap();
        encode(&doc)
    }

    #[test]
    fn merges_like_dom_and_encodes_like_json_encode() {
        let a = r#"<?xml version="1.0"?>
<config xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:noNamespaceSchemaLocation="urn:magento:framework:Event/etc/events.xsd">
    <event name="Sales_Order_Save_After">
        <observer name="one" instance="A\One" shared="false"/>
        <observer name="two" instance="A\Two" method="run"/>
    </event>
    <event name="empty"/>
</config>"#;
        let b = r#"<config>
    <event name="Sales_Order_Save_After">
        <observer name="two" disabled="true"/>
        <observer name="three" instance="B/Three &amp; co"/>
    </event>
    <event name="later"><observer name="x" instance="X"/></event>
</config>"#;
        assert_eq!(
            json(&[a, b]),
            r#"{"sales_order_save_after":{"one":{"instance":"A\\One","shared":false,"name":"one"},"two":{"instance":"A\\Two","method":"run","disabled":true,"name":"two"},"three":{"instance":"B\/Three & co","name":"three"}},"empty":[],"later":{"x":{"instance":"X","name":"x"}}}"#
        );
    }

    #[test]
    fn no_files_is_an_empty_list() {
        assert_eq!(json(&[]), "[]");
    }

    #[test]
    fn refuses_what_php_would_not_merge_or_encode_the_same() {
        assert!(parse(r#"<config><event><observer name="a"/></event></config>"#).is_err());
        assert!(parse(r#"<config><event name="e"><observer instance="a"/></event></config>"#).is_err());
        let dup = parse(r#"<config><event name="e"/><event name="e"/></config>"#).unwrap();
        let mut doc = dup;
        assert!(merge(&mut doc, parse(r#"<config><event name="e"/></config>"#).unwrap()).is_err());
        assert!(check_keys(&parse(r#"<config><event name="42"/></config>"#).unwrap()).is_err());
    }
}
