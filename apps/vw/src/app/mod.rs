//! アプリ本体。ツール列と 4 つのフィールド（フォルダツリー・メタデータ・画像・ログ）の配置、
//! 設定画面への切り替え、ホットキーの実行、スロットの管理、読み込み結果の受け取りを行う。
//!
//! egui は即時モード GUI で、毎フレーム `ui()` が呼ばれて画面全体を組み立て直す。
//! 状態はすべて [`VwApp`] が持ち、ウィジェット側には持たせない。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, TextureOptions, vec2};
use egui_phosphor::regular as icon;
use vw_core::{ColorModel, Registry};

use crate::archive::{self, Archives};
use crate::autoload::FolderLoad;
use crate::copy::{Focus, MetaSelection};
use crate::discard::{self, TrashJob};
use crate::export::{CopyJob, Filter, ListFormat};
use crate::frames;
use crate::i18n::{tr, tr1};
use crate::keymap::{Action, KeyCombo, Scope};
use crate::labels::{Flag, LabelStore};
use crate::loader::{Job, Loader};
use crate::log::{self, Log, LogFile};
use crate::series::SeriesIndex;
use crate::settings::{BaseTool, Language, LoadInto, LogStyle, SettingsStore, parse_hex_color};
use crate::settings_ui::SettingsUi;
use crate::slideshow::{Clock, EndMode, Playback};
use crate::state::{self, AppState, Placement, WindowState};
use crate::theme;
use crate::transfer::Transfer;
use crate::tree::{FolderTree, TreeAction};
use crate::viewer::{Content, KEY_ZOOM_FACTOR, Slot};
use crate::watch::FolderWatcher;
use context_menu::{Availability, Where};

mod activity;
mod ai_tagging;
mod ai_tidy;
mod clipboard;
mod compare_dialog;
mod compose_dialog;
pub(crate) mod context_menu;
mod dataset_dialogs;
pub(crate) mod display_ui;
mod docking;
mod export_dialog;
mod filter_hide;
mod folders;
mod labeling;
mod line_profile_pane;
mod log_pane;
mod map_consent;
mod memory_hint;
mod menu;
mod metadata_pane;
mod moments_dialog;
mod open_folder;
mod people_graph_ui;
mod people_ui;
mod persist;
mod playback;
mod point_spectrum_pane;
mod positions;
mod qr_reading;
mod roi_graph_pane;
mod screens;
mod send;
mod similar;
mod slots;
mod tag_name;
mod transfers;
mod undo;
mod wall;

/// 左端のツール列のツール。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Browse,
    Pan,
    Zoom,
    PixelProbe,
    Roi,
    Measure,
}

impl Tool {
    const ALL: [Tool; 6] = [
        Tool::Browse,
        Tool::Pan,
        Tool::Zoom,
        Tool::PixelProbe,
        Tool::Roi,
        Tool::Measure,
    ];

    fn icon(self) -> &'static str {
        match self {
            Tool::Browse => icon::CURSOR,
            Tool::Pan => icon::HAND_GRABBING,
            Tool::Zoom => icon::MAGNIFYING_GLASS_PLUS,
            Tool::PixelProbe => icon::EYEDROPPER,
            Tool::Roi => icon::SELECTION,
            Tool::Measure => icon::RULER,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Tool::Browse => "Select",
            Tool::Pan => "Hand",
            Tool::Zoom => "Zoom",
            Tool::PixelProbe => "Pixel probe",
            Tool::Roi => "ROI",
            Tool::Measure => "Measure",
        }
    }

    /// スロットの本体でのマウス操作の意味。
    fn in_slot(self) -> crate::viewer::Tool {
        use crate::viewer::Tool as T;
        match self {
            Tool::Browse => T::Select,
            Tool::Measure => T::Measure,
            Tool::Pan => T::Hand,
            Tool::Zoom => T::Zoom,
            Tool::PixelProbe => T::Probe,
            Tool::Roi => T::Roi,
        }
    }

    /// キーで切り替えられるツールの操作。
    fn action(self) -> Option<Action> {
        match self {
            Tool::PixelProbe => Some(Action::TogglePixelProbe),
            Tool::Roi => Some(Action::ToggleRoi),
            Tool::Pan => Some(Action::ToggleHandTool),
            Tool::Zoom => Some(Action::ToggleZoomTool),
            Tool::Measure => Some(Action::ToggleMeasureTool),
            _ => None,
        }
    }

    /// ツールの説明に添える使い方。
    fn hint(self) -> Option<&'static str> {
        match self {
            Tool::Roi => Some("Drag to draw the target ROI, Shift+drag for the background ROI"),
            Tool::Measure => {
                Some("Drag to draw a line and graph the values along it, Shift+drag for 45° steps")
            }
            Tool::Browse => Some("Drag an image to a folder to move it, Ctrl+drag to copy it"),
            Tool::Pan => Some("Drag an image to move the view"),
            Tool::Zoom => Some("Drag up or down to zoom, click to zoom in, Alt+click to zoom out"),
            _ => None,
        }
    }
}

/// ツール列のボタン 1 つの大きさ（正方形の一辺）。
const TOOL_BUTTON: f32 = 26.0;
/// ツール列の左右の余白。
const TOOL_PADDING: i8 = 1;

/// パスワードを尋ねている暗号化されたアーカイブ。
struct PasswordPrompt {
    zip: PathBuf,
    input: String,
    /// 前に入力されたパスワードが違った。
    wrong: bool,
    /// 入力欄にフォーカスを移した。
    focused: bool,
}

/// 展開すると大きさの上限を超えるので、展開するか尋ねているアーカイブ。
struct LargeArchivePrompt {
    zip: PathBuf,
    /// 展開後の大きさ。tar 系のように書いてないものは `None`。
    size: Option<u64>,
    limit: u64,
    /// 暗号化されていれば、入力されたパスワード。展開し直すときに使う。
    password: Option<String>,
}

