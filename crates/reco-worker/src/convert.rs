//! Переводит веса сети отпечатков в формат движка.
//!
//! Сеть — ECAPA-TDNN от SpeechBrain, лицензия Apache 2.0. Движок знает её как распознаватель языка и отдаёт
//! наружу только оценки языков, поэтому последний слой подменён: он проносит отпечаток насквозь.
//! Перед ним стоит нелинейность LeakyReLU, её снимает пара из числа и его противоположности:
//! `(f(e) − f(−e)) / (1 + наклон) = e`.
//!
//! Файл весов закреплён контрольной суммой, поэтому места тензоров в нём известны заранее,
//! и разбирать его формат не нужно. Проверка на голосах: `python tools/check_processing.py voices`.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// Полос в спектре и частот под ними.
const MEL: usize = 80;
const BINS: usize = 201;
/// Каналов в блоках, на выходе блоков и в части блока Res2Net.
const WIDE: usize = 1024;
const OUT: usize = 3 * WIDE;
const PART: usize = 128;
/// Чисел в отпечатке.
const PRINT: usize = reco_core::people::SIZE;
const SLOPE: f32 = 0.01;

/// Где в файле авторов лежат тензоры, по порядку сети: свёртка, сдвиг, нормировка из четырёх частей.
#[rustfmt::skip]
static PLACES: [u32; 200] = [
    46_208, 5_892_480, 1_688_960, 5_888_256, 6_110_336, 5_900_928, 1_693_184, 6_115_200, 1_684_736, 5_896_704,
    6_101_888, 6_106_112, 5_905_152, 6_120_064, 6_120_704, 6_121_344, 6_121_984, 6_122_624, 6_123_264, 6_320_000,
    6_320_640, 6_321_920, 6_322_560, 6_323_200, 6_323_840, 6_114_560, 6_520_576, 6_521_216, 6_521_856, 6_522_496,
    6_523_136, 83_294_976, 6_719_872, 6_720_512, 6_721_152, 6_721_792, 6_726_656, 5_887_616, 6_923_392, 6_924_032,
    6_924_672, 6_925_312, 6_925_952, 6_119_424, 7_122_688, 7_123_328, 7_123_968, 7_124_608, 7_125_888, 7_322_624,
    7_323_264, 7_324_544, 7_325_824, 7_327_104, 7_327_744, 6_722_432, 11_522_176, 11_526_400, 11_530_624,
    11_534_848, 11_539_072, 12_063_488, 12_064_128, 12_588_544, 12_592_768, 16_787_200, 16_791_424, 16_795_648,
    16_799_872, 16_804_096, 16_808_320, 17_005_056, 17_005_696, 17_006_976, 17_007_616, 17_008_256, 17_008_896,
    6_321_280, 7_125_248, 7_323_904, 17_206_912, 17_207_552, 17_208_192, 17_404_928, 17_405_568, 17_406_848,
    17_407_488, 17_412_352, 17_412_992, 7_325_184, 7_326_464, 17_006_336, 17_618_176, 17_618_816, 17_623_680,
    17_820_416, 17_821_056, 22_016_128, 22_016_768, 22_021_632, 22_022_272, 17_205_632, 17_206_272, 17_406_208,
    22_223_232, 22_223_872, 22_224_512, 22_421_248, 22_422_528, 22_427_392, 22_428_032, 22_428_672, 22_429_312,
    17_408_128, 17_609_728, 17_619_456, 26_623_744, 26_627_968, 26_632_192, 27_156_608, 27_157_888, 22_423_168,
    17_821_696, 17_613_952, 27_682_304, 27_686_528, 22_017_408, 22_219_008, 27_690_752, 27_887_488, 27_888_768,
    27_890_048, 27_890_688, 27_891_968, 27_892_608, 22_421_888, 27_157_248, 27_889_408, 28_090_624, 28_091_264,
    28_092_544, 28_289_280, 28_289_920, 28_290_560, 28_291_840, 28_292_480, 28_293_120, 27_891_328, 27_888_128,
    28_089_344, 28_502_272, 28_502_912, 28_507_776, 28_704_512, 28_705_152, 28_710_016, 28_714_880, 28_715_520,
    28_716_160, 28_089_984, 28_091_904, 28_291_200, 66_665_984, 66_666_624, 66_667_264, 66_864_000, 66_864_640,
    66_865_280, 66_865_920, 66_866_560, 66_867_200, 28_710_656, 28_503_552, 28_705_792, 71_061_632, 71_065_856,
    71_070_080, 71_594_496, 71_607_552, 28_912_896, 28_917_120, 28_489_856, 72_131_968, 72_144_384, 71_595_136,
    83_282_560, 72_156_800, 76_875_520, 76_876_160, 76_901_504, 76_902_144, 76_902_784, 76_928_128, 78_501_120,
    78_513_536, 76_903_424, 78_538_240, 76_876_800, 78_562_944, 83_281_664,
];

