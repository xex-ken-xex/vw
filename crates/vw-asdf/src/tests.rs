use super::*;

fn fixture(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("testdata")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn plugin_for(data: &[u8], array: &str) -> AsdfPlugin {
    let plugin = AsdfPlugin::default();
    plugin.choices.set(data, array);
    plugin
}

fn values(img: &VwImage) -> &[f32] {
    match &img.data {
        PixelData::F32(v) => v,
        _ => panic!("not F32"),
    }
}

/// expected-values.txt の 1 行。Python の numpy で読んだ値。
struct Expected {
    file: String,
    array: String,
    shape: Vec<usize>,
    sum0: f64,
    first0: f64,
    last: f64,
}

fn expected() -> Vec<Expected> {
    let text = String::from_utf8(fixture("expected-values.txt")).unwrap();
    text.lines()
        .map(|line| {
            let mut words = line.split_whitespace();
            let file = words.next().unwrap().to_owned();
            let array = words.next().unwrap().to_owned();
            let field = |w: &str| w.split_once('=').unwrap().1.to_owned();
            let rest: Vec<String> = words.map(field).collect();
            Expected {
                file,
                array,
                shape: rest[0].split('x').map(|d| d.parse().unwrap()).collect(),
                sum0: rest[1].parse().unwrap(),
                first0: rest[2].parse().unwrap(),
                last: rest[3].parse().unwrap(),
            }
        })
        .collect()
}

#[test]
fn every_array_reads_the_values_python_asdf_wrote() {
    for e in expected() {
        let data = fixture(&e.file);
        let plugin = plugin_for(&data, &e.array);
        let found = arrays(&data).unwrap();
        let a = found
            .iter()
            .find(|a| a.path == e.array)
            .unwrap_or_else(|| panic!("{} has no {}", e.file, e.array));
        assert_eq!(a.shape, e.shape, "{} {}", e.file, e.array);
        let frames = plugin.frame_count(&data).unwrap();
        assert_eq!(frames, a.planes(), "{} {}", e.file, e.array);
        let first = plugin.decode_frame(&data, 0).unwrap();
        let v = values(&first);
        let sum: f64 = v
            .iter()
            .filter(|x| x.is_finite())
            .map(|&x| f64::from(x))
            .sum();
        let close = |a: f64, b: f64| (a - b).abs() <= 1e-3 * b.abs().max(1.0);
        assert!(
            close(sum, e.sum0),
            "{} {}: sum {sum} != {}",
            e.file,
            e.array,
            e.sum0
        );
        assert!(
            close(f64::from(v[0]), e.first0),
            "{} {} first",
            e.file,
            e.array
        );
        let last = plugin.decode_frame(&data, frames - 1).unwrap();
        let tail = *values(&last).last().unwrap();
        assert!(
            close(f64::from(tail), e.last),
            "{} {} last",
            e.file,
            e.array
        );
    }
}

#[test]
fn compression_is_shown_for_the_array() {
    for (file, name) in [
        ("zlib.asdf", "zlib"),
        ("bzp2.asdf", "bzp2"),
        ("lz4.asdf", "lz4"),
        ("plain.asdf", "none"),
    ] {
        let img = AsdfPlugin::default().decode(&fixture(file)).unwrap();
        assert_eq!(img.metadata.get(GROUP, COMPRESSION), Some(name), "{file}");
    }
}

#[test]
fn the_largest_array_is_shown_when_nothing_is_chosen() {
    let data = fixture("plain.asdf");
    let img = AsdfPlugin::default().decode(&data).unwrap();
    assert_eq!(img.metadata.get(GROUP, ARRAY), Some("sci"));
    assert_eq!((img.width, img.height), (64, 48));
}

#[test]
fn roman_science_data_is_shown_first_and_other_arrays_are_listed() {
    let data = fixture("roman_l3.asdf");
    let img = AsdfPlugin::default().decode(&data).unwrap();
    assert_eq!(img.metadata.get(GROUP, ARRAY), Some(ROMAN_DATA));
    assert_eq!(
        img.metadata.get(ARRAYS_GROUP, "roman.err"),
        Some("100 × 120 float16")
    );
    assert_eq!(
        img.metadata.get(ARRAYS_GROUP, "roman.context"),
        Some("2 × 100 × 120 uint32")
    );
    assert_eq!(
        img.metadata
            .get(TREE_GROUP, "roman.meta.exposure.start_time"),
        Some("2027-03-01T00:00:00")
    );
}

#[test]
fn the_mosaic_wcs_gives_each_pixel_its_sky_position() {
    let data = fixture("roman_l3.asdf");
    let img = AsdfPlugin::default().decode(&data).unwrap();
    let sky = img.sky.expect("mosaic has a WCS");
    // 星は x = 70, y = 30。基準の画素 (59.5, 49.5) から西へ 10.5 画素、南へ 19.5 画素。
    let [ra, dec] = sky.at(70.0, 30.0).unwrap();
    let scale = 0.0001;
    let dec_expected = -30.0 - 19.5 * scale;
    let ra_expected = 80.0 - 10.5 * scale / (-30.0f64).to_radians().cos();
    assert!((dec - dec_expected).abs() < 1e-6, "dec {dec}");
    assert!((ra - ra_expected).abs() < 1e-6, "ra {ra}");
    assert_eq!(img.metadata.get(WCS_GROUP, "CTYPE1"), Some("RA---TAN"));
}

#[test]
fn arrays_off_the_science_grid_get_no_sky_position() {
    let data = fixture("plain.asdf");
    assert!(AsdfPlugin::default().decode(&data).unwrap().sky.is_none());
}

#[test]
fn detector_images_have_an_outline_on_the_sky_chart_but_no_pixel_positions() {
    let data = fixture("roman_l2.asdf");
    let img = AsdfPlugin::default().decode(&data).unwrap();
    assert!(img.sky.is_none());
    let outline = sky(&data).unwrap();
    assert_eq!(outline.outline.len(), 4);
    assert!((outline.center[0] - 10.0).abs() < 1e-6);
}

#[test]
fn mosaics_appear_on_the_sky_chart_through_their_wcs() {
    let s = sky(&fixture("roman_l3.asdf")).unwrap();
    assert!(s.certain);
    assert!((s.center[0] - 80.0).abs() < 1e-3);
}

#[test]
fn cube_planes_share_one_black_and_white() {
    let data = fixture("plain.asdf");
    let plugin = plugin_for(&data, "cube");
    let a = plugin.decode_frame(&data, 0).unwrap();
    let b = plugin.decode_frame(&data, 2).unwrap();
    assert_eq!(a.window, b.window);
    assert_eq!(
        a.metadata.get(GROUP, vw_fits::PLANES_WINDOW),
        Some(vw_fits::PLANES_WINDOW_SAME)
    );
}

#[test]
fn rows_turn_upside_down_with_the_fits_setting() {
    let data = fixture("strided.asdf");
    let options = vw_fits::SharedOptions::default();
    options.set(vw_fits::Options {
        flip_rows: true,
        ..vw_fits::Options::default()
    });
    let img = AsdfPlugin::new(options, Choices::default())
        .decode(&data)
        .unwrap();
    assert_eq!(values(&img)[0], 18.0);
    assert_eq!(
        img.metadata.get(GROUP, vw_fits::ROWS),
        Some(vw_fits::ROWS_FLIPPED)
    );
}

#[test]
fn broken_files_fail_without_panicking() {
    for name in ["truncated.asdf", "bomb.asdf"] {
        let data = fixture(name);
        assert!(AsdfPlugin::default().decode(&data).is_err(), "{name}");
    }
}

#[test]
fn every_cut_of_a_file_fails_or_decodes_without_panicking() {
    let data = fixture("roman_l3.asdf");
    for len in (0..data.len()).step_by(7) {
        let _ = AsdfPlugin::default().decode(&data[..len]);
    }
    let mut flipped = data;
    for i in (0..flipped.len()).step_by(13) {
        flipped[i] ^= 0x55;
        let _ = AsdfPlugin::default().decode(&flipped);
        flipped[i] ^= 0x55;
    }
}

#[test]
fn only_files_with_the_asdf_extension_are_opened() {
    let data = fixture("plain.asdf");
    let plugin = AsdfPlugin::default();
    assert!(plugin.probe(&data[..16]));
    assert!(
        plugin
            .decode_frame_at(Path::new("notes.txt"), &data, 0)
            .is_err()
    );
    assert!(
        plugin
            .decode_frame_at(Path::new("x.ASDF"), &data, 0)
            .is_ok()
    );
}

#[test]
fn the_sky_outline_needs_only_the_tree_part_of_the_file() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/roman_l3.asdf");
    let whole = read_tree_part(&path).unwrap();
    let end = whole.windows(4).position(|w| w == b"\xd3BLK").unwrap();
    let head = &whole[..end];
    assert!((sky(head).unwrap().center[1] + 30.0).abs() < 1e-3);
    assert_eq!(start_time(head).as_deref(), Some("2027-03-01T00:00:00"));
}

