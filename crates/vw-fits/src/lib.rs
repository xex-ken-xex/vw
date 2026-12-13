//! FITS（天体の画像）のデコーダプラグイン。
//!
//! - 画像の HDU を 1 つ見せる。[`Choices`] で選んだ HDU、選んでいなければデータのある最初の画像
//!   （Primary が空の `.fz` や JWST なら最初の拡張）。その画像の 3 次元目以降（キューブの面、
//!   `NAXIS3=3` の 3 面）は、1 枚ずつのフレームにする（[`DecoderPlugin::frame_count`]）
//! - `BSCALE`・`BZERO` をかけた値にする。符号なし 16bit（`BZERO=32768`）は 16bit のまま持つ
//! - `BLANK` の画素と NaN は欠損として NaN にする（表示は黒）
//! - `ROWORDER` があれば行の並びをそれに従わせ、なければ設定で上下を返す
//! - `BAYERPAT` のモザイクは、設定に従って RGB にする
//! - 最初の黒と白を画素の分布から決める（[`stretch`]）
//! - tile 圧縮（RICE、GZIP）の `.fz` と、ファイル全体を gzip した `.fits.gz` も読む
//! - 場所の分かるライトには、近くやライブラリのダーク・フラット・バイアスを当てる（[`calibration`]）

mod bayer;
pub mod calibration;
pub mod cube;
mod hcompress;
mod header;
pub mod moments;
pub mod mosaic;
mod plio;
pub mod radio;
mod sky;
mod spectral;
pub mod spectrum;
pub mod stretch;
pub mod table;
mod tile;
mod write;

use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};

pub use vw_core::Curve;
use vw_core::{ColorModel, DecodeError, DecoderPlugin, Metadata, PixelData, VwImage};

pub use calibration::Calibration;
use header::Hdu;
pub use header::is_fits;
pub use sky::{
    ImageHeader, Sky, header_of_file, image_headers_of_file, pixel_map, sky, wcs_through,
};
pub use stretch::Stretch;

/// FITS のカードを引く `lookup` の WCS で、画素ごとの空の座標を出す。WCS がなければ `None`。
/// FITS でない形式（ASDF の Roman のモザイク）が、自分の座標を FITS のカードに読み替えて使う。
/// `height` は画像の高さ、`flipped` は表示で上下を返したか。
pub fn sky_map(
    lookup: &dyn Fn(&str) -> Option<String>,
    height: usize,
    flipped: bool,
) -> Option<Arc<dyn vw_core::sky::SkyMap>> {
    sky::ImageSky::read(lookup, height, flipped)
        .map(|s| Arc::new(s) as Arc<dyn vw_core::sky::SkyMap>)
}
pub use write::encode;

/// 表示の決め方。設定画面で変える。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Options {
    pub stretch: Stretch,
    /// [`Stretch::Percentile`] の黒と白の位置（％）。
    pub low_percent: f32,
    pub high_percent: f32,
    /// 黒と白の間の明るさの付け方。淡い星雲を見るときは直線以外にする。
    pub curve: Curve,
    /// `ROWORDER` のないファイルの上下を返す（規格どおり、最初の行を下にする）。
    pub flip_rows: bool,
    /// `BAYERPAT` のモザイクを RGB にする。
    pub demosaic: bool,
    /// キューブの面（チャンネル）全部に、同じ黒と白を使う。面ごとに決めると、隣の面と明るさを
    /// 比べられず、輝線のない面では雑音が強調されるため。
    pub same_window_for_planes: bool,
    /// 欠損（`BLANK`・NaN）を描く色（[`vw_core::VwImage::missing`]）。`None` は黒。
    pub missing: Option<[u8; 3]>,
    /// 検出器を並べたカメラの HDU（`DETSEC`）を、何も選んでいないときに 1 枚に組み立てて見せる。
    pub mosaic: bool,
    /// 組み立てた全体の画素数の上限（百万画素）。超えたら 2 × 2 画素ずつまとめて縮める。
    pub mosaic_max_megapixels: f32,
}

/// 欠損の色の既定。色の表のどの色とも見分けやすい、少し青みのある灰色。
pub const MISSING_COLOR: [u8; 3] = [112, 120, 136];

impl Default for Options {
    fn default() -> Self {
        Self {
            stretch: Stretch::Percentile,
            low_percent: 0.5,
            high_percent: 99.5,
            curve: Curve::Linear,
            flip_rows: false,
            demosaic: true,
            same_window_for_planes: true,
            missing: Some(MISSING_COLOR),
            mosaic: true,
            mosaic_max_megapixels: 400.0,
        }
    }
}

/// プラグインとアプリで共有する [`Options`]。読み込みスレッドごとに複製した `Registry` でも、
/// 設定を変えたらすぐ同じ値を使うため。
#[derive(Debug, Clone, Default)]
pub struct SharedOptions(Arc<RwLock<Options>>);

impl SharedOptions {
    pub fn get(&self) -> Options {
        *self.0.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set(&self, options: Options) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = options;
    }
}

#[derive(Default)]
pub struct FitsPlugin {
    options: SharedOptions,
    calibration: Calibration,
    cube_windows: CubeWindows,
    choices: Choices,
    embedded_asdf: Option<EmbeddedReader>,
}