pub struct VwApp {
    loader: Loader,
    tree: FolderTree,
    /// レジストリに渡した、DICOM か調べる拡張子の式。変わったときだけフォルダを読み直すため。
    probe_extensions: String,
    /// 天体の画像のプラグインと共有する表示の決め方。変わったら表示中の FITS を読み直す。
    fits: vw_fits::SharedOptions,
    /// 天体の画像のプラグインと共有する校正の決め方と、「校正なし」にした画像。
    calibration: vw_fits::Calibration,
    /// 地球の格子のデータのプラグインと共有する表示の決め方。変わったら表示中の NetCDF を読み直す。
    netcdf: vw_netcdf::SharedOptions,
    /// NetCDF のファイルごとに選んだ変数（プラグインと共有）。
    netcdf_choices: vw_netcdf::Choices,
    /// ファイルごとに選んだ FITS の HDU（FITS のプラグインと共有する）。
    fits_choices: vw_fits::Choices,
    /// ファイルごとに選んだ ASDF の配列（ASDF のプラグインと共有する）。
    asdf_choices: vw_asdf::Choices,
    /// HDF として開く拡張子（プラグインと共有）と、その式。変わったときだけフォルダを読み直すため。
    hdf_extensions: vw_netcdf::HdfExtensions,
    hdf_pattern: String,
    /// 校正の結果をログに出したフォルダ。同じフォルダのライトを次々に見ても 1 回だけ出す。
    calibration_logged: HashSet<PathBuf>,
    /// 最後に見た、裏で作ったマスターの数（[`vw_fits::Calibration::generation`]）。
    calibration_generation: u64,
    /// 当てていない表示の指定（[`vw_dicom::NOT_APPLIED`]）をログに書いたファイル。フレームを送るたびに書かないため。
    not_applied_logged: HashSet<PathBuf>,
    /// いまのテクスチャの拡大・縮小の設定。設定が変わったら読み込み済みのテクスチャにも当てる。
    texture_options: TextureOptions,
    /// 色の表の段の、種類ごとの既定（設定 `[pipeline]` から作る）。変わったら灰色の画像を読み直す。
    color_rules: Arc<crate::colormap::Rules>,
    color_settings: crate::settings::PipelineSettings,
    /// スロットに色の表のゲージを出す（左の列のボタンとキーで切り替える）。
    show_gauge: bool,
    /// 画像フィールドの枠。常に 1 つ以上ある。
    slots: Vec<Slot>,
    /// 操作対象のスロットの添字。メタデータ表示とツリーのクリックはこのスロットに対して働く。
    active: usize,
    /// スロット番号と読み込み要求番号の両方に使う連番。
    next_id: u64,
    /// フォルダ・画像・メタデータ・ログの並びと表示・非表示。描く間だけ取り出すので `Option`。
    dock: Option<vw_dock::Dock>,
    /// 描く前に欄へ出した道具。描いている間に開いた道具（スロットの「編集」など）は、まだ欄に
    /// 出ていないので、描き終えた後の後始末で閉じられたとみなさないため。
    synced_tools: Vec<&'static str>,
    tool: Tool,
    /// 画素値の確認や ROI のツールを止めたときに戻るツール（矢印か手のひら）。
    base_tool: Tool,
    settings: SettingsStore,
    settings_ui: SettingsUi,
    /// 他の機器への送信（数えている・確かめている・送っている）。一度に 1 つだけ。
    send_job: Option<crate::dicom_send::Job>,
    /// たくさん起動する前に確かめている、アプリへの送り。
    launch_question: Option<crate::send_app::Launch>,
    /// OS の関連付けから作った送り先のアプリ（設定で一覧をまだ決めていないときに使う）。
    associated_apps: Option<Vec<crate::settings::SendApp>>,
    associated_rx: Option<std::sync::mpsc::Receiver<Vec<crate::settings::SendApp>>>,
    /// 画素の変換の図のウインドウ。
    pipeline: crate::pipeline_view::PipelineView,
    histogram: crate::histogram_view::HistogramView,
    zoom_map: crate::zoom_map::ZoomMap,
    line_profile: line_profile_pane::LineProfilePane,
    roi_graph: roi_graph_pane::RoiGraphPane,
    point_spectrum: point_spectrum_pane::PointSpectrumPane,
    map: crate::map_window::MapWindow,
    sky: crate::sky_window::SkyWindow,
    subframes: crate::subframes_window::SubframesWindow,
    stitch: crate::stitch_window::StitchWindow,
    duplicates: crate::duplicates_window::DuplicatesWindow,
    compare: crate::compare::CompareWindow,
    compare_dialog: Option<compare_dialog::CompareDialog>,
    similar: similar::Similar,
    /// ページの帯の上で回した、まだ 1 目盛りに満たないホイールの回転量。
    page_wheel: f32,
    /// ページの数字をドラッグしているときの、押した時のページと横に動かした量。
    page_drag: Option<(usize, f32)>,
    /// 画面に出している最初のスロット。ホイールで 1 枚や半ページずつ送ったときの位置を覚える。
    slot_first: usize,
    /// モニタごとの深い画像の描き方と、システム情報・表示の階調テスト。
    display: display_ui::DisplayState,
    /// 地名の表。地図を使う設定で、ダウンロードしてあれば裏で読み込む。
    place_names: Option<std::sync::Arc<crate::geonames::Gazetteer>>,
    place_names_load: Option<std::sync::mpsc::Receiver<Result<crate::geonames::Gazetteer, String>>>,
    evaluation: crate::quality::Evaluation,
    /// 「評価の基準にする」で選んだスロットの画像。PSNR・SSIM をこれと比べる。
    quality_reference: Option<PathBuf>,
    /// 名前を付けて保存した色導出の値。
    presets: crate::pipelines::PresetStore,
    about: crate::about::About,
    /// 「AI のモデル」ウインドウとダウンロード。
    ai_models: crate::ai_models::Dialog,
    /// モデルの置き場。設定ファイルの場所が決まらない環境では `None`。
    ai_store: Option<crate::ai_models::Store>,
    ai_tags: crate::ai_tags::AiTagStore,
    qr: qr_reading::QrReading,
    /// 走っている AI タグ付け。一度に 1 つ。
    ai_job: Option<ai_tagging::Job>,
    /// 走っている仕事が終わったら処理する画像。
    ai_queue: Vec<(ai_tagging::Work, PathBuf)>,
    /// 人物（設定フォルダの people.json）。
    people: crate::people::People,
    /// 見つけた顔の特徴（設定フォルダの faces）。
    face_store: crate::face_store::FaceStore,
    people_window: people_ui::PeopleWindow,
    graph_window: people_graph_ui::GraphWindow,
    /// 消してよいか確かめている、フォルダと AI タグの記録がある画像。
    ai_remove: Option<(PathBuf, Vec<PathBuf>)>,
    compose_dialog: Option<compose_dialog::ComposeDialog>,
    moments_dialog: Option<moments_dialog::MomentsDialog>,
    fits_save: Option<moments_dialog::FitsSave>,
    /// 「AI タグの整理」。
    ai_tidy: Option<ai_tidy::TidyWindow>,
    /// メタデータ欄の AI タグのグループ名と、その行ごとのタグ名（タグでない行は `None`）。
    /// メタデータ欄で、隠した項目も薄く出す（起動している間だけ）。
    meta_show_hidden: bool,
    /// メタデータ欄で閉じたグループ（`metadata.remember_open` のとき state.toml に残す）。
    meta_closed: HashSet<String>,
    /// 「グループに追加」の「新しいグループ…」で名前を入れている項目と、その名前。
    /// 3 つ目は、まだ名前の欄に入力の焦点を移していないか（移すのは開いたときだけ）。
    meta_new_group: Option<(String, String, bool)>,
    /// 顔の枠をスロットに描く。
    show_faces: bool,
    /// 設定画面を開いている間は、ツール列とメニュー以外をすべて設定画面に置き換える。
    show_settings: bool,
    /// Datasets 画面を出している（設定画面と同じくメインの領域を置き換える）。
    show_datasets: bool,
    datasets: crate::datasets_screen::DatasetsScreen,
    /// 全画面スライドショーの準備の画面を出している（メインの領域を置き換える）。
    show_fullscreen_setup: bool,
    fullscreen_setup: crate::fullscreen::Setup,
    /// 全画面スライドショーの最中。
    fullscreen: Option<crate::fullscreen::Show>,
    /// 最後に全画面スライドショーを始めた起点。次に準備の画面を開いたときの初期値。
    last_fullscreen_root: Option<PathBuf>,
    /// 「すべて更新」で順に更新するデータセット。
    dataset_queue: Vec<PathBuf>,
    /// 取り出した先を含むデータセット。更新するか聞いている間だけ。
    outer_to_update: Option<PathBuf>,
    /// 開いたフォルダのデータセットの登録が途中で止まっているので、続けるか聞く（フォルダ, 読み終えた数）。
    resume_offer: Option<(PathBuf, usize)>,
    /// 続けるかを聞いて「あとで」と答えたフォルダ。起動している間は聞き直さない。
    resume_declined: Vec<PathBuf>,
    /// 最後にデータセットを取り出した出力先の親フォルダ。次の出力先の初期値に使う。
    last_extract_dir: Option<PathBuf>,
    /// 「フォルダを開く…」の窓。
    folder_picker: Option<Box<vw_tree::picker::Picker>>,
    /// 最近開いたフォルダ（ZIP も）。新しい順。
    recent_folders: Vec<PathBuf>,
    log: Log,
    /// プロセス起動時刻。最初のフレームまでの時間をログに出すために持つ。
    started: Instant,
    /// 読み込みの流れ。ターミナル風のログ欄の上の行に出す。
    throughput: crate::status::Throughput,
    load_stats: crate::status::LoadStats,
    first_frame: bool,
    keep_in_front: crate::owned_windows::KeepInFront,
    /// 前のフレームで、本体に並べた道具の欄の上にマウスがあった。
    tool_hovered: bool,
    /// 終了時の状態の保存先。設定ファイルの場所が決まらない環境では保存しない。
    state_path: Option<PathBuf>,
    /// 起動時に戻すウインドウ。戻し終えたら `None`。
    restoring: Option<Restore>,
    /// 最小化・最大化していないときの最新の位置と大きさ。終了時に保存する。
    window: Option<WindowState>,
    /// メタデータ欄に出しているスロットの番号。
    metadata_from: Option<u64>,
    /// 解析の元画像（前の画像を出し続けるため）。
    analysis_source: crate::analysis_source::AnalysisSource,
    /// Ctrl+C でコピーする欄。
    focus: Focus,
    meta_selected: Option<MetaSelection>,
    /// ログ欄で選んでいる行。
    /// コピーしたことを知らせる表示。
    toast: Option<Toast>,
    /// 描いたフレームの番号。フル解像度の画像を最後に使った時期の比較に使う。
    frame: u64,
    /// 画像フィールドの大きさ（物理ピクセル）。読み込むときにフル解像度が要りそうかの見積もりに使う。
    images_area: Option<egui::Vec2>,
    /// cd しているフォルダ。スロットにはその中のフォルダと画像を並べる。
    current: Option<PathBuf>,
    /// cd したフォルダの画像の、ファイルの並び（[`crate::file_order`]）での位置。
    /// シリーズのスロットを画像のスロットの間の、並びどおりの位置に置くのに使う。
    file_rank: HashMap<PathBuf, usize>,
    /// スロットを今の並びにしたときのファイルの並びの設定。変わったらフォルダを開き直す。
    listed_files: crate::file_order::FileOrder,
    /// 外壁の帯の部品の幅（前のフレームで描いた幅）。
    wall_measure: wall::WallMeasure,
    /// 外壁の帯に入りきらず「…」にしまった部品（前のフレーム）。
    wall_overflow: Vec<crate::wall_bar::WallPart>,
    /// 「レイアウトを選ぶ」で、次に描くときにレイアウトの一覧を開く。
    layout_picker: bool,
    /// 再生しているスロットを最大化せず、並べたまま再生している（外壁の帯から）。
    playing_in_place: bool,
    /// cd したフォルダの画像の読み込み。
    folder_load: Option<FolderLoad>,
    /// 開いたフォルダのスロットの中身の読み込みと、そのスロットの番号。
    explores: Vec<(u64, FolderLoad)>,
    /// 開き終えたフォルダのスロットの番号と、ヘッダを読み終えるのを待っているフォルダ。
    /// 読み終えたら、スロットを DICOM のシリーズに分ける（[`VwApp::split_explored_series`]）。
    explored_series: Vec<(u64, Vec<PathBuf>)>,
    /// フォルダの DICOM の検査とシリーズ。ツリーと、cd したフォルダのスロットの両方で使う。
    series: SeriesIndex,
    /// ドロップされ、確認を待っている画像の移動。
    pending_move: Option<Transfer>,
    /// 移動の確認を出す場所（ドロップしたウインドウと、その中の位置）。
    move_at: Option<(egui::ViewportId, egui::Pos2)>,
    /// このフレームで、ドラッグした画像を誰かが受け取った（移動・並べ替え・地図）。
    /// 受け取られずに離されたら、ログで知らせる。
    drop_taken: bool,
    /// ごみ箱の確認を出した最初のフレームで「キャンセル」にフォーカスを置く。毎フレーム置くと
    /// ほかのボタンを押せなくなるので、1 回だけ。
    focus_trash_cancel: bool,
    /// ごみ箱から戻している画像（Ctrl+Z）。
    restore_job: Option<undo::Restoring>,
    /// 裏の仕事が終わったら描き直すための口。
    egui_ctx: egui::Context,
    /// フル解像度の上限を上げるよう勧める帯。
    memory_hint: memory_hint::MemoryHintState,
    /// 出力を見る送り先のアプリが終わったときの知らせ。
    launch_outputs: (
        std::sync::mpsc::Sender<crate::send_app::Output>,
        std::sync::mpsc::Receiver<crate::send_app::Output>,
    ),
    /// ドラッグ中に Ctrl が押されていた（コピーとして見せていた）か。
    drag_copy: bool,
    /// OS からドロップされた画像。cd した先で読み込まれたら、そのスロットを選ぶ。
    select_when_loaded: Option<PathBuf>,
    /// 画像領域いっぱいに出しているスロットの番号。
    maximized: Option<u64>,
    /// ドラッグ中の画像スロットの番号。画像領域の中で離したら、スロットを並べ替える。
    slot_drag: Option<u64>,
    /// ドラッグ中の画像が並べ替えの先の上にある。マウスの横の表示を「並べ替え」にする。
    reorder_hover: bool,
    /// 読み込み中のフォルダの入れ方。
    load_into: LoadInto,
    /// 読み込み中のフォルダのために作った最初のスロットの番号。これ以降の番号のスロットにだけ
    /// 画像を足す。前からあるフォルダスロットに、同じフォルダの画像を重ねて足さないため。
    load_slots_from: u64,
    playback: Option<Playback>,
    /// 最後に止めたスライドショーで飛ばしたコマ数。再生バーに出し続ける。
    /// 止めたスライドショーの時計。止めた後も、直近のコマ落ちの数が消えるまで再生バーに出すため。
    stopped_clock: Option<Clock>,
    /// 再生バーの「ファイルの速さ」。シネやアニメーションをファイルに書かれた速さで再生する。
    use_file_speed: bool,
    /// 自動で再生したアニメーション（スロットの番号と元のファイル）。止めた後にまた回り出さないため。
    autoplayed: Option<(u64, PathBuf)>,
    /// フォルダの監視。自動リロードが無効なら `None`。
    watcher: Option<FolderWatcher>,
    /// cd したフォルダと、画像の入れ方。画像がなかったフォルダも監視して、
    /// 後から来た画像をスロットに足すために覚えておく。
    loaded_folders: Vec<(PathBuf, LoadInto)>,
    /// ツリーで開いた ZIP。
    archives: Archives,
    /// 読めない形式だとログで知らせたアーカイブ。フォルダを開き直すたびに同じことを出さないため。
    warned_archives: std::collections::HashSet<PathBuf>,
    /// 展開しながら中を見せている ZIP（ZIP のパス → 展開先と、アクティブにしたスロットの id）。
    /// 展開が失敗したら、そこから出てツリーのルートを消すため。
    entered_archives: HashMap<PathBuf, (PathBuf, u64)>,
    /// フォルダの読み込み中に来た変化と、監視から来たものか。読み終えてから反映する。
    deferred_changes: Vec<(crate::watch::Change, bool)>,
    labels: LabelStore,
    /// 地図で置いた位置の変更。Ctrl+Z で戻す。
    /// 元に戻せる操作。新しいものが後ろ。
    undo: Vec<undo::Undo>,
    /// タグ付けモード。↑ ↓ と数字キーでフラグとタグを付ける。
    tagging: bool,
    /// ツリー・画像送り・フォルダの読み込み・スライドショーで対象にする画像。
    filter: Filter,
    export: Option<ExportDialog>,
    /// ごみ箱へ送るか確かめている悪いフラグの画像。
    pending_trash: Option<discard::Pending>,
    /// フラグを消してよいか尋ねている画像。
    pending_clear_flags: Option<labeling::ClearFlags>,
    /// 地図を使うかを聞いている途中。
    map_ask: Option<map_consent::MapAsk>,
    /// タグのないキーを押して、名前を聞いている途中。
    tag_name_prompt: Option<tag_name::TagNamePrompt>,
    /// 絞り込みの間、並びから外しておいたスロット。
    hidden_slots: filter_hide::HiddenSlots,
    /// パスワードを尋ねている暗号化された ZIP / 7z。
    password_prompt: Option<PasswordPrompt>,
    large_archive_prompt: Option<LargeArchivePrompt>,
    dataset_dialog: Option<crate::dataset_ui::DatasetDialog>,
    /// データセットのダイアログを出すウインドウ。開くよう頼まれたウインドウ（データセット画面を
    /// 浮かせていればそのウインドウ）にする。
    dataset_dialog_viewport: egui::ViewportId,
    /// この回の描画で、データセット画面がダイアログを描いたか。描いていなければ本体が描く。
    dataset_dialogs_drawn: bool,
    trash_job: Option<TrashJob>,
    /// 裏で進めているドラッグでの移動・コピー。
    transfer_jobs: Vec<crate::transfer::Job>,
    /// ターミナル風のログ欄の「(済んだ数/全部の数)」。
    tally: crate::status::Tally,
    /// 監視を始められなかった。毎フレーム作り直してログを埋めないよう、設定を切り替えるまで諦める。
    watcher_failed: bool,
}

