//! Дорожка в Ogg Opus: пишется сразу сжатой и читается после внезапного обрыва.

use std::collections::VecDeque;
use std::ffi::c_int;
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;

use ogg::PacketReader;
use opusic_sys as sys;

use crate::RATE;

const FRAME: usize = RATE as usize / 50; // 20 мс
const PAGE_FRAMES: u32 = 50; // страница в секунду
const SYNC_PAGES: u32 = 2; // на диск раз в 2 секунды
/// Отметки времени в Ogg Opus всегда считаются на 48 кГц.
const GRANULE: u64 = 48_000 / RATE as u64;
/// Длиннее страница не бывает: 255 кадров по 120 мс, в отсчётах.
const LONGEST_PAGE: u64 = 255 * RATE as u64 * 120 / 1000;
/// Бит в секунду: обычное качество, около 15 МБ за час дорожки, и высокое.
pub const NORMAL: i32 = 32_000;
pub const HIGH: i32 = 64_000;

struct Encoder(NonNull<sys::OpusEncoder>);

// Кодировщик не привязан к потоку, одновременного доступа к нему нет.
unsafe impl Send for Encoder {}

impl Encoder {
    fn new(bitrate: i32) -> io::Result<Self> {
        let mut code: c_int = 0;
        let raw = unsafe { sys::opus_encoder_create(RATE as i32, 1, sys::OPUS_APPLICATION_AUDIO, &mut code) };
        let enc = NonNull::new(raw).filter(|_| code == 0).map(Self).ok_or_else(|| opus_error(code))?;
        for (request, value) in [
            (sys::OPUS_SET_BITRATE_REQUEST, bitrate),
            (sys::OPUS_SET_COMPLEXITY_REQUEST, 5),
            (sys::OPUS_SET_SIGNAL_REQUEST, sys::OPUS_SIGNAL_VOICE),
        ] {
            let code = unsafe { sys::opus_encoder_ctl(enc.0.as_ptr(), request, value) };
            if code != 0 {
                return Err(opus_error(code));
            }
        }
        Ok(enc)
    }

    fn lookahead(&self) -> u16 {
        let mut value: c_int = 0;
        unsafe { sys::opus_encoder_ctl(self.0.as_ptr(), sys::OPUS_GET_LOOKAHEAD_REQUEST, &mut value as *mut c_int) };
        value as u16
    }

    fn encode(&mut self, frame: &[i16; FRAME]) -> io::Result<Vec<u8>> {
        let mut buf = [0u8; 1275];
        let n = unsafe {
            sys::opus_encode(self.0.as_ptr(), frame.as_ptr(), FRAME as c_int, buf.as_mut_ptr(), buf.len() as i32)
        };
        if n < 0 { Err(opus_error(n)) } else { Ok(buf[..n as usize].to_vec()) }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { sys::opus_encoder_destroy(self.0.as_ptr()) }
    }
}

fn opus_error(code: c_int) -> io::Error {
    io::Error::other(format!("Opus: ошибка {code}"))
}

/// Флаги страницы Ogg.
const FIRST: u8 = 2;
const LAST: u8 = 4;
/// Сколько кадров нужно декодеру, чтобы разойтись после начала с середины. Стандарт просит 80 мс,
/// но на ровном тоне мало и 200 мс, а на 400 мс звук уже не отличается от прежнего.
const WARM_UP: u64 = 20;

/// Страницы Ogg. Свои, потому что при делении записи прежний файл дописывается с середины.
struct Pages {
    file: File,
    serial: u32,
    number: u32,
    sizes: Vec<u8>,
    body: Vec<u8>,
}

impl Pages {
    fn new(file: File, serial: u32, number: u32) -> Self {
        Self { file, serial, number, sizes: Vec::new(), body: Vec::new() }
    }

    fn push(&mut self, packet: &[u8]) {
        self.sizes.extend(std::iter::repeat_n(255, packet.len() / 255));
        self.sizes.push((packet.len() % 255) as u8);
        self.body.extend_from_slice(packet);
    }

    /// Поместится ли ещё один кадр самой большой длины.
    fn has_room(&self) -> bool {
        self.sizes.len() + 1275 / 255 < 255
    }

    fn end_page(&mut self, flags: u8, granule: u64) -> io::Result<()> {
        let mut page = Vec::with_capacity(27 + self.sizes.len() + self.body.len());
        page.extend(b"OggS\0");
        page.push(flags);
        page.extend(granule.to_le_bytes());
        page.extend(self.serial.to_le_bytes());
        page.extend(self.number.to_le_bytes());
        page.extend([0; 4]);
        page.push(self.sizes.len() as u8);
        page.append(&mut self.sizes);
        page.append(&mut self.body);
        let sum = crc(&page);
        page[22..26].copy_from_slice(&sum.to_le_bytes());
        self.number += 1;
        self.file.write_all(&page)
    }
}

/// Заголовок дорожки. `pre_skip` — сколько первых отсчётов на 48 кГц не играть.
fn head(pre_skip: u16) -> Vec<u8> {
    let mut head = b"OpusHead\x01\x01".to_vec();
    head.extend(pre_skip.to_le_bytes());
    head.extend(RATE.to_le_bytes());
    head.extend([0, 0, 0]);
    head
}

/// Файл новой дорожки с заголовком.
fn begin(path: &Path, serial: u32, head: &[u8]) -> io::Result<Pages> {
    let file = OpenOptions::new().write(true).create_new(true).open(path)?;
    let mut tags = b"OpusTags".to_vec();
    tags.extend(4u32.to_le_bytes());
    tags.extend(b"reco");
    tags.extend(0u32.to_le_bytes());

    let mut out = Pages::new(file, serial, 0);
    out.push(head);
    out.end_page(FIRST, 0)?;
    out.push(&tags);
    out.end_page(0, 0)?;
    Ok(out)
}

