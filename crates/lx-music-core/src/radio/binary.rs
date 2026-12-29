//! Versioned, checksummed catalog with on-disk IDs/postings and independent zlib blocks.
use super::catalog::inferred_entries;
use super::models::{RadioCatalogEntry, RadioCategory, RadioStation};
use anyhow::{ensure, Context};
use flate2::{read::ZlibDecoder, write::ZlibEncoder, Compression};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

const MAGIC: &[u8; 8] = b"LXRADIO1";
pub(crate) const BLOCK_BYTES: usize = 64 * 1024;
const MAX_STATIONS: u32 = 1_000_000;
const MAX_METADATA: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, Default)]
pub struct Record {
    pub station: RadioStation,
    pub curated: Vec<RadioCatalogEntry>,
    pub user_curated: bool,
}

impl Record {
    pub fn entries(&self) -> Vec<RadioCatalogEntry> {
        let mut entries = self.curated.clone();
        entries.extend(
            inferred_entries(&self.station)
                .into_iter()
                .filter(|entry| !self.curated.iter().any(|c| c.category == entry.category)),
        );
        entries
    }
}

pub(crate) fn category_byte(category: RadioCategory) -> u8 {
    RadioCategory::ALL
        .iter()
        .position(|c| *c == category)
        .unwrap() as u8
}

fn category(value: u8) -> anyhow::Result<RadioCategory> {
    RadioCategory::ALL
        .get(value as usize)
        .copied()
        .context("无效的电台分类")
}

pub(crate) fn put_u32(out: &mut Vec<u8>, n: u32) {
    out.extend(n.to_le_bytes());
}
pub(crate) fn put_u64(out: &mut Vec<u8>, n: u64) {
    out.extend(n.to_le_bytes());
}
pub(crate) fn put_str(out: &mut Vec<u8>, s: &str) -> anyhow::Result<()> {
    ensure!(s.len() <= u16::MAX as usize, "电台字段超过 65535 字节");
    out.extend((s.len() as u16).to_le_bytes());
    out.extend(s.as_bytes());
    Ok(())
}

pub(crate) struct Decoder<'a>(pub &'a [u8]);
impl<'a> Decoder<'a> {
    pub fn take(&mut self, n: usize) -> anyhow::Result<&'a [u8]> {
        ensure!(n <= self.0.len(), "电台二进制数据被截断");
        let (value, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(value)
    }
    pub fn byte(&mut self) -> anyhow::Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub fn u16(&mut self) -> anyhow::Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into()?))
    }
    pub fn u32(&mut self) -> anyhow::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    pub fn u64(&mut self) -> anyhow::Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into()?))
    }
    pub fn string(&mut self) -> anyhow::Result<String> {
        let len = self.u16()? as usize;
        Ok(std::str::from_utf8(self.take(len)?)?.to_owned())
    }
    pub fn end(&self) -> anyhow::Result<()> {
        ensure!(self.0.is_empty(), "电台数据存在多余字节");
        Ok(())
    }
}

fn put_id(out: &mut Vec<u8>, id: &str) -> anyhow::Result<()> {
    if let Ok(uuid) = uuid::Uuid::parse_str(id) {
        if uuid.to_string() == id {
            out.push(0);
            out.extend(uuid.as_bytes());
            return Ok(());
        }
    }
    out.push(1);
    put_str(out, id)
}

fn read_id(input: &mut Decoder<'_>) -> anyhow::Result<String> {
    match input.byte()? {
        0 => Ok(uuid::Uuid::from_slice(input.take(16)?)?.to_string()),
        1 => input.string(),
        2 => Ok(String::new()), // Catalog UUID lives only in the on-disk ID table.
        _ => anyhow::bail!("无效的电台 ID 编码"),
    }
}

pub(crate) fn encode_summary(station: &RadioStation) -> anyhow::Result<Vec<u8>> {
    let mut out = Vec::new();
    put_id(&mut out, &station.uuid)?;
    for value in [
        &station.name,
        &station.country,
        &station.country_code,
        &station.state,
        &station.province,
        &station.language,
        &station.codec,
        &station.tags,
        &station.favicon,
    ] {
        put_str(&mut out, value)?;
    }
    put_u32(&mut out, station.bitrate);
    put_u64(&mut out, station.click_count);
    out.push(u8::from(station.is_domestic) | (u8::from(station.is_custom) << 1));
    Ok(out)
}