/// FITS の中の ASDF（[`ASDF_EXTNAME`] の HDU のバイト）を読んで、メタデータに足すもの。
///
/// ASDF の読み込みは別のクレート（vw-asdf）にあり、それが FITS の WCS を使うので、
/// ここから呼ぶと依存が輪になる。アプリが差し込む。
pub type EmbeddedReader = Arc<dyn Fn(&[u8], &mut Metadata) + Send + Sync>;

/// JWST などが座標の変換（gwcs）とメタデータを ASDF で入れておく表の HDU の名前。
pub const ASDF_EXTNAME: &str = "ASDF";

impl FitsPlugin {
    pub fn new(options: SharedOptions, calibration: Calibration) -> Self {
        Self {
            options,
            calibration,
            cube_windows: CubeWindows::default(),
            choices: Choices::default(),
            embedded_asdf: None,
        }
    }

    /// FITS の中の ASDF を読むものを差し込む。
    pub fn with_embedded_asdf(mut self, reader: EmbeddedReader) -> Self {
        self.embedded_asdf = Some(reader);
        self
    }

    /// ASDF の HDU があれば、その中身を `meta` に足す。
    fn push_embedded_asdf(&self, data: &[u8], meta: &mut Metadata) {
        let Some(reader) = &self.embedded_asdf else {
            return;
        };
        let Ok(hdus) = header::hdus(data) else {
            return;
        };
        if let Some(bytes) = hdus.iter().find_map(|h| embedded_asdf(data, h)) {
            reader(bytes, meta);
        }
    }

    /// 見る HDU の選択を、アプリと共有する。
    pub fn with_choices(mut self, choices: Choices) -> Self {
        self.choices = choices;
        self
    }
}

/// ファイルごとに選んだ HDU の番号（Primary を 0 とした番号、[`Part::index`]）。
pub type Choices = vw_core::choice::Choices<usize>;

/// キューブ全体から決めた黒と白。面を送るたびに全体を読み直すと重いので、ファイルごとに覚える。
/// 鍵はヘッダの中身とファイルの長さと決め方（場所はデコーダに届かないことがあるため）。
#[derive(Default, Clone)]
struct CubeWindows(Arc<Mutex<HashMap<u64, (f32, f32)>>>);

impl CubeWindows {
    /// 覚えておく数。超えたら全部忘れる（キューブを次々に開いても増え続けないように）。
    const KEEP: usize = 64;

    fn get_or(&self, key: u64, make: impl FnOnce() -> Option<(f32, f32)>) -> Option<(f32, f32)> {
        if let Some(w) = self.0.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
            return Some(*w);
        }
        let window = make()?;
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= Self::KEEP {
            map.clear();
        }
        map.insert(key, window);
        Some(window)
    }
}

/// プラグインの名前。
pub const NAME: &str = "FITS";
/// メタデータの見出し。
pub const GROUP: &str = "FITS";
/// 画像の HDU が 2 つ以上あるとき、見ている HDU の名前（[`Part::name`]）を書く鍵。
pub const HDU: &str = "HDU";
/// 選べる HDU の一覧の見出し。鍵が [`Part::name`]、値が [`Part::detail`]。
pub const PARTS_GROUP: &str = "FITS HDUs";
/// 行の並びを返して表示したとき、メタデータに [`ROWS_FLIPPED`] を書く鍵。
/// 画面の行と FITS の y 座標の向きが逆になるので、WCS で位置を合わせるときに使う。
pub const ROWS: &str = "Rows";
pub const ROWS_FLIPPED: &str = "Turned upside down";
/// 表示の黒と白の決め方（[`Stretch::title`]）をメタデータに書く鍵。
pub const STRETCH: &str = "Black and white";
/// [`Stretch::Percentile`] のときに、黒と白にした割合を書く鍵。
pub const BLACK_PERCENTILE: &str = "Black percentile";
pub const WHITE_PERCENTILE: &str = "White percentile";
/// キューブの面が軸のどこか（周波数・速度・偏光）を書く鍵（[`radio`]）。
pub const PLANE: &str = "Plane";
/// キューブの全部の面に同じ黒と白を使ったことを書く鍵と値。
pub const PLANES_WINDOW: &str = "Black and white of planes";
pub const PLANES_WINDOW_SAME: &str = "Same for all planes";
/// 1 次元のスペクトルとして読んだとき、点の数と横軸の種類を書く鍵（[`spectrum`]）。
pub const SPECTRUM: &str = "Spectrum";
/// 表を見せているとき、表の種類と大きさを書く鍵（[`Part::detail`]）。
pub const TABLE: &str = "Table";
/// 検出器を並べて組み立てた全体（HDU の一覧の名前と、メタデータの鍵）。
pub const MOSAIC: &str = "Mosaic";

impl DecoderPlugin for FitsPlugin {
    fn name(&self) -> &str {
        NAME
    }

    fn extensions(&self) -> &[&str] {
        &["fits", "fit", "fts", "fz", "fits.gz", "fit.gz", "fts.gz"]
    }

    fn probe(&self, header: &[u8]) -> bool {
        header::is_fits(header)
    }

    fn decode(&self, data: &[u8]) -> Result<VwImage, DecodeError> {
        self.decode_frame(data, 0)
    }

