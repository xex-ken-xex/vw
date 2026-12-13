//! ASDF（Advanced Scientific Data Format、Roman 宇宙望遠鏡の形式）のデコーダプラグイン。読むだけ。
//!
//! - ファイルは先頭の行、YAML のツリー、バイナリブロックの順。ツリーの `ndarray` がブロックの
//!   どこをどの型で読むかを指す。ブロックの圧縮は zlib・bzp2・lz4
//! - 数で 2 次元以上の配列を画像の候補にし、縦と横の外の次元は 1 枚ずつのフレームにする。
//!   最初に見せるのは Roman の `roman.data`、なければ面のいちばん大きい配列。見せる配列は
//!   [`Choices`] で選ぶ
//! - 画像は F32。黒と白・上下の向き・欠損の色は FITS の設定を使う（同じ天体の画像で、
//!   形式ごとに変えたい場面がないため）
//! - 空の座標は Roman の `meta.wcsinfo` から（[`wcs`]）。gwcs は読まない
//!
//! 読み込みのクレート（asdf-core など）は使わず自前で読む。2026 年に出た 1 人の作のクレートで、
//! 使う人がまだ少なく、vw に要るのは読むことだけで量も多くないため（ken 2026-12-12）。
//! ファイルはバイト列から読む（メモリマップは Windows でファイルを動かせなくなるため使わない）。

mod array;
mod file;
mod meta;
mod tree;
pub mod wcs;

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::{Arc, Mutex};

use vw_core::{ColorModel, DecodeError, DecoderPlugin, Metadata, PixelData, VwImage};
use vw_fits::Stretch;

pub use array::{Array, ROMAN_DATA};
pub use file::is_asdf;

/// プラグインの名前（[`DecoderPlugin::name`]）。
pub const NAME: &str = "ASDF";
/// メタデータの見出し。ファイルと表示中の配列のまとめ。
pub const GROUP: &str = "ASDF";
/// 画像にできる配列の一覧（鍵が道、値が形と型）。
pub const ARRAYS_GROUP: &str = "ASDF arrays";
/// ツリーの全部の値。
pub const TREE_GROUP: &str = "ASDF tree";
/// Roman のモザイクの `wcsinfo` を読み替えた FITS のカード。見出しを `FITS` で始めるのは、
/// 色の合成・貼り合わせが `FITS` で始まる見出しから WCS を引くため。
pub const WCS_GROUP: &str = "FITS WCS from ASDF";

pub const FORMAT: &str = "Format";
pub const ARRAY: &str = "Array";
pub const SHAPE: &str = "Shape";
pub const COMPRESSION: &str = "Compression";

/// 対応する拡張子。
pub const EXTENSIONS: [&str; 1] = ["asdf"];

/// ファイルごとに選んだ配列（[`Array::path`]）。
pub type Choices = vw_core::choice::Choices<String>;

/// 黒と白。決められなければ `None`。
type Window = Option<(f32, f32)>;

pub struct AsdfPlugin {
    options: vw_fits::SharedOptions,
    choices: Choices,
    /// 全部の面の黒と白。面を送るたびに全部の面を読み直さないように覚える。
    windows: Arc<Mutex<HashMap<u64, Window>>>,
}

impl Default for AsdfPlugin {
    fn default() -> Self {
        Self::new(vw_fits::SharedOptions::default(), Choices::default())
    }
}

/// 覚えておく黒と白の数。超えたら全部忘れる。
const KEEP_WINDOWS: usize = 64;
/// 黒と白を決めるのに見る面の数の上限。面の多いファイルで重くならないよう、等間隔に選ぶ。
const WINDOW_PLANES: usize = 16;

/// 画像にできる配列の一覧。配列を切り替えるメニューとキーに使う。
pub fn arrays(data: &[u8]) -> Result<Vec<Array>, DecodeError> {
    Ok(array::arrays(&open(data)?))
}

/// 星図に出す範囲。Roman の `wcsinfo` がなければ `None`。
pub fn sky(data: &[u8]) -> Option<vw_fits::Sky> {
    let file = open(data).ok()?;
    let tree = file.tree.as_ref()?;
    let arrays = array::arrays(&file);
    let size = array::default_array(&arrays).map(|a| (a.width(), a.height()));
    wcs::sky(tree, size)
}

