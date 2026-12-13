//! ASDF のツリー（YAML の文書）を値の木にする。
//!
//! 値は文字のまま持ち、数や真偽として読むのは使う側で決める。YAML 1.1 と 1.2 で
//! 読み方の違う値（`yes`・`0o17` など）があり、ASDF のスキーマが型を決めるため。

use std::collections::HashMap;

use saphyr_parser::{Event, Parser, ScalarStyle, Tag};

/// 1 つの値。タグは `tag:stsci.edu:asdf/core/ndarray-1.1.0` のように前置きを解いた形。
#[derive(Debug, Clone, PartialEq)]
pub struct Value {
    pub tag: Option<String>,
    pub node: Node,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    /// 文字の値。`plain` は引用符も `|` も使わずに書いてあったか（数や null として読めるのはこれだけ）。
    Scalar {
        text: String,
        plain: bool,
    },
    Seq(Vec<Value>),
    /// 鍵は文字にする。鍵に表や列を使う YAML は ASDF にないので、その鍵は空の文字になる。
    Map(Vec<(String, Value)>),
}

/// 入れ子の深さの上限。壊れたファイルで再帰が深くなりすぎないように。
const MAX_DEPTH: usize = 128;
/// 値の数の上限。別名（`*a`）で同じ値を何度も複写させるファイル（billion laughs）で、
/// メモリを使い果たさないように。
const MAX_NODES: usize = 4_000_000;

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        match &self.node {
            Node::Map(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// `roman.meta.wcsinfo` のような点で区切った道をたどる。
    pub fn at(&self, path: &str) -> Option<&Value> {
        path.split('.').try_fold(self, |v, key| v.get(key))
    }

    pub fn items(&self) -> &[Value] {
        match &self.node {
            Node::Seq(items) => items,
            _ => &[],
        }
    }

    pub fn text(&self) -> Option<&str> {
        match &self.node {
            Node::Scalar { text, .. } => Some(text),
            _ => None,
        }
    }

    /// 引用符なしで書いた null（`~`・`null`・空）。
    pub fn is_null(&self) -> bool {
        matches!(&self.node, Node::Scalar { text, plain: true }
            if matches!(text.as_str(), "" | "~" | "null" | "Null" | "NULL"))
    }

    pub fn as_f64(&self) -> Option<f64> {
        let Node::Scalar { text, plain: true } = &self.node else {
            return None;
        };
        let t = text.trim();
        match t {
            ".nan" | ".NaN" | ".NAN" => Some(f64::NAN),
            ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF" => Some(f64::INFINITY),
            "-.inf" | "-.Inf" | "-.INF" => Some(f64::NEG_INFINITY),
            _ => self.as_i64().map(|i| i as f64).or_else(|| t.parse().ok()),
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        let Node::Scalar { text, plain: true } = &self.node else {
            return None;
        };
        let t = text.trim().replace('_', "");
        let (negative, digits) = match t.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, t.strip_prefix('+').unwrap_or(&t)),
        };
        let magnitude = if let Some(hex) = digits.strip_prefix("0x") {
            i64::from_str_radix(hex, 16).ok()?
        } else if let Some(oct) = digits.strip_prefix("0o") {
            i64::from_str_radix(oct, 8).ok()?
        } else {
            digits.parse::<i64>().ok()?
        };
        Some(if negative { -magnitude } else { magnitude })
    }

    /// タグの名前が `name` を含むか（`core/ndarray-` など。版は問わない）。
    pub fn tagged(&self, name: &str) -> bool {
        self.tag.as_deref().is_some_and(|t| t.contains(name))
    }
}

/// YAML の最初の文書を読む。文書がなければ `None`。
pub fn parse(text: &str) -> Result<Option<Value>, String> {
    let mut reader = Reader {
        parser: Parser::new_from_str(text),
        anchors: HashMap::new(),
        nodes: 0,
    };
    loop {
        match reader.next()? {
            Event::StreamStart => {}
            Event::DocumentStart(_) => break,
            Event::StreamEnd => return Ok(None),
            other => return Err(format!("unexpected YAML event {other:?}")),
        }
    }
    let first = reader.next()?;
    Ok(Some(reader.value(first, 0)?))
}

struct Reader<'a> {
    parser: Parser<'a, saphyr_parser::StrInput<'a>>,
    anchors: HashMap<usize, Value>,
    nodes: usize,
}