#[test]
fn asdf_inside_a_fits_file_adds_its_tree_to_the_metadata() {
    let data = fixture("jwst_like.fits");
    let plugin = vw_fits::FitsPlugin::new(
        vw_fits::SharedOptions::default(),
        vw_fits::Calibration::default(),
    )
    .with_embedded_asdf(Arc::new(push_embedded));
    let img = plugin.decode(&data).unwrap();
    assert_eq!((img.width, img.height), (30, 20));
    assert_eq!(
        img.metadata.get(TREE_GROUP, "meta.instrument.detector"),
        Some("NRCA1")
    );
    assert_eq!(
        img.metadata.get(TREE_GROUP, "data"),
        Some("ndarray 20 × 30 float32")
    );
    let meta = plugin.read_metadata(&data).unwrap();
    assert_eq!(
        meta.get(TREE_GROUP, "meta.exposure.start_time"),
        Some("60000.5")
    );
}

#[test]
fn fits_without_the_reader_or_without_asdf_keeps_its_metadata_unchanged() {
    let data = fixture("jwst_like.fits");
    let plain = vw_fits::FitsPlugin::new(
        vw_fits::SharedOptions::default(),
        vw_fits::Calibration::default(),
    );
    let img = plain.decode(&data).unwrap();
    assert!(img.metadata.entries.iter().all(|(g, _, _)| g != TREE_GROUP));
}

#[test]
fn a_broken_embedded_asdf_is_reported_as_a_read_problem() {
    let mut meta = Metadata::default();
    push_embedded(b"#ASDF 1.0.0\n%YAML 1.1\n--- [unclosed\n...\n", &mut meta);
    assert!(meta.entries.is_empty());
    assert_eq!(meta.problems.len(), 1);
}
