//! 独立读取 PCB 原生流中的图元，用实际二进制数据校验导出完整性。 / Independently read primitives from native PCB streams to validate exports against actual binary data.
use super::{
    Record, mil,
    native::{self, Container, Reader},
};
use anyhow::{Context, Result, ensure};
use std::collections::BTreeMap;

/// 核对原生文档识别流及版本，避免将库文件当成 PCB 文档。 / Check the native document identification stream and version to avoid accepting a library as a PCB document.
fn header(file: &mut Container<'_>) -> Result<()> {
    let bytes = native::stream(file, "/FileHeaderSix")?;
    let mut reader = Reader::new(&bytes);
    let length = reader.u32()? as usize;
    ensure!(reader.u8()? as usize == length, "PcbDoc 标识长度不匹配");
    ensure!(
        reader.take(length)? == b"PCB 6.0 Binary File",
        "PcbDoc 不是 PCB 6 文档"
    );
    ensure!((reader.double()? - 5.01).abs() < 1e-6, "PcbDoc 版本错误");
    let length = reader.u32()? as usize;
    ensure!(length == 38 && reader.u8()? == 38, "PcbDoc GUID 长度错误");
    let guid = reader.take(length)?;
    ensure!(
        guid[0] == b'{' && guid[37] == b'}' && reader.finished(),
        "PcbDoc 标识流损坏"
    );
    Ok(())
}

/// 读取属性分组并核对实际记录数量。 / Read a property group and compare its actual record count with its header.
fn property_group(file: &mut Container<'_>, name: &str) -> Result<Vec<Vec<u8>>> {
    let (count, bytes) = native::group_data(file, name)?;
    let records = native::property_lines(&bytes)?;
    ensure!(records.len() == count, "{name} 记录数量不完整");
    Ok(records)
}

/// 读取单块多段的 Board6 数据，并核对独立的视口和显示配置段。 / Read the single-block, multi-section Board6 data and check its separate viewport and display sections.
fn board(file: &mut Container<'_>) -> Result<Vec<u8>> {
    let blocks = property_group(file, "Board6")?;
    ensure!(blocks.len() == 1, "PcbDoc 板配置数量错误");
    let sections: Vec<_> = blocks[0].split(|byte| *byte == b'\r').collect();
    ensure!(sections.len() >= 5, "PcbDoc 缺少原生板配置分段");
    let mut fields = BTreeMap::new();
    for (index, section) in sections.into_iter().enumerate() {
        let record = crate::validation::property_record(section)?;
        ensure!(
            if index == 0 {
                !record.contains_key("RECORD")
            } else {
                record.get("RECORD").is_some_and(|kind| kind == "Board")
            },
            "PcbDoc 板配置分段类型错误"
        );
        for (key, value) in record {
            if key == "RECORD" {
                continue;
            }
            ensure!(
                fields.insert(key.clone(), value).is_none(),
                "板配置字段重复 {key}"
            );
        }
    }
    ensure!(
        fields
            .get("CURRENT2D3DVIEWSTATE")
            .is_some_and(|state| state == "2D"),
        "PCB 缺少二维视图状态"
    );
    for (low, high) in [("VP.LX", "VP.HX"), ("VP.LY", "VP.HY")] {
        let low: i32 = fields.get(low).context("PCB 缺少视口边界")?.parse()?;
        let high: i32 = fields.get(high).context("PCB 缺少视口边界")?.parse()?;
        ensure!(high > low, "PCB 视口范围无效");
    }
    let config = fields.get("2DCONFIGURATION").context("PCB 缺少显示配置")?;
    ensure!(
        config.starts_with("`RECORD=Board`")
            && config.contains("CFG2D.SHOWPADNUMBERS=")
            && config.contains("CFG2D.TOGGLELAYERS.SET="),
        "PCB 显示配置不完整"
    );
    let mut record = Record::new("Board");
    for (key, value) in fields {
        record = record.set(key, value);
    }
    record.line()
}

/// 解码公共图元头，要求图元归属当前封装且图层合法。 / Decode a common primitive header and require a valid layer and ownership by the current component.
fn common(reader: &mut Reader<'_>) -> Result<()> {
    let layer = reader.u8()?;
    ensure!((1..=82).contains(&layer), "PCB 图层编号无效");
    reader.take(6)?;
    ensure!(reader.u16()? == 0, "PCB 图元没有关联到封装");
    reader.take(4)?;
    Ok(())
}