impl<'a> Reader<'a> {
    fn next(&mut self) -> Result<Event<'a>, String> {
        match self.parser.next_event() {
            Some(Ok((event, _))) => Ok(event),
            Some(Err(e)) => Err(format!("YAML: {e}")),
            None => Err("YAML ended early".into()),
        }
    }

    fn count(&mut self, n: usize) -> Result<(), String> {
        self.nodes += n;
        if self.nodes > MAX_NODES {
            return Err(format!("YAML has more than {MAX_NODES} values"));
        }
        Ok(())
    }

    fn value(&mut self, event: Event<'a>, depth: usize) -> Result<Value, String> {
        if depth > MAX_DEPTH {
            return Err(format!("YAML is nested deeper than {MAX_DEPTH}"));
        }
        self.count(1)?;
        let (anchor, value) = match event {
            Event::Scalar(text, style, anchor, tag) => (
                anchor,
                Value {
                    tag: tag.map(|t| full_tag(&t)),
                    node: Node::Scalar {
                        text: text.into_owned(),
                        plain: style == ScalarStyle::Plain,
                    },
                },
            ),
            Event::SequenceStart(anchor, tag) => {
                let mut items = Vec::new();
                loop {
                    match self.next()? {
                        Event::SequenceEnd => break,
                        e => items.push(self.value(e, depth + 1)?),
                    }
                }
                (
                    anchor,
                    Value {
                        tag: tag.map(|t| full_tag(&t)),
                        node: Node::Seq(items),
                    },
                )
            }
            Event::MappingStart(anchor, tag) => {
                let mut entries = Vec::new();
                loop {
                    let key = match self.next()? {
                        Event::MappingEnd => break,
                        e => self.value(e, depth + 1)?,
                    };
                    let next = self.next()?;
                    let value = self.value(next, depth + 1)?;
                    entries.push((key.text().unwrap_or_default().to_owned(), value));
                }
                (
                    anchor,
                    Value {
                        tag: tag.map(|t| full_tag(&t)),
                        node: Node::Map(entries),
                    },
                )
            }
            Event::Alias(id) => {
                let found = self
                    .anchors
                    .get(&id)
                    .cloned()
                    .ok_or_else(|| format!("YAML alias to unknown anchor {id}"))?;
                self.count(size(&found))?;
                return Ok(found);
            }
            other => return Err(format!("unexpected YAML event {other:?}")),
        };
        if anchor != 0 {
            self.anchors.insert(anchor, value.clone());
        }
        Ok(value)
    }
}

fn full_tag(tag: &Tag) -> String {
    format!("{}{}", tag.handle, tag.suffix)
}

fn size(v: &Value) -> usize {
    1 + match &v.node {
        Node::Scalar { .. } => 0,
        Node::Seq(items) => items.iter().map(size).sum(),
        Node::Map(entries) => entries.iter().map(|(_, v)| size(v)).sum(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_resolved_through_the_tag_directive() {
        let doc = "%YAML 1.1\n%TAG ! tag:stsci.edu:asdf/\n--- !core/asdf-1.1.0\nx: !core/ndarray-1.1.0 {source: 0}\n...\n";
        let tree = parse(doc).unwrap().unwrap();
        assert_eq!(
            tree.tag.as_deref(),
            Some("tag:stsci.edu:asdf/core/asdf-1.1.0")
        );
        assert!(tree.get("x").unwrap().tagged("core/ndarray-"));
        assert_eq!(tree.at("x.source").unwrap().as_i64(), Some(0));
    }

    #[test]
    fn quoted_numbers_stay_text() {
        let tree = parse("a: '12'\nb: 12\nc: 0x1f\nd: -.inf\n")
            .unwrap()
            .unwrap();
        assert_eq!(tree.get("a").unwrap().as_i64(), None);
        assert_eq!(tree.get("a").unwrap().text(), Some("12"));
        assert_eq!(tree.get("b").unwrap().as_i64(), Some(12));
        assert_eq!(tree.get("c").unwrap().as_i64(), Some(31));
        assert_eq!(tree.get("d").unwrap().as_f64(), Some(f64::NEG_INFINITY));
    }

    #[test]
    fn aliases_copy_the_anchored_value() {
        let tree = parse("a: &x [1, 2]\nb: *x\n").unwrap().unwrap();
        assert_eq!(tree.get("b").unwrap().items().len(), 2);
    }

    #[test]
    fn alias_bombs_stop_with_an_error() {
        let mut doc = String::from("a0: &a0 [x, x, x, x, x, x, x, x, x, x]\n");
        for i in 1..12 {
            let p = i - 1;
            doc.push_str(&format!(
                "a{i}: &a{i} [*a{p}, *a{p}, *a{p}, *a{p}, *a{p}, *a{p}, *a{p}, *a{p}, *a{p}, *a{p}]\n"
            ));
        }
        assert!(parse(&doc).unwrap_err().contains("more than"));
    }

    #[test]
    fn deep_nesting_stops_with_an_error() {
        let doc = format!("{}{}", "[".repeat(500), "]".repeat(500));
        assert!(parse(&doc).is_err());
    }
}