    fn frame_count(&self, data: &[u8]) -> Result<usize, DecodeError> {
        let chosen = self.choices.get(data);
        let data = gunzip(data)?;
        let hdus = header::hdus(&data)?;
        Ok(
            match find_target(&hdus, chosen, self.options.get().mosaic)? {
                Target::Image(image) => image.planes,
                Target::Table(_) | Target::Mosaic(_) => 1,
            },
        )
    }

    fn decode_frame(&self, data: &[u8], frame: usize) -> Result<VwImage, DecodeError> {
        let file = gunzip(data)?;
        let mut img = decode_with(
            &file,
            frame,
            self.options.get(),
            None,
            Some(&self.cube_windows),
            self.choices.get(data),
        )?;
        self.push_embedded_asdf(&file, &mut img.metadata);
        Ok(img)
    }

    fn decode_frame_at(
        &self,
        path: &Path,
        data: &[u8],
        frame: usize,
    ) -> Result<VwImage, DecodeError> {
        let file = gunzip(data)?;
        let mut img = decode_with(
            &file,
            frame,
            self.options.get(),
            Some((&self.calibration, path)),
            Some(&self.cube_windows),
            self.choices.get(data),
        )?;
        self.push_embedded_asdf(&file, &mut img.metadata);
        Ok(img)
    }

    fn read_metadata(&self, data: &[u8]) -> Result<Metadata, DecodeError> {
        let chosen = self.choices.get(data);
        let data = gunzip(data)?;
        let hdus = header::hdus(&data)?;
        let mut meta = match find_target(&hdus, chosen, self.options.get().mosaic)? {
            Target::Image(image) => metadata(&hdus, &image, 0),
            Target::Table(index) => table_metadata(&hdus, index, None),
            Target::Mosaic(layout) => mosaic_metadata(&hdus, &layout, None),
        };
        self.push_embedded_asdf(&data, &mut meta);
        Ok(meta)
    }
}

/// `hdu` が ASDF を入れた表（`EXTNAME = 'ASDF'` の BINTABLE、1 行 1 列のバイトの列）なら、
/// その ASDF のバイト。列の幅（`NAXIS1`）が ASDF のファイル全体。
fn embedded_asdf<'a>(data: &'a [u8], hdu: &Hdu) -> Option<&'a [u8]> {
    if hdu.xtension() != Some("BINTABLE") || hdu.get("EXTNAME").map(str::trim) != Some(ASDF_EXTNAME)
    {
        return None;
    }
    let width = usize::try_from(hdu.int("NAXIS1")?).ok()?;
    let bytes = data.get(hdu.data_start..hdu.data_start.checked_add(width)?)?;
    bytes.starts_with(b"#ASDF ").then_some(bytes)
}

/// gzip で固めたファイルを展開する。そうでなければそのまま。
fn gunzip(data: &[u8]) -> Result<Cow<'_, [u8]>, DecodeError> {
    if !data.starts_with(&[0x1f, 0x8b]) {
        return Ok(Cow::Borrowed(data));
    }
    // 展開した大きさは展開してみるまで分からないので、画像の上限まで読んで、それでも続くなら断る。
    let limit = vw_core::limits::max_image_bytes() as u64;
    let mut out = Vec::new();
    flate2::read::MultiGzDecoder::new(data)
        .take(limit + 1)
        .read_to_end(&mut out)
        .map_err(|e| DecodeError::Invalid(format!("gzip: {e}")))?;
    vw_core::limits::check_bytes(out.len() as u64, "gzip-compressed FITS file")?;
    Ok(Cow::Owned(out))
}

/// 表示する画像の HDU と、その形。
pub(crate) struct Image<'a> {
    index: usize,
    hdu: &'a Hdu,
    /// tile 圧縮（BINTABLE に入った画像）か。
    compressed: bool,
    bitpix: i64,
    width: usize,
    height: usize,
    planes: usize,
    /// 3 次元目以降の軸の長さ。
    extra_axes: Vec<usize>,
}

impl Image<'_> {
    fn plane_pixels(&self) -> usize {
        self.width * self.height
    }

    fn part(&self) -> Part {
        Part {
            index: self.index,
            name: part_name(self.hdu, self.index),
            width: self.width,
            height: self.height,
            planes: self.planes,
            bitpix: self.bitpix,
            table: None,
        }
    }
}

/// HDU の番号と `EXTNAME`（`EXTVER` が 2 以上ならそれも）。
fn part_name(hdu: &Hdu, index: usize) -> String {
    match hdu.get("EXTNAME").map(str::trim).filter(|n| !n.is_empty()) {
        Some(name) => match hdu.int("EXTVER").filter(|&v| v > 1) {
            Some(version) => format!("{index} {name},{version}"),
            None => format!("{index} {name}"),
        },
        None => index.to_string(),
    }
}

/// 表の HDU を、選べるものの 1 つにする。幅と高さは列と行の数。
fn table_part(hdus: &[Hdu], index: usize) -> Option<Part> {
    let hdu = hdus.get(index)?;
    let kind = table::kind(hdu)?;
    Some(Part {
        index,
        name: part_name(hdu, index),
        width: hdu
            .int("TFIELDS")
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0),
        height: hdu
            .int("NAXIS2")
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0),
        planes: 1,
        bitpix: 0,
        table: Some(kind.name()),
    })
}

