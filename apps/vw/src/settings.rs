//! 設定の中身と、設定ファイル（TOML）の読み書き。
//!
//! 設定ファイルは設定画面で値を変えるたびに書き出す。ファイルが外部のエディタで
//! 書き換えられたら読み直して、すぐ画面に反映する。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, Color32};
use serde::{Deserialize, Serialize};

use crate::file_order::{FileKey, FileOrder, ListOrder};
use crate::keymap::Keymap;
use crate::layout::{SlotLayout, WheelScroll};
use crate::slideshow::{DROP_WINDOW_RANGE, EndMode, FPS_RANGE};
use crate::sort::{SortKey, SortOrder};
use crate::toml_reader::Reader;
use crate::viewer::ScaleFilter;
use crate::viewer::chrome::{Chip, SlotBar};
use crate::wall_bar::{WallBar, WallPart};
use vw_quality::{Metric, Thresholds};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    /// OS のダーク／ライト設定に従う。
    #[default]
    System,
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Language {
    #[default]
    #[serde(rename = "en")]
    English,
    #[serde(rename = "ja")]
    Japanese,
}

impl Language {
    pub const ALL: [Language; 2] = [Language::English, Language::Japanese];

    /// `ja_JP.UTF-8`・`ja-JP`・`ja` のような言語の名前から選ぶ。知らない言語は英語。
    // Windows では使わない。名前（GetUserDefaultLocaleName）は日付や数字の書き方の地域で、
    // 表示の言語とは別に選べるため、表示の言語の番号（LANGID）を見る。
    #[cfg_attr(windows, allow(dead_code))]
    pub fn of_locale(name: &str) -> Language {
        let lang = name.split(['_', '-', '.', '@']).next().unwrap_or("");
        if lang.eq_ignore_ascii_case("ja") {
            Language::Japanese
        } else {
            Language::English
        }
    }

    /// OS の表示の言語。設定ファイルがまだないとき（初めての起動）に使う。
    pub fn of_os() -> Language {
        #[cfg(windows)]
        {
            // LANGID の下位 10bit が主言語。0x11 が日本語（LANG_JAPANESE）。
            // SAFETY: 引数なしで整数を返すだけの Win32 API。
            let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
            if id & 0x3ff == 0x11 {
                Language::Japanese
            } else {
                Language::English
            }
        }
        #[cfg(not(windows))]
        {
            // POSIX の決まりどおり LC_ALL、LC_MESSAGES、LANG の順に、最初に値のあるものを見る。
            ["LC_ALL", "LC_MESSAGES", "LANG"]
                .iter()
                .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
                .map_or(Language::English, |v| Language::of_locale(&v))
        }
    }

    /// 言語の選択肢に出す名前。どの言語で表示中でも選べるよう、その言語自身で書く。
    pub fn native_name(self) -> &'static str {
        match self {
            Language::English => "English",
            Language::Japanese => "日本語",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Appearance {
    pub theme: ThemeChoice,
    pub language: Language,
    /// 文字やアイコンの拡大率。
    pub ui_scale: f32,
    /// 余白を詰めて表示する。
    pub compact: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::System,
            language: Language::English,
            ui_scale: 1.0,
            compact: true,
        }
    }
}

impl Appearance {
    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("appearance");
        let scale_range = Appearance::MIN_SCALE..=Appearance::MAX_SCALE;
        Self {
            theme: r.get("theme").unwrap_or(d.theme),
            language: r.get("language").unwrap_or(d.language),
            ui_scale: r
                .get_valid(
                    "ui_scale",
                    |v: &f32| scale_range.contains(v),
                    "must be 0.75 to 2.0",
                )
                .unwrap_or(d.ui_scale),
            compact: r.get("compact").unwrap_or(d.compact),
        }
    }
}

impl Appearance {
    pub const MIN_SCALE: f32 = 0.75;
    pub const MAX_SCALE: f32 = 2.0;

    pub fn clamped_scale(&self) -> f32 {
        if self.ui_scale.is_finite() {
            self.ui_scale.clamp(Self::MIN_SCALE, Self::MAX_SCALE)
        } else {
            1.0
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Viewer {
    /// 画像の背景色（`#RRGGBB`）。空ならテーマの既定色。
    pub background: String,
    /// フル解像度の画像に使うメモリの上限（MB）。超えた分は縮小画像で表示する。
    pub full_image_limit_mb: u32,
    /// 上限に当たったとき、空きメモリに余裕があれば上限を上げるよう勧める。
    pub suggest_full_image_limit: bool,
    /// 1 枚の画像をデコードするのに使ってよいメモリの上限（MB）。見出しにこれより大きな幅・高さを
    /// 書いたファイルは開かない。
    pub image_size_limit_mb: u32,
    /// スロットの並べ方。
    pub layout: SlotLayout,
    /// メニューの「カスタム」で選ぶマス目。`auto` は選べない（既定の項目にあるため）。
    pub custom_layout: SlotLayout,
    /// 自動レイアウトで並べるマス目の上限。超える数のスロットはページに分ける。
    /// 大量に読み込んでも 1 枠が小さくなりすぎないようにするため。
    pub auto_layout_max: SlotLayout,
    /// ページの帯の上のホイールと、スロットの上の Shift+ホイールで送る量。
    pub page_wheel: WheelScroll,
    /// スライドショーの速さ。再生バーで最後に使った値を覚える。
    pub slideshow_fps: f32,
    pub slideshow_end: EndMode,
    /// 再生バーのコマ落ちの数を、直近の何秒の分で数えるか。
    pub slideshow_drop_window_secs: u32,
    /// 複数枚のスロットで前後の画像に送るとき、倍率と位置を引き継ぐ（DICOM は常に引き継ぐ）。
    pub keep_view: bool,
    /// カメラ RAW を開いたら、まず埋め込みプレビューを出し、裏で現像して差し替える。
    pub develop_raw: bool,
    /// 現像したカメラ RAW でも埋め込みプレビューを持ち続け、切り替えて見比べられるようにする。
    pub keep_raw_preview: bool,
    /// 画像を拡大して表示するときの補間。最近傍なら画素単位で確かめられる。
    pub magnify_filter: ScaleFilter,
    /// 画像を縮小して表示するときの補間。
    pub minify_filter: ScaleFilter,
    /// 起動したときのツール。
    pub start_tool: StartTool,
}

/// 画像の上の左ドラッグの役のツール。ほかのツール（十字・ROI）を切ると、これに戻る。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BaseTool {
    Select,
    #[default]
    Hand,
    Zoom,
}

/// 起動したときのツール（`viewer.start_tool`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartTool {
    /// 前に終了したときのツール（state.toml）。
    #[default]
    Last,
    Select,
    Hand,
    Zoom,
}

impl StartTool {
    pub const ALL: [StartTool; 4] = [
        StartTool::Last,
        StartTool::Select,
        StartTool::Hand,
        StartTool::Zoom,
    ];

    pub fn title(self) -> &'static str {
        match self {
            StartTool::Last => "Last used",
            StartTool::Select => "Select",
            StartTool::Hand => "Hand",
            StartTool::Zoom => "Zoom",
        }
    }

    /// 起動したときのツール。`last` は前に終了したときのツール。
    pub fn tool(self, last: BaseTool) -> BaseTool {
        match self {
            StartTool::Last => last,
            StartTool::Select => BaseTool::Select,
            StartTool::Hand => BaseTool::Hand,
            StartTool::Zoom => BaseTool::Zoom,
        }
    }
}

impl Viewer {
    pub fn texture_options(&self) -> egui::TextureOptions {
        crate::viewer::texture_options(self.magnify_filter, self.minify_filter)
    }
}

impl Viewer {
    pub const LIMIT_RANGE_MB: std::ops::RangeInclusive<u32> = 256..=1_048_576;
    pub const IMAGE_SIZE_RANGE_MB: std::ops::RangeInclusive<u32> = 64..=1_048_576;

    pub fn full_image_limit_bytes(&self) -> usize {
        self.full_image_limit_mb as usize * 1024 * 1024
    }

    pub fn image_size_limit_bytes(&self) -> usize {
        self.image_size_limit_mb as usize * 1024 * 1024
    }
}

impl Default for Viewer {
    fn default() -> Self {
        Self {
            background: String::new(),
            full_image_limit_mb: 256,
            suggest_full_image_limit: true,
            image_size_limit_mb: (vw_core::limits::DEFAULT_MAX_IMAGE_BYTES >> 20) as u32,
            layout: SlotLayout::Auto,
            custom_layout: SlotLayout::grid(6, 6),
            auto_layout_max: SlotLayout::grid(6, 6),
            page_wheel: WheelScroll::Page,
            slideshow_fps: 30.0,
            slideshow_end: EndMode::Loop,
            slideshow_drop_window_secs: 5,
            keep_view: true,
            develop_raw: true,
            keep_raw_preview: true,
            magnify_filter: ScaleFilter::Nearest,
            minify_filter: ScaleFilter::Linear,
            start_tool: StartTool::Last,
        }
    }
}

impl Viewer {
    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("viewer");
        Self {
            background: r
                .get_valid(
                    "background",
                    |v: &String| v.trim().is_empty() || parse_hex_color(v).is_some(),
                    "must be #RRGGBB or empty",
                )
                .unwrap_or(d.background),
            full_image_limit_mb: r
                .get_valid(
                    "full_image_limit_mb",
                    |v: &u32| Viewer::LIMIT_RANGE_MB.contains(v),
                    "must be 256 to 1048576",
                )
                .unwrap_or(d.full_image_limit_mb),
            suggest_full_image_limit: r
                .get("suggest_full_image_limit")
                .unwrap_or(d.suggest_full_image_limit),
            image_size_limit_mb: r
                .get_valid(
                    "image_size_limit_mb",
                    |v: &u32| Viewer::IMAGE_SIZE_RANGE_MB.contains(v),
                    "must be 64 to 1048576",
                )
                .unwrap_or(d.image_size_limit_mb),
            layout: r.get("layout").unwrap_or(d.layout),
            custom_layout: r
                .get_valid(
                    "custom_layout",
                    |v: &SlotLayout| *v != SlotLayout::Auto,
                    "must be COLSxROWS",
                )
                .unwrap_or(d.custom_layout),
            auto_layout_max: r
                .get_valid(
                    "auto_layout_max",
                    |v: &SlotLayout| *v != SlotLayout::Auto,
                    "must be COLSxROWS",
                )
                .unwrap_or(d.auto_layout_max),
            page_wheel: r.get("page_wheel").unwrap_or(d.page_wheel),
            slideshow_fps: r
                .get_valid(
                    "slideshow_fps",
                    |v: &f32| FPS_RANGE.contains(v),
                    "must be 0.1 to 120",
                )
                .unwrap_or(d.slideshow_fps),
            slideshow_end: r.get("slideshow_end").unwrap_or(d.slideshow_end),
            slideshow_drop_window_secs: r
                .get_valid(
                    "slideshow_drop_window_secs",
                    |v: &u32| DROP_WINDOW_RANGE.contains(v),
                    "must be 1 to 60",
                )
                .unwrap_or(d.slideshow_drop_window_secs),
            keep_view: r.get("keep_view").unwrap_or(d.keep_view),
            develop_raw: r.get("develop_raw").unwrap_or(d.develop_raw),
            keep_raw_preview: r.get("keep_raw_preview").unwrap_or(d.keep_raw_preview),
            magnify_filter: r.get("magnify_filter").unwrap_or(d.magnify_filter),
            minify_filter: r.get("minify_filter").unwrap_or(d.minify_filter),
            start_tool: r.get("start_tool").unwrap_or(d.start_tool),
        }
    }
}

/// グループの見出し（メタデータ欄の File など）をクリックしたときの動作。
/// 開閉の ▶ はどちらでも開閉する。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeaderClick {
    /// 選ぶだけで開閉しない。コピーしようとして選ぶたびに閉じてしまわないようにする。
    Select,
    #[default]
    SelectAndToggle,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Behavior {
    pub header_click: HeaderClick,
    /// 開いているフォルダを監視し、新しい画像や書き換えられた画像をすぐ表示に反映する。
    pub auto_reload: bool,
    /// ZIP や 7z を展開するフォルダ。空なら OS の一時フォルダ。
    pub archive_dir: String,
    /// 確かめずに展開してよい大きさ（GB）。超えるアーカイブは展開する前に尋ねる。
    pub archive_size_limit_gb: u32,
    /// ZIP や 7z を展開するスレッド数。0 なら CPU のコア数（上限 8）。
    pub archive_threads: u32,
}

impl Default for Behavior {
    fn default() -> Self {
        Self {
            header_click: HeaderClick::default(),
            auto_reload: true,
            archive_dir: String::new(),
            archive_size_limit_gb: crate::archive::DEFAULT_SIZE_LIMIT_GIB,
            archive_threads: 0,
        }
    }
}

impl Behavior {
    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("behavior");
        Self {
            header_click: r.get("header_click").unwrap_or(d.header_click),
            auto_reload: r.get("auto_reload").unwrap_or(d.auto_reload),
            archive_dir: r
                .get_valid(
                    "archive_dir",
                    |v: &String| Behavior::valid_archive_dir(v),
                    "must be empty or an absolute folder path",
                )
                .unwrap_or(d.archive_dir),
            archive_size_limit_gb: r
                .get_valid(
                    "archive_size_limit_gb",
                    |v: &u32| Behavior::ARCHIVE_SIZE_RANGE_GB.contains(v),
                    "must be 1 to 1048576",
                )
                .unwrap_or(d.archive_size_limit_gb),
            archive_threads: r
                .get_valid(
                    "archive_threads",
                    |v: &u32| Behavior::ARCHIVE_THREADS_RANGE.contains(v),
                    "must be 0 to 8",
                )
                .unwrap_or(d.archive_threads),
        }
    }

    pub const ARCHIVE_SIZE_RANGE_GB: std::ops::RangeInclusive<u32> = 1..=1_048_576;
    pub const ARCHIVE_THREADS_RANGE: std::ops::RangeInclusive<u32> =
        0..=crate::archive::MAX_THREADS as u32;

    pub fn archive_size_limit_bytes(&self) -> u64 {
        u64::from(self.archive_size_limit_gb) << 30
    }

    /// 相対パスを受け付けないのは、起動した場所によって展開先が変わってしまうため。
    pub fn valid_archive_dir(dir: &str) -> bool {
        let dir = dir.trim();
        dir.is_empty() || Path::new(dir).is_absolute()
    }

    /// ZIP や 7z の展開先の親。`None` は OS の一時フォルダ。
    pub fn archive_parent(&self) -> Option<PathBuf> {
        let dir = self.archive_dir.trim();
        (!dir.is_empty()).then(|| PathBuf::from(dir))
    }
}

/// メタデータ欄のパスの行に出すもの。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathDisplay {
    /// フルパス。欄に収まらなければ頭を省略する。
    #[default]
    Full,
    /// ファイル名だけ。
    Name,
}

/// メタデータ欄のグループの見出しの見た目。太字の書体は入れていないので、色と下線で見分ける。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeadingStyle {
    /// アクセント色の文字。
    #[default]
    Color,
    Underline,
    Both,
    /// 項目と同じ文字。
    Plain,
}

/// 色の値の書き方。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorFormat {
    /// `R 128 G 64 B 255`
    #[default]
    Rgb,
    /// `#8040FF`（16 bit の画像は各色 4 桁）
    Hex,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MetadataSettings {
    pub path: PathDisplay,
    /// 隠す項目（`グループ/項目`）とグループ（`グループ`）。言語を切り替えても効くよう、英語の名前で持つ。
    pub hidden: Vec<String>,
    pub heading_style: HeadingStyle,
    /// グループの開閉を次の起動でも同じにする。
    pub remember_open: bool,
    /// 十字（ピクセルプローブ）の値。
    pub color_format: ColorFormat,
    /// 自分で作ったグループ。欄の一番上に出す。キーは `グループ/項目`。
    /// TOML では表の配列を最後に書く必要があるので、最後に置く。
    pub groups: Vec<SearchGroup>,
}

impl Default for MetadataSettings {
    fn default() -> Self {
        Self {
            path: PathDisplay::default(),
            hidden: Vec::new(),
            heading_style: HeadingStyle::default(),
            remember_open: true,
            color_format: ColorFormat::default(),
            groups: Vec::new(),
        }
    }
}

impl MetadataSettings {
    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("metadata");
        Self {
            path: r.get("path").unwrap_or(d.path),
            hidden: r.get("hidden").unwrap_or_default(),
            heading_style: r.get("heading_style").unwrap_or(d.heading_style),
            remember_open: r.get("remember_open").unwrap_or(d.remember_open),
            color_format: r.get("color_format").unwrap_or(d.color_format),
            groups: read_groups(&mut r, "groups").unwrap_or_default(),
        }
    }

    /// `id`（`グループ` か `グループ/項目`）を隠しているか。
    pub fn is_hidden(&self, id: &str) -> bool {
        self.hidden.iter().any(|h| h == id)
    }
}

/// ROI（[`crate::roi`]）。
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct RoiSettings {
    /// カラー画像の平均の色。
    pub color_format: ColorFormat,
}

impl RoiSettings {
    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("roi");
        Self {
            color_format: r.get("color_format").unwrap_or(d.color_format),
        }
    }
}

/// レポートとグラフの見た目（[`vw_report::Theme`]）。設定ファイルでは英語の名前。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportTheme {
    /// 論文
    Paper,
    /// 技術ノート
    #[default]
    Lab,
    /// vw ダーク
    Dark,
    /// 印刷モノクロ
    Mono,
}

impl ReportTheme {
    pub const ALL: [ReportTheme; 4] = [
        ReportTheme::Paper,
        ReportTheme::Lab,
        ReportTheme::Dark,
        ReportTheme::Mono,
    ];

    pub fn theme(self) -> vw_report::Theme {
        match self {
            ReportTheme::Paper => vw_report::Theme::Paper,
            ReportTheme::Lab => vw_report::Theme::Lab,
            ReportTheme::Dark => vw_report::Theme::Dark,
            ReportTheme::Mono => vw_report::Theme::Mono,
        }
    }
}

/// 書き出すレポートと、クリップボードに出すグラフや比較の絵。
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct ReportSettings {
    pub theme: ReportTheme,
}

impl ReportSettings {
    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("report");
        Self {
            theme: r.get("theme").unwrap_or(d.theme),
        }
    }
}

/// 計測線（[`crate::line_profile`]）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MeasureSettings {
    /// 線を引き終えたら、計測線のグラフの欄を開く。
    pub open_profile: bool,
    /// キューブに十字を置いたら、十字のスペクトルの欄を開く。
    pub open_spectrum: bool,
    /// ROI のヒストグラムの区間の数（値の幅がこれ以下の整数なら、1 つの値に 1 区間）。
    pub roi_bins: usize,
    /// ROI の帯のプロファイルで、1 列（1 行）を 1 点にまとめる方法。
    pub band_stat: crate::roi_graph::BandStat,
}

impl Default for MeasureSettings {
    fn default() -> Self {
        Self {
            open_profile: true,
            open_spectrum: true,
            roi_bins: 64,
            band_stat: crate::roi_graph::BandStat::Mean,
        }
    }
}

impl MeasureSettings {
    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("measure");
        Self {
            open_profile: r.get("open_profile").unwrap_or(d.open_profile),
            open_spectrum: r.get("open_spectrum").unwrap_or(d.open_spectrum),
            roi_bins: r
                .get::<usize>("roi_bins")
                .filter(|n| (4..=4096).contains(n))
                .unwrap_or(d.roi_bins),
            band_stat: r.get("band_stat").unwrap_or(d.band_stat),
        }
    }
}

/// 等高線（[`crate::contours`]）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ContourSettings {
    /// 水準。`mode` が `noise` なら雑音（σ）の倍数、`values` なら画素の値。
    pub levels: Vec<f64>,
    pub mode: crate::contours::Mode,
    /// 線の色（#RRGGBB）。
    pub color: String,
    /// 線の太さ（点）。
    pub width: f32,
}

impl Default for ContourSettings {
    fn default() -> Self {
        Self {
            levels: vec![-3.0, 3.0, 6.0, 12.0, 24.0, 48.0, 96.0],
            mode: crate::contours::Mode::Noise,
            color: "#00E5FF".into(),
            width: 1.0,
        }
    }
}

impl ContourSettings {
    /// 水準の数の上限。多すぎると線で画像が見えなくなり、引くのも重くなる。
    pub const MAX_LEVELS: usize = 32;
    pub const WIDTH_RANGE: std::ops::RangeInclusive<f32> = 0.5..=5.0;

    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("contours");
        Self {
            levels: r
                .get_valid(
                    "levels",
                    |v: &Vec<f64>| Self::valid_levels(v),
                    "must be 1 to 32 numbers",
                )
                .unwrap_or(d.levels),
            mode: r.get("mode").unwrap_or(d.mode),
            color: read_color(&mut r, "color", d.color),
            width: r
                .get_valid(
                    "width",
                    |w: &f32| Self::WIDTH_RANGE.contains(w),
                    "must be 0.5 to 5",
                )
                .unwrap_or(d.width),
        }
    }

    pub fn valid_levels(levels: &[f64]) -> bool {
        (1..=Self::MAX_LEVELS).contains(&levels.len()) && levels.iter().all(|v| v.is_finite())
    }

    pub fn line_color(&self) -> Color32 {
        parse_hex_color(&self.color).unwrap_or(Color32::from_rgb(0, 229, 255))
    }

    pub fn style(&self) -> crate::viewer::ContourStyle {
        crate::viewer::ContourStyle {
            levels: self.levels.clone(),
            mode: self.mode,
            color: self.line_color(),
            width: self.width,
        }
    }
}

