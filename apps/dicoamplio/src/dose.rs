//! 線量の情報。線量 SR(CT・X 線の RDSR、核医学・PET の RRDSR)の中身の木と、画像のヘッダの線量のタグ。
//!
//! SR の中身は、項目(コンテンツアイテム)の名前(Concept Name のコード)で指す。照射イベントは、
//! イベントの UID の項目を直下に持つ入れ物(CONTAINER)で、画像のヘッダとは同じ UID でつながる。

use crate::charset::Iso2022;
use anyhow::{Context, Result, bail};
use dicom_core::value::Value;
use dicom_core::{DataElement, PrimitiveValue, Tag, VR};
use dicom_object::InMemDicomObject;
use std::collections::{HashMap, HashSet};
use std::fmt;

pub const CONTENT_SEQUENCE: Tag = Tag(0x0040, 0xA730);
const CONCEPT_NAME_CODE_SEQUENCE: Tag = Tag(0x0040, 0xA043);
const VALUE_TYPE: Tag = Tag(0x0040, 0xA040);
const CODE_VALUE: Tag = Tag(0x0008, 0x0100);
const CODING_SCHEME_DESIGNATOR: Tag = Tag(0x0008, 0x0102);
const CODE_MEANING: Tag = Tag(0x0008, 0x0104);
const MEASURED_VALUE_SEQUENCE: Tag = Tag(0x0040, 0xA300);
const NUMERIC_VALUE: Tag = Tag(0x0040, 0xA30A);
const FLOATING_POINT_VALUE: Tag = Tag(0x0040, 0xA161);
pub const UID_VALUE: Tag = Tag(0x0040, 0xA124);
const TEXT_VALUE: Tag = Tag(0x0040, 0xA160);
const DATE_TIME: Tag = Tag(0x0040, 0xA120);
const DATE: Tag = Tag(0x0040, 0xA121);
const TIME: Tag = Tag(0x0040, 0xA122);
const PERSON_NAME: Tag = Tag(0x0040, 0xA123);
const CONCEPT_CODE_SEQUENCE: Tag = Tag(0x0040, 0xA168);
pub const IRRADIATION_EVENT_UID: Tag = Tag(0x0008, 0x3010);
pub const RADIOPHARMACEUTICAL_EVENT_UID: Tag = Tag(0x0008, 0x3012);
const RADIOPHARMACEUTICAL_INFORMATION_SEQUENCE: Tag = Tag(0x0054, 0x0016);

/// SR の項目の名前(Concept Name)。コード体系とコードの組で決まり、意味の文字列(Code Meaning)は見ない
/// (装置ごとに綴りや言語が違うため)。
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Concept {
    pub scheme: String,
    pub code: String,
}

impl Concept {
    fn dcm(code: &str) -> Concept {
        Concept {
            scheme: "DCM".into(),
            code: code.into(),
        }
    }

    fn is_dcm(&self, code: &str) -> bool {
        self.scheme == "DCM" && self.code == code
    }
}

impl fmt::Display for Concept {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SR({},{})", self.scheme, self.code)
    }
}

/// 項目と同じ値を持つ、画像のヘッダのタグ。`seq` があれば、そのシーケンスの項目の中のタグで、
/// その項目の投与イベントの UID でイベントを見分ける。ヘッダの値 = SR の値 × `factor`(単位の換算)。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Link {
    pub seq: Option<Tag>,
    pub tag: Tag,
    pub factor: Option<f64>,
}

/// 名前で書ける項目。名前は規則のタグの欄に `SR(名前)` と書く。
pub struct Known {
    pub name: &'static str,
    pub code: &'static str,
    pub link: Option<Link>,
}

const fn top(tag: Tag, factor: Option<f64>) -> Option<Link> {
    Some(Link {
        seq: None,
        tag,
        factor,
    })
}

const fn radiopharmaceutical(tag: Tag, factor: Option<f64>) -> Option<Link> {
    Some(Link {
        seq: Some(RADIOPHARMACEUTICAL_INFORMATION_SEQUENCE),
        tag,
        factor,
    })
}

