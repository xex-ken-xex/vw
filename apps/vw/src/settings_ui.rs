//! 設定画面。VSCode のように、検索欄の語で項目を絞り込める。
//!
//! 値を変えたらその場で反映・保存する（呼び出し側が [`Response::changed`] を見て行う）。
//! 「適用」ボタンを置かないのは、変更の結果を見ながら調整できるようにするため。

use std::sync::{Arc, Mutex};

use eframe::egui::{self, Align, Color32, Event, RichText};
use egui_phosphor::regular as icon;

use crate::i18n::{tr, tr_text, tr1};
use crate::keymap::{
    Action, KeyCombo, KeyGroup, Keymap, Os, Refusal, Scope, is_modifier, os_conflict,
};
use crate::layout::{SlotLayout, WheelScroll};
use vw_quality::Thresholds;

use crate::file_order::{FileKey, Kind, Mix};
use crate::settings::{
    CalibrationApply, ColorFormat, ColorNode, CustomPalette, DarkScaling, FitsCalibration,
    FitsCurve, FitsStretch, FlatMatch, FlatNormalize, Fullscreen, FullscreenMode, GaugeSide,
    HeaderClick, HeadingStyle, Labels, Language, LoadInto, LoadModifier, LogSettings, LogStyle,
    MonitorSettings, OutputDepth, PathDisplay, SearchGroup, Settings, SkyCoordinates, StartTool,
    ThemeChoice, Tree, Viewer, parse_hex_color,
};
use crate::slideshow::{DROP_WINDOW_RANGE, EndMode, FPS_RANGE};
use crate::sort::SortKey;
use crate::viewer::ScaleFilter;
use crate::viewer::chrome::{self, Chip, Edge};
use crate::wall_bar::{Side, WallBar, WallPart};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Appearance,
    Viewer,
    Display,
    Tree,
    Behavior,
    Metadata,
    Labels,
    Datasets,
    Fullscreen,
    Pipeline,
    Fits,
    Netcdf,
    Dicom,
    SendApps,
    DicomSend,
    Log,
    Quality,
    Reports,
    Ai,
    Map,
    Sky,
    Stitch,
    Repair,
    Keys,
}

impl Section {
    const ALL: [Section; 24] = [
        Section::Appearance,
        Section::Viewer,
        Section::Display,
        Section::Tree,
        Section::Behavior,
        Section::Metadata,
        Section::Labels,
        Section::Datasets,
        Section::Fullscreen,
        Section::Pipeline,
        Section::Fits,
        Section::Netcdf,
        Section::Dicom,
        Section::SendApps,
        Section::DicomSend,
        Section::Log,
        Section::Quality,
        Section::Reports,
        Section::Ai,
        Section::Map,
        Section::Sky,
        Section::Stitch,
        Section::Repair,
        Section::Keys,
    ];

    fn title(self) -> &'static str {
        match self {
            Section::Appearance => "Appearance",
            Section::Viewer => "Viewer",
            Section::Display => "Display",
            Section::Tree => "Folder tree",
            Section::Behavior => "Behavior",
            Section::Metadata => "Metadata window",
            Section::Labels => "Flags and tags",
            Section::Datasets => "Datasets",
            Section::Fullscreen => "Fullscreen slideshow",
            Section::Pipeline => "Pixel pipeline",
            Section::Fits => "Astronomy images (FITS)",
            Section::Netcdf => "Earth science data (NetCDF, HDF)",
            Section::Dicom => "Medical images (DICOM)",
            Section::SendApps => "Send to apps",
            Section::DicomSend => "DICOM sending",
            Section::Log => "Log",
            Section::Quality => "Quality evaluation",
            Section::Reports => "Reports and graphs",
            Section::Ai => "AI tags",
            Section::Map => "Map",
            Section::Sky => "Sky chart",
            Section::Stitch => "Stitching images",
            Section::Repair => "Read files with format errors",
            Section::Keys => "Keyboard shortcuts",
        }
    }
}

/// 設定項目 1 つ。`widget` は値を編集する部品を描き、変更があれば true を返す。
/// 設定ファイルに保存せず、起動するたびに既定に戻る項目の [`Item::key`]。設定ファイルの場所の代わりに
/// これを項目の名前の横に出し、保存されないことが分かるようにする。
const UNTIL_RESTART: &str = "(until restart, not saved)";

struct Item {
    section: Section,
    /// 設定ファイルでの場所。
    key: &'static str,
    title: &'static str,
    description: &'static str,
    widget: fn(&mut Settings, &mut egui::Ui, Language) -> bool,
}