/// Нормировка и свёртка одного слоя.
struct Layer {
    weight: Vec<f32>,
    bias: Vec<f32>,
    norm: Norm,
}

/// Нормировка, сложенная в масштаб и сдвиг.
struct Norm {
    scale: Vec<f64>,
    shift: Vec<f64>,
}

struct Weights<'a> {
    file: &'a mut File,
    places: std::slice::Iter<'static, u32>,
}

impl Weights<'_> {
    fn take(&mut self, n: usize) -> io::Result<Vec<f32>> {
        let at = self.places.next().ok_or_else(|| io::Error::other("тензоры кончились"))?;
        self.file.seek(SeekFrom::Start(u64::from(*at)))?;
        let mut bytes = vec![0; n * 4];
        self.file.read_exact(&mut bytes)?;
        Ok(bytes.as_chunks().0.iter().map(|b| f32::from_le_bytes(*b)).collect())
    }

    fn norm(&mut self, n: usize) -> io::Result<Norm> {
        let [weight, bias, mean, var] = [self.take(n)?, self.take(n)?, self.take(n)?, self.take(n)?];
        let scale: Vec<f64> =
            weight.iter().zip(&var).map(|(w, v)| f64::from(*w) / (f64::from(*v) + 1e-5).sqrt()).collect();
        let shift = bias.iter().zip(&mean).zip(&scale).map(|((b, m), s)| f64::from(*b) - f64::from(*m) * s).collect();
        Ok(Norm { scale, shift })
    }

    /// Свёртка `out × from × kernel` с нормировкой.
    fn layer(&mut self, out: usize, from: usize, kernel: usize) -> io::Result<Layer> {
        Ok(Layer { weight: self.take(out * from * kernel)?, bias: self.take(out)?, norm: self.norm(out)? })
    }
}

/// Число половинной точности, округление к чётному.
fn half(x: f32) -> u16 {
    let bits = x.to_bits();
    let (sign, size) = ((bits >> 16 & 0x8000) as u16, bits & 0x7fff_ffff);
    if size >= 0x477f_f000 {
        sign | 0x7c00
    } else if size < 0x3880_0000 {
        sign | (f32::from_bits(size) * 16_777_216.0).round_ties_even() as u16
    } else {
        sign | ((size + 0xfff + (size >> 13 & 1) - 0x3800_0000) >> 13) as u16
    }
}

struct Tensor {
    name: String,
    /// Размеры в порядке GGUF: первым тот, что меняется быстрее.
    sizes: Vec<usize>,
    half: bool,
    data: Vec<u8>,
}

#[derive(Default)]
struct Model {
    facts: Vec<u8>,
    count: u64,
    tensors: Vec<Tensor>,
}

fn string(out: &mut Vec<u8>, s: &str) {
    out.extend((s.len() as u64).to_le_bytes());
    out.extend(s.as_bytes());
}

impl Model {
    fn fact(&mut self, key: &str, kind: u32, value: &[u8]) {
        string(&mut self.facts, key);
        self.facts.extend(kind.to_le_bytes());
        self.facts.extend(value);
        self.count += 1;
    }

    fn whole(&mut self, key: &str, v: usize) {
        self.fact(key, 4, &(v as u32).to_le_bytes());
    }

    fn real(&mut self, key: &str, v: f32) {
        self.fact(key, 6, &v.to_le_bytes());
    }

    fn text(&mut self, key: &str, v: &str) {
        let mut out = Vec::new();
        string(&mut out, v);
        self.fact(key, 8, &out);
    }

    fn list(&mut self, key: &str, kind: u32, n: usize, items: &[u8]) {
        let mut out = kind.to_le_bytes().to_vec();
        out.extend((n as u64).to_le_bytes());
        out.extend(items);
        self.fact(key, 9, &out);
    }

    fn add(&mut self, name: &str, sizes: &[usize], halved: bool, data: impl IntoIterator<Item = f32>) {
        let mut out = Vec::with_capacity(sizes.iter().product::<usize>() * if halved { 2 } else { 4 });
        for x in data {
            if halved { out.extend(half(x).to_le_bytes()) } else { out.extend(x.to_le_bytes()) }
        }
        self.tensors.push(Tensor { name: name.into(), sizes: sizes.into(), half: halved, data: out });
    }

    fn norm(&mut self, name: &str, norm: &Norm) {
        for (part, data) in [("scale", &norm.scale), ("shift", &norm.shift)] {
            self.add(&format!("{name}.{part}"), &[data.len()], false, data.iter().map(|x| *x as f32));
        }
    }

