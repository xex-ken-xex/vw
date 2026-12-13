"""vw-asdf のテスト用の ASDF ファイルと期待値を作る。使い方は README.md。"""

import os
import struct
import sys

import asdf
import numpy as np
from asdf.tagged import TaggedDict

out = sys.argv[1] if len(sys.argv) > 1 else os.path.dirname(os.path.abspath(__file__))
rng = np.random.default_rng(1)

sci = (np.arange(48 * 64, dtype=np.uint16).reshape(48, 64) * 7)
f32 = rng.normal(size=(32, 40)).astype(np.float32)
f32[3, 4] = np.nan
cube = np.arange(3 * 20 * 30, dtype=np.int32).reshape(3, 20, 30)
expected = []


def note(name, path, arr):
    a = np.asarray(arr, dtype=np.float64)
    planes = a.reshape(-1, a.shape[-2], a.shape[-1])
    p0 = planes[0]
    finite = p0[np.isfinite(p0)]
    expected.append(
        f"{name} {path} shape={'x'.join(map(str, a.shape))} "
        f"sum0={finite.sum():.6f} first0={p0.flat[0]:.6f} last={planes[-1].flat[-1]:.6f}"
    )


def write(name, tree, **kw):
    asdf.AsdfFile(tree).write_to(os.path.join(out, name), **kw)


write("plain.asdf", {"sci": sci, "f32": f32, "be": f32.astype(">f4"), "cube": cube,
                     "meta": {"telescope": "X", "exptime": 12.5, "filters": ["a", "b"]}})
for n, a in [("sci", sci), ("f32", f32), ("be", f32), ("cube", cube)]:
    note("plain.asdf", n, a)
for c in ["zlib", "bzp2", "lz4"]:
    write(f"{c}.asdf", {"sci": sci, "cube": cube}, all_array_compression=c)
    note(f"{c}.asdf", "sci", sci)
    note(f"{c}.asdf", "cube", cube)

small = np.arange(6, dtype=np.int16).reshape(2, 3)
write("inline.asdf", {"small": small}, all_array_storage="inline")
note("inline.asdf", "small", small)

h16 = (np.arange(12, dtype=np.float32).reshape(3, 4) / 4).astype(np.float16)
write("float16.asdf", {"err": h16})
note("float16.asdf", "err", h16)

af = asdf.AsdfFile({"s": asdf.Stream([10], np.float32)})
with open(os.path.join(out, "stream.asdf"), "wb") as fh:
    af.write_to(fh)
    for i in range(5):
        fh.write(np.full(10, i, np.float32).tobytes())
note("stream.asdf", "s", np.repeat(np.arange(5, dtype=np.float32), 10).reshape(5, 10))

# Python asdf は間引いた配列を詰めて書くので、offset と strides のある配列は手で書く。
base = np.arange(4 * 6, dtype="<f8").reshape(4, 6)
view = base[1:, ::2]
yaml = (
    "#ASDF 1.0.0\n#ASDF_STANDARD 1.6.0\n%YAML 1.1\n%TAG ! tag:stsci.edu:asdf/\n"
    "--- !core/asdf-1.1.0\n"
    "v: !core/ndarray-1.1.0 {source: 0, datatype: float64, byteorder: little,"
    " shape: [3, 3], offset: 48, strides: [48, 16]}\n...\n"
).encode()
payload = base.tobytes()
header = struct.pack(">IIQQQ16s", 0, 0, len(payload), len(payload), len(payload), b"\0" * 16)
with open(os.path.join(out, "strided.asdf"), "wb") as fh:
    fh.write(yaml + b"\xd3BLK" + struct.pack(">H", len(header)) + header + payload)
note("strided.asdf", "v", view)