/// 処理中を示す、ウィンドウの一番下の線の太さ。
const ACTIVITY_LINE: f32 = 2.0;

/// 再生バーの高さ。タグ付けモードのバーも同じ高さにする。
const PLAY_BAR: f32 = 30.0;

/// 書き出しの種類。
#[derive(Clone, Copy, PartialEq, Eq)]
enum ExportKind {
    Copy,
    List(ListFormat),
}

/// 画像の書き出しの画面の状態。
struct ExportDialog {
    root: PathBuf,
    /// 画面に出す `root`。ZIP の中なら一時フォルダではなく ZIP のパスで見せる。
    root_label: String,
    recursive: bool,
    kind: ExportKind,
    dest: String,
    keep_structure: bool,
    /// 写すファイルから撮影地点を消す。
    strip_location: bool,
    list_path: String,
    /// 実行中・実行後のコピー。
    job: Option<CopyJob>,
}

/// タグ付けモードのバーで押されたもの。
enum TagClick {
    Flag(Flag),
    Tag(usize),
}

/// 再生バーで行われた操作。
enum BarAction {
    TogglePlay,
    Fps { fps: f32, save: bool },
    FileSpeed(bool),
    End(EndMode),
}

/// コピーしたときにカーソルの近くに出す短い表示。
struct Toast {
    pos: egui::Pos2,
    until: Instant,
}

const TOAST_DURATION: Duration = Duration::from_millis(900);

/// 起動時のウインドウの復元の進み具合。
struct Restore {
    saved: WindowState,
    /// 位置を送ってから経過したフレーム数。
    frames: u32,
}

/// 位置を送った後、移動先のモニタの拡大率が届くのを待つ最大フレーム数。
/// 届かない環境（拡大率が変わらない移動、X11 など）でも大きさの復元を止めないための上限。
const RESTORE_WAIT_FRAMES: u32 = 10;

/// スロットの上でホイールを回したときに送るもの。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WheelStep {
    /// スロットの中の画像を送る。
    Image,
    /// アクティブなスロットを送る。
    Slot,
    Nothing,
}

/// ホイールで何を送るか。塊（フォルダごと）のスロットは中の画像を送る。単体のスロットは
/// 1 枚だけ見ているとき（1x1 か最大化）に限って送る。並べて見ているときに送ると、手元の
/// スロットだけ知らないうちに別の画像に変わってしまうため。1 枚だけ見ていてスロットが
/// ほかにもあれば、隣のスロットへ移る。
pub fn wheel_step(chunk: bool, one_up: bool, slots: usize) -> WheelStep {
    match (chunk, one_up) {
        (true, _) => WheelStep::Image,
        (false, true) if slots > 1 => WheelStep::Slot,
        (false, true) => WheelStep::Image,
        (false, false) => WheelStep::Nothing,
    }
}

/// `paths` のうち `index` から一番近い、条件に合う位置。同じ距離なら後ろを選ぶ。
pub fn nearest_match(
    paths: &[PathBuf],
    index: usize,
    matches: impl Fn(&Path) -> bool,
) -> Option<usize> {
    (0..paths.len())
        .filter(|&i| matches(&paths[i]))
        .min_by_key(|&i| (i.abs_diff(index), i < index))
}

/// `len` 件の中で `pos` から `delta` 進んだ位置。端まで行ったら反対側に回り込む。
pub fn wrap_step(pos: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    (pos as isize + delta).rem_euclid(len as isize) as usize
}

/// `active` から `delta` 個先の画像のスロット（`images` が `true` のもの）。フォルダや空の
/// スロットは飛ばす。`wrap` なら端で反対側に回り込み、そうでなければ端で止まる。
/// 進める先がなければ `None`。
pub fn image_slot_step(images: &[bool], active: usize, delta: isize, wrap: bool) -> Option<usize> {
    let len = images.len() as isize;
    let dir = delta.signum();
    let mut pos = active as isize;
    for _ in 0..delta.unsigned_abs() {
        let mut next = pos;
        loop {
            next += dir;
            if wrap {
                next = next.rem_euclid(len);
            } else if !(0..len).contains(&next) {
                return (pos != active as isize).then_some(pos as usize);
            }
            if next == pos {
                return (pos != active as isize).then_some(pos as usize);
            }
            if images[next as usize] {
                break;
            }
        }
        pos = next;
    }
    (pos != active as isize).then_some(pos as usize)
}

/// `removed` 番目のスロットを閉じた後の、アクティブなスロットの添字。
/// アクティブより前が閉じられたら 1 つ詰め、アクティブ自身なら同じ位置（なければ末尾）を選ぶ。
pub fn active_after_close(active: usize, removed: usize, remaining: usize) -> usize {
    let active = if removed < active { active - 1 } else { active };
    active.min(remaining.saturating_sub(1))
}

/// メタデータ欄の出し先を決めるのに要る、スロットの様子。
pub struct SlotView {
    pub id: u64,
    pub shown: bool,
    pub loading: bool,
}

/// メタデータ欄に出すスロットの添字。`previous` は直前に出していたスロットの番号。
/// アクティブなスロットに画像があればそれ、読み込み中なら直前のもの、どちらでもなければなし。
pub fn metadata_source(slots: &[SlotView], active: usize, previous: Option<u64>) -> Option<usize> {
    let a = &slots[active];
    if a.shown {
        return Some(active);
    }
    if !a.loading {
        return None;
    }
    slots.iter().position(|s| Some(s.id) == previous && s.shown)
}

/// プラグインのメタデータをグループごとにまとめる。グループの順は最初に現れた順。
pub fn group_metadata(entries: &[(String, String, String)]) -> Vec<(&str, Vec<(&str, &str)>)> {
    let mut groups: Vec<(&str, Vec<(&str, &str)>)> = Vec::new();
    for (group, key, value) in entries {
        match groups.iter_mut().find(|(g, _)| g == group) {
            Some((_, rows)) => rows.push((key, value)),
            None => groups.push((group, vec![(key, value)])),
        }
    }
    groups
}

/// 天体の画像のプラグイン（FITS と ASDF）とアプリで共有するもの。表示の決め方（ASDF も同じものを
/// 使う）、校正、ファイルごとに選んだ FITS の HDU と ASDF の配列。
pub type FitsShared = (
    vw_fits::SharedOptions,
    vw_fits::Calibration,
    vw_fits::Choices,
    vw_asdf::Choices,
);

/// NetCDF のプラグインとアプリで共有するもの。表示の決め方、ファイルごとに選んだ変数、
/// HDF として開く拡張子。
pub type NetcdfShared = (
    vw_netcdf::SharedOptions,
    vw_netcdf::Choices,
    vw_netcdf::HdfExtensions,
);