/// モーメント図（[`crate::moments`]）。作る窓の初めの値。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MomentSettings {
    /// 初めに選んでおく次数（0・1・2）。
    pub orders: Vec<u8>,
    /// しきい値（雑音の何倍か）。0 は全部の値を足す。
    pub clip: f64,
}

impl Default for MomentSettings {
    fn default() -> Self {
        Self {
            orders: vec![0, 1, 2],
            clip: 3.0,
        }
    }
}

impl MomentSettings {
    pub const CLIP_RANGE: std::ops::RangeInclusive<f64> = 0.0..=100.0;

    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("moments");
        Self {
            orders: r
                .get_valid(
                    "orders",
                    |v: &Vec<u8>| Self::valid_orders(v),
                    "must be some of 0, 1 and 2",
                )
                .unwrap_or(d.orders),
            clip: r
                .get_valid(
                    "clip",
                    |c: &f64| Self::CLIP_RANGE.contains(c),
                    "must be 0 to 100",
                )
                .unwrap_or(d.clip),
        }
    }

    pub fn valid_orders(orders: &[u8]) -> bool {
        !orders.is_empty() && orders.iter().all(|o| *o <= 2)
    }
}

/// 名前とキーの組の並びを読む。誤った組だけを外し、残りは使えるようにする。
fn read_groups(r: &mut crate::toml_reader::Section<'_, '_>, key: &str) -> Option<Vec<SearchGroup>> {
    let groups = r.get::<Vec<SearchGroup>>(key)?;
    Some(
        groups
            .into_iter()
            .filter(|g| match g.problem() {
                Some(p) => {
                    r.problem(key, format!("{:?}: {p} (ignored)", g.name));
                    false
                }
                None => true,
            })
            .collect(),
    )
}

/// ログ欄の見た目。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogStyle {
    /// 時刻と本文。文字は普通の字体で、長い行は折り返す。
    #[default]
    Normal,
    /// 黒地に等幅の字体で、起動からの経過秒と本文。長い行は折り返さず横に流す。
    Terminal,
}

impl LogStyle {
    pub const ALL: [LogStyle; 2] = [LogStyle::Normal, LogStyle::Terminal];

    pub fn title(self) -> &'static str {
        match self {
            LogStyle::Normal => "Normal",
            LogStyle::Terminal => "Terminal",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LogSettings {
    pub style: LogStyle,
    /// ログをファイルにも書く。
    pub file: bool,
    /// 残すログファイルの数（起動 1 回で 1 ファイル）。
    pub keep_files: u32,
    /// 長い行を欄の幅で折り返す。
    pub wrap: bool,
}

impl LogSettings {
    pub const KEEP_RANGE: std::ops::RangeInclusive<u32> = 1..=1000;
}

impl Default for LogSettings {
    fn default() -> Self {
        Self {
            style: LogStyle::Normal,
            file: true,
            keep_files: 20,
            wrap: true,
        }
    }
}

impl LogSettings {
    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("log");
        Self {
            style: r.get("style").unwrap_or(d.style),
            file: r.get("file").unwrap_or(d.file),
            keep_files: r
                .get_valid(
                    "keep_files",
                    |v: &u32| LogSettings::KEEP_RANGE.contains(v),
                    "must be 1 to 1000",
                )
                .unwrap_or(d.keep_files),
            wrap: r.get("wrap").unwrap_or(d.wrap),
        }
    }
}

/// 定量評価（[`crate::quality`]）の判定の境目。指標ごとに「適合」と「注意」の下限。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Quality {
    pub psnr: Thresholds,
    pub ssim: Thresholds,
    pub snr: Thresholds,
    pub cnr: Thresholds,
    pub sharpness: Thresholds,
}

impl Default for Quality {
    fn default() -> Self {
        Self {
            psnr: Metric::Psnr.default_thresholds(),
            ssim: Metric::Ssim.default_thresholds(),
            snr: Metric::Snr.default_thresholds(),
            cnr: Metric::Cnr.default_thresholds(),
            sharpness: Metric::Sharpness.default_thresholds(),
        }
    }
}

impl Quality {
    fn read(r: &mut Reader<'_>) -> Self {
        let mut r = r.at("quality");
        let mut q = Self::default();
        for m in Metric::ALL {
            if let Some(t) = r.get_valid(
                m.key(),
                |t: &Thresholds| t.valid(),
                "good and caution must be numbers with good >= caution",
            ) {
                *q.get_mut(m) = t;
            }
        }
        q
    }

    pub fn get(&self, m: Metric) -> Thresholds {
        match m {
            Metric::Psnr => self.psnr,
            Metric::Ssim => self.ssim,
            Metric::Snr => self.snr,
            Metric::Cnr => self.cnr,
            Metric::Sharpness => self.sharpness,
        }
    }

    pub fn get_mut(&mut self, m: Metric) -> &mut Thresholds {
        match m {
            Metric::Psnr => &mut self.psnr,
            Metric::Ssim => &mut self.ssim,
            Metric::Snr => &mut self.snr,
            Metric::Cnr => &mut self.cnr,
            Metric::Sharpness => &mut self.sharpness,
        }
    }
}

/// cd したフォルダの画像をスロットにどう入れるか。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoadInto {
    /// 1 枚の画像を 1 スロットに。
    #[default]
    Images,
    /// 1 つのフォルダを 1 スロットに。スロットの中で前後の画像に送る。
    Folders,
}

impl LoadInto {
    pub fn other(self) -> Self {
        match self {
            LoadInto::Images => LoadInto::Folders,
            LoadInto::Folders => LoadInto::Images,
        }
    }
}

/// 押しながら読み込むと、[`LoadInto`] の設定と逆の入れ方になる修飾キー。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoadModifier {
    #[default]
    Alt,
    Ctrl,
    None,
}

impl LoadModifier {
    pub fn held(self, modifiers: eframe::egui::Modifiers) -> bool {
        match self {
            LoadModifier::Alt => modifiers.alt,
            LoadModifier::Ctrl => modifiers.ctrl,
            LoadModifier::None => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Tree {
    pub sort: SortKey,
    pub sort_descending: bool,
    /// 読み込む枚数が区切りに達するたびに、続けるか確認する。
    pub confirm_every: bool,
    /// 確認する区切りの枚数。
    pub confirm_chunk: u32,
    pub load_into: LoadInto,
    pub other_load_modifier: LoadModifier,
    /// フォルダ名のクリックで cd するとともに、そのフォルダを開く（エクスプローラと同じ）。
    pub click_expands: bool,
}

impl Default for Tree {
    fn default() -> Self {
        Self {
            sort: SortKey::NameNatural,
            sort_descending: true,
            confirm_every: false,
            confirm_chunk: 500,
            load_into: LoadInto::default(),
            other_load_modifier: LoadModifier::default(),
            click_expands: true,
        }
    }
}

impl Tree {
    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("tree");
        Self {
            sort: r.get("sort").unwrap_or(d.sort),
            sort_descending: r.get("sort_descending").unwrap_or(d.sort_descending),
            confirm_every: r.get("confirm_every").unwrap_or(d.confirm_every),
            confirm_chunk: r
                .get_valid(
                    "confirm_chunk",
                    |v: &u32| Tree::CHUNK_RANGE.contains(v),
                    "must be 1 to 100000",
                )
                .unwrap_or(d.confirm_chunk),
            load_into: r.get("load_into").unwrap_or(d.load_into),
            other_load_modifier: r
                .get("other_load_modifier")
                .unwrap_or(d.other_load_modifier),
            click_expands: r.get("click_expands").unwrap_or(d.click_expands),
        }
    }
}

impl Tree {
    pub const CHUNK_RANGE: std::ops::RangeInclusive<u32> = 1..=100_000;

    pub fn order(&self) -> SortOrder {
        SortOrder {
            key: self.sort,
            descending: self.sort_descending,
        }
    }
}

/// フラグとタグ（[`crate::labels`]）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Labels {
    /// 付けられるタグ。先頭から 9 個が数字キー 1〜9 に対応する。
    pub tags: Vec<String>,
    /// フラグやタグを付けたら次の画像へ進む。
    pub advance: bool,
    /// 書き出し（Ctrl+E）で写すファイルから、撮影地点を消す。書き出しの画面の欄の初めの値。
    pub export_strip_location: bool,
}

impl Default for Labels {
    fn default() -> Self {
        Self {
            tags: Vec::new(),
            advance: true,
            export_strip_location: false,
        }
    }
}

impl Labels {
    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("labels");
        Self {
            tags: r
                .get_valid(
                    "tags",
                    |t: &Vec<String>| Labels::valid_tags(t),
                    "tag names must be non-empty and unique",
                )
                .unwrap_or_else(|| d.tags.clone()),
            advance: r.get("advance").unwrap_or(d.advance),
            export_strip_location: r
                .get("export_strip_location")
                .unwrap_or(d.export_strip_location),
        }
    }
}

impl Labels {
    /// タグの一覧として使えるか。空の名前や重なった名前があると、キーとタグの対応が分からなくなる。
    pub fn valid_tags(tags: &[String]) -> bool {
        let mut seen = std::collections::HashSet::new();
        tags.iter()
            .all(|t| !t.trim().is_empty() && t.trim() == t && seen.insert(t.as_str()))
    }
}

/// DICOM（[`vw_dicom`]）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Dicom {
    /// 先頭を読んで DICOM か確かめる拡張子の正規表現（[`vw_core::ProbeExtensions`]）。
    pub probe_extensions: String,
}

impl Default for Dicom {
    fn default() -> Self {
        Self {
            probe_extensions: vw_core::ProbeExtensions::DEFAULT.into(),
        }
    }
}

impl Dicom {
    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("dicom");
        Self {
            probe_extensions: r
                .get_valid(
                    "probe_extensions",
                    |e: &String| vw_core::ProbeExtensions::new(e).is_ok(),
                    "not a valid regular expression",
                )
                .unwrap_or_else(|| d.probe_extensions.clone()),
        }
    }
}

impl Dicom {
    pub fn probe(&self) -> vw_core::ProbeExtensions {
        vw_core::ProbeExtensions::new(&self.probe_extensions).unwrap_or_default()
    }
}

/// 天体の画像（[`vw_fits`]）の、最初の黒と白の決め方。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FitsStretch {
    MinMax,
    #[default]
    Percentile,
    Zscale,
    Symmetric,
}

impl FitsStretch {
    pub const ALL: [FitsStretch; 4] = [
        FitsStretch::Percentile,
        FitsStretch::Zscale,
        FitsStretch::MinMax,
        FitsStretch::Symmetric,
    ];

    pub fn title(self) -> &'static str {
        match self {
            FitsStretch::MinMax => "Minimum to maximum",
            FitsStretch::Percentile => "Percentiles",
            FitsStretch::Zscale => "zscale",
            FitsStretch::Symmetric => "Symmetric around zero",
        }
    }
}

/// 天体の画像の、黒と白の間の明るさの付け方（[`vw_core::Curve`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FitsCurve {
    #[default]
    Linear,
    Sqrt,
    Log,
    Asinh,
}

impl FitsCurve {
    pub const ALL: [FitsCurve; 4] = [
        FitsCurve::Linear,
        FitsCurve::Asinh,
        FitsCurve::Log,
        FitsCurve::Sqrt,
    ];

    pub fn title(self) -> &'static str {
        match self {
            FitsCurve::Linear => "Linear",
            FitsCurve::Sqrt => "Square root",
            FitsCurve::Log => "Logarithm",
            FitsCurve::Asinh => "asinh",
        }
    }

    fn curve(self) -> vw_core::Curve {
        match self {
            FitsCurve::Linear => vw_core::Curve::Linear,
            FitsCurve::Sqrt => vw_core::Curve::Sqrt,
            FitsCurve::Log => vw_core::Curve::Log,
            FitsCurve::Asinh => vw_core::Curve::Asinh,
        }
    }
}

/// 十字に出す空の座標の書き方。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkyCoordinates {
    /// 時分秒・度分秒。
    #[default]
    Sexagesimal,
    /// 度の小数。
    Degrees,
}

impl SkyCoordinates {
    pub const ALL: [SkyCoordinates; 2] = [SkyCoordinates::Sexagesimal, SkyCoordinates::Degrees];

    pub fn title(self) -> &'static str {
        match self {
            SkyCoordinates::Sexagesimal => "Hours and degrees (05h35m17.30s)",
            SkyCoordinates::Degrees => "Decimal degrees (83.822083°)",
        }
    }

    pub fn format(self) -> vw_core::sky::SkyFormat {
        match self {
            SkyCoordinates::Sexagesimal => vw_core::sky::SkyFormat::Sexagesimal,
            SkyCoordinates::Degrees => vw_core::sky::SkyFormat::Degrees,
        }
    }
}

/// 色の表のゲージを出す場所（スロットの中の端）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GaugeSide {
    #[default]
    Right,
    Top,
    Bottom,
}

impl GaugeSide {
    pub const ALL: [GaugeSide; 3] = [GaugeSide::Right, GaugeSide::Top, GaugeSide::Bottom];

    pub fn title(self) -> &'static str {
        match self {
            GaugeSide::Right => "Right",
            GaugeSide::Top => "Top",
            GaugeSide::Bottom => "Bottom",
        }
    }
}

/// 1 つの種類の画像に、色の表の段を初めから入れるかと、その色。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ColorNode {
    pub color_node: bool,
    /// [`vw_core::palette::BUILTIN`] の名前か、[`PipelineSettings::palettes`] の名前。
    pub palette: String,
}

impl ColorNode {
    fn new(color_node: bool, palette: &str) -> Self {
        Self {
            color_node,
            palette: palette.to_owned(),
        }
    }

    /// `[section]` の 2 項目。表の名前は、組み込みか `custom` にあるものだけを受け付ける。
    fn read(r: &mut Reader<'_>, section: &'static str, d: &Self, custom: &[CustomPalette]) -> Self {
        let mut r = r.at(section);
        let known = |name: &String| {
            vw_core::palette::BUILTIN.contains(&name.as_str())
                || custom.iter().any(|c| &c.name == name)
        };
        Self {
            color_node: r.get("color_node").unwrap_or(d.color_node),
            palette: r
                .get_valid("palette", known, "must be a built-in or custom color map")
                .unwrap_or_else(|| d.palette.clone()),
        }
    }
}

/// DICOM の画像。PT はほかと既定が違うので分けて持つ。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DicomColorNodes {
    pub color_node: bool,
    pub palette: String,
    /// 灰色の画像の一部の値だけに色を当てる表（Supplemental Palette）があれば、その色を出す。
    pub supplemental_palette: bool,
    /// TOML では表になるので、値の項目より後に置く。
    pub pt: ColorNode,
}

/// 設定で足した色の表。色の点は「位置 #rrggbb」（[`vw_core::palette::parse_stop`]）。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CustomPalette {
    pub name: String,
    pub colors: Vec<String>,
}

impl CustomPalette {
    /// 設定画面での 1 行の区切り。色の区切りにカンマを使わないのは、位置の小数点をカンマで書く人がいるため。
    const NAME_END: char = '=';
    const COLOR_SEPARATOR: char = ';';

    pub fn palette(&self) -> Result<vw_core::Palette, String> {
        if self.name.trim().is_empty() {
            return Err("name is empty".to_owned());
        }
        if vw_core::palette::BUILTIN.contains(&self.name.as_str()) {
            return Err("name is a built-in color map".to_owned());
        }
        let stops = self
            .colors
            .iter()
            .map(|c| vw_core::palette::parse_stop(c))
            .collect::<Result<Vec<_>, _>>()?;
        vw_core::Palette::from_stops(&self.name, &stops)
    }

    /// `name = 0 #000000; 1 #ffffff` の形の 1 行を読む。
    pub fn parse_line(line: &str) -> Option<Self> {
        let (name, colors) = line.split_once(Self::NAME_END)?;
        let custom = Self {
            name: name.trim().to_owned(),
            colors: colors
                .split(Self::COLOR_SEPARATOR)
                .map(|c| c.trim().to_owned())
                .filter(|c| !c.is_empty())
                .collect(),
        };
        custom.palette().is_ok().then_some(custom)
    }

    pub fn to_line(&self) -> String {
        let sep = format!("{} ", Self::COLOR_SEPARATOR);
        format!(
            "{} {} {}",
            self.name,
            Self::NAME_END,
            self.colors.join(&sep)
        )
    }
}

/// 似た画像の組（`[similar]`）の決まり。
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct SimilarSettings {
    /// 同じカメラでこの秒数以内に続けて撮ったものを、連写として 1 つの組にする。0 で時刻が同じものだけ。
    pub burst_seconds: u32,
    /// 見た目の指紋（64 ビット）がこのビット数以下しか違わなければ似ているとみなす。
    pub similar_bits: u32,
}

impl Default for SimilarSettings {
    fn default() -> Self {
        let rules = vw_compare::pairs::Rules::default();
        Self {
            burst_seconds: rules.burst_seconds,
            similar_bits: rules.similar_bits,
        }
    }
}

impl SimilarSettings {
    pub const BURST_RANGE: std::ops::RangeInclusive<u32> = 0..=60;
    pub const BITS_RANGE: std::ops::RangeInclusive<u32> = 0..=24;

    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("similar");
        Self {
            burst_seconds: r
                .get_valid(
                    "burst_seconds",
                    |v: &u32| Self::BURST_RANGE.contains(v),
                    "must be 0 to 60",
                )
                .unwrap_or(d.burst_seconds),
            similar_bits: r
                .get_valid(
                    "similar_bits",
                    |v: &u32| Self::BITS_RANGE.contains(v),
                    "must be 0 to 24",
                )
                .unwrap_or(d.similar_bits),
        }
    }

    pub fn rules(&self) -> vw_compare::pairs::Rules {
        vw_compare::pairs::Rules {
            similar_bits: self.similar_bits,
            burst_seconds: self.burst_seconds,
        }
    }
}

/// 確かめるためのノードと「自動で明るく見せる」（`[check]`）を、キーで足すときの値。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CheckSettings {
    /// 黒つぶれとみなす値（0〜1 の表示の値）以下。
    pub clipping_low: f32,
    /// 白飛びとみなす値以上。
    pub clipping_high: f32,
    /// フォーカスピーキングで輪郭とみなす、明るさの細かな変化（ラプラシアン）。小さいほど多く塗る。
    pub peaking_threshold: f32,
    /// フォーカスピーキングで、輪郭でない所を暗くする割合。
    pub peaking_dim: f32,
    pub color_vision: vw_pipeline::color_vision::Deficiency,
    /// 「自動で明るく見せる」で背景を何の明るさにするか（0〜1）。
    pub auto_stretch_background: f32,
    /// 「自動で明るく見せる」で、背景から雑音（σ）の何倍暗い所を黒にするか。
    pub auto_stretch_shadows: f32,
    /// 「自動で明るく見せる」で R・G・B に同じ曲線を使うか。
    pub auto_stretch_linked: bool,
}

impl Default for CheckSettings {
    fn default() -> Self {
        Self {
            clipping_low: 0.0,
            clipping_high: 1.0,
            peaking_threshold: 0.15,
            peaking_dim: 0.3,
            color_vision: vw_pipeline::color_vision::Deficiency::default(),
            auto_stretch_background: 0.25,
            auto_stretch_shadows: 2.8,
            auto_stretch_linked: false,
        }
    }
}

impl CheckSettings {
    pub const PEAKING_RANGE: std::ops::RangeInclusive<f32> = 0.01..=4.0;
    pub const BACKGROUND_RANGE: std::ops::RangeInclusive<f32> = 0.01..=0.9;
    pub const SHADOWS_RANGE: std::ops::RangeInclusive<f32> = 0.0..=10.0;

    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("check");
        let unit = |v: &f32| (0.0..=1.0).contains(v);
        Self {
            clipping_low: r
                .get_valid("clipping_low", unit, "must be 0 to 1")
                .unwrap_or(d.clipping_low),
            clipping_high: r
                .get_valid("clipping_high", unit, "must be 0 to 1")
                .unwrap_or(d.clipping_high),
            peaking_threshold: r
                .get_valid(
                    "peaking_threshold",
                    |v: &f32| Self::PEAKING_RANGE.contains(v),
                    "must be 0.01 to 4",
                )
                .unwrap_or(d.peaking_threshold),
            peaking_dim: r
                .get_valid("peaking_dim", unit, "must be 0 to 1")
                .unwrap_or(d.peaking_dim),
            color_vision: r.get("color_vision").unwrap_or(d.color_vision),
            auto_stretch_background: r
                .get_valid(
                    "auto_stretch_background",
                    |v: &f32| Self::BACKGROUND_RANGE.contains(v),
                    "must be 0.01 to 0.9",
                )
                .unwrap_or(d.auto_stretch_background),
            auto_stretch_shadows: r
                .get_valid(
                    "auto_stretch_shadows",
                    |v: &f32| Self::SHADOWS_RANGE.contains(v),
                    "must be 0 to 10",
                )
                .unwrap_or(d.auto_stretch_shadows),
            auto_stretch_linked: r
                .get("auto_stretch_linked")
                .unwrap_or(d.auto_stretch_linked),
        }
    }

    /// キーで足すノード。
    pub fn node(&self, kind: &str) -> Option<vw_pipeline::nodes::Node> {
        use vw_pipeline::nodes::Node;
        Some(match kind {
            "clipping" => Node::Clipping {
                low: self.clipping_low,
                high: self.clipping_high,
            },
            "peaking" => {
                let Some(Node::Peaking { color, .. }) = Node::new("peaking") else {
                    return None;
                };
                Node::Peaking {
                    threshold: self.peaking_threshold,
                    color,
                    dim: self.peaking_dim,
                }
            }
            "color_vision" => Node::ColorVision {
                deficiency: self.color_vision,
            },
            "auto_stretch" => Node::AutoStretch {
                target: self.auto_stretch_background,
                shadows: self.auto_stretch_shadows,
                linked: self.auto_stretch_linked,
            },
            _ => return None,
        })
    }
}