pub const KNOWN: &[Known] = &[
    // CT(TID 10013 など)
    Known {
        name: "MeanCTDIvol",
        code: "113830",
        link: top(Tag(0x0018, 0x9345), Some(1.0)),
    },
    Known {
        name: "DLP",
        code: "113838",
        link: None,
    },
    Known {
        name: "EffectiveDose",
        code: "113839",
        link: None,
    },
    Known {
        name: "SSDE",
        code: "113930",
        link: None,
    },
    Known {
        name: "KVP",
        code: "113733",
        link: top(Tag(0x0018, 0x0060), Some(1.0)),
    },
    Known {
        name: "TubeCurrent",
        code: "113734",
        link: top(Tag(0x0018, 0x1151), Some(1.0)),
    },
    // SR は秒、ヘッダの ExposureTime はミリ秒。CT の Exposure Time はイベントの値でなく回転ごとのこともあり、つながない
    Known {
        name: "ExposureTime",
        code: "113824",
        link: None,
    },
    Known {
        name: "PitchFactor",
        code: "113828",
        link: top(Tag(0x0018, 0x9311), Some(1.0)),
    },
    // X 線(TID 10003 など)。DAP は SR が Gy·m²、ヘッダが dGy·cm²。Dose (RP) は SR が Gy、ヘッダが mGy
    Known {
        name: "DAP",
        code: "122130",
        link: top(Tag(0x0018, 0x115E), Some(1.0e5)),
    },
    Known {
        name: "DoseRP",
        code: "113738",
        link: top(Tag(0x0040, 0x8302), Some(1000.0)),
    },
    Known {
        name: "IrradiationDuration",
        code: "113742",
        link: None,
    },
    // 核医学・PET(TID 10022)。投与量は SR もヘッダも MBq
    Known {
        name: "AdministeredActivity",
        code: "113507",
        link: radiopharmaceutical(Tag(0x0018, 0x1074), Some(1.0)),
    },
    Known {
        name: "RadiopharmaceuticalStart",
        code: "123003",
        link: radiopharmaceutical(Tag(0x0018, 0x1078), None),
    },
    Known {
        name: "RadiopharmaceuticalStop",
        code: "123004",
        link: radiopharmaceutical(Tag(0x0018, 0x1079), None),
    },
    Known {
        name: "PreAdministrationActivity",
        code: "113508",
        link: None,
    },
    Known {
        name: "PostAdministrationActivity",
        code: "113509",
        link: None,
    },
    Known {
        name: "RadiopharmaceuticalVolume",
        code: "123005",
        link: None,
    },
    // 合計。イベントの値を書き換えた SR では計算し直す(recompute_totals)
    Known {
        name: "DLPTotal",
        code: "113813",
        link: None,
    },
    Known {
        name: "EffectiveDoseTotal",
        code: "113814",
        link: None,
    },
    Known {
        name: "DAPTotal",
        code: "113722",
        link: None,
    },
    Known {
        name: "DoseRPTotal",
        code: "113725",
        link: None,
    },
    Known {
        name: "FluoroDAPTotal",
        code: "113726",
        link: None,
    },
    Known {
        name: "AcquisitionDAPTotal",
        code: "113727",
        link: None,
    },
    Known {
        name: "FluoroDoseRPTotal",
        code: "113728",
        link: None,
    },
    Known {
        name: "AcquisitionDoseRPTotal",
        code: "113729",
        link: None,
    },
    Known {
        name: "FluoroTime",
        code: "113730",
        link: None,
    },
    Known {
        name: "AcquisitionTime",
        code: "113855",
        link: None,
    },
];

/// イベントの UID の項目。直下にこれを持つ入れ物が、照射(投与)イベント 1 つ。
const EVENT_UID_CODES: [&str; 2] = [
    "113769", // Irradiation Event UID
    "113503", // Radiopharmaceutical Administration Event UID
];

/// SR の中の UID の項目のうち、ヘッダの UID と同じものを指すので一緒に振り直すもの。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UidRef {
    Event,
    Study,
    Series,
}

/// 規則のタグの欄の `SR(…)` を読む。`SR(` で始まらなければ None。
pub fn parse_item(key: &str) -> Option<Result<Concept>> {
    let key = key.trim();
    let inner = key
        .strip_prefix("SR(")
        .or_else(|| key.strip_prefix("sr("))?;
    Some((|| {
        let inner = inner
            .strip_suffix(')')
            .with_context(|| format!("`{key}` の終わりに `)` がない"))?
            .trim();
        let concept = match inner.split_once(',') {
            Some((scheme, code)) => Concept {
                scheme: scheme.trim().to_string(),
                code: code.trim().to_string(),
            },
            None if inner.chars().all(|c| c.is_ascii_digit()) && !inner.is_empty() => {
                Concept::dcm(inner)
            }
            None => {
                let k = KNOWN
                    .iter()
                    .find(|k| k.name.eq_ignore_ascii_case(inner))
                    .with_context(|| {
                        format!(
                            "SR の項目の名前 `{inner}` を知らない。`SR(DCM,113830)` のようにコードで書くか、次の名前: {}",
                            KNOWN.iter().map(|k| k.name).collect::<Vec<_>>().join(" ")
                        )
                    })?;
                Concept::dcm(k.code)
            }
        };
        if concept.scheme.is_empty() || concept.code.is_empty() {
            bail!("`{key}` はコード体系とコードの組(例: SR(DCM,113830))");
        }
        if uid_ref(&concept).is_some() {
            bail!("{key} は UID の項目なので、自動で振り直す。規則では指定できない");
        }
        Ok(concept)
    })())
}

pub fn known_of(c: &Concept) -> Option<&'static Known> {
    KNOWN.iter().find(|k| c.is_dcm(k.code))
}

/// 項目とつながるヘッダのタグ。
pub fn link_of(c: &Concept) -> Option<Link> {
    known_of(c).and_then(|k| k.link)
}

/// ヘッダのタグとつながる項目。
pub fn concept_of_header(tag: Tag) -> Option<(Concept, Link)> {
    KNOWN.iter().find_map(|k| {
        k.link
            .filter(|l| l.tag == tag)
            .map(|l| (Concept::dcm(k.code), l))
    })
}

fn uid_ref(c: &Concept) -> Option<UidRef> {
    if c.scheme != "DCM" {
        return None;
    }
    match c.code.as_str() {
        code if EVENT_UID_CODES.contains(&code) => Some(UidRef::Event),
        "110180" => Some(UidRef::Study),  // Study Instance UID
        "112002" => Some(UidRef::Series), // Series Instance UID
        _ => None,
    }
}