const ITEMS: &[Item] = &[
    Item {
        section: Section::Appearance,
        key: "appearance.theme",
        title: "Theme",
        description: "Follow the OS dark/light setting, or always use one.",
        widget: theme_widget,
    },
    Item {
        section: Section::Appearance,
        key: "appearance.language",
        title: "Language",
        description: "Language of menus and labels.",
        widget: language_widget,
    },
    Item {
        section: Section::Appearance,
        key: "appearance.ui_scale",
        title: "UI scale",
        description: "Size of text and icons.",
        widget: scale_widget,
    },
    Item {
        section: Section::Appearance,
        key: "appearance.compact",
        title: "Compact windows",
        description: "Reduce padding to show more information.",
        widget: compact_widget,
    },
    Item {
        section: Section::Viewer,
        key: "viewer.background",
        title: "Background color",
        description: "Color behind images (#RRGGBB). Leave empty for the theme default.",
        widget: background_widget,
    },
    Item {
        section: Section::Viewer,
        key: "viewer.full_image_limit_mb",
        title: "Full-resolution memory limit",
        description: "Memory used for full-resolution images (MB). Beyond this, images are shown from 512 px thumbnails until memory frees up.",
        widget: limit_widget,
    },
    Item {
        section: Section::Viewer,
        key: "viewer.suggest_full_image_limit",
        title: "Suggest raising the memory limit",
        description: "When images or frames do not fit in the full-resolution memory limit and the computer has free memory, a bar above the images offers to raise the limit.",
        widget: suggest_limit_widget,
    },
    Item {
        section: Section::Viewer,
        key: "viewer.image_size_limit_mb",
        title: "Image size limit",
        description: "Memory one image may take to decode (MB). A file whose header claims a larger image is not opened, so a broken header cannot exhaust memory.",
        widget: image_size_limit_widget,
    },
    Item {
        section: Section::Viewer,
        key: "viewer.layout",
        title: "Slot layout",
        description: "How slots are arranged. Auto fits every slot on one page up to the Auto layout maximum; a fixed grid shows the rest on further pages (Page Up / Page Down).",
        widget: layout_widget,
    },
    Item {
        section: Section::Viewer,
        key: "viewer.custom_layout",
        title: "Custom layout",
        description: "Columns x rows used by the Custom layout in the View menu.",
        widget: custom_layout_widget,
    },
    Item {
        section: Section::Viewer,
        key: "viewer.auto_layout_max",
        title: "Auto layout maximum",
        description: "Largest grid (columns x rows) the Auto layout uses. More slots than this go on further pages, so slots do not get too small.",
        widget: auto_layout_max_widget,
    },
    Item {
        section: Section::Viewer,
        key: "viewer.page_wheel",
        title: "Wheel scroll amount",
        description: "How far the wheel over the page bar, or Shift+wheel over the slots, moves the slots when they are split into pages: one slot, half a page or one page. The page buttons and Page Up / Page Down always turn one page.",
        widget: page_wheel_widget,
    },
    Item {
        section: Section::Viewer,
        key: "viewer.slideshow_fps",
        title: "Slideshow speed",
        description: "Frames per second of the slideshow. The play bar of a maximized slot changes and remembers it.",
        widget: fps_widget,
    },
    Item {
        section: Section::Viewer,
        key: "viewer.slideshow_end",
        title: "Slideshow end",
        description: "What happens after the last image: start over, stop, or play backwards.",
        widget: end_mode_widget,
    },
    Item {
        section: Section::Viewer,
        key: "viewer.slideshow_drop_window_secs",
        title: "Dropped frames period",
        description: "The play bar shows how many frames were skipped (not decoded in time) during this many last seconds.",
        widget: drop_window_widget,
    },
    Item {
        section: Section::Viewer,
        key: "wall_bar.show",
        title: "Bar under the slots",
        description: "Show a thin bar under the slot area with the commands for all the slots of the folder: playback of the selected slot, file order, how mixed file types are ordered, layout and pages.",
        widget: wall_bar_show_widget,
    },
    Item {
        section: Section::Viewer,
        key: "wall_bar.left",
        title: "Parts of the bar under the slots",
        description: "Drag a part onto the left or right end of the bar to place it, and drag it within the bar to reorder. Drag it off to hide it. When Pages is hidden, the page bar floats at the bottom right of the slots; when Playback is hidden, the play bar appears under a maximized slot.",
        widget: wall_bar_widget,
    },
    Item {
        section: Section::Viewer,
        key: "slot_bar.top",
        title: "Slot header and bottom bar",
        description: "Drag a part onto the header or the bottom bar to place it, and drag it within an edge to reorder. Drag it off to hide it. Lists and the compare switches fit only the bottom bar. The bottom bar appears when the mouse is in the lower quarter of a slot; parts that do not apply to the image are not shown.",
        widget: slot_bar_widget,
    },
    Item {
        section: Section::Viewer,
        key: "viewer.keep_view",
        title: "Keep zoom when stepping",
        description: "Keep the zoom and position when moving to the previous or next image in a slot that holds several images (a folder, frames or a series). DICOM images always keep them.",
        widget: keep_view_widget,
    },
    Item {
        section: Section::Viewer,
        key: "viewer.develop_raw",
        title: "Develop RAW in the background",
        description: "Camera RAW files first show the preview JPEG embedded by the camera, then are developed from the sensor data in the background and replaced (a film icon is shown on the slot meanwhile). When off, develop from the right-click menu.",
        widget: develop_raw_widget,
    },
    Item {
        section: Section::Viewer,
        key: "viewer.keep_raw_preview",
        title: "Keep the RAW preview after developing",
        description: "After a camera RAW is developed, keep the camera's embedded preview too, so the J key or the JPEG / RAW mark on the slot header switches between them. Uses more memory while both are kept.",
        widget: keep_raw_preview_widget,
    },
    Item {
        section: Section::Viewer,
        key: "viewer.start_tool",
        title: "Tool at startup",
        description: "The tool selected when vw starts: the one used when vw was last closed, or always the same one. Select drags an image to a folder, Hand moves the view, Zoom zooms.",
        widget: start_tool_widget,
    },
    Item {
        section: Section::Viewer,
        key: "viewer.magnify_filter",
        title: "Zoom-in interpolation",
        description: "How an image enlarged on screen is drawn. Nearest neighbor shows each pixel as a sharp square with its original value; linear blends neighboring pixels smoothly.",
        widget: magnify_filter_widget,
    },
    Item {
        section: Section::Viewer,
        key: "viewer.minify_filter",
        title: "Zoom-out interpolation",
        description: "How an image shrunk on screen is drawn. Linear averages pixels smoothly; nearest neighbor picks single pixels, keeping original values but showing jagged edges and moire.",
        widget: minify_filter_widget,
    },
    Item {
        section: Section::Viewer,
        key: "similar.burst_seconds",
        title: "Burst interval",
        description: "Shots from the same camera taken within this many seconds of each other are one group of similar images (a burst), shown with the same link mark in the slot header. 0 groups only shots taken in the same second.",
        widget: similar_burst_widget,
    },
    Item {
        section: Section::Viewer,
        key: "similar.similar_bits",
        title: "Look-alike tolerance",
        description: "How different two images may look and still be grouped as similar, as the number of differing bits of their 64-bit fingerprint. 0 groups only near-identical copies; around 10 also groups the same scene resized, recompressed or slightly re-exposed.",
        widget: similar_bits_widget,
    },
    Item {
        section: Section::Display,
        key: "display.monitors",
        title: "Monitors",
        description: "For each monitor, draw 16-bit images (PNG, TIFF, FITS, developed RAW...) with 10-bit or 12-bit or more gradation, or dither them when reducing them to 8 bits so smooth gradients show no bands. Applies to the one large image (1x1, maximized) and the fullscreen slideshow. The depth takes effect from the next start. 12-bit or more draws on a 16-bit float surface, which Windows sends at the monitor's signal depth.",
        widget: monitors_widget,
    },
    Item {
        section: Section::Tree,
        key: "tree.sort",
        title: "Sort order",
        description: "Order of the folders in the tree and of the folder and ZIP slots. Folders always come before files. Images are ordered by the file order below.",
        widget: sort_widget,
    },
    Item {
        section: Section::Tree,
        key: "tree.sort_descending",
        title: "Descending",
        description: "Reverse the folder order (Z to A, newest first).",
        widget: descending_widget,
    },
    Item {
        section: Section::Tree,
        key: "file_sort.key",
        title: "File order",
        description: "Order of the image slots, also used for previous/next image, when file types are mixed in one line. Date of the data uses the time a photo was taken, the study date of DICOM and DATE-OBS of FITS, and the modified date for other files. Files with the same name and a different extension stay next to each other.",
        widget: file_key_widget,
    },
    Item {
        section: Section::Tree,
        key: "file_sort.descending",
        title: "Files in descending order",
        description: "Reverse the file order (Z to A, newest first).",
        widget: file_descending_widget,
    },
    Item {
        section: Section::Tree,
        key: "file_sort.mix",
        title: "When file types are mixed",
        description: "Mixed in one line: order every file by the file order above. Grouped by type: photos, DICOM, FITS and other images in this order, each by its own order below.",
        widget: file_mix_widget,
    },
    Item {
        section: Section::Tree,
        key: "file_sort.photo",
        title: "Order of photos",
        description: "JPEG, WebP and camera RAW, when grouped by type.",
        widget: photo_order_widget,
    },
    Item {
        section: Section::Tree,
        key: "file_sort.dicom",
        title: "Order of DICOM",
        description: "When grouped by type. Date of the data orders by study date, then series number, then instance number. The images inside a series slot are always in instance number order.",
        widget: dicom_order_widget,
    },
    Item {
        section: Section::Tree,
        key: "file_sort.fits",
        title: "Order of FITS",
        description: "When grouped by type. Date of the data is DATE-OBS.",
        widget: fits_order_widget,
    },
    Item {
        section: Section::Tree,
        key: "file_sort.other",
        title: "Order of other images",
        description: "PNG, BMP, TIFF, GIF and others, when grouped by type.",
        widget: other_order_widget,
    },
    Item {
        section: Section::Tree,
        key: "tree.confirm_every",
        title: "Confirm large loads",
        description: "Ask before continuing each time the number of loaded images reaches the chunk size.",
        widget: confirm_widget,
    },
    Item {
        section: Section::Tree,
        key: "tree.confirm_chunk",
        title: "Chunk size",
        description: "Number of images to load before asking again.",
        widget: chunk_widget,
    },
    Item {
        section: Section::Tree,
        key: "tree.load_into",
        title: "Load folders into",
        description: "Put each image of the current folder into its own slot, or all of them into one slot that steps through them.",
        widget: load_into_widget,
    },
    Item {
        section: Section::Tree,
        key: "tree.other_load_modifier",
        title: "Key for the other way",
        description: "Hold this key while loading a folder to load it the other way.",
        widget: other_load_modifier_widget,
    },
    Item {
        section: Section::Tree,
        key: "tree.click_expands",
        title: "Expand on click",
        description: "Clicking a folder name also expands it, like Explorer. When off, only the arrow expands or collapses.",
        widget: click_expands_widget,
    },
    Item {
        section: Section::Behavior,
        key: "behavior.header_click",
        title: "Group heading click",
        description: "What clicking a group heading (such as File in the metadata window) does. The arrow always expands or collapses.",
        widget: header_click_widget,
    },
    Item {
        section: Section::Behavior,
        key: "behavior.auto_reload",
        title: "Auto reload",
        description: "Watch open folders. New images appear in the tree and folder slots, a slot showing the last image moves to the newest one, and overwritten images are reloaded.",
        widget: auto_reload_widget,
    },
    Item {
        section: Section::Behavior,
        key: "behavior.archive_dir",
        title: "Archive extraction folder",
        description: "Folder where archives (ZIP, 7z, tar and so on) are extracted while they are open (a vw-archives folder is made inside it). Leave empty for the OS temporary folder. Archives already open stay where they are until closed.",
        widget: archive_dir_widget,
    },
    Item {
        section: Section::Behavior,
        key: "behavior.archive_size_limit_gb",
        title: "Archive size limit",
        description: "Archives larger than this when extracted (GB) are extracted only after you confirm. Archives that do not fit in the free space of the extraction folder are not extracted.",
        widget: archive_size_limit_widget,
    },
    Item {
        section: Section::Behavior,
        key: "behavior.archive_threads",
        title: "Archive extraction threads",
        description: "How many files of a ZIP or 7z are extracted at the same time. 0 uses the number of CPU cores (up to 8). Solid 7z and tar files are extracted one file at a time whatever this says.",
        widget: archive_threads_widget,
    },
    Item {
        section: Section::Metadata,
        key: "metadata.path",
        title: "Path",
        description: "What the Path row of the metadata window shows: the full path (its head is left out when it does not fit) or only the file name. Hover the row to see the full path.",
        widget: path_display_widget,
    },
    Item {
        section: Section::Metadata,
        key: "metadata.hidden",
        title: "Hidden items",
        description: "Items and groups hidden from the metadata window. Right-click an item or a group heading in the window to hide it; press the x here to show it again. The eye button at the top of the window shows hidden items faint for a while.",
        widget: hidden_widget,
    },
    Item {
        section: Section::Metadata,
        key: "metadata.groups",
        title: "Your groups",
        description: "Groups you made by right-clicking items and choosing Add to group. They are shown at the top of the window, one per line as name = group/item; group/item. Edit a line to rename a group or reorder its items, delete it to remove the group.",
        widget: metadata_groups_widget,
    },
    Item {
        section: Section::Metadata,
        key: "metadata.heading_style",
        title: "Group headings",
        description: "How group headings such as File stand out from the items under them.",
        widget: heading_style_widget,
    },
    Item {
        section: Section::Metadata,
        key: "metadata.remember_open",
        title: "Remember open groups",
        description: "Keep groups you closed closed at the next start. When off, every group starts open.",
        widget: remember_open_widget,
    },
    Item {
        section: Section::Metadata,
        key: "metadata.color_format",
        title: "Color values",
        description: "How the color of a pixel is written next to a probe cross and when it is copied: R G B numbers or a color code (#RRGGBB; 16-bit images use four digits per color).",
        widget: probe_color_widget,
    },
    Item {
        section: Section::Labels,
        key: "labels.tags",
        title: "Tags",
        description: "Tags you can put on images, separated by commas. The first nine are put on with the keys 1 to 9 in tagging mode.",
        widget: tags_widget,
    },
    Item {
        section: Section::Labels,
        key: "labels.advance",
        title: "Next image after labeling",
        description: "Move to the next image after putting a flag or tag on an image in tagging mode.",
        widget: advance_widget,
    },
    Item {
        section: Section::Labels,
        key: "labels.export_strip_location",
        title: "Remove the location when exporting",
        description: "The first value of \"Remove the location\" in Export images (Ctrl+E): blank out the GPS position and place names in the copied files.",
        widget: export_strip_location_widget,
    },
    Item {
        section: Section::Datasets,
        key: "dataset.roots",
        title: "Dataset folders",
        description: "Folders searched for datasets (folders with a search catalog), one per line. Subfolders are searched too.",
        widget: dataset_roots_widget,
    },
    Item {
        section: Section::Datasets,
        key: "dataset.fields",
        title: "Dataset fields",
        description: "Fields you fill in for each dataset besides the name, memo and tags (such as where the data came from), separated by commas. They can be used as search conditions.",
        widget: dataset_fields_widget,
    },
    Item {
        section: Section::Datasets,
        key: "dataset.search_groups",
        title: "Search groups",
        description: "Sets of metadata keys offered in the advanced search, one per line as name = key; key; key. Picking one adds an \"equals\" condition for each key, so you only type the values. Keys are tag numbers (0010,0020) or names (PatientID); put kind: in front to limit the kind (exif:Model).",
        widget: search_groups_widget,
    },
    Item {
        section: Section::Datasets,
        key: "dataset.saved_searches",
        title: "Saved searches",
        description: "Searches saved with a name from the Datasets window (Save search...). Opening one from Saved searches the catalogs again, so the results always include datasets added or updated since.",
        widget: saved_searches_widget,
    },
    Item {
        section: Section::Datasets,
        key: "dataset.event_gap_hours",
        title: "Event: pause",
        description: "When grouping a dataset by events, a pause in shooting longer than this starts a new event. Around 18 hours keeps a trip with nights in between together and splits separate days out.",
        widget: event_gap_widget,
    },
    Item {
        section: Section::Datasets,
        key: "dataset.event_distance_km",
        title: "Event: distance",
        description: "When grouping a dataset by events, a shot taken farther than this from the previous shot with a position starts a new event. 0 splits by time only.",
        widget: event_distance_widget,
    },
    Item {
        section: Section::Datasets,
        key: "duplicates.ignore_names",
        title: "Duplicate finder: names not compared",
        description: "Regular expression for file names that the duplicate finder (Tools menu) leaves out, such as thumbnail caches the OS writes. Files vw writes (labels, AI tags, search catalogs) and the recycle bin are always left out, so tagging a copy does not make it differ.",
        widget: duplicate_ignore_widget,
    },
    Item {
        section: Section::Datasets,
        key: "duplicates.min_file_bytes",
        title: "Duplicate finder: smallest file",
        description: "Files smaller than this are not compared on their own (they are still compared as part of a folder). Tiny files such as empty text files are the same everywhere and would only fill the list.",
        widget: duplicate_min_size_widget,
    },
    Item {
        section: Section::Datasets,
        key: "duplicates.follow_delay_ms",
        title: "Duplicate finder: wait before comparing",
        description: "After you click another folder or choose another file, the duplicate finder waits this long before comparing, so that stepping through the tree with the arrow keys does not start a comparison for every folder.",
        widget: duplicate_delay_widget,
    },
    Item {
        section: Section::Log,
        key: "log.style",
        title: "Look",
        description: "Normal shows the time and the message in the usual font. Terminal shows the time since start and the message in a monospace font on black. Also switchable at the top right of the log.",
        widget: log_style_widget,
    },
    Item {
        section: Section::Log,
        key: "log.file",
        title: "Write to a file",
        description: "Also write every log line with its date, time and level to a file in the logs folder next to the settings file, one file per start. Takes effect at the next start.",
        widget: log_file_widget,
    },
    Item {
        section: Section::Log,
        key: "log.keep_files",
        title: "Log files kept",
        description: "How many log files to keep. Older ones are deleted at start.",
        widget: log_keep_widget,
    },
    Item {
        section: Section::Log,
        key: "log.wrap",
        title: "Wrap long lines",
        description: "Wrap long log lines at the width of the log. When off, scroll sideways to read them. Also switchable at the top right of the log.",
        widget: log_wrap_widget,
    },
    Item {
        section: Section::Log,
        key: UNTIL_RESTART,
        title: "Log file read errors in detail until restart",
        description: "Until vw is restarted, write to the log every place in a file's metadata that could not be read and what was wrong with it, one line each (also in the log file), and show why a file could not be opened in the log too. For DICOM files the line has the tag, its VR and length but never the value, since values can hold patient information. Off again at the next start; not saved in the settings file.",
        widget: read_problems_widget,
    },
    Item {
        section: Section::Quality,
        key: "roi.color_format",
        title: "ROI color values",
        description: "How the mean color of an ROI on a color image is written: R G B numbers or a color code (#RRGGBB; 16-bit images use four digits per color).",
        widget: roi_color_widget,
    },
    Item {
        section: Section::Reports,
        key: "report.theme",
        title: "Look of reports and graphs",
        description: "The look of written reports (HTML), graph images and comparison pictures copied to the clipboard. Every look has a title, a legend, axis names with units, the file name and image size, the date and time, a table of values and a caption.",
        widget: report_theme_widget,
    },
    Item {
        section: Section::Viewer,
        key: "contours.levels",
        title: "Contour levels",
        description: "Levels of the contour lines drawn over gray images, separated by commas. Levels below the median are drawn dashed.",
        widget: contour_levels_widget,
    },
    Item {
        section: Section::Viewer,
        key: "contours.mode",
        title: "Contour levels are",
        description: "Multiples of the noise: each level is the median plus that many times the noise (1.4826 x the median distance from the median) of the shown plane. Pixel values: each level is drawn as written.",
        widget: contour_mode_widget,
    },
    Item {
        section: Section::Viewer,
        key: "contours.color",
        title: "Contour color",
        description: "Color of the contour lines (#RRGGBB).",
        widget: contour_color_widget,
    },
    Item {
        section: Section::Viewer,
        key: "contours.width",
        title: "Contour line width",
        description: "Width of the contour lines in points.",
        widget: contour_width_widget,
    },
    Item {
        section: Section::Fits,
        key: "moments.orders",
        title: "Moment maps to make",
        description: "Which moment maps are chosen at first in Make moment maps: 0 = integrated intensity, 1 = velocity, 2 = velocity spread.",
        widget: moment_orders_widget,
    },
    Item {
        section: Section::Fits,
        key: "moments.clip",
        title: "Moment map threshold",
        description: "Only values above the median plus this many times the noise are summed into moment maps. 0 sums every value.",
        widget: moment_clip_widget,
    },
    Item {
        section: Section::Reports,
        key: "measure.open_profile",
        title: "Open the line graph after drawing a line",
        description: "When a line is drawn with the measure tool, open the Line profile window that shows the values along it.",
        widget: open_profile_widget,
    },
    Item {
        section: Section::Reports,
        key: "measure.open_spectrum",
        title: "Open the spectrum after placing a cross on a cube",
        description: "When a cross is placed on a plane of a FITS cube with the pixel probe, open the Spectrum at cross positions window that shows the values of that point on every plane.",
        widget: open_spectrum_widget,
    },
    Item {
        section: Section::Reports,
        key: "measure.roi_bins",
        title: "Bins of the ROI histogram",
        description: "How many bins the histogram of the ROI graph splits the values into. For integer values whose range is this or smaller, each value gets its own bin.",
        widget: roi_bins_widget,
    },
    Item {
        section: Section::Reports,
        key: "measure.band_stat",
        title: "Value of each column in the ROI band profile",
        description: "Which value of each column (each row for a top-to-bottom band) of the ROI the band profile draws: the mean, the max or the min. Mean shows the level of the whole width; max and min show peaks and dips that a wide ROI would average away. The buttons in the ROI graph window change this setting too.",
        widget: band_stat_widget,
    },
    Item {
        section: Section::Quality,
        key: "quality.psnr",
        title: "PSNR verdict",
        description: "Peak signal-to-noise ratio against the reference image, in dB. Higher is better.",
        widget: quality_psnr_widget,
    },
    Item {
        section: Section::Quality,
        key: "quality.ssim",
        title: "SSIM verdict",
        description: "Structural similarity against the reference image, 0 to 1. Higher is better.",
        widget: quality_ssim_widget,
    },
    Item {
        section: Section::Quality,
        key: "quality.snr",
        title: "SNR verdict",
        description: "Signal-to-noise ratio of the target ROI (mean / standard deviation). Higher is better.",
        widget: quality_snr_widget,
    },
    Item {
        section: Section::Quality,
        key: "quality.cnr",
        title: "CNR verdict",
        description: "Contrast-to-noise ratio between the target and background ROIs. Higher is better.",
        widget: quality_cnr_widget,
    },
    Item {
        section: Section::Quality,
        key: "quality.sharpness",
        title: "Sharpness verdict",
        description: "Variance of the Laplacian over the whole image. Blur lowers it.",
        widget: quality_sharpness_widget,
    },
    Item {
        section: Section::Ai,
        key: "ai.general_threshold",
        title: "General tag threshold",
        description: "Confidence (0 to 1) a general tag needs to be added. Lower adds more tags.",
        widget: ai_general_widget,
    },
    Item {
        section: Section::Ai,
        key: "ai.character_threshold",
        title: "Character tag threshold",
        description: "Confidence (0 to 1) a character tag needs to be added.",
        widget: ai_character_widget,
    },
    Item {
        section: Section::Ai,
        key: "ai.face_threshold",
        title: "Face match threshold",
        description: "Similarity (0 to 1) a face needs to be named as a registered person. Higher means fewer but surer matches.",
        widget: ai_face_widget,
    },
    Item {
        section: Section::Ai,
        key: "ai.excluded_tags",
        title: "Excluded tags",
        description: "Tags never added even when the tagger finds them, one per line. Right-click a tag in the metadata window to add it here.",
        widget: ai_excluded_widget,
    },
    Item {
        section: Section::Ai,
        key: "ai.threads",
        title: "Inference threads",
        description: "CPU threads used by the tagger. 0 lets ONNX Runtime decide.",
        widget: ai_threads_widget,
    },
    Item {
        section: Section::Ai,
        key: "ai.face_known_color",
        title: "Frame color of known faces",
        description: "Color of the frame and name of faces matched to a registered person (#RRGGBB).",
        widget: face_known_color_widget,
    },
    Item {
        section: Section::Ai,
        key: "ai.face_unknown_color",
        title: "Frame color of unknown faces",
        description: "Color of the frame of faces not matched to anyone (#RRGGBB).",
        widget: face_unknown_color_widget,
    },
    Item {
        section: Section::Fullscreen,
        key: "fullscreen.mode",
        title: "Mode",
        description: "Show the images folder by folder, or keep showing the newest file under the folder and switch as soon as a new one arrives (for tethered shooting).",
        widget: fullscreen_mode_widget,
    },
    Item {
        section: Section::Fullscreen,
        key: "fullscreen.sort",
        title: "Sort by",
        description: "Order of the folders and of the images in each folder.",
        widget: fullscreen_sort_widget,
    },
    Item {
        section: Section::Fullscreen,
        key: "fullscreen.folders_descending",
        title: "Folders descending",
        description: "Go through the folders in reverse order (Z to A, newest first).",
        widget: folders_descending_widget,
    },
    Item {
        section: Section::Fullscreen,
        key: "fullscreen.files_descending",
        title: "Images descending",
        description: "Show the images in each folder in reverse order (Z to A, newest first).",
        widget: files_descending_widget,
    },
    Item {
        section: Section::Fullscreen,
        key: "fullscreen.interval_secs",
        title: "Interval",
        description: "Seconds before moving on to the next image. 0 moves only with the keys. Animations and multi-frame images play at the file's speed before moving on; with 0 only their first frame is shown.",
        widget: interval_widget,
    },
    Item {
        section: Section::Fullscreen,
        key: "fullscreen.loop_at_end",
        title: "Start over at the end",
        description: "After the last image, go back to the first one instead of stopping.",
        widget: loop_at_end_widget,
    },
    Item {
        section: Section::Fullscreen,
        key: "fullscreen.show_path",
        title: "Show path",
        description: "Show the path from the folder and the position in the folder at the bottom right.",
        widget: show_path_widget,
    },
    Item {
        section: Section::Fullscreen,
        key: "fullscreen.path_color",
        title: "Path color",
        description: "Color of the path text (#RRGGBB).",
        widget: path_color_widget,
    },
    Item {
        section: Section::Fullscreen,
        key: "fullscreen.path_opacity",
        title: "Path opacity",
        description: "Opacity of the path text (%).",
        widget: path_opacity_widget,
    },
    Item {
        section: Section::Fullscreen,
        key: "fullscreen.path_size",
        title: "Path text size",
        description: "Size of the path text.",
        widget: path_size_widget,
    },
    Item {
        section: Section::Pipeline,
        key: "pipeline.color_node",
        title: "Color map stage",
        description: "Insert the color map stage into the pixel pipeline of gray images from the start, for the kinds of images turned on below. The stage turns brightness into colors and also changes the slot; probe, ROI and analysis values stay the file values. Each slot can still turn it on or off and pick another color map (right-click, Image menu, or the stage in the pixel pipeline).",
        widget: pipeline_color_node_widget,
    },
    Item {
        section: Section::Pipeline,
        key: "pipeline.fits",
        title: "FITS images",
        description: "Astronomy images: insert the color map stage from the start, and its color map.",
        widget: pipeline_fits_widget,
    },
    Item {
        section: Section::Pipeline,
        key: "pipeline.asdf",
        title: "ASDF images",
        description: "Astronomy images in ASDF (such as Roman): insert the color map stage from the start, and its color map. Black and white, row order and the missing color follow the FITS settings.",
        widget: pipeline_asdf_widget,
    },
    Item {
        section: Section::Pipeline,
        key: "pipeline.netcdf",
        title: "NetCDF data",
        description: "Grids of earth science data (weather, climate, ocean): insert the color map stage from the start, and its color map.",
        widget: pipeline_netcdf_widget,
    },
    Item {
        section: Section::Pipeline,
        key: "pipeline.dicom",
        title: "DICOM images",
        description: "Gray DICOM images other than the subtypes below (CT, MR, X-ray and so on): insert the color map stage from the start, and its color map.",
        widget: pipeline_dicom_widget,
    },
    Item {
        section: Section::Pipeline,
        key: "pipeline.dicom.supplemental_palette",
        title: "Supplemental Palette colors",
        description: "Some gray DICOM images carry a color table for part of their values (Supplemental Palette, such as overlays of fused or functional images). Show those values in the table's colors; the other values stay gray and still follow the window. The probe shows both the value and its color. The key for it is unassigned by default (Key bindings).",
        widget: pipeline_supplemental_widget,
    },
    Item {
        section: Section::Pipeline,
        key: "pipeline.dicom.pt",
        title: "DICOM PT",
        description: "PET images (Modality PT): insert the color map stage from the start, and its color map. Hot Iron, PET and Hot Metal Blue are the palettes defined by the DICOM standard.",
        widget: pipeline_pt_widget,
    },
    Item {
        section: Section::Pipeline,
        key: "pipeline.gray",
        title: "Other gray images",
        description: "Gray images in other formats (16-bit PNG, TIFF and so on): insert the color map stage from the start, and its color map.",
        widget: pipeline_gray_widget,
    },
    Item {
        section: Section::Pipeline,
        key: "pipeline.gauge_side",
        title: "Color scale",
        description: "Where the color scale (the colors with the values of black, white and between) is shown inside the slot. Show or hide it with the button in the left tool column or the G key. Drag its ends to change the black and white values of that slot.",
        widget: pipeline_gauge_side_widget,
    },
    Item {
        section: Section::Pipeline,
        key: "pipeline.gauge_on_gray",
        title: "Color scale on gray images",
        description: "Also show the color scale on gray images without a color map, to read the values of black and white.",
        widget: pipeline_gauge_gray_widget,
    },
    Item {
        section: Section::Pipeline,
        key: "pipeline.palettes",
        title: "Custom color maps",
        description: "Your own color maps, one per line: a name, =, then colors as position (0 to 1) and #rrggbb separated by ;. Colors between are blended. Example: Ice = 0 #000000; 0.5 #0080ff; 1 #ffffff",
        widget: pipeline_palettes_widget,
    },
    Item {
        section: Section::Pipeline,
        key: "check.auto_stretch_background",
        title: "Auto stretch for viewing",
        description: "Values used when the A key adds the auto stretch node to a slot: the sky background (median) is made this bright and black is set that many times the noise below the background. Without the same curve for RGB, each channel is stretched on its own, so a sky with a color cast looks gray. Values are the shown brightness from 0 to 1.",
        widget: check_auto_stretch_widget,
    },
    Item {
        section: Section::Pipeline,
        key: "check.clipping_high",
        title: "Clipping warning",
        description: "Values used when the O key adds the clipping warning node to a slot: at or above the upper value is blown out (red when all channels are, yellow when only some are), at or below the lower value is crushed (blue). Values are the shown brightness from 0 to 1.",
        widget: check_clipping_widget,
    },
    Item {
        section: Section::Pipeline,
        key: "check.peaking_threshold",
        title: "Focus peaking",
        description: "Values used when the K key adds the focus peaking node to a slot: sharp edges whose fine brightness change is above the threshold are painted, and the rest is darkened by the dimming amount. A lower threshold paints more edges.",
        widget: check_peaking_widget,
    },
    Item {
        section: Section::Pipeline,
        key: "check.color_vision",
        title: "Color vision simulation",
        description: "The type of color vision used when the color vision simulation node is added from the Image menu or its key (Machado et al. 2009).",
        widget: check_color_vision_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.stretch",
        title: "First black and white",
        description: "How the black and white points are chosen when an image opens. Percentiles uses the percentiles below; zscale (as in ds9 and astropy) looks at the values around the sky background; Minimum to maximum often leaves sky images almost black; Symmetric around zero puts zero in the middle, for radio images with negative values and velocity maps (white is the white percentile of the absolute values, black its negative).",
        widget: fits_stretch_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.low_percent",
        title: "Black percentile",
        description: "With Percentiles, this percent of the pixels are drawn black (%).",
        widget: fits_low_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.high_percent",
        title: "White percentile",
        description: "With Percentiles, pixels above this percent are drawn white (%). With Symmetric around zero, the same percent of the absolute values.",
        widget: fits_high_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.curve",
        title: "Curve between black and white",
        description: "How the values between black and white are brightened. Linear keeps them in proportion; asinh, Logarithm and Square root lift faint parts such as nebulae while keeping bright stars from turning white (strongest first).",
        widget: fits_curve_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.flip_rows",
        title: "Turn upside down",
        description: "Show the first row of the file at the bottom, as the FITS standard and ds9 do. Only for files without ROWORDER; files that say TOP-DOWN or BOTTOM-UP are always shown that way.",
        widget: fits_flip_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.demosaic",
        title: "Color from the Bayer pattern",
        description: "Turn images from color cameras (with BAYERPAT) into color. When off, they are shown as the gray mosaic stored in the file.",
        widget: fits_demosaic_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.same_window_for_planes",
        title: "Same black and white for all planes",
        description: "In cubes (such as radio spectral cubes), choose black and white once from all planes, so that planes can be compared. When off, each plane gets its own.",
        widget: fits_same_window_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.missing_color",
        title: "Color of missing pixels",
        description: "Pixels without a value (BLANK or NaN, such as outside a radio telescope's field) are drawn in this color, which is kept when a color map is applied.",
        widget: fits_missing_color_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.beam",
        title: "Beam",
        description: "Draw the beam (BMAJ, BMIN and BPA, the resolution of radio images) as an ellipse at the bottom left of the image.",
        widget: fits_beam_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.spectrum_graph",
        title: "Spectra as graphs",
        description: "Draw data with only one axis (spectra) as a line graph against frequency, velocity or wavelength. When off, they are shown as an image one pixel high.",
        widget: fits_spectrum_graph_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.table_graph",
        title: "Spectrum tables as graphs first",
        description: "Tables with a wavelength (or frequency) column and a flux column open as a spectrum graph instead of as a table. Either way, the slot's right-click menu switches between the two.",
        widget: fits_table_graph_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.mosaic",
        title: "Detector mosaics as one image",
        description: "Files from cameras with several detectors (each HDU has DETSEC) open as one image with the detectors put in place. The overscan level (BIASSEC) of each amplifier is subtracted and the gaps are drawn in the missing color. Single detectors can still be chosen from the slot's right-click menu (HDU).",
        widget: fits_mosaic_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.mosaic_max_megapixels",
        title: "Largest detector mosaic",
        description: "Mosaics larger than this are reduced by averaging 2 x 2 pixels until they fit. The sky coordinates at the cursor are still read from the WCS of each detector.",
        widget: fits_mosaic_max_megapixels_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.sky_coordinates",
        title: "Sky coordinates at the cross",
        description: "How the right ascension and declination of the pixel are written at the cross and at the cursor, for images with a WCS in the header. Copying a cross always gives decimal degrees.",
        widget: fits_sky_coordinates_widget,
    },
    Item {
        section: Section::Netcdf,
        key: "netcdf.stretch",
        title: "First black and white",
        description: "How the black and white points are chosen when a variable opens, from its values after scale_factor and add_offset. Percentiles uses the percentiles below; Symmetric around zero puts zero in the middle, for anomalies and winds.",
        widget: netcdf_stretch_widget,
    },
    Item {
        section: Section::Netcdf,
        key: "netcdf.low_percent",
        title: "Black percentile",
        description: "With Percentiles, this percent of the pixels are drawn black (%).",
        widget: netcdf_low_widget,
    },
    Item {
        section: Section::Netcdf,
        key: "netcdf.high_percent",
        title: "White percentile",
        description: "With Percentiles, pixels above this percent are drawn white (%). With Symmetric around zero, the same percent of the absolute values.",
        widget: netcdf_high_widget,
    },
    Item {
        section: Section::Netcdf,
        key: "netcdf.same_window_for_planes",
        title: "Same black and white for all planes",
        description: "Choose black and white once from all times and levels of a variable, so that they can be compared. When off, each plane gets its own. Each variable has its own.",
        widget: netcdf_same_window_widget,
    },
    Item {
        section: Section::Netcdf,
        key: "netcdf.north_up",
        title: "North up",
        description: "Turn data whose latitudes go from south to north upside down, so that north is at the top. Data without coordinates are shown in the order of the file.",
        widget: netcdf_north_up_widget,
    },
    Item {
        section: Section::Netcdf,
        key: "netcdf.missing_color",
        title: "Color of missing pixels",
        description: "Pixels without a value (_FillValue, missing_value or outside valid_range, such as land in sea data) are drawn in this color, which is kept when a color map is applied.",
        widget: netcdf_missing_color_widget,
    },
    Item {
        section: Section::Netcdf,
        key: "netcdf.show_coordinates",
        title: "Show coordinates",
        description: "Show the latitude and longitude (and the time or level of the plane) at the probe cross, use kilometers along measurement lines, dates or levels in the ROI graph per frame, and the extent of the data on the map. Projected grids (such as Lambert or polar stereographic) and rotated poles are turned into latitude and longitude.",
        widget: netcdf_show_coordinates_widget,
    },
    Item {
        section: Section::Netcdf,
        key: "netcdf.rotate_longitude",
        title: "Longitudes from -180 to 180",
        description: "Turn grids whose longitudes go from 0 to 360 degrees so that they start at -180 degrees, like a map. Pixel positions in graphs and CSV then follow the turned grid.",
        widget: netcdf_rotate_longitude_widget,
    },
    Item {
        section: Section::Netcdf,
        key: "netcdf.auto_anomaly",
        title: "Anomalies around zero",
        description: "Show anomaly variables (\"anom\" in the name, \"anomaly\" in standard_name or long_name, or a valid_range symmetric around zero) with zero in the middle and the blue-white-red color map (coolwarm).",
        widget: netcdf_auto_anomaly_widget,
    },
    Item {
        section: Section::Netcdf,
        key: "netcdf.hdf_extensions",
        title: "Extensions opened as HDF",
        description: "Regular expression for the extensions (without the dot, case-insensitive) of HDF5 and HDF4 files to open, such as satellite data. Which of the two a file is, or NetCDF-4 inside, is decided from its first bytes. .nc files are always opened. The default opens h5, hdf5, he5, hdf, hdf4, h4 and he2.",
        widget: hdf_extensions_widget,
    },
    Item {
        section: Section::Fits,
        key: "subframes.fwhm_ratio",
        title: "Subframe rejection",
        description: "Limits for rejecting subframes in the Subframes window. FWHM and star count are compared with the median of the folder: a frame is rejected when its FWHM is over that many times the median (blurred by seeing or focus), its eccentricity is over the limit (trailed stars), it has fewer stars than that share of the median (clouds), or its background is brighter than the median by that many times the noise (twilight, the moon).",
        widget: subframes_limits_widget,
    },
    Item {
        section: Section::Fits,
        key: "subframes.blink_fps",
        title: "Blink speed",
        description: "Images per second when the Subframes window plays the aligned images one after another.",
        widget: subframes_fps_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.calibration.apply",
        title: "Dark and flat",
        description: "When dark, flat and bias masters that fit an opened light frame are found, apply them before the colors and the stretch. The slot shows a mark, and Apply dark and flat (right-click or a key) shows the image without them to compare.",
        widget: calib_apply_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.calibration.search_nearby",
        title: "Look near the opened folder",
        description: "Look for masters in the opened folder, its parent, and folders named darks, flats, biases, darkflats, calibration or masters next to them (as N.I.N.A. and Siril arrange them).",
        widget: calib_nearby_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.calibration.library",
        title: "Calibration library",
        description: "Folders where masters are kept and reused across nights, one per line. Subfolders are searched too.",
        widget: calib_library_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.calibration.use_dark",
        title: "Use darks",
        description: "Subtract a master dark from the light.",
        widget: calib_use_dark_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.calibration.use_flat",
        title: "Use flats",
        description: "Divide the light by a master flat.",
        widget: calib_use_flat_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.calibration.use_bias",
        title: "Use biases",
        description: "Subtract a master bias from the flat (when there is no dark flat) and from the light (when there is no dark).",
        widget: calib_use_bias_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.calibration.exposure_tolerance_secs",
        title: "Exposure difference allowed",
        description: "A dark is used only when its EXPTIME differs from the light's by at most this (seconds).",
        widget: calib_exposure_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.calibration.temperature_tolerance",
        title: "Temperature difference allowed",
        description: "A dark is used only when its CCD-TEMP (or SET-TEMP) differs from the light's by at most this (°C). Files without a temperature are not compared.",
        widget: calib_temperature_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.calibration.match_gain_offset",
        title: "Match GAIN and OFFSET",
        description: "Use only darks and biases with the light's GAIN and OFFSET, when both files have them.",
        widget: calib_gain_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.calibration.dark_scaling",
        title: "Darks of another exposure",
        description: "Same exposure only is the usual way, because the amp glow of CMOS sensors does not grow with the exposure. Scale by exposure stretches a dark of another exposure after removing the bias (needs a bias or a constant bias).",
        widget: calib_scaling_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.calibration.flat_match",
        title: "Choosing flats",
        description: "Flats must have the light's size, binning and FILTER. With Same night too, they must also be taken the same night (noon to noon).",
        widget: calib_flat_match_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.calibration.flat_normalize",
        title: "Flat normalized by",
        description: "The flat is divided by this value so that it is about 1.",
        widget: calib_normalize_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.calibration.equalize_cfa",
        title: "Even out color flats",
        description: "Normalize the flat of a color camera separately for each position of the Bayer pattern, which removes the color cast of the flat panel.",
        widget: calib_equalize_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.calibration.synthetic_bias",
        title: "Constant bias",
        description: "A value subtracted instead of a master bias when there is none (for example 2048). Empty: nothing.",
        widget: calib_synthetic_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.calibration.build_masters",
        title: "Build masters from single frames",
        description: "When only single darks, flats, biases or dark flats are found, stack them into a master in the background (sigma-clipped mean) and keep it in the calibration-cache folder next to the settings file. Lights are shown as they are until it is ready. Single frames are never changed.",
        widget: calib_build_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.calibration.master_rejection_sigma",
        title: "Rejection when building masters",
        description: "Values further than this many sigma from the median of each pixel (cosmic rays, satellite trails) are left out of the built master.",
        widget: calib_rejection_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.calibration.hot_pixels",
        title: "Fill hot pixels",
        description: "Pixels of the master dark brighter than their neighbours by the sigma below are filled in the light with the median of their neighbours (of the same color on a color camera). Needs a dark.",
        widget: calib_hot_widget,
    },
    Item {
        section: Section::Fits,
        key: "fits.calibration.hot_pixel_sigma",
        title: "Hot pixel threshold",
        description: "How far above its neighbours in the master dark a pixel must be to count as hot, in sigma.",
        widget: calib_hot_sigma_widget,
    },
    Item {
        section: Section::Dicom,
        key: "dicom.probe_extensions",
        title: "Extensions to check for DICOM",
        description: "Regular expression for the extensions (without the dot, empty for no extension, case-insensitive) of files whose first bytes are read to see if they are DICOM. .dcm, .dicom and .dic files are always shown as DICOM. The default checks files with no extension, only digits, dcm, dicom or ima.",
        widget: probe_extensions_widget,
    },
    Item {
        section: Section::DicomSend,
        key: "dicom_send.ae_title",
        title: "My AE title",
        description: "AE title vw uses when sending (Calling AE). Up to 16 of A-Z, 0-9, space, _ and -.",
        widget: ae_title_widget,
    },
    Item {
        section: Section::DicomSend,
        key: "dicom_send.timeout_secs",
        title: "Timeout",
        description: "Seconds to wait for a destination to connect and answer.",
        widget: send_timeout_widget,
    },
    Item {
        section: Section::Map,
        key: "map.enabled",
        title: "Use the map",
        description: "Show the map window (View > Map) with the places where photos were taken. The map pictures are downloaded from the server below while the window is open, so this is off until you turn it on. While it is off, View > Map asks first and turns it on if you agree.",
        widget: map_enabled_widget,
    },
    Item {
        section: Section::Map,
        key: "map.tile_url",
        title: "Map picture URL",
        description: "Where the map pictures (tiles) come from. {z}, {x} and {y} are replaced with the tile number. The default is the standard map of OpenStreetMap; follow the terms of the provider you use.",
        widget: map_tile_url_widget,
    },
    Item {
        section: Section::Map,
        key: "map.attribution",
        title: "Map credit",
        description: "Credit shown at the bottom right of the map. Map providers require it to be visible.",
        widget: map_attribution_widget,
    },
    Item {
        section: Section::Map,
        key: "map.attribution_url",
        title: "Map credit link",
        description: "Page opened by clicking the credit.",
        widget: map_attribution_url_widget,
    },
    Item {
        section: Section::Sky,
        key: "sky.enabled",
        title: "Use the sky chart",
        description: "Show the sky chart (View > Sky chart), which draws where astronomy images (FITS) point on a chart of the stars. It uses no network.",
        widget: sky_enabled_widget,
    },
    Item {
        section: Section::Sky,
        key: "sky.certain_color",
        title: "Frame color of known ranges",
        description: "Solid frame of images whose header has a WCS, so the range is known (#RRGGBB).",
        widget: sky_certain_color_widget,
    },
    Item {
        section: Section::Sky,
        key: "sky.approximate_color",
        title: "Frame color of estimated ranges",
        description: "Dotted frame of images with only the mount position (RA and DEC), sized from FOCALLEN and XPIXSZ with north up, and the cross of images without them (#RRGGBB).",
        widget: sky_approximate_color_widget,
    },
    Item {
        section: Section::Stitch,
        key: "stitch.blend",
        title: "Blending the overlaps",
        description: "How overlapping images are joined. Feather: each image fades out toward its edges, so seams and small brightness steps do not show. Top: the later image simply covers the earlier one, keeping every pixel as it was taken.",
        widget: stitch_blend_widget,
    },
    Item {
        section: Section::Stitch,
        key: "stitch.projection",
        title: "Projection",
        description: "How the whole mosaic is laid out. Automatic: flat tiles and sky images are placed by shifting, turning and scaling (affine); photos with perspective from turning the camera are put on a plane (projective), or on a cylinder when they span more than 120 degrees. A cylinder needs the focal length, from the EXIF 35 mm equivalent or estimated from the overlaps.",
        widget: stitch_projection_widget,
    },
    Item {
        section: Section::Stitch,
        key: "stitch.features",
        title: "Matching feature points",
        description: "When to look for corners that look alike in both images. They find pairs that overlap only a little or are turned a lot. When the overlap does not match: only pairs the overlap search missed (pairs already found keep their result). Always: both ways for every pair, keeping the surer one (slower). Never: only the overlap search. Images of stars without a WCS are matched by star patterns either way.",
        widget: stitch_features_widget,
    },
    Item {
        section: Section::Stitch,
        key: "stitch.match_brightness",
        title: "Match the brightness of photos",
        description: "Scale the brightness of each 8-bit photo so overlapping images agree (exposure differences between shots). Measured values (16-bit images, FITS) are never changed.",
        widget: stitch_match_brightness_widget,
    },
    Item {
        section: Section::Stitch,
        key: "stitch.same_area_percent",
        title: "Shots of the same area",
        description: "Images that overlap by at least this share of the smaller image count as shots of the same area. Only one of them is used, and the window lets you choose which (the sharpest is chosen first).",
        widget: stitch_same_area_widget,
    },
    Item {
        section: Section::Stitch,
        key: "stitch.max_megapixels",
        title: "Largest stitched image",
        description: "Pixel count limit of the stitched image, in megapixels. A larger result is scaled down to fit; it is never scaled up.",
        widget: stitch_max_megapixels_widget,
    },
    Item {
        section: Section::Repair,
        key: "repair.tiff_strip_byte_counts",
        title: "TIFF: missing StripByteCounts",
        description: "Read uncompressed TIFF files that omit the required StripByteCounts tag (some industrial CT projections), taking the strip size from width x height x bits. These files break the format, so a reader can misbehave on them: turn this on at your own risk. Off: such files fail to open and the log names this setting.",
        widget: repair_tiff_widget,
    },
];

