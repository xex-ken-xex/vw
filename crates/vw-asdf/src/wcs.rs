//! Roman の `meta.wcsinfo` から空の座標を出す。
//!
//! 正確な座標は gwcs（歪みの多項式を含む変換の連鎖）にあるが、gwcs は読まない。
//! astropy の変換を Rust で解く量が大きく、検証も重いため（ken 2026-12-12）。
//! - L3（モザイク）の `wcsinfo` は TAN 投影の値（基準の画素と空の点、画素の大きさ、向き）を持つので、
//!   FITS のカードに読み替えて FITS と同じ WCS で解く
//! - L2（検出器 1 枚）は歪みが大きく `wcsinfo` だけでは画素の座標にならないので、写った範囲の
//!   多角形（`s_region`）を星図の枠にするだけにする

use vw_fits::Sky;

use crate::tree::Value;

/// Roman の `wcsinfo` の道。
pub const WCSINFO: &str = "roman.meta.wcsinfo";

/// L3 の `wcsinfo` を、`vw_fits::sky` が読む FITS のカードにする。`width`・`height` は画像の大きさ。
/// L3 の値がそろっていなければ `None`。
pub fn cards(tree: &Value, width: usize, height: usize) -> Option<Vec<(String, String)>> {
    let info = tree.at(WCSINFO)?;
    let num = |key: &str| info.get(key)?.as_f64().filter(|v| v.is_finite());
    let ra = num("ra_ref")?;
    let dec = num("dec_ref")?;
    let x = num("x_ref")?;
    let y = num("y_ref")?;
    let scale = num("pixel_scale_ref").or_else(|| num("pixel_scale"))?;
    let projection = info
        .get("projection")
        .and_then(Value::text)
        .unwrap_or("TAN");
    if projection != "TAN" || scale <= 0.0 {
        return None;
    }
    // 向きは北から画像の +y へ、赤経の増える（東の）向きに測った角度。
    let theta = num("orientation_ref")
        .or_else(|| num("orientation"))
        .unwrap_or(0.0)
        .to_radians();
    let (s, c) = theta.sin_cos();
    let f = |v: f64| format!("{v:.15E}");
    Some(vec![
        ("NAXIS".into(), "2".into()),
        ("NAXIS1".into(), width.to_string()),
        ("NAXIS2".into(), height.to_string()),
        ("CTYPE1".into(), "RA---TAN".into()),
        ("CTYPE2".into(), "DEC--TAN".into()),
        ("CUNIT1".into(), "deg".into()),
        ("CUNIT2".into(), "deg".into()),
        // gwcs の画素は 0 始まり、FITS は 1 始まり。
        ("CRPIX1".into(), f(x + 1.0)),
        ("CRPIX2".into(), f(y + 1.0)),
        ("CRVAL1".into(), f(ra)),
        ("CRVAL2".into(), f(dec)),
        ("CD1_1".into(), f(-scale * c)),
        ("CD1_2".into(), f(scale * s)),
        ("CD2_1".into(), f(scale * s)),
        ("CD2_2".into(), f(scale * c)),
        ("RADESYS".into(), "ICRS".into()),
    ])
}

/// `POLYGON ICRS 10.1 -2.0 10.3 -2.0 ...` の多角形。点が 3 つ未満なら `None`。
pub fn s_region(text: &str) -> Option<Sky> {
    let mut words = text.split_whitespace().peekable();
    if !words.next()?.eq_ignore_ascii_case("POLYGON") {
        return None;
    }
    // 座標系の名前（ICRS など）は数の前に 1 語だけ書ける。
    if words.peek().is_some_and(|w| w.parse::<f64>().is_err()) {
        words.next();
    }
    let numbers: Option<Vec<f64>> = words.map(|w| w.parse().ok()).collect();
    let numbers = numbers?;
    if numbers.len() < 6 || numbers.len() % 2 != 0 {
        return None;
    }
    let outline: Vec<[f64; 2]> = numbers.chunks(2).map(|p| [p[0], p[1]]).collect();
    Some(Sky {
        center: mean_direction(&outline)?,
        outline,
        certain: true,
        wide: false,
    })
}