impl VwApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        registry: Registry,
        (fits, calibration, fits_choices, asdf_choices): FitsShared,
        (netcdf, netcdf_choices, hdf_extensions): NetcdfShared,
        initial: Vec<PathBuf>,
        started: Instant,
    ) -> Self {
        crate::fonts::install_icons(&cc.egui_ctx);
        crate::fonts::load_cjk_in_background(&cc.egui_ctx);
        let mut log = Log::new(started);
        let (settings, notes) = SettingsStore::open(SettingsStore::default_path());
        let listed_files = settings.settings.file_sort;
        let remember_open = settings.settings.metadata.remember_open;
        log.set_translator(crate::log_words::translator(
            settings.settings.appearance.language,
        ));
        for n in notes {
            log.error(format!("Settings: {n}"));
        }
        let presets_path = settings
            .path
            .as_deref()
            .and_then(std::path::Path::parent)
            .map(|dir| dir.join(crate::pipelines::FILE_NAME));
        let (presets, notes) = crate::pipelines::PresetStore::open(presets_path);
        for n in notes {
            log.error(format!("Pipelines: {n}"));
        }
        let log_settings = &settings.settings.log;
        if let (true, Some(path)) = (log_settings.file, settings.path.as_deref()) {
            let dir = log::log_dir(path);
            match LogFile::create(&dir, log_settings.keep_files as usize, chrono::Local::now()) {
                Ok(file) => {
                    file.install_panic_hook();
                    log.write_to(file);
                }
                Err(e) => log.error(format!("Log file: {}: {e}", dir.display())),
            }
        }
        let state_path = settings.path.as_deref().map(state::state_path);
        let (saved, notes) = match &state_path {
            Some(p) => AppState::load(p),
            None => (AppState::default(), Vec::new()),
        };
        for n in notes {
            log.error(format!("State: {n}"));
        }
        let meta_closed: HashSet<String> = if remember_open {
            saved.metadata_closed.iter().cloned().collect()
        } else {
            HashSet::new()
        };
        // ウインドウ作成後の今なら、Windows でも拡大率を反映した座標で取れる。
        let restoring = match state::placement(saved.window.as_ref(), &state::current_monitors()) {
            Placement::Default => None,
            Placement::Restore(saved) => Some(Restore { saved, frames: 0 }),
        };
        // 別ウインドウに出したペインの前の位置は、モニタの構成が変わると画面の外かもしれない。
        let monitors_changed = saved.window.is_some() && restoring.is_none();
        if monitors_changed {
            log.info("Window: the displays changed since last time, so the window opens where the OS puts it");
        }
        theme::apply(&cc.egui_ctx, &settings.settings.appearance);
        let renderer = vw_renderer::describe(cc);
        log.info(format!("Renderer: {renderer}"));
        let surface = crate::deep::install(cc);
        let asked = settings.settings.display.deepest();
        if asked > surface.depth() {
            log.warn(format!(
                "Display: {} is chosen for a monitor, but this start can draw only {} (see Help > System information)",
                asked.title(),
                surface.depth().title()
            ));
        }
        log.info(format!(
            "Plugins: {}",
            registry
                .plugins()
                .iter()
                .map(|p| p.name())
                .collect::<Vec<_>>()
                .join(", ")
        ));
        archive::set_decoded_directly(
            registry
                .plugins()
                .iter()
                .flat_map(|p| p.extensions())
                .filter(|ext| ext.contains('.'))
                .map(|ext| ext.to_string())
                .collect(),
        );

        // 引数のフォルダはツリーの先頭に開いた状態で置き、ファイルはそれぞれ別のスロットで開く。
        // ファイルだけが渡されたときは、その親フォルダをツリーに出して前後の画像を辿りやすくする。
        // ZIP はフォルダとして扱う（「プログラムから開く」で ZIP を渡されることがあるため）。
        let (dirs, files): (Vec<PathBuf>, Vec<PathBuf>) = initial
            .into_iter()
            .partition(|p| p.is_dir() || archive::is_archive(p));
        for file in files.iter().filter(|f| archive::is_unsupported_archive(f)) {
            let lang = settings.settings.appearance.language;
            let path = file.display().to_string();
            log.warn(tr1(lang, archive::UNSUPPORTED_MESSAGE, &path));
        }
        let first_dir = dirs.into_iter().next();
        let root = first_dir.clone().filter(|d| d.is_dir()).or_else(|| {
            files
                .first()
                .or(first_dir.as_ref())?
                .parent()
                .map(Path::to_path_buf)
        });

        registry.set_probe_extensions(settings.settings.dicom.probe());
        fits.set(settings.settings.fits.options());
        calibration.set_options(settings.calibration_options());
        netcdf.set(settings.settings.netcdf.options());
        hdf_extensions.set(settings.settings.netcdf.hdf_extensions());
        vw_core::limits::set_max_image_bytes(settings.settings.viewer.image_size_limit_bytes());
        vw_tiff::set_repair_strip_byte_counts(settings.settings.repair.tiff_strip_byte_counts);
        let mut tree = FolderTree::new(root, settings.settings.tree.order());
        tree.restore_open(&saved.open_folders, &registry);

        // 書き込めないフォルダのラベルは、設定ファイルの隣の labels フォルダに置く。
        let label_fallback = settings
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(|p| p.join("labels"));
        let ai_store = crate::ai_models::Store::new(settings.path.as_deref());
        let mut archives = Archives::in_dir(settings.settings.behavior.archive_parent().as_deref());
        archives.set_size_limit(settings.settings.behavior.archive_size_limit_bytes());
        archives.set_threads(settings.settings.behavior.archive_threads);
        let settings_dir = settings
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        let (people, people_problem) = crate::people::People::open(settings_dir.as_deref());
        if let Some(p) = people_problem {
            log.error(p);
        }
        let face_store = crate::face_store::FaceStore::new(settings_dir.map(|d| d.join("faces")));
        let ai_tag_fallback = settings
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(|p| p.join("ai-tags"));
        let trace = log.detail_writer();
        crate::read_problems::set_writer(log.detail_writer());
        let start_tool = base_tool(settings.settings.viewer.start_tool.tool(saved.tool));
        let mut app = Self {
            loader: Loader::new(registry, cc.egui_ctx.clone(), trace),
            tree,
            probe_extensions: settings.settings.dicom.probe_extensions.clone(),
            fits,
            calibration,
            netcdf,
            netcdf_choices,
            fits_choices,
            asdf_choices,
            hdf_extensions,
            hdf_pattern: settings.settings.netcdf.hdf_extensions.clone(),
            calibration_logged: Default::default(),
            calibration_generation: 0,
            not_applied_logged: Default::default(),
            texture_options: settings.settings.viewer.texture_options(),
            color_rules: Arc::new(crate::colormap::Rules::new(&settings.settings.pipeline)),
            color_settings: settings.settings.pipeline.clone(),
            show_gauge: true,
            slots: vec![Slot::new(0)],
            active: 0,
            next_id: 1,
            dock: Some(docking::restored_dock(&saved, monitors_changed)),
            synced_tools: Vec::new(),
            tool: start_tool,
            base_tool: start_tool,
            settings,
            settings_ui: SettingsUi::default(),
            send_job: None,
            launch_question: None,
            associated_apps: None,
            associated_rx: None,
            about: Default::default(),
            ai_models: Default::default(),
            ai_store,
            ai_tags: crate::ai_tags::AiTagStore::new(ai_tag_fallback),
            qr: Default::default(),
            ai_job: None,
            ai_queue: Vec::new(),
            people,
            face_store,
            people_window: Default::default(),
            graph_window: Default::default(),
            ai_remove: None,
            compose_dialog: None,
            moments_dialog: None,
            fits_save: None,
            ai_tidy: None,
            meta_show_hidden: false,
            meta_closed,
            meta_new_group: None,
            show_faces: true,
            pipeline: {
                let mut view = crate::pipeline_view::PipelineView::default();
                view.restore_node_positions(&saved.pipeline_nodes);
                view
            },
            histogram: Default::default(),
            evaluation: Default::default(),
            quality_reference: None,
            presets,
            zoom_map: Default::default(),
            line_profile: Default::default(),
            roi_graph: Default::default(),
            point_spectrum: Default::default(),
            place_names: None,
            place_names_load: None,
            map: Default::default(),
            sky: Default::default(),
            subframes: Default::default(),
            stitch: Default::default(),
            duplicates: Default::default(),
            compare: Default::default(),
            compare_dialog: None,
            similar: Default::default(),
            page_wheel: 0.0,
            page_drag: None,
            slot_first: 0,
            display: display_ui::DisplayState::new(surface, renderer),
            show_settings: false,
            show_datasets: false,
            datasets: Default::default(),
            show_fullscreen_setup: false,
            fullscreen_setup: Default::default(),
            fullscreen: None,
            last_fullscreen_root: saved.fullscreen_root.clone(),
            dataset_queue: Vec::new(),
            outer_to_update: None,
            resume_offer: None,
            resume_declined: Vec::new(),
            last_extract_dir: saved.extract_dir.clone(),
            folder_picker: None,
            recent_folders: saved.recent_folders.clone(),
            log,
            started,
            throughput: crate::status::Throughput::new(started),
            load_stats: crate::status::LoadStats::default(),
            first_frame: true,
            keep_in_front: Default::default(),
            tool_hovered: false,
            state_path,
            restoring,
            window: None,
            metadata_from: None,
            analysis_source: Default::default(),
            focus: Focus::Images,
            meta_selected: None,
            toast: None,
            frame: 0,
            images_area: None,
            current: None,
            file_rank: HashMap::new(),
            listed_files,
            wall_measure: wall::WallMeasure::default(),
            wall_overflow: Vec::new(),
            layout_picker: false,
            playing_in_place: false,
            folder_load: None,
            explores: Vec::new(),
            explored_series: Vec::new(),
            series: SeriesIndex::default(),
            pending_move: None,
            move_at: None,
            drop_taken: false,
            focus_trash_cancel: false,
            restore_job: None,
            egui_ctx: cc.egui_ctx.clone(),
            memory_hint: Default::default(),
            launch_outputs: std::sync::mpsc::channel(),
            drag_copy: false,
            select_when_loaded: None,
            maximized: None,
            slot_drag: None,
            reorder_hover: false,
            load_into: LoadInto::Images,
            load_slots_from: 0,
            playback: None,
            stopped_clock: None,
            use_file_speed: true,
            autoplayed: None,
            watcher: None,
            watcher_failed: false,
            loaded_folders: Vec::new(),
            archives,
            warned_archives: Default::default(),
            entered_archives: HashMap::new(),
            deferred_changes: Vec::new(),
            labels: LabelStore::new(label_fallback),
            undo: Vec::new(),
            tagging: false,
            filter: Filter::All,
            export: None,
            pending_trash: None,
            pending_clear_flags: None,
            map_ask: None,
            tag_name_prompt: None,
            hidden_slots: filter_hide::HiddenSlots::default(),
            password_prompt: None,
            large_archive_prompt: None,
            dataset_dialog: None,
            dataset_dialog_viewport: egui::ViewportId::ROOT,
            dataset_dialogs_drawn: false,
            trash_job: None,
            transfer_jobs: Vec::new(),
            tally: Default::default(),
        };
        app.reopen_tools();
        // 引数のフォルダか、前回 cd していたフォルダへ移る。ファイルが渡されたときは
        // ファイルを開くのが目的なので、前回のフォルダには移らない。
        let start_dir = match (&first_dir, files.is_empty()) {
            (Some(dir), _) => Some(dir.clone()),
            (None, true) => saved.current.filter(|d| d.is_dir()),
            (None, false) => None,
        };
        if let Some(dir) = start_dir {
            app.open_folder(&cc.egui_ctx, dir);
        }
        for (i, f) in files.into_iter().enumerate() {
            if i > 0 {
                app.add_slot();
            }
            app.open_in_active(f);
        }
        app
    }

    /// 今の設定。`SettingsStore` はファイルとの同期も持つので、値を読むだけのときはこちら。
    fn settings(&self) -> &crate::settings::Settings {
        &self.settings.settings
    }

    fn toggle_tool(&mut self, tool: Tool) {
        self.select_tool(toggled(self.tool, self.base_tool, tool));
    }

    fn select_tool(&mut self, tool: Tool) {
        if matches!(tool, Tool::Browse | Tool::Pan | Tool::Zoom) {
            self.base_tool = tool;
        }
        self.tool = tool;
    }

    fn lang(&self) -> Language {
        self.settings().appearance.language
    }

    /// 画像の背景色。設定が空か読めない形式ならテーマの既定色。
    fn canvas_color(&self, ctx: &egui::Context) -> Color32 {
        parse_hex_color(&self.settings().viewer.background)
            .unwrap_or_else(|| theme::canvas_color(ctx.theme()))
    }

    /// 操作の最初のキーをツールチップ用に「名前 (キー)」の形にする。
    fn with_key(&self, title: &str, action: Action) -> String {
        match self.shortcut(action) {
            Some(k) => format!("{title} ({k})"),
            None => title.to_owned(),
        }
    }

    fn shortcut(&self, action: Action) -> Option<String> {
        self.settings
            .settings
            .keys
            .keys(action)
            .first()
            .map(KeyCombo::to_string)
    }

    /// キーやメニューバーからの操作。アクティブなスロットと cd しているフォルダに効く。
    fn run(&mut self, ctx: &egui::Context, action: Action) {
        self.run_on(ctx, action, Where::Active);
    }

    /// 操作 `action` を `at` に行う。右クリックメニューで灰色のものはキーでも動かさないよう、
    /// 先に [`VwApp::available`] を見る。
    fn run_on(&mut self, ctx: &egui::Context, action: Action, at: Where) {
        if self.available(action, &at) != Availability::Yes {
            return;
        }
        let i = match at {
            Where::Slot(i) => i,
            _ => self.active,
        };
        let folder = match &at {
            Where::Folder(path, _) => Some(path.clone()),
            _ => self.current.clone(),
        };
        let shown_path = self
            .slots
            .get(i)
            .and_then(|s| s.shown())
            .map(|s| s.path.clone());
        match action {
            Action::PreviousImage => {
                self.stop_playback();
                self.step_image_slot(-1, true);
            }
            Action::NextImage => {
                self.stop_playback();
                self.step_image_slot(1, true);
            }
            Action::ToggleTagging => self.tagging ^= true,
            Action::TogglePixelProbe => self.toggle_tool(Tool::PixelProbe),
            Action::ToggleRoi => self.toggle_tool(Tool::Roi),
            Action::ToggleHandTool => self.toggle_tool(Tool::Pan),
            Action::ToggleZoomTool => self.toggle_tool(Tool::Zoom),
            Action::ToggleMeasureTool => self.toggle_tool(Tool::Measure),
            Action::DeleteProbePoint => {
                let slot = &mut self.slots[i];
                if !slot.delete_selected_mark() && !slot.delete_selected_roi() {
                    slot.delete_selected_line();
                }
            }
            Action::CopyMeasurement => {
                if let Some(text) = context_menu::measurement_text(&self.slots[i]) {
                    self.copy_text(ctx, text, "measurement");
                }
            }
            Action::CopyImage if self.slots[i].shows_table() => self.copy_table_rows(ctx, i),
            Action::CopyImage => self.copy_image(ctx, i),
            Action::ComposeColors => self.open_compose_dialog(i),
            Action::MakeMoments => self.open_moments_dialog(i),
            Action::SaveAsFits => self.open_fits_save(i),
            Action::ToggleTableGraph => self.slots[i].toggle_table_graph(),
            Action::AlignAndCompare => self.open_compare_dialog(i),
            Action::SetQualityReference => self.set_quality_reference(i),
            Action::AiTagImage => {
                if let Some(path) = shown_path {
                    self.ai_tag_paths(ctx, vec![path]);
                }
            }
            Action::FindFacesImage => {
                if let Some(path) = shown_path {
                    self.find_faces_paths(ctx, vec![path]);
                }
            }
            Action::RemoveAiTagsImage => {
                if let Some(path) = shown_path {
                    self.remove_ai_tags(vec![frames::file_of(&path)]);
                }
            }
            Action::CopyFolderPath => {
                if let Some(path) = folder {
                    let what = format!("path {}", path.display());
                    self.copy_text(ctx, path.display().to_string(), &what);
                }
            }
            Action::OpenInFileManager => {
                // ZIP ファイルそのものは開けないので、それのあるフォルダを開く。
                let dir = match (&at, folder) {
                    (Where::Folder(zip, context_menu::FolderKind::Zip), _) => {
                        Some(zip.parent().unwrap_or(zip).to_path_buf())
                    }
                    (_, dir) => dir,
                };
                if let Some(dir) = dir {
                    self.open_in_file_manager(&dir);
                }
            }
            Action::CloseZip => {
                if let Where::Folder(dir, context_menu::FolderKind::MountedRoot) = &at {
                    self.unmount(ctx, dir);
                }
            }
            Action::RegisterDataset | Action::EditDataset | Action::UpdateDataset => {
                use crate::dataset_ui::Request;
                if let Some(dir) = folder {
                    let request = match action {
                        Action::RegisterDataset => Request::Register(dir),
                        Action::EditDataset => Request::Edit(dir),
                        _ => Request::Update(dir),
                    };
                    self.open_dataset_dialog(ctx, request);
                }
            }
            Action::FilterAll => self.set_filter(ctx, Filter::All),
            Action::FilterGood => self.set_filter(ctx, Filter::Flag(Some(Flag::Good))),
            Action::FilterBad => self.set_filter(ctx, Filter::Flag(Some(Flag::Bad))),
            Action::FilterUnflagged => self.set_filter(ctx, Filter::Flag(None)),
            Action::ExportImages => self.open_export(),
            Action::TrashBadImages => self.ask_trash_bad(),
            Action::ClearShownFlags => self.ask_clear_flags(false),
            Action::ClearFolderFlags => self.ask_clear_flags(true),
            Action::CancelSending => self.cancel_send(),
            Action::SendToApp1
            | Action::SendToApp2
            | Action::SendToApp3
            | Action::SendToApp4
            | Action::SendToApp5
            | Action::SendToApp6
            | Action::SendToApp7
            | Action::SendToApp8
            | Action::SendToApp9 => {
                if let Some(i) = action.send_app_index() {
                    self.send_active_to_app(i);
                }
            }
            // 右クリックからは、そのスロットをアクティブにして開く（閉じない）。
            Action::TogglePixelPipeline => match at {
                Where::Active => self.toggle_pipeline(),
                _ => {
                    self.active = i;
                    if !self.pipeline.open {
                        self.toggle_pipeline();
                    }
                }
            },
            Action::ToggleHistogram => self.toggle_histogram(),
            Action::ToggleZoomMap => self.zoom_map.open = !self.zoom_map.open,
            Action::ToggleLineProfile => self.line_profile.open = !self.line_profile.open,
            Action::ToggleRoiGraph => self.roi_graph.open = !self.roi_graph.open,
            Action::CycleRoiBandStat => self.cycle_roi_band_stat(ctx),
            Action::TogglePointSpectrum => {
                self.point_spectrum.open = !self.point_spectrum.open;
            }
            Action::ToggleMap => self.toggle_map(),
            Action::ToggleSkyChart => {
                self.sky.open = !self.sky.open && self.settings().sky.enabled;
            }
            Action::ToggleSubframes => self.subframes.open = !self.subframes.open,
            Action::StitchImages => self.stitch.open = !self.stitch.open,
            Action::ToggleDuplicateFinder => self.duplicates.open = !self.duplicates.open,
            Action::PinDuplicateOrigin => self.duplicates.toggle_pin(),
            Action::UndoPosition => self.undo(),
            Action::ShowAbout => self.about.open = true,
            Action::ShowSystemInfo => self.display.info_open = true,
            Action::ShowGradationTest => self.display.test.open_setup(),
            Action::OpenQualityHelp => self.open_help(crate::help::Page::Quality),
            Action::OpenUserGuide => self.open_user_guide(),
            Action::ShowKeys => self.open_settings_at(|s| s.show_keys()),
            Action::ShowAiModels => self.ai_models.open = true,
            Action::AiTagFolder => match folder {
                Some(dir) => self.ai_tag_folder(ctx, &dir),
                None => self.log.warn("No folder is open"),
            },
            Action::FindFacesFolder => match folder {
                Some(dir) => self.find_faces_folder(ctx, &dir),
                None => self.log.warn("No folder is open"),
            },
            Action::RedoOutdatedAi => self.redo_outdated_ai(ctx),
            Action::OpenSettingsFolder => {
                let dir = self
                    .settings
                    .path
                    .as_deref()
                    .and_then(Path::parent)
                    .map(Path::to_path_buf);
                self.open_settings_subfolder(dir);
            }
            Action::OpenModelsFolder => {
                let dir = self.ai_store.as_ref().map(|s| s.dir.clone());
                self.open_settings_subfolder(dir);
            }
            Action::TidyAiTags => self.tidy_current_folder(),
            Action::RemoveAiTagsFolder => match folder {
                Some(dir) => self.ask_remove_ai_tags(&dir),
                None => self.log.warn("No folder is open"),
            },
            Action::ShowPeople => self.people_window.open = true,
            Action::ShowPeopleGraph => self.graph_window.open = true,
            Action::ToggleFaceFrames => self.show_faces = !self.show_faces,
            Action::FlagGood => self.flag(Flag::Good),
            Action::FlagBad => self.flag(Flag::Bad),
            Action::KeepInGroup => self.keep_in_group(i),
            Action::Tag1
            | Action::Tag2
            | Action::Tag3
            | Action::Tag4
            | Action::Tag5
            | Action::Tag6
            | Action::Tag7
            | Action::Tag8
            | Action::Tag9 => {
                if let Some(i) = action.tag_index() {
                    self.tag(i);
                }
            }
            Action::TogglePlay => {
                if self.playback.is_some() {
                    self.stop_playback();
                } else {
                    self.start_playback();
                }
            }
            Action::NewSlot => self.add_slot(),
            Action::CloseSlot => self.close_slot(self.active),
            Action::CloseAllSlots => {
                // 読み込み中のフォルダの残りが、閉じた後のスロットに入り続けないようにする。
                self.finish_folder_load();
                self.close_all_slots();
            }
            Action::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Action::ToggleFolderTree => self.toggle_pane(docking::TREE),
            Action::ToggleMetadata => self.toggle_pane(docking::METADATA),
            Action::ToggleImages => self.toggle_pane(docking::IMAGES),
            Action::ToggleLog => self.toggle_pane(docking::LOG),
            Action::ToggleSettings => self.toggle_settings(),
            Action::ToggleDatasets => self.toggle_datasets(ctx),
            Action::FullscreenSlideshow => self.toggle_fullscreen_setup(),
            // 全画面スライドショーの間だけ働く（[`crate::fullscreen::Show::ui`]）。
            Action::FullscreenExit
            | Action::FullscreenNext
            | Action::FullscreenPrevious
            | Action::FullscreenNextFolder
            | Action::FullscreenPreviousFolder
            | Action::FullscreenPause => {}
            Action::PreviousSlot => self.step_slot(-1),
            Action::NextSlot => self.step_slot(1),
            Action::PreviousPage | Action::NextPage => {
                let delta = if action == Action::NextPage { 1 } else { -1 };
                if self.maximized.is_none() {
                    self.step_page(delta);
                }
            }
            // フォルダのスロットで Enter を押したらその中へ移る。別の操作にしないのは、キーの
            // 割り当てが操作ごとに重ならない決まりで、同じ Enter を両方に割り当てられないため。
            Action::ToggleMaximize => match self.slots[self.active].folder().map(Path::to_path_buf)
            {
                Some(folder) => self.open_folder(ctx, folder),
                None => self.toggle_maximize(self.active),
            },
            // ダイアログやメニューが開いていれば、Esc はそちらを閉じるのに使う。
            Action::RestoreSlot => {
                let dialog_open =
                    ctx.memory(|m| m.top_modal_layer()).is_some() || egui::Popup::is_any_open(ctx);
                if !dialog_open {
                    self.maximized = None;
                }
            }
            Action::ParentFolder => self.parent_folder(ctx),
            Action::CycleSortKey => {
                let mut files = self.settings().file_sort;
                files.key = files.key.next();
                self.set_file_order(ctx, files);
            }
            Action::ToggleSortDescending => {
                let files = self.settings().file_sort.reversed();
                self.set_file_order(ctx, files);
            }
            Action::ToggleSortMix => {
                let mut files = self.settings().file_sort;
                files.mix = files.mix.toggled();
                self.set_file_order(ctx, files);
            }
            Action::ToggleWallBar => {
                let bar = &mut self.settings.settings.wall_bar;
                bar.show = !bar.show;
                self.settings_changed(ctx);
            }
            Action::PickLayout => self.layout_picker = !self.layout_picker,
            Action::CycleFolderSortKey => {
                let tree = &self.settings().tree;
                let (key, descending) = (tree.sort.next(), tree.sort_descending);
                self.set_sort_order(ctx, key, descending);
            }
            Action::ToggleFolderSortDescending => {
                let tree = &self.settings().tree;
                let (key, descending) = (tree.sort, !tree.sort_descending);
                self.set_sort_order(ctx, key, descending);
            }
            Action::OpenFolder => self.ask_folder_to_open(),
            Action::FitImage => self.slots[i].reset_view(),
            Action::ActualSize => self.slots[i].actual_size(),
            Action::ResetDisplay => self.reset_slot_display(i),
            Action::DevelopRaw => self.develop_slot(i),
            Action::SwapRawPreview => self.swap_raw_face(i),
            Action::ToggleClippingWarning => self.toggle_check_node("clipping"),
            Action::ToggleFocusPeaking => self.toggle_check_node("peaking"),
            Action::ToggleColorVision => self.toggle_check_node("color_vision"),
            Action::ToggleAutoStretch => self.toggle_check_node("auto_stretch"),
            Action::ToggleGamutWarning => self.toggle_gamut_warning(),
            Action::ReadQrCodes => match shown_path {
                Some(path) => self.read_qr_codes(ctx, path),
                None => self.log.warn("No image to read QR codes from"),
            },
            Action::ToggleCalibration => self.toggle_calibration(i),
            Action::ToggleHotPixels => self.toggle_hot_pixels(i),
            Action::ToggleContours => {
                if self.slots[i].contours_possible() {
                    self.slots[i].contours ^= true;
                }
            }
            Action::ClearCalibrationCache => self.clear_calibration_cache(),
            Action::NextVariable => self.step_variable(i, 1),
            Action::PreviousVariable => self.step_variable(i, -1),
            Action::NextColorMap => self.next_color_map(i),
            Action::ShowSlotOnMap => self.show_slot_on_map(i),
            Action::ToggleColorGauge => self.show_gauge ^= true,
            Action::ToggleSupplementalPalette => {
                let dicom = &mut self.settings.settings.pipeline.dicom;
                dicom.supplemental_palette = !dicom.supplemental_palette;
                let on = if dicom.supplemental_palette {
                    "on"
                } else {
                    "off"
                };
                self.log.info(format!("Supplemental Palette colors: {on}"));
                self.settings_changed(ctx);
            }
            Action::ZoomIn => self.slots[i].zoom_by(KEY_ZOOM_FACTOR),
            Action::ZoomOut => self.slots[i].zoom_by(1.0 / KEY_ZOOM_FACTOR),
            Action::LayoutCustom => self.set_layout(ctx, self.settings().viewer.custom_layout),
            Action::LayoutAuto
            | Action::Layout1x1
            | Action::Layout1x2
            | Action::Layout2x1
            | Action::Layout2x2
            | Action::Layout3x3
            | Action::Layout4x4 => {
                if let Some(layout) = action.layout() {
                    self.set_layout(ctx, layout);
                }
            }
        }
    }

    /// このフレームのキー入力に割り当てられた操作を実行する。
    fn run_hotkeys(&mut self, ctx: &egui::Context) {
        let events = ctx.input(|i| i.events.clone());
        let keys = &self.settings().keys;
        // テキスト入力中は、文字入力と区別できる Ctrl / Alt 付きのキーだけを実行する。
        // 全部止めると、設定画面の検索欄にいるときに Ctrl+, で設定を閉じられない。
        // 本体に並べた道具の欄の上にマウスがあるときも同じにする（Delete などは欄が使う）。
        let events: Vec<egui::Event> = if ctx.egui_wants_keyboard_input() || self.tool_hovered {
            events
                .into_iter()
                .filter(|e| match e {
                    egui::Event::Key { modifiers, .. } => modifiers.ctrl || modifiers.alt,
                    egui::Event::PointerButton { .. } => true,
                    _ => false,
                })
                .collect()
        } else {
            events
        };
        for action in keys.actions_in(Scope::Main, &events) {
            // 設定画面の間は画像やパネルの操作をしない。見えていない画面が変わるのを避けるため。
            if self.show_settings && action != Action::ToggleSettings {
                continue;
            }
            if self.show_fullscreen_setup
                && !matches!(
                    action,
                    Action::FullscreenSlideshow | Action::ToggleDatasets | Action::ToggleSettings
                )
            {
                continue;
            }
            if action.needs_tagging_mode() && !self.tagging {
                continue;
            }
            self.run(ctx, action);
        }
    }
}