/// AE タイトルの入力欄。正しくない間は赤枠にして設定に入れない（保存もしない）。
/// 打っている途中の文字を設定とは別に持つのは、1 文字ごとに検査で弾くと、
/// 小文字を打ってから直すといった途中の状態を作れなくなるため。
fn ae_title_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    let id = ui.scope_id().with("ae_title_draft");
    let mut draft = ui
        .data(|d| d.get_temp::<String>(id))
        .unwrap_or_else(|| s.dicom_send.ae_title.clone());
    let valid = vw_dicom::net::valid_ae_title(&draft);
    let r = ui.add(
        egui::TextEdit::singleline(&mut draft)
            .desired_width(160.0)
            .text_color_opt((!valid).then_some(Color32::from_rgb(230, 80, 80))),
    );
    if !valid {
        ui.painter().rect_stroke(
            r.rect,
            2.0,
            egui::Stroke::new(1.0, Color32::from_rgb(230, 80, 80)),
            egui::StrokeKind::Outside,
        );
    }
    let mut changed = false;
    if vw_dicom::net::valid_ae_title(&draft) && draft != s.dicom_send.ae_title {
        s.dicom_send.ae_title = draft.clone();
        changed = true;
    }
    if !r.has_focus() && vw_dicom::net::valid_ae_title(&draft) {
        draft = s.dicom_send.ae_title.clone();
    }
    ui.data_mut(|d| d.insert_temp(id, draft));
    changed
}

fn map_enabled_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.map.enabled, tr(lang, "Enabled"))
        .changed()
}

fn map_tile_url_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    checked_text(ui, "map.tile_url", &mut s.map.tile_url, 420.0, |t| {
        crate::map_tiles::valid_template(t)
    })
}

fn map_attribution_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    checked_text(ui, "map.attribution", &mut s.map.attribution, 320.0, |t| {
        !t.trim().is_empty()
    })
}

fn map_attribution_url_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    checked_text(
        ui,
        "map.attribution_url",
        &mut s.map.attribution_url,
        320.0,
        |t| t.starts_with("https://") || t.starts_with("http://"),
    )
}

/// 正しい値のときだけ設定に入れる入力欄（[`ae_title_widget`] と同じ考え方）。
fn checked_text(
    ui: &mut egui::Ui,
    key: &str,
    value: &mut String,
    width: f32,
    valid: impl Fn(&str) -> bool,
) -> bool {
    let id = ui.scope_id().with((key, "draft"));
    let mut draft = ui
        .data(|d| d.get_temp::<String>(id))
        .unwrap_or_else(|| value.clone());
    let ok = valid(&draft);
    let red = Color32::from_rgb(230, 80, 80);
    let r = ui.add(
        egui::TextEdit::singleline(&mut draft)
            .desired_width(width)
            .text_color_opt((!ok).then_some(red)),
    );
    if !ok {
        ui.painter().rect_stroke(
            r.rect,
            2.0,
            egui::Stroke::new(1.0, red),
            egui::StrokeKind::Outside,
        );
    }
    let mut changed = false;
    if ok && draft != *value {
        *value = draft.clone();
        changed = true;
    }
    if !r.has_focus() && ok {
        draft = value.clone();
    }
    ui.data_mut(|d| d.insert_temp(id, draft));
    changed
}

fn send_timeout_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    use crate::settings::DicomSend;
    let r = ui.add(
        egui::DragValue::new(&mut s.dicom_send.timeout_secs)
            .range(DicomSend::TIMEOUT_RANGE)
            .suffix(" s"),
    );
    (r.changed() && !r.dragged()) || r.drag_stopped()
}

fn fullscreen_mode_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.fullscreen.mode;
    ui.horizontal(|ui| {
        for mode in FullscreenMode::ALL {
            ui.radio_value(&mut s.fullscreen.mode, mode, tr(lang, mode.title()));
        }
    });
    s.fullscreen.mode != before
}

fn fullscreen_sort_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.fullscreen.sort;
    vw_ui::menu::combo("fullscreen_sort")
        .selected_text(tr(lang, before.title()))
        .show_ui(ui, |ui| {
            for key in SortKey::ALL {
                ui.selectable_value(&mut s.fullscreen.sort, key, tr(lang, key.title()));
            }
        });
    s.fullscreen.sort != before
}

fn folders_descending_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.fullscreen.folders_descending, tr(lang, "Enabled"))
        .changed()
}

fn files_descending_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.fullscreen.files_descending, tr(lang, "Enabled"))
        .changed()
}

fn interval_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let r = ui.add(
        egui::DragValue::new(&mut s.fullscreen.interval_secs)
            .range(Fullscreen::INTERVAL_RANGE)
            .speed(0.1)
            .max_decimals(1)
            .suffix(tr(lang, " s")),
    );
    (r.changed() && !r.dragged()) || r.drag_stopped()
}

fn loop_at_end_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.fullscreen.loop_at_end, tr(lang, "Enabled"))
        .changed()
}

fn show_path_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.fullscreen.show_path, tr(lang, "Enabled"))
        .changed()
}

fn path_color_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    hex_color_widget(&mut s.fullscreen.path_color, Color32::GRAY, ui)
}

fn face_known_color_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    hex_color_widget(&mut s.ai.face_known_color, Color32::GREEN, ui)
}

fn face_unknown_color_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    hex_color_widget(&mut s.ai.face_unknown_color, Color32::YELLOW, ui)
}

fn stitch_blend_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.stitch.blend;
    ui.horizontal(|ui| {
        for blend in crate::settings::StitchBlend::ALL {
            ui.radio_value(
                &mut s.stitch.blend,
                blend,
                tr(lang, crate::stitch::blend_title(blend.blend())),
            );
        }
    });
    s.stitch.blend != before
}

fn stitch_projection_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.stitch.projection;
    ui.horizontal_wrapped(|ui| {
        for p in crate::settings::StitchProjection::ALL {
            ui.radio_value(&mut s.stitch.projection, p, tr(lang, p.title()));
        }
    });
    s.stitch.projection != before
}

fn stitch_features_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.stitch.features;
    ui.horizontal_wrapped(|ui| {
        for f in crate::settings::StitchFeatures::ALL {
            ui.radio_value(&mut s.stitch.features, f, tr(lang, f.title()));
        }
    });
    s.stitch.features != before
}

fn stitch_match_brightness_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.stitch.match_brightness, tr(lang, "Enabled"))
        .changed()
}

fn stitch_same_area_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    use crate::settings::StitchSettings as S;
    percent_widget(&mut s.stitch.same_area_percent, S::SAME_AREA_RANGE, ui)
}

fn stitch_max_megapixels_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    use crate::settings::StitchSettings as S;
    let mut changed = false;
    ui.horizontal(|ui| {
        let r = ui.add(
            egui::DragValue::new(&mut s.stitch.max_megapixels)
                .range(S::MEGAPIXELS_RANGE)
                .speed(1.0)
                .max_decimals(0),
        );
        changed |= (r.changed() && !r.dragged()) || r.drag_stopped();
        ui.label(tr(lang, "megapixels"));
    });
    changed
}

fn repair_tiff_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.repair.tiff_strip_byte_counts, tr(lang, "Enabled"))
        .changed()
}

fn sky_enabled_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.sky.enabled, tr(lang, "Enabled"))
        .changed()
}

fn sky_certain_color_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    hex_color_widget(&mut s.sky.certain_color, Color32::YELLOW, ui)
}

fn sky_approximate_color_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    hex_color_widget(&mut s.sky.approximate_color, Color32::RED, ui)
}

/// `#RRGGBB` の色を、色の見本のボタンと文字の欄で変える。
fn hex_color_widget(value: &mut String, fallback: Color32, ui: &mut egui::Ui) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let mut color = parse_hex_color(value).unwrap_or(fallback);
        if ui.color_edit_button_srgba(&mut color).changed() {
            *value = format!("#{:02x}{:02x}{:02x}", color.r(), color.g(), color.b());
            changed = true;
        }
        let r = ui.add(egui::TextEdit::singleline(value).desired_width(80.0));
        // 打ちかけの値（"#80" など）は保存しない。読み直したときに既定値へ戻されてしまうため。
        if r.changed() && parse_hex_color(value).is_some() {
            changed = true;
        }
    });
    changed
}

fn path_opacity_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    let r = ui.add(
        egui::DragValue::new(&mut s.fullscreen.path_opacity)
            .range(Fullscreen::OPACITY_RANGE)
            .suffix(" %"),
    );
    (r.changed() && !r.dragged()) || r.drag_stopped()
}

fn path_size_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    let r = ui.add(
        egui::DragValue::new(&mut s.fullscreen.path_size)
            .range(Fullscreen::PATH_SIZE_RANGE)
            .speed(0.2)
            .max_decimals(0),
    );
    (r.changed() && !r.dragged()) || r.drag_stopped()
}

/// 全画面スライドショーの準備の画面に、設定画面と同じ項目を並べる。変わったら true。
pub fn fullscreen_items_ui(ui: &mut egui::Ui, settings: &mut Settings) -> bool {
    let lang = settings.appearance.language;
    let mut changed = false;
    for item in ITEMS.iter().filter(|i| i.section == Section::Fullscreen) {
        item_frame(ui, |ui| {
            title_line(ui, tr(lang, item.title), item.key);
            ui.weak(tr(lang, item.description));
            changed |= (item.widget)(settings, ui, lang);
        });
    }
    changed
}

/// つないでいるモニタと、設定にだけあるモニタ（今は外れている）を並べ、10bit とディザを切り替える。
fn monitors_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let system = crate::displays::cached();
    let surface = crate::deep::surface();
    if system.displays.is_empty() {
        ui.weak(tr(lang, "The monitors cannot be listed here."));
    }
    let mut rows: Vec<(String, String, MonitorSettings)> = system
        .displays
        .iter()
        .map(|d| {
            let mut m = s.display.monitor(&d.id);
            m.name.clone_from(&d.name);
            (d.label(), crate::displays::signal_text(d, lang), m)
        })
        .collect();
    rows.extend(
        s.display
            .monitors
            .iter()
            .filter(|m| !system.displays.iter().any(|d| d.id == m.id))
            .map(|m| {
                let label = if m.name.is_empty() { &m.id } else { &m.name };
                (
                    label.clone(),
                    tr(lang, "(not connected)").to_owned(),
                    m.clone(),
                )
            }),
    );
    let mut changed = false;
    for (label, detail, mut m) in rows {
        ui.horizontal(|ui| {
            let before = (m.depth, m.dither);
            egui::ComboBox::from_id_salt(("monitor-depth", &m.id))
                .selected_text(tr(lang, m.depth.title()))
                .show_ui(ui, |ui| {
                    for depth in OutputDepth::ALL {
                        ui.selectable_value(&mut m.depth, depth, tr(lang, depth.title()));
                    }
                });
            ui.checkbox(&mut m.dither, tr(lang, "Dithering"));
            ui.label(label);
            if !detail.is_empty() {
                ui.weak(detail);
            }
            if (m.depth, m.dither) != before {
                s.display.set(m);
                changed = true;
            }
        });
    }
    let mut started = tr1(
        lang,
        "This start: {}.",
        &crate::app::display_ui::surface_text(surface, lang),
    );
    let asked = s.display.deepest();
    if asked > surface.depth() {
        started.push(' ');
        started.push_str(&tr1(
            lang,
            "Restart vw to draw {}; if this line does not change, see Help > System information.",
            tr(lang, asked.title()),
        ));
    }
    ui.weak(started);
    changed
}

