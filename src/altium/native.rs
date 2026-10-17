//! 编解码原生文档的复合文件、长度前缀及小端数据。 / Encode and decode compound files, length prefixes, and little-endian data in native documents.
use anyhow::{Context, Result, ensure};
use cfb::CompoundFile;
use std::io::{Cursor, Read, Write};

pub(super) type Container<'a> = CompoundFile<Cursor<&'a [u8]>>;

/// 创建复合文档并写入各命名流，文件格式由流内容决定。 / Create a compound document and write its named streams, whose contents determine the document format.
pub(super) fn compound(streams: Vec<(String, Vec<u8>)>) -> Result<Vec<u8>> {
    // 使用 512 字节扇区的 CFB v3，兼容旧版 Altium 的复合文件读取器。 / Use CFB v3 with 512-byte sectors for compatibility with older Altium compound-file readers.
    let mut file = CompoundFile::create_with_version(cfb::Version::V3, Cursor::new(Vec::new()))?;
    for (path, bytes) in streams {
        if let Some((parent, _)) = path.rsplit_once('/') {
            file.create_storage_all(if parent.is_empty() { "/" } else { parent })?;
        }
        file.create_stream(&path)?.write_all(&bytes)?;
    }
    file.flush()?;
    Ok(file.into_inner().into_inner())
}

/// 读取必需的复合文件流，并在缺失时保留流路径。 / Read a required compound-file stream and retain its path in missing-stream errors.
pub(super) fn stream(file: &mut Container<'_>, path: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.open_stream(path)
        .with_context(|| format!("Doc 缺少数据流 {path}"))?
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// 为字节块添加四字节小端长度，拒绝超出格式上限的数据。 / Prefix a byte block with a four-byte little-endian length and reject oversized data.
pub(super) fn block(bytes: &[u8]) -> Result<Vec<u8>> {
    let length = u32::try_from(bytes.len()).context("Doc 数据块过大")?;
    ensure!(length <= 0x00ff_ffff, "Doc 数据块超过格式上限");
    let mut result = length.to_le_bytes().to_vec();
    result.extend_from_slice(bytes);
    Ok(result)
}

/// 将属性行改为 NUL 终止的长度前缀记录，避免混入文本行结束符。 / Convert a property line to a length-prefixed NUL-terminated record without text line endings.
pub(super) fn properties(line: &[u8]) -> Result<Vec<u8>> {
    let line = line.strip_suffix(b"\r\n").unwrap_or(line);
    ensure!(
        line.starts_with(b"|") && !line.contains(&0),
        "Doc 属性块无效"
    );
    let mut bytes = line.to_vec();
    bytes.push(0);
    block(&bytes)
}

/// 在单个长度前缀块内用 CR 分隔板配置段，这是 Board6 的原生布局。 / Separate board configuration sections with CR inside one length-prefixed block, matching the native Board6 layout.
pub(super) fn property_sections(lines: &[Vec<u8>]) -> Result<Vec<u8>> {
    ensure!(!lines.is_empty(), "板配置没有数据段");
    let mut bytes = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let line = line.strip_suffix(b"\r\n").unwrap_or(line);
        ensure!(
            line.starts_with(b"|") && !line.iter().any(|byte| matches!(*byte, 0 | b'\r' | b'\n')),
            "板配置段无效"
        );
        if index != 0 {
            bytes.push(b'\r');
        }
        bytes.extend_from_slice(line);
    }
    bytes.push(0);
    block(&bytes)
}

/// 从属性流恢复记录，同时校验块长度、记录类型与终止符。 / Recover records from a property stream while checking lengths, record types, and terminators.
pub(super) fn property_lines(bytes: &[u8]) -> Result<Vec<Vec<u8>>> {
    let mut reader = Reader::new(bytes);
    let mut lines = Vec::new();
    while !reader.finished() {
        let payload = reader.block()?;
        let line = payload.strip_suffix(&[0]).context("Doc 属性块没有终止符")?;
        ensure!(
            line.starts_with(b"|") && !line.contains(&0),
            "Doc 属性块无效"
        );
        lines.push(line.to_vec());
    }
    Ok(lines)
}

/// 写入 PCB 图元分组的 Header 计数与 Data 数据流。 / Write a PCB primitive group's Header count and Data stream.
pub(super) fn group(
    streams: &mut Vec<(String, Vec<u8>)>,
    name: &str,
    records: Vec<Vec<u8>>,
) -> Result<()> {
    let count = u32::try_from(records.len()).context("Doc 图元数量过多")?;
    streams.push((format!("/{name}/Header"), count.to_le_bytes().to_vec()));
    streams.push((format!("/{name}/Data"), records.concat()));
    Ok(())
}

/// 读取分组数据及独立计数，拒绝畸形 Header。 / Read group data and its independent count, rejecting malformed headers.
pub(super) fn group_data(file: &mut Container<'_>, name: &str) -> Result<(usize, Vec<u8>)> {
    let header = stream(file, &format!("/{name}/Header"))?;
    ensure!(header.len() == 4, "{name} 计数流长度错误");
    let count = Reader::new(&header).u32()? as usize;
    Ok((count, stream(file, &format!("/{name}/Data"))?))
}