pub(crate) fn decode_summary(input: &mut Decoder<'_>) -> anyhow::Result<RadioStation> {
    let uuid = read_id(input)?;
    let name = input.string()?;
    let country = input.string()?;
    let country_code = input.string()?;
    let state = input.string()?;
    let province = input.string()?;
    let language = input.string()?;
    let codec = input.string()?;
    let tags = input.string()?;
    let favicon = input.string()?;
    let bitrate = input.u32()?;
    let click_count = input.u64()?;
    let flags = input.byte()?;
    ensure!(flags <= 3, "无效的电台标志");
    Ok(RadioStation {
        uuid,
        name,
        country,
        country_code,
        state,
        province,
        language,
        codec,
        tags,
        favicon,
        bitrate,
        click_count,
        is_domestic: flags & 1 != 0,
        is_custom: flags & 2 != 0,
        ..Default::default()
    })
}

pub(crate) fn encode_details(record: &Record) -> anyhow::Result<Vec<u8>> {
    let mut out = Vec::new();
    put_str(&mut out, &record.station.url)?;
    // Equal original/resolved URLs occur frequently; retain equality explicitly.
    let same = record.station.url == record.station.url_resolved;
    out.push(u8::from(same));
    if !same {
        put_str(&mut out, &record.station.url_resolved)?;
    }
    ensure!(
        record.station.alternate_urls.len() <= 32,
        "备用线路超过 32 条"
    );
    out.push(record.station.alternate_urls.len() as u8);
    for url in &record.station.alternate_urls {
        put_str(&mut out, url)?;
    }
    out.push(u8::from(record.user_curated));
    ensure!(record.curated.len() <= 1024, "单台目录关系过多");
    put_u32(&mut out, record.curated.len() as u32);
    for entry in &record.curated {
        validate_entry(entry)?;
        out.push(category_byte(entry.category));
        put_str(&mut out, &entry.group)?;
        put_u32(&mut out, entry.position);
    }
    Ok(out)
}

pub(crate) fn decode_details(
    input: &mut Decoder<'_>,
    station: &mut RadioStation,
) -> anyhow::Result<(Vec<RadioCatalogEntry>, bool)> {
    station.url = input.string()?;
    station.url_resolved = match input.byte()? {
        0 => input.string()?,
        1 => station.url.clone(),
        _ => anyhow::bail!("无效的地址编码"),
    };
    let alternates = input.byte()?;
    ensure!(alternates <= 32, "备用线路超过 32 条");
    for _ in 0..alternates {
        station.alternate_urls.push(input.string()?);
    }
    let user_curated = input.byte()?;
    ensure!(user_curated <= 1, "无效的目录来源标志");
    let count = input.u32()?;
    ensure!(count <= 1024, "单台目录关系过多");
    let mut entries = Vec::new();
    for _ in 0..count {
        let entry = RadioCatalogEntry {
            category: category(input.byte()?)?,
            group: input.string()?,
            position: input.u32()?,
        };
        validate_entry(&entry)?;
        entries.push(entry);
    }
    Ok((entries, user_curated != 0))
}

pub(crate) fn validate_entry(entry: &RadioCatalogEntry) -> anyhow::Result<()> {
    ensure!(
        entry.category.is_catalog(),
        "收藏和最近播放不能作为静态目录写入"
    );
    ensure!(
        entry.category.has_groups() != entry.group.trim().is_empty(),
        "分组分类必须指定分组；推荐电台不使用分组"
    );
    Ok(())
}

pub(crate) fn compress(raw: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(raw)?;
    Ok(encoder.finish()?)
}

pub(crate) fn decompress(packed: &[u8], expected: usize, limit: usize) -> anyhow::Result<Vec<u8>> {
    ensure!(expected <= limit, "电台块超出解压限制");
    let mut decoder = ZlibDecoder::new(packed);
    let mut out = Vec::with_capacity(expected);
    decoder
        .by_ref()
        .take(expected as u64 + 1)
        .read_to_end(&mut out)?;
    ensure!(
        out.len() == expected && decoder.total_in() == packed.len() as u64,
        "电台块长度或压缩流无效"
    );
    Ok(out)
}