/// 画素の変換（`[pipeline]`）。どの種類の画像に、どの段を初めから入れるか。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PipelineSettings {
    /// 種類ごとの `color_node` に従って、色の表の段を初めから入れる。外すと、どの画像も
    /// スロットで選ぶまで灰色のまま。
    pub color_node: bool,
    pub gauge_side: GaugeSide,
    /// 色の表を当てていない灰色の画像にもゲージを出す。
    pub gauge_on_gray: bool,
    /// TOML では表になるので、値の項目より後に置く。
    pub fits: ColorNode,
    /// ASDF の天体の画像。黒と白は FITS の設定を使うが、色の表は FITS と別に選べる。
    pub asdf: ColorNode,
    pub netcdf: ColorNode,
    pub dicom: DicomColorNodes,
    /// ほかの形式の灰色の画像（16bit の PNG や TIFF など）。
    pub gray: ColorNode,
    pub palettes: Vec<CustomPalette>,
}

impl Default for PipelineSettings {
    fn default() -> Self {
        Self {
            color_node: true,
            gauge_side: GaugeSide::Right,
            gauge_on_gray: false,
            fits: ColorNode::new(true, "inferno"),
            asdf: ColorNode::new(true, "inferno"),
            netcdf: ColorNode::new(true, "viridis"),
            dicom: DicomColorNodes {
                color_node: false,
                palette: vw_core::palette::GRAY.to_owned(),
                supplemental_palette: true,
                pt: ColorNode::new(true, "hot_iron"),
            },
            gray: ColorNode::new(false, vw_core::palette::GRAY),
            palettes: Vec::new(),
        }
    }
}

impl PipelineSettings {
    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let palettes = {
            let mut s = r.at("pipeline");
            match s.get::<Vec<CustomPalette>>("palettes") {
                None => d.palettes.clone(),
                Some(list) => {
                    let mut names = std::collections::HashSet::new();
                    list.into_iter()
                        .filter(|c| match c.palette() {
                            Err(e) => {
                                s.problem("palettes", format!("{:?}: {e} (ignored)", c.name));
                                false
                            }
                            Ok(_) if !names.insert(c.name.clone()) => {
                                s.problem(
                                    "palettes",
                                    format!("{:?}: same name twice (ignored)", c.name),
                                );
                                false
                            }
                            Ok(_) => true,
                        })
                        .collect()
                }
            }
        };
        let (color_node, gauge_side, gauge_on_gray) = {
            let mut s = r.at("pipeline");
            (
                s.get("color_node").unwrap_or(d.color_node),
                s.get("gauge_side").unwrap_or(d.gauge_side),
                s.get("gauge_on_gray").unwrap_or(d.gauge_on_gray),
            )
        };
        let dicom_base = ColorNode::new(d.dicom.color_node, &d.dicom.palette);
        let dicom = ColorNode::read(r, "pipeline.dicom", &dicom_base, &palettes);
        Self {
            color_node,
            gauge_side,
            gauge_on_gray,
            fits: ColorNode::read(r, "pipeline.fits", &d.fits, &palettes),
            asdf: ColorNode::read(r, "pipeline.asdf", &d.asdf, &palettes),
            netcdf: ColorNode::read(r, "pipeline.netcdf", &d.netcdf, &palettes),
            dicom: DicomColorNodes {
                color_node: dicom.color_node,
                palette: dicom.palette,
                supplemental_palette: r
                    .at("pipeline.dicom")
                    .get("supplemental_palette")
                    .unwrap_or(d.dicom.supplemental_palette),
                pt: ColorNode::read(r, "pipeline.dicom.pt", &d.dicom.pt, &palettes),
            },
            gray: ColorNode::read(r, "pipeline.gray", &d.gray, &palettes),
            palettes,
        }
    }
}

/// 天体の画像（FITS）の表示。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Fits {
    pub stretch: FitsStretch,
    /// [`FitsStretch::Percentile`] で黒にする位置（％）。
    pub low_percent: f32,
    /// [`FitsStretch::Percentile`] で白にする位置（％）。
    pub high_percent: f32,
    pub curve: FitsCurve,
    /// `ROWORDER` のないファイルの上下を返す。
    pub flip_rows: bool,
    /// `BAYERPAT` のモザイクをカラーにする。
    pub demosaic: bool,
    /// キューブの全部の面に同じ黒と白を使う。
    pub same_window_for_planes: bool,
    /// 欠損（BLANK・NaN）を描く色（#rrggbb）。
    pub missing_color: String,
    /// 電波の画像のビーム（BMAJ・BMIN・BPA）を左下に楕円で描く。
    pub beam: bool,
    /// 軸が 1 本だけのデータ（スペクトル）を、高さ 1 画素の画像ではなく折れ線のグラフで描く。
    pub spectrum_graph: bool,
    /// 波長（周波数）と流量の列を持つ表を、初めは表ではなくスペクトルのグラフで描く。
    pub table_graph: bool,
    /// 検出器を並べたカメラ（`DETSEC`）のファイルを、初めは 1 枚に組み立てて描く。
    pub mosaic: bool,
    /// 組み立てた全体の画素数の上限（百万画素）。超えたら縮めて描く。
    pub mosaic_max_megapixels: f32,
    /// 十字に出す空の座標（赤経・赤緯）の書き方。
    pub sky_coordinates: SkyCoordinates,
    /// ダーク・フラット・バイアスの当て方。TOML では表になるので、値の項目より後に置く。
    pub calibration: FitsCalibration,
}

impl Default for Fits {
    fn default() -> Self {
        let d = vw_fits::Options::default();
        Self {
            stretch: FitsStretch::Percentile,
            low_percent: d.low_percent,
            high_percent: d.high_percent,
            curve: FitsCurve::Linear,
            flip_rows: d.flip_rows,
            demosaic: d.demosaic,
            same_window_for_planes: d.same_window_for_planes,
            missing_color: {
                let [r, g, b] = vw_fits::MISSING_COLOR;
                format!("#{r:02x}{g:02x}{b:02x}")
            },
            beam: true,
            spectrum_graph: true,
            table_graph: false,
            mosaic: d.mosaic,
            mosaic_max_megapixels: d.mosaic_max_megapixels,
            sky_coordinates: SkyCoordinates::default(),
            calibration: FitsCalibration::default(),
        }
    }
}

impl Fits {
    pub const PERCENT_RANGE: std::ops::RangeInclusive<f32> = 0.0..=100.0;
    pub const MOSAIC_MEGAPIXELS: std::ops::RangeInclusive<f32> = 1.0..=4000.0;

    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("fits");
        let percent = |v: &f32| Fits::PERCENT_RANGE.contains(v);
        let mut low_percent = r
            .get_valid("low_percent", percent, "must be 0 to 100")
            .unwrap_or(d.low_percent);
        let mut high_percent = r
            .get_valid("high_percent", percent, "must be 0 to 100")
            .unwrap_or(d.high_percent);
        if low_percent >= high_percent {
            r.problem(
                "high_percent",
                "must be larger than low_percent (both reset)".to_owned(),
            );
            (low_percent, high_percent) = (d.low_percent, d.high_percent);
        }
        Self {
            stretch: r.get("stretch").unwrap_or(d.stretch),
            low_percent,
            high_percent,
            curve: r.get("curve").unwrap_or(d.curve),
            flip_rows: r.get("flip_rows").unwrap_or(d.flip_rows),
            demosaic: r.get("demosaic").unwrap_or(d.demosaic),
            same_window_for_planes: r
                .get("same_window_for_planes")
                .unwrap_or(d.same_window_for_planes),
            missing_color: r
                .get_valid(
                    "missing_color",
                    |v: &String| parse_hex_color(v).is_some(),
                    "must be #RRGGBB",
                )
                .unwrap_or_else(|| d.missing_color.clone()),
            beam: r.get("beam").unwrap_or(d.beam),
            spectrum_graph: r.get("spectrum_graph").unwrap_or(d.spectrum_graph),
            table_graph: r.get("table_graph").unwrap_or(d.table_graph),
            mosaic: r.get("mosaic").unwrap_or(d.mosaic),
            mosaic_max_megapixels: r
                .get_valid(
                    "mosaic_max_megapixels",
                    |v: &f32| Fits::MOSAIC_MEGAPIXELS.contains(v),
                    "must be 1 to 4000",
                )
                .unwrap_or(d.mosaic_max_megapixels),
            sky_coordinates: r.get("sky_coordinates").unwrap_or(d.sky_coordinates),
            calibration: FitsCalibration::read(r.reader()),
        }
    }

    pub fn options(&self) -> vw_fits::Options {
        vw_fits::Options {
            stretch: self.stretch.stretch(),
            low_percent: self.low_percent,
            high_percent: self.high_percent,
            curve: self.curve.curve(),
            flip_rows: self.flip_rows,
            demosaic: self.demosaic,
            same_window_for_planes: self.same_window_for_planes,
            missing: missing_color(&self.missing_color),
            mosaic: self.mosaic,
            mosaic_max_megapixels: self.mosaic_max_megapixels,
        }
    }
}

impl FitsStretch {
    pub fn stretch(self) -> vw_fits::Stretch {
        match self {
            FitsStretch::MinMax => vw_fits::Stretch::MinMax,
            FitsStretch::Percentile => vw_fits::Stretch::Percentile,
            FitsStretch::Zscale => vw_fits::Stretch::ZScale,
            FitsStretch::Symmetric => vw_fits::Stretch::Symmetric,
        }
    }
}

/// 欠損の色（#rrggbb）。
fn missing_color(text: &str) -> Option<[u8; 3]> {
    parse_hex_color(text).map(|c| {
        let [r, g, mut b] = [c.r(), c.g(), c.b()];
        // 灰色（赤・緑・青が同じ）だと色の表を引いたときに表の色に変わってしまうので、
        // 見分けのつかない 1 段だけ青をずらす。
        if r == g && g == b {
            b = if b == 255 { 254 } else { b + 1 };
        }
        [r, g, b]
    })
}

/// 地球の格子のデータ（NetCDF）の表示。黒と白の決め方は天体の画像と同じ仕組みで、設定は別に持つ。
/// 気象のデータと天体の画像では、好む決め方が違うため。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Netcdf {
    pub stretch: FitsStretch,
    pub low_percent: f32,
    pub high_percent: f32,
    /// 変数の全部の面（時刻・高さ）に同じ黒と白を使う。
    pub same_window_for_planes: bool,
    /// 緯度が南から北へ並ぶデータの上下を返し、北を上にする。
    pub north_up: bool,
    /// 欠損（_FillValue など）を描く色（#rrggbb）。
    pub missing_color: String,
    /// 十字・計測線・ROI のグラフ・地図に、緯度・経度と時刻・高さを出す。
    pub show_coordinates: bool,
    /// 経度が 0〜360° の格子を −180〜180° に回す。
    pub rotate_longitude: bool,
    /// 偏差の変数を、0 から対称の黒と白と、0 を真ん中にした色の表にする。
    pub auto_anomaly: bool,
    /// HDF として開く拡張子の正規表現（[`vw_netcdf::HdfExtensions`]）。
    pub hdf_extensions: String,
}

impl Default for Netcdf {
    fn default() -> Self {
        let d = vw_netcdf::Options::default();
        let [r, g, b] = vw_fits::MISSING_COLOR;
        Self {
            stretch: FitsStretch::Percentile,
            low_percent: d.low_percent,
            high_percent: d.high_percent,
            same_window_for_planes: d.same_window_for_planes,
            north_up: d.north_up,
            missing_color: format!("#{r:02x}{g:02x}{b:02x}"),
            show_coordinates: d.coordinates,
            rotate_longitude: d.rotate_longitude,
            auto_anomaly: d.auto_anomaly,
            hdf_extensions: vw_netcdf::HdfExtensions::DEFAULT.into(),
        }
    }
}

impl Netcdf {
    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("netcdf");
        let percent = |v: &f32| Fits::PERCENT_RANGE.contains(v);
        let mut low_percent = r
            .get_valid("low_percent", percent, "must be 0 to 100")
            .unwrap_or(d.low_percent);
        let mut high_percent = r
            .get_valid("high_percent", percent, "must be 0 to 100")
            .unwrap_or(d.high_percent);
        if low_percent >= high_percent {
            r.problem(
                "high_percent",
                "must be larger than low_percent (both reset)".to_owned(),
            );
            (low_percent, high_percent) = (d.low_percent, d.high_percent);
        }
        Self {
            stretch: r.get("stretch").unwrap_or(d.stretch),
            low_percent,
            high_percent,
            same_window_for_planes: r
                .get("same_window_for_planes")
                .unwrap_or(d.same_window_for_planes),
            north_up: r.get("north_up").unwrap_or(d.north_up),
            missing_color: r
                .get_valid(
                    "missing_color",
                    |v: &String| parse_hex_color(v).is_some(),
                    "must be #RRGGBB",
                )
                .unwrap_or_else(|| d.missing_color.clone()),
            show_coordinates: r.get("show_coordinates").unwrap_or(d.show_coordinates),
            rotate_longitude: r.get("rotate_longitude").unwrap_or(d.rotate_longitude),
            auto_anomaly: r.get("auto_anomaly").unwrap_or(d.auto_anomaly),
            hdf_extensions: r
                .get_valid(
                    "hdf_extensions",
                    |e: &String| vw_core::ProbeExtensions::new(e).is_ok(),
                    "not a valid regular expression",
                )
                .unwrap_or_else(|| d.hdf_extensions.clone()),
        }
    }

    pub fn hdf_extensions(&self) -> vw_core::ProbeExtensions {
        vw_core::ProbeExtensions::new(&self.hdf_extensions).unwrap_or_else(|_| {
            vw_core::ProbeExtensions::new(vw_netcdf::HdfExtensions::DEFAULT).expect("valid pattern")
        })
    }

    pub fn options(&self) -> vw_netcdf::Options {
        vw_netcdf::Options {
            stretch: self.stretch.stretch(),
            low_percent: self.low_percent,
            high_percent: self.high_percent,
            same_window_for_planes: self.same_window_for_planes,
            north_up: self.north_up,
            missing: missing_color(&self.missing_color),
            rotate_longitude: self.rotate_longitude,
            auto_anomaly: self.auto_anomaly,
            coordinates: self.show_coordinates,
        }
    }
}

/// 校正用の画像が見つかったときにどうするか。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalibrationApply {
    /// 見つかれば当てる。
    #[default]
    Auto,
    Off,
}

/// 露出が違うダークをどうするか（[`vw_fits::calibration::DarkScaling`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DarkScaling {
    #[default]
    None,
    Exposure,
}

/// フラットの選び方（[`vw_fits::calibration::FlatMatch`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlatMatch {
    #[default]
    Filter,
    FilterAndNight,
}

/// フラットを 1 前後にするときの割る数（[`vw_fits::calibration::FlatNormalize`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlatNormalize {
    #[default]
    Median,
    Mean,
}

/// 天体の画像のダーク・フラット・バイアス（`[fits.calibration]`）。既定は撮影と処理のソフトの慣習どおり。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FitsCalibration {
    pub apply: CalibrationApply,
    /// 開いたフォルダの近くの種類別のフォルダ（darks、flats など）を探す。
    pub search_nearby: bool,
    /// マスターを貯めておくフォルダ。
    pub library: Vec<String>,
    pub use_dark: bool,
    pub use_flat: bool,
    pub use_bias: bool,
    pub exposure_tolerance_secs: f64,
    /// ℃。
    pub temperature_tolerance: f64,
    pub match_gain_offset: bool,
    pub dark_scaling: DarkScaling,
    pub flat_match: FlatMatch,
    pub flat_normalize: FlatNormalize,
    pub equalize_cfa: bool,
    /// バイアスがないときに引く定数。空なら引かない。
    pub synthetic_bias: String,
    /// 1 枚ずつの校正画像しかないとき、重ねてマスターを作る。
    pub build_masters: bool,
    /// マスターを作るときの σ クリップ。
    pub master_rejection_sigma: f64,
    /// マスターダークでホットピクセルを探して埋める。
    pub hot_pixels: bool,
    pub hot_pixel_sigma: f64,
}

impl Default for FitsCalibration {
    fn default() -> Self {
        let d = vw_fits::calibration::Options::default();
        Self {
            apply: CalibrationApply::Auto,
            search_nearby: d.search_nearby,
            library: Vec::new(),
            use_dark: d.use_dark,
            use_flat: d.use_flat,
            use_bias: d.use_bias,
            exposure_tolerance_secs: d.exposure_tolerance_secs,
            temperature_tolerance: d.temperature_tolerance,
            match_gain_offset: d.match_gain_offset,
            dark_scaling: DarkScaling::None,
            flat_match: FlatMatch::Filter,
            flat_normalize: FlatNormalize::Median,
            equalize_cfa: d.equalize_cfa,
            synthetic_bias: String::new(),
            build_masters: d.build_masters,
            master_rejection_sigma: d.master_rejection_sigma,
            hot_pixels: d.hot_pixels,
            hot_pixel_sigma: d.hot_pixel_sigma,
        }
    }
}

impl FitsCalibration {
    pub const TOLERANCE_RANGE: std::ops::RangeInclusive<f64> = 0.0..=3600.0;
    /// σ の倍数として書ける範囲。1 より小さいと外れでない値まで除き、10 を超えると何も除かない。
    pub const SIGMA_RANGE: std::ops::RangeInclusive<f64> = 1.0..=10.0;

    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("fits.calibration");
        let tolerance = |v: &f64| FitsCalibration::TOLERANCE_RANGE.contains(v);
        let sigma = |v: &f64| FitsCalibration::SIGMA_RANGE.contains(v);
        Self {
            apply: r.get("apply").unwrap_or(d.apply),
            search_nearby: r.get("search_nearby").unwrap_or(d.search_nearby),
            library: r.get("library").unwrap_or_else(|| d.library.clone()),
            use_dark: r.get("use_dark").unwrap_or(d.use_dark),
            use_flat: r.get("use_flat").unwrap_or(d.use_flat),
            use_bias: r.get("use_bias").unwrap_or(d.use_bias),
            exposure_tolerance_secs: r
                .get_valid("exposure_tolerance_secs", tolerance, "must be 0 to 3600")
                .unwrap_or(d.exposure_tolerance_secs),
            temperature_tolerance: r
                .get_valid("temperature_tolerance", tolerance, "must be 0 to 3600")
                .unwrap_or(d.temperature_tolerance),
            match_gain_offset: r.get("match_gain_offset").unwrap_or(d.match_gain_offset),
            dark_scaling: r.get("dark_scaling").unwrap_or(d.dark_scaling),
            flat_match: r.get("flat_match").unwrap_or(d.flat_match),
            flat_normalize: r.get("flat_normalize").unwrap_or(d.flat_normalize),
            equalize_cfa: r.get("equalize_cfa").unwrap_or(d.equalize_cfa),
            synthetic_bias: r
                .get_valid(
                    "synthetic_bias",
                    |v: &String| Self::bias_value(v).is_ok(),
                    "must be empty or a number",
                )
                .unwrap_or(d.synthetic_bias),
            build_masters: r.get("build_masters").unwrap_or(d.build_masters),
            master_rejection_sigma: r
                .get_valid("master_rejection_sigma", sigma, "must be 1 to 10")
                .unwrap_or(d.master_rejection_sigma),
            hot_pixels: r.get("hot_pixels").unwrap_or(d.hot_pixels),
            hot_pixel_sigma: r
                .get_valid("hot_pixel_sigma", sigma, "must be 1 to 10")
                .unwrap_or(d.hot_pixel_sigma),
        }
    }

    /// `synthetic_bias` に書ける値か（空か数）。
    pub fn valid_bias(text: &str) -> bool {
        Self::bias_value(text).is_ok()
    }

    /// `synthetic_bias` の値。空なら `None`。
    fn bias_value(text: &str) -> Result<Option<f64>, ()> {
        let t = text.trim();
        if t.is_empty() {
            return Ok(None);
        }
        t.parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .map(Some)
            .ok_or(())
    }

    pub fn options(&self) -> vw_fits::calibration::Options {
        use vw_fits::calibration as c;
        c::Options {
            apply: self.apply == CalibrationApply::Auto,
            search_nearby: self.search_nearby,
            library: self
                .library
                .iter()
                .filter(|p| !p.trim().is_empty())
                .map(PathBuf::from)
                .collect(),
            use_dark: self.use_dark,
            use_flat: self.use_flat,
            use_bias: self.use_bias,
            exposure_tolerance_secs: self.exposure_tolerance_secs,
            temperature_tolerance: self.temperature_tolerance,
            match_gain_offset: self.match_gain_offset,
            dark_scaling: match self.dark_scaling {
                DarkScaling::None => c::DarkScaling::None,
                DarkScaling::Exposure => c::DarkScaling::Exposure,
            },
            flat_match: match self.flat_match {
                FlatMatch::Filter => c::FlatMatch::Filter,
                FlatMatch::FilterAndNight => c::FlatMatch::FilterAndNight,
            },
            flat_normalize: match self.flat_normalize {
                FlatNormalize::Median => c::FlatNormalize::Median,
                FlatNormalize::Mean => c::FlatNormalize::Mean,
            },
            equalize_cfa: self.equalize_cfa,
            synthetic_bias: Self::bias_value(&self.synthetic_bias).ok().flatten(),
            build_masters: self.build_masters,
            master_rejection_sigma: self.master_rejection_sigma,
            hot_pixels: self.hot_pixels,
            hot_pixel_sigma: self.hot_pixel_sigma,
            cache_dir: None,
            wait_for_masters: false,
        }
    }
}