pub struct TrackWriter {
    path: PathBuf,
    out: Pages,
    enc: Encoder,
    pending: Vec<i16>,
    pre_skip: u64,
    samples: u64,
    frames: u64,
    /// Кадров на недописанной странице.
    on_page: u32,
    pages: u32,
}

/// Начало новой дорожки, снятое с конца прежней: см. [`TrackWriter::fork`].
pub struct Fork {
    path: PathBuf,
    out: Pages,
    pre_skip: u64,
    start: u64,
    first: u64,
    on_page: u32,
}

impl TrackWriter {
    pub fn create(path: &Path, serial: u32, bitrate: i32) -> io::Result<Self> {
        let enc = Encoder::new(bitrate)?;
        let pre_skip = enc.lookahead() * GRANULE as u16;
        Ok(Self {
            path: path.to_owned(),
            out: begin(path, serial, &head(pre_skip))?,
            enc,
            pending: Vec::with_capacity(FRAME * 8),
            pre_skip: u64::from(pre_skip),
            samples: 0,
            frames: 0,
            on_page: 0,
            pages: 0,
        })
    }

    pub fn write(&mut self, pcm: &[i16]) -> io::Result<()> {
        self.samples += pcm.len() as u64;
        self.pending.extend_from_slice(pcm);
        let mut at = 0;
        while self.pending.len() - at >= FRAME {
            let frame: [i16; FRAME] = self.pending[at..at + FRAME].try_into().expect("длина кадра");
            self.frame(&frame, false)?;
            at += FRAME;
        }
        self.pending.drain(..at);
        Ok(())
    }

    fn frame(&mut self, frame: &[i16; FRAME], last: bool) -> io::Result<()> {
        let packet = self.enc.encode(frame)?;
        self.out.push(&packet);
        self.frames += 1;
        self.on_page += 1;
        let encoded = self.encoded();
        if last {
            return self.out.end_page(LAST, encoded.min(self.pre_skip + self.samples * GRANULE));
        }
        if self.on_page == PAGE_FRAMES || !self.out.has_room() {
            self.out.end_page(0, encoded)?;
            self.on_page = 0;
            self.pages += 1;
            if self.pages.is_multiple_of(SYNC_PAGES) {
                self.out.file.sync_data()?;
            }
        }
        Ok(())
    }

    /// Сколько звука уже сжато, в отметках Ogg.
    fn encoded(&self) -> u64 {
        self.frames * FRAME as u64 * GRANULE
    }

    /// Дописывает хвост и закрывает поток. Возвращает длину в отсчётах.
    pub fn finish(mut self) -> io::Result<u64> {
        // хвост кодировщика: без него потеряются последние миллисекунды
        let need = self.samples + self.pre_skip / GRANULE;
        while (self.frames + 1) * (FRAME as u64) < need {
            self.tail_frame(false)?;
        }
        self.tail_frame(true)?;
        self.out.file.sync_all()?;
        Ok(self.samples)
    }

    fn tail_frame(&mut self, last: bool) -> io::Result<()> {
        let mut frame = [0i16; FRAME];
        let n = self.pending.len().min(FRAME);
        frame[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        self.frame(&frame, last)
    }

    /// Готовит новую дорожку, которая начнётся с отсчёта `start` этой. Сжатый звук переносится как
    /// есть, поэтому на стыке ничего не теряется. Эта дорожка пишется дальше, пока не позван
    /// [`TrackWriter::switch`].
    pub fn fork(&mut self, path: &Path, start: u64) -> io::Result<Fork> {
        if start > self.samples {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "до этого места дорожка ещё не записана"));
        }
        if self.on_page > 0 {
            let encoded = self.encoded();
            self.out.end_page(0, encoded)?;
            self.on_page = 0;
        }
        let place = start + self.pre_skip / GRANULE;
        let first = (place / FRAME as u64).saturating_sub(WARM_UP).min(self.frames);
        let pre_skip = (place - first * FRAME as u64) * GRANULE;
        let mut out = begin(path, self.out.serial, &head(pre_skip as u16))?;
        let (mut source, pages) = (File::open(&self.path)?, Contents::read(&self.path)?.pages);
        let n = pages.partition_point(|p| p.end <= first * FRAME as u64);
        let mut frame = n.checked_sub(1).map_or(0, |before| pages[before].end / FRAME as u64);
        let (mut page, mut on_page) = (Vec::new(), 0);
        if let Some(from) = pages.get(n) {
            source.seek(SeekFrom::Start(from.at))?;
        }
        while frame < self.frames {
            let Some(_) = read_page(&mut source, &mut page)? else {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "страница дорожки не читается"));
            };
            for packet in packets(&page) {
                frame += 1;
                if frame <= first {
                    continue;
                }
                out.push(packet);
                on_page += 1;
                if on_page == PAGE_FRAMES || !out.has_room() {
                    out.end_page(0, (frame - first) * FRAME as u64 * GRANULE)?;
                    on_page = 0;
                }
            }
        }
        out.file.sync_data()?;
        Ok(Fork { path: path.to_owned(), out, pre_skip, start, first, on_page })
    }

    /// Продолжает запись в новой дорожке, а прежний файл заканчивает на отсчёте `end`.
    /// При ошибке прежний файл остаётся длиннее, запись всё равно идёт в новый.
    pub fn switch(&mut self, fork: Fork, end: u64) -> io::Result<()> {
        let old = std::mem::replace(&mut self.path, fork.path);
        let place = end + self.pre_skip / GRANULE;
        drop(std::mem::replace(&mut self.out, fork.out));
        self.pre_skip = fork.pre_skip;
        self.samples -= fork.start;
        self.frames -= fork.first;
        self.on_page = fork.on_page;
        self.pages = 0;
        cut(&old, place)
    }
}