fn theme_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.appearance.theme;
    ui.horizontal(|ui| {
        for (choice, label) in [
            (ThemeChoice::System, "System"),
            (ThemeChoice::Dark, "Dark"),
            (ThemeChoice::Light, "Light"),
        ] {
            ui.radio_value(&mut s.appearance.theme, choice, tr(lang, label));
        }
    });
    s.appearance.theme != before
}

fn language_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    let before = s.appearance.language;
    vw_ui::menu::combo("language")
        .selected_text(before.native_name())
        .show_ui(ui, |ui| {
            for l in Language::ALL {
                ui.selectable_value(&mut s.appearance.language, l, l.native_name());
            }
        });
    s.appearance.language != before
}

fn scale_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    use crate::settings::Appearance;
    let r = ui.add(
        egui::DragValue::new(&mut s.appearance.ui_scale)
            .range(Appearance::MIN_SCALE..=Appearance::MAX_SCALE)
            .speed(0.01)
            .fixed_decimals(2),
    );
    // ドラッグ中は反映しない。倍率が変わるとつまんでいる部品自体が動いてしまうため、離したときに反映する。
    (r.changed() && !r.dragged()) || r.drag_stopped()
}

fn compact_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.appearance.compact, tr(lang, "Enabled"))
        .changed()
}

fn limit_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    let r = ui.add(
        egui::DragValue::new(&mut s.viewer.full_image_limit_mb)
            .range(Viewer::LIMIT_RANGE_MB)
            .speed(64.0)
            .suffix(" MB"),
    );
    // ドラッグ中に反映すると、値が下がるたびに画像を捨てて読み直してしまうため、離したときに反映する。
    (r.changed() && !r.dragged()) || r.drag_stopped()
}

fn image_size_limit_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    let r = ui.add(
        egui::DragValue::new(&mut s.viewer.image_size_limit_mb)
            .range(Viewer::IMAGE_SIZE_RANGE_MB)
            .speed(64.0)
            .suffix(" MB"),
    );
    (r.changed() && !r.dragged()) || r.drag_stopped()
}

/// レイアウトの選択肢に出す名前。
pub fn layout_title(layout: SlotLayout, lang: Language) -> String {
    match layout {
        SlotLayout::Auto => tr(lang, "Auto").to_owned(),
        SlotLayout::Grid { cols, rows } => format!("{cols} x {rows}"),
    }
}

fn layout_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.viewer.layout;
    let custom = s.viewer.custom_layout;
    vw_ui::menu::combo("viewer_layout")
        .selected_text(layout_title(before, lang))
        .show_ui(ui, |ui| {
            for layout in SlotLayout::PRESETS {
                ui.selectable_value(&mut s.viewer.layout, layout, layout_title(layout, lang));
            }
            if !SlotLayout::PRESETS.contains(&custom) {
                let text = format!("{} ({})", tr(lang, "Custom"), layout_title(custom, lang));
                ui.selectable_value(&mut s.viewer.layout, custom, text);
            }
        });
    s.viewer.layout != before
}

/// 列数と行数の入力欄。変えたら `true`。
fn grid_input(layout: &mut SlotLayout, ui: &mut egui::Ui) -> bool {
    let SlotLayout::Grid { mut cols, mut rows } = *layout else {
        return false;
    };
    let side = 1..=SlotLayout::MAX_SIDE;
    let changed = ui
        .horizontal(|ui| {
            let c = ui.add(egui::DragValue::new(&mut cols).range(side.clone()));
            ui.label("x");
            let r = ui.add(egui::DragValue::new(&mut rows).range(side));
            c.changed() || r.changed()
        })
        .inner;
    if changed {
        *layout = SlotLayout::grid(cols, rows);
    }
    changed
}

fn auto_layout_max_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    grid_input(&mut s.viewer.auto_layout_max, ui)
}

fn custom_layout_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    let old = s.viewer.custom_layout;
    if !grid_input(&mut s.viewer.custom_layout, ui) {
        return false;
    }
    // カスタムを選んでいる間は、マス目を変えたらすぐ画面に反映する。
    if s.viewer.layout == old {
        s.viewer.layout = s.viewer.custom_layout;
    }
    true
}

/// スライドショーの FPS の入力欄。再生バーと設定画面で同じものを使う。
pub fn fps_input(fps: &mut f32) -> egui::DragValue<'_> {
    egui::DragValue::new(fps)
        .range(FPS_RANGE)
        .speed(0.2)
        .max_decimals(1)
        .suffix(" fps")
}

fn fps_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    ui.add(fps_input(&mut s.viewer.slideshow_fps)).changed()
}

fn drop_window_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.add(
        egui::DragValue::new(&mut s.viewer.slideshow_drop_window_secs)
            .range(DROP_WINDOW_RANGE)
            .suffix(tr(lang, " s")),
    )
    .changed()
}

fn similar_burst_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.add(
        egui::DragValue::new(&mut s.similar.burst_seconds)
            .range(crate::settings::SimilarSettings::BURST_RANGE)
            .suffix(tr(lang, " s")),
    )
    .changed()
}

fn similar_bits_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    ui.add(
        egui::DragValue::new(&mut s.similar.similar_bits)
            .range(crate::settings::SimilarSettings::BITS_RANGE),
    )
    .changed()
}

fn page_wheel_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.viewer.page_wheel;
    ui.horizontal(|ui| {
        for unit in WheelScroll::ALL {
            ui.radio_value(&mut s.viewer.page_wheel, unit, tr(lang, unit.title()));
        }
    });
    s.viewer.page_wheel != before
}

fn end_mode_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.viewer.slideshow_end;
    ui.horizontal(|ui| {
        for mode in EndMode::ALL {
            ui.radio_value(&mut s.viewer.slideshow_end, mode, tr(lang, mode.title()));
        }
    });
    s.viewer.slideshow_end != before
}

fn load_into_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.tree.load_into;
    ui.horizontal(|ui| {
        for (choice, label) in [
            (LoadInto::Images, "One slot per image"),
            (LoadInto::Folders, "One slot per folder"),
        ] {
            ui.radio_value(&mut s.tree.load_into, choice, tr(lang, label));
        }
    });
    s.tree.load_into != before
}

fn other_load_modifier_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.tree.other_load_modifier;
    ui.horizontal(|ui| {
        for (choice, label) in [
            (LoadModifier::Alt, "Alt"),
            (LoadModifier::Ctrl, "Ctrl"),
            (LoadModifier::None, tr(lang, "None")),
        ] {
            ui.radio_value(&mut s.tree.other_load_modifier, choice, label);
        }
    });
    s.tree.other_load_modifier != before
}

fn sort_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.tree.sort;
    vw_ui::menu::combo("tree_sort")
        .selected_text(tr(lang, before.title()))
        .show_ui(ui, |ui| {
            for key in SortKey::ALL {
                ui.selectable_value(&mut s.tree.sort, key, tr(lang, key.title()));
            }
        });
    s.tree.sort != before
}

fn file_key_combo(ui: &mut egui::Ui, id: &str, key: &mut FileKey, lang: Language) {
    vw_ui::menu::combo(id)
        .selected_text(tr(lang, key.title()))
        .show_ui(ui, |ui| {
            for k in FileKey::ALL {
                ui.selectable_value(key, k, tr(lang, k.title()));
            }
        });
}

fn file_key_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.file_sort.key;
    file_key_combo(ui, "file_sort_key", &mut s.file_sort.key, lang);
    s.file_sort.key != before
}

fn file_descending_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.file_sort.descending, tr(lang, "Enabled"))
        .changed()
}

fn file_mix_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.file_sort.mix;
    ui.horizontal(|ui| {
        for mix in Mix::ALL {
            ui.radio_value(&mut s.file_sort.mix, mix, tr(lang, mix.title()));
        }
    });
    s.file_sort.mix != before
}

fn kind_order_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language, kind: Kind) -> bool {
    let order = s.file_sort.of_kind_mut(kind);
    let before = *order;
    ui.horizontal(|ui| {
        file_key_combo(ui, &format!("file_sort_{kind:?}"), &mut order.key, lang);
        ui.checkbox(&mut order.descending, tr(lang, "Descending"));
    });
    *order != before
}

fn photo_order_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    kind_order_widget(s, ui, lang, Kind::Photo)
}

fn dicom_order_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    kind_order_widget(s, ui, lang, Kind::Dicom)
}

fn fits_order_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    kind_order_widget(s, ui, lang, Kind::Fits)
}

fn other_order_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    kind_order_widget(s, ui, lang, Kind::Other)
}

fn descending_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.tree.sort_descending, tr(lang, "Enabled"))
        .changed()
}

fn confirm_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.tree.confirm_every, tr(lang, "Enabled"))
        .changed()
}

fn click_expands_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.tree.click_expands, tr(lang, "Enabled"))
        .changed()
}

fn chunk_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let r = ui.add_enabled(
        s.tree.confirm_every,
        egui::DragValue::new(&mut s.tree.confirm_chunk)
            .range(Tree::CHUNK_RANGE)
            .speed(10.0)
            .suffix(tr(lang, " images")),
    );
    (r.changed() && !r.dragged()) || r.drag_stopped()
}

fn suggest_limit_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.viewer.suggest_full_image_limit, tr(lang, "Enabled"))
        .changed()
}

fn keep_view_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.viewer.keep_view, tr(lang, "Enabled"))
        .changed()
}

fn start_tool_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.viewer.start_tool;
    ui.horizontal(|ui| {
        for tool in StartTool::ALL {
            ui.radio_value(&mut s.viewer.start_tool, tool, tr(lang, tool.title()));
        }
    });
    s.viewer.start_tool != before
}

fn magnify_filter_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    scale_filter_radios(&mut s.viewer.magnify_filter, ui, lang)
}

fn minify_filter_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    scale_filter_radios(&mut s.viewer.minify_filter, ui, lang)
}

fn scale_filter_radios(value: &mut ScaleFilter, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = *value;
    ui.horizontal(|ui| {
        for filter in ScaleFilter::ALL {
            ui.radio_value(value, filter, tr(lang, filter.title()));
        }
    });
    *value != before
}

fn fits_stretch_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.fits.stretch;
    ui.horizontal(|ui| {
        for stretch in FitsStretch::ALL {
            ui.radio_value(&mut s.fits.stretch, stretch, tr(lang, stretch.title()));
        }
    });
    s.fits.stretch != before
}

fn check_clipping_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let c = &mut s.check;
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(tr(lang, "Crushed at or below"));
        let r = ui.add(
            egui::DragValue::new(&mut c.clipping_low)
                .range(0.0..=1.0)
                .speed(0.002)
                .max_decimals(3),
        );
        changed |= (r.changed() && !r.dragged()) || r.drag_stopped();
        ui.label(tr(lang, "Blown out at or above"));
        let r = ui.add(
            egui::DragValue::new(&mut c.clipping_high)
                .range(0.0..=1.0)
                .speed(0.002)
                .max_decimals(3),
        );
        changed |= (r.changed() && !r.dragged()) || r.drag_stopped();
    });
    changed
}

fn check_peaking_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let c = &mut s.check;
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(tr(lang, "Threshold"));
        let r = ui.add(
            egui::DragValue::new(&mut c.peaking_threshold)
                .range(crate::settings::CheckSettings::PEAKING_RANGE)
                .speed(0.005)
                .max_decimals(3),
        );
        changed |= (r.changed() && !r.dragged()) || r.drag_stopped();
        ui.label(tr(lang, "Dimming"));
        let r = ui.add(
            egui::DragValue::new(&mut c.peaking_dim)
                .range(0.0..=1.0)
                .speed(0.005)
                .max_decimals(2),
        );
        changed |= (r.changed() && !r.dragged()) || r.drag_stopped();
    });
    changed
}

fn subframes_limits_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    use crate::settings::SubframesSettings as S;
    let c = &mut s.subframes;
    let mut changed = false;
    egui::Grid::new("subframes_limits").show(ui, |ui| {
        for (label, value, range, speed) in [
            ("FWHM (× median)", &mut c.fwhm_ratio, S::FWHM_RANGE, 0.01),
            (
                "Eccentricity",
                &mut c.eccentricity,
                S::ECCENTRICITY_RANGE,
                0.01,
            ),
            ("Stars (× median)", &mut c.stars_ratio, S::STARS_RANGE, 0.01),
            (
                "Background (× noise)",
                &mut c.background_sigmas,
                S::BACKGROUND_RANGE,
                0.1,
            ),
        ] {
            ui.label(tr(lang, label));
            let r = ui.add(
                egui::DragValue::new(value)
                    .range(range)
                    .speed(speed)
                    .max_decimals(2),
            );
            changed |= (r.changed() && !r.dragged()) || r.drag_stopped();
            ui.end_row();
        }
    });
    changed
}

fn subframes_fps_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    use crate::settings::SubframesSettings as S;
    let mut changed = false;
    ui.horizontal(|ui| {
        let r = ui.add(
            egui::DragValue::new(&mut s.subframes.blink_fps)
                .range(S::FPS_RANGE)
                .speed(0.1)
                .max_decimals(1),
        );
        changed |= (r.changed() && !r.dragged()) || r.drag_stopped();
        ui.label(tr(lang, "images per second"));
    });
    changed
}

fn check_auto_stretch_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    use crate::settings::CheckSettings;
    let c = &mut s.check;
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(tr(lang, "Background"));
        let r = ui.add(
            egui::DragValue::new(&mut c.auto_stretch_background)
                .range(CheckSettings::BACKGROUND_RANGE)
                .speed(0.002)
                .max_decimals(3),
        );
        changed |= (r.changed() && !r.dragged()) || r.drag_stopped();
        ui.label(tr(lang, "Black (× noise)"));
        let r = ui.add(
            egui::DragValue::new(&mut c.auto_stretch_shadows)
                .range(CheckSettings::SHADOWS_RANGE)
                .speed(0.02)
                .max_decimals(2),
        );
        changed |= (r.changed() && !r.dragged()) || r.drag_stopped();
    });
    changed |= ui
        .checkbox(&mut c.auto_stretch_linked, tr(lang, "Same curve for RGB"))
        .changed();
    changed
}

fn check_color_vision_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    use vw_pipeline::color_vision::Deficiency;
    let before = s.check.color_vision;
    vw_ui::menu::combo("check_color_vision")
        .selected_text(tr(lang, before.title()))
        .show_ui(ui, |ui| {
            for d in Deficiency::ALL {
                ui.selectable_value(&mut s.check.color_vision, d, tr(lang, d.title()));
            }
        });
    s.check.color_vision != before
}

fn pipeline_color_node_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(
        &mut s.pipeline.color_node,
        tr(lang, "Insert from the start"),
    )
    .changed()
}

/// 「初めから入れる」と、その表。表の一覧は組み込みと自分で足した表。
fn color_node_widget(
    node: &mut ColorNode,
    custom: &[CustomPalette],
    id: &str,
    ui: &mut egui::Ui,
    lang: Language,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        changed |= ui
            .checkbox(&mut node.color_node, tr(lang, "Insert from the start"))
            .changed();
        let names = vw_core::palette::BUILTIN
            .iter()
            .map(|n| (*n).to_owned())
            .chain(custom.iter().map(|c| c.name.clone()));
        let title = crate::colormap_ui::palette_title(lang, &node.palette);
        vw_ui::menu::combo(id)
            .selected_text(title)
            .show_ui(ui, |ui| {
                for name in names {
                    let title = crate::colormap_ui::palette_title(lang, &name);
                    if ui.selectable_label(node.palette == name, title).clicked() {
                        node.palette = name;
                        changed = true;
                    }
                }
            });
    });
    changed
}

fn pipeline_fits_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let p = &mut s.pipeline;
    color_node_widget(&mut p.fits, &p.palettes, "pipeline.fits", ui, lang)
}

fn pipeline_asdf_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let p = &mut s.pipeline;
    color_node_widget(&mut p.asdf, &p.palettes, "pipeline.asdf", ui, lang)
}

fn pipeline_netcdf_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let p = &mut s.pipeline;
    color_node_widget(&mut p.netcdf, &p.palettes, "pipeline.netcdf", ui, lang)
}

fn pipeline_dicom_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let p = &mut s.pipeline;
    let mut node = ColorNode {
        color_node: p.dicom.color_node,
        palette: p.dicom.palette.clone(),
    };
    let changed = color_node_widget(&mut node, &p.palettes, "pipeline.dicom", ui, lang);
    p.dicom.color_node = node.color_node;
    p.dicom.palette = node.palette;
    changed
}

fn pipeline_supplemental_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(
        &mut s.pipeline.dicom.supplemental_palette,
        tr(lang, "Enabled"),
    )
    .changed()
}

fn pipeline_pt_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let p = &mut s.pipeline;
    color_node_widget(&mut p.dicom.pt, &p.palettes, "pipeline.dicom.pt", ui, lang)
}

fn pipeline_gray_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let p = &mut s.pipeline;
    color_node_widget(&mut p.gray, &p.palettes, "pipeline.gray", ui, lang)
}

fn pipeline_gauge_side_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.pipeline.gauge_side;
    ui.horizontal(|ui| {
        for side in GaugeSide::ALL {
            ui.radio_value(&mut s.pipeline.gauge_side, side, tr(lang, side.title()));
        }
    });
    s.pipeline.gauge_side != before
}

fn pipeline_gauge_gray_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.pipeline.gauge_on_gray, tr(lang, "Enabled"))
        .changed()
}

/// 1 行に 1 つの表。読めない行や同じ名前があれば知らせ、直すまで書き戻さない。
/// 消した表を使っていた種類は、読み直したときに既定の表に戻る（設定の読み取りと同じ）。
fn pipeline_palettes_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let list = &mut s.pipeline.palettes;
    let id = ui.make_persistent_id("pipeline.palettes.edit");
    let mut text: String = ui.data_mut(|d| d.get_temp(id)).unwrap_or_else(|| {
        list.iter()
            .map(CustomPalette::to_line)
            .collect::<Vec<_>>()
            .join("\n")
    });
    let r = ui.add(
        egui::TextEdit::multiline(&mut text)
            .hint_text("Ice = 0 #000000; 0.5 #0080ff; 1 #ffffff")
            .desired_rows(3)
            .desired_width(420.0),
    );
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let parsed: Vec<CustomPalette> = lines
        .iter()
        .filter_map(|l| CustomPalette::parse_line(l))
        .collect();
    let mut names = std::collections::HashSet::new();
    let unique = parsed.iter().all(|c| names.insert(c.name.as_str()));
    let valid = parsed.len() == lines.len() && unique;
    if !valid {
        ui.colored_label(
            ui.visuals().error_fg_color,
            tr(
                lang,
                "Write each line as name = position #rrggbb; position #rrggbb, with a different name that is not a built-in color map.",
            ),
        );
    }
    let mut changed = false;
    if r.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, text));
    } else {
        if r.lost_focus() && valid && parsed != *list {
            *list = parsed;
            changed = true;
        }
        ui.data_mut(|d| d.remove::<String>(id));
    }
    changed
}

fn fits_curve_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.fits.curve;
    ui.horizontal(|ui| {
        for curve in FitsCurve::ALL {
            ui.radio_value(&mut s.fits.curve, curve, tr(lang, curve.title()));
        }
    });
    s.fits.curve != before
}

/// 黒は白より小さく、白は黒より大きくしか動かせない。
fn fits_low_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    let high = s.fits.high_percent;
    percent_widget(&mut s.fits.low_percent, 0.0..=(high - 0.1).max(0.0), ui)
}

fn fits_high_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    let low = s.fits.low_percent;
    percent_widget(&mut s.fits.high_percent, (low + 0.1).min(100.0)..=100.0, ui)
}

fn percent_widget(v: &mut f32, range: std::ops::RangeInclusive<f32>, ui: &mut egui::Ui) -> bool {
    let r = ui.add(
        egui::DragValue::new(v)
            .range(range)
            .speed(0.1)
            .fixed_decimals(1)
            .suffix(" %"),
    );
    (r.changed() && !r.dragged()) || r.drag_stopped()
}

fn fits_flip_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.fits.flip_rows, tr(lang, "Enabled"))
        .changed()
}

fn fits_demosaic_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.fits.demosaic, tr(lang, "Enabled"))
        .changed()
}

fn fits_same_window_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.fits.same_window_for_planes, tr(lang, "Enabled"))
        .changed()
}

fn fits_missing_color_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    hex_color_widget(
        &mut s.fits.missing_color,
        Color32::from_rgb(112, 120, 136),
        ui,
    )
}

fn netcdf_stretch_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.netcdf.stretch;
    ui.horizontal(|ui| {
        for stretch in FitsStretch::ALL {
            ui.radio_value(&mut s.netcdf.stretch, stretch, tr(lang, stretch.title()));
        }
    });
    s.netcdf.stretch != before
}

fn netcdf_low_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    let high = s.netcdf.high_percent;
    percent_widget(&mut s.netcdf.low_percent, 0.0..=(high - 0.1).max(0.0), ui)
}

fn netcdf_high_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    let low = s.netcdf.low_percent;
    percent_widget(
        &mut s.netcdf.high_percent,
        (low + 0.1).min(100.0)..=100.0,
        ui,
    )
}

fn netcdf_same_window_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.netcdf.same_window_for_planes, tr(lang, "Enabled"))
        .changed()
}

fn netcdf_north_up_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.netcdf.north_up, tr(lang, "Enabled"))
        .changed()
}