/// 「送る」の送り先のアプリ（[`crate::send_app`]）。
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct SendSettings {
    /// `None` はまだ一覧を決めていないこと。そのときは OS の関連付けから作った一覧を使い、
    /// 設定ファイルに書くまでは起動のたびに作り直す（関連付けを後から変えても追いつくように）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apps: Option<Vec<SendApp>>,
}

impl SendSettings {
    fn read(r: &mut Reader<'_>) -> Self {
        let mut r = r.at("send");
        let apps = r.get::<Vec<SendApp>>("apps").map(|apps| {
            apps.into_iter()
                .filter(|app| match app.problem() {
                    // 誤ったアプリだけを外し、残りは使えるようにする。
                    Some(p) => {
                        r.problem("apps", format!("{:?}: {p} (ignored)", app.name));
                        false
                    }
                    None => true,
                })
                .collect()
        });
        Self { apps }
    }
}

/// 送り先のアプリ 1 つ。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SendApp {
    pub name: String,
    pub program: String,
    /// [`vw_launch::args`] の書き方。`{path}` `{paths}` `{dir}` `{name}` を差し込める。
    #[serde(default)]
    pub args: String,
    #[serde(default)]
    pub accepts: Accepts,
    /// 受け付ける拡張子の正規表現（`nef|arw|jpg`、`cr[23]`）。`.` を除いた拡張子全体と、
    /// 大文字小文字を区別せずに照らす。空なら何でも。
    #[serde(default)]
    pub extensions: String,
    /// アプリの標準出力・標準エラーと終了コードを vw のログに出す。コンソールで動く道具は、
    /// 出力したらすぐ終わり、vw から起動すると何も見えないため。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub show_output: bool,
}

/// 送り先のアプリが受け付けるもの。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Accepts {
    #[default]
    Files,
    Folders,
    Both,
}

impl Accepts {
    pub const ALL: [Accepts; 3] = [Accepts::Files, Accepts::Folders, Accepts::Both];

    pub fn title(self) -> &'static str {
        match self {
            Accepts::Files => "Files",
            Accepts::Folders => "Folders",
            Accepts::Both => "Files and folders",
        }
    }
}

impl SendApp {
    /// 入力に誤りがあれば、その説明。
    pub fn problem(&self) -> Option<&'static str> {
        if self.name.trim().is_empty() {
            Some("name is empty")
        } else if self.program.trim().is_empty() {
            Some("program is empty")
        } else if vw_launch::args::split(&self.args).is_err() {
            Some("a \" in the arguments is not closed")
        } else if self.extension_pattern().is_err() {
            Some("extensions is not a valid regular expression")
        } else {
            None
        }
    }

    /// 引数の書き方を区切ったもの。
    pub fn template(&self) -> Vec<String> {
        vw_launch::args::split(&self.args).unwrap_or_default()
    }

    /// フォルダ（`folder`）か、拡張子 `extension` のファイルを受け付けるか。
    ///
    /// `dicom` はファイルを DICOM と読んだか。拡張子の欄に `dicom` を書いたアプリは、拡張子がない・
    /// 数字だけの DICOM も受け取る。DICOM は拡張子で見分けられないことが多く、拡張子の正規表現で
    /// 書き分けてもらうのは難しいため。
    pub fn takes(&self, folder: bool, extension: Option<&str>, dicom: bool) -> bool {
        if folder {
            return self.accepts != Accepts::Files;
        }
        if self.accepts == Accepts::Folders {
            return false;
        }
        match self.extension_pattern() {
            Ok(None) => true,
            Ok(Some(pattern)) => {
                extension.is_some_and(|ext| pattern.is_match(ext))
                    || (dicom && pattern.is_match("dicom"))
            }
            Err(_) => false,
        }
    }

    /// 拡張子の正規表現。空なら `None`。`nef` が `nefx` に当たらないよう、全体の一致にする。
    fn extension_pattern(&self) -> Result<Option<regex::Regex>, regex::Error> {
        let text = self.extensions.trim();
        if text.is_empty() {
            return Ok(None);
        }
        regex::Regex::new(&format!("(?i)^(?:{text})$")).map(Some)
    }
}

/// 他の機器への送信（[`crate::dicom_send`]）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DicomSend {
    /// 自分の AE タイトル（Calling AE）。
    pub ae_title: String,
    /// 接続と応答を待つ秒数。
    pub timeout_secs: u32,
    pub destinations: Vec<Destination>,
}

/// 送信先 1 つ。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Destination {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub ae_title: String,
}

impl Destination {
    /// 入力に誤りがあれば、その説明。
    pub fn problem(&self) -> Option<&'static str> {
        if self.name.trim().is_empty() {
            Some("name is empty")
        } else if self.host.trim().is_empty() {
            Some("host is empty")
        } else if self.port == 0 {
            Some("port must be 1 to 65535")
        } else if !vw_dicom::net::valid_ae_title(&self.ae_title) {
            Some("AE title must be 1 to 16 of A-Z, 0-9, space, _ and -")
        } else {
            None
        }
    }

    /// ログや確認に出す `TESTPACS@192.168.1.20:104`。
    pub fn address(&self) -> String {
        format!("{}@{}:{}", self.ae_title, self.host, self.port)
    }
}

impl DicomSend {
    pub const TIMEOUT_RANGE: std::ops::RangeInclusive<u32> = 1..=600;

    pub fn timeout(&self) -> Duration {
        Duration::from_secs(self.timeout_secs.into())
    }
}

impl Default for DicomSend {
    fn default() -> Self {
        Self {
            ae_title: "VW".into(),
            timeout_secs: 30,
            destinations: Vec::new(),
        }
    }
}

impl DicomSend {
    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("dicom_send");
        Self {
            ae_title: r
                .get_valid(
                    "ae_title",
                    |t: &String| vw_dicom::net::valid_ae_title(t),
                    "must be 1 to 16 of A-Z, 0-9, space, _ and -",
                )
                .unwrap_or_else(|| d.ae_title.clone()),
            timeout_secs: r
                .get_valid(
                    "timeout_secs",
                    |v: &u32| DicomSend::TIMEOUT_RANGE.contains(v),
                    "must be 1 to 600",
                )
                .unwrap_or(d.timeout_secs),
            destinations: r
                .get::<Vec<Destination>>("destinations")
                .unwrap_or_default()
                .into_iter()
                .filter(|dest| match dest.problem() {
                    // 誤った送信先だけを外し、残りは使えるようにする。
                    Some(p) => {
                        r.problem("destinations", format!("{:?}: {p} (ignored)", dest.name));
                        false
                    }
                    None => true,
                })
                .collect(),
        }
    }
}

/// データセット（[`crate::catalog`]）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Dataset {
    /// 出来事でまとめるとき、この時間（時）より長く撮っていなければ次の出来事にする。
    pub event_gap_hours: f64,
    /// 出来事でまとめるとき、前の地点からこの距離（km）より離れて撮ったら次の出来事にする。0 なら地点では区切らない。
    pub event_distance_km: f64,
    /// データセットを探しにいくフォルダ。
    pub roots: Vec<String>,
    /// 名前・メモ・タグのほかに、データセットに書き込む項目（入手元など）。
    pub fields: Vec<String>,
    /// 詳細検索で選べる、メタデータの条件の組。
    pub search_groups: Vec<SearchGroup>,
    /// 名前を付けて取っておいた検索。開くたびにその時のカタログで探し直す。
    pub saved_searches: Vec<SavedSearch>,
}

impl Default for Dataset {
    fn default() -> Self {
        let group = |name: &str, keys: &[&str]| SearchGroup {
            name: name.into(),
            keys: keys.iter().map(|&k| k.into()).collect(),
        };
        Self {
            event_gap_hours: 18.0,
            event_distance_km: 100.0,
            roots: Vec::new(),
            fields: Vec::new(),
            search_groups: vec![
                group("Patient", &["PatientID", "PatientName", "PatientBirthDate"]),
                group("Study", &["StudyDate", "Modality", "StudyDescription"]),
                group("Series", &["Modality", "SeriesNumber", "SeriesDescription"]),
                group(
                    "AI tags",
                    &["ai tags:person", "ai tags:character", "ai tags:tag"],
                ),
                group("Labels", &["labels:flag", "labels:tag"]),
            ],
            saved_searches: Vec::new(),
        }
    }
}

impl Dataset {
    pub const GAP_RANGE: std::ops::RangeInclusive<f64> = 0.5..=720.0;
    pub const DISTANCE_RANGE: std::ops::RangeInclusive<f64> = 0.0..=20000.0;

    pub fn event_rules(&self) -> crate::dataset_groups::Rules {
        crate::dataset_groups::Rules {
            gap_hours: self.event_gap_hours,
            distance_km: self.event_distance_km,
        }
    }

    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("dataset");
        Self {
            event_gap_hours: r
                .get_valid(
                    "event_gap_hours",
                    |h: &f64| Self::GAP_RANGE.contains(h),
                    "must be 0.5 to 720",
                )
                .unwrap_or(d.event_gap_hours),
            event_distance_km: r
                .get_valid(
                    "event_distance_km",
                    |k: &f64| Self::DISTANCE_RANGE.contains(k),
                    "must be 0 to 20000",
                )
                .unwrap_or(d.event_distance_km),
            roots: r.get("roots").unwrap_or_else(|| d.roots.clone()),
            fields: r
                .get_valid(
                    "fields",
                    |t: &Vec<String>| Labels::valid_tags(t),
                    "field names must be non-empty and unique",
                )
                .unwrap_or_else(|| d.fields.clone()),
            search_groups: read_groups(&mut r, "search_groups")
                .unwrap_or_else(|| d.search_groups.clone()),
            saved_searches: read_saved_searches(&mut r),
        }
    }
}

/// 取っておいた検索を読む。名前のないものと、条件が読めないものだけを外す。
fn read_saved_searches(r: &mut crate::toml_reader::Section<'_, '_>) -> Vec<SavedSearch> {
    let key = "saved_searches";
    let Some(searches) = r.get::<Vec<SavedSearch>>(key) else {
        return Vec::new();
    };
    searches
        .into_iter()
        .filter(|s| match s.problem() {
            Some(p) => {
                r.problem(key, format!("{:?}: {p} (ignored)", s.name));
                false
            }
            None => true,
        })
        .collect()
}

/// 名前を付けて取っておいた検索（簡易検索の語、詳細検索の条件、まとめ方）。
///
/// 当たったファイルの一覧ではなく条件を取っておくのは、開くたびに、そのあと足したり
/// 更新したりしたデータセットも含めた今の結果を出すため。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SavedSearch {
    pub name: String,
    #[serde(default)]
    pub text: String,
    /// まとめ方（`events`・`nights`・`fits:OBJECT`。空ならまとめない）。
    #[serde(default)]
    pub group_by: String,
    #[serde(default)]
    pub conditions: Vec<SavedCondition>,
}

impl SavedSearch {
    pub fn problem(&self) -> Option<String> {
        if self.name.trim().is_empty() {
            return Some("name is empty".into());
        }
        self.conditions.iter().find_map(SavedCondition::problem)
    }
}

/// 詳細検索の 1 行。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SavedCondition {
    /// かける先。`name`・`memo`・`tags`・`field:入手元`・`meta:exif:Model`（種類を限らなければ `meta::Model`）。
    pub on: String,
    /// `contains`・`equals`・`regex`・`range`・`exists`。
    pub op: String,
    #[serde(default)]
    pub value: String,
    /// 範囲の上限。
    #[serde(default)]
    pub max: String,
}

impl SavedCondition {
    fn problem(&self) -> Option<String> {
        crate::dataset_search::Condition::from_saved(self)
            .err()
            .map(|e| format!("condition {:?} {:?}: {e}", self.on, self.op))
    }
}

/// 名前を付けたメタデータのキーの組。選ぶとキーごとに値の一致（equals）の条件が並び、値を入れるだけで探せる。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SearchGroup {
    pub name: String,
    /// `PatientID`・`0010,0020` のようなキー。種類を限るときは `exif:Model` のように頭に付ける。
    pub keys: Vec<String>,
}

impl SearchGroup {
    /// 設定画面での 1 行の区切り。キーの区切りにカンマを使わないのは、DICOM のタグ番号（`0010,0020`）にカンマが入るため。
    const NAME_END: char = '=';
    const KEY_SEPARATOR: char = ';';

    pub fn problem(&self) -> Option<&'static str> {
        if self.name.trim().is_empty() {
            Some("name is empty")
        } else if self.keys.iter().all(|k| k.trim().is_empty()) {
            Some("no keys")
        } else {
            None
        }
    }

    /// `exif:Model` を `("exif", "Model")` に、`PatientID` を `("", "PatientID")` に分ける。
    pub fn split_key(key: &str) -> (&str, &str) {
        match key.split_once(':') {
            Some((kind, key)) => (kind.trim(), key.trim()),
            None => ("", key.trim()),
        }
    }

    /// `Patient = PatientID; PatientName` の形の 1 行を読む。
    pub fn parse_line(line: &str) -> Option<Self> {
        let (name, keys) = line.split_once(Self::NAME_END)?;
        let group = Self {
            name: name.trim().to_owned(),
            keys: keys
                .split(Self::KEY_SEPARATOR)
                .map(|k| k.trim().to_owned())
                .filter(|k| !k.is_empty())
                .collect(),
        };
        group.problem().is_none().then_some(group)
    }

    pub fn to_line(&self) -> String {
        let sep = format!("{} ", Self::KEY_SEPARATOR);
        format!("{} {} {}", self.name, Self::NAME_END, self.keys.join(&sep))
    }
}

/// モニタごとの表示（[`crate::deep`]）。並べていないモニタは、8bit でディザも切。
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct DisplaySettings {
    pub monitors: Vec<MonitorSettings>,
}

/// 1 台のモニタの表示の設定。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MonitorSettings {
    /// モニタを見分ける文字列（[`crate::displays::Display::id`]）。
    pub id: String,
    /// 設定ファイルを読む人のための名前。見分けには使わない。
    #[serde(default)]
    pub name: String,
    /// 16bit の画像を描く深さ。どれか 1 台でも 8bit より深ければ、wgpu で起動して深い面を頼む。
    #[serde(default)]
    pub depth: OutputDepth,
    /// 前の版の「10bit」。読むときに `depth` に移し、書くときは書かない。
    #[serde(default, skip_serializing)]
    pub ten_bit: bool,
    /// 16bit の画像を 8bit に落とすときに、細かいノイズを混ぜて縞を目立たなくする。
    #[serde(default)]
    pub dither: bool,
}

/// 16bit の画像を描く深さ。並びは浅い順。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
pub enum OutputDepth {
    #[default]
    #[serde(rename = "8-bit")]
    Standard,
    #[serde(rename = "10-bit")]
    TenBit,
    /// 16bit の浮動小数点の面で、1 色 12bit ほど以上の細かさ。
    #[serde(rename = "12-bit+")]
    Float16,
}

impl OutputDepth {
    pub const ALL: [OutputDepth; 3] = [
        OutputDepth::Standard,
        OutputDepth::TenBit,
        OutputDepth::Float16,
    ];

    pub fn title(self) -> &'static str {
        match self {
            OutputDepth::Standard => "8-bit",
            OutputDepth::TenBit => "10-bit",
            OutputDepth::Float16 => "12-bit or more",
        }
    }

    fn renderer(self) -> vw_renderer::Depth {
        match self {
            OutputDepth::Standard => vw_renderer::Depth::Standard,
            OutputDepth::TenBit => vw_renderer::Depth::TenBit,
            OutputDepth::Float16 => vw_renderer::Depth::Float16,
        }
    }
}

impl DisplaySettings {
    fn read(r: &mut Reader<'_>) -> Self {
        let mut r = r.at("display");
        let mut seen = std::collections::HashSet::new();
        Self {
            monitors: r
                .get::<Vec<MonitorSettings>>("monitors")
                .unwrap_or_default()
                .into_iter()
                .map(|mut m| {
                    if std::mem::take(&mut m.ten_bit) && m.depth == OutputDepth::Standard {
                        m.depth = OutputDepth::TenBit;
                    }
                    m
                })
                .filter(|m| {
                    let problem = if m.id.trim().is_empty() {
                        Some("id is empty")
                    } else if !seen.insert(m.id.clone()) {
                        Some("the same id is already listed")
                    } else {
                        None
                    };
                    if let Some(p) = problem {
                        r.problem("monitors", format!("{:?}: {p} (ignored)", m.name));
                    }
                    problem.is_none()
                })
                .collect(),
        }
    }

    /// `id` のモニタの設定。並べていなければ全部切。
    pub fn monitor(&self, id: &str) -> MonitorSettings {
        self.monitors
            .iter()
            .find(|m| m.id == id)
            .cloned()
            .unwrap_or_else(|| MonitorSettings {
                id: id.to_owned(),
                ..Default::default()
            })
    }

    /// `id` のモニタの設定を変える。全部切になったモニタは並びから外す（設定ファイルを短く保つため）。
    pub fn set(&mut self, settings: MonitorSettings) {
        self.monitors.retain(|m| m.id != settings.id);
        if settings.depth != OutputDepth::Standard || settings.dither {
            self.monitors.push(settings);
        }
    }

    /// いちばん深いモニタの深さ。起動するときに描画の方法と面の形式を決めるのに使う。
    pub fn deepest(&self) -> OutputDepth {
        self.monitors
            .iter()
            .map(|m| m.depth)
            .max()
            .unwrap_or_default()
    }
}

/// 起動の前に、描画先の面の深さだけを設定ファイルから読む。設定の全体はウインドウを作ったあとに
/// 読むが、面の深さはウインドウを作る前に決める必要があるため。
pub fn startup_depth(path: Option<&Path>) -> vw_renderer::Depth {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|text| Settings::from_toml(&text).ok())
        .map_or(OutputDepth::Standard, |(s, _)| s.display.deepest())
        .renderer()
}

/// 全画面スライドショーの進め方。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FullscreenMode {
    /// 画像のあるフォルダを順に、その中の画像を順に見せる。
    #[default]
    Sequence,
    /// 起点のフォルダ以下で最も新しいファイルを見せ、新しいファイルが来たら切り替える（テザー撮影）。
    Newest,
}

impl FullscreenMode {
    pub const ALL: [FullscreenMode; 2] = [FullscreenMode::Sequence, FullscreenMode::Newest];

    pub fn title(self) -> &'static str {
        match self {
            FullscreenMode::Sequence => "In order",
            FullscreenMode::Newest => "Follow the newest file",
        }
    }
}

/// 全画面スライドショー（[`crate::fullscreen`]）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Fullscreen {
    pub mode: FullscreenMode,
    /// フォルダとファイルを並べる基準。
    pub sort: SortKey,
    pub folders_descending: bool,
    pub files_descending: bool,
    /// 次の画像へ自動で送るまでの秒数。0 なら自動では送らない。
    pub interval_secs: f32,
    /// 最後の画像の次は最初の画像に戻る。
    pub loop_at_end: bool,
    /// 右下にパスを出す。
    pub show_path: bool,
    /// パスの文字色（`#RRGGBB`）。
    pub path_color: String,
    /// パスの文字の不透明度（%）。
    pub path_opacity: u32,
    /// パスの文字の大きさ（ポイント）。
    pub path_size: f32,
}

impl Fullscreen {
    pub const INTERVAL_RANGE: std::ops::RangeInclusive<f32> = 0.0..=3600.0;
    pub const OPACITY_RANGE: std::ops::RangeInclusive<u32> = 0..=100;
    pub const PATH_SIZE_RANGE: std::ops::RangeInclusive<f32> = 6.0..=72.0;

    pub fn path_text_color(&self) -> Color32 {
        let rgb = parse_hex_color(&self.path_color).unwrap_or(Color32::GRAY);
        let alpha = self.path_opacity.min(100) as f32 / 100.0;
        Color32::from_rgba_unmultiplied(rgb.r(), rgb.g(), rgb.b(), (alpha * 255.0).round() as u8)
    }
}

impl Default for Fullscreen {
    fn default() -> Self {
        Self {
            mode: FullscreenMode::Sequence,
            sort: SortKey::NameNatural,
            folders_descending: false,
            files_descending: false,
            interval_secs: 0.0,
            loop_at_end: false,
            show_path: true,
            path_color: "#808080".into(),
            path_opacity: 50,
            path_size: 14.0,
        }
    }
}

impl Fullscreen {
    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("fullscreen");
        Self {
            mode: r.get("mode").unwrap_or(d.mode),
            sort: r.get("sort").unwrap_or(d.sort),
            folders_descending: r.get("folders_descending").unwrap_or(d.folders_descending),
            files_descending: r.get("files_descending").unwrap_or(d.files_descending),
            interval_secs: r
                .get_valid(
                    "interval_secs",
                    |v: &f32| Fullscreen::INTERVAL_RANGE.contains(v),
                    "must be 0 to 3600",
                )
                .unwrap_or(d.interval_secs),
            loop_at_end: r.get("loop_at_end").unwrap_or(d.loop_at_end),
            show_path: r.get("show_path").unwrap_or(d.show_path),
            path_color: r
                .get_valid(
                    "path_color",
                    |v: &String| parse_hex_color(v).is_some(),
                    "must be #RRGGBB",
                )
                .unwrap_or_else(|| d.path_color.clone()),
            path_opacity: r
                .get_valid(
                    "path_opacity",
                    |v: &u32| Fullscreen::OPACITY_RANGE.contains(v),
                    "must be 0 to 100",
                )
                .unwrap_or(d.path_opacity),
            path_size: r
                .get_valid(
                    "path_size",
                    |v: &f32| Fullscreen::PATH_SIZE_RANGE.contains(v),
                    "must be 6 to 72",
                )
                .unwrap_or(d.path_size),
        }
    }
}

