//! ツリーをメタデータの欄に並べる。

use vw_core::Metadata;

use crate::tree::{Node, Value};

/// 欄に並べる値の数の上限。gwcs の変換の木や大きな表で、欄と検索カタログが膨れすぎないように。
const MAX_ENTRIES: usize = 20_000;
/// 数の列を 1 つの値にまとめるときに並べる数の上限。
const MAX_LIST: usize = 64;

/// ツリーの値を `roman.meta.exposure.start_time` のような鍵で `group` に足す。
/// 配列は中身を並べず、形と型だけを書く。
pub fn tree(meta: &mut Metadata, group: &str, tree: &Value) {
    let mut count = 0;
    walk(meta, group, tree, String::new(), &mut count);
    if count > MAX_ENTRIES {
        meta.push(
            group,
            "…",
            format!("{} more values not shown", count - MAX_ENTRIES),
        );
    }
}

fn walk(meta: &mut Metadata, group: &str, v: &Value, path: String, count: &mut usize) {
    let join = |key: &str| {
        if path.is_empty() {
            key.to_owned()
        } else {
            format!("{path}.{key}")
        }
    };
    if v.tagged("core/ndarray-") {
        push(meta, group, &path, ndarray_summary(v), count);
        return;
    }
    match &v.node {
        Node::Scalar { text, .. } => push(meta, group, &path, text.clone(), count),
        Node::Seq(items) if items.iter().all(is_scalar) => {
            let mut parts: Vec<&str> = items
                .iter()
                .take(MAX_LIST)
                .filter_map(Value::text)
                .collect();
            if items.len() > MAX_LIST {
                parts.push("…");
            }
            push(meta, group, &path, format!("[{}]", parts.join(", ")), count);
        }
        Node::Seq(items) => {
            for (i, child) in items.iter().enumerate() {
                walk(meta, group, child, join(&i.to_string()), count);
            }
        }
        Node::Map(entries) => {
            if entries.is_empty()
                && let Some(tag) = &v.tag
            {
                push(meta, group, &path, short_tag(tag).to_owned(), count);
            }
            for (k, child) in entries {
                walk(meta, group, child, join(k), count);
            }
        }
    }
}

fn is_scalar(v: &Value) -> bool {
    matches!(v.node, Node::Scalar { .. })
}

fn push(meta: &mut Metadata, group: &str, path: &str, value: String, count: &mut usize) {
    *count += 1;
    if *count <= MAX_ENTRIES {
        meta.push(group, path, value);
    }
}

fn ndarray_summary(v: &Value) -> String {
    let shape: Vec<String> = v
        .get("shape")
        .map(|s| {
            s.items()
                .iter()
                .filter_map(Value::text)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let kind = v
        .get("datatype")
        .and_then(Value::text)
        .unwrap_or("structured");
    format!("ndarray {} {kind}", shape.join(" × "))
}

/// `tag:stsci.edu:asdf/core/ndarray-1.1.0` の最後の名前（`ndarray-1.1.0`）。
fn short_tag(tag: &str) -> &str {
    tag.rsplit(['/', ':']).next().unwrap_or(tag)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_values_get_dotted_keys_and_arrays_only_a_summary() {
        let t = crate::tree::parse(
            "%TAG ! tag:stsci.edu:asdf/\n--- !core/asdf-1.1.0\n\
             roman:\n  meta: {exposure: {start_time: '2027-01-01'}, list: [1, 2, 3]}\n  \
             data: !core/ndarray-1.1.0 {source: 0, datatype: float32, shape: [4, 5]}\n...\n",
        )
        .unwrap()
        .unwrap();
        let mut m = Metadata::default();
        tree(&mut m, "ASDF tree", &t);
        assert_eq!(
            m.get("ASDF tree", "roman.meta.exposure.start_time"),
            Some("2027-01-01")
        );
        assert_eq!(m.get("ASDF tree", "roman.meta.list"), Some("[1, 2, 3]"));
        assert_eq!(
            m.get("ASDF tree", "roman.data"),
            Some("ndarray 4 × 5 float32")
        );
        assert_eq!(m.get("ASDF tree", "roman.data.source"), None);
    }
}