/// `index` の HDU を、選べるものにする（画像か表）。どちらでもなければ `None`。
fn part_at(hdus: &[Hdu], index: usize) -> Option<Part> {
    match image_at(hdus, index, 1) {
        Ok(Some(image)) => Some(image.part()),
        _ => table_part(hdus, index),
    }
}

/// 見られる HDU の 1 つ（[`parts`]）。画像か表。
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    /// Primary を 0 とした HDU の番号。
    pub index: usize,
    /// 番号と `EXTNAME`（`EXTVER` が 2 以上ならそれも）。`1 SCI`、`2 SCI,2`、名前がなければ `0`。
    pub name: String,
    pub width: usize,
    pub height: usize,
    /// 3 次元目以降の面の数。
    pub planes: usize,
    pub bitpix: i64,
    /// 表なら、その種類（`BINTABLE`・`TABLE`）。幅が列の数、高さが行の数。
    pub table: Option<&'static str>,
}

impl Part {
    /// 大きさと型（`2048 x 2048 x 3  -32`、表は `BINTABLE 5 columns x 4,000 rows`）。
    pub fn detail(&self) -> String {
        if let Some(kind) = self.table {
            return format!(
                "{kind} {}",
                vw_core::table::size_text(self.width, self.height)
            );
        }
        let planes = if self.planes > 1 {
            format!(" x {}", self.planes)
        } else {
            String::new()
        };
        format!("{} x {}{planes}  {}", self.width, self.height, self.bitpix)
    }
}

/// 見られる HDU（画像と表）の一覧。空の HDU は入らない。
pub fn parts(data: &[u8]) -> Result<Vec<Part>, DecodeError> {
    let data = gunzip(data)?;
    let hdus = header::hdus(&data)?;
    Ok(all_parts(&hdus))
}

/// 組み立てられるならモザイク（[`mosaic::MOSAIC`]）を先頭に、続けて画像と表の HDU。
fn all_parts(hdus: &[Hdu]) -> Vec<Part> {
    let mosaic = mosaic::layout(hdus).map(|layout| Part {
        index: mosaic::MOSAIC,
        name: MOSAIC.to_owned(),
        width: layout.width,
        height: layout.height,
        planes: 1,
        bitpix: -32,
        table: None,
    });
    mosaic
        .into_iter()
        .chain((0..hdus.len()).filter_map(|i| part_at(hdus, i)))
        .collect()
}

/// 見せるもの。画像か表。
enum Target<'a> {
    Image(Image<'a>),
    /// 表の HDU の番号。
    Table(usize),
    /// 検出器を並べて組み立てた全体。
    Mosaic(mosaic::Layout),
}

/// `chosen` がモザイク（[`mosaic::MOSAIC`]）か、何も選ばず `mosaic` がオンで組み立てられるなら、
/// 組み立てた全体。`chosen` の HDU が表ならそれ。そうでなければ [`find_image`]、画像がなければ最初の表。
fn find_target(
    hdus: &[Hdu],
    chosen: Option<usize>,
    mosaic: bool,
) -> Result<Target<'_>, DecodeError> {
    let wants_mosaic = match chosen {
        Some(index) => index == mosaic::MOSAIC,
        None => mosaic,
    };
    if wants_mosaic && let Some(layout) = mosaic::layout(hdus) {
        return Ok(Target::Mosaic(layout));
    }
    if let Some(index) = chosen
        && hdus.get(index).and_then(table::kind).is_some()
    {
        return Ok(Target::Table(index));
    }
    match find_image(hdus, chosen) {
        Ok(image) => Ok(Target::Image(image)),
        Err(e) => (0..hdus.len())
            .find(|&i| table::kind(&hdus[i]).is_some())
            .map(Target::Table)
            .ok_or(e),
    }
}

/// 見せる画像。`chosen` の HDU が画像ならそれ、そうでなければ [`default_image`]。
fn find_image(hdus: &[Hdu], chosen: Option<usize>) -> Result<Image<'_>, DecodeError> {
    if let Some(index) = chosen
        && let Some(image) = image_at(hdus, index, 1)?
    {
        return Ok(image);
    }
    default_image(hdus)
}

/// 何も選んでいないときに見せる、データのある最初の画像。
pub(crate) fn default_image(hdus: &[Hdu]) -> Result<Image<'_>, DecodeError> {
    // 軸が 1 本だけのデータは、ほかに画像がないときだけ使う。Primary に 1 次元の付属データを置き、
    // 本体の画像を拡張に入れるファイルがあるため。
    find_image_with_axes(hdus, 2).or_else(|_| find_image_with_axes(hdus, 1))
}

pub(crate) fn find_image_with_axes(
    hdus: &[Hdu],
    min_axes: usize,
) -> Result<Image<'_>, DecodeError> {
    for index in 0..hdus.len() {
        if let Some(image) = image_at(hdus, index, min_axes)? {
            return Ok(image);
        }
    }
    Err(DecodeError::Unsupported("FITS file has no image".into()))
}