/// AI タグ（[`crate::tagger`]）。しきい値は確信度 0〜1。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Ai {
    pub general_threshold: f32,
    pub character_threshold: f32,
    /// 推論に使うスレッド数。0 なら ONNX Runtime に任せる。
    pub threads: usize,
    /// 顔を登録済みの人物とみなすコサイン類似度の下限。
    pub face_threshold: f32,
    /// 検出されても付けないタグ。
    pub excluded_tags: Vec<String>,
    /// 人物が分かった顔の枠の色（`#RRGGBB`）。
    pub face_known_color: String,
    /// 人物が分からない顔の枠の色。
    pub face_unknown_color: String,
}

impl Default for Ai {
    fn default() -> Self {
        let t = crate::tagger::Thresholds::default();
        Self {
            general_threshold: t.general,
            character_threshold: t.character,
            threads: 0,
            // SFace の作者が示す、同じ人とみなすコサイン類似度の目安。
            face_threshold: 0.363,
            excluded_tags: Vec::new(),
            face_known_color: "#50DC78".into(),
            face_unknown_color: "#F0C83C".into(),
        }
    }
}

impl Ai {
    pub const THREADS_RANGE: std::ops::RangeInclusive<usize> = 0..=64;

    fn read(r: &mut Reader<'_>) -> Self {
        let mut r = r.at("ai");
        let d = Self::default();
        let unit = |v: &f32| (0.0..=1.0).contains(v);
        Self {
            general_threshold: r
                .get_valid("general_threshold", unit, "must be between 0 and 1")
                .unwrap_or(d.general_threshold),
            character_threshold: r
                .get_valid("character_threshold", unit, "must be between 0 and 1")
                .unwrap_or(d.character_threshold),
            threads: r
                .get_valid(
                    "threads",
                    |v| Self::THREADS_RANGE.contains(v),
                    "must be between 0 and 64",
                )
                .unwrap_or(d.threads),
            face_threshold: r
                .get_valid("face_threshold", unit, "must be between 0 and 1")
                .unwrap_or(d.face_threshold),
            excluded_tags: r.get("excluded_tags").unwrap_or(d.excluded_tags),
            face_known_color: read_color(&mut r, "face_known_color", d.face_known_color),
            face_unknown_color: read_color(&mut r, "face_unknown_color", d.face_unknown_color),
        }
    }

    pub fn face_known(&self) -> Color32 {
        parse_hex_color(&self.face_known_color).unwrap_or(Color32::GREEN)
    }

    pub fn face_unknown(&self) -> Color32 {
        parse_hex_color(&self.face_unknown_color).unwrap_or(Color32::YELLOW)
    }

    pub fn thresholds(&self) -> crate::tagger::Thresholds {
        crate::tagger::Thresholds {
            general: self.general_threshold,
            character: self.character_threshold,
        }
    }
}

/// 星図のウインドウ（天体の画像の写った範囲を枠で出す）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SkySettings {
    /// メニューに星図を出す。星図はネットを使わないので、既定で出しておく。
    pub enabled: bool,
    /// ヘッダの WCS から分かった範囲の枠の色（`#RRGGBB`）。
    pub certain_color: String,
    /// 架台の向きから見積もった範囲の枠の色。
    pub approximate_color: String,
}

impl Default for SkySettings {
    fn default() -> Self {
        Self {
            enabled: true,
            certain_color: "#F0C83C".into(),
            approximate_color: "#EA4335".into(),
        }
    }
}

impl SkySettings {
    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("sky");
        Self {
            enabled: r.get("enabled").unwrap_or(d.enabled),
            certain_color: read_color(&mut r, "certain_color", d.certain_color),
            approximate_color: read_color(&mut r, "approximate_color", d.approximate_color),
        }
    }

    pub fn certain(&self) -> Color32 {
        parse_hex_color(&self.certain_color).unwrap_or(Color32::YELLOW)
    }

    pub fn approximate(&self) -> Color32 {
        parse_hex_color(&self.approximate_color).unwrap_or(Color32::RED)
    }
}

/// `#RRGGBB` の色の設定。読めなければ問題を記して既定の色にする。
fn read_color(r: &mut crate::toml_reader::Section<'_, '_>, key: &str, default: String) -> String {
    r.get_valid(
        key,
        |v: &String| parse_hex_color(v).is_some(),
        "must be #RRGGBB",
    )
    .unwrap_or(default)
}

/// 地図のウインドウ（撮影地点を点で出す）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MapSettings {
    /// 地図を使う。外のサーバーから地図の絵を取るので、既定は切っておき、使う人が選ぶ。
    pub enabled: bool,
    /// 地図の絵（タイル）の URL。`{z}`・`{x}`・`{y}` をタイルの番号に置き換える。
    pub tile_url: String,
    /// 地図の右下に出す、地図の絵の出典。提供元の条件で、見える所に出す決まりがある。
    pub attribution: String,
    pub attribution_url: String,
}

impl Default for MapSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            tile_url: "https://tile.openstreetmap.org/{z}/{x}/{y}.png".into(),
            attribution: "© OpenStreetMap contributors".into(),
            attribution_url: "https://www.openstreetmap.org/copyright".into(),
        }
    }
}

impl MapSettings {
    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("map");
        Self {
            enabled: r.get("enabled").unwrap_or(d.enabled),
            tile_url: r
                .get_valid(
                    "tile_url",
                    |v: &String| crate::map_tiles::valid_template(v),
                    "must be an http(s) URL with {z}, {x} and {y}",
                )
                .unwrap_or(d.tile_url),
            attribution: r.get("attribution").unwrap_or(d.attribution),
            attribution_url: r.get("attribution_url").unwrap_or(d.attribution_url),
        }
    }
}

/// サブフレームの評価（`[subframes]`）。除く画像を決めるしきい値と blink の速さ。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SubframesSettings {
    /// FWHM が中央値のこの倍を超えたら除く。
    pub fwhm_ratio: f32,
    /// 離心率がこれを超えたら除く。
    pub eccentricity: f32,
    /// 星の数が中央値のこの倍より少なければ除く。
    pub stars_ratio: f32,
    /// 背景が中央値より、雑音の中央値のこの倍を超えて明るければ除く。
    pub background_sigmas: f32,
    /// blink の 1 秒あたりの枚数。
    pub blink_fps: f32,
}

impl Default for SubframesSettings {
    fn default() -> Self {
        Self {
            fwhm_ratio: 1.3,
            eccentricity: 0.7,
            stars_ratio: 0.5,
            background_sigmas: 10.0,
            blink_fps: 4.0,
        }
    }
}

impl SubframesSettings {
    pub const FWHM_RANGE: std::ops::RangeInclusive<f32> = 1.0..=5.0;
    pub const ECCENTRICITY_RANGE: std::ops::RangeInclusive<f32> = 0.1..=1.0;
    pub const STARS_RANGE: std::ops::RangeInclusive<f32> = 0.0..=1.0;
    pub const BACKGROUND_RANGE: std::ops::RangeInclusive<f32> = 1.0..=1000.0;
    pub const FPS_RANGE: std::ops::RangeInclusive<f32> = 0.5..=30.0;

    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("subframes");
        let mut within = |key: &str, range: std::ops::RangeInclusive<f32>, default: f32| {
            let message = format!("must be {} to {}", range.start(), range.end());
            r.get_valid(key, |v: &f32| range.contains(v), &message)
                .unwrap_or(default)
        };
        Self {
            fwhm_ratio: within("fwhm_ratio", Self::FWHM_RANGE, d.fwhm_ratio),
            eccentricity: within("eccentricity", Self::ECCENTRICITY_RANGE, d.eccentricity),
            stars_ratio: within("stars_ratio", Self::STARS_RANGE, d.stars_ratio),
            background_sigmas: within(
                "background_sigmas",
                Self::BACKGROUND_RANGE,
                d.background_sigmas,
            ),
            blink_fps: within("blink_fps", Self::FPS_RANGE, d.blink_fps),
        }
    }

    pub fn limits(&self) -> vw_pipeline::subframes::Limits {
        vw_pipeline::subframes::Limits {
            fwhm_ratio: self.fwhm_ratio,
            eccentricity: self.eccentricity,
            stars_ratio: self.stars_ratio,
            background_sigmas: self.background_sigmas,
        }
    }
}

/// 重複データ探索（`[duplicates]`）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DuplicatesSettings {
    /// 比べないファイル名の正規表現。
    pub ignore_names: String,
    /// これより小さいファイルは比べない。
    pub min_file_bytes: u64,
    /// 起点が変わってから探し始めるまでの待ち（ミリ秒）。ツリーを矢印キーで送るたびに
    /// 探し始めないため。
    pub follow_delay_ms: u64,
}

impl Default for DuplicatesSettings {
    fn default() -> Self {
        Self {
            ignore_names: r"^(Thumbs\.db|desktop\.ini|\.DS_Store)$".into(),
            min_file_bytes: 1024,
            follow_delay_ms: 300,
        }
    }
}

impl DuplicatesSettings {
    pub const DELAY_RANGE: std::ops::RangeInclusive<u64> = 0..=5000;

    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("duplicates");
        Self {
            ignore_names: r
                .get_valid(
                    "ignore_names",
                    |v: &String| regex::Regex::new(v).is_ok(),
                    "not a valid regular expression",
                )
                .unwrap_or(d.ignore_names),
            min_file_bytes: r.get("min_file_bytes").unwrap_or(d.min_file_bytes),
            follow_delay_ms: r
                .get_valid(
                    "follow_delay_ms",
                    |v: &u64| Self::DELAY_RANGE.contains(v),
                    "must be 0 to 5000",
                )
                .unwrap_or(d.follow_delay_ms),
        }
    }
}

/// 貼り合わせの重なった所の混ぜ方。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StitchBlend {
    /// 縁に近いほど薄くして重ねる。
    #[default]
    Feather,
    /// 後の画像を上に置くだけ。
    Top,
}

impl StitchBlend {
    pub const ALL: [StitchBlend; 2] = [StitchBlend::Feather, StitchBlend::Top];

    pub fn blend(self) -> vw_compare::mosaic::Blend {
        match self {
            StitchBlend::Feather => vw_compare::mosaic::Blend::Feather,
            StitchBlend::Top => vw_compare::mosaic::Blend::Top,
        }
    }
}

/// 貼り合わせの全体の写し方。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StitchProjection {
    /// 写真の遠近のゆがみが大きいときだけ射影、横に広いときは円筒。天体はアフィン。
    #[default]
    Auto,
    Affine,
    Projective,
    Cylinder,
}

impl StitchProjection {
    pub const ALL: [StitchProjection; 4] = [
        StitchProjection::Auto,
        StitchProjection::Affine,
        StitchProjection::Projective,
        StitchProjection::Cylinder,
    ];

    pub fn title(self) -> &'static str {
        match self {
            StitchProjection::Auto => "Automatic",
            StitchProjection::Affine => crate::stitch::projection_title(Projection::Affine),
            StitchProjection::Projective => crate::stitch::projection_title(Projection::Projective),
            StitchProjection::Cylinder => crate::stitch::projection_title(Projection::Cylinder),
        }
    }

    /// 決まった写し方（自動なら `None`）。
    pub fn fixed(self) -> Option<Projection> {
        match self {
            StitchProjection::Auto => None,
            StitchProjection::Affine => Some(Projection::Affine),
            StitchProjection::Projective => Some(Projection::Projective),
            StitchProjection::Cylinder => Some(Projection::Cylinder),
        }
    }
}

use vw_compare::mosaic::adjust::Projection;

/// 特徴点の対応で組を探す場面。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StitchFeatures {
    /// 重なりの相関で見つからなかった組だけ。
    #[default]
    Fallback,
    /// どの組も両方で探し、確かなほうを使う。
    Always,
    /// 使わない。
    Never,
}

impl StitchFeatures {
    pub const ALL: [StitchFeatures; 3] = [
        StitchFeatures::Fallback,
        StitchFeatures::Always,
        StitchFeatures::Never,
    ];

    pub fn title(self) -> &'static str {
        match self {
            StitchFeatures::Fallback => "When the overlap does not match",
            StitchFeatures::Always => "Always",
            StitchFeatures::Never => "Never",
        }
    }

    pub fn usage(self) -> vw_compare::mosaic::more::FeatureUse {
        use vw_compare::mosaic::more::FeatureUse;
        match self {
            StitchFeatures::Fallback => FeatureUse::Fallback,
            StitchFeatures::Always => FeatureUse::Always,
            StitchFeatures::Never => FeatureUse::Never,
        }
    }
}

/// 画像の貼り合わせ（`[stitch]`）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StitchSettings {
    pub blend: StitchBlend,
    /// 全体の写し方。
    pub projection: StitchProjection,
    /// 特徴点の対応で組を探す場面。
    pub features: StitchFeatures,
    /// 写真（8bit）の明るさを重なった所でそろえる。計測の値（FITS や 16bit）はそろえない。
    pub match_brightness: bool,
    /// 小さいほうの画像の面積のこの割合（%）以上が重なる画像を、同じ所を写したものとみなす。
    pub same_area_percent: f32,
    /// 出す画像の画素の数の上限（百万画素）。超えたら縮めて出す。
    pub max_megapixels: f32,
}

impl Default for StitchSettings {
    fn default() -> Self {
        Self {
            blend: StitchBlend::Feather,
            projection: StitchProjection::Auto,
            features: StitchFeatures::Fallback,
            match_brightness: true,
            same_area_percent: 80.0,
            max_megapixels: 100.0,
        }
    }
}

impl StitchSettings {
    pub const SAME_AREA_RANGE: std::ops::RangeInclusive<f32> = 50.0..=100.0;
    pub const MEGAPIXELS_RANGE: std::ops::RangeInclusive<f32> = 1.0..=2000.0;

    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("stitch");
        let mut within = |key: &str, range: std::ops::RangeInclusive<f32>, default: f32| {
            let message = format!("must be {} to {}", range.start(), range.end());
            r.get_valid(key, |v: &f32| range.contains(v), &message)
                .unwrap_or(default)
        };
        let same_area_percent = within(
            "same_area_percent",
            Self::SAME_AREA_RANGE,
            d.same_area_percent,
        );
        let max_megapixels = within("max_megapixels", Self::MEGAPIXELS_RANGE, d.max_megapixels);
        Self {
            blend: r.get("blend").unwrap_or(d.blend),
            projection: r.get("projection").unwrap_or(d.projection),
            features: r.get("features").unwrap_or(d.features),
            match_brightness: r.get("match_brightness").unwrap_or(d.match_brightness),
            same_area_percent,
            max_megapixels,
        }
    }

    pub fn max_pixels(&self) -> usize {
        (f64::from(self.max_megapixels) * 1e6) as usize
    }
}

/// 形式に反したファイルを、分かる範囲で補って読む。既定はすべて OFF。
/// 読めないときはログに、どの項目を ON にすれば読めるかを出す。
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct Repair {
    /// 無圧縮なのに StripByteCounts のない TIFF（産業用 CT の投影像など）を、
    /// 幅 × 高さ × ビット数から大きさを補って読む。
    pub tiff_strip_byte_counts: bool,
}

impl Repair {
    fn read(r: &mut Reader<'_>) -> Self {
        let d = Self::default();
        let mut r = r.at("repair");
        Self {
            tiff_strip_byte_counts: r
                .get("tiff_strip_byte_counts")
                .unwrap_or(d.tiff_strip_byte_counts),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct Settings {
    pub appearance: Appearance,
    pub viewer: Viewer,
    pub tree: Tree,
    pub file_sort: FileOrder,
    pub behavior: Behavior,
    pub metadata: MetadataSettings,
    pub roi: RoiSettings,
    pub measure: MeasureSettings,
    pub contours: ContourSettings,
    pub moments: MomentSettings,
    pub report: ReportSettings,
    pub labels: Labels,
    pub dicom: Dicom,
    pub fits: Fits,
    pub netcdf: Netcdf,
    pub pipeline: PipelineSettings,
    pub check: CheckSettings,
    pub similar: SimilarSettings,
    pub send: SendSettings,
    pub dicom_send: DicomSend,
    pub dataset: Dataset,
    pub fullscreen: Fullscreen,
    pub display: DisplaySettings,
    pub log: LogSettings,
    pub quality: Quality,
    pub ai: Ai,
    pub map: MapSettings,
    pub sky: SkySettings,
    pub subframes: SubframesSettings,
    pub duplicates: DuplicatesSettings,
    pub stitch: StitchSettings,
    pub repair: Repair,
    pub slot_bar: SlotBar,
    pub wall_bar: WallBar,
    pub keys: Keymap,
}

/// `[slot_bar]`: スロットの見出しと下の帯に置く部品の並び。知らない名前と置けない辺の部品は
/// 外して報告し、残りは生かす（1 つの誤りで並び全体を既定に戻すと、置き直した並びが消えるため）。
fn read_slot_bar(r: &mut Reader<'_>) -> SlotBar {
    let d = SlotBar::default();
    let mut r = r.at("slot_bar");
    let mut edge = |key: &str, default: Vec<Chip>| -> Vec<Chip> {
        let Some(names) = r.get::<Vec<String>>(key) else {
            return default;
        };
        let mut chips = Vec::new();
        for name in names {
            match Chip::from_id(&name) {
                Some(c) => chips.push(c),
                None => r.problem(key, format!("unknown part \"{name}\" (skipped)")),
            }
        }
        chips
    };
    let mut bar = SlotBar {
        top: edge("top", d.top),
        bottom: edge("bottom", d.bottom),
    };
    for c in bar.tidy() {
        r.problem(
            "top",
            format!(
                "\"{}\" placed twice or where it cannot go (skipped)",
                c.id()
            ),
        );
    }
    bar
}

/// `[wall_bar]`: 外壁の帯。知らない名前は外して報告し、残りは生かす（`[slot_bar]` と同じ）。
fn read_wall_bar(r: &mut Reader<'_>) -> WallBar {
    let d = WallBar::default();
    let mut r = r.at("wall_bar");
    let mut side = |key: &str, default: Vec<WallPart>| -> Vec<WallPart> {
        let Some(names) = r.get::<Vec<String>>(key) else {
            return default;
        };
        let mut parts = Vec::new();
        for name in names {
            match WallPart::from_id(&name) {
                Some(p) => parts.push(p),
                None => r.problem(key, format!("unknown part \"{name}\" (skipped)")),
            }
        }
        parts
    };
    let left = side("left", d.left);
    let right = side("right", d.right);
    let mut bar = WallBar {
        show: r.get("show").unwrap_or(d.show),
        left,
        right,
    };
    for p in bar.tidy() {
        r.problem("left", format!("\"{}\" placed twice (skipped)", p.id()));
    }
    bar
}

/// `[file_sort]`: ファイルのスロットの並び。1 列に並べるときの基準を書いていない設定ファイルは、
/// ツリーの並び（`[tree]`）を引き継ぐ。ファイルの並びを分ける前は、ツリーの設定で
/// フォルダとファイルの両方を並べていたので、開いたときの並びが変わらないようにするため。
fn read_file_sort(r: &mut Reader<'_>, tree: &Tree) -> FileOrder {
    let d = FileOrder::default();
    let mut r = r.at("file_sort");
    FileOrder {
        key: r
            .get("key")
            .unwrap_or_else(|| FileKey::from_sort_key(tree.sort)),
        descending: r.get("descending").unwrap_or(tree.sort_descending),
        mix: r.get("mix").unwrap_or(d.mix),
        photo: r.get("photo").unwrap_or(d.photo),
        dicom: r.get("dicom").unwrap_or(d.dicom),
        fits: r.get("fits").unwrap_or(d.fits),
        other: r.get("other").unwrap_or(d.other),
    }
}

impl Settings {
    /// TOML を読む。書かれていない項目は既定値になる。読めない項目は、その項目
    /// （キー割り当ては関係する操作も）だけを既定値にして、残りは生かす。
    /// 戻り値の 2 つ目は、既定値にした項目の説明（ログ用）。
    /// TOML として読めない（構文の誤り）ときだけ `Err` を返す。
    pub fn from_toml(text: &str) -> Result<(Self, Vec<String>), String> {
        let table: toml::Table = text.parse().map_err(|e: toml::de::Error| e.to_string())?;
        let mut r = Reader::new(&table);
        let appearance = Appearance::read(&mut r);
        let viewer = Viewer::read(&mut r);
        let tree = Tree::read(&mut r);
        let file_sort = read_file_sort(&mut r, &tree);
        let behavior = Behavior::read(&mut r);
        let metadata = MetadataSettings::read(&mut r);
        let roi = RoiSettings::read(&mut r);
        let measure = MeasureSettings::read(&mut r);
        let contours = ContourSettings::read(&mut r);
        let moments = MomentSettings::read(&mut r);
        let report = ReportSettings::read(&mut r);
        let labels = Labels::read(&mut r);
        let dicom = Dicom::read(&mut r);
        let fits = Fits::read(&mut r);
        let netcdf = Netcdf::read(&mut r);
        let pipeline = PipelineSettings::read(&mut r);
        let check = CheckSettings::read(&mut r);
        let similar = SimilarSettings::read(&mut r);
        let send = SendSettings::read(&mut r);
        let dicom_send = DicomSend::read(&mut r);
        let dataset = Dataset::read(&mut r);
        let fullscreen = Fullscreen::read(&mut r);
        let display = DisplaySettings::read(&mut r);
        let log = LogSettings::read(&mut r);
        let quality = Quality::read(&mut r);
        let ai = Ai::read(&mut r);
        let map = MapSettings::read(&mut r);
        let sky = SkySettings::read(&mut r);
        let subframes = SubframesSettings::read(&mut r);
        let duplicates = DuplicatesSettings::read(&mut r);
        let stitch = StitchSettings::read(&mut r);
        let repair = Repair::read(&mut r);
        let slot_bar = read_slot_bar(&mut r);
        let wall_bar = read_wall_bar(&mut r);
        let mut problems = std::mem::take(&mut r.problems);
        let keys = match r.section("keys") {
            Some(t) => {
                let (keys, p) = Keymap::from_table(t);
                problems.extend(p);
                keys
            }
            None => Keymap::default(),
        };
        problems.append(&mut r.problems);
        Ok((
            Settings {
                appearance,
                viewer,
                tree,
                file_sort,
                behavior,
                metadata,
                roi,
                measure,
                contours,
                moments,
                report,
                labels,
                dicom,
                fits,
                netcdf,
                pipeline,
                check,
                similar,
                send,
                dicom_send,
                dataset,
                fullscreen,
                display,
                log,
                quality,
                ai,
                map,
                sky,
                subframes,
                duplicates,
                stitch,
                repair,
                slot_bar,
                wall_bar,
                keys,
            },
            problems,
        ))
    }

    /// フォルダの一覧（スロットや前後の画像への移動）に使う、フォルダとファイルの並び。
    pub fn list_order(&self) -> ListOrder {
        ListOrder {
            folders: self.tree.order(),
            files: self.file_sort,
        }
    }

    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).expect("settings are always representable in TOML")
    }
}

/// `#RRGGBB` を色にする。先頭の `#` は省略してもよい。
pub fn parse_hex_color(s: &str) -> Option<Color32> {
    let hex = s.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some(Color32::from_rgb(byte(0)?, byte(2)?, byte(4)?))
}

pub use vw_pipeline::settings_file::config_path;

/// 外部での書き換えを確かめる間隔。毎フレーム stat するほどの即時性は要らない。
const POLL_INTERVAL: Duration = Duration::from_secs(1);

/// 設定と、その保存先のファイル。
pub struct SettingsStore {
    pub path: Option<PathBuf>,
    pub settings: Settings,
    /// 最後に読み書きしたときのファイルの更新時刻。これと違えば外部で書き換えられた。
    known_mtime: Option<SystemTime>,
    last_poll: Instant,
    /// ファイルに読めない項目があった。次に保存するとその内容は既定値で上書きされるので、
    /// 上書きする前に元のファイルを `.bak` に残す。
    needs_backup: bool,
}

impl SettingsStore {
    /// 校正の決め方。作ったマスターは、設定ファイルと同じフォルダの下に置く。
    pub fn calibration_options(&self) -> vw_fits::calibration::Options {
        vw_fits::calibration::Options {
            cache_dir: self
                .path
                .as_ref()
                .and_then(|p| p.parent())
                .map(|d| d.join(vw_fits::calibration::CACHE_FOLDER)),
            ..self.settings.fits.calibration.options()
        }
    }