/// Кадры страницы. Кадр не бывает длиннее страницы: так их пишет [`Pages`].
fn packets(page: &[u8]) -> impl Iterator<Item = &[u8]> {
    let sizes = &page[27..27 + usize::from(page[26])];
    let mut body = &page[27 + sizes.len()..];
    sizes.split_inclusive(|&n| n < 255).map(move |parts| {
        let (packet, rest) = body.split_at(parts.iter().map(|&n| usize::from(n)).sum());
        body = rest;
        packet
    })
}

/// Обрезает дорожку на отсчёте `place` вместе с разгоном кодировщика и закрывает поток.
fn cut(path: &Path, place: u64) -> io::Result<()> {
    let pages = Contents::read(path)?.pages;
    let n = pages.partition_point(|p| p.end < place);
    let Some(last) = pages.get(n) else { return Ok(()) };
    let before = n.checked_sub(1).map_or(0, |i| pages[i].end);
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    file.seek(SeekFrom::Start(last.at))?;
    let mut page = Vec::new();
    if read_page(&mut file, &mut page)?.is_none() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "страница дорожки не читается"));
    }
    let serial = u32::from_le_bytes(page[14..18].try_into().expect("4 байта"));
    let number = u32::from_le_bytes(page[18..22].try_into().expect("4 байта"));
    let keep = (place - before).div_ceil(FRAME as u64).max(1) as usize;
    file.set_len(last.at)?;
    file.seek(SeekFrom::Start(last.at))?;
    let mut out = Pages::new(file, serial, number);
    packets(&page).take(keep).for_each(|packet| out.push(packet));
    out.end_page(LAST, place * GRANULE)?;
    out.file.sync_all()
}

// ---------- готовые дорожки ----------

/// Сколько звука в кадре, в отметках Ogg. Чужие кодировщики пишут кадры и не по 20 мс.
fn span(packet: &[u8]) -> u64 {
    let Some(&first) = packet.first() else { return 0 };
    let kind = usize::from(first >> 3);
    let size = match kind {
        0..=11 => [480, 960, 1920, 2880][kind & 3],
        12..=15 => [480, 960][kind & 1],
        _ => [120, 240, 480, 960][kind & 3],
    };
    size * match first & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => u64::from(packet.get(1).copied().unwrap_or(0) & 63),
    }
}

/// Готовая дорожка по кадрам, без декодирования.
struct Source {
    packets: PacketReader<BufReader<File>>,
    serial: u32,
    head: Vec<u8>,
    pre_skip: u64,
    /// Отметка конца звука.
    end: u64,
}

impl Source {
    fn open(path: &Path) -> io::Result<Self> {
        let bad = |text: String| io::Error::new(io::ErrorKind::InvalidData, text);
        let end = Contents::read(path)?.pages.last().map_or(0, |p| p.end * GRANULE);
        let mut packets = PacketReader::new(BufReader::new(File::open(path)?));
        let mut next = || packets.read_packet().map_err(|e| bad(e.to_string()));
        let first = next()?.filter(|p| p.data.starts_with(b"OpusHead") && p.data.len() >= 19);
        let first = first.ok_or_else(|| bad("это не дорожка Opus".into()))?;
        next()?;
        let pre_skip = u64::from(u16::from_le_bytes([first.data[10], first.data[11]]));
        Ok(Self { packets, serial: first.stream_serial(), head: first.data, pre_skip, end })
    }

    /// Следующий кадр. Оборванный хвост — тоже конец.
    fn next(&mut self) -> Option<Vec<u8>> {
        self.packets.read_packet().ok().flatten().map(|p| p.data)
    }

    /// Тот же заголовок с другим разгоном.
    fn head(&self, pre_skip: u64) -> Vec<u8> {
        let mut head = self.head.clone();
        head[10..12].copy_from_slice(&(pre_skip as u16).to_le_bytes());
        head
    }
}

/// Дорожка из готовых кадров.
struct Copied {
    out: Pages,
    /// Сколько звука записано и сколько из него на законченных страницах, в отметках Ogg.
    done: u64,
    paged: u64,
}

impl Copied {
    fn create(path: &Path, serial: u32, head: &[u8]) -> io::Result<Self> {
        Ok(Self { out: begin(path, serial, head)?, done: 0, paged: 0 })
    }

    fn push(&mut self, packet: &[u8]) -> io::Result<()> {
        let parts = packet.len() / 255 + 1;
        if parts > 255 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "кадр дорожки слишком длинный"));
        }
        // страница закрывается перед новым кадром, поэтому последняя никогда не пуста
        if self.done - self.paged >= 48_000 || self.out.sizes.len() + parts > 255 {
            self.out.end_page(0, self.done)?;
            self.paged = self.done;
        }
        self.out.push(packet);
        self.done += span(packet);
        Ok(())
    }

    /// Закрывает дорожку на отметке `end`.
    fn finish(mut self, end: u64) -> io::Result<()> {
        self.out.end_page(LAST, end.min(self.done))?;
        self.out.file.sync_all()
    }
}