impl eframe::App for VwApp {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_state();
    }

    /// 毎フレーム呼ばれる。パネルは外側から順に追加する必要があるので、
    /// メニュー → ツール列（左端）→ ログ（下）→ ツリー（左）→ メタデータ（右）→ 画像（中央）の順に置く。
    /// 設定画面を開いているときは、ツール列より内側をすべて設定画面にする。
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.keep_in_front.update(&ctx, frame);
        if self.first_frame {
            self.first_frame = false;
            self.log.info(format!(
                "Startup to first frame: {}",
                ms(self.started.elapsed())
            ));
        }
        self.restore_window(&ctx, frame);
        self.track_window(&ctx, frame);
        self.receive(&ctx);
        self.receive_archives(&ctx);
        self.pump_folder_load(&ctx);
        self.pump_explores(&ctx);
        if self.series.poll() {
            self.group_series();
        }
        self.split_explored_series();
        self.watch_folders(&ctx);
        self.keep_filter_hiding();
        for problem in self.labels.take_problems() {
            self.log.error(problem);
        }
        self.autoplay_animation();
        self.drive_playback(&ctx);
        self.reload_settings(&ctx);
        self.follow_built_masters(&ctx);
        self.reload_presets();
        self.system_info_ui(&ctx);
        self.gradation_test_ui(&ctx);
        if self.fullscreen.is_some() {
            self.fullscreen_ui(ui);
            return;
        }

        // キー入力待ちのときは、押されたキーを割り当てに使い切る（ホットキーとして実行しない）。
        if self
            .settings_ui
            .capture_keys(&ctx, &mut self.settings.settings.keys)
        {
            self.settings_changed(&ctx);
        }
        self.run_hotkeys(&ctx);

        // メニューと道具の列は窓の地の色、パネルはその一段上、画像の背後は一番奥の色にして、
        // 枠・パネル・画像の 3 段が線に頼らず見分けられるようにする。
        let chrome = ui.visuals().extreme_bg_color;
        egui::Panel::top("menu")
            .frame(egui::Frame::side_top_panel(ui.style()).fill(chrome))
            .show(ui, |ui| self.menu_bar(ui));
        self.activity_line(ui);
        self.send_ui(&ctx);
        self.launch_ui(&ctx);
        self.fill_send_apps(&ctx);
        self.follow_analysis_source();
        self.update_evaluation(&ctx);
        self.map_tick(&ctx);
        self.sky_tick();
        self.compare.forget_while_closed();
        self.subframes.forget_while_closed();
        self.stitch.forget_while_closed();
        self.duplicates.forget_while_closed();
        self.sync_tool_panes();
        self.ai_ui(&ctx);
        self.qr_ui();
        let lang = self.lang();
        if let Some(e) = self.about.ui(&ctx, lang, &self.settings.settings.map) {
            self.log
                .error(format!("Third-party licenses: cannot open {e}"));
        }
        // パネル既定の枠は左右に 8px の余白を取り、ボタンより内側の幅が狭くなって
        // ボタンが片側にはみ出す。余白を自分で決めて、列の幅をボタン + 両側の余白にする。
        let tool_frame = egui::Frame::side_top_panel(ui.style())
            .inner_margin(egui::Margin::symmetric(TOOL_PADDING, 2))
            .fill(chrome);
        egui::Panel::left("tools")
            .frame(tool_frame)
            // 右端の 1px はパネルの区切り線が使うので、その分を足す。
            .exact_size(TOOL_BUTTON + 2.0 * f32::from(TOOL_PADDING) + 1.0)
            .resizable(false)
            .show(ui, |ui| self.tool_column(ui));

        if self.show_settings {
            let path = self.settings.path.as_ref().map(|p| p.display().to_string());
            let exists = self.settings.path.as_ref().is_some_and(|p| p.exists());
            let r = self
                .settings_ui
                .ui(ui, &mut self.settings.settings, path.as_deref(), exists);
            if r.changed {
                self.settings_changed(&ctx);
            }
            for (ok, line) in r.logs {
                if ok {
                    self.log.info(line);
                } else {
                    self.log.error(line);
                }
            }
            if r.open_file
                && let Err(e) = self.settings.open_in_editor()
            {
                self.log.error(format!("Settings: cannot open file: {e}"));
            }
            if r.open_log_folder {
                self.open_log_folder();
            }
            if r.close {
                self.toggle_settings();
            }
            // 外部のエディタでの書き換えを、ウィンドウに触れなくても拾えるようにする。
            ctx.request_repaint_after(Duration::from_secs(1));
            self.floating_panes_ui(&ctx);
            return;
        }

        if self.show_fullscreen_setup {
            let current = self.current.clone();
            let action =
                self.fullscreen_setup
                    .ui(ui, &mut self.settings.settings, current.as_deref());
            match action {
                Some(crate::fullscreen::SetupAction::Close) => self.show_fullscreen_setup = false,
                Some(crate::fullscreen::SetupAction::Changed) => self.settings_changed(&ctx),
                Some(crate::fullscreen::SetupAction::Start(root)) => {
                    self.start_fullscreen(&ctx, root)
                }
                None => {}
            }
            self.floating_panes_ui(&ctx);
            return;
        }

        self.docked_ui(ui);
        self.copy_selection(&ctx);
        self.copy_pending(&ctx);
        self.export_window(&ctx);
        self.toast_ui(&ctx);
        self.memory_hint_tick();
        self.memory_hint_ui(&ctx);
        self.folder_load_dialog(&ctx);
        self.move_dialog(&ctx);
        self.trash_dialog(&ctx);
        self.clear_flags_dialog(&ctx);
        self.map_ask_dialog(&ctx);
        self.tag_name_dialog(&ctx);
        self.password_dialog(&ctx);
        self.folder_picker_ui(&ctx);
        self.large_archive_dialog(&ctx);
        self.meta_new_group_ui(&ctx);
        if !std::mem::take(&mut self.dataset_dialogs_drawn) {
            self.dataset_dialogs(&ctx);
        }
        self.resume_offer_dialog(&ctx);
        self.compose_dialog_ui(&ctx);
        self.moments_dialog_ui(&ctx);
        self.fits_save_ui(&ctx);
        self.compare_dialog_ui(&ctx);
        self.finish_trash_job();
        self.finish_restore_job();
        self.finish_launch_outputs();
        self.finish_transfer_jobs();
        self.drag_preview(&ctx);
        self.receive_os_drop(&ctx);
        self.select_dropped_image();
    }
}