/// 从焊盘的六个子块还原编号与几何，检查槽孔和内层数据。 / Recover a pad's number and geometry from its six subrecords, checking slot and inner-layer data.
fn pad(reader: &mut Reader<'_>) -> Result<Vec<u8>> {
    let name = Reader::new(reader.block()?).short_string()?;
    ensure!(reader.block()? == [0], "焊盘子块 2 无效");
    Reader::new(reader.block()?).short_string()?;
    ensure!(reader.block()? == [0], "焊盘子块 4 无效");
    let bytes = reader.block()?;
    ensure!(bytes.len() == 114, "焊盘主体长度错误");
    let mut body = Reader::new(bytes);
    common(&mut body)?;
    let (x, y) = (body.coord()?, body.coord()?);
    let (width, height) = (body.coord()?, body.coord()?);
    ensure!(width > 0.0 && height > 0.0, "焊盘尺寸无效");
    for _ in 0..4 {
        ensure!(body.coord()? > 0.0, "焊盘内层或底层尺寸无效");
    }
    let hole = body.coord()?;
    ensure!(hole >= 0.0, "焊盘孔径无效");
    for _ in 0..3 {
        ensure!((1..=3).contains(&body.u8()?), "焊盘形状无效");
    }
    let rotation = body.double()?;
    ensure!(body.u8()? <= 1, "焊盘金属化标识无效");
    body.take(1)?;
    ensure!(body.u8()? == 0, "焊盘堆叠模式无效");
    body.take(23)?;
    body.coord()?;
    body.coord()?;
    body.take(7)?;
    ensure!(
        (1..=2).contains(&body.u8()?) && (1..=2).contains(&body.u8()?),
        "焊盘开窗模式无效"
    );
    body.take(3)?;
    body.double()?;
    ensure!(body.finished(), "焊盘主体存在多余字节");
    let bytes = reader.block()?;
    ensure!(bytes.len() == 596, "焊盘扩展长度错误");
    let mut extension = Reader::new(bytes);
    for _ in 0..58 {
        ensure!(extension.coord()? > 0.0, "焊盘内层尺寸无效");
    }
    for _ in 0..29 {
        ensure!((1..=3).contains(&extension.u8()?), "焊盘内层形状无效");
    }
    extension.take(1)?;
    let hole_type = extension.u8()?;
    ensure!(hole_type == 0 || hole_type == 2, "钻孔形状无效");
    let slot = extension.coord()?;
    ensure!(
        slot >= 0.0 && (hole_type == 0 || slot > hole),
        "槽孔长度无效"
    );
    extension.double()?;
    for _ in 0..64 {
        ensure!(extension.coord()? == 0.0, "导出焊盘包含未支持的偏心孔");
    }
    extension.take(65)?;
    ensure!(extension.finished(), "焊盘扩展存在多余字节");
    Record::new("Pad")
        .set("COMPONENT", 0)
        .set("NAME", name)
        .set("X", mil(x))
        .set("Y", mil(y))
        .set("XSIZE", mil(width))
        .set("YSIZE", mil(height))
        .set("ROTATION", rotation)
        .set("HOLESIZE", mil(hole))
        .line()
}

/// 读取 UTF-16 文本表，并拒绝重复索引、截断内容或缺少终止符。 / Read the UTF-16 string table and reject duplicate indices, truncation, or missing terminators.
fn wide_strings(file: &mut Container<'_>) -> Result<BTreeMap<u32, String>> {
    let (count, bytes) = native::group_data(file, "WideStrings6")?;
    let mut reader = Reader::new(&bytes);
    let mut table = BTreeMap::new();
    while !reader.finished() {
        let index = reader.u32()?;
        let bytes = reader.block()?;
        ensure!(
            bytes.len() >= 2 && bytes.len() % 2 == 0 && bytes.ends_with(&[0, 0]),
            "PCB Unicode 文本损坏"
        );
        let units: Vec<_> = bytes[..bytes.len() - 2]
            .chunks_exact(2)
            .map(|v| u16::from_le_bytes([v[0], v[1]]))
            .collect();
        let text = String::from_utf16(&units).context("PCB Unicode 文本编码错误")?;
        ensure!(table.insert(index, text).is_none(), "PCB Unicode 索引重复");
    }
    ensure!(table.len() == count, "PCB Unicode 文本数量不匹配");
    Ok(table)
}

