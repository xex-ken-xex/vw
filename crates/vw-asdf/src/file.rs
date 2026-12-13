//! ASDF のファイルの並び: 先頭の行、YAML のツリー、バイナリブロック。

use std::io::Read;

use crate::tree::{self, Value};

/// ブロックの頭。
const BLOCK_MAGIC: &[u8; 4] = b"\xd3BLK";
/// ブロックのヘッダの中身（頭と長さの 6 バイトを除く）の最小の大きさ。
const BLOCK_HEADER_MIN: usize = 48;
/// ヘッダの `flags` の、最後まで続くブロック（長さを書かずに後から足していく配列）の印。
const STREAMED: u32 = 1;

/// 開いたファイル。ブロックはまだ展開しない（使う配列のものだけ展開する）。
#[derive(Debug)]
pub struct AsdfFile<'a> {
    /// 先頭の `#ASDF 1.0.0` の版。
    pub version: String,
    /// `#ASDF_STANDARD 1.6.0` の版。古いファイルにはない。
    pub standard: Option<String>,
    pub tree: Option<Value>,
    pub blocks: Vec<Block<'a>>,
}

#[derive(Debug, Clone, Copy)]
pub struct Block<'a> {
    /// ファイルに書いてあるまま（圧縮されたまま）のバイト。
    pub stored: &'a [u8],
    pub compression: Compression,
    /// 展開した後の大きさ。
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    None,
    Zlib,
    Bzip2,
    Lz4,
}

impl Compression {
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Zlib => "zlib",
            Self::Bzip2 => "bzp2",
            Self::Lz4 => "lz4",
        }
    }
}

/// 先頭が ASDF の頭（`#ASDF `）か。
pub fn is_asdf(header: &[u8]) -> bool {
    header.starts_with(b"#ASDF ")
}

pub fn open(data: &[u8]) -> Result<AsdfFile<'_>, String> {
    if !is_asdf(data) {
        return Err("not an ASDF file".into());
    }
    let mut lines = data.split(|&b| b == b'\n');
    let first = text_of(lines.next().unwrap_or_default());
    let version = first.trim_start_matches("#ASDF ").trim().to_owned();
    let standard = lines.next().map(text_of).and_then(|l| {
        l.strip_prefix("#ASDF_STANDARD ")
            .map(|v| v.trim().to_owned())
    });
    let end = tree_end(data);
    let text =
        std::str::from_utf8(&data[..end]).map_err(|_| "ASDF tree is not UTF-8".to_owned())?;
    let tree = tree::parse(text)?;
    let blocks_at = end;
    let blocks = match find(data, BLOCK_MAGIC, blocks_at) {
        Some(start) => blocks(data, start)?,
        None => Vec::new(),
    };
    Ok(AsdfFile {
        version,
        standard,
        tree,
        blocks,
    })
}

fn text_of(line: &[u8]) -> String {
    String::from_utf8_lossy(line)
        .trim_end_matches('\r')
        .to_owned()
}

/// ツリーの終わり（`...` の行の後）。
///
/// ブロックの中に `...` の並びが偶然あっても取り違えないよう、最初のブロックより前だけを探す。
/// YAML の中の `...` の行は、行頭に書けば文書の終わりの印にしかならない（文字の値は字下げする）ので、
/// 最初に見つかった行で終わってよい。
fn tree_end(data: &[u8]) -> usize {
    let limit = find(data, BLOCK_MAGIC, 0).unwrap_or(data.len());
    let head = &data[..limit];
    let mut at = 0;
    while let Some(i) = find(head, b"\n...", at) {
        let after = i + 4;
        match head.get(after) {
            None => return after,
            Some(b'\n') => return after + 1,
            Some(b'\r') if head.get(after + 1) == Some(&b'\n') => return after + 2,
            _ => at = after,
        }
    }
    // `...` を書かないファイル（古い書き手）は、ブロックの前までをツリーにする。
    // 先頭の行だけでツリーのないファイルは、YAML として読むと文書なしになる。
    limit
}

/// `data` にツリーの終わり（`\n...` の行）かブロックの頭があるか。
pub fn tree_ends_in(data: &[u8]) -> bool {
    find(data, b"\n...", 0).is_some() || find(data, BLOCK_MAGIC, 0).is_some()
}

fn find(data: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    data.get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|i| i + from)
}