/// シネやアニメーションのフレームの速さ（毎秒のフレーム数）。DICOM の Frame Time（ミリ秒）を
/// 優先し、なければ推奨の表示速度か Cine Rate を使う。DICOM でなければアニメーションの
/// 1 フレームの平均の表示時間を使う。
pub fn frame_rate(metadata: &vw_core::Metadata) -> Option<f32> {
    let number = |group, key| {
        let v = metadata.get(group, key)?;
        // 複数値（`33.3\33.3`）なら最初の値。
        v.split('\\')
            .next()?
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|x| *x > 0.0)
    };
    number("DICOM", "Frame time (ms)")
        .map(|ms| 1000.0 / ms)
        .or_else(|| number("DICOM", "Recommended frame rate"))
        .or_else(|| number("DICOM", "Cine rate"))
        .or_else(|| number("Animation", "Frame time (ms)").map(|ms| 1000.0 / ms))
}

/// 絞り込みの名前。タグはそのまま（翻訳しない）。
fn base_tool(saved: BaseTool) -> Tool {
    match saved {
        BaseTool::Select => Tool::Browse,
        BaseTool::Hand => Tool::Pan,
        BaseTool::Zoom => Tool::Zoom,
    }
}

/// [`base_tool`] の逆。戻り先にならないツールは来ない。
fn saved_tool(tool: Tool) -> BaseTool {
    match tool {
        Tool::Pan => BaseTool::Hand,
        Tool::Zoom => BaseTool::Zoom,
        _ => BaseTool::Select,
    }
}