    /// Слой без свёртки по времени или с ней: движок ждёт время последним.
    fn layer(&mut self, name: &str, middle: &str, layer: &Layer, [out, from, kernel]: [usize; 3]) {
        let sizes = if kernel == 1 { vec![from, out] } else { vec![from, out, kernel] };
        let w = &layer.weight;
        let turned = (0..kernel).flat_map(|k| (0..out * from).map(move |i| w[i * kernel + k]));
        self.add(&format!("{name}{middle}.weight"), &sizes, true, turned);
        self.add(&format!("{name}{middle}.bias"), &[out], false, layer.bias.iter().copied());
        self.norm(&format!("{name}.bn"), &layer.norm);
    }

    /// Слой, вход которого движок держит тремя частями.
    fn thirds(&mut self, names: [&str; 3], layer: &Layer, [out, from]: [usize; 2]) {
        let third = from / 3;
        for (n, name) in names.into_iter().enumerate() {
            let rows = layer.weight.chunks(from).flat_map(|row| row[n * third..][..third].iter().copied());
            self.add(name, &[third, out], true, rows);
        }
    }

    fn write(&self, to: &Path) -> io::Result<()> {
        let mut head = b"GGUF".to_vec();
        head.extend(3u32.to_le_bytes());
        head.extend((self.tensors.len() as u64).to_le_bytes());
        head.extend(self.count.to_le_bytes());
        head.extend(&self.facts);
        let mut at = 0;
        for t in &self.tensors {
            string(&mut head, &t.name);
            head.extend((t.sizes.len() as u32).to_le_bytes());
            t.sizes.iter().for_each(|n| head.extend((*n as u64).to_le_bytes()));
            head.extend(u32::from(t.half).to_le_bytes());
            head.extend((at as u64).to_le_bytes());
            at += t.data.len().next_multiple_of(32);
        }
        let mut file = File::create(to)?;
        for part in std::iter::once(&head).chain(self.tensors.iter().map(|t| &t.data)) {
            file.write_all(part)?;
            file.write_all(&[0; 32][..part.len().next_multiple_of(32) - part.len()])?;
        }
        file.sync_all()
    }
}

/// Треугольные полосы спектра, как их считает SpeechBrain: оба склона по ширине левого.
fn filters() -> Vec<f32> {
    let top = 2595.0 * (1.0 + 8000.0 / 700.0f64).log10();
    let edge = |i: usize| 700.0 * (10f64.powf(top * i as f64 / (MEL + 1) as f64 / 2595.0) - 1.0);
    let mut out = Vec::with_capacity(MEL * BINS);
    for m in 0..MEL {
        let (left, middle) = (edge(m), edge(m + 1));
        for b in 0..BINS {
            let slope = (8000.0 * b as f64 / (BINS - 1) as f64 - middle) / (middle - left);
            out.push((slope + 1.0).min(1.0 - slope).max(0.0) as f32);
        }
    }
    out
}

fn facts(m: &mut Model) {
    m.text("general.architecture", "ecapa_tdnn");
    let front = |key: &str| format!("stt.frontend.{key}");
    for (key, v) in
        [("sample_rate", 16_000), ("n_fft", 400), ("hop_length", 160), ("win_length", 400), ("num_mels", MEL)]
    {
        m.whole(&front(key), v);
    }
    for (key, v) in [("window", "hamming_periodic"), ("pad_mode", "constant"), ("normalize", "sentence_mean")] {
        m.text(&front(key), v);
    }
    m.real(&front("log_clamp_min"), 1e-10);
    m.real(&front("top_db"), 80.0);
    let net = |key: &str| format!("stt.ecapa_tdnn.{key}");
    for (key, list) in
        [("channels", [WIDE, WIDE, WIDE, WIDE, OUT]), ("kernel_sizes", [5, 3, 3, 3, 1]), ("dilations", [1, 2, 3, 4, 1])]
    {
        let bytes: Vec<u8> = list.iter().flat_map(|n| (*n as i32).to_le_bytes()).collect();
        m.list(&net(key), 5, list.len(), &bytes);
    }
    for (key, v) in [
        ("res2net_scale", 8),
        ("se_channels", PART),
        ("attention_channels", PART),
        ("embedding_dim", 2 * PRINT),
        ("classifier_hidden", 2 * PRINT),
    ] {
        m.whole(&net(key), v);
    }
    m.real(&net("asp_eps"), 1e-12);
    m.real(&net("classifier_leaky_slope"), SLOPE);
    // «языки» здесь — номера чисел отпечатка
    let mut names = Vec::new();
    (0..PRINT).for_each(|i| string(&mut names, &format!("d{i}")));
    m.list("stt.langid.labels.codes", 8, PRINT, &names);
    m.list("stt.langid.labels.names", 8, PRINT, &names);
}

