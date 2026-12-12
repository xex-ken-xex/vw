//! ツリーの `ndarray` を見つけ、画素の値（F32）に読む。

use crate::file::AsdfFile;
use crate::tree::{Node, Value};

/// 画像にできる配列（数の、2 次元以上）。
#[derive(Debug, Clone, PartialEq)]
pub struct Array {
    /// ツリーの中の道（`roman.data`、列の中なら `list.0`）。
    pub path: String,
    /// 大きさ。先頭が外側（行の並び `[.., 縦, 横]`）。ストリームの配列は、ブロックの長さから決めた値。
    pub shape: Vec<usize>,
    pub kind: Scalar,
    pub big_endian: bool,
    pub source: Source,
    /// バイトで数えた要素の並び。書いていなければ詰めた並び。
    pub strides: Vec<i64>,
    pub offset: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    Block(usize),
    /// ツリーの中に数で書いた値（詰めた順）。
    Inline(Vec<f64>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scalar {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    I64,
    U64,
    F16,
    F32,
    F64,
    Bool,
}

impl Scalar {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "int8" => Self::I8,
            "uint8" => Self::U8,
            "int16" => Self::I16,
            "uint16" => Self::U16,
            "int32" => Self::I32,
            "uint32" => Self::U32,
            "int64" => Self::I64,
            "uint64" => Self::U64,
            "float16" => Self::F16,
            "float32" => Self::F32,
            "float64" => Self::F64,
            "bool8" => Self::Bool,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::I8 => "int8",
            Self::U8 => "uint8",
            Self::I16 => "int16",
            Self::U16 => "uint16",
            Self::I32 => "int32",
            Self::U32 => "uint32",
            Self::I64 => "int64",
            Self::U64 => "uint64",
            Self::F16 => "float16",
            Self::F32 => "float32",
            Self::F64 => "float64",
            Self::Bool => "bool8",
        }
    }

    pub fn size(self) -> usize {
        match self {
            Self::I8 | Self::U8 | Self::Bool => 1,
            Self::I16 | Self::U16 | Self::F16 => 2,
            Self::I32 | Self::U32 | Self::F32 => 4,
            Self::I64 | Self::U64 | Self::F64 => 8,
        }
    }

    fn read(self, b: &[u8], big: bool) -> f32 {
        macro_rules! num {
            ($t:ty) => {{
                let a = b.try_into().expect("element size");
                if big {
                    <$t>::from_be_bytes(a)
                } else {
                    <$t>::from_le_bytes(a)
                }
            }};
        }
        match self {
            Self::I8 => b[0] as i8 as f32,
            Self::U8 | Self::Bool => b[0] as f32,
            Self::I16 => num!(i16) as f32,
            Self::U16 => num!(u16) as f32,
            Self::I32 => num!(i32) as f32,
            Self::U32 => num!(u32) as f32,
            Self::I64 => num!(i64) as f32,
            Self::U64 => num!(u64) as f32,
            Self::F16 => f16_to_f32(num!(u16)),
            Self::F32 => num!(f32),
            Self::F64 => num!(f64) as f32,
        }
    }
}

/// 半精度（IEEE 754 binary16）を単精度にする。Roman の `err` が float16 のため。
///
/// `half` クレートは使わない。この 1 つの変換のために依存を足すほどではないため。
pub fn f16_to_f32(h: u16) -> f32 {
    let sign = u32::from(h >> 15) << 31;
    let exp = u32::from((h >> 10) & 0x1f);
    let frac = u32::from(h & 0x3ff);
    let bits = match (exp, frac) {
        (0, 0) => sign,
        (0, f) => {
            // 非正規化数: 仮数を正規化して指数を合わせる。
            let shift = f.leading_zeros() - 21;
            let f = (f << shift) & 0x3ff;
            sign | ((127 - 15 + 1 - shift) << 23) | (f << 13)
        }
        (0x1f, f) => sign | 0x7f80_0000 | (f << 13),
        (e, f) => sign | ((e + 127 - 15) << 23) | (f << 13),
    };
    f32::from_bits(bits)
}

impl Array {
    pub fn width(&self) -> usize {
        self.shape[self.shape.len() - 1]
    }

    pub fn height(&self) -> usize {
        self.shape[self.shape.len() - 2]
    }

    /// 縦と横の外の次元の数を掛けた、面（フレーム）の数。
    pub fn planes(&self) -> usize {
        self.shape[..self.shape.len() - 2].iter().product()
    }