/// キーでツールを切り替えたあとのツール。使っているツールのキーなら戻り先へ戻る。
fn toggled(current: Tool, base: Tool, pressed: Tool) -> Tool {
    match pressed {
        // 手のひらとズームは戻り先にもなるので、ほかと同じく戻り先へ戻すと止まらない。
        // 止めたら矢印にする。
        _ if current == pressed && base == pressed => Tool::Browse,
        _ if current == pressed => base,
        _ => pressed,
    }
}

fn filter_name(filter: &Filter, lang: Language) -> String {
    let name = match filter {
        Filter::All => "all",
        Filter::Flag(Some(Flag::Good)) => "good",
        Filter::Flag(Some(Flag::Bad)) => "bad",
        Filter::Flag(None) => "unflagged",
        Filter::Tag(tag) => return format!("#{tag}"),
    };
    tr(lang, name).to_owned()
}

/// メニューでの操作の名前。表示切り替えはメニューの中では対象の名前だけで分かるので短くする。
fn menu_title(action: Action) -> &'static str {
    match action {
        Action::ToggleFolderTree => "Folder tree",
        Action::ToggleMetadata => "Metadata",
        Action::ToggleImages => "Images",
        Action::ToggleLog => "Log",
        Action::ToggleSettings => "Open settings",
        Action::ToggleDatasets => "Datasets",
        Action::ToggleMaximize => "Maximize slot",
        Action::TogglePixelPipeline => "Pixel pipeline",
        Action::ToggleHistogram => "Analysis",
        Action::ToggleZoomMap => "Zoom map",
        Action::ToggleLineProfile => "Line profile",
        Action::ToggleRoiGraph => "ROI graph",
        Action::TogglePointSpectrum => "Spectrum at cross positions",
        Action::ToggleMap => "Map",
        Action::ToggleSkyChart => "Sky chart",
        Action::ToggleSubframes => "Subframes",
        Action::StitchImages => "Stitch images...",
        other => other.title(),
    }
}

/// 空のスロットに出す案内。ツリーのモードとフォルダの操作に合わせる。
fn empty_slot_hint(in_folder: bool) -> &'static str {
    if in_folder {
        "No images or folders here"
    } else {
        "Click a folder in the tree to show its contents"
    }
}

/// 何も出しておらず、何の役目もないスロット。フォルダの中身を並べるときに使い回す。
fn is_blank(slot: &Slot) -> bool {
    slot.path.is_none() && !slot.loading && slot.folder().is_none() && slot.sequence.is_none()
}

/// パネルの見出し。本文と区別できる小さな大文字にして、縦の領域を取りすぎないようにする。
/// メタデータ欄のキーの列の幅。いちばん長いキーに合わせるが、欄の幅の一定の割合までにする。
///
/// 列の幅を中身に任せない（egui の Grid の既定）のは、長いキーや値で列が広がると
/// 欄そのものが押し広げられ、画像を選び替えるたびに欄の幅が変わってしまうため。
/// 収まらないキーは末尾を省略し、マウスを乗せると全体を出す。
fn key_column_width(widest_key: f32, available: f32) -> f32 {
    widest_key.min(available * KEY_COLUMN_SHARE).max(0.0)
}

/// メタデータ欄でキーの列に使える幅の割合。残りは値の列（折り返す）に使う。
const KEY_COLUMN_SHARE: f32 = 0.45;

/// ちょうど `width` の幅の中に `add` で 1 つ置く。中身がそれより広くても外へは広げない。
fn fixed_width(
    ui: &mut egui::Ui,
    width: f32,
    add: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> egui::Response {
    ui.allocate_ui_with_layout(
        vec2(width, 0.0),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_width(width);
            add(ui)
        },
    )
    .inner
}