# Roman に似せた L3（モザイク）。星を 1 つ、x=70, y=30（0 始まり）に置く。
mosaic = np.zeros((100, 120), np.float32)
mosaic[30, 70] = 1000.0
l3 = TaggedDict({
    "meta": {"wcsinfo": {"ra_ref": 80.0, "dec_ref": -30.0, "x_ref": 59.5, "y_ref": 49.5,
                         "pixel_scale_ref": 0.0001, "pixel_scale": 0.0001,
                         "orientation_ref": 0.0, "orientation": 0.0, "projection": "TAN",
                         "image_shape": [120, 100]},
             "exposure": {"start_time": "2027-03-01T00:00:00"}},
    "data": mosaic,
    "err": np.ones((100, 120), np.float16),
    "context": np.zeros((2, 100, 120), np.uint32),
}, "asdf://stsci.edu/datamodels/roman/tags/wfi_mosaic-1.0.0")
write("roman_l3.asdf", {"roman": l3}, all_array_compression="lz4")
note("roman_l3.asdf", "roman.data", mosaic)

l2 = TaggedDict({
    "meta": {"wcsinfo": {"ra_ref": 10.0, "dec_ref": 1.0, "roll_ref": 0.0,
                         "s_region": "POLYGON ICRS 9.9 0.9 10.1 0.9 10.1 1.1 9.9 1.1"}},
    "data": rng.normal(size=(64, 64)).astype(np.float32),
    "dq": np.zeros((64, 64), np.uint32),
}, "asdf://stsci.edu/datamodels/roman/tags/wfi_image-1.0.0")
write("roman_l2.asdf", {"roman": l2})
note("roman_l2.asdf", "roman.data", l2["data"])

# 壊れたファイル: 最後のブロックの途中で切る。
with open(os.path.join(out, "plain.asdf"), "rb") as fh:
    whole = fh.read()
with open(os.path.join(out, "truncated.asdf"), "wb") as fh:
    fh.write(whole[: len(whole) - 100])

# 展開すると、ヘッダに書いた大きさより大きくなる zlib のブロック。
zeros = np.zeros((512, 512), np.float64)
write("bomb.asdf", {"z": zeros}, all_array_compression="zlib")
p = os.path.join(out, "bomb.asdf")
with open(p, "rb") as fh:
    b = bytearray(fh.read())
at = b.index(b"\xd3BLK")
# data_size（ヘッダの 30 バイト目から 8 バイト）を小さく書き換える。
b[at + 6 + 24 : at + 6 + 32] = struct.pack(">Q", 1000)
with open(p, "wb") as fh:
    fh.write(b)

# JWST に似せた FITS。SCI の画像と、ASDF を入れた表の HDU（stdatamodels と同じ形:
# EXTNAME = 'ASDF' の BINTABLE、1 行、ASDF_METADATA の列にファイル全体のバイト）。
# 配列は FITS の HDU を指す（source: fits:SCI,1）。
from astropy.io import fits  # noqa: E402

embedded = (
    "#ASDF 1.0.0\n#ASDF_STANDARD 1.5.0\n%YAML 1.1\n%TAG ! tag:stsci.edu:asdf/\n"
    "--- !core/asdf-1.1.0\n"
    "data: !core/ndarray-1.0.0 {source: 'fits:SCI,1', datatype: float32, byteorder: big,"
    " shape: [20, 30]}\n"
    "meta:\n  instrument: {name: NIRCAM, detector: NRCA1}\n"
    "  exposure: {start_time: 60000.5}\n...\n"
).encode()
column = fits.Column(name="ASDF_METADATA", format=f"{len(embedded)}B",
                     array=np.frombuffer(embedded, np.uint8)[None, :])
fits.HDUList([
    fits.PrimaryHDU(),
    fits.ImageHDU(np.arange(600, dtype=np.float32).reshape(20, 30), name="SCI"),
    fits.BinTableHDU.from_columns([column], name="ASDF"),
]).writeto(os.path.join(out, "jwst_like.fits"), overwrite=True)

with open(os.path.join(out, "expected-values.txt"), "w") as fh:
    fh.write("\n".join(expected) + "\n")