/// Делит готовую дорожку на отсчёте `at`. Сжатый звук переносится как есть. Возвращает длины частей
/// в отсчётах. Если до `at` дорожка не дошла, второго файла не будет.
pub fn split(from: &Path, [first, second]: [&Path; 2], at: u64) -> io::Result<[u64; 2]> {
    let mut source = Source::open(from)?;
    let place = (at * GRANULE + source.pre_skip).min(source.end);
    let warm = place.saturating_sub(WARM_UP * FRAME as u64 * GRANULE);
    let mut before = Copied::create(first, source.serial, &source.head)?;
    let mut after: Option<(Copied, u64)> = None;
    let mut now = 0;
    while let Some(packet) = source.next() {
        let next = now + span(&packet);
        if now < place {
            before.push(&packet)?;
        }
        if next > warm && place < source.end {
            if after.is_none() {
                after = Some((Copied::create(second, source.serial, &source.head(place - now))?, now));
            }
            after.as_mut().expect("только что создана").0.push(&packet)?;
        }
        now = next;
    }
    before.finish(place)?;
    let rest = source.end - place;
    if let Some((after, from)) = after {
        after.finish(source.end - from)?;
    }
    Ok([place.saturating_sub(source.pre_skip) / GRANULE, rest / GRANULE])
}

/// Соединяет две готовые дорожки: вторая начинается на отсчёте `at` первой или сразу за её концом,
/// если тот позже. Перерыв и дорожку, которой нет, заменяет тишина. Возвращает настоящее начало
/// второй и общую длину. Место второй подгоняется к границе кадра, это до 10 мс.
pub fn join(to: &Path, first: Option<&Path>, second: Option<&Path>, at: u64) -> io::Result<(u64, u64)> {
    let mut enc = Encoder::new(NORMAL)?;
    let mut silence = Vec::new();
    // тишина сжимается одинаково, когда кодировщик в неё вошёл
    for _ in 0..WARM_UP {
        silence = enc.encode(&[0; FRAME])?;
    }
    let frame = FRAME as u64 * GRANULE;
    let mut first = first.map(Source::open).transpose()?;
    let own = u64::from(enc.lookahead()) * GRANULE;
    let (serial, head, pre_skip) =
        first.as_ref().map_or_else(|| (1, head(own as u16), own), |s| (s.serial, s.head.clone(), s.pre_skip));
    let mut out = Copied::create(to, serial, &head)?;
    let (mut end, mut tail) = (0, VecDeque::new());
    if let Some(source) = &mut first {
        while let Some(packet) = source.next() {
            out.push(&packet)?;
            tail.push_back(packet);
            if tail.len() > WARM_UP as usize + 2 {
                tail.pop_front();
            }
        }
        end = source.end;
    }
    let Some(mut source) = second.map(Source::open).transpose()? else {
        out.finish(end)?;
        let length = end.saturating_sub(pre_skip) / GRANULE;
        return Ok((at.max(length), length));
    };
    // где должен начаться первый кадр второй дорожки, если считать от конца первой
    let ahead = (at * GRANULE + pre_skip) as i64 - source.pre_skip as i64 - out.done as i64;
    let start: Vec<Vec<u8>> = std::iter::from_fn(|| source.next()).take(tail.len()).collect();
    let mut lengths = (1..=start.len()).rev();
    // разделённая дорожка: у частей общие кадры, и второй раз они не нужны
    let common = lengths.find(|&n| {
        let near = (ahead + n as i64 * frame as i64).unsigned_abs() <= frame / 2;
        near && tail.iter().skip(tail.len() - n).eq(&start[..n])
    });
    let (mut dropped, mut extra) = (0, 0);
    if let Some(n) = common {
        dropped = start[..n].iter().map(|p| span(p)).sum();
    } else {
        let frames = (ahead as f64 / frame as f64).round() as i64;
        for _ in 0..frames {
            out.push(&silence)?;
        }
        // разгон второй дорожки поверх настоящего звука первой не нужен
        extra = (frames.min(0).unsigned_abs() * frame).min(source.pre_skip);
    }
    let joint = out.done;
    for packet in start.iter().skip(common.unwrap_or(0)) {
        if dropped + span(packet) <= extra {
            dropped += span(packet);
        } else {
            extra = 0;
            out.push(packet)?;
        }
    }
    while let Some(packet) = source.next() {
        out.push(&packet)?;
    }
    let shift = (joint + source.pre_skip).saturating_sub(dropped + pre_skip);
    let end = joint + source.end - dropped;
    out.finish(end)?;
    Ok((shift / GRANULE, end.saturating_sub(pre_skip) / GRANULE))
}

/// Страница дорожки: где лежит, чем кончается и сколько в ней сжатого звука.
#[derive(Clone, Copy, Debug)]
struct Page {
    at: u64,
    /// Конец страницы в отсчётах дорожки вместе с разгоном кодировщика.
    end: u64,
    bytes: u32,
}

/// Оглавление дорожки. Читаются только заголовки страниц, час записи — это 3600 мелких чтений.
#[derive(Clone, Debug)]
pub struct Contents {
    pages: Vec<Page>,
    pre_skip: u64,
}

