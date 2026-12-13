# vw-asdf のテスト用データ

`cargo test -p vw-asdf` が読む、小さい ASDF のファイルと期待値です。
ファイルはリポジトリに入れてあるので、テストを流すだけなら何も用意しなくてかまいません。
`make_fixtures.py` は、これらを作り直すときだけ使います。

## 中身

| ファイル | 確かめること |
| --- | --- |
| `plain.asdf` | 圧縮なし。uint16 の 2 次元（`sci`）、NaN を 1 つ含む float32（`f32`）、ビッグエンディアンの float32（`be`）、int32 の 3 次元（`cube`、3 面）、文字と数の列のメタデータ |
| `zlib.asdf` / `bzp2.asdf` / `lz4.asdf` | `sci` と `cube` を、規格の 2 つの圧縮と Python asdf の lz4 でそれぞれ保存 |
| `inline.asdf` | 配列をブロックでなく YAML の中に数で書いたもの |
| `float16.asdf` | 半精度の配列（Roman の `err` と同じ型） |
| `stream.asdf` | 長さを書かずに後ろへ足していく配列（`shape: ['*', 10]`、5 行） |
| `strided.asdf` | `offset` と `strides` で間引いた配列。Python asdf は詰めて書くので、スクリプトが手で書く |
| `roman_l3.asdf` | Roman のモザイク（L3）に似せたもの。`wfi_mosaic` のタグ、`roman.data`・`err`（float16）・`context`（3 次元）、TAN の `wcsinfo`、lz4。星を 1 つ x = 70, y = 30 に置く |
| `roman_l2.asdf` | Roman の検出器 1 枚（L2）に似せたもの。`wfi_image` のタグ、`wcsinfo` は `s_region` の多角形だけ |
| `truncated.asdf` | `plain.asdf` の最後の 100 バイトを切ったもの（エラーになり、落ちないこと） |
| `bomb.asdf` | zlib のブロックの「展開した大きさ」を 1000 バイトに書き換えたもの（展開を止めてエラーになること） |
| `jwst_like.fits` | JWST に似せた FITS。SCI の画像と、ASDF を入れた表の HDU（`EXTNAME = 'ASDF'`、配列は `source: fits:SCI,1` で FITS を指す）。ASDF のツリーが FITS のメタデータに足されること |
| `expected-values.txt` | 上の配列を numpy で読んだときの形、最初の面の合計（NaN を除く）、最初の値、最後の面の最後の値 |

値はどれも作り物です（乱数の種は固定）。Roman のタグと鍵は、Roman のデータモデル（spacetelescope/rad、BSD-3-Clause）の並びをまねただけで、Roman のデータそのものは入っていません。

## make_fixtures.py

### 前提

- Python 3.10 以上
- `pip install asdf lz4 numpy astropy`（作ったときは asdf 6.0.0、numpy 2.5.5）

### 使い方

```sh
python -I make_fixtures.py            # このフォルダに作り直す
python -I make_fixtures.py <フォルダ>  # 別のフォルダに作る
```

作り直したら `cargo test -p vw-asdf` で期待値と合うかを確かめます。

### できること

- 上の表のファイルと `expected-values.txt` を作ります。同じ名前のファイルは上書きします
- 期待値は Python asdf と numpy で読んだ値なので、vw の読み方と独立に確かめられます