fn netcdf_show_coordinates_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.netcdf.show_coordinates, tr(lang, "Enabled"))
        .changed()
}

fn netcdf_rotate_longitude_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.netcdf.rotate_longitude, tr(lang, "Enabled"))
        .changed()
}

fn netcdf_auto_anomaly_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.netcdf.auto_anomaly, tr(lang, "Enabled"))
        .changed()
}

fn netcdf_missing_color_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    hex_color_widget(
        &mut s.netcdf.missing_color,
        Color32::from_rgb(112, 120, 136),
        ui,
    )
}

/// スロットの見出しと下の帯の模型。部品をドラッグ＆ドロップで並べ替える。
fn slot_bar_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let bar = &mut s.slot_bar;
    let mut changed = false;
    let width = ui.available_width().min(520.0);
    let id = ui.make_persistent_id("slot_bar.mockup");
    let visuals = ui.visuals().clone();
    ui.vertical(|ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
        let header_fill = visuals.selection.bg_fill;
        let image_fill = Color32::from_gray(40);
        // 見出し: 名前、印、倍率、ボタン。本物と同じ並びで、幅は本物より広い。
        changed |= slot_edge(ui, id, bar, Edge::Top, width, header_fill, lang);
        let (image, _) = ui.allocate_exact_size(egui::vec2(width, 48.0), egui::Sense::hover());
        ui.painter().rect_filled(image, 0.0, image_fill);
        ui.painter().text(
            image.center(),
            egui::Align2::CENTER_CENTER,
            tr(lang, "Image"),
            egui::FontId::proportional(12.0),
            Color32::from_gray(110),
        );
        changed |= slot_edge(
            ui,
            id,
            bar,
            Edge::Bottom,
            width,
            Color32::from_gray(50),
            lang,
        );
    });
    ui.add_space(6.0);
    // 置いていない部品。ここへ落としても隠す。
    let hidden = bar.hidden();
    let palette = egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(6, 4))
        .stroke(egui::Stroke::new(
            1.0,
            visuals.widgets.noninteractive.bg_stroke.color,
        ))
        .corner_radius(3)
        .show(ui, |ui| {
            ui.set_width(width - 12.0);
            ui.weak(tr(lang, "Not placed (drag here to hide a part)"));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                for chip in hidden {
                    ui.dnd_drag_source(id.with(("palette", chip)), chip, |ui| {
                        chip_mock(ui, chip, lang, true);
                    });
                }
            });
        })
        .response;
    if let Some((chip, released)) = dragged_over(ui, palette.rect) {
        if released {
            bar.remove(chip);
            changed = true;
        } else {
            ui.painter().rect_stroke(
                palette.rect,
                3.0,
                egui::Stroke::new(1.0, visuals.selection.stroke.color),
                egui::StrokeKind::Inside,
            );
        }
    }
    // 辺にも一覧にも落とさずに離したら、隠す。
    if ui.input(|i| i.pointer.any_released())
        && let Some(chip) = egui::DragAndDrop::take_payload::<Chip>(ui.ctx())
    {
        bar.remove(*chip);
        changed = true;
    }
    ui.add_space(4.0);
    if ui.button(tr(lang, "Reset to default")).clicked() && *bar != chrome::SlotBar::default() {
        *bar = chrome::SlotBar::default();
        changed = true;
    }
    changed
}

fn wall_bar_show_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.wall_bar.show, tr(lang, "Enabled"))
        .changed()
}

/// 外壁の帯の模型。スロットの領域の下に帯を描き、左寄せと右寄せの部品をドラッグで並べる。
/// スロットの帯（[`slot_bar_widget`]）と同じ操作にする。
fn wall_bar_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let bar = &mut s.wall_bar;
    let mut changed = false;
    let width = ui.available_width().min(560.0);
    let id = ui.make_persistent_id("wall_bar.mockup");
    let visuals = ui.visuals().clone();
    ui.vertical(|ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
        let (slots, _) = ui.allocate_exact_size(egui::vec2(width, 40.0), egui::Sense::hover());
        ui.painter().rect_filled(slots, 0.0, Color32::from_gray(40));
        ui.painter().text(
            slots.center(),
            egui::Align2::CENTER_CENTER,
            tr(lang, "Slots"),
            egui::FontId::proportional(12.0),
            Color32::from_gray(110),
        );
        let (strip, _) = ui.allocate_exact_size(egui::vec2(width, 28.0), egui::Sense::hover());
        ui.painter().rect_filled(strip, 0.0, Color32::from_gray(50));
        let split = strip.left() + strip.width() * 0.65;
        let left = egui::Rect::from_min_max(strip.left_top(), egui::pos2(split, strip.bottom()));
        let right = egui::Rect::from_min_max(egui::pos2(split, strip.top()), strip.right_bottom());
        ui.painter().vline(
            split,
            strip.y_range().shrink(6.0),
            egui::Stroke::new(1.0, Color32::from_gray(80)),
        );
        changed |= wall_side(ui, id, bar, Side::Left, left, lang);
        changed |= wall_side(ui, id, bar, Side::Right, right, lang);
    });
    ui.add_space(6.0);
    let hidden = bar.hidden();
    let palette = egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(6, 4))
        .stroke(egui::Stroke::new(
            1.0,
            visuals.widgets.noninteractive.bg_stroke.color,
        ))
        .corner_radius(3)
        .show(ui, |ui| {
            ui.set_width(width - 12.0);
            ui.weak(tr(lang, "Not placed (drag here to hide a part)"));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                for part in hidden {
                    ui.dnd_drag_source(id.with(("palette", part)), part, |ui| {
                        wall_part_mock(ui, part, lang, true);
                    });
                }
            });
        })
        .response;
    if let Some((part, released)) = dragged_over::<WallPart>(ui, palette.rect) {
        if released {
            bar.remove(part);
            changed = true;
        } else {
            ui.painter().rect_stroke(
                palette.rect,
                3.0,
                egui::Stroke::new(1.0, visuals.selection.stroke.color),
                egui::StrokeKind::Inside,
            );
        }
    }
    if ui.input(|i| i.pointer.any_released())
        && let Some(part) = egui::DragAndDrop::take_payload::<WallPart>(ui.ctx())
    {
        bar.remove(*part);
        changed = true;
    }
    ui.add_space(4.0);
    let default = WallBar::default();
    if ui.button(tr(lang, "Reset to default")).clicked()
        && (bar.left != default.left || bar.right != default.right)
    {
        bar.left = default.left;
        bar.right = default.right;
        changed = true;
    }
    changed
}

/// 外壁の帯の模型の、左寄せか右寄せの 1 区画。変わったら true。
fn wall_side(
    ui: &mut egui::Ui,
    id: egui::Id,
    bar: &mut WallBar,
    side: Side,
    rect: egui::Rect,
    lang: Language,
) -> bool {
    let parts: Vec<WallPart> = bar.side(side).to_vec();
    let inner = rect.shrink2(egui::vec2(6.0, 2.0));
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    row.spacing_mut().item_spacing = egui::vec2(4.0, 0.0);
    let mut placed: Vec<(WallPart, egui::Rect)> = Vec::new();
    for &part in &parts {
        let r = row.dnd_drag_source(id.with((side == Side::Left, part)), part, |ui| {
            wall_part_mock(ui, part, lang, false);
        });
        placed.push((part, r.response.rect));
    }
    let pointer_x = ui.ctx().pointer_interact_pos().map(|p| p.x);
    let index_at = |x: f32| -> usize {
        placed
            .iter()
            .rfind(|(_, r)| r.center().x < x)
            .and_then(|(p, _)| parts.iter().position(|k| k == p).map(|i| i + 1))
            .unwrap_or(0)
    };
    let Some((part, released)) = dragged_over::<WallPart>(ui, rect) else {
        return false;
    };
    if released {
        let Some(x) = pointer_x else { return false };
        let mut index = index_at(x);
        if let Some(from) = parts.iter().position(|p| *p == part)
            && from < index
        {
            index -= 1;
        }
        bar.place(part, side, index);
        return true;
    }
    let x = pointer_x.map_or(inner.left(), |x| {
        let i = index_at(x);
        match (i.checked_sub(1).and_then(|i| placed.get(i)), placed.get(i)) {
            (Some((_, a)), Some((_, b))) => (a.right() + b.left()) / 2.0,
            (Some((_, a)), None) => a.right() + 2.0,
            (None, Some((_, b))) => b.left() - 2.0,
            (None, None) => inner.left(),
        }
    });
    ui.painter().vline(
        x,
        rect.y_range(),
        egui::Stroke::new(2.0, ui.visuals().selection.stroke.color),
    );
    false
}

/// 外壁の帯の模型の部品 1 つ。`with_title` なら絵の横に名前も出す（置いていない部品の一覧）。
/// 帯の上では絵だけにする。名前まで並べると、本物の帯より狭い模型に収まらないため。
fn wall_part_mock(ui: &mut egui::Ui, part: WallPart, lang: Language, with_title: bool) {
    let glyph = match part {
        WallPart::Play => icon::PLAY,
        WallPart::Sort => icon::SORT_ASCENDING,
        WallPart::Mix => icon::LIST,
        WallPart::Layout => icon::GRID_FOUR,
        WallPart::Pages => icon::CARET_RIGHT,
    };
    let text = if with_title {
        format!("{glyph} {}", tr(lang, part.title()))
    } else {
        glyph.to_owned()
    };
    egui::Frame::new()
        .fill(Color32::from_white_alpha(20))
        .corner_radius(3)
        .inner_margin(egui::Margin::symmetric(5, 2))
        .show(ui, |ui| {
            ui.label(
                RichText::new(text)
                    .size(12.0)
                    .color(Color32::from_gray(230)),
            );
        })
        .response
        .on_hover_text(tr(lang, part.title()));
}

/// 模型の 1 辺。部品をドラッグ元として並べ、落とされた部品を置く。変わったら true。
fn slot_edge(
    ui: &mut egui::Ui,
    id: egui::Id,
    bar: &mut chrome::SlotBar,
    edge: Edge,
    width: f32,
    fill: Color32,
    lang: Language,
) -> bool {
    let height = if edge == Edge::Top { 26.0 } else { 30.0 };
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    ui.painter().rect_filled(rect, 0.0, fill);
    let chips: Vec<Chip> = bar.edge(edge).to_vec();
    // 見出しでは印を倍率の左、ボタンを倍率の右に分けて置く（本物と同じ）。
    let (left, right): (Vec<Chip>, Vec<Chip>) = match edge {
        Edge::Top => chips.iter().partition(|c| c.is_indicator()),
        Edge::Bottom => (chips.clone(), Vec::new()),
    };
    let mut placed: Vec<(Chip, egui::Rect)> = Vec::new();
    let inner = rect.shrink2(egui::vec2(6.0, 2.0));
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    row.spacing_mut().item_spacing = egui::vec2(4.0, 0.0);
    if edge == Edge::Top {
        row.label(
            RichText::new("image.png")
                .size(12.0)
                .color(Color32::from_gray(230)),
        );
        row.add_space(8.0);
    }
    let mut lay = |row: &mut egui::Ui, list: &[Chip]| {
        for &chip in list {
            let r = row.dnd_drag_source(id.with((edge == Edge::Top, chip)), chip, |ui| {
                chip_mock(ui, chip, lang, false);
            });
            placed.push((chip, r.response.rect));
        }
    };
    lay(&mut row, &left);
    if edge == Edge::Top {
        row.add_space(6.0);
        row.label(
            RichText::new("100%")
                .size(12.0)
                .color(Color32::from_gray(180)),
        );
        row.add_space(6.0);
        lay(&mut row, &right);
    }
    let pointer_x = ui.ctx().pointer_interact_pos().map(|p| p.x);
    // 落とす位置: 指した所より左にある最後の部品の次。
    let index_at = |x: f32| -> usize {
        placed
            .iter()
            .rfind(|(_, r)| r.center().x < x)
            .and_then(|(c, _)| chips.iter().position(|k| k == c).map(|i| i + 1))
            .unwrap_or(0)
    };
    let Some((chip, released)) = dragged_over(ui, rect) else {
        return false;
    };
    if released {
        let Some(x) = pointer_x else { return false };
        let mut index = index_at(x);
        // 同じ辺の中で右へ動かすときは、外した分だけ先が 1 つ手前にずれる。
        if let Some(from) = chips.iter().position(|c| *c == chip)
            && from < index
        {
            index -= 1;
        }
        return bar.place(chip, edge, index);
    }
    if chip.fits(edge) {
        let x = pointer_x.map_or(inner.left(), |x| {
            let i = index_at(x);
            match (i.checked_sub(1).and_then(|i| placed.get(i)), placed.get(i)) {
                (Some((_, a)), Some((_, b))) => (a.right() + b.left()) / 2.0,
                (Some((_, a)), None) => a.right() + 2.0,
                (None, Some((_, b))) => b.left() - 2.0,
                (None, None) => inner.left() + if edge == Edge::Top { 70.0 } else { 0.0 },
            }
        });
        ui.painter().vline(
            x,
            rect.y_range(),
            egui::Stroke::new(2.0, ui.visuals().selection.stroke.color),
        );
    } else {
        ui.painter().rect_stroke(
            rect,
            0.0,
            egui::Stroke::new(1.0, ui.visuals().error_fg_color),
            egui::StrokeKind::Inside,
        );
    }
    false
}

/// `rect` の上にドラッグ中の部品と、この瞬間に離されたか。離されたら荷を受け取る。
///
/// egui の `Response::dnd_release_payload` を使わないのは、ドラッグ中の部品の絵が前のフレームで
/// マウスの真下にあるため、離した瞬間のヒットテストがその絵の層だけを見て、下の辺を
/// 「指していない」と判断するから。矩形で直に判定すれば落とし先を取りこぼさない。
fn dragged_over<T: Copy + Send + Sync + 'static>(
    ui: &egui::Ui,
    rect: egui::Rect,
) -> Option<(T, bool)> {
    let pos = ui.ctx().pointer_interact_pos()?;
    // 辺のすぐ外で離しても受ける。細い帯の縁を正確に指すのは難しいため。
    if !rect.expand(4.0).contains(pos) {
        return None;
    }
    let released = ui.input(|i| i.pointer.any_released());
    let chip = if released {
        egui::DragAndDrop::take_payload::<T>(ui.ctx())?
    } else {
        egui::DragAndDrop::payload::<T>(ui.ctx())?
    };
    Some((*chip, released))
}

/// 模型の部品 1 つ。`with_title` なら絵の横に名前も出す（置いていない部品の一覧）。
fn chip_mock(ui: &mut egui::Ui, chip: Chip, lang: Language, with_title: bool) {
    let text = match chip {
        Chip::DeriveSelect if !with_title => {
            format!("{} {}", tr(lang, "Standard"), icon::CARET_DOWN)
        }
        Chip::EditPipeline | Chip::DeriveCompare | Chip::DeriveDifference if !with_title => {
            tr(lang, chip.title()).to_owned()
        }
        _ if with_title => format!("{} {}", chip.icon(), tr(lang, chip.title())),
        _ => chip.icon().to_owned(),
    };
    let (fill, color) = if chip.is_indicator() {
        (Color32::TRANSPARENT, Color32::from_gray(170))
    } else {
        (Color32::from_white_alpha(20), Color32::from_gray(230))
    };
    egui::Frame::new()
        .fill(fill)
        .corner_radius(3)
        .inner_margin(egui::Margin::symmetric(5, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(12.0).color(color));
        })
        .response
        .on_hover_text(tr(lang, chip.title()));
}

fn fits_beam_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.fits.beam, tr(lang, "Enabled")).changed()
}

fn fits_sky_coordinates_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.fits.sky_coordinates;
    ui.horizontal(|ui| {
        for format in SkyCoordinates::ALL {
            ui.radio_value(
                &mut s.fits.sky_coordinates,
                format,
                tr(lang, format.title()),
            );
        }
    });
    s.fits.sky_coordinates != before
}

fn fits_spectrum_graph_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.fits.spectrum_graph, tr(lang, "Enabled"))
        .changed()
}

fn fits_mosaic_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.fits.mosaic, tr(lang, "Enabled"))
        .changed()
}

fn fits_mosaic_max_megapixels_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let r = ui.add(
            egui::DragValue::new(&mut s.fits.mosaic_max_megapixels)
                .range(crate::settings::Fits::MOSAIC_MEGAPIXELS)
                .speed(1.0)
                .max_decimals(0),
        );
        changed |= (r.changed() && !r.dragged()) || r.drag_stopped();
        ui.label(tr(lang, "megapixels"));
    });
    changed
}

fn fits_table_graph_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.fits.table_graph, tr(lang, "Enabled"))
        .changed()
}

fn calib_apply_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let c = &mut s.fits.calibration;
    let before = c.apply;
    ui.horizontal(|ui| {
        ui.radio_value(&mut c.apply, CalibrationApply::Auto, tr(lang, "When found"));
        ui.radio_value(&mut c.apply, CalibrationApply::Off, tr(lang, "Off"));
    });
    c.apply != before
}

fn calib_nearby_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.fits.calibration.search_nearby, tr(lang, "Enabled"))
        .changed()
}

fn calib_library_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    let hint = if cfg!(windows) {
        "D:\\astro\\masters"
    } else {
        "/data/astro/masters"
    };
    folder_list_widget(
        &mut s.fits.calibration.library,
        "fits.calibration.library",
        hint,
        ui,
    )
}

fn calib_use_dark_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.fits.calibration.use_dark, tr(lang, "Enabled"))
        .changed()
}

fn calib_use_flat_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.fits.calibration.use_flat, tr(lang, "Enabled"))
        .changed()
}

fn calib_use_bias_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.fits.calibration.use_bias, tr(lang, "Enabled"))
        .changed()
}

fn calib_exposure_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    tolerance_widget(&mut s.fits.calibration.exposure_tolerance_secs, " s", ui)
}

fn calib_temperature_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    tolerance_widget(&mut s.fits.calibration.temperature_tolerance, " °C", ui)
}

fn tolerance_widget(v: &mut f64, suffix: &str, ui: &mut egui::Ui) -> bool {
    let r = ui.add(
        egui::DragValue::new(v)
            .range(FitsCalibration::TOLERANCE_RANGE)
            .speed(0.1)
            .fixed_decimals(1)
            .prefix("± ")
            .suffix(suffix),
    );
    (r.changed() && !r.dragged()) || r.drag_stopped()
}

fn calib_gain_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(
        &mut s.fits.calibration.match_gain_offset,
        tr(lang, "Enabled"),
    )
    .changed()
}

fn calib_scaling_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let c = &mut s.fits.calibration;
    let before = c.dark_scaling;
    ui.horizontal(|ui| {
        ui.radio_value(
            &mut c.dark_scaling,
            DarkScaling::None,
            tr(lang, "Same exposure only"),
        );
        ui.radio_value(
            &mut c.dark_scaling,
            DarkScaling::Exposure,
            tr(lang, "Scale by exposure"),
        );
    });
    c.dark_scaling != before
}

fn calib_flat_match_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let c = &mut s.fits.calibration;
    let before = c.flat_match;
    ui.horizontal(|ui| {
        ui.radio_value(
            &mut c.flat_match,
            FlatMatch::Filter,
            tr(lang, "Same filter"),
        );
        ui.radio_value(
            &mut c.flat_match,
            FlatMatch::FilterAndNight,
            tr(lang, "Same filter and night"),
        );
    });
    c.flat_match != before
}

fn calib_normalize_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let c = &mut s.fits.calibration;
    let before = c.flat_normalize;
    ui.horizontal(|ui| {
        ui.radio_value(
            &mut c.flat_normalize,
            FlatNormalize::Median,
            tr(lang, "Median value"),
        );
        ui.radio_value(
            &mut c.flat_normalize,
            FlatNormalize::Mean,
            tr(lang, "Mean value"),
        );
    });
    c.flat_normalize != before
}

fn calib_build_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.fits.calibration.build_masters, tr(lang, "Enabled"))
        .changed()
}

fn calib_rejection_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    sigma_widget(&mut s.fits.calibration.master_rejection_sigma, ui)
}

fn calib_hot_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.fits.calibration.hot_pixels, tr(lang, "Enabled"))
        .changed()
}

fn calib_hot_sigma_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    sigma_widget(&mut s.fits.calibration.hot_pixel_sigma, ui)
}

fn sigma_widget(v: &mut f64, ui: &mut egui::Ui) -> bool {
    let r = ui.add(
        egui::DragValue::new(v)
            .range(FitsCalibration::SIGMA_RANGE)
            .speed(0.05)
            .fixed_decimals(1)
            .suffix(" σ"),
    );
    (r.changed() && !r.dragged()) || r.drag_stopped()
}

fn calib_equalize_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.fits.calibration.equalize_cfa, tr(lang, "Enabled"))
        .changed()
}

/// 数でないあいだは赤くして、数か空になったときだけ設定にする。
fn calib_synthetic_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    let id = ui.scope_id().with("synthetic_bias_draft");
    let current = &mut s.fits.calibration.synthetic_bias;
    let mut draft = ui
        .data(|d| d.get_temp::<String>(id))
        .unwrap_or_else(|| current.clone());
    let valid = FitsCalibration::valid_bias(&draft);
    let r = ui.add(
        egui::TextEdit::singleline(&mut draft)
            .hint_text("2048")
            .desired_width(100.0)
            .text_color_opt((!valid).then_some(Color32::from_rgb(230, 80, 80))),
    );
    let mut changed = false;
    if FitsCalibration::valid_bias(&draft) && draft.trim() != current {
        *current = draft.trim().to_owned();
        changed = true;
    }
    if !r.has_focus() && FitsCalibration::valid_bias(&draft) {
        draft = current.clone();
    }
    ui.data_mut(|d| d.insert_temp(id, draft));
    changed
}