    pub fn default_path() -> Option<PathBuf> {
        config_path(cfg!(windows), |name| std::env::var_os(name))
    }

    /// `path` から読み込む。ファイルがなければ既定値で始める（ファイルは作らない）。
    /// 戻り値の 2 つ目はログに出す注意事項。
    pub fn open(path: Option<PathBuf>) -> (Self, Vec<String>) {
        let mut notes = Vec::new();
        let mut settings = Settings::default();
        let mut known_mtime = None;
        let mut needs_backup = false;
        if let Some(p) = &path {
            match std::fs::read_to_string(p) {
                Ok(text) => {
                    known_mtime = mtime(p);
                    match Settings::from_toml(&text) {
                        Ok((s, problems)) => {
                            settings = s;
                            needs_backup = !problems.is_empty();
                            notes.extend(
                                problems
                                    .into_iter()
                                    .map(|e| format!("{}: {e}", p.display())),
                            );
                        }
                        Err(e) => {
                            needs_backup = true;
                            notes.push(format!("{}: {e} (using defaults)", p.display()));
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    settings.appearance.language = Language::of_os();
                }
                Err(e) => notes.push(format!("{}: {e}", p.display())),
            }
        } else {
            settings.appearance.language = Language::of_os();
        }
        let store = Self {
            path,
            settings,
            known_mtime,
            last_poll: Instant::now(),
            needs_backup,
        };
        (store, notes)
    }

    /// 設定ファイルに書き出す。読めない項目があったファイルを上書きするときは、
    /// 先に元のファイルを残し、その場所を `Some` で返す。
    pub fn save(&mut self) -> Result<Option<PathBuf>, String> {
        let Some(path) = &self.path else {
            return Err("no settings directory (HOME / APPDATA is not set)".into());
        };
        let backup = backup_path(path);
        let keep_original = self.needs_backup && path.exists();
        let write = || -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            if keep_original {
                std::fs::copy(path, &backup)?;
            }
            std::fs::write(path, self.settings.to_toml())
        };
        write().map_err(|e| format!("{}: {e}", path.display()))?;
        self.known_mtime = mtime(path);
        self.needs_backup = false;
        Ok(keep_original.then_some(backup))
    }

    /// ファイルが外部で書き換えられていたら読み直す。
    /// 読み直したら `Some(注意事項)`、読めなかったら `Some(Err)`。変化がなければ `None`。
    /// 読めなかったときは今の設定を保ち、書きかけのファイルで設定が消えないようにする。
    pub fn reload_if_changed(&mut self) -> Option<Result<Vec<String>, String>> {
        if self.last_poll.elapsed() < POLL_INTERVAL {
            return None;
        }
        self.last_poll = Instant::now();
        let path = self.path.as_ref()?;
        let now = mtime(path);
        if now.is_none() || now == self.known_mtime {
            return None;
        }
        self.known_mtime = now;
        let result = std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|t| Settings::from_toml(&t));
        Some(match result {
            Ok((s, problems)) => {
                self.settings = s;
                self.needs_backup = !problems.is_empty();
                Ok(problems)
            }
            Err(e) => {
                self.needs_backup = true;
                Err(format!("{}: {e}", path.display()))
            }
        })
    }

    /// 設定ファイルを OS の既定のアプリで開く。まだなければ今の設定で作ってから開く。
    ///
    /// `open` などのクレートを使わないのは、Linux と Windows の 2 通りしかなく、
    /// どちらも 1 行のコマンドで済むため。
    pub fn open_in_editor(&mut self) -> Result<(), String> {
        let path = self.path.clone().ok_or("no settings directory")?;
        if !path.exists() {
            self.save()?;
        }
        vw_launch::open_file(&path).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// テスト用: 次の [`Self::reload_if_changed`] で必ずファイルを確かめる。
    #[cfg(test)]
    fn poll_now(&mut self) {
        self.last_poll = Instant::now() - POLL_INTERVAL;
    }
}

fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".bak");
    path.with_file_name(name)
}