    /// 一覧に出す説明（`4088 × 4088 float32`、面があれば `3 × 20 × 30 int32`）。
    pub fn describe(&self) -> String {
        let dims: Vec<String> = self.shape.iter().map(ToString::to_string).collect();
        format!("{} {}", dims.join(" × "), self.kind.name())
    }

    /// `plane` 番目の面を、ファイルの行の順（最初の行が先）に読む。
    pub fn read_plane(
        &self,
        file: &AsdfFile<'_>,
        plane: usize,
        limit: usize,
    ) -> Result<Vec<f32>, String> {
        let (w, h) = (self.width(), self.height());
        if plane >= self.planes() {
            return Err(format!("no plane {plane}"));
        }
        let count = w
            .checked_mul(h)
            .filter(|&n| n.saturating_mul(4) <= limit)
            .ok_or("array is over the size limit")?;
        let index = plane_index(&self.shape, plane);
        if let Source::Inline(values) = &self.source {
            let start = plane * count;
            return values
                .get(start..start + count)
                .map(|v| v.iter().map(|&x| x as f32).collect())
                .ok_or_else(|| "inline array is shorter than its shape".into());
        }
        let Source::Block(b) = self.source else {
            unreachable!("inline handled above");
        };
        let block = file
            .blocks
            .get(b)
            .ok_or_else(|| format!("array {} points at missing block {b}", self.path))?;
        let bytes = block.data(limit.saturating_mul(4))?;
        let n = self.shape.len();
        let base = self.offset as i64
            + index
                .iter()
                .zip(&self.strides)
                .map(|(&i, &s)| i as i64 * s)
                .sum::<i64>();
        let (sy, sx) = (self.strides[n - 2], self.strides[n - 1]);
        let size = self.kind.size() as i64;
        // 面の四隅の要素がブロックの中にあれば、その間の要素も全部中にある。
        let corners = [0, (w as i64 - 1) * sx]
            .iter()
            .flat_map(|&x| [x, x + (h as i64 - 1) * sy])
            .map(|d| base + d)
            .collect::<Vec<_>>();
        let lo = *corners.iter().min().expect("4 corners");
        let hi = *corners.iter().max().expect("4 corners") + size;
        if lo < 0 || hi > bytes.len() as i64 {
            return Err(format!(
                "array {} reaches outside its block ({} bytes)",
                self.path,
                bytes.len()
            ));
        }
        let mut out = Vec::with_capacity(count);
        for y in 0..h as i64 {
            let row = base + y * sy;
            for x in 0..w as i64 {
                let at = (row + x * sx) as usize;
                out.push(
                    self.kind
                        .read(&bytes[at..at + size as usize], self.big_endian),
                );
            }
        }
        Ok(out)
    }
}

/// `plane` 番目の面の、縦と横の外の次元の番号（縦と横は 0）。
fn plane_index(shape: &[usize], mut plane: usize) -> Vec<usize> {
    let mut index = vec![0; shape.len()];
    for d in (0..shape.len() - 2).rev() {
        index[d] = plane % shape[d];
        plane /= shape[d];
    }
    index
}

/// ツリーの中の、画像にできる配列。ツリーの順に並べる。
pub fn arrays(file: &AsdfFile<'_>) -> Vec<Array> {
    let mut found = Vec::new();
    if let Some(tree) = &file.tree {
        walk(tree, String::new(), file, &mut found, 0);
    }
    found
}

/// 配列を探しに降りる深さの上限。gwcs の変換の木は深いが、配列はそこにない。
const MAX_WALK_DEPTH: usize = 32;

fn walk(v: &Value, path: String, file: &AsdfFile<'_>, found: &mut Vec<Array>, depth: usize) {
    if depth > MAX_WALK_DEPTH {
        return;
    }
    if v.tagged("core/ndarray-") {
        if let Some(a) = ndarray(v, path, file).filter(|a| a.shape.len() >= 2) {
            found.push(a);
        }
        return;
    }
    let join = |key: &str| {
        if path.is_empty() {
            key.to_owned()
        } else {
            format!("{path}.{key}")
        }
    };
    match &v.node {
        Node::Map(entries) => {
            for (k, child) in entries {
                walk(child, join(k), file, found, depth + 1);
            }
        }
        Node::Seq(items) => {
            for (i, child) in items.iter().enumerate() {
                walk(child, join(&i.to_string()), file, found, depth + 1);
            }
        }
        Node::Scalar { .. } => {}
    }
}