fn develop_raw_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.viewer.develop_raw, tr(lang, "Enabled"))
        .changed()
}

fn keep_raw_preview_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.viewer.keep_raw_preview, tr(lang, "Enabled"))
        .changed()
}

fn log_style_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.log.style;
    ui.horizontal(|ui| {
        for style in LogStyle::ALL {
            ui.radio_value(&mut s.log.style, style, tr(lang, style.title()));
        }
    });
    s.log.style != before
}

fn log_file_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.log.file, tr(lang, "Enabled")).changed()
}

fn log_keep_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    let r = ui.add(egui::DragValue::new(&mut s.log.keep_files).range(LogSettings::KEEP_RANGE));
    (r.changed() && !r.dragged()) || r.drag_stopped()
}

fn log_wrap_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.log.wrap, tr(lang, "Enabled")).changed()
}

/// 設定ファイルには書かないので、変えても `false` を返す（保存させない）。
fn read_problems_widget(_s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let mut on = crate::read_problems::enabled();
    if ui.checkbox(&mut on, tr(lang, "Enabled")).changed() {
        crate::read_problems::set_enabled(on);
    }
    false
}

fn ai_general_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    unit_widget(&mut s.ai.general_threshold, ui)
}

fn ai_face_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    unit_widget(&mut s.ai.face_threshold, ui)
}

fn ai_character_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    unit_widget(&mut s.ai.character_threshold, ui)
}

fn unit_widget(v: &mut f32, ui: &mut egui::Ui) -> bool {
    let r = ui.add(
        egui::DragValue::new(v)
            .range(0.0..=1.0)
            .speed(0.01)
            .fixed_decimals(2),
    );
    (r.changed() && !r.dragged()) || r.drag_stopped()
}

/// 1 行に 1 つ。タグ名にはカンマを含むものがあるので、カンマ区切りにはしない。
fn ai_excluded_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    let id = ui.make_persistent_id("ai.excluded_tags.edit");
    let mut text: String = ui
        .data_mut(|d| d.get_temp(id))
        .unwrap_or_else(|| s.ai.excluded_tags.join("\n"));
    let r = ui.add(
        egui::TextEdit::multiline(&mut text)
            .hint_text("watermark")
            .desired_rows(3)
            .desired_width(320.0),
    );
    let parsed: Vec<String> = text
        .lines()
        .map(|l| l.trim().to_owned())
        .filter(|l| !l.is_empty())
        .collect();
    let mut changed = false;
    if r.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, text));
    } else {
        if r.lost_focus() && parsed != s.ai.excluded_tags {
            s.ai.excluded_tags = parsed;
            changed = true;
        }
        ui.data_mut(|d| d.remove::<String>(id));
    }
    changed
}

fn ai_threads_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    let r =
        ui.add(egui::DragValue::new(&mut s.ai.threads).range(crate::settings::Ai::THREADS_RANGE));
    (r.changed() && !r.dragged()) || r.drag_stopped()
}

fn quality_psnr_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    thresholds_widget(&mut s.quality.psnr, ui, lang, 1.0, 1)
}

fn quality_ssim_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    thresholds_widget(&mut s.quality.ssim, ui, lang, 0.01, 2)
}

fn quality_snr_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    thresholds_widget(&mut s.quality.snr, ui, lang, 0.1, 1)
}

fn quality_cnr_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    thresholds_widget(&mut s.quality.cnr, ui, lang, 0.1, 1)
}

fn quality_sharpness_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    thresholds_widget(&mut s.quality.sharpness, ui, lang, 10.0, 0)
}

/// 「適合」と「注意」の下限。適合の下限が注意の下限を下回るような途中の値は保存しない。
fn thresholds_widget(
    t: &mut Thresholds,
    ui: &mut egui::Ui,
    lang: Language,
    speed: f64,
    decimals: usize,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        for (label, value) in [("Good from", &mut t.good), ("Caution from", &mut t.caution)] {
            ui.label(tr(lang, label));
            let r = ui.add(
                egui::DragValue::new(value)
                    .speed(speed)
                    .fixed_decimals(decimals),
            );
            changed |= (r.changed() && !r.dragged()) || r.drag_stopped();
        }
        ui.weak(tr(lang, "Below caution is degraded."));
    });
    changed && t.valid()
}

fn auto_reload_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.behavior.auto_reload, tr(lang, "Enabled"))
        .changed()
}

/// 展開先のフォルダ。入力中の文字列は egui の一時データに持ち、確定したときに反映する。
/// 1 文字ごとに反映すると、打っている途中のパスごとに展開先が変わり、ログも流れてしまうため。
fn archive_size_limit_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    let r = ui.add(
        egui::DragValue::new(&mut s.behavior.archive_size_limit_gb)
            .range(crate::settings::Behavior::ARCHIVE_SIZE_RANGE_GB)
            .speed(1.0)
            .suffix(" GB"),
    );
    (r.changed() && !r.dragged()) || r.drag_stopped()
}

fn archive_threads_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let r = ui.add(
        egui::DragValue::new(&mut s.behavior.archive_threads)
            .range(crate::settings::Behavior::ARCHIVE_THREADS_RANGE)
            .speed(0.1),
    );
    if s.behavior.archive_threads == 0 {
        ui.weak(tr1(
            lang,
            "0 = {} (CPU cores)",
            &crate::archive::workers(0).to_string(),
        ));
    }
    (r.changed() && !r.dragged()) || r.drag_stopped()
}

fn archive_dir_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let id = ui.make_persistent_id("behavior.archive_dir.edit");
    let picker_id = id.with("picker");
    let mut text: String = ui
        .data_mut(|d| d.get_temp(id))
        .unwrap_or_else(|| s.behavior.archive_dir.clone());
    let mut changed = false;
    ui.horizontal(|ui| {
        let r = ui.add(
            egui::TextEdit::singleline(&mut text)
                .hint_text(std::env::temp_dir().display().to_string())
                .desired_width(360.0),
        );
        if ui.button(tr(lang, "Choose...")).clicked() {
            let start = s.behavior.archive_parent();
            let picker = vw_tree::picker::Picker::folder(
                tr(lang, "Archive extraction folder"),
                start.as_deref(),
                picker_labels(lang),
            );
            ui.data_mut(|d| d.insert_temp(picker_id, Arc::new(Mutex::new(picker))));
        }
        let valid = crate::settings::Behavior::valid_archive_dir(&text);
        if !valid {
            ui.colored_label(
                ui.visuals().error_fg_color,
                tr(lang, "Use an absolute path."),
            );
        }
        if r.has_focus() {
            ui.data_mut(|d| d.insert_temp(id, text.clone()));
        } else {
            let text = text.trim();
            if r.lost_focus() && valid && text != s.behavior.archive_dir {
                s.behavior.archive_dir = text.to_owned();
                changed = true;
            }
            ui.data_mut(|d| d.remove::<String>(id));
        }
    });
    let picker: Option<Arc<Mutex<vw_tree::picker::Picker>>> =
        ui.data_mut(|d| d.get_temp(picker_id));
    if let Some(picker) = picker {
        let outcome = picker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .show(ui.ctx());
        match outcome {
            vw_tree::picker::Outcome::Open => {}
            vw_tree::picker::Outcome::Chosen(dir) => {
                s.behavior.archive_dir = dir.display().to_string();
                changed = true;
                ui.data_mut(|d| d.remove::<Arc<Mutex<vw_tree::picker::Picker>>>(picker_id));
            }
            vw_tree::picker::Outcome::Cancelled => {
                ui.data_mut(|d| d.remove::<Arc<Mutex<vw_tree::picker::Picker>>>(picker_id));
            }
        }
    }
    changed
}

pub fn picker_labels(lang: Language) -> vw_tree::picker::Labels {
    vw_tree::picker::Labels {
        choose: tr(lang, "Choose").into(),
        cancel: tr(lang, "Cancel").into(),
        name: tr(lang, "Name").into(),
        nothing: tr(lang, "(no folder chosen)").into(),
    }
}

/// タグの一覧をカンマ区切りで編集する。入力中の文字列は egui の一時データに持ち、
/// 確定（Enter かフォーカスを外す）したときに正しい一覧なら反映する。1 文字ごとに反映すると、
/// 「cat,」と打った途中で空のタグができて、そのたびに不正な値として扱うことになるため。
fn tags_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let id = ui.make_persistent_id("labels.tags.edit");
    let joined = s.labels.tags.join(", ");
    let mut text: String = ui
        .data_mut(|d| d.get_temp(id))
        .unwrap_or_else(|| joined.clone());
    let r = ui.add(
        egui::TextEdit::singleline(&mut text)
            .hint_text(tr(lang, "e.g. cat, dog, bird"))
            .desired_width(320.0),
    );
    let parsed: Vec<String> = text
        .split(',')
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
        .collect();
    let valid = Labels::valid_tags(&parsed);
    if !valid {
        ui.colored_label(
            ui.visuals().error_fg_color,
            tr(lang, "Tag names must be unique."),
        );
    }
    let mut changed = false;
    if r.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, text));
    } else {
        if r.lost_focus() && valid && parsed != s.labels.tags {
            s.labels.tags = parsed;
            changed = true;
        }
        ui.data_mut(|d| d.remove::<String>(id));
    }
    changed
}

fn dataset_roots_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    let hint = if cfg!(windows) {
        "D:\\datasets"
    } else {
        "/data/datasets"
    };
    folder_list_widget(&mut s.dataset.roots, "dataset.roots", hint, ui)
}

/// 1 行に 1 つのフォルダ。打っているあいだは反映せず、欄を離れたときに設定にする。
fn folder_list_widget(list: &mut Vec<String>, key: &str, hint: &str, ui: &mut egui::Ui) -> bool {
    let id = ui.make_persistent_id((key, "edit"));
    let mut text: String = ui
        .data_mut(|d| d.get_temp(id))
        .unwrap_or_else(|| list.join("\n"));
    let r = ui.add(
        egui::TextEdit::multiline(&mut text)
            .hint_text(hint)
            .desired_rows(3)
            .desired_width(420.0),
    );
    let parsed: Vec<String> = text
        .lines()
        .map(|l| l.trim().to_owned())
        .filter(|l| !l.is_empty())
        .collect();
    let mut changed = false;
    if r.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, text));
    } else {
        if r.lost_focus() && parsed != *list {
            *list = parsed;
            changed = true;
        }
        ui.data_mut(|d| d.remove::<String>(id));
    }
    changed
}

fn search_groups_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    groups_editor(
        ui,
        lang,
        "dataset.search_groups.edit",
        "Patient = PatientID; PatientName",
        &mut s.dataset.search_groups,
    )
}

fn metadata_groups_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    groups_editor(
        ui,
        lang,
        "metadata.groups.edit",
        "Camera = EXIF/Model; EXIF/LensModel",
        &mut s.metadata.groups,
    )
}

/// 1 行に 1 組。読めない行があるうちは反映しない（打っている途中の行で組が消えないように）。
fn groups_editor(
    ui: &mut egui::Ui,
    lang: Language,
    id: &str,
    hint: &str,
    groups: &mut Vec<SearchGroup>,
) -> bool {
    let id = ui.make_persistent_id(id);
    let mut text: String = ui.data_mut(|d| d.get_temp(id)).unwrap_or_else(|| {
        groups
            .iter()
            .map(SearchGroup::to_line)
            .collect::<Vec<_>>()
            .join("\n")
    });
    let r = ui.add(
        egui::TextEdit::multiline(&mut text)
            .hint_text(hint)
            .desired_rows(4)
            .desired_width(420.0),
    );
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let parsed: Vec<SearchGroup> = lines
        .iter()
        .filter_map(|l| SearchGroup::parse_line(l))
        .collect();
    let mut names = std::collections::HashSet::new();
    let unique = parsed.iter().all(|g| names.insert(g.name.as_str()));
    let valid = parsed.len() == lines.len() && unique;
    if !valid {
        ui.colored_label(
            ui.visuals().error_fg_color,
            tr(
                lang,
                "Write each line as name = key; key, with a different name on each line.",
            ),
        );
    }
    let mut changed = false;
    if r.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, text));
    } else {
        if r.lost_focus() && valid && parsed != *groups {
            *groups = parsed;
            changed = true;
        }
        ui.data_mut(|d| d.remove::<String>(id));
    }
    changed
}

/// 隠した項目を 1 行に 1 つ並べ、✕ で元に戻す。足すのはメタデータ欄の右クリックから。
fn hidden_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    if s.metadata.hidden.is_empty() {
        ui.weak(tr(lang, "Nothing is hidden."));
        return false;
    }
    let mut remove = None;
    for (i, id) in s.metadata.hidden.iter().enumerate() {
        ui.horizontal(|ui| {
            if ui
                .small_button(icon::X)
                .on_hover_text(tr(lang, "Show it again"))
                .clicked()
            {
                remove = Some(i);
            }
            ui.label(id);
        });
    }
    if let Some(i) = remove {
        s.metadata.hidden.remove(i);
    }
    remove.is_some()
}

fn heading_style_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.metadata.heading_style;
    ui.horizontal(|ui| {
        for (choice, label) in [
            (HeadingStyle::Color, "Accent color"),
            (HeadingStyle::Underline, "Underline"),
            (HeadingStyle::Both, "Color and underline"),
            (HeadingStyle::Plain, "Plain"),
        ] {
            ui.radio_value(&mut s.metadata.heading_style, choice, tr(lang, label));
        }
    });
    s.metadata.heading_style != before
}

fn remember_open_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.metadata.remember_open, tr(lang, "Remember"))
        .changed()
}

fn probe_color_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    color_format_radio(ui, lang, &mut s.metadata.color_format)
}

fn report_theme_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    use crate::settings::ReportTheme;
    let before = s.report.theme;
    for choice in ReportTheme::ALL {
        let (name, about) = match choice {
            ReportTheme::Paper => (
                "Paper",
                "White page, serif type, numbered figures, tables with three rules.",
            ),
            ReportTheme::Lab => (
                "Technical note",
                "Sans-serif type, monospaced numbers, a light grid, colors told apart with any color vision.",
            ),
            ReportTheme::Dark => ("vw dark", "The dark gray and thin lines of the vw window."),
            ReportTheme::Mono => (
                "Print in black",
                "Black only; lines are told apart by dashes and markers.",
            ),
        };
        ui.horizontal(|ui| {
            ui.radio_value(&mut s.report.theme, choice, tr(lang, name));
            ui.weak(tr(lang, about));
        });
    }
    s.report.theme != before
}

fn open_profile_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.measure.open_profile, tr(lang, "Enabled"))
        .changed()
}

fn open_spectrum_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.measure.open_spectrum, tr(lang, "Enabled"))
        .changed()
}

/// 水準をカンマ区切りで編集する。確定したときに正しい並びなら反映する（[`tags_widget`] と同じ）。
fn contour_levels_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let id = ui.make_persistent_id("contours.levels.edit");
    let joined = s
        .contours
        .levels
        .iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let mut text: String = ui
        .data_mut(|d| d.get_temp(id))
        .unwrap_or_else(|| joined.clone());
    let r = ui.add(
        egui::TextEdit::singleline(&mut text)
            .hint_text("-3, 3, 6, 12, 24, 48, 96")
            .desired_width(320.0),
    );
    let parsed: Option<Vec<f64>> = text
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| t.parse::<f64>().ok())
        .collect();
    let valid = parsed
        .as_deref()
        .is_some_and(crate::settings::ContourSettings::valid_levels);
    if !valid {
        ui.colored_label(
            ui.visuals().error_fg_color,
            tr(lang, "Write 1 to 32 numbers separated by commas."),
        );
    }
    let mut changed = false;
    if r.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, text));
    } else {
        if r.lost_focus()
            && valid
            && let Some(levels) = parsed
            && levels != s.contours.levels
        {
            s.contours.levels = levels;
            changed = true;
        }
        ui.data_mut(|d| d.remove::<String>(id));
    }
    changed
}

fn contour_mode_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    use crate::contours::Mode;
    let before = s.contours.mode;
    ui.horizontal(|ui| {
        ui.radio_value(
            &mut s.contours.mode,
            Mode::Noise,
            tr(lang, "Multiples of the noise"),
        );
        ui.radio_value(&mut s.contours.mode, Mode::Values, tr(lang, "Pixel values"));
    });
    s.contours.mode != before
}

fn contour_color_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    hex_color_widget(&mut s.contours.color, Color32::from_rgb(0, 229, 255), ui)
}

fn contour_width_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    let r = ui.add(
        egui::DragValue::new(&mut s.contours.width)
            .range(crate::settings::ContourSettings::WIDTH_RANGE)
            .speed(0.05)
            .fixed_decimals(1),
    );
    (r.changed() && !r.dragged()) || r.drag_stopped()
}

fn moment_orders_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        for (order, label) in [(0u8, "Moment 0"), (1, "Moment 1"), (2, "Moment 2")] {
            let mut on = s.moments.orders.contains(&order);
            // 最後の 1 つは外せない（何も選ばない既定は、窓で選び直すことになるだけなので）。
            let only = on && s.moments.orders.len() == 1;
            if ui
                .add_enabled(!only, egui::Checkbox::new(&mut on, tr(lang, label)))
                .changed()
            {
                if on {
                    s.moments.orders.push(order);
                    s.moments.orders.sort_unstable();
                } else {
                    s.moments.orders.retain(|o| *o != order);
                }
                changed = true;
            }
        }
    });
    changed
}

fn moment_clip_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let r = ui.add(
        egui::DragValue::new(&mut s.moments.clip)
            .range(crate::settings::MomentSettings::CLIP_RANGE)
            .speed(0.1)
            .max_decimals(2)
            .suffix(tr(lang, " x noise")),
    );
    (r.changed() && !r.dragged()) || r.drag_stopped()
}

fn roi_bins_widget(s: &mut Settings, ui: &mut egui::Ui, _lang: Language) -> bool {
    ui.add(egui::DragValue::new(&mut s.measure.roi_bins).range(4..=4096))
        .changed()
}

fn band_stat_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.measure.band_stat;
    ui.horizontal(|ui| {
        for stat in crate::roi_graph::BandStat::ALL {
            ui.radio_value(&mut s.measure.band_stat, stat, tr(lang, stat.title()));
        }
    });
    s.measure.band_stat != before
}

fn roi_color_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    color_format_radio(ui, lang, &mut s.roi.color_format)
}

fn color_format_radio(ui: &mut egui::Ui, lang: Language, value: &mut ColorFormat) -> bool {
    let before = *value;
    ui.horizontal(|ui| {
        for (choice, label) in [
            (ColorFormat::Rgb, "RGB numbers (R 128 G 64 B 255)"),
            (ColorFormat::Hex, "Color code (#8040FF)"),
        ] {
            ui.radio_value(value, choice, tr(lang, label));
        }
    });
    *value != before
}

fn event_gap_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.add(
        egui::DragValue::new(&mut s.dataset.event_gap_hours)
            .range(crate::settings::Dataset::GAP_RANGE)
            .speed(0.5)
            .suffix(tr(lang, " h")),
    )
    .changed()
}

fn event_distance_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.add(
        egui::DragValue::new(&mut s.dataset.event_distance_km)
            .range(crate::settings::Dataset::DISTANCE_RANGE)
            .speed(1.0)
            .suffix(tr(lang, " km")),
    )
    .changed()
}

/// 名前を変えるか消すだけ。条件はデータセットの画面で開いて直し、同じ名前で取っておき直す。
fn saved_searches_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let searches = &mut s.dataset.saved_searches;
    if searches.is_empty() {
        ui.weak(tr(lang, "None yet."));
        return false;
    }
    let mut changed = false;
    let mut remove = None;
    for (i, search) in searches.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            let id = ui.make_persistent_id(("dataset.saved_searches.name", i));
            let mut name: String = ui
                .data_mut(|d| d.get_temp(id))
                .unwrap_or_else(|| search.name.clone());
            let r = ui.add(egui::TextEdit::singleline(&mut name).desired_width(200.0));
            if r.has_focus() {
                ui.data_mut(|d| d.insert_temp(id, name));
            } else {
                if r.lost_focus() && !name.trim().is_empty() && name.trim() != search.name {
                    search.name = name.trim().to_owned();
                    changed = true;
                }
                ui.data_mut(|d| d.remove::<String>(id));
            }
            if ui
                .button(icon::TRASH)
                .on_hover_text(tr(lang, "Delete"))
                .clicked()
            {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = remove {
        searches.remove(i);
        changed = true;
    }
    changed
}

/// タグと同じくカンマ区切りで編集する。
fn dataset_fields_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let id = ui.make_persistent_id("dataset.fields.edit");
    let mut text: String = ui
        .data_mut(|d| d.get_temp(id))
        .unwrap_or_else(|| s.dataset.fields.join(", "));
    let r = ui.add(
        egui::TextEdit::singleline(&mut text)
            .hint_text("Source, Purpose")
            .desired_width(320.0),
    );
    let parsed: Vec<String> = text
        .split(',')
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
        .collect();
    let valid = Labels::valid_tags(&parsed);
    if !valid {
        ui.colored_label(
            ui.visuals().error_fg_color,
            tr(lang, "Field names must be unique."),
        );
    }
    let mut changed = false;
    if r.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, text));
    } else {
        if r.lost_focus() && valid && parsed != s.dataset.fields {
            s.dataset.fields = parsed;
            changed = true;
        }
        ui.data_mut(|d| d.remove::<String>(id));
    }
    changed
}