/// `index` の HDU を画像として読む形。画像でない、軸が `min_axes` 本より少ない、データがないなら `None`。
pub(crate) fn image_at(
    hdus: &[Hdu],
    index: usize,
    min_axes: usize,
) -> Result<Option<Image<'_>>, DecodeError> {
    let Some(hdu) = hdus.get(index) else {
        return Ok(None);
    };
    let (compressed, prefix) = match hdu.xtension() {
        None | Some("IMAGE") => (false, ""),
        Some("BINTABLE") if hdu.logical("ZIMAGE") => (true, "Z"),
        _ => return Ok(None),
    };
    let Some(axes) = hdu.axes(prefix) else {
        return Ok(None);
    };
    if axes.len() < min_axes.max(1) || axes.contains(&0) {
        return Ok(None);
    }
    // 軸が 1 本だけのスペクトルは、高さ 1 画素の画像として読む（グラフで描くのはアプリ）。
    let (width, height) = (axes[0], axes.get(1).copied().unwrap_or(1));
    let extra_axes = axes.get(2..).unwrap_or_default();
    let Some(bitpix) = hdu.int(&format!("{prefix}BITPIX")) else {
        return Ok(None);
    };
    let planes = extra_axes
        .iter()
        .try_fold(1usize, |n, &a| n.checked_mul(a))
        .ok_or_else(|| {
            DecodeError::Unsupported(format!("FITS image {width} x {height} is too large"))
        })?;
    // tile 圧縮の整数は i64 に展開するので、1 画素の最大は 8 バイト。
    let bytes_per_pixel = if compressed {
        8
    } else {
        (bitpix.unsigned_abs() / 8).max(1)
    };
    vw_core::limits::check_image(width as u64, height as u64, bytes_per_pixel)?;
    Ok(Some(Image {
        index,
        hdu,
        compressed,
        bitpix,
        width,
        height,
        planes,
        extra_axes: extra_axes.to_vec(),
    }))
}

fn decode_with(
    data: &[u8],
    frame: usize,
    options: Options,
    calibration: Option<(&Calibration, &Path)>,
    cube_windows: Option<&CubeWindows>,
    chosen: Option<usize>,
) -> Result<VwImage, DecodeError> {
    let hdus = header::hdus(data)?;
    let image = match find_target(&hdus, chosen, options.mosaic)? {
        Target::Image(image) => image,
        Target::Table(index) => return decode_table(data, &hdus, index, frame),
        Target::Mosaic(layout) => return decode_mosaic(data, &hdus, &layout, frame, &options),
    };
    let default = default_image(&hdus).is_ok_and(|d| d.index == image.index);
    if frame >= image.planes {
        return Err(DecodeError::Invalid(format!("no frame {frame}")));
    }
    let stored = if image.compressed {
        compressed_plane(data, &image, frame)?
    } else {
        plain_plane(data, &image, frame)?
    };
    let (w, h) = (image.width, image.height);
    let mut pixels = to_pixels(stored, image.hdu);
    let pattern = bayer_pattern(image.hdu);
    let mut calibrated = Metadata::default();
    // キューブの面ごとに合うマスターはないので、1 面の画像だけに当てる。選んだ ERR や DQ のような
    // 付属の HDU は撮った光ではないので、何も選んでいないときの画像だけに当てる。
    if let Some((calibration, path)) = calibration.filter(|_| image.planes == 1 && default) {
        let get = |key: &str| {
            image
                .hdu
                .get(key)
                .or_else(|| hdus[0].get(key))
                .map(str::to_owned)
        };
        pixels = calibration.calibrate(path, &get, pattern.is_some(), pixels, &mut calibrated);
    }
    let mut color = ColorModel::Gray;
    if options.demosaic
        && image.planes == 1
        && let Some(pattern) = pattern
    {
        pixels = demosaic(pixels, w, h, pattern);
        color = ColorModel::Rgb;
    }
    let mut img = VwImage::new(w as u32, h as u32, color, pixels).map_err(DecodeError::Invalid)?;
    let flipped = bottom_up(image.hdu, options.flip_rows);
    if flipped {
        // 左右はそのまま、上下だけ返す（EXIF の向きの 4）。
        img.apply_orientation(4);
    }
    let cube = image.planes > 1 && options.same_window_for_planes;
    img.window = match cube_windows.filter(|_| cube) {
        Some(cache) => cache.get_or(cube_key(data, &image, &options), || {
            cube_window(data, &image, &options)
        }),
        None => None,
    }
    .or_else(|| {
        stretch::window(
            &img.data,
            options.stretch,
            options.low_percent,
            options.high_percent,
        )
    });
    img.curve = options.curve;
    img.missing = options.missing;
    let lookup = |key: &str| {
        image
            .hdu
            .get(key)
            .or_else(|| hdus[0].get(key))
            .map(str::to_owned)
    };
    img.sky = sky::ImageSky::read(&lookup, h, flipped)
        .map(|s| Arc::new(s) as Arc<dyn vw_core::sky::SkyMap>);
    img.metadata = metadata(&hdus, &image, frame);
    push_parts(&mut img.metadata, &hdus, image.index);
    if flipped {
        img.metadata.push(GROUP, ROWS, ROWS_FLIPPED);
    }
    if cube {
        img.metadata.push(GROUP, PLANES_WINDOW, PLANES_WINDOW_SAME);
    }
    img.metadata.push(GROUP, STRETCH, options.stretch.title());
    if options.stretch == Stretch::Percentile {
        for (key, percent) in [
            (BLACK_PERCENTILE, options.low_percent),
            (WHITE_PERCENTILE, options.high_percent),
        ] {
            img.metadata.push(GROUP, key, format!("{percent} %"));
        }
    }
    img.metadata.entries.extend(calibrated.entries);
    if let Some(s) = spectrum::of(image.hdu, &img) {
        img.metadata.push(GROUP, SPECTRUM, spectrum::summary(&s));
        img.spectrum = Some(Arc::new(s));
    }
    Ok(img)
}