/// 点の向きの平均（赤経・赤緯、度）。赤経の 0° をまたいでも正しく出るように、単位ベクトルで足す。
fn mean_direction(points: &[[f64; 2]]) -> Option<[f64; 2]> {
    let mut sum = [0.0f64; 3];
    for [ra, dec] in points {
        let (ra, dec) = (ra.to_radians(), dec.to_radians());
        sum[0] += dec.cos() * ra.cos();
        sum[1] += dec.cos() * ra.sin();
        sum[2] += dec.sin();
    }
    let len = (sum[0] * sum[0] + sum[1] * sum[1] + sum[2] * sum[2]).sqrt();
    if len < 1e-12 {
        return None;
    }
    let ra = sum[1].atan2(sum[0]).to_degrees().rem_euclid(360.0);
    let dec = (sum[2] / len).asin().to_degrees();
    Some([ra, dec])
}

/// 星図に出す範囲。L3 の WCS があればそれ、なければ `s_region`。
pub fn sky(tree: &Value, size: Option<(usize, usize)>) -> Option<Sky> {
    if let Some((w, h)) = size
        && let Some(cards) = cards(tree, w, h)
        && let Some(sky) = vw_fits::sky(&lookup(&cards))
    {
        return Some(sky);
    }
    s_region(tree.at(WCSINFO)?.get("s_region")?.text()?)
}

pub fn lookup(cards: &[(String, String)]) -> impl Fn(&str) -> Option<String> + '_ {
    move |key| cards.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(yaml: &str) -> Value {
        crate::tree::parse(yaml).unwrap().unwrap()
    }

    #[test]
    fn l3_wcsinfo_puts_the_reference_pixel_on_the_reference_point() {
        let t = tree(
            "roman: {meta: {wcsinfo: {ra_ref: 80.0, dec_ref: -30.0, x_ref: 49.0, y_ref: 49.0, \
             pixel_scale_ref: 0.0001, orientation_ref: 0.0, projection: TAN}}}",
        );
        let cards = cards(&t, 100, 100).unwrap();
        let sky = vw_fits::sky(&lookup(&cards)).unwrap();
        assert!(sky.certain);
        assert!((sky.center[0] - 80.0).abs() < 1e-3, "{:?}", sky.center);
        assert!((sky.center[1] + 30.0).abs() < 1e-3, "{:?}", sky.center);
    }

    #[test]
    fn north_up_images_have_east_to_the_left() {
        let t = tree(
            "roman: {meta: {wcsinfo: {ra_ref: 10.0, dec_ref: 0.0, x_ref: 0.0, y_ref: 0.0, \
             pixel_scale_ref: 0.001, orientation_ref: 0.0}}}",
        );
        let cards = cards(&t, 10, 10).unwrap();
        let get = |k: &str| lookup(&cards)(k).unwrap().parse::<f64>().unwrap();
        assert!(get("CD1_1") < 0.0);
        assert!(get("CD2_2") > 0.0);
        assert_eq!(get("CD1_2"), 0.0);
    }

    #[test]
    fn l2_without_reference_pixel_has_no_cards_but_an_outline() {
        let t = tree(
            "roman: {meta: {wcsinfo: {ra_ref: 10.0, dec_ref: 1.0, roll_ref: 0.0, \
             s_region: 'POLYGON ICRS 359.9 1.0 0.1 1.0 0.1 1.1 359.9 1.1'}}}",
        );
        assert!(cards(&t, 4088, 4088).is_none());
        let sky = sky(&t, Some((4088, 4088))).unwrap();
        assert_eq!(sky.outline.len(), 4);
        assert!(
            sky.center[0] < 0.01 || sky.center[0] > 359.99,
            "{:?}",
            sky.center
        );
        assert!((sky.center[1] - 1.05).abs() < 1e-3);
    }

    #[test]
    fn broken_polygons_are_ignored() {
        assert!(s_region("POLYGON ICRS 1 2 3").is_none());
        assert!(s_region("CIRCLE 1 2 3").is_none());
    }
}