#[derive(Clone)]
pub(crate) struct Group {
    pub category: RadioCategory,
    pub name: String,
    pub count: u32,
    offset: u64,
}

#[derive(Clone, Copy)]
struct Chunk {
    offset: u64,
    packed: u32,
    raw: u32,
}
#[derive(Clone)]
struct Block {
    start: u32,
    count: u32,
    summary: Chunk,
    details: Chunk,
}
const BLOCK_CACHE_SLOTS: usize = 4;

struct Reader {
    file: File,
    // Summary and detail chunks for adjacent records are different blocks.
    // Keep a tiny MRU rather than evicting the previous chunk on every
    // `Catalog::record` call.
    cache: VecDeque<(u64, Vec<u8>)>,
    index_pages: VecDeque<(usize, Vec<u8>)>,
}

#[cfg(test)]
thread_local! { pub(super) static CATALOG_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

impl Reader {
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
        #[cfg(test)]
        CATALOG_READS.set(CATALOG_READS.get() + 1);
        self.file.seek(SeekFrom::Start(offset))?;
        self.file.read_exact(buf)
    }
}

pub struct Catalog {
    reader: Mutex<Reader>,
    pub count: u32,
    width: u32,
    ids_offset: u64,
    domestic: once_cell::sync::OnceCell<usize>,
    pub(crate) groups: Vec<Group>,
    blocks: Vec<Block>,
    pub meta: BTreeMap<String, String>,
}

fn id_key(id: &str) -> [u8; 16] {
    if let Ok(uuid) = uuid::Uuid::parse_str(id) {
        if uuid.to_string() == id {
            return *uuid.as_bytes();
        }
    }
    Sha256::digest(id.as_bytes())[..16].try_into().unwrap()
}