/// Собирает модель движка из файла авторов.
pub fn run(from: &Path, to: &Path) -> io::Result<()> {
    let mut m = Model::default();
    facts(&mut m);
    m.add("frontend.mel_filterbank", &[BINS, MEL], false, filters());
    let mut w = Weights { file: &mut File::open(from)?, places: PLACES.iter() };
    m.layer("blk.0", ".conv", &w.layer(WIDE, MEL, 5)?, [WIDE, MEL, 5]);
    for b in 1..=3 {
        m.layer(&format!("blk.{b}.tdnn1"), "", &w.layer(WIDE, WIDE, 1)?, [WIDE, WIDE, 1]);
        for j in 0..7 {
            m.layer(&format!("blk.{b}.res2.{j}"), ".conv", &w.layer(PART, PART, 3)?, [PART, PART, 3]);
        }
        m.layer(&format!("blk.{b}.tdnn2"), "", &w.layer(WIDE, WIDE, 1)?, [WIDE, WIDE, 1]);
        for (i, out, from) in [(1, PART, WIDE), (2, WIDE, PART)] {
            m.add(&format!("blk.{b}.se.c{i}.weight"), &[from, out], true, w.take(out * from)?);
            m.add(&format!("blk.{b}.se.c{i}.bias"), &[out], false, w.take(out)?);
        }
    }
    let mfa = w.layer(OUT, OUT, 1)?;
    m.thirds(["mfa.w1.weight", "mfa.w2.weight", "mfa.w3.weight"], &mfa, [OUT, OUT]);
    m.add("mfa.bias", &[OUT], false, mfa.bias);
    m.norm("mfa.bn", &mfa.norm);
    let asp = w.layer(PART, 3 * OUT, 1)?;
    m.thirds(["asp.tdnn.x.weight", "asp.tdnn.mean.weight", "asp.tdnn.std.weight"], &asp, [PART, 3 * OUT]);
    m.add("asp.tdnn.bias", &[PART], false, asp.bias);
    m.norm("asp.tdnn.bn", &asp.norm);
    m.add("asp.attn.weight", &[PART, OUT], true, w.take(OUT * PART)?);
    m.add("asp.attn.bias", &[OUT], false, w.take(OUT)?);

    // последняя нормировка складывается с последним слоем, а он выдаёт отпечаток и его противоположность
    let norm = w.norm(2 * OUT)?;
    let (weight, bias) = (w.take(PRINT * 2 * OUT)?, w.take(PRINT)?);
    let rows = || weight.chunks(2 * OUT);
    let last: Vec<f32> =
        rows().flat_map(|row| row.iter().zip(&norm.scale).map(|(w, s)| (f64::from(*w) * s) as f32)).collect();
    let shifts: Vec<f32> = rows()
        .zip(&bias)
        .map(|(row, b)| {
            (f64::from(*b) + row.iter().zip(&norm.shift).map(|(w, s)| f64::from(*w) * s).sum::<f64>()) as f32
        })
        .collect();
    let both = |v: &[f32]| v.iter().copied().chain(v.iter().map(|x| -x)).collect::<Vec<_>>();
    m.add("fc.weight", &[2 * OUT, 2 * PRINT], true, both(&last));
    m.add("fc.bias", &[2 * PRINT], false, both(&shifts));
    let undo: Vec<f32> = (0..PRINT * 2 * PRINT)
        .map(|i| match (i / (2 * PRINT), i % (2 * PRINT)) {
            (row, col) if row == col => 1.0 / (1.0 + SLOPE),
            (row, col) if row + PRINT == col => -1.0 / (1.0 + SLOPE),
            _ => 0.0,
        })
        .collect();
    m.add("cls.l1.weight", &[2 * PRINT, 2 * PRINT], false, both(&undo));
    m.add("cls.l1.bias", &[2 * PRINT], false, [0.0; 2 * PRINT]);
    m.add("cls.out.weight", &[2 * PRINT, PRINT], false, undo);
    m.add("cls.out.bias", &[PRINT], false, [0.0; PRINT]);
    m.write(to)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn половинная_точность() {
        for (x, want) in [
            (0.0, 0),
            (-0.0, 0x8000),
            (1.0, 0x3c00),
            (-2.5, 0xc100),
            (65_504.0, 0x7bff),
            (70_000.0, 0x7c00),
            (5.960_464_5e-8, 1),
            (6.103_515_6e-5, 0x0400),
            // ровно посередине: к чётному
            (1.0 + 1.0 / 2048.0, 0x3c00),
            (1.0 + 3.0 / 2048.0, 0x3c02),
        ] {
            assert_eq!(half(x), want, "{x}");
        }
    }

    #[test]
    fn полосы_спектра() {
        let f = filters();
        assert_eq!(f.len(), MEL * BINS);
        assert!(f.iter().all(|x| (0.0..=1.0).contains(x)) && f[BINS * (MEL - 1)..].iter().any(|x| *x > 0.9));
    }
}