fn probe_extensions_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let id = ui.make_persistent_id("dicom.probe_extensions.edit");
    let check = |t: &str| vw_core::ProbeExtensions::new(t).err();
    pattern_widget(&mut s.dicom.probe_extensions, id, check, ui, lang)
}

fn hdf_extensions_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let id = ui.make_persistent_id("netcdf.hdf_extensions.edit");
    let check = |t: &str| vw_core::ProbeExtensions::new(t).err();
    pattern_widget(&mut s.netcdf.hdf_extensions, id, check, ui, lang)
}

fn duplicate_ignore_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let id = ui.make_persistent_id("duplicates.ignore_names.edit");
    let check = |t: &str| regex::Regex::new(t).err().map(|e| e.to_string());
    pattern_widget(&mut s.duplicates.ignore_names, id, check, ui, lang)
}

fn duplicate_min_size_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.add(
        egui::DragValue::new(&mut s.duplicates.min_file_bytes)
            .speed(64.0)
            .suffix(tr(lang, " bytes")),
    )
    .changed()
}

fn duplicate_delay_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.add(
        egui::DragValue::new(&mut s.duplicates.follow_delay_ms)
            .range(crate::settings::DuplicatesSettings::DELAY_RANGE)
            .speed(10.0)
            .suffix(tr(lang, " ms")),
    )
    .changed()
}

/// 正規表現を編集する。タグと同じく確定したときに反映する。1 文字ごとに反映すると、
/// 打っている途中の正しくない式のたびにフォルダを読み直すことになるため。
fn pattern_widget(
    pattern: &mut String,
    id: egui::Id,
    check: impl Fn(&str) -> Option<String>,
    ui: &mut egui::Ui,
    lang: Language,
) -> bool {
    let mut text: String = ui
        .data_mut(|d| d.get_temp(id))
        .unwrap_or_else(|| pattern.clone());
    let r = ui.add(
        egui::TextEdit::singleline(&mut text)
            .font(egui::TextStyle::Monospace)
            .desired_width(320.0),
    );
    let error = check(&text);
    if let Some(e) = &error {
        let first = e.lines().last().unwrap_or_default();
        ui.colored_label(
            ui.visuals().error_fg_color,
            format!("{}: {first}", tr(lang, "Not a valid regular expression")),
        );
    }
    let mut changed = false;
    if r.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, text));
    } else {
        if r.lost_focus() && error.is_none() && text != *pattern {
            *pattern = text;
            changed = true;
        }
        ui.data_mut(|d| d.remove::<String>(id));
    }
    changed
}

fn advance_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.labels.advance, tr(lang, "Enabled"))
        .changed()
}

fn export_strip_location_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    ui.checkbox(&mut s.labels.export_strip_location, tr(lang, "Enabled"))
        .changed()
}

fn header_click_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.behavior.header_click;
    ui.horizontal(|ui| {
        for (choice, label) in [
            (HeaderClick::Select, "Select only"),
            (HeaderClick::SelectAndToggle, "Select and expand/collapse"),
        ] {
            ui.radio_value(&mut s.behavior.header_click, choice, tr(lang, label));
        }
    });
    s.behavior.header_click != before
}

fn path_display_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let before = s.metadata.path;
    ui.horizontal(|ui| {
        for (choice, label) in [
            (PathDisplay::Full, "Full path"),
            (PathDisplay::Name, "File name only"),
        ] {
            ui.radio_value(&mut s.metadata.path, choice, tr(lang, label));
        }
    });
    s.metadata.path != before
}

fn background_widget(s: &mut Settings, ui: &mut egui::Ui, lang: Language) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        changed = ui
            .add(
                egui::TextEdit::singleline(&mut s.viewer.background)
                    .hint_text(tr(lang, "Theme default"))
                    .desired_width(110.0),
            )
            .changed();
        let text = s.viewer.background.trim();
        match parse_hex_color(text) {
            Some(c) => {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                ui.painter().rect_filled(rect, 0.0, c);
                ui.painter().rect_stroke(
                    rect,
                    0.0,
                    ui.visuals().widgets.noninteractive.bg_stroke,
                    egui::StrokeKind::Inside,
                );
            }
            None if !text.is_empty() => {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    tr(lang, "Use the #RRGGBB format."),
                );
            }
            None => {}
        }
    });
    changed
}

/// `query` の語（空白区切り）がすべて `texts` のどれかに含まれるか。大文字小文字は区別しない。
pub fn matches(query: &str, texts: &[&str]) -> bool {
    let haystack = texts.join("\n").to_lowercase();
    query
        .split_whitespace()
        .all(|word| haystack.contains(&word.to_lowercase()))
}

/// キー割り当ての操作の結果。該当する操作の行の下に出す。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Notice {
    Refused(Refusal),
    /// 割り当てたが、OS がそのキーを使っていることが多い。
    OsReserved(&'static str),
    Clipboard,
}

/// 設定画面の 1 フレーム分の結果。
#[derive(Default)]
pub struct Response {
    /// 設定が変わった。反映と保存が要る。
    pub changed: bool,
    pub open_file: bool,
    pub open_log_folder: bool,
    pub close: bool,
    /// ログに出すこと（接続確認の結果）。`true` なら成功。
    pub logs: Vec<(bool, String)>,
}

/// 設定画面の状態。
#[derive(Default)]
pub struct SettingsUi {
    query: String,
    /// キー入力を待っている操作。
    capturing: Option<Action>,
    notice: Option<(Action, Notice)>,
    jump: Option<Section>,
    /// キーの割り当ての中で、目次から飛ぶまとまり。
    key_jump: Option<KeyGroup>,
    /// キーの割り当ての中で、いま見ているまとまり。節と同じく前のフレームの位置から決める。
    current_group: Option<KeyGroup>,
    seen_group: Option<KeyGroup>,
    /// 目次で強調する、いま見ている節。前のフレームで描いた位置から決める。
    current: Option<Section>,
    /// 描いている途中のフレームで、見ている節の候補。
    seen: Option<Section>,
    focus_search: bool,
    destinations: Destinations,
    send_apps: SendApps,
}

impl SettingsUi {
    /// 送信先の設定へ移る（送信先がないまま送ろうとしたとき）。
    pub fn show_destinations(&mut self) {
        self.query.clear();
        self.jump = Some(Section::DicomSend);
    }

    /// 送り先のアプリの設定へ移る（「送る ▸」の「アプリを設定...」）。
    pub fn show_send_apps(&mut self) {
        self.query.clear();
        self.jump = Some(Section::SendApps);
    }

    /// キーの割り当てへ移る（ヘルプの「キーの一覧」）。
    pub fn show_keys(&mut self) {
        self.query.clear();
        self.jump = Some(Section::Keys);
    }

    /// 画面を開いたときに呼ぶ。すぐ検索語を打てるようにする。
    pub fn opened(&mut self) {
        self.focus_search = true;
        self.capturing = None;
        self.notice = None;
    }

    /// キー入力待ちなら、このフレームのキー入力を割り当てに使い、他の処理に渡らないよう取り除く。
    /// 割り当てが変わったら true。
    pub fn capture_keys(&mut self, ctx: &egui::Context, keymap: &mut Keymap) -> bool {
        let Some(action) = self.capturing else {
            return false;
        };
        let events = ctx.input_mut(|i| {
            let (keys, rest) = std::mem::take(&mut i.events).into_iter().partition(|e| {
                matches!(
                    e,
                    Event::Key { .. } | Event::Text(_) | Event::Copy | Event::Cut | Event::Paste(_)
                )
            });
            i.events = rest;
            keys
        });
        let (outcome, notice) = capture(action, &events, keymap, Os::CURRENT);
        match outcome {
            Capture::Waiting => {}
            Capture::Cancelled => self.capturing = None,
            Capture::Done => {
                self.capturing = None;
                self.notice = notice.map(|n| (action, n));
                return true;
            }
            Capture::Rejected => {
                self.capturing = None;
                self.notice = notice.map(|n| (action, n));
            }
        }
        false
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        settings: &mut Settings,
        file: Option<&str>,
        file_exists: bool,
    ) -> Response {
        let lang = settings.appearance.language;
        let mut out = Response::default();

        egui::Panel::top("settings_header").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui
                    .button(format!("{} {}", icon::ARROW_LEFT, tr(lang, "Back")))
                    .clicked()
                {
                    out.close = true;
                }
                ui.heading(tr(lang, "Settings"));
            });
            ui.horizontal(|ui| {
                ui.label(icon::MAGNIFYING_GLASS);
                let search = ui.add(
                    egui::TextEdit::singleline(&mut self.query)
                        .hint_text(tr(lang, "Search settings"))
                        .desired_width((ui.available_width() - 200.0).max(120.0)),
                );
                if std::mem::take(&mut self.focus_search) {
                    search.request_focus();
                }
                let open = ui.add_enabled(
                    file.is_some(),
                    egui::Button::new(format!(
                        "{} {}",
                        icon::FILE_TEXT,
                        tr(lang, "Open settings file")
                    )),
                );
                if open.clicked() {
                    out.open_file = true;
                }
            });
            if let Some(path) = file {
                let note = if file_exists {
                    path.to_owned()
                } else {
                    format!("{path} ({})", tr(lang, "Not saved yet"))
                };
                ui.weak(RichText::new(note).small().monospace());
            }
            ui.add_space(2.0);
        });

        egui::Panel::left("settings_nav")
            .exact_size(170.0)
            .show(ui, |ui| {
                ui.add_space(4.0);
                for s in Section::ALL {
                    if ui
                        .selectable_label(self.current == Some(s), tr(lang, s.title()))
                        .clicked()
                    {
                        self.query.clear();
                        self.jump = Some(s);
                    }
                }
                // キーの割り当ては 90 を超えて長いので、まとまりにも目次から飛べるようにする。
                ui.indent("key_groups", |ui| {
                    for g in KeyGroup::ALL {
                        if g == KeyGroup::Fullscreen {
                            continue;
                        }
                        let viewing =
                            self.current == Some(Section::Keys) && self.current_group == Some(g);
                        if ui.selectable_label(viewing, tr(lang, g.title())).clicked() {
                            self.query.clear();
                            self.key_jump = Some(g);
                        }
                    }
                });
            });

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink(false)
                .show(ui, |ui| {
                    ui.set_max_width(760.0);
                    let mut any = false;
                    self.seen = None;
                    self.seen_group = None;
                    for section in Section::ALL {
                        any |= self.section_ui(ui, section, settings, &mut out);
                    }
                    self.current = self.seen;
                    self.current_group = self.seen_group;
                    if !any {
                        ui.add_space(8.0);
                        ui.weak(tr(lang, "No settings match"));
                    }
                });
        });
        out
    }

    /// 1 つの節を描く。検索で 1 項目も残らなければ見出しも出さず false を返す。
    fn section_ui(
        &mut self,
        ui: &mut egui::Ui,
        section: Section,
        settings: &mut Settings,
        out: &mut Response,
    ) -> bool {
        let lang = settings.appearance.language;
        let items: Vec<&Item> = ITEMS
            .iter()
            .filter(|i| i.section == section)
            .filter(|i| {
                matches(
                    &self.query,
                    &[
                        i.key,
                        i.title,
                        i.description,
                        tr(lang, i.title),
                        tr(lang, i.description),
                    ],
                )
            })
            .collect();
        // 全画面スライドショーの間だけ働くキーは、その節に並べる。
        let scope = match section {
            Section::Keys => Some(Scope::Main),
            Section::Fullscreen => Some(Scope::Fullscreen),
            _ => None,
        };
        let actions: Vec<Action> = Action::ALL
            .iter()
            .copied()
            .filter(|a| Some(a.scope()) == scope)
            .filter(|a| self.action_matches(*a, &settings.keys, lang))
            .collect();
        let destinations = section == Section::DicomSend
            && matches(
                &self.query,
                &[
                    "dicom_send.destinations",
                    "Destinations",
                    tr(lang, "Destinations"),
                ],
            );
        let send_apps = section == Section::SendApps
            && matches(
                &self.query,
                &["send.apps", "Send to apps", tr(lang, "Send to apps")],
            );
        let log_folder = section == Section::Log
            && matches(
                &self.query,
                &["log.folder", "Log folder", tr(lang, "Log folder")],
            );
        if items.is_empty() && actions.is_empty() && !destinations && !send_apps && !log_folder {
            return false;
        }

        ui.add_space(8.0);
        let heading = ui.label(
            RichText::new(tr(lang, section.title()).to_uppercase())
                .small()
                .strong(),
        );
        if self.jump == Some(section) {
            heading.scroll_to_me(Some(Align::TOP));
            self.jump = None;
        }
        // 見出しが表示の上端より上へ流れた節のうち、最後のものが見ている節。
        // どれも流れていなければ一番上の節。
        if self.seen.is_none() || heading.rect.top() <= ui.clip_rect().top() + VIEWING_MARGIN {
            self.seen = Some(section);
        }
        ui.separator();

        for item in items {
            item_frame(ui, |ui| {
                title_line(ui, tr(lang, item.title), item.key);
                ui.weak(tr(lang, item.description));
                if (item.widget)(settings, ui, lang) {
                    out.changed = true;
                }
            });
        }
        for group in KeyGroup::ALL {
            let in_group: Vec<Action> = actions
                .iter()
                .copied()
                .filter(|a| a.group() == group)
                .collect();
            if in_group.is_empty() {
                continue;
            }
            // 全画面スライドショーの節は 1 つのまとまりだけなので、見出しを重ねない。
            if section == Section::Keys {
                ui.add_space(6.0);
                let heading = ui.label(RichText::new(tr(lang, group.title())).strong());
                if self.key_jump == Some(group) {
                    heading.scroll_to_me(Some(Align::TOP));
                    self.key_jump = None;
                }
                if self.seen_group.is_none()
                    || heading.rect.top() <= ui.clip_rect().top() + VIEWING_MARGIN
                {
                    self.seen_group = Some(group);
                }
            }
            for action in in_group {
                if self.action_ui(ui, action, &mut settings.keys, lang) {
                    out.changed = true;
                }
            }
        }
        if send_apps {
            item_frame(ui, |ui| {
                title_line(ui, tr(lang, "Send to apps"), "send.apps");
                ui.weak(tr(
                    lang,
                    "Apps listed in Send to in the right-click menu. In the arguments, write {path} or {paths}. {path} passes one file at a time (the app starts once per file); {paths} passes all the selected files at once (the app starts once). {dir} is the folder of the file and {name} is its name. Without any of them, the files are added at the end. Extensions: a regular expression for the whole extension, case-insensitive, e.g. nef|arw|cr[23]; empty means any file. Writing dicom there also takes DICOM files without an extension. Output: show what the app prints and its exit code in the log (for command-line apps).",
                ));
                self.send_apps.ui(ui, settings, out);
            });
        }
        if destinations {
            item_frame(ui, |ui| {
                title_line(ui, tr(lang, "Destinations"), "dicom_send.destinations");
                ui.weak(tr(
                    lang,
                    "Where Send to in the right-click menu sends files. Test sends a C-ECHO to check the settings.",
                ));
                self.destinations.ui(ui, settings, out);
            });
        }
        if log_folder {
            item_frame(ui, |ui| {
                title_line(ui, tr(lang, "Log folder"), "log.folder");
                ui.weak(tr(
                    lang,
                    "The logs folder next to the settings file, where the log files are written.",
                ));
                if ui
                    .button(format!(
                        "{} {}",
                        icon::FOLDER_OPEN,
                        tr(lang, "Open the log folder")
                    ))
                    .clicked()
                {
                    out.open_log_folder = true;
                }
            });
        }
        true
    }

    fn action_matches(&self, action: Action, keymap: &Keymap, lang: Language) -> bool {
        let key = format!("keys.{}", action.id());
        let combos: Vec<String> = keymap
            .keys(action)
            .iter()
            .map(KeyCombo::to_string)
            .collect();
        let group = action.group().title();
        let mut texts = vec![
            key.as_str(),
            action.title(),
            tr(lang, action.title()),
            group,
            tr(lang, group),
        ];
        texts.extend(combos.iter().map(String::as_str));
        matches(&self.query, &texts)
    }

    /// ホットキー 1 行。キーの一覧（クリックで削除）、追加、既定に戻すボタン。
    fn action_ui(
        &mut self,
        ui: &mut egui::Ui,
        action: Action,
        keymap: &mut Keymap,
        lang: Language,
    ) -> bool {
        let mut changed = false;
        let duplicates = keymap.duplicates();
        item_frame(ui, |ui| {
            title_line(
                ui,
                tr(lang, action.title()),
                &format!("keys.{}", action.id()),
            );
            ui.horizontal_wrapped(|ui| {
                let keys = keymap.keys(action).to_vec();
                if keys.is_empty() {
                    ui.weak(tr(lang, "No keys"));
                }
                for k in keys {
                    let duplicated = duplicates
                        .iter()
                        .any(|(c, actions)| *c == k && actions.contains(&action));
                    let reserved = os_conflict(Os::CURRENT, action, k);
                    // 等幅にしない。アイコンフォントは本文（プロポーショナル）にしか組み込んでいないため。
                    let mut text = RichText::new(format!("{k}  {}", icon::X));
                    let mut tip = tr(lang, "Click to remove").to_owned();
                    if duplicated {
                        text = text.color(ui.visuals().error_fg_color);
                        tip = format!("{}\n{tip}", tr(lang, "Also assigned to another action."));
                    } else if let Some(r) = reserved {
                        text = text.color(ui.visuals().warn_fg_color);
                        tip = format!(
                            "{}\n{tip}",
                            tr1(lang, "Used by the OS for \"{}\".", tr(lang, r))
                        );
                    }
                    if ui.button(text).on_hover_text(tip).clicked() {
                        keymap.unassign(action, k);
                        self.notice = None;
                        changed = true;
                    }
                }
                if self.capturing == Some(action) {
                    let waiting = ui.add(
                        egui::Button::new(tr(
                            lang,
                            "Press a key or a mouse side button... (Esc to cancel)",
                        ))
                        .selected(true),
                    );
                    if waiting.clicked() {
                        self.capturing = None;
                    }
                } else if ui
                    .button(icon::PLUS)
                    .on_hover_text(tr(lang, "Add key"))
                    .clicked()
                {
                    self.capturing = Some(action);
                    self.notice = None;
                }
                let reset = ui
                    .add_enabled(
                        !keymap.is_default(action),
                        egui::Button::new(icon::ARROW_COUNTER_CLOCKWISE),
                    )
                    .on_hover_text(tr(lang, "Reset to default"));
                if reset.clicked() {
                    keymap.reset(action);
                    self.notice = None;
                    changed = true;
                }
            });
            if let Some((a, notice)) = self.notice
                && a == action
            {
                let (color, text) = notice_text(ui, notice, lang);
                ui.colored_label(color, text);
            }
        });
        changed
    }
}

fn notice_text(ui: &egui::Ui, notice: Notice, lang: Language) -> (Color32, String) {
    let v = ui.visuals();
    match notice {
        Notice::Refused(Refusal::UsedBy(other)) => (
            v.error_fg_color,
            tr1(
                lang,
                "Already used by \"{}\". Remove it there first.",
                tr(lang, other.title()),
            ),
        ),
        Notice::Refused(Refusal::AlreadyAssigned) => (
            v.warn_fg_color,
            tr(lang, "Already assigned to this action.").to_owned(),
        ),
        Notice::OsReserved(what) => (
            v.warn_fg_color,
            tr1(
                lang,
                "Assigned. Note: the OS usually uses this key for \"{}\", so it may not reach vw.",
                tr(lang, what),
            ),
        ),
        Notice::Clipboard => (
            v.error_fg_color,
            tr(
                lang,
                "Clipboard keys (Ctrl+C, Ctrl+X, Ctrl+V) are reserved by the OS.",
            )
            .to_owned(),
        ),
    }
}

/// 項目の枠。ホバーで左端に細線を出して、どの項目を触っているかを示す。
fn item_frame(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    let r = egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        })
        .response;
    if ui.rect_contains_pointer(r.rect) {
        let x = r.rect.left() + 0.5;
        ui.painter().vline(
            x,
            r.rect.y_range(),
            egui::Stroke::new(2.0, ui.visuals().selection.stroke.color),
        );
    }
}

/// 節の見出しが表示の上端からこれだけ下にあれば、もうその節を見ているとみなす。
/// 目次で飛んだときに見出しがちょうど上端に来ても、その節が選ばれるように。
const VIEWING_MARGIN: f32 = 24.0;

/// 項目の名前と、設定ファイルでのキー。キーは設定ファイルを直接書く人向けの添え書きなので、
/// 名前より目立たないよう小さく薄くする。
fn title_line(ui: &mut egui::Ui, title: &str, key: &str) {
    ui.horizontal(|ui| {
        ui.strong(title);
        let color = ui.visuals().weak_text_color().gamma_multiply(0.75);
        ui.label(RichText::new(key).size(10.5).monospace().color(color));
    });
}

/// キー入力待ちの結果。
#[derive(Debug, PartialEq, Eq)]
enum Capture {
    /// まだキーが押されていない。
    Waiting,
    Cancelled,
    /// 割り当てた。
    Done,
    /// 割り当てられなかった。
    Rejected,
}