impl Catalog {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        ensure!(
            (64..=2 * 1024 * 1024 * 1024).contains(&len),
            "电台目录长度无效"
        );
        let mut hash = Sha256::new();
        let mut remaining = len - 32;
        let mut buffer = [0u8; 8192];
        while remaining > 0 {
            let n = remaining.min(buffer.len() as u64) as usize;
            file.read_exact(&mut buffer[..n])?;
            hash.update(&buffer[..n]);
            remaining -= n as u64;
        }
        let mut digest = [0; 32];
        file.read_exact(&mut digest)?;
        ensure!(hash.finalize().as_slice() == digest, "电台目录校验失败");
        file.rewind()?;
        let mut header = [0; 32];
        file.read_exact(&mut header)?;
        let mut input = Decoder(&header);
        ensure!(input.take(8)? == MAGIC, "不支持的电台目录格式");
        let count = input.u32()?;
        let width = input.u32()?;
        let meta_offset = input.u64()?;
        let meta_len = input.u32()? as usize;
        ensure!(input.u32()? == 0, "不支持的电台目录标志");
        ensure!(
            count <= MAX_STATIONS && matches!(width, 2 | 4),
            "电台数量或编号宽度无效"
        );
        ensure!(width == 4 || count <= 65536, "电台编号溢出");
        ensure!(
            meta_len <= MAX_METADATA
                && meta_offset >= 32
                && meta_offset.checked_add(meta_len as u64) == Some(len - 32),
            "电台目录索引越界"
        );
        let mut metadata = vec![0; meta_len];
        file.seek(SeekFrom::Start(meta_offset))?;
        file.read_exact(&mut metadata)?;
        let mut input = Decoder(&metadata);
        let ids_offset = input.u64()?;
        ensure!(
            ids_offset >= 32
                && ids_offset.checked_add(u64::from(count) * u64::from(16 + width))
                    == Some(meta_offset),
            "电台 ID 索引越界"
        );
        let block_count = input.u32()?;
        ensure!(block_count <= count, "电台分块数量无效");
        let mut blocks = Vec::new();
        let mut next = 0;
        for _ in 0..block_count {
            let start = input.u32()?;
            let n = input.u32()?;
            ensure!(start == next && (1..=64).contains(&n), "电台分块序号无效");
            next = next.checked_add(n).context("电台分块数量溢出")?;
            let mut chunk = || -> anyhow::Result<Chunk> {
                let value = Chunk {
                    offset: input.u64()?,
                    packed: input.u32()?,
                    raw: input.u32()?,
                };
                ensure!(
                    value.raw as usize <= BLOCK_BYTES
                        && value.packed as usize <= BLOCK_BYTES + 1024
                        && value.offset >= 32
                        && value
                            .offset
                            .checked_add(u64::from(value.packed))
                            .is_some_and(|end| end <= ids_offset),
                    "电台数据块越界"
                );
                Ok(value)
            };
            blocks.push(Block {
                start,
                count: n,
                summary: chunk()?,
                details: chunk()?,
            });
        }
        ensure!(next == count, "电台分块数量不符");
        let group_count = input.u32()?;
        ensure!(group_count <= 65536, "电台分组过多");
        let mut groups = Vec::new();
        let mut keys = HashSet::new();
        for _ in 0..group_count {
            let cat = category(input.byte()?)?;
            let name = input.string()?;
            let offset = input.u64()?;
            let n = input.u32()?;
            ensure!(
                cat.is_catalog() && keys.insert((cat, name.clone())) && n <= count,
                "电台分组无效"
            );
            ensure!(
                offset >= 32
                    && offset
                        .checked_add(u64::from(n) * u64::from(width))
                        .is_some_and(|end| end <= ids_offset),
                "电台分组索引越界"
            );
            groups.push(Group {
                category: cat,
                name,
                offset,
                count: n,
            });
        }
        let meta_count = input.u32()?;
        ensure!(meta_count <= 1024, "电台元数据过多");
        let mut meta = BTreeMap::new();
        for _ in 0..meta_count {
            meta.insert(input.string()?, input.string()?);
        }
        input.end()?;
        Ok(Self {
            reader: Mutex::new(Reader {
                file,
                cache: VecDeque::new(),
                index_pages: VecDeque::new(),
            }),
            count,
            width,
            ids_offset,
            domestic: Default::default(),
            groups,
            blocks,
            meta,
        })
    }

    pub(crate) fn ordinals(
        &self,
        group: &Group,
        offset: usize,
        limit: usize,
    ) -> anyhow::Result<Vec<u32>> {
        let n = limit.min((group.count as usize).saturating_sub(offset));
        if n == 0 {
            return Ok(Vec::new());
        }
        let mut raw = vec![0; n * self.width as usize];
        let mut reader = self.reader.lock();
        reader.read_at(
            group.offset + offset as u64 * u64::from(self.width),
            &mut raw,
        )?;
        let mut input = Decoder(&raw);
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            let ordinal = if self.width == 2 {
                u32::from(input.u16()?)
            } else {
                input.u32()?
            };
            ensure!(ordinal < self.count, "电台分组序号越界");
            out.push(ordinal);
        }
        Ok(out)
    }

    // The index contains 16-byte keys followed by aligned 2/4-byte ordinals.
    // Cache pages separately from compressed data, not the entire directory.
    fn read_index(
        &self,
        reader: &mut Reader,
        offset: usize,
        dest: &mut [u8],
    ) -> anyhow::Result<()> {
        const PAGE: usize = 4096;
        let limit = self.count as usize * (16 + self.width as usize);
        let base = offset / PAGE * PAGE;
        let pos = offset - base;
        ensure!(
            offset + dest.len() <= limit && pos + dest.len() <= PAGE,
            "电台 ID 索引越界"
        );
        if let Some(index) = reader
            .index_pages
            .iter()
            .position(|(start, _)| *start == base)
        {
            if index != 0 {
                let page = reader.index_pages.remove(index).expect("known index page");
                reader.index_pages.push_front(page);
            }
        } else {
            let mut bytes = vec![0; PAGE.min(limit - base)];
            reader.read_at(self.ids_offset + base as u64, &mut bytes)?;
            reader.index_pages.push_front((base, bytes));
            reader.index_pages.truncate(4);
        }
        dest.copy_from_slice(&reader.index_pages[0].1[pos..pos + dest.len()]);
        Ok(())
    }

    fn fill_uuid(&self, ordinal: u32, station: &mut RadioStation) -> anyhow::Result<()> {
        if station.uuid.is_empty() {
            let mut id = [0; 16];
            self.read_index(&mut self.reader.lock(), ordinal as usize * 16, &mut id)?;
            station.uuid = uuid::Uuid::from_bytes(id).to_string();
        }
        Ok(())
    }

    pub(crate) fn domestic_count(&self) -> anyhow::Result<usize> {
        self.domestic
            .get_or_try_init(|| {
                if let Some(count) = self.meta.get("domestic_count") {
                    let count = count.parse::<usize>().context("电台地区统计无效")?;
                    ensure!(count <= self.count as usize, "电台地区统计越界");
                    return Ok(count);
                }
                // A legacy generation has no count. Scan summaries once without
                // looking up UUIDs. Group postings can overlap or be overridden.
                let mut total = 0;
                for ordinal in 0..self.count {
                    total +=
                        usize::from(self.with_row(ordinal, false, decode_summary)?.is_domestic);
                }
                Ok(total)
            })
            .copied()
    }

    pub fn find(&self, id: &str) -> anyhow::Result<Option<u32>> {
        let key = id_key(id);
        let mut reader = self.reader.lock();
        let (mut low, mut high) = (0, self.count);
        while low < high {
            let mid = low + (high - low) / 2;
            let mut encoded = [0u8; 4];
            self.read_index(
                &mut reader,
                self.count as usize * 16 + mid as usize * self.width as usize,
                &mut encoded[..self.width as usize],
            )?;
            let ordinal = u32::from_le_bytes(encoded);
            ensure!(ordinal < self.count, "电台 ID 序号越界");
            let mut row = [0; 16];
            self.read_index(&mut reader, ordinal as usize * 16, &mut row)?;
            match row.cmp(&key) {
                std::cmp::Ordering::Less => low = mid + 1,
                std::cmp::Ordering::Greater => high = mid,
                std::cmp::Ordering::Equal => {
                    drop(reader);
                    ensure!(self.summary(ordinal)?.uuid == id, "电台 ID 索引冲突");
                    return Ok(Some(ordinal));
                }
            }
        }
        Ok(None)
    }

    fn with_row<T>(
        &self,
        ordinal: u32,
        details: bool,
        decode: impl FnOnce(&mut Decoder<'_>) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        ensure!(ordinal < self.count, "电台序号越界");
        let index = self.blocks.partition_point(|block| block.start <= ordinal) - 1;
        let block = &self.blocks[index];
        let chunk = if details {
            block.details
        } else {
            block.summary
        };
        let mut reader = self.reader.lock();
        if let Some(position) = reader
            .cache
            .iter()
            .position(|(offset, _)| *offset == chunk.offset)
        {
            if position > 0 {
                let entry = reader
                    .cache
                    .remove(position)
                    .expect("cache position exists");
                reader.cache.push_front(entry);
            }
        } else {
            let mut packed = vec![0; chunk.packed as usize];
            reader.read_at(chunk.offset, &mut packed)?;
            let raw = decompress(&packed, chunk.raw as usize, BLOCK_BYTES)?;
            reader.cache.push_front((chunk.offset, raw));
            reader.cache.truncate(BLOCK_CACHE_SLOTS);
        }
        let mut input = Decoder(&reader.cache.front().expect("chunk cache is populated").1);
        for _ in block.start..ordinal {
            let n = input.u32()? as usize;
            input.take(n)?;
        }
        let n = input.u32()? as usize;
        let mut row = Decoder(input.take(n)?);
        let value = decode(&mut row)?;
        row.end()?;
        Ok(value)
    }

    pub fn summary(&self, ordinal: u32) -> anyhow::Result<RadioStation> {
        let mut station = self.with_row(ordinal, false, decode_summary)?;
        self.fill_uuid(ordinal, &mut station)?;
        Ok(station)
    }

    pub fn record(&self, ordinal: u32) -> anyhow::Result<Record> {
        let mut station = self.summary(ordinal)?;
        let (curated, user_curated) =
            self.with_row(ordinal, true, |input| decode_details(input, &mut station))?;
        Ok(Record {
            station,
            curated,
            user_curated,
        })
    }

    pub fn records(&self) -> impl Iterator<Item = anyhow::Result<Record>> + '_ {
        self.blocks
            .iter()
            .flat_map(|block| match self.decode_block(block) {
                Ok(records) => records.into_iter().map(Ok).collect::<Vec<_>>(),
                Err(error) => vec![Err(error)],
            })
    }

    fn decode_block(&self, block: &Block) -> anyhow::Result<Vec<Record>> {
        let mut reader = self.reader.lock();
        let mut read = |chunk: Chunk| -> anyhow::Result<Vec<u8>> {
            let mut packed = vec![0; chunk.packed as usize];
            reader.read_at(chunk.offset, &mut packed)?;
            decompress(&packed, chunk.raw as usize, BLOCK_BYTES)
        };
        let summaries = read(block.summary)?;
        let details = read(block.details)?;
        drop(reader);
        let mut s = Decoder(&summaries);
        let mut d = Decoder(&details);
        let mut records = Vec::new();
        for ordinal in block.start..block.start + block.count {
            let n = s.u32()? as usize;
            let mut summary = Decoder(s.take(n)?);
            let mut station = decode_summary(&mut summary)?;
            summary.end()?;
            self.fill_uuid(ordinal, &mut station)?;
            let n = d.u32()? as usize;
            let mut detail = Decoder(d.take(n)?);
            let (curated, user_curated) = decode_details(&mut detail, &mut station)?;
            detail.end()?;
            records.push(Record {
                station,
                curated,
                user_curated,
            });
        }
        s.end()?;
        d.end()?;
        Ok(records)
    }

    /// Builder memory contains sort keys/postings, never all URL/detail objects.
    pub fn write(
        path: &Path,
        records: impl IntoIterator<Item = anyhow::Result<Record>>,
        meta: &BTreeMap<String, String>,
    ) -> anyhow::Result<Self> {
        let mut file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)?;
        file.write_all(&[0; 32])?;
        let mut blocks = Vec::new();
        let mut summary = Vec::new();
        let mut details = Vec::new();
        let mut chunk_count = 0;
        let mut count = 0u32;
        let mut domestic = 0u32;
        let mut ids = Vec::new();
        let mut keys = Vec::new();
        let mut postings: BTreeMap<(u8, String), BTreeMap<u32, u64>> = BTreeMap::new();
        for record in records {
            let record = record?;
            ensure!(
                !record.station.uuid.is_empty() && count < MAX_STATIONS,
                "电台 ID 为空或数量超限"
            );
            let mut s = encode_summary(&record.station)?;
            if s[0] == 0 {
                s.drain(..17);
                s.insert(0, 2);
            }
            let d = encode_details(&record)?;
            ensure!(
                s.len() + 4 <= BLOCK_BYTES && d.len() + 4 <= BLOCK_BYTES,
                "单条电台记录超过 64 KiB"
            );
            if chunk_count > 0
                && (chunk_count == 64
                    || summary.len() + s.len() + 4 > BLOCK_BYTES
                    || details.len() + d.len() + 4 > BLOCK_BYTES)
            {
                blocks.push(write_block(
                    &mut file,
                    count - chunk_count,
                    chunk_count,
                    &summary,
                    &details,
                )?);
                summary.clear();
                details.clear();
                chunk_count = 0;
            }
            put_u32(&mut summary, s.len() as u32);
            summary.extend(s);
            put_u32(&mut details, d.len() as u32);
            details.extend(d);
            ids.push((id_key(&record.station.uuid), count));
            keys.push((
                std::cmp::Reverse(record.station.click_count),
                record.station.name.to_lowercase(),
                record.station.uuid.clone(),
            ));
            for entry in record.entries() {
                let position = if record.curated.iter().any(|c| c.category == entry.category) {
                    u64::from(entry.position)
                } else {
                    u64::MAX
                };
                for group in [entry.group.as_str(), ""] {
                    postings
                        .entry((category_byte(entry.category), group.into()))
                        .or_default()
                        .entry(count)
                        .and_modify(|old| *old = (*old).min(position))
                        .or_insert(position);
                }
            }
            domestic += u32::from(record.station.is_domestic);
            count += 1;
            chunk_count += 1;
        }
        if chunk_count > 0 {
            blocks.push(write_block(
                &mut file,
                count - chunk_count,
                chunk_count,
                &summary,
                &details,
            )?);
        }
        let width = if count <= 65536 { 2 } else { 4 };
        let mut groups = Vec::new();
        for ((cat, name), members) in postings {
            let mut members: Vec<_> = members.into_iter().collect();
            members.sort_by(|a, b| {
                a.1.cmp(&b.1)
                    .then_with(|| keys[a.0 as usize].cmp(&keys[b.0 as usize]))
            });
            let offset = file.stream_position()?;
            for (ordinal, _) in &members {
                if width == 2 {
                    file.write_all(&(*ordinal as u16).to_le_bytes())?;
                } else {
                    file.write_all(&ordinal.to_le_bytes())?;
                }
            }
            groups.push(Group {
                category: category(cat)?,
                name,
                count: members.len() as u32,
                offset,
            });
        }
        let ids_offset = file.stream_position()?;
        for (id, _) in &ids {
            file.write_all(id)?;
        }
        ids.sort_unstable();
        ensure!(
            ids.windows(2).all(|pair| pair[0].0 != pair[1].0),
            "电台 ID 重复或哈希冲突"
        );
        for (_, ordinal) in ids {
            if width == 2 {
                file.write_all(&(ordinal as u16).to_le_bytes())?;
            } else {
                file.write_all(&ordinal.to_le_bytes())?;
            }
        }
        let meta_offset = file.stream_position()?;
        let mut metadata = Vec::new();
        put_u64(&mut metadata, ids_offset);
        put_u32(&mut metadata, blocks.len() as u32);
        for block in blocks {
            put_u32(&mut metadata, block.start);
            put_u32(&mut metadata, block.count);
            for chunk in [block.summary, block.details] {
                put_u64(&mut metadata, chunk.offset);
                put_u32(&mut metadata, chunk.packed);
                put_u32(&mut metadata, chunk.raw);
            }
        }
        put_u32(&mut metadata, groups.len() as u32);
        for group in groups {
            metadata.push(category_byte(group.category));
            put_str(&mut metadata, &group.name)?;
            put_u64(&mut metadata, group.offset);
            put_u32(&mut metadata, group.count);
        }
        let mut meta = meta.clone();
        meta.insert("domestic_count".into(), domestic.to_string());
        put_u32(&mut metadata, meta.len() as u32);
        for (key, value) in &meta {
            put_str(&mut metadata, key)?;
            put_str(&mut metadata, value)?;
        }
        ensure!(metadata.len() <= MAX_METADATA, "电台索引过大");
        file.write_all(&metadata)?;
        file.rewind()?;
        file.write_all(MAGIC)?;
        file.write_all(&count.to_le_bytes())?;
        file.write_all(&(width as u32).to_le_bytes())?;
        file.write_all(&meta_offset.to_le_bytes())?;
        file.write_all(&(metadata.len() as u32).to_le_bytes())?;
        file.write_all(&0u32.to_le_bytes())?;
        file.rewind()?;
        let mut hash = Sha256::new();
        let mut buffer = [0; 8192];
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
        }
        file.write_all(&hash.finalize())?;
        file.sync_all()?;
        drop(file);
        Self::open(path)
    }
}