fn str_of(obj: &InMemDicomObject, tag: Tag) -> Option<String> {
    obj.get(tag)
        .and_then(|e| e.to_str().ok())
        .map(|s| s.trim_end_matches(['\0', ' ']).trim().to_string())
}

fn items(obj: &InMemDicomObject, tag: Tag) -> &[InMemDicomObject] {
    obj.get(tag).and_then(|e| e.items()).unwrap_or(&[])
}

/// 項目の名前。
fn concept_of(item: &InMemDicomObject) -> Option<Concept> {
    let code = items(item, CONCEPT_NAME_CODE_SEQUENCE).first()?;
    Some(Concept {
        scheme: str_of(code, CODING_SCHEME_DESIGNATOR)?,
        code: str_of(code, CODE_VALUE)?,
    })
}

fn value_type(item: &InMemDicomObject) -> String {
    str_of(item, VALUE_TYPE).unwrap_or_default()
}

/// UID の項目(UIDREF)が、何の UID を指すか。`rewrite_uids` が振り直す単位を決めるのに使う。
pub fn uid_ref_of(item: &InMemDicomObject) -> Option<UidRef> {
    if value_type(item) != "UIDREF" {
        return None;
    }
    uid_ref(&concept_of(item)?)
}

/// 入れ物の直下にあるイベントの UID(元の値)。あれば、その入れ物が照射(投与)イベント 1 つ。
fn event_uid_of(container: &InMemDicomObject) -> Option<String> {
    if value_type(container) != "CONTAINER" {
        return None;
    }
    items(container, CONTENT_SEQUENCE)
        .iter()
        .find(|c| uid_ref_of(c) == Some(UidRef::Event))
        .and_then(|c| str_of(c, UID_VALUE))
}

/// SR に書かれた照射(投与)イベントの UID。文書の順。
pub fn sr_events(obj: &InMemDicomObject) -> Vec<String> {
    fn walk(items: &[InMemDicomObject], out: &mut Vec<String>) {
        for item in items {
            if let Some(uid) = event_uid_of(item)
                && !out.contains(&uid)
            {
                out.push(uid);
            }
            walk(crate::dose::items(item, CONTENT_SEQUENCE), out);
        }
    }
    let mut out = Vec::new();
    walk(items(obj, CONTENT_SEQUENCE), &mut out);
    out
}