/// キー入力待ちの `action` に、`events` の最初のキーを割り当てる。
/// Esc（修飾キーなし）は取り消し。修飾キー単独の押下は読み飛ばし、続くキーを待つ。
fn capture(
    action: Action,
    events: &[Event],
    keymap: &mut Keymap,
    os: Os,
) -> (Capture, Option<Notice>) {
    for e in events {
        match e {
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } if !is_modifier(*key) => {
                let combo = KeyCombo::from_event(*key, *modifiers);
                if combo == KeyCombo::plain(egui::Key::Escape) {
                    return (Capture::Cancelled, None);
                }
                return match keymap.assign(action, combo) {
                    Ok(()) => (
                        Capture::Done,
                        os_conflict(os, action, combo).map(Notice::OsReserved),
                    ),
                    Err(r) => (Capture::Rejected, Some(Notice::Refused(r))),
                };
            }
            Event::PointerButton {
                button,
                pressed: true,
                modifiers,
                ..
            } => {
                let Some(combo) = KeyCombo::from_pointer(*button, *modifiers) else {
                    continue;
                };
                return match keymap.assign(action, combo) {
                    Ok(()) => (Capture::Done, None),
                    Err(r) => (Capture::Rejected, Some(Notice::Refused(r))),
                };
            }
            Event::Copy | Event::Cut | Event::Paste(_) => {
                return (Capture::Rejected, Some(Notice::Clipboard));
            }
            _ => {}
        }
    }
    (Capture::Waiting, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Key, Modifiers};

    fn press(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn empty_query_matches_everything() {
        assert!(matches("", &["Theme"]));
        assert!(matches("   ", &[]));
    }

    #[test]
    fn query_is_case_insensitive() {
        assert!(matches("THEME", &["appearance.theme"]));
    }

    #[test]
    fn every_word_must_be_found_somewhere() {
        let texts = ["Theme", "Follow the OS dark/light setting"];
        assert!(matches("theme dark", &texts));
        assert!(!matches("theme zoom", &texts));
    }

    #[test]
    fn japanese_text_is_searchable() {
        assert!(matches("テーマ", &["Theme", "テーマ"]));
    }

    #[test]
    fn every_setting_has_japanese_title_and_description() {
        for i in ITEMS {
            assert_ne!(tr(Language::Japanese, i.title), i.title);
            assert_ne!(tr(Language::Japanese, i.description), i.description);
        }
        for s in Section::ALL {
            assert_ne!(tr(Language::Japanese, s.title()), s.title());
        }
    }

    #[test]
    fn setting_keys_are_unique() {
        for (n, i) in ITEMS.iter().enumerate() {
            assert!(!ITEMS[..n].iter().any(|j| j.key == i.key), "{}", i.key);
        }
    }

    #[test]
    fn every_saved_setting_has_an_item_or_is_listed_as_hidden() {
        // 項目の一覧（ITEMS）の外で画面に出すもの。keys はキーの節が Action::ALL から並べ、
        // 送り先の表は DICOM の節が自分で描く。
        const HIDDEN: &[&str] = &["keys", "dicom_send.destinations"];
        // 1 つの項目の widget が、鍵の名前の値と一緒に変えるもの。
        const SHARED: &[(&str, &[&str])] = &[
            ("slot_bar.top", &["slot_bar.bottom"]),
            ("wall_bar.left", &["wall_bar.right"]),
            ("check.clipping_high", &["check.clipping_low"]),
            ("check.peaking_threshold", &["check.peaking_dim"]),
            (
                "check.auto_stretch_background",
                &["check.auto_stretch_shadows", "check.auto_stretch_linked"],
            ),
            (
                "subframes.fwhm_ratio",
                &[
                    "subframes.eccentricity",
                    "subframes.stars_ratio",
                    "subframes.background_sigmas",
                ],
            ),
        ];
        for (item, _) in SHARED {
            assert!(ITEMS.iter().any(|i| i.key == *item), "{item}");
        }
        let toml = Settings::default().to_toml();
        let mut table = String::new();
        let mut missing = Vec::new();
        for line in toml.lines() {
            let line = line.trim();
            if let Some(t) = line.strip_prefix("[[").or_else(|| line.strip_prefix('[')) {
                table = t.trim_end_matches(']').to_owned();
                continue;
            }
            let Some((key, _)) = line.split_once(" = ") else {
                continue;
            };
            let full = format!("{table}.{key}");
            let covered = |k: &str| full == k || full.starts_with(&format!("{k}.")) || table == k;
            let shared = SHARED.iter().flat_map(|(_, keys)| keys.iter());
            if !ITEMS.iter().any(|i| covered(i.key))
                && !HIDDEN.iter().chain(shared).any(|k| covered(k))
            {
                missing.push(full);
            }
        }
        assert!(missing.is_empty(), "no settings item for: {missing:?}");
    }

    #[test]
    fn setting_keys_point_at_real_toml_entries() {
        let toml = Settings::default().to_toml();
        for i in ITEMS.iter().filter(|i| i.key != UNTIL_RESTART) {
            let (table, field) = i.key.rsplit_once('.').unwrap();
            // 表の配列（検索のグループなど）は `[[table.field]]`、入れ子の表（判定の閾値）は
            // `[table.field]` の見出しで書かれる。
            let as_value =
                toml.contains(&format!("[{table}]")) && toml.contains(&format!("{field} = "));
            let as_tables = toml.contains(&format!("[[{}]]", i.key));
            let as_table = toml.contains(&format!("[{}]", i.key));
            assert!(as_value || as_tables || as_table, "{}", i.key);
        }
    }

    #[test]
    fn capture_waits_until_a_key_arrives() {
        let mut map = Keymap::default();
        let (c, n) = capture(
            Action::NewSlot,
            &[Event::Text("x".into())],
            &mut map,
            Os::Linux,
        );
        assert_eq!((c, n), (Capture::Waiting, None));
    }

    #[test]
    fn captured_key_is_assigned() {
        let mut map = Keymap::default();
        let (c, n) = capture(
            Action::NewSlot,
            &[press(Key::Insert, Modifiers::NONE)],
            &mut map,
            Os::Linux,
        );
        assert_eq!((c, n), (Capture::Done, None));
        assert!(
            map.keys(Action::NewSlot)
                .contains(&KeyCombo::plain(Key::Insert))
        );
    }

    #[test]
    fn modifiers_are_captured_with_the_key() {
        let mut map = Keymap::default();
        let mods = Modifiers {
            ctrl: true,
            shift: true,
            ..Modifiers::NONE
        };
        capture(Action::NewSlot, &[press(Key::O, mods)], &mut map, Os::Linux);
        assert!(
            map.keys(Action::NewSlot)
                .contains(&"Ctrl+Shift+O".parse().unwrap())
        );
    }

    #[test]
    fn pressing_only_a_modifier_keeps_waiting() {
        let mut map = Keymap::default();
        let events = [
            press(Key::ControlLeft, Modifiers::CTRL),
            press(Key::AltLeft, Modifiers::ALT),
        ];
        let (c, n) = capture(Action::NewSlot, &events, &mut map, Os::Linux);
        assert_eq!((c, n), (Capture::Waiting, None));
    }

    #[test]
    fn modifier_then_key_assigns_the_combination() {
        let mut map = Keymap::default();
        let events = [
            press(Key::AltLeft, Modifiers::ALT),
            press(Key::F4, Modifiers::ALT),
        ];
        let (c, n) = capture(Action::NewSlot, &events, &mut map, Os::Linux);
        assert_eq!(
            (c, n),
            (Capture::Done, Some(Notice::OsReserved("Close window")))
        );
    }

    #[test]
    fn escape_cancels_without_assigning() {
        let mut map = Keymap::default();
        let (c, _) = capture(
            Action::NewSlot,
            &[press(Key::Escape, Modifiers::NONE)],
            &mut map,
            Os::Linux,
        );
        assert_eq!(c, Capture::Cancelled);
        assert_eq!(map, Keymap::default());
    }

    #[test]
    fn escape_with_modifier_can_be_assigned() {
        let mut map = Keymap::default();
        let (c, _) = capture(
            Action::NewSlot,
            &[press(Key::Escape, Modifiers::SHIFT)],
            &mut map,
            Os::Linux,
        );
        assert_eq!(c, Capture::Done);
    }

    #[test]
    fn key_used_elsewhere_is_rejected_with_its_owner() {
        let mut map = Keymap::default();
        let (c, n) = capture(
            Action::NewSlot,
            &[press(Key::ArrowRight, Modifiers::NONE)],
            &mut map,
            Os::Linux,
        );
        assert_eq!(c, Capture::Rejected);
        assert_eq!(n, Some(Notice::Refused(Refusal::UsedBy(Action::NextImage))));
        assert_eq!(map, Keymap::default());
    }

    #[test]
    fn os_key_is_assigned_with_a_warning() {
        let mut map = Keymap::default();
        let (c, n) = capture(
            Action::NewSlot,
            &[press(Key::F4, Modifiers::ALT)],
            &mut map,
            Os::Windows,
        );
        assert_eq!(c, Capture::Done);
        assert_eq!(n, Some(Notice::OsReserved("Close window")));
    }

    #[test]
    fn clipboard_shortcut_cannot_be_assigned() {
        let mut map = Keymap::default();
        let (c, n) = capture(Action::NewSlot, &[Event::Copy], &mut map, Os::Linux);
        assert_eq!((c, n), (Capture::Rejected, Some(Notice::Clipboard)));
    }
}

/// 送信先の表の 1 行。入力の途中（正しくない値）も持てるよう、設定とは別に持つ。
#[derive(Clone)]
struct Row {
    /// 接続確認の結果を、並べ替えや削除で取り違えないための番号。
    id: u64,
    dest: crate::settings::Destination,
    /// ポートの入力欄の文字。数字以外を打った途中も残すため。
    port: String,
}

enum Echo {
    Running(std::sync::mpsc::Receiver<Result<(), String>>),
    Done(Result<(), String>),
}

/// 送信先の表（追加・削除・接続確認）。
#[derive(Default)]
struct Destinations {
    rows: Vec<Row>,
    next_id: u64,
    echoes: std::collections::HashMap<u64, Echo>,
}

impl Destinations {
    /// 正しい行だけを設定に入れたもの。
    fn valid(&self) -> Vec<crate::settings::Destination> {
        self.rows
            .iter()
            .filter(|r| r.dest.problem().is_none())
            .map(|r| r.dest.clone())
            .collect()
    }

    fn row(&mut self, dest: crate::settings::Destination) -> Row {
        self.next_id += 1;
        Row {
            id: self.next_id,
            port: if dest.port == 0 {
                String::new()
            } else {
                dest.port.to_string()
            },
            dest,
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, settings: &mut Settings, out: &mut Response) {
        let lang = settings.appearance.language;
        // 設定ファイルが外で書き換えられたら、表を作り直す。
        if self.valid() != settings.dicom_send.destinations {
            let dests = settings.dicom_send.destinations.clone();
            self.rows = dests.into_iter().map(|d| self.row(d)).collect();
            self.echoes.clear();
        }
        for echo in self.echoes.values_mut() {
            if let Echo::Running(rx) = echo
                && let Ok(result) = rx.try_recv()
            {
                *echo = Echo::Done(result);
            }
        }
        if self.echoes.values().any(|e| matches!(e, Echo::Running(_))) {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }

        let mut edited = false;
        let mut remove = None;
        let red = Color32::from_rgb(230, 80, 80);
        egui::Grid::new("destinations")
            .num_columns(6)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                for title in ["Name", "Host", "Port", "AE title"] {
                    ui.weak(tr(lang, title));
                }
                ui.end_row();
                for (i, row) in self.rows.iter_mut().enumerate() {
                    let problem = row.dest.problem();
                    let bad = [
                        row.dest.name.trim().is_empty(),
                        row.dest.host.trim().is_empty(),
                        row.dest.port == 0,
                        !vw_dicom::net::valid_ae_title(&row.dest.ae_title),
                    ];
                    let fields: [(&mut String, f32, bool); 4] = [
                        (&mut row.dest.name, 110.0, bad[0]),
                        (&mut row.dest.host, 140.0, bad[1]),
                        (&mut row.port, 56.0, bad[2]),
                        (&mut row.dest.ae_title, 130.0, bad[3]),
                    ];
                    for (text, width, bad) in fields {
                        // グリッドのセルでは前の描画の列幅までしか広がらないため、幅は下限で与える。
                        let r = ui.add(
                            egui::TextEdit::singleline(text)
                                .desired_width(width)
                                .min_size(egui::vec2(width, 0.0)),
                        );
                        if bad {
                            ui.painter().rect_stroke(
                                r.rect,
                                2.0,
                                egui::Stroke::new(1.0, red),
                                egui::StrokeKind::Outside,
                            );
                        }
                        edited |= r.changed();
                    }
                    row.dest.port = row.port.trim().parse().unwrap_or(0);
                    ui.horizontal(|ui| {
                        let test = ui.add_enabled(
                            problem.is_none()
                                && !matches!(self.echoes.get(&row.id), Some(Echo::Running(_))),
                            egui::Button::new(tr(lang, "Test")),
                        );
                        if test.clicked() {
                            let endpoint = vw_dicom::net::Endpoint {
                                calling_ae: settings.dicom_send.ae_title.clone(),
                                host: row.dest.host.trim().to_owned(),
                                port: row.dest.port,
                                called_ae: row.dest.ae_title.clone(),
                                timeout: settings.dicom_send.timeout(),
                            };
                            let rx = crate::background::compute(ui.ctx(), move || {
                                vw_dicom::net::echo(&endpoint)
                            });
                            self.echoes.insert(row.id, Echo::Running(rx));
                        }
                        if ui
                            .button(icon::X)
                            .on_hover_text(tr(lang, "Remove destination"))
                            .clicked()
                        {
                            remove = Some(i);
                        }
                        match self.echoes.get(&row.id) {
                            Some(Echo::Running(_)) => {
                                ui.spinner();
                            }
                            Some(Echo::Done(Ok(()))) => {
                                ui.colored_label(
                                    Color32::from_rgb(90, 180, 90),
                                    tr(lang, "Connected"),
                                );
                            }
                            Some(Echo::Done(Err(e))) => {
                                ui.colored_label(red, tr(lang, "Failed"))
                                    .on_hover_text(e.as_str());
                            }
                            None => {
                                if let Some(p) = problem {
                                    ui.colored_label(red, tr_text(lang, p));
                                }
                            }
                        }
                    });
                    ui.end_row();
                }
            });
        // 終わった接続確認は 1 度だけログに出す。
        for row in &self.rows {
            if let Some(Echo::Done(result)) = self.echoes.get(&row.id) {
                let key = ("echo_logged", row.id);
                let logged = ui
                    .data(|d| d.get_temp::<bool>(egui::Id::unique(key)))
                    .unwrap_or(false);
                if !logged {
                    ui.data_mut(|d| d.insert_temp(egui::Id::unique(key), true));
                    let target = format!("{} ({})", row.dest.name, row.dest.address());
                    out.logs.push(match result {
                        Ok(()) => (true, format!("C-ECHO {target}: OK")),
                        Err(e) => (false, format!("C-ECHO {target}: {e}")),
                    });
                }
            }
        }
        if ui
            .button(format!("{} {}", icon::PLUS, tr(lang, "Add destination")))
            .clicked()
        {
            let row = self.row(crate::settings::Destination {
                port: 104,
                ..Default::default()
            });
            self.rows.push(row);
            edited = true;
        }
        if let Some(i) = remove {
            let row = self.rows.remove(i);
            self.echoes.remove(&row.id);
            edited = true;
        }
        if edited {
            // 行を書き換えたら、前の接続確認の結果はもう当てにならない。
            for row in &self.rows {
                if matches!(self.echoes.get(&row.id), Some(Echo::Done(_))) {
                    let same = settings.dicom_send.destinations.contains(&row.dest);
                    if !same {
                        self.echoes.remove(&row.id);
                    }
                }
            }
            let valid = self.valid();
            if valid != settings.dicom_send.destinations {
                settings.dicom_send.destinations = valid;
                out.changed = true;
            }
        }
    }
}

/// 送り先のアプリの表（追加・削除・並べ替え・関連付けからの取り込み）。
#[derive(Default)]
struct SendApps {
    rows: Vec<crate::settings::SendApp>,
    /// 関連付けを調べている。
    importing: Option<std::sync::mpsc::Receiver<Vec<crate::settings::SendApp>>>,
}

impl SendApps {
    fn valid(&self) -> Vec<crate::settings::SendApp> {
        self.rows
            .iter()
            .filter(|r| r.problem().is_none())
            .cloned()
            .collect()
    }

    fn ui(&mut self, ui: &mut egui::Ui, settings: &mut Settings, out: &mut Response) {
        use crate::settings::Accepts;
        let lang = settings.appearance.language;
        let saved = settings.send.apps.clone().unwrap_or_default();
        // 設定ファイルが外で書き換えられたら、表を作り直す。
        if self.valid() != saved {
            self.rows = saved;
        }
        let mut edited = false;
        let mut remove = None;
        let mut swap = None;
        let red = Color32::from_rgb(230, 80, 80);
        let count = self.rows.len();
        egui::Grid::new("send_apps")
            .num_columns(6)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                for title in ["Name", "Program", "Arguments", "Accepts", "Output", "Extensions"] {
                    ui.weak(tr(lang, title));
                }
                ui.end_row();
                for (i, row) in self.rows.iter_mut().enumerate() {
                    let problem = row.problem();
                    let bad = [
                        row.name.trim().is_empty(),
                        row.program.trim().is_empty(),
                        vw_launch::args::split(&row.args).is_err(),
                    ];
                    let fields: [(&mut String, f32, bool); 3] = [
                        (&mut row.name, 120.0, bad[0]),
                        (&mut row.program, 240.0, bad[1]),
                        (&mut row.args, 140.0, bad[2]),
                    ];
                    for (text, width, bad) in fields {
                        // グリッドのセルでは前の描画の列幅までしか広がらないため、幅は下限で与える。
                        let r = ui.add(
                            egui::TextEdit::singleline(text)
                                .desired_width(width)
                                .min_size(egui::vec2(width, 0.0)),
                        );
                        if bad {
                            ui.painter().rect_stroke(
                                r.rect,
                                2.0,
                                egui::Stroke::new(1.0, red),
                                egui::StrokeKind::Outside,
                            );
                        }
                        edited |= r.changed();
                    }
                    egui::ComboBox::from_id_salt(("send_app_accepts", i))
                        .selected_text(tr(lang, row.accepts.title()))
                        .show_ui(ui, |ui| {
                            for a in Accepts::ALL {
                                edited |= ui
                                    .selectable_value(&mut row.accepts, a, tr(lang, a.title()))
                                    .changed();
                            }
                        });
                    edited |= ui
                        .checkbox(&mut row.show_output, "")
                        .on_hover_text(tr(
                            lang,
                            "Show what the app prints and its exit code in the vw log (for command-line apps)",
                        ))
                        .changed();
                    ui.horizontal(|ui| {
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut row.extensions)
                                .desired_width(110.0)
                                .min_size(egui::vec2(110.0, 0.0))
                                .hint_text(tr(lang, "any")),
                        );
                        if problem == Some("extensions is not a valid regular expression") {
                            ui.painter().rect_stroke(
                                r.rect,
                                2.0,
                                egui::Stroke::new(1.0, red),
                                egui::StrokeKind::Outside,
                            );
                        }
                        edited |= r.changed();
                        if ui
                            .add_enabled(i > 0, egui::Button::new(icon::ARROW_UP))
                            .clicked()
                        {
                            swap = Some((i - 1, i));
                        }
                        if ui
                            .add_enabled(i + 1 < count, egui::Button::new(icon::ARROW_DOWN))
                            .clicked()
                        {
                            swap = Some((i, i + 1));
                        }
                        if ui
                            .button(icon::X)
                            .on_hover_text(tr(lang, "Remove app"))
                            .clicked()
                        {
                            remove = Some(i);
                        }
                        if let Some(p) = problem {
                            ui.colored_label(red, tr_text(lang, p));
                        }
                    });
                    ui.end_row();
                }
            });
        ui.horizontal(|ui| {
            if ui
                .button(format!("{} {}", icon::PLUS, tr(lang, "Add app")))
                .clicked()
            {
                self.rows.push(crate::settings::SendApp {
                    args: "{paths}".into(),
                    ..Default::default()
                });
                edited = true;
            }
            let importing = self.importing.is_some();
            if ui
                .add_enabled(
                    !importing,
                    egui::Button::new(tr(lang, "Add from file associations")),
                )
                .on_hover_text(tr(
                    lang,
                    "Adds the apps the OS opens JPEG and camera RAW files with.",
                ))
                .clicked()
            {
                self.importing = Some(crate::background::compute(ui.ctx(), || {
                    vw_launch::assoc::associated_apps(&crate::send_app::ASSOCIATED_EXTENSIONS)
                        .into_iter()
                        .map(crate::send_app::from_associated)
                        .collect()
                }));
            }
            if importing {
                ui.spinner();
            }
        });
        if let Some(found) = self.importing.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.importing = None;
            let added = crate::send_app::merge(&mut self.rows, found);
            out.logs.push((
                true,
                format!("Send to apps: added {added} app(s) from file associations"),
            ));
            edited = true;
        }
        if let Some((a, b)) = swap {
            self.rows.swap(a, b);
            edited = true;
        }
        if let Some(i) = remove {
            self.rows.remove(i);
            edited = true;
        }
        if edited {
            let valid = self.valid();
            if settings.send.apps.as_ref() != Some(&valid) {
                settings.send.apps = Some(valid);
                out.changed = true;
            }
        }
    }
}