/// 校验填充区域的连续顶点数据，形状流额外要求首尾闭合。 / Validate a region's vertex data and additionally require closure in the shape stream.
fn region(body: &mut Reader<'_>, extended: bool) -> Result<()> {
    body.take(1)?;
    ensure!(body.u16()? == 0, "尚不支持带内孔区域");
    body.take(2)?;
    let properties = body.block()?;
    ensure!(
        properties.starts_with(b"|") && properties.ends_with(&[0]),
        "填充区域属性块无效"
    );
    let count = body.u32()? as usize;
    ensure!(count > 0, "填充区域没有顶点");
    let mut first = None;
    let mut last = None;
    for _ in 0..count + usize::from(extended) {
        let at = if extended {
            let round = body.u8()?;
            ensure!(round <= 1, "区域顶点类型无效");
            let at = (body.coord()?, body.coord()?);
            body.coord()?;
            body.coord()?;
            let radius = body.coord()?;
            ensure!(round == 0 || radius > 0.0, "区域圆弧半径无效");
            body.double()?;
            body.double()?;
            at
        } else {
            (body.double()?, body.double()?)
        };
        if first.is_none() {
            first = Some(at);
        }
        last = Some(at);
    }
    ensure!(!extended || first == last, "填充区域没有闭合");
    Ok(())
}

/// 逐个解析二进制图元，以实际长度和数据检查分组计数。 / Parse binary primitives individually and verify group counts against actual lengths and data.
fn primitives(
    file: &mut Container<'_>,
    name: &str,
    kind: u8,
    wide: &BTreeMap<u32, String>,
) -> Result<Vec<Vec<u8>>> {
    let (count, bytes) = native::group_data(file, name)?;
    let mut reader = Reader::new(&bytes);
    let mut records = Vec::new();
    while !reader.finished() {
        ensure!(reader.u8()? == kind, "{name} 图元类型错误");
        if kind == 2 {
            records.push(pad(&mut reader)?);
            continue;
        }
        let bytes = reader.block()?;
        let expected = match kind {
            1 => Some(47),
            4 => Some(36),
            5 => Some(137),
            _ => None,
        };
        ensure!(
            expected.is_none_or(|length| bytes.len() == length),
            "{name} 图元长度错误"
        );
        let mut body = Reader::new(bytes);
        common(&mut body)?;
        let record = match kind {
            1 => {
                body.coord()?;
                body.coord()?;
                ensure!(body.coord()? > 0.0, "圆弧半径无效");
                body.double()?;
                body.double()?;
                ensure!(body.coord()? > 0.0, "圆弧线宽无效");
                body.take(2)?;
                Record::new("Arc")
            }
            4 => {
                for _ in 0..4 {
                    body.coord()?;
                }
                ensure!(body.coord()? > 0.0, "直线宽度无效");
                body.take(3)?;
                Record::new("Track")
            }
            5 => {
                body.coord()?;
                body.coord()?;
                ensure!(body.coord()? > 0.0, "文字高度无效");
                body.take(2)?;
                body.double()?;
                body.take(1)?;
                ensure!(body.coord()? > 0.0, "文字线宽无效");
                body.take(75)?;
                let index = body.u32()?;
                let text = wide
                    .get(&index)
                    .context("PCB 文字引用了不存在的 Unicode 索引")?;
                body.take(18)?;
                Reader::new(reader.block()?).short_string()?;
                Record::new("Text").set("TEXT", text)
            }
            11 => {
                region(&mut body, name == "ShapeBasedRegions6")?;
                Record::new("Region")
            }
            _ => anyhow::bail!("无法校验 {name} 图元"),
        };
        ensure!(body.finished(), "{name} 图元存在多余字节");
        records.push(record.set("COMPONENT", 0).line()?);
    }
    ensure!(records.len() == count, "{name} 图元数量不完整");
    Ok(records)
}

/// 读取板、封装及全部受支持图元；完整性信息不替代实际数据校验。 / Read the board, component, and all supported primitives; completeness metadata never substitutes for checking actual data.
pub(super) fn records(file: &mut Container<'_>) -> Result<Vec<Vec<u8>>> {
    header(file)?;
    let mut records = vec![board(file)?];
    let components = property_group(file, "Components6")?;
    ensure!(components.len() == 1, "PcbDoc 封装数量错误");
    records.extend(components);
    let wide = wide_strings(file)?;
    for (name, kind) in [("Pads6", 2), ("Tracks6", 4), ("Arcs6", 1), ("Texts6", 5)] {
        records.extend(primitives(file, name, kind, &wide)?);
    }
    let logical = primitives(file, "Regions6", 11, &wide)?;
    let shapes = primitives(file, "ShapeBasedRegions6", 11, &wide)?;
    ensure!(
        logical.len() == shapes.len(),
        "填充区域的逻辑与形状记录不匹配"
    );
    records.extend(shapes);
    let footer = native::property_lines(&native::stream(file, "/LcscDownloader")?)?;
    ensure!(footer.len() == 1, "PcbDoc 缺少导出完整性信息");
    records.extend(footer);
    Ok(records)
}