impl Contents {
    pub fn read(path: &Path) -> io::Result<Self> {
        let mut file = BufReader::with_capacity(64 * 1024, File::open(path)?);
        let (mut pages, mut pre_skip, mut at, mut n, mut torn) = (Vec::new(), 0, 0, 0, 0);
        loop {
            let mut head = [0u8; 27];
            if file.read_exact(&mut head).is_err() || &head[..4] != b"OggS" {
                break;
            }
            let mut sizes = vec![0u8; usize::from(head[26])];
            file.read_exact(&mut sizes)?;
            let body: u32 = sizes.iter().map(|&s| u32::from(s)).sum();
            if n == 0 {
                let mut first = [0u8; 12];
                file.read_exact(&mut first)?;
                if !first.starts_with(b"OpusHead") {
                    break;
                }
                pre_skip = u64::from(u16::from_le_bytes([first[10], first[11]])) / GRANULE;
                file.seek_relative(i64::from(body) - 12)?;
            } else {
                file.seek_relative(i64::from(body))?;
            }
            let granule = u64::from_le_bytes(head[6..14].try_into().expect("8 байт"));
            // первые две страницы — заголовки. Отметка назад или слишком далеко вперёд испорчена:
            // по ней не найти место, остальные страницы читаются
            let (end, before) = (granule / GRANULE, pages.last().map_or(0, |p: &Page| p.end));
            torn += 1;
            if n >= 2 && granule != u64::MAX && (before..=before + torn * LONGEST_PAGE).contains(&end) {
                pages.push(Page { at, end, bytes: body });
                torn = 0;
            }
            at += 27 + sizes.len() as u64 + u64::from(body);
            n += 1;
        }
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "это не дорожка Opus"));
        }
        Ok(Self { pages, pre_skip })
    }

    /// Длина дорожки в отсчётах.
    pub fn samples(&self) -> u64 {
        self.pages.last().map_or(0, |p| p.end.saturating_sub(self.pre_skip))
    }

    /// Насколько дорожка оживлённая в каждой из `n` равных частей, от 0 до 1. Громкость тут не
    /// считается: тишина сжимается сильнее речи, и по размеру страниц это видно без декодирования.
    pub fn outline(&self, n: usize) -> Vec<f32> {
        let total = self.samples().max(1);
        let mut parts = vec![(0f32, 0u32); n];
        let mut from = 0;
        for p in &self.pages {
            let len = p.end.saturating_sub(from).max(1);
            let rate = p.bytes as f32 / len as f32;
            let place = |t: u64| ((t.min(total) * n as u64 / total) as usize).min(n - 1);
            for part in &mut parts[place(from)..=place(p.end.saturating_sub(1))] {
                part.0 += rate;
                part.1 += 1;
            }
            from = p.end;
        }
        let mean: Vec<f32> = parts.iter().map(|(sum, k)| if *k == 0 { 0.0 } else { sum / *k as f32 }).collect();
        let (low, high) = mean.iter().fold((f32::MAX, 0f32), |(a, b), v| (a.min(*v), b.max(*v)));
        // дорожка из одной тишины не должна выглядеть как речь
        let spread = (high - low).max(NORMAL as f32 / 8.0 / RATE as f32 * 0.5);
        mean.iter().map(|v| ((v - low) / spread).clamp(0.0, 1.0)).collect()
    }
}

/// Дорожка для расшифровки: декодируется по мере чтения, целиком в память не попадает.
pub struct TrackReader {
    packets: PacketReader<BufReader<File>>,
    decoder: Decoder,
    /// Декодированное и ещё не отданное. `start` — место его начала на дорожке.
    ready: Vec<f32>,
    start: u64,
    /// Сколько первых отсчётов — разгон кодировщика.
    skip: usize,
    /// Повреждённые кадры, вместо них тишина.
    pub bad: u32,
}

struct Decoder(NonNull<sys::OpusDecoder>);

unsafe impl Send for Decoder {}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { sys::opus_decoder_destroy(self.0.as_ptr()) }
    }
}

impl TrackReader {
    pub fn open(path: &Path) -> io::Result<Self> {
        let bad = |text: &str| io::Error::new(io::ErrorKind::InvalidData, text.to_owned());
        let mut packets = PacketReader::new(BufReader::new(File::open(path)?));
        let head = packets.read_packet().map_err(|e| bad(&e.to_string()))?.ok_or_else(|| bad("дорожка пуста"))?;
        if !head.data.starts_with(b"OpusHead") || head.data.len() < 19 {
            return Err(bad("это не дорожка Opus"));
        }
        let skip = u64::from(u16::from_le_bytes([head.data[10], head.data[11]])) / GRANULE;
        packets.read_packet().map_err(|e| bad(&e.to_string()))?;
        let mut code: c_int = 0;
        let raw = unsafe { sys::opus_decoder_create(RATE as i32, 1, &mut code) };
        let decoder = NonNull::new(raw).filter(|_| code == 0).map(Decoder).ok_or_else(|| opus_error(code))?;
        Ok(Self { packets, decoder, ready: Vec::new(), start: 0, skip: skip as usize, bad: 0 })
    }

    /// Дорожка с места `sample`: всё, что раньше, не декодируется.
    pub fn open_at(path: &Path, contents: &Contents, sample: u64) -> io::Result<Self> {
        let mut track = Self::open(path)?;
        // декодеру нужен разгон, 80 мс достаточно
        let wanted = (sample + contents.pre_skip).saturating_sub(4 * FRAME as u64);
        let n = contents.pages.partition_point(|p| p.end <= wanted);
        if n == 0 || contents.pages.is_empty() {
            return Ok(track);
        }
        let from = contents.pages[n - 1].end;
        let at = contents.pages.get(n).map_or(u64::MAX, |p| p.at);
        track.packets.seek_bytes(SeekFrom::Start(at.min(i64::MAX as u64)))?;
        track.start = from.saturating_sub(contents.pre_skip);
        track.skip = contents.pre_skip.saturating_sub(from) as usize;
        Ok(track)
    }

    /// Сколько файла прочитано, в байтах.
    pub fn position(&mut self) -> u64 {
        self.packets.get_mut().stream_position().unwrap_or(0)
    }

    /// Декодирует следующий кадр. `false` — дорожка кончилась. Оборванный хвост — тоже конец.
    fn more(&mut self) -> bool {
        let Ok(Some(packet)) = self.packets.read_packet() else { return false };
        let mut frame = [0f32; RATE as usize * 120 / 1000];
        let n = unsafe {
            sys::opus_decode_float(
                self.decoder.0.as_ptr(),
                packet.data.as_ptr(),
                packet.data.len() as i32,
                frame.as_mut_ptr(),
                frame.len() as c_int,
                0,
            )
        };
        let n = if n < 0 {
            self.bad += 1;
            FRAME
        } else {
            n as usize
        };
        let cut = self.skip.min(n);
        self.skip -= cut;
        self.ready.extend_from_slice(&frame[cut..n]);
        true
    }