/// 解析原生文档中的实际记录；旧版伪装成 Doc 的文本文件必须重新生成。 / Parse actual native document records; legacy text files disguised as Docs must be regenerated.
pub(crate) fn records(bytes: &[u8]) -> Result<Vec<Vec<u8>>> {
    ensure!(
        bytes.starts_with(&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]),
        "Doc 不是原生二进制文档，请重新下载"
    );
    let mut file = CompoundFile::open(Cursor::new(bytes)).context("Doc 复合文件损坏")?;
    if file.is_stream("/FileHeaderSix") {
        super::pcb_read::records(&mut file)
    } else {
        let mut lines = property_lines(&stream(&mut file, "/FileHeader")?)?;
        let storage = property_lines(&stream(&mut file, "/Storage")?)?;
        ensure!(storage.len() == 1, "SchDoc 图标流格式错误");
        lines.extend(storage);
        Ok(lines)
    }
}

/// 将 mil 转为 PCB 的万分之一 mil 整数坐标，并拒绝溢出。 / Convert mils to PCB integer coordinates in ten-thousandths of a mil and reject overflow.
pub(super) fn coordinate(value: f64) -> Result<i32> {
    let raw = (value * 10_000.0).round();
    ensure!(
        raw.is_finite() && raw >= i32::MIN as f64 && raw <= i32::MAX as f64,
        "PCB 坐标或尺寸超出范围"
    );
    Ok(raw as i32)
}

/// 写入指定偏移处的 PCB 坐标；调用方提供固定格式的缓冲区。 / Write a PCB coordinate at an offset in a fixed-layout buffer supplied by the caller.
pub(super) fn put_coord(bytes: &mut [u8], offset: usize, value: f64) -> Result<()> {
    bytes[offset..offset + 4].copy_from_slice(&coordinate(value)?.to_le_bytes());
    Ok(())
}

/// 写入指定偏移处的有限双精度数。 / Write a finite double-precision value at the specified offset.
pub(super) fn put_double(bytes: &mut [u8], offset: usize, value: f64) -> Result<()> {
    ensure!(value.is_finite(), "PCB 角度不是有限数值");
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    Ok(())
}

/// 将兼容文本编码为单字节长度字符串，完整 Unicode 另存 WideStrings6。 / Encode compatibility text as a one-byte-length string while full Unicode resides in WideStrings6.
pub(super) fn short_string(text: &str) -> Result<Vec<u8>> {
    let bytes: Vec<_> = text
        .chars()
        .map(|c| if c.is_ascii() { c as u8 } else { b'?' })
        .collect();
    let length = u8::try_from(bytes.len()).context("PCB 兼容字符串超过 255 字符")?;
    ensure!(!bytes.contains(&0), "PCB 字符串包含 NUL");
    let mut result = vec![length];
    result.extend(bytes);
    Ok(result)
}

pub(super) struct Reader<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    /// 建立受边界检查约束的数据块读取器。 / Create a bounds-checked reader over a data block.
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    /// 读取指定数量的字节，截断时返回错误而非越界访问。 / Read a specified number of bytes and return an error on truncation instead of indexing out of bounds.
    pub fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let end = self
            .position
            .checked_add(count)
            .context("Doc 数据长度溢出")?;
        let result = self
            .bytes
            .get(self.position..end)
            .context("Doc 图元数据被截断")?;
        self.position = end;
        Ok(result)
    }

    /// 读取单字节标志或图元类型。 / Read a one-byte flag or primitive type.
    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    /// 读取小端十六位索引。 / Read a little-endian sixteen-bit index.
    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into()?))
    }

    /// 读取小端三十二位长度或索引。 / Read a little-endian thirty-two-bit length or index.
    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }

    /// 将小端有符号坐标还原为 mil。 / Decode a signed little-endian coordinate into mils.
    pub fn coord(&mut self) -> Result<f64> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into()?) as f64 / 10_000.0)
    }

    /// 读取有限双精度数，拒绝 NaN 和无穷大。 / Read a finite double, rejecting NaN and infinity.
    pub fn double(&mut self) -> Result<f64> {
        let value = f64::from_le_bytes(self.take(8)?.try_into()?);
        ensure!(value.is_finite(), "PCB 图元包含无效数值");
        Ok(value)
    }

    /// 读取普通长度前缀块，不接受原理图库专用的二进制标记。 / Read an ordinary length-prefixed block without accepting schematic-library binary flags.
    pub fn block(&mut self) -> Result<&'a [u8]> {
        let length = self.u32()?;
        ensure!(length <= 0x00ff_ffff, "Doc 数据块长度或类型错误");
        self.take(length as usize)
    }

    /// 读取兼容字符串并要求整个数据块恰好被消费。 / Read a compatibility string and require exact consumption of its data block.
    pub fn short_string(&mut self) -> Result<String> {
        let length = self.u8()? as usize;
        let text = std::str::from_utf8(self.take(length)?)
            .context("PCB 兼容字符串无效")?
            .to_owned();
        ensure!(self.finished(), "PCB 字符串存在多余字节");
        Ok(text)
    }

    /// 判断当前数据块是否已完整消费。 / Report whether the current data block has been fully consumed.
    pub fn finished(&self) -> bool {
        self.position == self.bytes.len()
    }
}