/// FITS の中に入れた ASDF（JWST の `ASDF` の HDU）のツリーを、[`TREE_GROUP`] に足す。
/// 配列は FITS の HDU を指す（`source: fits:SCI,1`）ので読まず、ツリーの値だけを出す。
/// 読めなければ、読めなかったことを `meta` の読み取りの問題に残す。
pub fn push_embedded(bytes: &[u8], meta: &mut Metadata) {
    match file::open(bytes) {
        Ok(file) => {
            if let Some(tree) = &file.tree {
                meta::tree(meta, TREE_GROUP, tree);
            }
        }
        Err(e) => meta.problem(TREE_GROUP, "", e),
    }
}

/// ファイルの先頭からツリーの終わりまで。星図のように配列の要らない読み手が、数百 MB の
/// ファイルを全部読まずに済むように。ツリーの終わりが見つからなければ全部。
pub fn read_tree_part(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    const STEP: usize = 1 << 20;
    let mut f = std::fs::File::open(path)?;
    let mut data = Vec::new();
    loop {
        let before = data.len();
        (&mut f).take(STEP as u64).read_to_end(&mut data)?;
        let from = before.saturating_sub(8);
        if data.len() == before || file::tree_ends_in(&data[from..]) {
            return Ok(data);
        }
    }
}

/// Roman の撮った日時（`roman.meta.exposure.start_time`）。
pub fn start_time(data: &[u8]) -> Option<String> {
    let file = open(data).ok()?;
    file.tree?
        .at("roman.meta.exposure.start_time")?
        .text()
        .map(str::to_owned)
}

fn open(data: &[u8]) -> Result<file::AsdfFile<'_>, DecodeError> {
    file::open(data).map_err(|e| DecodeError::Invalid(format!("ASDF: {e}")))
}

impl AsdfPlugin {
    pub fn new(options: vw_fits::SharedOptions, choices: Choices) -> Self {
        Self {
            options,
            choices,
            windows: Arc::default(),
        }
    }

    /// 見せる配列。選んだものがなければ（別のファイルの鍵とぶつかったときも）既定の配列。
    fn chosen<'a>(&self, data: &[u8], arrays: &'a [Array]) -> Result<&'a Array, DecodeError> {
        let picked = self
            .choices
            .get(data)
            .and_then(|p| arrays.iter().find(|a| a.path == p));
        picked
            .or_else(|| array::default_array(arrays))
            .ok_or_else(|| DecodeError::Unsupported("ASDF file has no 2-D numeric array".into()))
    }

    fn decode_plane(&self, data: &[u8], frame: usize) -> Result<VwImage, DecodeError> {
        let file = open(data)?;
        let arrays = array::arrays(&file);
        let chosen = self.chosen(data, &arrays)?;
        let limit = vw_core::limits::max_image_bytes();
        let values = chosen
            .read_plane(&file, frame, limit)
            .map_err(|e| DecodeError::Invalid(format!("ASDF: {e}")))?;
        let (w, h) = (chosen.width(), chosen.height());
        let mut img = VwImage::new(w as u32, h as u32, ColorModel::Gray, PixelData::F32(values))
            .map_err(DecodeError::Invalid)?;
        let options = self.options.get();
        if options.flip_rows {
            img.apply_orientation(4);
        }
        let planes = chosen.planes();
        let same = planes > 1 && options.same_window_for_planes;
        img.window = if same {
            let key = window_key(data, &chosen.path, &format!("{options:?}"));
            self.remembered_window(key, || planes_window(&file, chosen, &options, limit))
        } else {
            None
        }
        .or_else(|| window(&img.data, &options));
        img.curve = options.curve;
        img.missing = options.missing;
        let mut metadata = self.metadata(&file, &arrays, chosen);
        if let Some(tree) = &file.tree
            && same_grid_as_science(chosen, &arrays)
            && let Some(cards) = wcs::cards(tree, w, h)
        {
            img.sky = vw_fits::sky_map(&wcs::lookup(&cards), h, options.flip_rows);
            for (k, v) in cards {
                metadata.push(WCS_GROUP, k, v);
            }
        }
        if options.flip_rows {
            metadata.push(GROUP, vw_fits::ROWS, vw_fits::ROWS_FLIPPED);
        }
        if same {
            metadata.push(GROUP, vw_fits::PLANES_WINDOW, vw_fits::PLANES_WINDOW_SAME);
        }
        metadata.push(GROUP, vw_fits::STRETCH, options.stretch.title());
        if options.stretch == Stretch::Percentile {
            for (key, percent) in [
                (vw_fits::BLACK_PERCENTILE, options.low_percent),
                (vw_fits::WHITE_PERCENTILE, options.high_percent),
            ] {
                metadata.push(GROUP, key, format!("{percent} %"));
            }
        }
        img.metadata = metadata;
        Ok(img)
    }

    fn remembered_window(
        &self,
        key: u64,
        make: impl FnOnce() -> Option<(f32, f32)>,
    ) -> Option<(f32, f32)> {
        if let Some(w) = self
            .windows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
        {
            return *w;
        }
        let w = make();
        let mut map = self.windows.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= KEEP_WINDOWS {
            map.clear();
        }
        map.insert(key, w);
        w
    }

    fn metadata(&self, file: &file::AsdfFile<'_>, arrays: &[Array], chosen: &Array) -> Metadata {
        let mut m = Metadata::default();
        let format = match &file.standard {
            Some(s) => format!("ASDF {} (standard {s})", file.version),
            None => format!("ASDF {}", file.version),
        };
        m.push(GROUP, FORMAT, format);
        m.push(GROUP, ARRAY, &chosen.path);
        m.push(GROUP, SHAPE, chosen.describe());
        if let array::Source::Block(b) = chosen.source
            && let Some(block) = file.blocks.get(b)
        {
            m.push(GROUP, COMPRESSION, block.compression.name());
        }
        for a in arrays {
            m.push(ARRAYS_GROUP, &a.path, a.describe());
        }
        if let Some(tree) = &file.tree {
            meta::tree(&mut m, TREE_GROUP, tree);
        }
        m
    }
}