    /// Отрезок дорожки. Места идут только вперёд: пропущенное уже не вернуть. За концом дорожки пусто.
    pub fn read(&mut self, range: std::ops::Range<u64>, out: &mut Vec<f32>) {
        loop {
            let drop = range.start.saturating_sub(self.start).min(self.ready.len() as u64);
            self.ready.drain(..drop as usize);
            self.start += drop;
            if self.start + self.ready.len() as u64 >= range.end || !self.more() {
                break;
            }
        }
        let n = range.end.saturating_sub(self.start.max(range.start)).min(self.ready.len() as u64) as usize;
        out.extend_from_slice(&self.ready[..n]);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Recovered {
    pub duration_ms: u64,
    /// Файл был оборван: лишний хвост отрезан.
    pub cut_bytes: u64,
    pub closed: bool,
}

/// Проверяет дорожку и отрезает недописанный хвост. Целые страницы не трогает.
pub fn recover(path: &Path) -> io::Result<Recovered> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let len = file.metadata()?.len();
    let (mut good, mut granule, mut pre_skip, mut closed) = (0u64, 0u64, 0u64, false);
    let mut page = Vec::new();
    while let Some((flags, position)) = read_page(&mut file, &mut page)? {
        if good == 0 {
            let body = 27 + usize::from(page[26]);
            if page.get(body..body + 8) != Some(b"OpusHead") {
                break;
            }
            pre_skip = u64::from(u16::from_le_bytes([page[body + 10], page[body + 11]]));
        }
        good += page.len() as u64;
        if position != u64::MAX {
            granule = position;
        }
        closed = flags & 4 != 0;
    }
    if good == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "нет ни одной целой страницы Ogg Opus"));
    }
    if good < len {
        file.set_len(good)?;
        file.sync_all()?;
    }
    Ok(Recovered { duration_ms: granule.saturating_sub(pre_skip) / 48, cut_bytes: len - good, closed })
}

/// Читает страницу с текущего места. `None` — конец или повреждение.
fn read_page(file: &mut File, page: &mut Vec<u8>) -> io::Result<Option<(u8, u64)>> {
    let start = file.stream_position()?;
    page.clear();
    Read::take(&mut *file, 27).read_to_end(page)?;
    if page.len() < 27 || &page[..4] != b"OggS" {
        return Ok(None);
    }
    let segments = u64::from(page[26]);
    Read::take(&mut *file, segments).read_to_end(page)?;
    let body: u64 = page[27..].iter().map(|&n| u64::from(n)).sum();
    Read::take(&mut *file, body).read_to_end(page)?;
    if page.len() as u64 != 27 + segments + body {
        return Ok(None);
    }
    let stored = u32::from_le_bytes(page[22..26].try_into().expect("4 байта"));
    page[22..26].fill(0);
    let actual = crc(page);
    page[22..26].copy_from_slice(&stored.to_le_bytes());
    if stored != actual {
        file.seek(SeekFrom::Start(start))?;
        return Ok(None);
    }
    Ok(Some((page[5], u64::from_le_bytes(page[6..14].try_into().expect("8 байт")))))
}