fn mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::{Action, KeyCombo};
    use crate::test_util::TempDir;
    use std::ffi::OsString;

    #[test]
    fn vwbatch_and_vw_agree_on_the_fits_defaults() {
        let (settings, _) = Settings::from_toml("").unwrap();
        let (batch, _) = vw_pipeline::settings_file::read_fits("");
        assert_eq!(batch.options, settings.fits.options());
        assert_eq!(batch.calibration, settings.fits.calibration.options());
    }

    #[test]
    fn vwbatch_reads_the_fits_settings_the_same_way() {
        let text = "[fits]\nstretch = \"zscale\"\nlow_percent = 2\nhigh_percent = 98\n\
                    curve = \"sqrt\"\nflip_rows = true\ndemosaic = false\n\
                    same_window_for_planes = false\nmissing_color = \"#404040\"\n\
                    [fits.calibration]\napply = \"off\"\nsearch_nearby = false\n\
                    library = [\"/masters\", \"\"]\nuse_dark = false\nuse_flat = false\n\
                    use_bias = false\nexposure_tolerance_secs = 3\ntemperature_tolerance = 4\n\
                    match_gain_offset = false\ndark_scaling = \"exposure\"\n\
                    flat_match = \"filter_and_night\"\nflat_normalize = \"mean\"\n\
                    equalize_cfa = true\nsynthetic_bias = \"512\"\n";
        let (settings, problems) = Settings::from_toml(text).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        let (batch, problems) = vw_pipeline::settings_file::read_fits(text);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(batch.options, settings.fits.options());
        assert_eq!(batch.calibration, settings.fits.calibration.options());
        assert_ne!(batch.options, vw_fits::Options::default());
        assert_ne!(batch.calibration, vw_fits::calibration::Options::default());
    }

    fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            vars.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| OsString::from(v))
        }
    }

    /// テスト用の絶対パス。"/home/ken" は Windows では絶対パスにならないので、
    /// 一時フォルダを起点にして両方の OS で通るようにする。
    fn abs(name: &str) -> PathBuf {
        std::env::temp_dir().join(name)
    }

    fn s(p: &Path) -> &str {
        p.to_str().unwrap()
    }

    #[test]
    fn linux_config_goes_under_dot_config() {
        let home = abs("home");
        let p = config_path(false, env(&[("HOME", s(&home))]));
        assert_eq!(
            p,
            Some(home.join(".config").join("vw").join("settings.toml"))
        );
    }

    #[test]
    fn xdg_config_home_wins_over_home() {
        let (home, cfg) = (abs("home"), abs("cfg"));
        let p = config_path(
            false,
            env(&[("HOME", s(&home)), ("XDG_CONFIG_HOME", s(&cfg))]),
        );
        assert_eq!(p, Some(cfg.join("vw").join("settings.toml")));
    }

    #[test]
    fn relative_xdg_config_home_is_ignored() {
        let home = abs("home");
        let p = config_path(
            false,
            env(&[("HOME", s(&home)), ("XDG_CONFIG_HOME", "cfg")]),
        );
        assert_eq!(
            p,
            Some(home.join(".config").join("vw").join("settings.toml"))
        );
    }

    #[test]
    fn windows_config_goes_under_appdata() {
        let appdata = abs("AppData");
        let p = config_path(true, env(&[("APPDATA", s(&appdata))]));
        assert_eq!(p, Some(appdata.join("vw").join("settings.toml")));
    }

    #[test]
    fn windows_config_follows_the_store_build_when_it_is_installed() {
        let root = abs(&format!("store-{}", std::process::id()));
        let (appdata, local) = (root.join("Roaming"), root.join("Local"));
        let vars = [("APPDATA", s(&appdata)), ("LOCALAPPDATA", s(&local))];
        assert_eq!(
            config_path(true, env(&vars)),
            Some(appdata.join("vw").join("settings.toml"))
        );

        std::fs::create_dir_all(vw_pipeline::settings_file::store_local_cache(&local)).unwrap();
        assert_eq!(
            config_path(true, env(&vars)),
            Some(
                vw_pipeline::settings_file::store_roaming_dir(&local)
                    .join("vw")
                    .join("settings.toml")
            )
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn no_home_means_no_config_file() {
        assert_eq!(config_path(false, env(&[])), None);
        assert_eq!(config_path(true, env(&[])), None);
    }

    #[test]
    fn empty_file_gives_defaults() {
        let (s, problems) = Settings::from_toml("").unwrap();
        assert_eq!(s, Settings::default());
        assert!(problems.is_empty());
    }

    #[test]
    fn partial_file_keeps_defaults_for_the_rest() {
        let (s, _) = Settings::from_toml("[appearance]\ntheme = \"light\"\n").unwrap();
        assert_eq!(s.appearance.theme, ThemeChoice::Light);
        assert_eq!(s.appearance.language, Language::English);
        assert_eq!(s.keys, Keymap::default());
    }

    #[test]
    fn slot_bar_keeps_the_known_parts_and_reports_the_rest() {
        let text = "[slot_bar]\ntop = [\"close\", \"nonsense\", \"color_map\"]\nbottom = [\"close\", \"fit_image\"]\n";
        let (s, problems) = Settings::from_toml(text).unwrap();
        assert_eq!(s.slot_bar.top, vec![Chip::Close]);
        assert_eq!(s.slot_bar.bottom, vec![Chip::FitImage]);
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert!(problems[0].contains("nonsense"), "{problems:?}");
    }

    #[test]
    fn slot_bar_round_trips_a_changed_order() {
        let mut s = Settings::default();
        s.slot_bar
            .place(Chip::FitImage, crate::viewer::chrome::Edge::Top, 0);
        s.slot_bar.remove(Chip::Close);
        let (back, problems) = Settings::from_toml(&s.to_toml()).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(back.slot_bar, s.slot_bar);
    }

    #[test]
    fn roi_band_stat_round_trips_and_an_unknown_name_falls_back_to_mean() {
        use crate::roi_graph::BandStat;
        let mut s = Settings::default();
        assert_eq!(s.measure.band_stat, BandStat::Mean);
        s.measure.band_stat = BandStat::Max;
        let text = s.to_toml();
        assert!(text.contains("band_stat = \"max\""), "{text}");
        let (back, problems) = Settings::from_toml(&text).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(back.measure.band_stat, BandStat::Max);
        let (broken, problems) =
            Settings::from_toml("[measure]\nband_stat = \"median\"\n").unwrap();
        assert_eq!(broken.measure.band_stat, BandStat::Mean);
        assert!(!problems.is_empty());
    }

    #[test]
    fn settings_round_trip_through_toml() {
        let mut s = Settings::default();
        s.appearance.language = Language::Japanese;
        s.appearance.ui_scale = 1.25;
        s.viewer.background = "#202020".into();
        s.behavior.header_click = HeaderClick::Select;
        s.behavior.auto_reload = false;
        s.labels.tags = vec!["cat".into(), "dog".into()];
        s.labels.advance = false;
        s.dicom.probe_extensions = "^(|raw)$".into();
        s.viewer.full_image_limit_mb = 8192;
        s.viewer.layout = SlotLayout::grid(1, 2);
        s.viewer.custom_layout = SlotLayout::grid(5, 3);
        s.viewer.slideshow_fps = 24.0;
        s.viewer.slideshow_end = EndMode::PingPong;
        s.viewer.slideshow_drop_window_secs = 10;
        s.viewer.keep_view = false;
        s.viewer.magnify_filter = ScaleFilter::Linear;
        s.viewer.minify_filter = ScaleFilter::Nearest;
        s.tree.load_into = LoadInto::Folders;
        s.tree.other_load_modifier = LoadModifier::Ctrl;
        s.tree.sort = SortKey::NameString;
        s.tree.sort_descending = false;
        s.tree.confirm_every = true;
        s.tree.confirm_chunk = 200;
        s.dataset.roots = vec!["/data/sets".into(), r"D:\test data".into()];
        s.quality.psnr = Thresholds {
            good: 40.0,
            caution: 30.0,
        };
        s.dataset.fields = vec!["Source".into(), "入手元".into()];
        s.fullscreen = Fullscreen {
            mode: FullscreenMode::Newest,
            sort: SortKey::Modified,
            folders_descending: true,
            files_descending: true,
            interval_secs: 2.5,
            loop_at_end: true,
            show_path: false,
            path_color: "#ffcc00".into(),
            path_opacity: 80,
            path_size: 20.0,
        };
        s.dicom_send = DicomSend {
            ae_title: "VW_TEST".into(),
            timeout_secs: 5,
            destinations: vec![
                Destination {
                    name: "検証用PACS".into(),
                    host: "192.168.1.20".into(),
                    port: 104,
                    ae_title: "TESTPACS".into(),
                },
                Destination {
                    name: "Analysis".into(),
                    host: "analysis.local".into(),
                    port: 11112,
                    ae_title: "ANALYSIS".into(),
                },
            ],
        };
        s.keys
            .unassign(Action::NextImage, KeyCombo::plain(eframe::egui::Key::Space));
        let (back, problems) = Settings::from_toml(&s.to_toml()).unwrap();
        assert_eq!(back, s);
        assert!(problems.is_empty());
    }

    #[test]
    fn metadata_display_settings_survive_a_save() {
        let mut s = Settings::default();
        s.metadata.hidden = vec!["File/Texture".into(), "AI tags".into()];
        s.metadata.groups = vec![SearchGroup {
            name: "Camera".into(),
            keys: vec!["EXIF/Model".into(), "File/Path".into()],
        }];
        s.metadata.heading_style = HeadingStyle::Underline;
        s.metadata.remember_open = false;
        s.metadata.color_format = ColorFormat::Hex;
        s.roi.color_format = ColorFormat::Hex;
        let (back, problems) = Settings::from_toml(&s.to_toml()).unwrap();
        assert_eq!(problems, Vec::<String>::new());
        assert_eq!(back, s);
    }

    #[test]
    fn metadata_group_without_keys_is_dropped_alone() {
        let text = "[metadata]\n[[metadata.groups]]\nname = \"Empty\"\nkeys = []\n[[metadata.groups]]\nname = \"Ok\"\nkeys = [\"File/Path\"]\n";
        let (s, problems) = Settings::from_toml(text).unwrap();
        assert_eq!(s.metadata.groups.len(), 1);
        assert_eq!(s.metadata.groups[0].name, "Ok");
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn saved_file_is_readable_by_hand() {
        let text = Settings::default().to_toml();
        assert!(text.contains("theme = \"system\""), "{text}");
        assert!(text.contains("language = \"en\""), "{text}");
        assert!(text.contains("next_image = ["), "{text}");
    }

    #[test]
    fn monitor_settings_are_written_and_read_back() {
        let mut s = Settings::default();
        s.display.set(MonitorSettings {
            id: r"\\?\DISPLAY#EIZ1234#5&1&0&UID4352".into(),
            name: "RX660".into(),
            depth: OutputDepth::Float16,
            ..Default::default()
        });
        let text = s.to_toml();
        assert!(text.contains("depth = \"12-bit+\""), "{text}");
        let (back, problems) = Settings::from_toml(&text).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(back.display, s.display);
        assert_eq!(back.display.deepest(), OutputDepth::Float16);
    }

    #[test]
    fn a_monitor_not_listed_has_ten_bit_and_dither_off() {
        let m = DisplaySettings::default().monitor("DP-1/U2720Q");
        assert_eq!((m.depth, m.dither), (OutputDepth::Standard, false));
        assert_eq!(DisplaySettings::default().deepest(), OutputDepth::Standard);
    }

    #[test]
    fn turning_everything_off_removes_the_monitor_from_the_list() {
        let mut d = DisplaySettings::default();
        let on = MonitorSettings {
            id: "a".into(),
            dither: true,
            ..Default::default()
        };
        d.set(on.clone());
        assert_eq!(d.monitors.len(), 1);
        d.set(MonitorSettings {
            dither: false,
            ..on
        });
        assert!(d.monitors.is_empty());
    }

    #[test]
    fn monitors_without_an_id_or_listed_twice_are_dropped() {
        let text = r#"
[[display.monitors]]
id = "a"
ten_bit = true
[[display.monitors]]
id = ""
dither = true
[[display.monitors]]
id = "a"
dither = true
"#;
        let (s, problems) = Settings::from_toml(text).unwrap();
        assert_eq!(s.display.monitors.len(), 1);
        assert_eq!(s.display.monitors[0].depth, OutputDepth::TenBit);
        assert_eq!(problems.len(), 2, "{problems:?}");
    }

    #[test]
    fn the_earlier_ten_bit_switch_reads_as_10_bit_and_is_not_written_again() {
        let text = "[[display.monitors]]\nid = \"a\"\nten_bit = true\n";
        let (s, problems) = Settings::from_toml(text).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(s.display.monitor("a").depth, OutputDepth::TenBit);
        let written = s.to_toml();
        assert!(!written.contains("ten_bit"), "{written}");
        assert!(written.contains("depth = \"10-bit\""), "{written}");
    }

    #[test]
    fn the_deepest_monitor_decides_the_surface() {
        let mut d = DisplaySettings::default();
        for (id, depth) in [("a", OutputDepth::TenBit), ("b", OutputDepth::Float16)] {
            d.set(MonitorSettings {
                id: id.into(),
                depth,
                ..Default::default()
            });
        }
        assert_eq!(d.deepest(), OutputDepth::Float16);
    }

    #[test]
    fn startup_depth_is_deep_only_when_a_monitor_asks_for_it() {
        let dir = crate::test_util::TempDir::new();
        let path = dir.path().join("settings.toml");
        assert_eq!(startup_depth(Some(&path)), vw_renderer::Depth::Standard);
        std::fs::write(&path, "[[display.monitors]]\nid = \"a\"\ndither = true\n").unwrap();
        assert_eq!(startup_depth(Some(&path)), vw_renderer::Depth::Standard);
        std::fs::write(
            &path,
            "[[display.monitors]]\nid = \"a\"\ndepth = \"10-bit\"\n",
        )
        .unwrap();
        assert_eq!(startup_depth(Some(&path)), vw_renderer::Depth::TenBit);
        std::fs::write(
            &path,
            "[[display.monitors]]\nid = \"a\"\ndepth = \"12-bit+\"\n",
        )
        .unwrap();
        assert_eq!(startup_depth(Some(&path)), vw_renderer::Depth::Float16);
    }

    #[test]
    fn search_groups_are_written_and_read_back_including_an_emptied_list() {
        let mut s = Settings::default();
        s.dataset.search_groups[0].keys.push("exif:Model".into());
        let (back, _) = Settings::from_toml(&s.to_toml()).unwrap();
        assert_eq!(back.dataset.search_groups, s.dataset.search_groups);
        s.dataset.search_groups.clear();
        let (back, _) = Settings::from_toml(&s.to_toml()).unwrap();
        assert!(back.dataset.search_groups.is_empty());
    }

    #[test]
    fn saved_searches_and_event_rules_are_written_and_read_back() {
        let mut s = Settings::default();
        s.dataset.event_gap_hours = 6.5;
        s.dataset.event_distance_km = 0.0;
        s.dataset.saved_searches = vec![SavedSearch {
            name: "Orion".into(),
            text: "winter".into(),
            group_by: "nights".into(),
            conditions: vec![SavedCondition {
                on: "meta:fits:OBJECT".into(),
                op: "equals".into(),
                value: "M42".into(),
                max: String::new(),
            }],
        }];
        let (back, problems) = Settings::from_toml(&s.to_toml()).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(back.dataset, s.dataset);
    }

    #[test]
    fn a_saved_search_with_an_unknown_condition_is_dropped_alone() {
        let toml = r#"
[[dataset.saved_searches]]
name = "good"
text = "a"

[[dataset.saved_searches]]
name = "bad"
conditions = [{ on = "size", op = "equals", value = "1" }]
"#;
        let (s, problems) = Settings::from_toml(toml).unwrap();
        let names: Vec<&str> = s
            .dataset
            .saved_searches
            .iter()
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(names, ["good"]);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn pipeline_settings_are_written_and_read_back_with_custom_color_maps() {
        let mut s = Settings::default();
        s.pipeline.palettes.push(CustomPalette {
            name: "Ice".into(),
            colors: vec!["0 #000000".into(), "1 #80c0ff".into()],
        });
        s.pipeline.dicom.pt.palette = "Ice".into();
        s.pipeline.gauge_side = GaugeSide::Bottom;
        s.pipeline.fits.color_node = false;
        s.pipeline.dicom.supplemental_palette = false;
        let text = s.to_toml();
        assert!(text.contains("[pipeline.dicom.pt]"), "{text}");
        let (back, problems) = Settings::from_toml(&text).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(back.pipeline, s.pipeline);
    }

    #[test]
    fn unknown_color_maps_and_broken_custom_ones_fall_back_one_by_one() {
        let text = r#"
            [pipeline.fits]
            palette = "nonexistent"
            [pipeline.dicom.pt]
            palette = "viridis"
            [[pipeline.palettes]]
            name = "bad"
            colors = ["0 #000000"]
            [[pipeline.palettes]]
            name = "inferno"
            colors = ["0 #000000", "1 #ffffff"]
        "#;
        let (s, problems) = Settings::from_toml(text).unwrap();
        assert_eq!(s.pipeline.fits.palette, "inferno");
        assert_eq!(s.pipeline.dicom.pt.palette, "viridis");
        assert!(s.pipeline.palettes.is_empty());
        assert_eq!(problems.len(), 3, "{problems:?}");
    }

    #[test]
    fn custom_color_map_line_is_a_name_and_stops() {
        let c = CustomPalette::parse_line("Ice = 0 #000000; 1 #80c0ff").unwrap();
        assert_eq!(c.name, "Ice");
        assert_eq!(c.colors, ["0 #000000", "1 #80c0ff"]);
        assert_eq!(CustomPalette::parse_line(&c.to_line()), Some(c));
        assert_eq!(CustomPalette::parse_line("Ice = 0 #000000"), None);
        assert_eq!(
            CustomPalette::parse_line("gray = 0 #000000; 1 #ffffff"),
            None
        );
    }

    #[test]
    fn search_groups_without_a_name_or_keys_are_dropped_one_by_one() {
        let text = r#"
[[dataset.search_groups]]
name = "ok"
keys = ["PatientID"]
[[dataset.search_groups]]
name = ""
keys = ["PatientID"]
[[dataset.search_groups]]
name = "no keys"
keys = []
"#;
        let (s, problems) = Settings::from_toml(text).unwrap();
        let names: Vec<&str> = s
            .dataset
            .search_groups
            .iter()
            .map(|g| g.name.as_str())
            .collect();
        assert_eq!(names, ["ok"]);
        assert_eq!(problems.len(), 2, "{problems:?}");
    }

    #[test]
    fn a_search_group_line_keeps_tag_numbers_with_commas_as_one_key() {
        let g = SearchGroup::parse_line("Patient = 0010,0020; PatientName ;exif:Model").unwrap();
        assert_eq!(g.name, "Patient");
        assert_eq!(g.keys, ["0010,0020", "PatientName", "exif:Model"]);
        assert_eq!(SearchGroup::parse_line(&g.to_line()), Some(g));
        assert_eq!(SearchGroup::parse_line("no separator"), None);
        assert_eq!(SearchGroup::parse_line("empty = ;"), None);
        assert_eq!(SearchGroup::split_key("exif:Model"), ("exif", "Model"));
        assert_eq!(SearchGroup::split_key("0010,0020"), ("", "0010,0020"));
    }

    #[test]
    fn send_apps_are_unset_until_written() {
        let (s, _) = Settings::from_toml("").unwrap();
        assert_eq!(s.send.apps, None);
        assert!(!s.to_toml().contains("[[send.apps]]"));
    }

    #[test]
    fn an_empty_send_app_list_stays_empty() {
        let (s, _) = Settings::from_toml("[send]\napps = []\n").unwrap();
        assert_eq!(s.send.apps, Some(vec![]));
        let (again, _) = Settings::from_toml(&s.to_toml()).unwrap();
        assert_eq!(again.send.apps, Some(vec![]));
    }

    #[test]
    fn send_apps_round_trip_and_broken_ones_are_dropped() {
        let text = r#"
[[send.apps]]
name = "Editor"
program = 'C:\Program Files\Editor\editor.exe'
args = '--open {paths}'
accepts = "both"
extensions = "nef|arw"
[[send.apps]]
name = "no program"
program = ""
[[send.apps]]
name = "bad quote"
program = "x"
args = '"{path}'
"#;
        let (s, problems) = Settings::from_toml(text).unwrap();
        let apps = s.send.apps.clone().unwrap();
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].accepts, Accepts::Both);
        assert_eq!(apps[0].template(), ["--open", "{paths}"]);
        assert_eq!(problems.len(), 2);
        let (again, _) = Settings::from_toml(&s.to_toml()).unwrap();
        assert_eq!(again.send.apps, Some(apps));
    }

    #[test]
    fn send_app_takes_listed_extensions_in_any_case() {
        let app = SendApp {
            extensions: "NEF|arw".into(),
            ..Default::default()
        };
        assert!(app.takes(false, Some("nef"), false));
        assert!(app.takes(false, Some("ARW"), false));
        assert!(!app.takes(false, Some("jpg"), false));
        assert!(!app.takes(false, None, false));
    }

    #[test]
    fn send_app_with_dicom_in_its_extensions_takes_dicom_files_without_an_extension() {
        let app = SendApp {
            extensions: "dcm|dicom".into(),
            ..Default::default()
        };
        assert!(app.takes(false, None, true));
        assert!(app.takes(false, Some("1"), true));
        assert!(!app.takes(false, None, false));
        let jpeg_only = SendApp {
            extensions: "jpg".into(),
            ..Default::default()
        };
        assert!(!jpeg_only.takes(false, None, true));
    }

    #[test]
    fn send_app_extensions_are_a_regex_matched_against_the_whole_extension() {
        let app = SendApp {
            extensions: "cr[23]|jpe?g".into(),
            ..Default::default()
        };
        assert!(app.takes(false, Some("cr3"), false));
        assert!(app.takes(false, Some("JPEG"), false));
        assert!(!app.takes(false, Some("crw"), false));
        assert!(!app.takes(false, Some("jpgx"), false));
    }

    #[test]
    fn send_app_with_a_broken_extension_regex_is_a_problem() {
        let app = SendApp {
            name: "a".into(),
            program: "a".into(),
            extensions: "nef(".into(),
            ..Default::default()
        };
        assert!(app.problem().is_some());
        assert!(!app.takes(false, Some("nef"), false));
    }

    #[test]
    fn send_app_without_extensions_takes_any_file() {
        let app = SendApp::default();
        assert!(app.takes(false, Some("png"), false));
        assert!(app.takes(false, None, false));
    }

    #[test]
    fn send_app_takes_folders_only_when_it_accepts_them() {
        let mut app = SendApp {
            extensions: "jpg".into(),
            ..Default::default()
        };
        assert!(!app.takes(true, None, false));
        app.accepts = Accepts::Folders;
        assert!(app.takes(true, None, false));
        assert!(!app.takes(false, Some("jpg"), false));
        app.accepts = Accepts::Both;
        assert!(app.takes(true, None, false));
        assert!(app.takes(false, Some("jpg"), false));
    }

    #[test]
    fn broken_destinations_are_dropped_one_by_one() {
        let text = r#"
[dicom_send]
ae_title = "lower"
[[dicom_send.destinations]]
name = "ok"
host = "pacs"
port = 104
ae_title = "PACS"
[[dicom_send.destinations]]
name = "bad title"
host = "pacs"
port = 104
ae_title = "pacs"
[[dicom_send.destinations]]
name = "no port"
host = "pacs"
port = 0
ae_title = "PACS"
"#;
        let (s, problems) = Settings::from_toml(text).unwrap();
        assert_eq!(s.dicom_send.ae_title, "VW");
        let names: Vec<_> = s.dicom_send.destinations.iter().map(|d| &d.name).collect();
        assert_eq!(names, ["ok"]);
        assert_eq!(problems.len(), 3);
    }

    #[test]
    fn check_nodes_take_their_values_from_the_settings() {
        let (s, problems) = Settings::from_toml(
            "[check]\nclipping_high = 0.98\npeaking_threshold = 0.3\ncolor_vision = \"protan\"\n",
        )
        .unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert!(matches!(
            s.check.node("clipping"),
            Some(vw_pipeline::nodes::Node::Clipping { high, .. }) if high == 0.98
        ));
        assert!(matches!(
            s.check.node("peaking"),
            Some(vw_pipeline::nodes::Node::Peaking { threshold, .. }) if threshold == 0.3
        ));
        assert!(matches!(
            s.check.node("color_vision"),
            Some(vw_pipeline::nodes::Node::ColorVision {
                deficiency: vw_pipeline::color_vision::Deficiency::Protan
            })
        ));
    }

    #[test]
    fn similar_rules_take_their_values_from_the_settings() {
        let (s, problems) =
            Settings::from_toml("[similar]\nburst_seconds = 0\nsimilar_bits = 4\n").unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            s.similar.rules(),
            vw_compare::pairs::Rules {
                similar_bits: 4,
                burst_seconds: 0
            }
        );
        let (s, problems) = Settings::from_toml("[similar]\nburst_seconds = 600\n").unwrap();
        assert_eq!(s.similar.burst_seconds, 2);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn duplicate_finder_settings_are_read_and_bad_values_fall_back() {
        let (s, problems) = Settings::from_toml(
            "[duplicates]\nignore_names = \"^x$\"\nmin_file_bytes = 0\nfollow_delay_ms = 1000\n",
        )
        .unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(s.duplicates.ignore_names, "^x$");
        assert_eq!(s.duplicates.min_file_bytes, 0);
        assert_eq!(s.duplicates.follow_delay_ms, 1000);
        let (s, problems) =
            Settings::from_toml("[duplicates]\nignore_names = \"(\"\nfollow_delay_ms = 99999\n")
                .unwrap();
        assert_eq!(s.duplicates, DuplicatesSettings::default());
        assert_eq!(problems.len(), 2);
    }

    #[test]
    fn subframe_limits_come_from_the_settings_and_bad_values_fall_back() {
        let (s, problems) = Settings::from_toml(
            "[subframes]\nfwhm_ratio = 1.5\neccentricity = 0.6\nstars_ratio = 0.4\nbackground_sigmas = 5\nblink_fps = 8\n",
        )
        .unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            s.subframes.limits(),
            vw_pipeline::subframes::Limits {
                fwhm_ratio: 1.5,
                eccentricity: 0.6,
                stars_ratio: 0.4,
                background_sigmas: 5.0,
            }
        );
        assert_eq!(s.subframes.blink_fps, 8.0);
        let (s, problems) = Settings::from_toml("[subframes]\nfwhm_ratio = 0.5\n").unwrap();
        assert_eq!(s.subframes.fwhm_ratio, 1.3);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn auto_stretch_key_takes_its_values_from_the_settings() {
        let (s, problems) = Settings::from_toml(
            "[check]\nauto_stretch_background = 0.2\nauto_stretch_shadows = 3.5\nauto_stretch_linked = true\n",
        )
        .unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            s.check.node("auto_stretch"),
            Some(vw_pipeline::nodes::Node::AutoStretch {
                target: 0.2,
                shadows: 3.5,
                linked: true
            })
        );
        let (s, problems) = Settings::from_toml("[check]\nauto_stretch_background = 0\n").unwrap();
        assert_eq!(s.check.auto_stretch_background, 0.25);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn out_of_range_check_values_fall_back_to_the_default() {
        let (s, problems) = Settings::from_toml("[check]\nclipping_high = 2.0\n").unwrap();
        assert_eq!(s.check.clipping_high, 1.0);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn duplicate_dataset_fields_fall_back_to_none() {
        let (s, problems) =
            Settings::from_toml("[dataset]\nfields = [\"a\", \"a\"]\nroots = [\"/x\"]\n").unwrap();
        assert!(s.dataset.fields.is_empty());
        assert_eq!(s.dataset.roots, ["/x"]);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn broken_fullscreen_values_fall_back_one_by_one() {
        let (s, problems) = Settings::from_toml(
            "[fullscreen]\ninterval_secs = -1\npath_color = \"grey\"\nloop_at_end = true\n",
        )
        .unwrap();
        assert_eq!(s.fullscreen.interval_secs, 0.0);
        assert_eq!(s.fullscreen.path_color, "#808080");
        assert!(s.fullscreen.loop_at_end);
        assert_eq!(problems.len(), 2);
    }

    #[test]
    fn path_text_color_carries_the_opacity() {
        let f = Fullscreen {
            path_color: "#ff0000".into(),
            path_opacity: 50,
            ..Fullscreen::default()
        };
        let c = f.path_text_color();
        assert_eq!(c.a(), 128);
        assert_eq!(c.to_srgba_unmultiplied()[0], 255);
    }

    #[test]
    fn broken_toml_is_an_error() {
        assert!(Settings::from_toml("[appearance\n").is_err());
    }

    #[test]
    fn bad_key_names_are_reported_but_rest_loads() {
        let (s, problems) = Settings::from_toml(
            "[appearance]\ncompact = false\n[keys]\nnew_slot = [\"Ctrl+Nope\"]\n",
        )
        .unwrap();
        assert!(!s.appearance.compact);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn broken_value_falls_back_to_its_default_only() {
        let text = "[appearance]\ntheme = \"purple\"\nlanguage = \"ja\"\ncompact = false\n";
        let (s, problems) = Settings::from_toml(text).unwrap();
        assert_eq!(s.appearance.theme, ThemeChoice::System);
        assert_eq!(s.appearance.language, Language::Japanese);
        assert!(!s.appearance.compact);
        assert_eq!(problems.len(), 1);
        assert!(
            problems[0].starts_with("appearance.theme"),
            "{}",
            problems[0]
        );
    }

    #[test]
    fn wrong_type_falls_back_to_default() {
        let (s, problems) = Settings::from_toml("[appearance]\ncompact = \"yes\"\n").unwrap();
        assert!(s.appearance.compact);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn out_of_range_scale_falls_back_to_default() {
        let (s, problems) = Settings::from_toml("[appearance]\nui_scale = 9.0\n").unwrap();
        assert_eq!(s.appearance.ui_scale, 1.0);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn integer_scale_is_accepted() {
        let (s, problems) = Settings::from_toml("[appearance]\nui_scale = 2\n").unwrap();
        assert_eq!(s.appearance.ui_scale, 2.0);
        assert!(problems.is_empty());
    }

    #[test]
    fn malformed_background_falls_back_to_theme_default() {
        let (s, problems) = Settings::from_toml("[viewer]\nbackground = \"#12\"\n").unwrap();
        assert_eq!(s.viewer.background, "");
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn image_size_limit_is_4gib_by_default_and_rejects_tiny_values() {
        let (s, _) = Settings::from_toml("").unwrap();
        assert_eq!(s.viewer.image_size_limit_bytes(), 4 << 30);
        let (s, problems) = Settings::from_toml("[viewer]\nimage_size_limit_mb = 1\n").unwrap();
        assert_eq!(s.viewer.image_size_limit_mb, 4096);
        assert!(
            problems.iter().any(|p| p.contains("image_size_limit_mb")),
            "{problems:?}"
        );
    }

    #[test]
    fn full_image_memory_limit_is_256mb_by_default() {
        let (s, _) = Settings::from_toml("").unwrap();
        assert_eq!(s.viewer.full_image_limit_mb, 256);
        assert_eq!(s.viewer.full_image_limit_bytes(), 256 << 20);
    }

    #[test]
    fn slots_are_laid_out_automatically_by_default() {
        let (s, _) = Settings::from_toml("").unwrap();
        assert_eq!(s.viewer.layout, SlotLayout::Auto);
    }

    #[test]
    fn layout_is_written_as_cols_x_rows() {
        let (s, problems) =
            Settings::from_toml("[viewer]\nlayout = \"2x2\"\ncustom_layout = \"4x1\"\n").unwrap();
        assert!(problems.is_empty());
        assert_eq!(s.viewer.layout, SlotLayout::grid(2, 2));
        assert_eq!(s.viewer.custom_layout, SlotLayout::grid(4, 1));
    }

    #[test]
    fn auto_layout_max_is_read_as_cols_x_rows_and_rejects_auto() {
        let (s, _) = Settings::from_toml("[viewer]\nauto_layout_max = \"4x3\"\n").unwrap();
        assert_eq!(s.viewer.auto_layout_max, SlotLayout::grid(4, 3));
        let (s, problems) = Settings::from_toml("[viewer]\nauto_layout_max = \"auto\"\n").unwrap();
        assert_eq!(s.viewer.auto_layout_max, SlotLayout::grid(6, 6));
        assert!(!problems.is_empty());
    }

    #[test]
    fn broken_layout_falls_back_to_default_with_a_problem() {
        let (s, problems) =
            Settings::from_toml("[viewer]\nlayout = \"0x3\"\ncustom_layout = \"auto\"\n").unwrap();
        assert_eq!(s.viewer.layout, SlotLayout::Auto);
        assert_eq!(s.viewer.custom_layout, SlotLayout::grid(6, 6));
        assert_eq!(problems.len(), 2, "{problems:?}");
    }

    #[test]
    fn magnifies_with_nearest_and_minifies_linearly_by_default() {
        let (s, _) = Settings::from_toml("").unwrap();
        assert_eq!(s.viewer.magnify_filter, ScaleFilter::Nearest);
        assert_eq!(s.viewer.minify_filter, ScaleFilter::Linear);
    }

    #[test]
    fn unknown_scale_filter_falls_back_to_default_with_a_problem() {
        let (s, problems) = Settings::from_toml(
            "[viewer]\nmagnify_filter = \"lanczos\"\nminify_filter = \"nearest\"\n",
        )
        .unwrap();
        assert_eq!(s.viewer.magnify_filter, ScaleFilter::Nearest);
        assert_eq!(s.viewer.minify_filter, ScaleFilter::Nearest);
        assert_eq!(problems.len(), 1, "{problems:?}");
    }

    #[test]
    fn page_wheel_defaults_to_one_page_and_reads_slots_and_half_pages() {
        let (s, _) = Settings::from_toml("").unwrap();
        assert_eq!(s.viewer.page_wheel, WheelScroll::Page);
        for (text, unit) in [
            ("slot", WheelScroll::Slot),
            ("half_page", WheelScroll::HalfPage),
        ] {
            let (s, _) =
                Settings::from_toml(&format!("[viewer]\npage_wheel = \"{text}\"\n")).unwrap();
            assert_eq!(s.viewer.page_wheel, unit);
        }
        let (s, problems) = Settings::from_toml("[viewer]\npage_wheel = \"row\"\n").unwrap();
        assert_eq!(s.viewer.page_wheel, WheelScroll::Page);
        assert_eq!(problems.len(), 1, "{problems:?}");
    }

    #[test]
    fn slideshow_starts_at_30_fps_looping() {
        let (s, _) = Settings::from_toml("").unwrap();
        assert_eq!(s.viewer.slideshow_fps, 30.0);
        assert_eq!(s.viewer.slideshow_end, EndMode::Loop);
    }

    #[test]
    fn dropped_frames_are_counted_over_the_last_5_seconds_by_default() {
        let (s, _) = Settings::from_toml("").unwrap();
        assert_eq!(s.viewer.slideshow_drop_window_secs, 5);
    }

    #[test]
    fn out_of_range_drop_window_falls_back_to_default() {
        let (s, problems) =
            Settings::from_toml("[viewer]\nslideshow_drop_window_secs = 0\n").unwrap();
        assert_eq!(s.viewer.slideshow_drop_window_secs, 5);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn out_of_range_fps_falls_back_to_default() {
        let (s, problems) = Settings::from_toml("[viewer]\nslideshow_fps = 500.0\n").unwrap();
        assert_eq!(s.viewer.slideshow_fps, 30.0);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn folders_load_one_image_per_slot_and_alt_switches_by_default() {
        let (s, _) = Settings::from_toml("").unwrap();
        assert_eq!(s.tree.load_into, LoadInto::Images);
        assert_eq!(s.tree.other_load_modifier, LoadModifier::Alt);
    }

    #[test]
    fn too_small_memory_limit_falls_back_to_default() {
        let (s, problems) = Settings::from_toml("[viewer]\nfull_image_limit_mb = 10\n").unwrap();
        assert_eq!(s.viewer.full_image_limit_mb, 256);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn tree_click_expands_the_folder_unless_turned_off() {
        assert!(Settings::default().tree.click_expands);
        let (s, problems) = Settings::from_toml("[tree]\nclick_expands = false\n").unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert!(!s.tree.click_expands);
    }

    #[test]
    fn tree_is_sorted_by_name_from_z_to_a_by_default() {
        let (s, _) = Settings::from_toml("").unwrap();
        assert_eq!(s.tree.sort, SortKey::NameNatural);
        assert!(s.tree.sort_descending);
    }

    #[test]
    fn tree_sort_reads_key_and_direction() {
        let (s, problems) =
            Settings::from_toml("[tree]\nsort = \"name_string\"\nsort_descending = false\n")
                .unwrap();
        assert_eq!(s.tree.sort, SortKey::NameString);
        assert!(!s.tree.sort_descending);
        assert!(problems.is_empty());
    }

    #[test]
    fn file_order_follows_the_tree_order_when_not_written() {
        let (s, _) =
            Settings::from_toml("[tree]\nsort = \"modified\"\nsort_descending = false\n").unwrap();
        assert_eq!(s.file_sort.key, FileKey::Modified);
        assert!(!s.file_sort.descending);
    }

    #[test]
    fn file_order_is_read_apart_from_the_tree_and_per_type() {
        let text = "[tree]\nsort = \"modified\"\n\
                    [file_sort]\nkey = \"date\"\ndescending = false\nmix = \"by_kind\"\n\
                    [file_sort.fits]\nkey = \"size\"\ndescending = true\n";
        let (s, problems) = Settings::from_toml(text).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(s.tree.sort, SortKey::Modified);
        assert_eq!(s.file_sort.key, FileKey::Date);
        assert_eq!(s.file_sort.mix, crate::file_order::Mix::ByKind);
        assert_eq!(s.file_sort.fits.key, FileKey::Size);
        assert!(s.file_sort.fits.descending);
        assert_eq!(s.file_sort.photo, FileOrder::default().photo);
    }

    #[test]
    fn file_order_survives_writing_and_reading_back() {
        let mut s = Settings::default();
        s.file_sort.mix = crate::file_order::Mix::ByKind;
        s.file_sort.other.key = FileKey::Size;
        let (back, problems) = Settings::from_toml(&s.to_toml()).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(back.file_sort, s.file_sort);
    }

    #[test]
    fn wall_bar_reads_its_parts_and_skips_unknown_ones() {
        let text = "[wall_bar]\nshow = false\nleft = [\"layout\", \"nope\"]\nright = [\"play\", \"pages\"]\n";
        let (s, problems) = Settings::from_toml(text).unwrap();
        assert!(!s.wall_bar.show);
        assert_eq!(s.wall_bar.left, [WallPart::Layout]);
        assert_eq!(s.wall_bar.right, [WallPart::Play, WallPart::Pages]);
        assert_eq!(problems.len(), 1, "{problems:?}");
    }

    #[test]
    fn wall_bar_part_placed_twice_is_kept_once() {
        let text = "[wall_bar]\nleft = [\"sort\"]\nright = [\"sort\"]\n";
        let (s, problems) = Settings::from_toml(text).unwrap();
        assert_eq!(s.wall_bar.left, [WallPart::Sort]);
        assert!(s.wall_bar.right.is_empty());
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn wall_bar_survives_writing_and_reading_back() {
        let mut s = Settings::default();
        s.wall_bar.remove(WallPart::Pages);
        let (back, problems) = Settings::from_toml(&s.to_toml()).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(back.wall_bar, s.wall_bar);
    }

    #[test]
    fn unknown_tree_sort_falls_back_to_default() {
        let (s, problems) = Settings::from_toml("[tree]\nsort = \"size\"\n").unwrap();
        assert_eq!(s.tree.sort, SortKey::NameNatural);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn folder_loads_do_not_stop_to_confirm_by_default() {
        let (s, _) = Settings::from_toml("").unwrap();
        assert!(!s.tree.confirm_every);
        assert_eq!(s.tree.confirm_chunk, 500);
    }

    #[test]
    fn settings_of_the_removed_tree_modes_are_ignored_silently() {
        let text = "[tree]\nmode = \"auto_load\"\nfolder_action = \"immediate\"\n\
                    double_click_ms = 5\non_load_other_folder = \"append\"\nconfirm_chunk = 100\n";
        let (s, problems) = Settings::from_toml(text).unwrap();
        assert_eq!(s.tree.confirm_chunk, 100);
        assert!(problems.is_empty());
    }

    #[test]
    fn out_of_range_chunk_falls_back_to_default() {
        let text = "[tree]\nconfirm_chunk = 0\n";
        let (s, problems) = Settings::from_toml(text).unwrap();
        assert_eq!(s.tree.confirm_chunk, 500);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn header_click_selects_and_toggles_by_default() {
        let (s, _) = Settings::from_toml("").unwrap();
        assert_eq!(s.behavior.header_click, HeaderClick::SelectAndToggle);
    }

    #[test]
    fn duplicate_tag_names_fall_back_to_the_default_list() {
        let (s, problems) = Settings::from_toml("[labels]\ntags = [\"cat\", \"cat\"]\n").unwrap();
        assert!(s.labels.tags.is_empty());
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn hdf_opens_hdf5_and_hdf4_extensions_by_default_and_a_broken_pattern_falls_back() {
        let d = Settings::default();
        assert_eq!(d.netcdf.hdf_extensions, "^(h5|hdf5|he5|hdf|hdf4|h4|he2)$");
        let text = "[netcdf]\nhdf_extensions = \"(\"\n";
        let (s, problems) = Settings::from_toml(text).unwrap();
        assert_eq!(s.netcdf.hdf_extensions, d.netcdf.hdf_extensions);
        assert!(problems[0].starts_with("netcdf.hdf_extensions:"));
        let (s, _) = Settings::from_toml("[netcdf]\nhdf_extensions = \"^hdf$\"\n").unwrap();
        assert!(
            s.netcdf
                .hdf_extensions()
                .matches(std::path::Path::new("a.HDF"))
        );
    }

    #[test]
    fn dicom_probes_files_without_extension_or_with_digits_dcm_dicom_or_ima_by_default() {
        assert_eq!(
            Settings::default().dicom.probe_extensions,
            "^(|[0-9]+|dcm|dicom|ima)$"
        );
    }

    #[test]
    fn invalid_dicom_extension_pattern_falls_back_to_the_default() {
        let (s, problems) = Settings::from_toml("[dicom]\nprobe_extensions = \"(\"\n").unwrap();
        assert_eq!(s.dicom, Dicom::default());
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn auto_reload_is_on_unless_turned_off() {
        assert!(Settings::default().behavior.auto_reload);
        let (s, _) = Settings::from_toml("[behavior]\nauto_reload = false\n").unwrap();
        assert!(!s.behavior.auto_reload);
    }

    #[test]
    fn archives_are_extracted_in_the_os_temp_folder_unless_a_folder_is_set() {
        assert_eq!(Settings::default().behavior.archive_parent(), None);
        let dir = if cfg!(windows) { r"D:\work" } else { "/work" };
        let (s, problems) =
            Settings::from_toml(&format!("[behavior]\narchive_dir = '{dir}'\n")).unwrap();
        assert_eq!(s.behavior.archive_parent(), Some(PathBuf::from(dir)));
        assert!(problems.is_empty());
    }

    #[test]
    fn archives_up_to_20gb_are_extracted_without_asking_by_default() {
        let s = Settings::default();
        assert_eq!(s.behavior.archive_size_limit_bytes(), 20 << 30);
        let (s, problems) = Settings::from_toml("[behavior]\narchive_size_limit_gb = 0\n").unwrap();
        assert_eq!(s.behavior.archive_size_limit_gb, 20);
        assert!(
            problems.iter().any(|p| p.contains("archive_size_limit_gb")),
            "{problems:?}"
        );
    }

    #[test]
    fn a_relative_archive_folder_falls_back_to_the_os_temp_folder() {
        let (s, problems) = Settings::from_toml("[behavior]\narchive_dir = \"work\"\n").unwrap();
        assert_eq!(s.behavior.archive_parent(), None);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn header_click_can_select_only() {
        let (s, problems) = Settings::from_toml("[behavior]\nheader_click = \"select\"\n").unwrap();
        assert_eq!(s.behavior.header_click, HeaderClick::Select);
        assert!(problems.is_empty());
    }

    #[test]
    fn unknown_header_click_falls_back_to_the_default() {
        let (s, problems) = Settings::from_toml("[behavior]\nheader_click = \"toggle\"\n").unwrap();
        assert_eq!(s.behavior.header_click, HeaderClick::SelectAndToggle);
        assert_eq!(problems.len(), 1);
    }

    #[test]
    fn metadata_path_shows_the_full_path_unless_set_to_the_name() {
        let (s, _) = Settings::from_toml("").unwrap();
        assert_eq!(s.metadata.path, PathDisplay::Full);
        let (s, problems) = Settings::from_toml("[metadata]\npath = \"name\"\n").unwrap();
        assert_eq!(s.metadata.path, PathDisplay::Name);
        assert!(problems.is_empty());
    }

    #[test]
    fn section_that_is_not_a_table_falls_back_entirely() {
        let (s, problems) = Settings::from_toml("appearance = 3\nkeys = 1\n").unwrap();
        assert_eq!(s, Settings::default());
        assert_eq!(problems.len(), 2);
    }

    #[test]
    fn hex_colors_parse_with_or_without_hash() {
        assert_eq!(
            parse_hex_color("#102030"),
            Some(Color32::from_rgb(0x10, 0x20, 0x30))
        );
        assert_eq!(
            parse_hex_color(" a0B0c0 "),
            Some(Color32::from_rgb(0xa0, 0xb0, 0xc0))
        );
    }

    #[test]
    fn malformed_hex_colors_are_rejected() {
        for s in ["", "#12345", "#1234567", "#12345g", "#ｱｲｳｴｵｶ"] {
            assert_eq!(parse_hex_color(s), None, "{s}");
        }
    }

    #[test]
    fn ui_scale_is_kept_in_a_usable_range() {
        let mut a = Appearance::default();
        for (given, used) in [(0.1, 0.75), (1.5, 1.5), (9.0, 2.0), (f32::NAN, 1.0)] {
            a.ui_scale = given;
            assert_eq!(a.clamped_scale(), used);
        }
    }

    #[test]
    fn missing_file_starts_with_defaults_and_creates_nothing() {
        let dir = TempDir::new();
        let path = dir.path().join("vw").join("settings.toml");
        let (store, notes) = SettingsStore::open(Some(path.clone()));
        assert_eq!(store.settings, Settings::default());
        assert!(notes.is_empty());
        assert!(!path.exists());
    }

    #[test]
    fn saved_settings_are_loaded_next_time() {
        let dir = TempDir::new();
        let path = dir.path().join("vw").join("settings.toml");
        let (mut store, _) = SettingsStore::open(Some(path.clone()));
        store.settings.appearance.theme = ThemeChoice::Dark;
        store.save().unwrap();
        let (again, notes) = SettingsStore::open(Some(path));
        assert_eq!(again.settings.appearance.theme, ThemeChoice::Dark);
        assert!(notes.is_empty());
    }

    #[test]
    fn broken_file_falls_back_to_defaults_with_a_note() {
        let dir = TempDir::new();
        let path = dir.path().join("settings.toml");
        std::fs::write(&path, "not = [valid").unwrap();
        let (store, notes) = SettingsStore::open(Some(path));
        assert_eq!(store.settings, Settings::default());
        assert_eq!(notes.len(), 1);
    }

    #[test]
    fn overwriting_a_broken_file_keeps_the_original_as_backup() {
        let dir = TempDir::new();
        let path = dir.path().join("settings.toml");
        std::fs::write(&path, "[appearance]\ntheme = \"purple\"\n").unwrap();
        let (mut store, notes) = SettingsStore::open(Some(path));
        assert_eq!(notes.len(), 1);
        let backup = store.save().unwrap().expect("backup made");
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            "[appearance]\ntheme = \"purple\"\n"
        );
        assert_eq!(store.save().unwrap(), None, "only the first save backs up");
    }

    #[test]
    fn saving_a_healthy_file_makes_no_backup() {
        let dir = TempDir::new();
        let path = dir.path().join("settings.toml");
        let (mut store, _) = SettingsStore::open(Some(path));
        assert_eq!(store.save().unwrap(), None);
        assert_eq!(store.save().unwrap(), None);
        assert!(!dir.path().join("settings.toml.bak").exists());
    }

    #[test]
    fn own_save_is_not_reported_as_external_change() {
        let dir = TempDir::new();
        let path = dir.path().join("settings.toml");
        let (mut store, _) = SettingsStore::open(Some(path));
        store.save().unwrap();
        store.poll_now();
        assert!(store.reload_if_changed().is_none());
    }

    #[test]
    fn external_edit_is_picked_up() {
        let dir = TempDir::new();
        let path = dir.path().join("settings.toml");
        let (mut store, _) = SettingsStore::open(Some(path.clone()));
        store.save().unwrap();
        // 更新時刻の分解能が粗いファイルシステムでも差が出るよう、時刻を明示して進める。
        std::fs::write(&path, "[appearance]\ntheme = \"light\"\n").unwrap();
        let later = SystemTime::now() + Duration::from_secs(5);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(later)
            .unwrap();
        store.poll_now();
        assert!(matches!(store.reload_if_changed(), Some(Ok(_))));
        assert_eq!(store.settings.appearance.theme, ThemeChoice::Light);
    }

    #[test]
    fn broken_external_edit_keeps_current_settings() {
        let dir = TempDir::new();
        let path = dir.path().join("settings.toml");
        let (mut store, _) = SettingsStore::open(Some(path.clone()));
        store.settings.appearance.theme = ThemeChoice::Dark;
        store.save().unwrap();
        std::fs::write(&path, "[appearance").unwrap();
        let later = SystemTime::now() + Duration::from_secs(5);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(later)
            .unwrap();
        store.poll_now();
        assert!(matches!(store.reload_if_changed(), Some(Err(_))));
        assert_eq!(store.settings.appearance.theme, ThemeChoice::Dark);
    }

    #[test]
    fn saving_without_a_settings_directory_fails_cleanly() {
        let (mut store, _) = SettingsStore::open(None);
        assert!(store.save().is_err());
    }
}

#[cfg(test)]
mod quality_tests {
    use super::*;

    #[test]
    fn quality_thresholds_are_read_per_metric_and_bad_ones_fall_back() {
        let text =
            "[quality]\npsnr = { good = 40, caution = 30 }\nssim = { good = 0.5, caution = 0.9 }\n";
        let (s, problems) = Settings::from_toml(text).unwrap();
        assert_eq!(
            s.quality.psnr,
            Thresholds {
                good: 40.0,
                caution: 30.0
            }
        );
        assert_eq!(s.quality.ssim, Metric::Ssim.default_thresholds());
        assert_eq!(problems.len(), 1);
        assert!(problems[0].starts_with("quality.ssim:"), "{}", problems[0]);
    }
}

#[cfg(test)]
mod fits_tests {
    use super::*;

    #[test]
    fn fits_settings_become_decoder_options() {
        let text =
            "[fits]\nstretch = \"zscale\"\ncurve = \"asinh\"\nflip_rows = true\ndemosaic = false\n";
        let (s, problems) = Settings::from_toml(text).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        let o = s.fits.options();
        assert_eq!(o.stretch, vw_fits::Stretch::ZScale);
        assert_eq!(o.curve, vw_core::Curve::Asinh);
        assert!(o.flip_rows && !o.demosaic);
    }

    #[test]
    fn netcdf_settings_become_decoder_options() {
        let text =
            "[netcdf]\nstretch = \"symmetric\"\nnorth_up = false\nmissing_color = \"#808080\"\n";
        let (s, problems) = Settings::from_toml(text).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        let o = s.netcdf.options();
        assert_eq!(o.stretch, vw_fits::Stretch::Symmetric);
        assert!(!o.north_up);
        // 灰色は色の表で塗り替えられないよう、青を 1 足す。
        assert_eq!(o.missing, Some([128, 128, 129]));
    }

    #[test]
    fn netcdf_defaults_match_the_decoder_defaults() {
        assert_eq!(Netcdf::default().options(), vw_netcdf::Options::default());
    }

    #[test]
    fn netcdf_percentiles_in_the_wrong_order_fall_back() {
        let text = "[netcdf]\nlow_percent = 90.0\nhigh_percent = 10.0\n";
        let (s, problems) = Settings::from_toml(text).unwrap();
        assert_eq!(s.netcdf.low_percent, Netcdf::default().low_percent);
        assert!(
            problems[0].starts_with("netcdf.high_percent:"),
            "{problems:?}"
        );
    }

    #[test]
    fn frame_colors_are_read_and_bad_ones_fall_back() {
        let text = "[sky]\ncertain_color = \"#102030\"\napproximate_color = \"red\"\n\
                    [ai]\nface_known_color = \"#00ff00\"\n";
        let (s, problems) = Settings::from_toml(text).unwrap();
        assert_eq!(s.sky.certain(), Color32::from_rgb(0x10, 0x20, 0x30));
        assert_eq!(
            s.sky.approximate_color,
            SkySettings::default().approximate_color
        );
        assert_eq!(s.ai.face_known(), Color32::from_rgb(0, 255, 0));
        assert_eq!(s.ai.face_unknown_color, Ai::default().face_unknown_color);
        assert_eq!(problems.len(), 1);
        assert!(
            problems[0].starts_with("sky.approximate_color:"),
            "{}",
            problems[0]
        );
    }

    #[test]
    fn sky_chart_is_on_by_default() {
        assert!(Settings::default().sky.enabled);
    }

    #[test]
    fn calibration_defaults_follow_the_usual_practice() {
        let o = Settings::default().fits.calibration.options();
        assert!(o.apply && o.search_nearby && o.use_dark && o.use_flat && o.use_bias);
        assert_eq!(o.dark_scaling, vw_fits::calibration::DarkScaling::None);
        assert_eq!(
            o.flat_normalize,
            vw_fits::calibration::FlatNormalize::Median
        );
        assert_eq!(o.exposure_tolerance_secs, 0.5);
        assert_eq!(o.temperature_tolerance, 2.0);
        assert!(!o.equalize_cfa);
        assert_eq!(o.synthetic_bias, None);
    }

    #[test]
    fn calibration_settings_are_read_from_their_own_table() {
        let text = "[fits.calibration]\napply = \"off\"\nlibrary = [\"/masters\"]\n\
                    dark_scaling = \"exposure\"\nflat_match = \"filter_and_night\"\n\
                    flat_normalize = \"mean\"\nsynthetic_bias = \"2048\"\n";
        let (s, problems) = Settings::from_toml(text).unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        let o = s.fits.calibration.options();
        assert!(!o.apply);
        assert_eq!(o.library, vec![PathBuf::from("/masters")]);
        assert_eq!(o.dark_scaling, vw_fits::calibration::DarkScaling::Exposure);
        assert_eq!(
            o.flat_match,
            vw_fits::calibration::FlatMatch::FilterAndNight
        );
        assert_eq!(o.flat_normalize, vw_fits::calibration::FlatNormalize::Mean);
        assert_eq!(o.synthetic_bias, Some(2048.0));
        let again = Settings::from_toml(&s.to_toml()).unwrap().0;
        assert_eq!(again.fits.calibration, s.fits.calibration);
    }

    #[test]
    fn a_constant_bias_that_is_not_a_number_falls_back_to_none() {
        let text = "[fits.calibration]\nsynthetic_bias = \"about 2000\"\n\
                    temperature_tolerance = -1.0\n";
        let (s, problems) = Settings::from_toml(text).unwrap();
        assert_eq!(s.fits.calibration, FitsCalibration::default());
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems.iter().all(|p| p.starts_with("fits.calibration.")));
    }

    #[test]
    fn black_percentile_above_white_resets_both() {
        let text = "[fits]\nlow_percent = 90.0\nhigh_percent = 10.0\n";
        let (s, problems) = Settings::from_toml(text).unwrap();
        assert_eq!(s.fits, Fits::default());
        assert_eq!(problems.len(), 1);
        assert!(
            problems[0].starts_with("fits.high_percent:"),
            "{}",
            problems[0]
        );
    }

    #[test]
    fn the_first_language_follows_the_locale_name() {
        for name in ["ja_JP.UTF-8", "ja-JP", "ja", "JA_jp"] {
            assert_eq!(Language::of_locale(name), Language::Japanese, "{name}");
        }
        for name in ["en_US.UTF-8", "C", "POSIX", "", "jav_ID"] {
            assert_eq!(Language::of_locale(name), Language::English, "{name}");
        }
    }

    #[test]
    fn a_settings_file_keeps_its_language_whatever_the_os_says() {
        let dir = crate::test_util::TempDir::new();
        let path = dir.path().join("settings.toml");
        std::fs::write(&path, "[appearance]\nlanguage = \"en\"\n").unwrap();
        let (store, _) = SettingsStore::open(Some(path));
        assert_eq!(store.settings.appearance.language, Language::English);
    }
}