/// `1234` を `1,234` にする。送る件数の確認で桁を読み違えないように。
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// ログ欄の見出しのボタンと右クリックのメニューで頼むこと。
#[derive(Clone, Copy)]
enum LogAction {
    Style(LogStyle),
    Wrap(bool),
    OpenFile,
    OpenFolder,
    CopyAll,
}

/// ログに出す、メタデータ欄で選んだものの名前。
fn selection_name(sel: &MetaSelection) -> String {
    match sel {
        MetaSelection::Group(g) => g.clone(),
        MetaSelection::Row(g, i) => format!("{g} row {}", i + 1),
    }
}

/// ログ用のミリ秒表記。
/// スロットの表示中の画像のフル解像度を読み始める。現像を頼んだ画像は現像する。
fn request_full(
    loader: &Loader,
    rules: &Arc<crate::colormap::Rules>,
    next_id: &mut u64,
    s: &mut Slot,
) {
    let Content::Image(shown) = &s.content else {
        return;
    };
    let request = *next_id;
    *next_id += 1;
    let bytes = match shown.developed {
        true => shown.info.developed_bytes(),
        false => None,
    };
    s.full_request = Some((request, bytes.unwrap_or_else(|| shown.info.full_bytes())));
    loader.request(Job {
        slot: s.id,
        request,
        path: shown.path.clone(),
        thumb: false,
        full: true,
        develop: shown.developed,
        fit_side: None,
        look: Some(look_of(rules, s)),
    });
}

/// スロット `s` の画像の読み込みに当てる色の表。
fn look_of(rules: &Arc<crate::colormap::Rules>, s: &Slot) -> crate::colormap::Look {
    crate::colormap::Look {
        rules: rules.clone(),
        choice: s.color.clone(),
    }
}

fn ms(d: Duration) -> String {
    format!("{:.1} ms", d.as_secs_f64() * 1000.0)
}

fn color_name(c: ColorModel) -> &'static str {
    match c {
        ColorModel::Gray => "Gray",
        ColorModel::GrayAlpha => "Gray + alpha",
        ColorModel::Rgb => "RGB",
        ColorModel::Rgba => "RGBA",
    }
}

/// 書き出し先の名前の元。
fn folder_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| "images".into(), |n| n.to_string_lossy().into_owned())
}

/// 書き出し先の名前の元。`data.zip` の中なら `data-export` のように拡張子を除く。
fn zip_stem(zip: &Path) -> String {
    zip.file_stem()
        .map_or_else(|| "images".into(), |n| n.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turning_a_tool_off_returns_to_the_arrow_or_hand_last_chosen() {
        assert!(toggled(Tool::Pan, Tool::Pan, Tool::PixelProbe) == Tool::PixelProbe);
        assert!(toggled(Tool::PixelProbe, Tool::Pan, Tool::PixelProbe) == Tool::Pan);
        assert!(toggled(Tool::Roi, Tool::Browse, Tool::Roi) == Tool::Browse);
    }

    #[test]
    fn the_hand_key_switches_between_hand_and_arrow() {
        assert!(toggled(Tool::Browse, Tool::Browse, Tool::Pan) == Tool::Pan);
        assert!(toggled(Tool::Pan, Tool::Pan, Tool::Pan) == Tool::Browse);
        assert!(toggled(Tool::Roi, Tool::Browse, Tool::Pan) == Tool::Pan);
    }

    #[test]
    fn the_zoom_key_switches_between_zoom_and_arrow() {
        assert!(toggled(Tool::Pan, Tool::Pan, Tool::Zoom) == Tool::Zoom);
        assert!(toggled(Tool::Zoom, Tool::Zoom, Tool::Zoom) == Tool::Browse);
        assert!(toggled(Tool::PixelProbe, Tool::Zoom, Tool::PixelProbe) == Tool::Zoom);
    }

    #[test]
    fn the_saved_tool_comes_back_as_the_same_tool() {
        for t in [Tool::Browse, Tool::Pan, Tool::Zoom] {
            assert!(base_tool(saved_tool(t)) == t);
        }
    }

    #[test]
    fn the_start_tool_setting_wins_over_the_last_tool() {
        use crate::settings::StartTool;
        assert_eq!(StartTool::Last.tool(BaseTool::Zoom), BaseTool::Zoom);
        assert_eq!(StartTool::Select.tool(BaseTool::Zoom), BaseTool::Select);
        assert_eq!(StartTool::Hand.tool(BaseTool::Select), BaseTool::Hand);
    }
    #[test]
    fn file_counts_are_grouped_by_thousands() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1234), "1,234");
        assert_eq!(thousands(1234567), "1,234,567");
    }

    #[test]
    fn metadata_key_column_fits_the_widest_key_when_there_is_room() {
        assert_eq!(key_column_width(80.0, 300.0), 80.0);
    }

    #[test]
    fn metadata_key_column_is_capped_to_a_share_of_the_panel() {
        assert_eq!(key_column_width(500.0, 200.0), 200.0 * KEY_COLUMN_SHARE);
    }

    #[test]
    fn cine_frame_rate_comes_from_frame_time_first() {
        let mut m = vw_core::Metadata::default();
        m.push("DICOM", "Cine rate", "15");
        assert_eq!(frame_rate(&m), Some(15.0));
        m.push("DICOM", "Frame time (ms)", "33.333\\33.333");
        assert!((frame_rate(&m).unwrap() - 30.0).abs() < 0.01);
        assert_eq!(frame_rate(&vw_core::Metadata::default()), None);
    }

    #[test]
    fn animation_frame_rate_comes_from_the_average_frame_time() {
        let mut m = vw_core::Metadata::default();
        m.push("Animation", "Frame time (ms)", "50.0");
        assert_eq!(frame_rate(&m), Some(20.0));
    }

    #[test]
    fn stepping_image_slots_skips_folder_slots() {
        // フォルダ, フォルダ, 画像, 画像, 画像
        let images = [false, false, true, true, true];
        assert_eq!(image_slot_step(&images, 2, 1, true), Some(3));
        assert_eq!(image_slot_step(&images, 2, -1, true), Some(4));
        assert_eq!(image_slot_step(&images, 4, 1, true), Some(2));
    }

    #[test]
    fn stepping_image_slots_without_wrap_stops_at_the_last_image() {
        let images = [false, true, true];
        assert_eq!(image_slot_step(&images, 2, 1, false), None);
        assert_eq!(image_slot_step(&images, 1, -1, false), None);
        assert_eq!(image_slot_step(&images, 1, 5, false), Some(2));
    }

    #[test]
    fn stepping_image_slots_with_no_other_image_does_nothing() {
        assert_eq!(image_slot_step(&[false, true, false], 1, 1, true), None);
    }

    #[test]
    fn wheel_steps_images_in_a_chunk_slot_even_when_slots_are_tiled() {
        assert_eq!(wheel_step(true, false, 4), WheelStep::Image);
    }

    #[test]
    fn wheel_does_nothing_on_a_single_image_slot_when_slots_are_tiled() {
        assert_eq!(wheel_step(false, false, 4), WheelStep::Nothing);
    }

    #[test]
    fn wheel_moves_to_the_next_slot_when_one_of_several_is_shown() {
        assert_eq!(wheel_step(false, true, 4), WheelStep::Slot);
        assert_eq!(wheel_step(false, true, 1), WheelStep::Image);
    }

    #[test]
    fn nearest_match_prefers_the_closest_image_and_then_the_later_one() {
        let paths: Vec<PathBuf> = ["a", "b", "c", "d", "e"].map(PathBuf::from).into();
        let only = |names: &'static [&str]| move |p: &Path| names.iter().any(|n| p == Path::new(n));
        assert_eq!(nearest_match(&paths, 2, only(&["c"])), Some(2));
        assert_eq!(nearest_match(&paths, 2, only(&["b", "d"])), Some(3));
        assert_eq!(nearest_match(&paths, 2, only(&["a", "e"])), Some(4));
        assert_eq!(nearest_match(&paths, 2, only(&[])), None);
    }

    #[test]
    fn step_wraps_around_both_ends() {
        assert_eq!(wrap_step(0, 3, 1), 1);
        assert_eq!(wrap_step(2, 3, 1), 0);
        assert_eq!(wrap_step(0, 3, -1), 2);
        assert_eq!(wrap_step(0, 0, 1), 0);
    }

    #[test]
    fn closing_slot_before_active_keeps_same_slot_active() {
        // [a, b, c] で c がアクティブ。a を閉じると [b, c] になり、c は添字 1。
        assert_eq!(active_after_close(2, 0, 2), 1);
    }

    #[test]
    fn closing_active_slot_selects_next_or_last() {
        assert_eq!(active_after_close(1, 1, 2), 1);
        assert_eq!(active_after_close(2, 2, 2), 1);
    }

    #[test]
    fn closing_slot_after_active_keeps_index() {
        assert_eq!(active_after_close(0, 2, 2), 0);
    }

    fn view(id: u64, shown: bool, loading: bool) -> SlotView {
        SlotView { id, shown, loading }
    }

    #[test]
    fn metadata_follows_the_active_slot_with_an_image() {
        let slots = [view(0, true, false), view(1, true, false)];
        assert_eq!(metadata_source(&slots, 1, Some(0)), Some(1));
    }

    #[test]
    fn metadata_stays_on_previous_slot_while_new_slot_loads() {
        let slots = [view(0, true, false), view(1, false, true)];
        assert_eq!(metadata_source(&slots, 1, Some(0)), Some(0));
    }

    #[test]
    fn empty_slot_that_is_not_loading_has_no_metadata() {
        let slots = [view(0, true, false), view(1, false, false)];
        assert_eq!(metadata_source(&slots, 1, Some(0)), None);
    }

    #[test]
    fn closed_previous_slot_leaves_metadata_empty_while_loading() {
        let slots = [view(1, false, true)];
        assert_eq!(metadata_source(&slots, 0, Some(0)), None);
    }

    #[test]
    fn metadata_is_grouped_in_first_seen_order() {
        let e = |g: &str, k: &str, v: &str| (g.to_string(), k.to_string(), v.to_string());
        let entries = vec![
            e("PNG", "Size", "1 x 1"),
            e("Text", "Title", "t"),
            e("PNG", "Bit depth", "8"),
        ];
        let groups = group_metadata(&entries);
        assert_eq!(
            groups,
            vec![
                ("PNG", vec![("Size", "1 x 1"), ("Bit depth", "8")]),
                ("Text", vec![("Title", "t")]),
            ]
        );
    }
}