fn crc(data: &[u8]) -> u32 {
    static TABLE: [u32; 256] = {
        let mut table = [0u32; 256];
        let mut i = 0;
        while i < 256 {
            let mut r = (i as u32) << 24;
            let mut bit = 0;
            while bit < 8 {
                r = if r & 0x8000_0000 != 0 { (r << 1) ^ 0x04c1_1db7 } else { r << 1 };
                bit += 1;
            }
            table[i] = r;
            i += 1;
        }
        table
    };
    data.iter().fold(0, |r, &b| (r << 8) ^ TABLE[usize::from((r >> 24) as u8 ^ b)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("reco-{}-{name}.opus", std::process::id()));
        let _ = std::fs::remove_file(&path);
        path
    }

    fn tone(samples: usize) -> Vec<i16> {
        (0..samples).map(|i| ((i as f32 * 0.17).sin() * 6000.0) as i16).collect()
    }

    #[test]
    fn длина_совпадает_до_отсчёта() {
        for samples in [1, 319, 320, 321, 16_000, 40_123] {
            let path = temp(&format!("len{samples}"));
            let mut w = TrackWriter::create(&path, 1, NORMAL).unwrap();
            for part in tone(samples).chunks(777) {
                w.write(part).unwrap();
            }
            assert_eq!(w.finish().unwrap(), samples as u64);
            let r = recover(&path).unwrap();
            assert_eq!(r, Recovered { duration_ms: samples as u64 / 16, cut_bytes: 0, closed: true });
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn читается_по_частям_и_с_верным_временем() {
        let path = temp("read");
        // секунда тишины, секунда тона, секунда тишины
        let mut sound = vec![0i16; 48_000];
        sound[16_000..32_000].copy_from_slice(&tone(16_000));
        let mut w = TrackWriter::create(&path, 1, NORMAL).unwrap();
        w.write(&sound).unwrap();
        w.finish().unwrap();
        let mut r = TrackReader::open(&path).unwrap();
        let mut whole = Vec::new();
        for start in (0..64_000).step_by(5_000) {
            r.read(start..start + 5_000, &mut whole);
        }
        assert!(whole.len() >= 48_000 && whole.len() < 48_700, "{}", whole.len());
        let loud = |v: &[f32]| (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt();
        assert!(loud(&whole[..15_800]) < 0.005 && loud(&whole[16_200..31_800]) > 0.1 && loud(&whole[32_300..]) < 0.005);
        let mut r = TrackReader::open(&path).unwrap();
        let mut part = Vec::new();
        r.read(20_000..20_100, &mut part);
        assert_eq!(part, whole[20_000..20_100], "с пропуском начала — то же самое");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn перемотка_и_оглавление() {
        let path = temp("seek");
        // десять секунд: на каждой своя громкость, а седьмая молчит
        let mut sound = tone(160_000);
        for (i, s) in sound.iter_mut().enumerate() {
            *s = if i / 16_000 == 7 { 0 } else { (i32::from(*s) * (i / 16_000 + 1) as i32 / 10) as i16 };
        }
        let mut w = TrackWriter::create(&path, 1, HIGH).unwrap();
        w.write(&sound).unwrap();
        w.finish().unwrap();
        let contents = Contents::read(&path).unwrap();
        assert_eq!(contents.samples(), 160_000);
        let mut whole = Vec::new();
        TrackReader::open(&path).unwrap().read(0..160_000, &mut whole);
        for at in [0u64, 500, 15_990, 16_000, 63_000, 149_000, 159_000] {
            let mut part = Vec::new();
            let mut track = TrackReader::open_at(&path, &contents, at).unwrap();
            track.read(at..at + 900, &mut part);
            assert_eq!(part.len(), 900, "с места {at}");
            let far = part.iter().zip(&whole[at as usize..]).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
            assert!(far < 0.05, "с места {at} расхождение {far}");
        }
        let mut past = Vec::new();
        TrackReader::open_at(&path, &contents, 170_000).unwrap().read(170_000..170_100, &mut past);
        assert!(past.is_empty());
        let outline = contents.outline(10);
        assert!(outline[7] < 0.35 && outline[9] > 0.5, "{outline:?}");
        std::fs::remove_file(path).unwrap();
    }

    fn decoded(path: &Path) -> Vec<f32> {
        let mut out = Vec::new();
        TrackReader::open(path).unwrap().read(0..u64::MAX, &mut out);
        out.truncate(Contents::read(path).unwrap().samples() as usize);
        out
    }

    #[test]
    fn деление_не_теряет_и_не_сдвигает_звук() {
        // тон с меняющейся громкостью: сдвиг даже на отсчёт заметен
        let sound: Vec<i16> = tone(16_000 * 7 + 123)
            .iter()
            .enumerate()
            .map(|(i, s)| (f64::from(*s) * (0.3 + 0.6 * (i as f64 / 9_000.0).sin().abs())) as i16)
            .collect();
        let whole = temp("whole");
        let mut w = TrackWriter::create(&whole, 1, NORMAL).unwrap();
        w.write(&sound).unwrap();
        w.finish().unwrap();
        let whole_pcm = decoded(&whole);
        // конец первой и начало второй: посреди страницы, на границе, почти в самом начале, в конце
        for (n, (end, start)) in
            [(48_000u64, 48_000u64), (40_111, 55_537), (100, 200), (16_000 * 5, 16_000 * 6 - 1), (0, 0)]
                .iter()
                .enumerate()
        {
            let (a, b) = (temp(&format!("a{n}")), temp(&format!("b{n}")));
            let mut w = TrackWriter::create(&a, 1, NORMAL).unwrap();
            let (first, second) = sound.split_at(16_000 * 6 + 50);
            first.chunks(1_600).for_each(|part| w.write(part).unwrap());
            let fork = w.fork(&b, *start).unwrap();
            w.switch(fork, *end).unwrap();
            second.chunks(1_600).for_each(|part| w.write(part).unwrap());
            assert_eq!(w.finish().unwrap(), sound.len() as u64 - start);
            for path in [&a, &b] {
                let r = recover(path).unwrap();
                assert!(r.closed && r.cut_bytes == 0, "{n}: {r:?}");
            }
            let (left, right) = (decoded(&a), decoded(&b));
            assert_eq!((left.len() as u64, right.len()), (*end, sound.len() - *start as usize), "{n}");
            let far = |part: &[f32], from: usize| {
                part.iter().zip(&whole_pcm[from..]).map(|(x, y)| (x - y).abs()).fold(0f32, f32::max)
            };
            assert_eq!(far(&left, 0), 0.0, "{n}: первая дорожка отличается");
            assert!(far(&right, *start as usize) < 0.01, "{n}: вторая отличается на {}", far(&right, *start as usize));
            std::fs::remove_file(a).unwrap();
            std::fs::remove_file(b).unwrap();
        }
        std::fs::remove_file(whole).unwrap();
    }

    #[test]
    fn делится_много_раз_и_не_раньше_записанного() {
        let sound = tone(16_000 * 9);
        let mut paths = vec![temp("chain0")];
        let mut w = TrackWriter::create(&paths[0], 2, HIGH).unwrap();
        for (n, part) in sound.chunks(16_000 * 3).enumerate() {
            w.write(part).unwrap();
            if n < 2 {
                paths.push(temp(&format!("chain{}", n + 1)));
                assert!(w.fork(&temp("future"), 16_000 * 4 + 1).is_err(), "вперёд делить нечего");
                let fork = w.fork(&paths[n + 1], 16_000 * 2).unwrap();
                w.switch(fork, 16_000 * 2).unwrap();
            }
        }
        // после каждого деления секунда переходит в следующий файл
        assert_eq!(w.finish().unwrap(), 16_000 * 5);
        let lengths: Vec<u64> = paths.iter().map(|p| recover(p).unwrap().duration_ms).collect();
        assert_eq!(lengths, [2_000, 2_000, 5_000]);
        paths.iter().for_each(|p| std::fs::remove_file(p).unwrap());
    }

    /// Дорожка целиком и её длина по оглавлению.
    fn heard(path: &Path) -> (Vec<f32>, u64) {
        let (mut out, n) = (Vec::new(), Contents::read(path).unwrap().samples());
        TrackReader::open(path).unwrap().read(0..n, &mut out);
        assert_eq!(out.len() as u64, n);
        (out, n)
    }

    fn apart(a: &[f32], b: &[f32]) -> f32 {
        a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max)
    }

    #[test]
    fn готовая_дорожка_делится_и_соединяется_обратно() {
        let [whole, one, two, back] = ["cut-whole", "cut-one", "cut-two", "cut-back"].map(temp);
        // высота меняется, поэтому сдвиг был бы заметен
        let sound: Vec<i16> =
            (0..100_123).map(|i| ((i as f32 * (0.05 + i as f32 * 1e-6)).sin() * 9_000.0) as i16).collect();
        let mut w = TrackWriter::create(&whole, 7, NORMAL).unwrap();
        w.write(&sound).unwrap();
        w.finish().unwrap();
        let (all, length) = heard(&whole);
        for at in [1u64, 320, 5_000, 47_777, 99_900, 100_100] {
            assert_eq!(split(&whole, [&one, &two], at).unwrap(), [at, length - at], "место {at}");
            let ((a, _), (b, n)) = (heard(&one), heard(&two));
            assert_eq!((a.len() as u64, n), (at, length - at));
            assert!(apart(&a, &all) < 1e-6, "начало то же самое, место {at}");
            assert!(apart(&b, &all[at as usize..]) < 0.03, "место {at}: {}", apart(&b, &all[at as usize..]));
            // кадры на стыке не повторяются и не пропадают
            assert_eq!(join(&back, Some(&one), Some(&two), at).unwrap(), (at, length));
            assert!(apart(&heard(&back).0, &all) < 1e-6, "вместе — та же дорожка, место {at}");
            [&one, &two, &back].iter().for_each(|p| std::fs::remove_file(p).unwrap());
        }
        // дорожка кончилась раньше места деления
        assert_eq!(split(&whole, [&one, &two], length + 5).unwrap(), [length, 0]);
        assert!(!two.exists());
        [&whole, &one].iter().for_each(|p| std::fs::remove_file(p).unwrap());
    }

    #[test]
    fn перерыв_и_недостающую_дорожку_заменяет_тишина() {
        let [one, two, back] = ["gap-one", "gap-two", "gap-back"].map(temp);
        for (path, n) in [(&one, 32_000), (&two, 24_000)] {
            let mut w = TrackWriter::create(path, 1, NORMAL).unwrap();
            w.write(&tone(n)).unwrap();
            w.finish().unwrap();
        }
        let loud = |v: &[f32]| (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt();
        // три секунды перерыва
        let (shift, length) = join(&back, Some(&one), Some(&two), 80_000).unwrap();
        assert!(shift.abs_diff(80_000) <= 160 && length == shift + 24_000, "{shift} {length}");
        let (all, n) = heard(&back);
        assert_eq!(n, length);
        let s = shift as usize;
        assert!(loud(&all[1_000..31_900]) > 0.1 && loud(&all[s + 100..s + 23_900]) > 0.1);
        assert!(loud(&all[33_000..s - 200]) < 0.002, "в перерыве {}", loud(&all[33_000..s - 200]));
        std::fs::remove_file(&back).unwrap();
        // часы перевели назад: вторая всё равно начинается после первой
        let (shift, length) = join(&back, Some(&one), Some(&two), 8_000).unwrap();
        assert!(shift.abs_diff(32_000) <= 320 && length == shift + 24_000, "{shift} {length}");
        std::fs::remove_file(&back).unwrap();
        // первой дорожки нет, потом нет второй
        let (shift, length) = join(&back, None, Some(&two), 48_000).unwrap();
        let (all, _) = heard(&back);
        assert!(shift.abs_diff(48_000) <= 160 && length == shift + 24_000 && loud(&all[..47_000]) < 0.002);
        std::fs::remove_file(&back).unwrap();
        assert_eq!(join(&back, Some(&one), None, 48_000).unwrap(), (48_000, 32_000));
        [&one, &two, &back].iter().for_each(|p| std::fs::remove_file(p).unwrap());
    }

    #[test]
    fn обрыв_теряет_не_больше_секунды() {
        let path = temp("cut");
        let mut w = TrackWriter::create(&path, 1, NORMAL).unwrap();
        w.write(&tone(16_000 * 10 + 5_000)).unwrap();
        drop(w); // процесс убит: finish не вызван
        let r = recover(&path).unwrap();
        assert!(!r.closed && (9_900..=10_300).contains(&r.duration_ms), "{r:?}");

        // питание пропало посреди страницы, хвост файла — нули
        let len = std::fs::metadata(&path).unwrap().len();
        let mut f = OpenOptions::new().write(true).open(&path).unwrap();
        f.set_len(len - 200).unwrap();
        f.seek(SeekFrom::End(0)).unwrap();
        f.write_all(&[0; 4096]).unwrap();
        drop(f);
        let r = recover(&path).unwrap();
        assert!(r.cut_bytes >= 4096 && (8_900..=9_300).contains(&r.duration_ms), "{r:?}");
        assert_eq!(recover(&path).unwrap().cut_bytes, 0, "повторная проверка ничего не меняет");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn чужой_файл_не_трогаем() {
        let path = temp("alien");
        std::fs::write(&path, b"not an ogg file at all, just text").unwrap();
        assert!(recover(&path).is_err());
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 33);
        std::fs::remove_file(path).unwrap();
    }
}