fn write_block(
    file: &mut File,
    start: u32,
    count: u32,
    summary: &[u8],
    details: &[u8],
) -> anyhow::Result<Block> {
    let mut chunk = |raw: &[u8]| -> anyhow::Result<Chunk> {
        let packed = compress(raw)?;
        let offset = file.stream_position()?;
        file.write_all(&packed)?;
        Ok(Chunk {
            offset,
            raw: raw.len() as u32,
            packed: packed.len() as u32,
        })
    };
    Ok(Block {
        start,
        count,
        summary: chunk(summary)?,
        details: chunk(details)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn path() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("radio-binary-{}.bin", uuid::Uuid::new_v4()))
    }

    #[test]
    fn variable_blocks_roundtrip_fields_ids_and_curated_entries() {
        let path = path();
        let records: Vec<_> = (0..145)
            .map(|i| Record {
                station: RadioStation {
                    uuid: if i == 0 {
                        "custom:legacy-text-id".into()
                    } else {
                        uuid::Uuid::from_u128(i).to_string()
                    },
                    name: format!("中文电台 {i}"),
                    url: format!("https://example.test/{}", "x".repeat(2500)),
                    url_resolved: if i % 2 == 0 {
                        format!("https://example.test/{}", "x".repeat(2500))
                    } else {
                        String::new()
                    },
                    country: "中国".into(),
                    country_code: "CN".into(),
                    state: "Shanghai".into(),
                    province: "上海".into(),
                    language: "chinese".into(),
                    codec: "AAC".into(),
                    bitrate: 128,
                    tags: "news,rock".into(),
                    favicon: "https://example.test/logo.png".into(),
                    click_count: i as u64,
                    is_domestic: true,
                    is_custom: false,
                    alternate_urls: vec!["https://example.test/backup.mp3".into()],
                },
                curated: vec![RadioCatalogEntry {
                    category: RadioCategory::Recommended,
                    group: String::new(),
                    position: i as u32,
                }],
                user_curated: true,
            })
            .collect();
        let catalog =
            Catalog::write(&path, records.iter().cloned().map(Ok), &BTreeMap::new()).unwrap();
        assert!(catalog.blocks.iter().any(|b| b.count < 64));
        for (i, expected) in records.iter().enumerate() {
            let actual = catalog.record(i as u32).unwrap();
            assert_eq!(actual.station, expected.station);
            assert_eq!(actual.curated, expected.curated);
            assert_eq!(
                catalog.find(&expected.station.uuid).unwrap(),
                Some(i as u32)
            );
            assert!(catalog.summary(i as u32).unwrap().url.is_empty());
        }
        assert!(catalog.record(145).is_err());
        let group = catalog
            .groups
            .iter()
            .find(|g| g.category == RadioCategory::Recommended)
            .unwrap();
        assert_eq!(catalog.ordinals(group, 63, 3).unwrap(), [63, 64, 65]);
        drop(catalog);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn catalog_index_eviction_and_legacy_counts_preserve_exact_identity() {
        let path = path();
        let rows = (0..1100u128).rev().map(|n| {
            Ok(Record {
                station: RadioStation {
                    uuid: uuid::Uuid::from_u128(n).to_string(),
                    is_domestic: n % 3 == 0,
                    ..Default::default()
                },
                ..Default::default()
            })
        });
        let mut catalog = Catalog::write(
            &path,
            rows,
            &BTreeMap::from([("domestic_count".into(), "100".into())]),
        )
        .unwrap();
        assert_eq!(
            catalog.meta.remove("domestic_count").as_deref(),
            Some("367")
        );
        // Simulate a pre-count generation. Metadata may be absent, and a
        // station's flag need not agree with manually assigned groups.
        CATALOG_READS.set(0);
        assert_eq!(catalog.domestic_count().unwrap(), 367);
        assert_eq!(CATALOG_READS.replace(0), catalog.blocks.len());
        assert_eq!(catalog.domestic_count().unwrap(), 367);
        assert_eq!(CATALOG_READS.get(), 0);
        for i in [0, 255, 256, 511, 512, 768, 1024, 1099, 0] {
            let expected = uuid::Uuid::from_u128(1099 - i as u128).to_string();
            assert_eq!(catalog.find(&expected).unwrap(), Some(i));
            assert_eq!(catalog.summary(i).unwrap().uuid, expected);
        }
        assert!(catalog.reader.lock().index_pages.len() <= 4);
        drop(catalog);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn corruption_truncation_and_rechecksummed_out_of_bounds_header_are_rejected() {
        let path = path();
        drop(
            Catalog::write(
                &path,
                [Ok(Record {
                    station: RadioStation {
                        uuid: "id".into(),
                        ..Default::default()
                    },
                    ..Default::default()
                })],
                &BTreeMap::new(),
            )
            .unwrap(),
        );
        let original = std::fs::read(&path).unwrap();
        for length in [0, 31, 63, original.len() - 1] {
            std::fs::write(&path, &original[..length]).unwrap();
            assert!(Catalog::open(&path).is_err());
        }
        let mut altered = original.clone();
        altered[35] ^= 1;
        std::fs::write(&path, &altered).unwrap();
        assert!(Catalog::open(&path).is_err());
        altered = original;
        altered[16..24].copy_from_slice(&u64::MAX.to_le_bytes());
        let end = altered.len() - 32;
        let hash = Sha256::digest(&altered[..end]);
        altered[end..].copy_from_slice(&hash);
        std::fs::write(&path, altered).unwrap();
        assert!(Catalog::open(&path).is_err());
        std::fs::remove_file(path).unwrap();
        assert!(decompress(&compress(&[1; 32]).unwrap(), 8, 64).is_err());
        assert!(decompress(&compress(&[1; 32]).unwrap(), 32, 16).is_err());
    }
}