/// 1 面目の値を、`BSCALE`・`BZERO` をかけたモザイクのまま実数で返す（校正のマスター用）。
pub(crate) fn mosaic_values(data: &[u8]) -> Result<Vec<f32>, DecodeError> {
    let data = gunzip(data)?;
    let hdus = header::hdus(&data)?;
    let image = default_image(&hdus)?;
    let stored = if image.compressed {
        compressed_plane(&data, &image, 0)?
    } else {
        plain_plane(&data, &image, 0)?
    };
    Ok(match to_pixels(stored, image.hdu) {
        PixelData::U8(v) => v.into_iter().map(f32::from).collect(),
        PixelData::U16(v) => v.into_iter().map(f32::from).collect(),
        PixelData::F32(v) => v,
    })
}

/// 最初の行が下か。`ROWORDER` が書いてあればそれに従い、なければ設定に従う。
fn bottom_up(hdu: &Hdu, flip_rows: bool) -> bool {
    match hdu.get("ROWORDER").map(|v| v.trim().to_ascii_uppercase()) {
        Some(v) if v == "TOP-DOWN" => false,
        Some(v) if v == "BOTTOM-UP" => true,
        _ => flip_rows,
    }
}

/// `BAYERPAT` と、それをずらす `XBAYROFF`・`YBAYROFF`。並びはファイルの最初の画素から数える。
/// 上下を返す前に色を付けるので、返したときの並びの読み替え（RGGB → GBRG）は要らない。
fn bayer_pattern(hdu: &Hdu) -> Option<bayer::Pattern> {
    let name = hdu.get("BAYERPAT")?;
    bayer::Pattern::new(
        name,
        hdu.int("XBAYROFF").unwrap_or(0),
        hdu.int("YBAYROFF").unwrap_or(0),
    )
}

fn demosaic(pixels: PixelData, w: usize, h: usize, pattern: bayer::Pattern) -> PixelData {
    let values: Vec<f32> = match &pixels {
        PixelData::U8(v) => v.iter().map(|&s| s as f32).collect(),
        PixelData::U16(v) => v.iter().map(|&s| s as f32).collect(),
        PixelData::F32(v) => v.clone(),
    };
    let rgb = bayer::demosaic(&values, w, h, pattern);
    match pixels {
        PixelData::U8(_) => PixelData::U8(rgb.iter().map(|&s| s.round() as u8).collect()),
        PixelData::U16(_) => PixelData::U16(rgb.iter().map(|&s| s.round() as u16).collect()),
        PixelData::F32(_) => PixelData::F32(rgb),
    }
}

/// ファイルに格納された値（`BSCALE`・`BZERO` をかける前）。
enum Stored {
    U8(Vec<u8>),
    I16(Vec<i16>),
    I32(Vec<i32>),
    I64(Vec<i64>),
    F32(Vec<f32>),
    F64(Vec<f64>),
}

/// 圧縮されていない画像の `plane` 面目。ビッグエンディアンをまとめて変換する。
fn plain_plane(data: &[u8], image: &Image, plane: usize) -> Result<Stored, DecodeError> {
    let truncated = || DecodeError::Invalid("FITS file is truncated".into());
    let bytes = (image.bitpix.unsigned_abs() / 8) as usize;
    let len = image.plane_pixels() * bytes;
    let start = plane
        .checked_mul(len)
        .and_then(|o| o.checked_add(image.hdu.data_start))
        .ok_or_else(truncated)?;
    let raw = data
        .get(start..start.checked_add(len).ok_or_else(truncated)?)
        .ok_or_else(truncated)?;
    fn be<const N: usize, T>(raw: &[u8], f: fn([u8; N]) -> T) -> Vec<T> {
        raw.as_chunks::<N>().0.iter().map(|c| f(*c)).collect()
    }
    Ok(match image.bitpix {
        8 => Stored::U8(raw.to_vec()),
        16 => Stored::I16(be(raw, i16::from_be_bytes)),
        32 => Stored::I32(be(raw, i32::from_be_bytes)),
        64 => Stored::I64(be(raw, i64::from_be_bytes)),
        -32 => Stored::F32(be(raw, f32::from_be_bytes)),
        -64 => Stored::F64(be(raw, f64::from_be_bytes)),
        other => return Err(DecodeError::Invalid(format!("FITS BITPIX {other}"))),
    })
}

/// tile 圧縮の画像の `plane` 面目。
fn compressed_plane(data: &[u8], image: &Image, plane: usize) -> Result<Stored, DecodeError> {
    if ![8, 16, 32, -32, -64].contains(&image.bitpix) {
        return Err(DecodeError::Unsupported(format!(
            "FITS compressed BITPIX {}",
            image.bitpix
        )));
    }
    let axes = image.hdu.axes("Z").unwrap_or_default();
    Ok(
        match tile::plane(data, image.hdu, &axes, image.bitpix, plane)? {
            tile::Plane::Floats(v) => Stored::F32(v),
            tile::Plane::Integers(v) => match image.bitpix {
                8 => Stored::U8(v.into_iter().map(|x| x as u8).collect()),
                16 => Stored::I16(v.into_iter().map(|x| x as i16).collect()),
                _ => Stored::I32(v.into_iter().map(|x| x as i32).collect()),
            },
        },
    )
}