/// `wcsinfo` は Roman の科学の画像の格子のもの。同じ大きさの配列（`dq`・`err` など）にだけ当てる。
fn same_grid_as_science(chosen: &Array, arrays: &[Array]) -> bool {
    arrays.iter().any(|a| {
        a.path == ROMAN_DATA && a.width() == chosen.width() && a.height() == chosen.height()
    })
}

fn window(data: &PixelData, options: &vw_fits::Options) -> Option<(f32, f32)> {
    vw_fits::stretch::window(
        data,
        options.stretch,
        options.low_percent,
        options.high_percent,
    )
}

fn window_key(data: &[u8], path: &str, extra: &impl Hash) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    vw_core::choice::file_key(data).hash(&mut h);
    path.hash(&mut h);
    extra.hash(&mut h);
    h.finish()
}

/// 配列の面を [`WINDOW_PLANES`] 枚まで等間隔に読み、まとめた値から黒と白を決める。
fn planes_window(
    file: &file::AsdfFile<'_>,
    chosen: &Array,
    options: &vw_fits::Options,
    limit: usize,
) -> Option<(f32, f32)> {
    let planes = chosen.planes();
    let count = planes.min(WINDOW_PLANES);
    // 1 面あたりの値の数。合わせて 100 万程度にする（stretch が間引く数と同じくらい）。
    let per_plane = (1_000_000 / count).max(1);
    let mut all = Vec::with_capacity(per_plane * count);
    for k in 0..count {
        let Ok(p) = chosen.read_plane(file, k * planes / count, limit) else {
            continue;
        };
        let step = (p.len() / per_plane).max(1);
        all.extend(p.iter().step_by(step));
    }
    window(&PixelData::F32(all), options)
}

impl DecoderPlugin for AsdfPlugin {
    fn name(&self) -> &str {
        NAME
    }

    fn extensions(&self) -> &[&str] {
        &EXTENSIONS
    }

    fn probe(&self, header: &[u8]) -> bool {
        is_asdf(header)
    }

    fn decode(&self, data: &[u8]) -> Result<VwImage, DecodeError> {
        self.decode_plane(data, 0)
    }

    fn frame_count(&self, data: &[u8]) -> Result<usize, DecodeError> {
        let arrays = arrays(data)?;
        Ok(self.chosen(data, &arrays)?.planes())
    }

    fn decode_frame(&self, data: &[u8], frame: usize) -> Result<VwImage, DecodeError> {
        self.decode_plane(data, frame)
    }

    fn decode_frame_at(
        &self,
        path: &Path,
        data: &[u8],
        frame: usize,
    ) -> Result<VwImage, DecodeError> {
        // 頭の `#ASDF ` は文字のファイルにも書ける。拡張子と頭の両方がそろったものだけ開く。
        if !has_asdf_extension(path) {
            return Err(DecodeError::Unsupported(format!(
                "{} starts like ASDF but has no .asdf extension",
                path.display()
            )));
        }
        self.decode_plane(data, frame)
    }

    fn read_metadata(&self, data: &[u8]) -> Result<Metadata, DecodeError> {
        let file = open(data)?;
        let arrays = array::arrays(&file);
        let chosen = self.chosen(data, &arrays)?;
        Ok(self.metadata(&file, &arrays, chosen))
    }
}

/// 拡張子が `.asdf` か。
pub fn has_asdf_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

#[cfg(test)]
mod tests;