fn blocks(data: &[u8], mut at: usize) -> Result<Vec<Block<'_>>, String> {
    let mut found = Vec::new();
    while data.get(at..at + 4) == Some(BLOCK_MAGIC.as_slice()) {
        let header_size = be16(data, at + 4)? as usize;
        if header_size < BLOCK_HEADER_MIN {
            return Err(format!("block {} header is too small", found.len()));
        }
        let h = at + 6;
        let flags = be32(data, h)?;
        let label = data.get(h + 4..h + 8).ok_or("block header is cut short")?;
        let allocated = be64(data, h + 8)?;
        let used = be64(data, h + 16)?;
        let size = be64(data, h + 24)?;
        let start = h + header_size;
        if start > data.len() {
            return Err(format!("block {} is cut short", found.len()));
        }
        let compression = compression(label)?;
        let (stored, next) = if flags & STREAMED != 0 {
            (&data[start..], data.len())
        } else {
            let used = usize::try_from(used).map_err(|_| "block is too large")?;
            let allocated = usize::try_from(allocated).map_err(|_| "block is too large")?;
            let end = start
                .checked_add(used)
                .filter(|&e| e <= data.len())
                .ok_or_else(|| format!("block {} is cut short", found.len()))?;
            (&data[start..end], start.saturating_add(allocated.max(used)))
        };
        let size = if flags & STREAMED != 0 {
            stored.len() as u64
        } else {
            size
        };
        found.push(Block {
            stored,
            compression,
            size,
        });
        at = next;
    }
    Ok(found)
}

fn compression(label: &[u8]) -> Result<Compression, String> {
    Ok(match label {
        [0, 0, 0, 0] => Compression::None,
        b"zlib" => Compression::Zlib,
        b"bzp2" => Compression::Bzip2,
        b"lz4\0" | b"lz4 " => Compression::Lz4,
        other => {
            return Err(format!(
                "unsupported block compression {:?}",
                String::from_utf8_lossy(other)
            ));
        }
    })
}

fn be16(d: &[u8], at: usize) -> Result<u16, String> {
    Ok(u16::from_be_bytes(bytes(d, at)?))
}

fn be32(d: &[u8], at: usize) -> Result<u32, String> {
    Ok(u32::from_be_bytes(bytes(d, at)?))
}

fn be64(d: &[u8], at: usize) -> Result<u64, String> {
    Ok(u64::from_be_bytes(bytes(d, at)?))
}

fn bytes<const N: usize>(d: &[u8], at: usize) -> Result<[u8; N], String> {
    d.get(at..at + N)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| "block header is cut short".to_owned())
}

impl Block<'_> {
    /// 展開したバイト。圧縮していなければ写さない。展開した大きさが `limit` を超えるならエラー。
    pub fn data(&self, limit: usize) -> Result<std::borrow::Cow<'_, [u8]>, String> {
        let size = usize::try_from(self.size)
            .ok()
            .filter(|&s| s <= limit)
            .ok_or_else(|| format!("block of {} bytes is over the limit", self.size))?;
        let out = match self.compression {
            Compression::None => return Ok(std::borrow::Cow::Borrowed(self.stored)),
            Compression::Zlib => bounded(flate2::read::ZlibDecoder::new(self.stored), size)?,
            Compression::Bzip2 => bounded(bzip2::read::BzDecoder::new(self.stored), size)?,
            Compression::Lz4 => lz4(self.stored, size)?,
        };
        if out.len() != size {
            return Err(format!(
                "block expands to {} bytes, not the {size} its header says",
                out.len()
            ));
        }
        Ok(std::borrow::Cow::Owned(out))
    }
}

/// `size` バイトまで展開する。ヘッダより多く出てくる圧縮（展開すると巨大になるもの）で、
/// メモリを使い果たさないように 1 バイト多く読んで止める。
fn bounded(reader: impl Read, size: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(size);
    reader
        .take(size as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|e| format!("block does not expand: {e}"))?;
    Ok(out)
}

/// Python asdf の lz4 の並び: 区切りごとに、圧縮した長さ（4 バイト、大きい桁から）、
/// 展開した長さ（4 バイト、小さい桁から）、LZ4 のブロック。
///
/// LZ4 のフレーム形式（`lz4_flex::frame`）は使わない。Python asdf がフレームでなく
/// ブロックを並べて書くため。
fn lz4(mut stored: &[u8], size: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(size);
    while !stored.is_empty() {
        let len = be32(stored, 0)? as usize;
        let chunk = stored.get(4..4 + len).ok_or("lz4 block is cut short")?;
        let expanded = u32::from_le_bytes(bytes(chunk, 0)?) as usize;
        if out.len() + expanded > size {
            return Err("lz4 block expands past its header".into());
        }
        let part =
            lz4_flex::block::decompress(&chunk[4..], expanded).map_err(|e| format!("lz4: {e}"))?;
        out.extend_from_slice(&part);
        stored = &stored[4 + len..];
    }
    Ok(out)
}