/// 黒と白を決めるのに見る面の数の上限。全部の面を読むと大きなキューブで重いので、等間隔に選ぶ。
const WINDOW_PLANES: usize = 16;

/// キューブの面を [`WINDOW_PLANES`] 枚まで等間隔に読み、まとめた値から黒と白を決める。
fn cube_window(data: &[u8], image: &Image, options: &Options) -> Option<(f32, f32)> {
    let count = image.planes.min(WINDOW_PLANES);
    // 1 面あたりの値の数。合わせて 100 万程度にする（stretch が間引く数と同じくらい）。
    let per_plane = (1_000_000 / count).max(1);
    let mut values = Vec::new();
    for i in 0..count {
        let plane = i * image.planes / count;
        let stored = if image.compressed {
            compressed_plane(data, image, plane)
        } else {
            plain_plane(data, image, plane)
        }
        .ok()?;
        let pixels = to_pixels(stored, image.hdu);
        let step = pixels.len().div_ceil(per_plane).max(1);
        match &pixels {
            PixelData::U8(v) => values.extend(v.iter().step_by(step).map(|&x| f32::from(x))),
            PixelData::U16(v) => values.extend(v.iter().step_by(step).map(|&x| f32::from(x))),
            PixelData::F32(v) => values.extend(v.iter().step_by(step).copied()),
        }
    }
    stretch::window(
        &PixelData::F32(values),
        options.stretch,
        options.low_percent,
        options.high_percent,
    )
}

/// [`CubeWindows`] の鍵。
fn cube_key(data: &[u8], image: &Image, options: &Options) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    data.len().hash(&mut h);
    for card in &image.hdu.cards {
        card.key.hash(&mut h);
        card.value.hash(&mut h);
    }
    format!("{:?}", options.stretch).hash(&mut h);
    options.low_percent.to_bits().hash(&mut h);
    options.high_percent.to_bits().hash(&mut h);
    h.finish()
}

/// 格納値に `BSCALE`・`BZERO` をかけ、`BLANK` を欠損（NaN）にする。
///
/// 符号付き 16bit（`BZERO` なし）は、32768 足して U16 で持つと表示の階調や画素の値、ROI の
/// 統計がすべて足した分ずれてしまい、それぞれで引き直すことになるので、実数にする。
fn to_pixels(stored: Stored, hdu: &Hdu) -> PixelData {
    let scale = hdu.float("BSCALE").unwrap_or(1.0);
    let zero = hdu.float("BZERO").unwrap_or(0.0);
    let blank = hdu.int("BLANK");
    let plain = scale == 1.0 && blank.is_none();
    let real = |v: Vec<f64>| -> PixelData {
        PixelData::F32(v.into_iter().map(|x| (zero + scale * x) as f32).collect())
    };
    let integers = |v: Vec<i64>| -> PixelData {
        PixelData::F32(
            v.into_iter()
                .map(|x| {
                    if Some(x) == blank {
                        f32::NAN
                    } else {
                        (zero + scale * x as f64) as f32
                    }
                })
                .collect(),
        )
    };
    match stored {
        Stored::U8(v) if plain && zero == 0.0 => PixelData::U8(v),
        Stored::I16(v) if plain && zero == 32768.0 => {
            PixelData::U16(v.into_iter().map(|x| (x as u16) ^ 0x8000).collect())
        }
        Stored::U8(v) => integers(v.into_iter().map(i64::from).collect()),
        Stored::I16(v) => integers(v.into_iter().map(i64::from).collect()),
        Stored::I32(v) => integers(v.into_iter().map(i64::from).collect()),
        Stored::I64(v) => integers(v),
        // 実数の画像の欠損は NaN で書かれている（BLANK は整数の画像だけのもの）。
        Stored::F32(v) if scale == 1.0 && zero == 0.0 => PixelData::F32(v),
        Stored::F32(v) => real(v.into_iter().map(f64::from).collect()),
        Stored::F64(v) => real(v),
    }
}

/// 全カードを出現順に出す。Primary と表示する画像が別の HDU なら、画像の HDU を
/// 「FITS HDU n」の見出しで後ろに足す（n は Primary を 0 とした番号）。
fn metadata(hdus: &[Hdu], image: &Image, frame: usize) -> Metadata {
    let mut m = Metadata::default();
    m.push(GROUP, "Size", format!("{} x {}", image.width, image.height));
    if image.planes > 1 {
        m.push(GROUP, "Frame", format!("{} / {}", frame + 1, image.planes));
        if let Some(text) = radio::plane_text(image.hdu, &image.extra_axes, frame) {
            m.push(GROUP, PLANE, text);
        }
    }
    push_cards(&mut m, GROUP, &hdus[0]);
    if image.index > 0 {
        push_cards(&mut m, &format!("{GROUP} HDU {}", image.index), image.hdu);
    }
    m
}