/// ヘッダ(SR の中身を除く)にある照射イベント・投与イベントの UID。シーケンスの中も見る。
pub fn header_events(obj: &InMemDicomObject) -> Vec<String> {
    fn walk(obj: &InMemDicomObject, out: &mut Vec<String>) {
        for e in obj.iter() {
            let tag = e.header().tag;
            if tag == CONTENT_SEQUENCE {
                continue;
            }
            if tag == IRRADIATION_EVENT_UID || tag == RADIOPHARMACEUTICAL_EVENT_UID {
                if let Ok(v) = e.to_multi_str() {
                    for u in v.iter() {
                        let u = u.trim_end_matches('\0').trim().to_string();
                        if !u.is_empty() && !out.contains(&u) {
                            out.push(u);
                        }
                    }
                }
            } else if let Some(items) = e.items() {
                for item in items {
                    walk(item, out);
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(obj, &mut out);
    out
}

/// 画像のヘッダの、最上位の照射イベントの UID。1 つだけのときだけ返す
/// (複数あるとき、最上位の CTDIvol などがどのイベントの値か決まらないため)。
pub fn sole_irradiation_event(obj: &InMemDicomObject) -> Option<String> {
    let v = obj.get(IRRADIATION_EVENT_UID)?.to_multi_str().ok()?;
    match v.as_ref() {
        [one] => Some(one.trim_end_matches('\0').trim().to_string()).filter(|s| !s.is_empty()),
        _ => None,
    }
}

/// SR の中身の書き換えの結果。
#[derive(Default, Debug)]
pub struct Edited {
    /// イベントの中の数値を書き換えた(合計を計算し直す)
    pub event_numbers: bool,
}

/// 項目と、それを含むイベントの UID から、書く値を決める。
pub type ValueOf<'a> = dyn FnMut(&Concept, Option<&str>) -> Result<Option<String>> + 'a;

/// SR の中身の項目を書き換える。`value(項目, イベントの UID)` が `Some` を返した項目だけを書く。
/// イベントの UID は、その項目を含む一番内側のイベント(イベントの外なら None)の元の値。
pub fn edit_content(
    obj: &mut InMemDicomObject,
    value: &mut ValueOf,
    flavor: Option<&Iso2022>,
) -> Result<Edited> {
    fn walk(
        obj: &mut InMemDicomObject,
        event: Option<&str>,
        value: &mut ValueOf,
        flavor: Option<&Iso2022>,
        edited: &mut Edited,
    ) -> Result<()> {
        let mut err = None;
        obj.update_value(CONTENT_SEQUENCE, |v| {
            let Some(items) = v.items_mut() else { return };
            for item in items.iter_mut() {
                if err.is_some() {
                    return;
                }
                let r = (|| -> Result<()> {
                    let own = event_uid_of(item);
                    let event = own.as_deref().or(event);
                    if let Some(c) = concept_of(item)
                        && let Some(text) = value(&c, event)?
                    {
                        let numeric = set_item(item, &text, flavor)
                            .with_context(|| format!("{c} `{text}`"))?;
                        if numeric && event.is_some() {
                            edited.event_numbers = true;
                        }
                    }
                    walk(item, event, value, flavor, edited)
                })();
                if let Err(e) = r {
                    err = Some(e);
                }
            }
        });
        err.map_or(Ok(()), Err)
    }
    let mut edited = Edited::default();
    walk(obj, None, value, flavor, &mut edited)?;
    Ok(edited)
}

/// 項目の値を、その値の種類のとおりに書く。数値を書いたら true。
fn set_item(item: &mut InMemDicomObject, text: &str, flavor: Option<&Iso2022>) -> Result<bool> {
    let vt = value_type(item);
    let text_el = |tag: Tag, vr: VR, text: &str| -> Result<dicom_object::mem::InMemElement> {
        Ok(match flavor {
            Some(f) if !text.is_ascii() => {
                DataElement::new(tag, vr, PrimitiveValue::U8(f.encode(text)?.into()))
            }
            _ => DataElement::new(tag, vr, PrimitiveValue::from(text)),
        })
    };
    match vt.as_str() {
        "NUM" => {
            let n = parse_number(text)?;
            let mut found = false;
            item.update_value(MEASURED_VALUE_SEQUENCE, |v| {
                if let Some(mv) = v.items_mut().and_then(|items| items.first_mut()) {
                    mv.put(DataElement::new(
                        NUMERIC_VALUE,
                        VR::DS,
                        PrimitiveValue::from(format_ds(n)),
                    ));
                    if mv.get(FLOATING_POINT_VALUE).is_some() {
                        mv.put(DataElement::new(
                            FLOATING_POINT_VALUE,
                            VR::FD,
                            PrimitiveValue::from(n),
                        ));
                    }
                    found = true;
                }
            });
            if !found {
                // 単位の分からない数値を作ることになるので、値のない項目には書かない
                bail!("数値の項目に値(Measured Value Sequence)がないので、書けない");
            }
            Ok(true)
        }
        "TEXT" => {
            item.put(text_el(TEXT_VALUE, VR::UT, text)?);
            Ok(false)
        }
        "PNAME" => {
            item.put(text_el(PERSON_NAME, VR::PN, text)?);
            Ok(false)
        }
        "DATETIME" => {
            item.put_str(DATE_TIME, VR::DT, text);
            Ok(false)
        }
        "DATE" => {
            item.put_str(DATE, VR::DA, text);
            Ok(false)
        }
        "TIME" => {
            item.put_str(TIME, VR::TM, text);
            Ok(false)
        }
        "CODE" => {
            let parts: Vec<&str> = text.splitn(3, ',').map(str::trim).collect();
            let [scheme, code, meaning] = parts[..] else {
                bail!("コードの項目は `体系,コード,意味`(例: DCM,113630,Fluoroscopy)");
            };
            let mut c = InMemDicomObject::new_empty();
            c.put_str(CODE_VALUE, VR::SH, code);
            c.put_str(CODING_SCHEME_DESIGNATOR, VR::SH, scheme);
            c.put(text_el(CODE_MEANING, VR::LO, meaning)?);
            item.put(DataElement::new(
                CONCEPT_CODE_SEQUENCE,
                VR::SQ,
                Value::from(dicom_core::value::DataSetSequence::from(vec![c])),
            ));
            Ok(false)
        }
        other => bail!(
            "値の種類 {other} の項目は書けない(書けるのは NUM TEXT PNAME DATETIME DATE TIME CODE)"
        ),
    }
}

pub fn parse_number(text: &str) -> Result<f64> {
    let n: f64 = text
        .trim()
        .parse()
        .with_context(|| format!("数値が要る: `{text}`"))?;
    if !n.is_finite() {
        bail!("数値が要る: `{text}`");
    }
    Ok(n)
}

/// DS(16 文字まで)に収まる、なるべく短い十進の文字列。
pub fn format_ds(n: f64) -> String {
    for digits in (0..=8).rev() {
        let s = format!("{n:.digits$}");
        let s = if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            s
        };
        if s.len() <= 16 {
            return if s == "-0" { "0".into() } else { s };
        }
    }
    format!("{n:.6e}")
}

/// 照射イベント 1 つの、合計の計算に要る値。
#[derive(Default)]
struct EventValues {
    plane: Option<String>,
    fluoro: bool,
    numbers: HashMap<String, f64>,
}

fn collect_event_values(item: &InMemDicomObject, ev: &mut EventValues) {
    for c in items(item, CONTENT_SEQUENCE) {
        let Some(concept) = concept_of(c) else {
            continue;
        };
        if concept.scheme == "DCM" {
            match (value_type(c).as_str(), concept.code.as_str()) {
                ("CODE", "113764") => ev.plane = coded_value(c),
                ("CODE", "113721") => ev.fluoro = coded_value(c).as_deref() == Some("113630"),
                ("NUM", code) => {
                    if let Some(n) = numeric_value(c) {
                        ev.numbers.entry(code.to_string()).or_insert(n);
                    }
                }
                _ => {}
            }
        }
        collect_event_values(c, ev);
    }
}

fn coded_value(item: &InMemDicomObject) -> Option<String> {
    str_of(items(item, CONCEPT_CODE_SEQUENCE).first()?, CODE_VALUE)
}

fn numeric_value(item: &InMemDicomObject) -> Option<f64> {
    str_of(items(item, MEASURED_VALUE_SEQUENCE).first()?, NUMERIC_VALUE)?
        .parse()
        .ok()
}

/// イベントの項目の値の和(足す値を持つイベントがなければ None)。
type SumOf<'a> = dyn Fn(&str, Which, Option<&str>) -> Option<f64> + 'a;

/// 合計の項目と、その足し方。(合計のコード, 足すイベントの項目のコード, どのイベントを足すか)
const CT_TOTALS: &[(&str, &str)] = &[
    ("113813", "113838"), // DLP の合計 = DLP の和
    ("113814", "113839"), // 実効線量の合計 = 実効線量の和
];

#[derive(Clone, Copy)]
enum Which {
    All,
    Fluoro,
    Acquisition,
}

const PROJECTION_TOTALS: &[(&str, &str, Which)] = &[
    ("113722", "122130", Which::All),         // DAP の合計
    ("113725", "113738", Which::All),         // Dose (RP) の合計
    ("113726", "122130", Which::Fluoro),      // 透視の DAP の合計
    ("113727", "122130", Which::Acquisition), // 撮影の DAP の合計
    ("113728", "113738", Which::Fluoro),      // 透視の Dose (RP) の合計
    ("113729", "113738", Which::Acquisition), // 撮影の Dose (RP) の合計
    ("113730", "113742", Which::Fluoro),      // 透視時間
    ("113855", "113742", Which::Acquisition), // 撮影時間
];

/// イベントの値から合計を計算し直す。`skip` の項目は規則で書くので触れない。
/// 足す値を持つイベントが 1 つもない合計は、元のままにする(元に合計しかない文書を 0 にしないため)。
pub fn recompute_totals(obj: &mut InMemDicomObject, skip: &HashSet<Concept>) {
    fn events(items: &[InMemDicomObject], out: &mut Vec<EventValues>) {
        for item in items {
            if event_uid_of(item).is_some() {
                let mut ev = EventValues::default();
                collect_event_values(item, &mut ev);
                out.push(ev);
            } else {
                events(crate::dose::items(item, CONTENT_SEQUENCE), out);
            }
        }
    }
    let mut all = Vec::new();
    events(items(obj, CONTENT_SEQUENCE), &mut all);
    if all.is_empty() {
        return;
    }
    let sum = |code: &str, which: Which, plane: Option<&str>| -> Option<f64> {
        let mut found = false;
        let total = all
            .iter()
            .filter(|e| match which {
                Which::All => true,
                Which::Fluoro => e.fluoro,
                Which::Acquisition => !e.fluoro,
            })
            .filter(|e| match (plane, &e.plane) {
                (Some(p), Some(q)) => p == q,
                _ => true,
            })
            .filter_map(|e| e.numbers.get(code))
            .inspect(|_| found = true)
            .sum();
        found.then_some(total)
    };
    // 合計の入れ物(CT: 113811、X 線: 113702)の中の合計の項目を書き換える
    fn walk(
        obj: &mut InMemDicomObject,
        plane: Option<&str>,
        kind: Option<&str>,
        sum: &SumOf,
        skip: &HashSet<Concept>,
    ) {
        obj.update_value(CONTENT_SEQUENCE, |v| {
            let Some(list) = v.items_mut() else { return };
            // X 線の合計は面(Acquisition Plane)ごと。面は合計の入れ物の直下にある
            let own_plane = list
                .iter()
                .find(|c| {
                    concept_of(c).is_some_and(|k| k.is_dcm("113764")) && value_type(c) == "CODE"
                })
                .and_then(coded_value);
            let plane = own_plane.as_deref().or(plane);
            for item in list.iter_mut() {
                if event_uid_of(item).is_some() {
                    continue;
                }
                let concept = concept_of(item);
                let kind = match concept.as_ref() {
                    Some(c) if c.is_dcm("113811") => Some("ct"),
                    Some(c) if c.is_dcm("113702") => Some("projection"),
                    _ => kind,
                };
                if let (Some(c), Some(k)) = (concept.as_ref(), kind)
                    && value_type(item) == "NUM"
                    && !skip.contains(c)
                    && c.scheme == "DCM"
                {
                    let rule = match k {
                        "ct" => CT_TOTALS
                            .iter()
                            .find(|(t, _)| *t == c.code)
                            .map(|(_, from)| (*from, Which::All)),
                        _ => PROJECTION_TOTALS
                            .iter()
                            .find(|(t, _, _)| *t == c.code)
                            .map(|(_, from, w)| (*from, *w)),
                    };
                    if let Some(total) = rule.and_then(|(from, w)| sum(from, w, plane)) {
                        let _ = set_item(item, &format_ds(total), None);
                    }
                }
                walk(item, plane, kind, sum, skip);
            }
        });
    }
    walk(obj, None, None, &sum, skip);
}

/// ヘッダのつながったタグに値を書く。`value(イベントの UID)` が値を返したところだけ書く。
/// 元にないタグは作らない(線量のタグを持たない画像、たとえば位置決めの画像に、値を足さないため)。
pub fn write_linked(
    obj: &mut InMemDicomObject,
    link: Link,
    sole_event: Option<&str>,
    value: &mut dyn FnMut(&str) -> Result<Option<String>>,
) -> Result<()> {
    match link.seq {
        None => {
            let Some(event) = sole_event else {
                return Ok(());
            };
            let Some(vr) = obj.get(link.tag).map(|e| e.vr()) else {
                return Ok(());
            };
            if let Some(text) = value(event)? {
                put_header(obj, link.tag, vr, &text)?;
            }
        }
        Some(seq) => {
            let mut err = None;
            obj.update_value(seq, |v| {
                let Some(list) = v.items_mut() else { return };
                for item in list.iter_mut() {
                    let Some(event) = str_of(item, RADIOPHARMACEUTICAL_EVENT_UID) else {
                        continue;
                    };
                    let Some(vr) = item.get(link.tag).map(|e| e.vr()) else {
                        continue;
                    };
                    match value(&event) {
                        Ok(Some(text)) => {
                            if let Err(e) = put_header(item, link.tag, vr, &text) {
                                err = Some(e);
                            }
                        }
                        Ok(None) => {}
                        Err(e) => err = Some(e),
                    }
                }
            });
            if let Some(e) = err {
                return Err(e);
            }
        }
    }
    Ok(())
}

/// ヘッダの数値・日時のタグに書く。IS は整数に丸める。
pub fn put_header(obj: &mut InMemDicomObject, tag: Tag, vr: VR, text: &str) -> Result<()> {
    let num = || parse_number(text).with_context(|| format!("{tag}"));
    let el = |v: PrimitiveValue| DataElement::new(tag, vr, v);
    match vr {
        VR::DS => obj.put(el(PrimitiveValue::from(format_ds(num()?)))),
        VR::IS => obj.put(el(PrimitiveValue::from(format!(
            "{}",
            num()?.round() as i64
        )))),
        VR::FD => obj.put(el(PrimitiveValue::from(num()?))),
        VR::FL => obj.put(el(PrimitiveValue::from(num()? as f32))),
        VR::US => obj.put(el(PrimitiveValue::from(num()?.round() as u16))),
        VR::UL => obj.put(el(PrimitiveValue::from(num()?.round() as u32))),
        _ => obj.put(el(PrimitiveValue::from(text))),
    };
    Ok(())
}

/// 数値を `factor` 倍した文字列(換算のない日時などは、そのまま)。
pub fn scaled(text: &str, factor: Option<f64>) -> Result<String> {
    match factor {
        Some(f) if f != 1.0 => Ok(format_ds(parse_number(text)? * f)),
        _ => Ok(text.to_string()),
    }
}

#[cfg(test)]
pub mod sample {
    //! テスト用の線量 SR を組み立てる。
    use super::*;
    use dicom_core::value::DataSetSequence;

    pub fn code(scheme: &str, code: &str, meaning: &str) -> InMemDicomObject {
        let mut c = InMemDicomObject::new_empty();
        c.put_str(CODE_VALUE, VR::SH, code);
        c.put_str(CODING_SCHEME_DESIGNATOR, VR::SH, scheme);
        c.put_str(CODE_MEANING, VR::LO, meaning);
        c
    }

    fn seq(tag: Tag, items: Vec<InMemDicomObject>) -> dicom_object::mem::InMemElement {
        DataElement::new(tag, VR::SQ, Value::from(DataSetSequence::from(items)))
    }

    fn item(vt: &str, code_value: &str) -> InMemDicomObject {
        let mut i = InMemDicomObject::new_empty();
        i.put_str(VALUE_TYPE, VR::CS, vt);
        i.put(seq(
            CONCEPT_NAME_CODE_SEQUENCE,
            vec![code("DCM", code_value, code_value)],
        ));
        i
    }

    pub fn num(code_value: &str, v: &str, unit: &str) -> InMemDicomObject {
        let mut i = item("NUM", code_value);
        let mut mv = InMemDicomObject::new_empty();
        mv.put_str(NUMERIC_VALUE, VR::DS, v);
        mv.put(seq(Tag(0x0040, 0x08EA), vec![code("UCUM", unit, unit)]));
        i.put(seq(MEASURED_VALUE_SEQUENCE, vec![mv]));
        i
    }

    pub fn uidref(code_value: &str, uid: &str) -> InMemDicomObject {
        let mut i = item("UIDREF", code_value);
        i.put_str(UID_VALUE, VR::UI, uid);
        i
    }

    pub fn coded(code_value: &str, value: &str) -> InMemDicomObject {
        let mut i = item("CODE", code_value);
        i.put(seq(CONCEPT_CODE_SEQUENCE, vec![code("DCM", value, value)]));
        i
    }

    pub fn text(code_value: &str, v: &str) -> InMemDicomObject {
        let mut i = item("TEXT", code_value);
        i.put_str(TEXT_VALUE, VR::UT, v);
        i
    }

    pub fn container(code_value: &str, children: Vec<InMemDicomObject>) -> InMemDicomObject {
        let mut i = item("CONTAINER", code_value);
        i.put(seq(CONTENT_SEQUENCE, children));
        i
    }

    /// 文書の根(ContentSequence を持つデータセット)に、中身を入れる。
    pub fn put_content(obj: &mut InMemDicomObject, children: Vec<InMemDicomObject>) {
        obj.put_str(VALUE_TYPE, VR::CS, "CONTAINER");
        obj.put(seq(
            CONCEPT_NAME_CODE_SEQUENCE,
            vec![code("DCM", "113701", "X-Ray Radiation Dose Report")],
        ));
        obj.put(seq(CONTENT_SEQUENCE, children));
    }

    /// CT の RDSR の中身: 照射イベント 2 つ(DLP 100 と 200、CTDIvol 10 と 20)と、DLP の合計 300。
    pub fn ct_report(events: [&str; 2]) -> Vec<InMemDicomObject> {
        vec![
            container(
                "113811",
                vec![
                    num("113813", "300", "mGy.cm"),
                    num("113812", "2", "{events}"),
                ],
            ),
            container(
                "113819",
                vec![
                    uidref("113769", events[0]),
                    container(
                        "113829",
                        vec![num("113830", "10", "mGy"), num("113838", "100", "mGy.cm")],
                    ),
                ],
            ),
            container(
                "113819",
                vec![
                    uidref("113769", events[1]),
                    container(
                        "113829",
                        vec![num("113830", "20", "mGy"), num("113838", "200", "mGy.cm")],
                    ),
                ],
            ),
        ]
    }

    pub fn radiopharmaceutical_info(event: &str, dose: &str) -> dicom_object::mem::InMemElement {
        let mut i = InMemDicomObject::new_empty();
        i.put_str(RADIOPHARMACEUTICAL_EVENT_UID, VR::UI, event);
        i.put_str(Tag(0x0018, 0x1074), VR::DS, dose);
        seq(RADIOPHARMACEUTICAL_INFORMATION_SEQUENCE, vec![i])
    }

    pub fn number_at(obj: &InMemDicomObject, path: &[usize]) -> String {
        let mut cur = obj;
        for &k in path {
            cur = &items(cur, CONTENT_SEQUENCE)[k];
        }
        str_of(&items(cur, MEASURED_VALUE_SEQUENCE)[0], NUMERIC_VALUE).unwrap()
    }

    pub fn uid_at(obj: &InMemDicomObject, path: &[usize]) -> String {
        let mut cur = obj;
        for &k in path {
            cur = &items(cur, CONTENT_SEQUENCE)[k];
        }
        str_of(cur, UID_VALUE).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::sample::*;
    use super::*;

    #[test]
    fn items_are_named_by_code_number_or_known_name() {
        assert_eq!(
            parse_item("SR(DCM,113830)").unwrap().unwrap(),
            Concept::dcm("113830")
        );
        assert_eq!(
            parse_item("SR(113838)").unwrap().unwrap(),
            Concept::dcm("113838")
        );
        assert_eq!(
            parse_item("SR(meanctdivol)").unwrap().unwrap(),
            Concept::dcm("113830")
        );
        assert_eq!(
            parse_item("SR(SCT, 304283002)").unwrap().unwrap(),
            Concept {
                scheme: "SCT".into(),
                code: "304283002".into()
            }
        );
        assert!(parse_item("PatientName").is_none());
        assert!(parse_item("SR(NoSuchThing)").unwrap().is_err());
        assert!(parse_item("SR(DCM,113830").unwrap().is_err());
    }

    #[test]
    fn event_uid_items_cannot_be_written_by_rules() {
        assert!(parse_item("SR(DCM,113769)").unwrap().is_err());
        assert!(parse_item("SR(113503)").unwrap().is_err());
    }

    #[test]
    fn events_are_listed_in_document_order() {
        let mut sr = InMemDicomObject::new_empty();
        put_content(&mut sr, ct_report(["1.9.2", "1.9.1"]));
        assert_eq!(sr_events(&sr), vec!["1.9.2", "1.9.1"]);
    }

    #[test]
    fn header_events_include_those_inside_sequences() {
        let mut img = InMemDicomObject::new_empty();
        img.put_str(IRRADIATION_EVENT_UID, VR::UI, "1.9.1");
        img.put(radiopharmaceutical_info("1.9.7", "370"));
        assert_eq!(header_events(&img), vec!["1.9.1", "1.9.7"]);
    }

    #[test]
    fn edits_reach_only_items_inside_the_named_event() {
        let mut sr = InMemDicomObject::new_empty();
        put_content(&mut sr, ct_report(["1.9.1", "1.9.2"]));
        let edited = edit_content(
            &mut sr,
            &mut |c, ev| Ok((c.is_dcm("113838") && ev == Some("1.9.2")).then(|| "250.5".into())),
            None,
        )
        .unwrap();
        assert!(edited.event_numbers);
        assert_eq!(number_at(&sr, &[1, 1, 1]), "100");
        assert_eq!(number_at(&sr, &[2, 1, 1]), "250.5");
    }

    #[test]
    fn ct_dlp_total_is_the_sum_of_the_events() {
        let mut sr = InMemDicomObject::new_empty();
        put_content(&mut sr, ct_report(["1.9.1", "1.9.2"]));
        edit_content(
            &mut sr,
            &mut |c, _| Ok(c.is_dcm("113838").then(|| "150".into())),
            None,
        )
        .unwrap();
        recompute_totals(&mut sr, &HashSet::new());
        assert_eq!(number_at(&sr, &[0, 0]), "300");
        let mut sr2 = InMemDicomObject::new_empty();
        put_content(&mut sr2, ct_report(["1.9.1", "1.9.2"]));
        edit_content(
            &mut sr2,
            &mut |c, ev| Ok((c.is_dcm("113838") && ev == Some("1.9.1")).then(|| "0.25".into())),
            None,
        )
        .unwrap();
        recompute_totals(&mut sr2, &HashSet::new());
        assert_eq!(number_at(&sr2, &[0, 0]), "200.25");
    }

    #[test]
    fn a_total_with_its_own_rule_is_left_to_the_rule() {
        let mut sr = InMemDicomObject::new_empty();
        put_content(&mut sr, ct_report(["1.9.1", "1.9.2"]));
        edit_content(
            &mut sr,
            &mut |c, _| Ok(c.is_dcm("113838").then(|| "1".into())),
            None,
        )
        .unwrap();
        recompute_totals(&mut sr, &HashSet::from([Concept::dcm("113813")]));
        assert_eq!(number_at(&sr, &[0, 0]), "300");
    }

    #[test]
    fn projection_totals_split_fluoro_and_acquisition_per_plane() {
        let event = |uid: &str, plane: &str, kind: &str, dap: &str, rp: &str, secs: &str| {
            container(
                "113706",
                vec![
                    coded("113764", plane),
                    uidref("113769", uid),
                    coded("113721", kind),
                    num("122130", dap, "Gy.m2"),
                    container(
                        "113771",
                        vec![num("113738", rp, "Gy"), num("113742", secs, "s")],
                    ),
                ],
            )
        };
        let accumulated = |plane: &str| {
            container(
                "113702",
                vec![
                    coded("113764", plane),
                    container(
                        "113703",
                        vec![
                            num("113722", "0", "Gy.m2"),
                            num("113725", "0", "Gy"),
                            num("113726", "0", "Gy.m2"),
                            num("113727", "0", "Gy.m2"),
                            num("113730", "0", "s"),
                            num("113855", "0", "s"),
                        ],
                    ),
                ],
            )
        };
        let mut sr = InMemDicomObject::new_empty();
        put_content(
            &mut sr,
            vec![
                accumulated("113622"), // 単一面 A
                accumulated("113621"), // 面 B
                event("1.9.1", "113622", "113630", "0.001", "0.01", "30"),
                event("1.9.2", "113622", "113611", "0.002", "0.02", "5"),
                event("1.9.3", "113621", "113630", "0.004", "0.04", "60"),
            ],
        );
        recompute_totals(&mut sr, &HashSet::new());
        let totals =
            |k: usize| -> Vec<String> { (0..6).map(|j| number_at(&sr, &[k, 1, j])).collect() };
        assert_eq!(totals(0), ["0.003", "0.03", "0.001", "0.002", "30", "5"]);
        assert_eq!(totals(1), ["0.004", "0.04", "0.004", "0", "60", "0"]);
    }

    #[test]
    fn linked_header_values_are_converted_to_the_header_unit() {
        let mut img = InMemDicomObject::new_empty();
        img.put_str(IRRADIATION_EVENT_UID, VR::UI, "1.9.1");
        img.put_str(Tag(0x0018, 0x115E), VR::DS, "1");
        let link = link_of(&Concept::dcm("122130")).unwrap();
        let sole = sole_irradiation_event(&img);
        write_linked(&mut img, link, sole.as_deref(), &mut |ev| {
            assert_eq!(ev, "1.9.1");
            Ok(Some(scaled("0.0012", link.factor)?))
        })
        .unwrap();
        assert_eq!(str_of(&img, Tag(0x0018, 0x115E)).unwrap(), "120");
    }

    #[test]
    fn linked_values_are_not_added_to_images_without_the_tag() {
        let mut img = InMemDicomObject::new_empty();
        img.put_str(IRRADIATION_EVENT_UID, VR::UI, "1.9.1");
        let link = link_of(&Concept::dcm("113830")).unwrap();
        write_linked(&mut img, link, Some("1.9.1"), &mut |_| {
            Ok(Some("12".into()))
        })
        .unwrap();
        assert!(img.get(Tag(0x0018, 0x9345)).is_none());
    }

    #[test]
    fn administered_activity_goes_into_the_item_of_the_same_event() {
        let mut img = InMemDicomObject::new_empty();
        img.put(radiopharmaceutical_info("1.9.7", "370"));
        let link = link_of(&Concept::dcm("113507")).unwrap();
        write_linked(&mut img, link, None, &mut |ev| {
            Ok((ev == "1.9.7").then(|| "185".into()))
        })
        .unwrap();
        let info = &items(&img, RADIOPHARMACEUTICAL_INFORMATION_SEQUENCE)[0];
        assert_eq!(str_of(info, Tag(0x0018, 0x1074)).unwrap(), "185");
    }

    #[test]
    fn ds_strings_fit_in_sixteen_characters() {
        assert_eq!(format_ds(300.0), "300");
        assert_eq!(format_ds(0.1 + 0.2), "0.3");
        assert!(format_ds(1.0 / 3.0).len() <= 16);
        assert!(format_ds(123_456_789.123_456_78).len() <= 16);
    }

    #[test]
    fn text_items_take_text_and_code_items_take_a_code() {
        let mut sr = InMemDicomObject::new_empty();
        put_content(
            &mut sr,
            vec![text("125203", "Head"), coded("113721", "113611")],
        );
        edit_content(
            &mut sr,
            &mut |c, _| {
                Ok(Some(if c.is_dcm("125203") {
                    "Chest".into()
                } else {
                    "DCM,113630,Fluoroscopy".into()
                }))
            },
            None,
        )
        .unwrap();
        let list = items(&sr, CONTENT_SEQUENCE);
        assert_eq!(str_of(&list[0], TEXT_VALUE).unwrap(), "Chest");
        assert_eq!(coded_value(&list[1]).unwrap(), "113630");
    }
}