/// `ndarray` の値を読む。画像にできない（複素数・文字・構造体・外のファイル・
/// 大きさが 0）なら `None`。
fn ndarray(v: &Value, path: String, file: &AsdfFile<'_>) -> Option<Array> {
    let kind = Scalar::parse(v.get("datatype")?.text()?)?;
    let big_endian = v.get("byteorder").and_then(Value::text) == Some("big");
    let offset = match v.get("offset") {
        Some(o) => u64::try_from(o.as_i64()?).ok()?,
        None => 0,
    };
    let (source, streamed_len) = if let Some(data) = v.get("data") {
        let mut values = Vec::new();
        flatten(data, &mut values)?;
        (Source::Inline(values), None)
    } else {
        let s = v.get("source")?;
        // 負の番号は後ろから数える（ストリームの配列は `-1` で最後のブロックを指す）。
        let i = s.as_i64()?;
        let index = match usize::try_from(i) {
            Ok(i) => i,
            Err(_) => file
                .blocks
                .len()
                .checked_sub(usize::try_from(i.unsigned_abs()).ok()?)?,
        };
        let streamed = file.blocks.get(index).map(|b| b.size);
        (Source::Block(index), streamed)
    };
    let mut shape = Vec::new();
    let mut streamed_axis = false;
    for d in v.get("shape")?.items() {
        match d.as_i64() {
            Some(n) => shape.push(usize::try_from(n).ok()?),
            None if d.text() == Some("*") && shape.is_empty() => {
                streamed_axis = true;
                shape.push(0);
            }
            None => return None,
        }
    }
    if shape.is_empty() {
        return None;
    }
    let size = kind.size();
    if streamed_axis {
        let row: usize = shape[1..].iter().product::<usize>().checked_mul(size)?;
        shape[0] = usize::try_from(streamed_len?).ok()?.checked_div(row)?;
    }
    if shape.contains(&0) {
        return None;
    }
    let strides = match v.get("strides") {
        Some(s) => {
            let strides: Option<Vec<i64>> = s.items().iter().map(Value::as_i64).collect();
            strides.filter(|s| s.len() == shape.len())?
        }
        None => {
            let mut strides = vec![0i64; shape.len()];
            let mut step = size as i64;
            for d in (0..shape.len()).rev() {
                strides[d] = step;
                step = step.checked_mul(shape[d] as i64)?;
            }
            strides
        }
    };
    if let Source::Inline(values) = &source
        && values.len() != shape.iter().product::<usize>()
    {
        return None;
    }
    Some(Array {
        path,
        shape,
        kind,
        big_endian,
        source,
        strides,
        offset,
    })
}

/// 入れ子の列を詰めた順に並べる。数でない値（複素数の文字など）があれば `None`。
fn flatten(v: &Value, out: &mut Vec<f64>) -> Option<()> {
    match &v.node {
        Node::Seq(items) => items.iter().try_for_each(|i| flatten(i, out)),
        Node::Scalar { text, .. } => {
            let x = match text.as_str() {
                "true" | "True" => 1.0,
                "false" | "False" => 0.0,
                _ => v.as_f64()?,
            };
            out.push(x);
            Some(())
        }
        Node::Map(_) => None,
    }
}

/// 最初に見せる配列: Roman の `roman.data`、なければ面のいちばん大きい配列（同じなら先のもの）。
pub fn default_array(arrays: &[Array]) -> Option<&Array> {
    arrays.iter().find(|a| a.path == ROMAN_DATA).or_else(|| {
        arrays
            .iter()
            .rev()
            .max_by_key(|a| a.width().saturating_mul(a.height()))
    })
}

/// Roman の科学の画像の道。
pub const ROMAN_DATA: &str = "roman.data";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_floats_convert_including_subnormals_and_infinity() {
        assert_eq!(f16_to_f32(0x3c00), 1.0);
        assert_eq!(f16_to_f32(0xc000), -2.0);
        assert_eq!(f16_to_f32(0x7bff), 65504.0);
        assert_eq!(f16_to_f32(0x0001), 2f32.powi(-24));
        assert_eq!(f16_to_f32(0x7c00), f32::INFINITY);
        assert!(f16_to_f32(0x7e00).is_nan());
    }

    #[test]
    fn planes_count_the_outer_dimensions() {
        assert_eq!(plane_index(&[2, 3, 4, 5], 4), vec![1, 1, 0, 0]);
    }
}