/// 表を見せる「画像」。画素は 1 つだけで、アプリは画素の代わりに [`VwImage::table`] を描く。
fn decode_table(
    data: &[u8],
    hdus: &[Hdu],
    index: usize,
    frame: usize,
) -> Result<VwImage, DecodeError> {
    if frame > 0 {
        return Err(DecodeError::Invalid(format!("no frame {frame}")));
    }
    let hdu = &hdus[index];
    let table = table::read(data, hdu)?
        .ok_or_else(|| DecodeError::Unsupported("FITS HDU is not a table".into()))?;
    let mut img = VwImage::new(1, 1, ColorModel::Gray, PixelData::U8(vec![0]))
        .map_err(DecodeError::Invalid)?;
    let spectrum = table::spectrum(&table, hdu);
    img.metadata = table_metadata(hdus, index, spectrum.as_ref());
    push_parts(&mut img.metadata, hdus, index);
    img.spectrum = spectrum.map(Arc::new);
    img.table = Some(Arc::new(table));
    Ok(img)
}

/// 検出器を `layout` のとおりに並べた 1 枚。値は `BIASSEC` を引いた実数で、すきまは欠損。
fn decode_mosaic(
    data: &[u8],
    hdus: &[Hdu],
    layout: &mosaic::Layout,
    frame: usize,
    options: &Options,
) -> Result<VwImage, DecodeError> {
    if frame > 0 {
        return Err(DecodeError::Invalid(format!("no frame {frame}")));
    }
    let max_pixels = (options.mosaic_max_megapixels.max(1.0) as f64 * 1e6) as usize;
    let assembled = mosaic::assemble(data, hdus, layout, max_pixels)?;
    let (w, h) = (assembled.width, assembled.height);
    let mut img = VwImage::new(
        w as u32,
        h as u32,
        ColorModel::Gray,
        PixelData::F32(assembled.values),
    )
    .map_err(DecodeError::Invalid)?;
    let first = &hdus[layout.detectors[0].index];
    let flipped = bottom_up(first, options.flip_rows);
    if flipped {
        img.apply_orientation(4);
    }
    img.window = stretch::window(
        &img.data,
        options.stretch,
        options.low_percent,
        options.high_percent,
    );
    img.curve = options.curve;
    img.missing = options.missing;
    img.sky = mosaic::MosaicSky::read(hdus, layout, assembled.bin, h, flipped)
        .map(|s| Arc::new(s) as Arc<dyn vw_core::sky::SkyMap>);
    img.metadata = mosaic_metadata(hdus, layout, Some(assembled.bin));
    push_parts(&mut img.metadata, hdus, mosaic::MOSAIC);
    if flipped {
        img.metadata.push(GROUP, ROWS, ROWS_FLIPPED);
    }
    img.metadata.push(GROUP, STRETCH, options.stretch.title());
    if options.stretch == Stretch::Percentile {
        for (key, percent) in [
            (BLACK_PERCENTILE, options.low_percent),
            (WHITE_PERCENTILE, options.high_percent),
        ] {
            img.metadata.push(GROUP, key, format!("{percent} %"));
        }
    }
    Ok(img)
}

/// 組み立てた全体の大きさ、検出器の数、縮めた倍率（`bin`、読む前なら `None`）と、Primary のカード。
fn mosaic_metadata(hdus: &[Hdu], layout: &mosaic::Layout, bin: Option<usize>) -> Metadata {
    let mut m = Metadata::default();
    let size = |bin: usize| format!("{} x {}", layout.width / bin, layout.height / bin);
    m.push(GROUP, "Size", size(bin.unwrap_or(1)));
    let mut text = format!(
        "{} detectors, {} x {}",
        layout.detectors.len(),
        layout.width,
        layout.height
    );
    if let Some(bin) = bin.filter(|&b| b > 1) {
        text.push_str(&format!(", reduced 1/{bin}"));
    }
    m.push(GROUP, MOSAIC, text);
    push_cards(&mut m, GROUP, &hdus[0]);
    m
}

/// 表の大きさと、全カード。
fn table_metadata(
    hdus: &[Hdu],
    index: usize,
    spectrum: Option<&vw_core::spectrum::Spectrum>,
) -> Metadata {
    let mut m = Metadata::default();
    if let Some(part) = table_part(hdus, index) {
        m.push(GROUP, TABLE, part.detail());
    }
    if let Some(s) = spectrum {
        m.push(GROUP, SPECTRUM, spectrum::summary(s));
    }
    push_cards(&mut m, GROUP, &hdus[0]);
    if index > 0 {
        push_cards(&mut m, &format!("{GROUP} HDU {index}"), &hdus[index]);
    }
    m
}

/// 見られる HDU（画像と表）が 2 つ以上あれば、見ている HDU（[`HDU`]）と、選べる HDU の一覧（[`PARTS_GROUP`]）を書く。
fn push_parts(m: &mut Metadata, hdus: &[Hdu], current: usize) {
    let parts = all_parts(hdus);
    if parts.len() < 2 {
        return;
    }
    if let Some(part) = parts.iter().find(|p| p.index == current) {
        m.push(GROUP, HDU, part.name.as_str());
    }
    for part in parts {
        m.push(PARTS_GROUP, part.name.as_str(), part.detail());
    }
}

fn push_cards(m: &mut Metadata, group: &str, hdu: &Hdu) {
    for card in &hdu.cards {
        if card.key.is_empty() && card.value.trim().is_empty() {
            continue;
        }
        m.push(group, card.key.as_str(), card.value.as_str());
    }
    for (place, error) in &hdu.problems {
        m.problem(group, place.as_str(), error);
    }
}

#[cfg(test)]
mod tests;
