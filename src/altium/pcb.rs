//! 写入 PCB 6 原生文档的板配置、封装及二进制图元流。 / Write board settings, components, and binary primitive streams in native PCB 6 documents.
use super::{
    EASYEDA_URL, LAYOUT_VERSION, Record, SOURCE, SOURCE_URL, arc_angles, layout::Bounds, mil,
    native, unique_id,
};
use crate::model::*;
use anyhow::{Context, Result, ensure};
use native::{block, coordinate, group, properties, put_coord, put_double, short_string};
use sha2::{Digest, Sha256};

const ORIGIN: f64 = 2000.0;

/// 将模型图层映射到 PCB 6 的旧版层号，禁止默认为顶层。 / Map model layers to PCB 6 legacy layer numbers without silently defaulting to the top layer.
fn layer_id(layer: &str) -> Result<u8> {
    Ok(match layer {
        "TOP" => 1,
        "BOTTOM" => 32,
        "TOPOVERLAY" => 33,
        "BOTTOMOVERLAY" => 34,
        "TOPPASTE" => 35,
        "BOTTOMPASTE" => 36,
        "TOPSOLDER" => 37,
        "BOTTOMSOLDER" => 38,
        "DRILLGUIDE" => 55,
        "DRILLDRAWING" => 73,
        "MULTILAYER" => 74,
        _ => {
            let index: u8 = layer
                .strip_prefix("MECHANICAL")
                .context("无法映射 PCB 图层")?
                .parse()?;
            ensure!((1..=16).contains(&index), "机械层编号超出范围");
            56 + index
        }
    })
}

/// 创建关联第一个封装的公共图元头，网络及多边形索引用空值。 / Create a common primitive header linked to the first component, with absent net and polygon indices.
fn primitive_body(layer: &str, length: usize) -> Result<Vec<u8>> {
    let mut bytes = vec![0; length];
    bytes[0] = layer_id(layer)?;
    bytes[1] = 0x0c;
    bytes[3..7].fill(0xff);
    bytes[9..13].fill(0xff);
    Ok(bytes)
}

/// 为 PCB 图元附加类型字节及数据块长度。 / Attach a type byte and block length to a PCB primitive.
fn primitive(kind: u8, bytes: &[u8]) -> Result<Vec<u8>> {
    let mut result = vec![kind];
    result.extend(block(bytes)?);
    Ok(result)
}

/// 编码焊盘的名称、三层尺寸、钻孔、居中槽孔及手动开窗参数。 / Encode a pad's name, three-layer dimensions, drilling, centered slot, and manual mask parameters.
fn pad_record(pad: &Pad) -> Result<Vec<u8>> {
    ensure!(
        pad.number.is_ascii(),
        "焊盘编号必须为 ASCII，避免编号被替换"
    );
    let shape = match pad.shape.as_str() {
        "ROUND" => 1,
        "RECTANGLE" => 2,
        "OCTAGONAL" => 3,
        _ => anyhow::bail!("无法编码焊盘形状 {}", pad.shape),
    };
    let mut body = primitive_body(&pad.layer, 114)?;
    put_coord(&mut body, 13, pad.at.x + ORIGIN)?;
    put_coord(&mut body, 17, pad.at.y + ORIGIN)?;
    for offset in [21, 29, 37] {
        put_coord(&mut body, offset, pad.width)?;
        put_coord(&mut body, offset + 4, pad.height)?;
    }
    put_coord(&mut body, 45, pad.hole)?;
    body[49..52].fill(shape);
    put_double(&mut body, 52, pad.rotation)?;
    body[60] = u8::from(pad.plated);
    let bottom = pad.layer == "BOTTOM";
    put_coord(
        &mut body,
        86,
        if bottom {
            pad.paste_bottom
        } else {
            pad.paste_top
        },
    )?;
    put_coord(
        &mut body,
        90,
        if bottom {
            pad.mask_bottom
        } else {
            pad.mask_top
        },
    )?;
    body[101] = if pad.paste_manual { 2 } else { 1 };
    body[102] = if pad.mask_manual { 2 } else { 1 };
    put_double(&mut body, 106, pad.hole_rotation)?;

    // 扩展块保留内层尺寸与槽孔，圆孔也写完整块以消除默认值歧义。 / Preserve inner-layer sizes and slots in a full extension block, including for round holes, to avoid ambiguous defaults.
    let mut extension = vec![0; 596];
    for index in 0..29 {
        put_coord(&mut extension, index * 4, pad.width)?;
        put_coord(&mut extension, 116 + index * 4, pad.height)?;
    }
    extension[232..261].fill(shape);
    extension[262] = if pad.slot > pad.hole { 2 } else { 0 };
    put_coord(&mut extension, 263, pad.slot)?;
    put_double(&mut extension, 267, pad.hole_rotation)?;
    extension[532..564].fill(shape);
    let mut result = vec![2];
    for bytes in [
        short_string(&pad.number)?,
        vec![0],
        short_string("|&|0")?,
        vec![0],
        body,
        extension,
    ] {
        result.extend(block(&bytes)?);
    }
    Ok(result)
}

/// 编码直线或圆弧，并保持原始圆心、半径和扫角。 / Encode a line or arc while preserving its center, radius, and sweep.
fn segment_record(segment: &Segment, layer: &str, width: f64) -> Result<(u8, Vec<u8>)> {
    ensure!(width > 0.0, "PCB 线宽必须大于零");
    if let Segment::Line { start, end } = segment {
        let mut body = primitive_body(layer, 36)?;
        put_coord(&mut body, 13, start.x + ORIGIN)?;
        put_coord(&mut body, 17, start.y + ORIGIN)?;
        put_coord(&mut body, 21, end.x + ORIGIN)?;
        put_coord(&mut body, 25, end.y + ORIGIN)?;
        put_coord(&mut body, 29, width)?;
        body[33..35].fill(0xff);
        Ok((4, primitive(4, &body)?))
    } else {
        let (center, radius, start, end) = arc_angles(segment).context("无法读取 PCB 圆弧")?;
        let mut body = primitive_body(layer, 47)?;
        put_coord(&mut body, 13, center.x + ORIGIN)?;
        put_coord(&mut body, 17, center.y + ORIGIN)?;
        put_coord(&mut body, 21, radius)?;
        put_double(&mut body, 25, start)?;
        put_double(&mut body, 33, end)?;
        put_coord(&mut body, 41, width)?;
        body[45..47].fill(0xff);
        Ok((1, primitive(1, &body)?))
    }
}

/// 生成填充区域的逻辑记录与精确形状记录，曲边不降级为折线。 / Generate logical and exact shape records for a filled region without reducing curved edges to polylines.
fn region_records(segments: &[Segment], layer: &str) -> Result<(Vec<u8>, Vec<u8>)> {
    ensure!(!segments.is_empty(), "填充轮廓为空");
    for (current, next) in segments.iter().zip(segments.iter().cycle().skip(1)) {
        let (a, b) = (current.end(), next.start());
        ensure!(
            (a.x - b.x).hypot(a.y - b.y) < 1e-5,
            "填充轮廓不连续或未闭合"
        );
    }
    let mut common = primitive_body(layer, 18)?;
    common.extend(properties(
        &Record::default()
            .set("V7_LAYER", layer)
            .set("NAME", " ")
            .set("KIND", 0)
            .set("SUBPOLYINDEX", -1)
            .set("UNIONINDEX", 0)
            .set("ARCRESOLUTION", "0.5mil")
            .set("ISSHAPEBASED", "FALSE")
            .set("CAVITYHEIGHT", "0mil")
            .line()?,
    )?);
    let count = u32::try_from(segments.len())?;
    let mut logical = common.clone();
    let mut points = Vec::new();
    for segment in segments {
        let at = segment.start();
        points.push(at);
        if let Segment::Arc { center, sweep, .. } = segment {
            let radius = (at.x - center.x).hypot(at.y - center.y);
            let start = (at.y - center.y).atan2(at.x - center.x);
            // 逻辑填充缓存采用不超过 0.5 mil 弦误差，精确圆弧另存于形状流。 / Tessellate the logical fill cache with at most 0.5 mil chord error while retaining exact arcs in the shape stream.
            let step =
                (2.0 * (1.0 - (0.5 / radius).min(1.0)).acos()).min(std::f64::consts::FRAC_PI_2);
            let steps = (sweep.to_radians().abs() / step).ceil().max(1.0) as usize;
            ensure!(steps <= 100_000, "填充圆弧的缓存顶点过多");
            for index in 1..steps {
                let angle = start + sweep.to_radians() * index as f64 / steps as f64;
                points.push(center.offset(radius * angle.cos(), radius * angle.sin()));
            }
        }
    }
    ensure!(points.len() >= 3, "填充区域没有足够顶点");
    logical.extend(u32::try_from(points.len())?.to_le_bytes());
    for at in points {
        logical.extend(f64::from(coordinate(at.x + ORIGIN)?).to_le_bytes());
        logical.extend(f64::from(coordinate(at.y + ORIGIN)?).to_le_bytes());
    }
    let mut shape = common;
    shape.extend(count.to_le_bytes());
    // 形状流的计数不含最后一个闭合顶点，但数据必须包含该顶点。 / The shape-stream count excludes the final closing vertex, which must still appear in the data.
    for segment in segments.iter().chain(segments.first()) {
        let at = segment.start();
        let mut vertex = vec![0; 37];
        put_coord(&mut vertex, 1, at.x + ORIGIN)?;
        put_coord(&mut vertex, 5, at.y + ORIGIN)?;
        if let Some((center, radius, start, end)) = arc_angles(segment) {
            vertex[0] = 1;
            put_coord(&mut vertex, 9, center.x + ORIGIN)?;
            put_coord(&mut vertex, 13, center.y + ORIGIN)?;
            put_coord(&mut vertex, 17, radius)?;
            put_double(&mut vertex, 21, start)?;
            put_double(&mut vertex, 29, end)?;
        }
        shape.extend(vertex);
    }
    Ok((primitive(11, &logical)?, primitive(11, &shape)?))
}

struct Text<'a> {
    at: Point,
    text: &'a str,
    layer: &'a str,
    height: f64,
    rotation: f64,
}

/// 编码原生文字记录并引用独立的 UTF-16 文本表。 / Encode a native text record referencing the separate UTF-16 string table.
fn text_record(text: &Text<'_>, index: u32) -> Result<Vec<u8>> {
    ensure!(
        text.height > 0.0 && !text.text.contains('\0'),
        "PCB 文字尺寸或内容无效"
    );
    let mut body = primitive_body(text.layer, 137)?;
    put_coord(&mut body, 13, text.at.x)?;
    put_coord(&mut body, 17, text.at.y)?;
    put_coord(&mut body, 21, text.height)?;
    body[25..27].copy_from_slice(&1u16.to_le_bytes());
    put_double(&mut body, 27, text.rotation)?;
    body[35] = u8::from(text.layer == "BOTTOMOVERLAY");
    put_coord(&mut body, 36, 6.0)?;
    body[43] = 1;
    for (offset, unit) in "Arial".encode_utf16().enumerate() {
        body[46 + offset * 2..48 + offset * 2].copy_from_slice(&unit.to_le_bytes());
    }
    body[115..119].copy_from_slice(&index.to_le_bytes());
    let mut result = primitive(5, &body)?;
    let fallback: String = text.text.chars().take(255).collect();
    result.extend(block(&short_string(&fallback)?)?);
    Ok(result)
}

/// 写入 PCB 6 文档识别流，不能使用原理图库或旧版 ASCII 标识。 / Write the PCB 6 document identification stream instead of a library or legacy ASCII identifier.
fn file_header(component_id: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let id = "PCB 6.0 Binary File";
    bytes.extend((id.len() as u32).to_le_bytes());
    bytes.extend(short_string(id)?);
    bytes.extend(5.01f64.to_le_bytes());
    // 按字节保留两位十六进制，兼容未实现 LowerHex 的摘要容器。 / Encode each byte with two hex digits to support digest containers without LowerHex.
    let digest: String = Sha256::digest(component_id.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let guid = format!(
        "{{{}-{}-{}-{}-{}}}",
        &digest[..8],
        &digest[8..12],
        &digest[12..16],
        &digest[16..20],
        &digest[20..32]
    );
    bytes.extend((guid.len() as u32).to_le_bytes());
    bytes.extend(short_string(&guid)?);
    Ok(bytes)
}

/// 生成原生板配置属性，包括连续编号的层配置与矩形板框。 / Generate native board properties with consecutively numbered layer settings and a rectangular outline.
fn board_record(bounds: Bounds) -> Result<Vec<u8>> {
    let (left, bottom) = (bounds.min.x + ORIGIN, bounds.min.y + ORIGIN);
    let (right, top) = (bounds.max.x + ORIGIN, bounds.max.y + ORIGIN);
    let viewport = bounds.padded(50.0);
    // 原生流先写无 RECORD 的板头，层栈、视图和显示配置必须位于后续 CR 分段。 / Native streams begin with a board header without RECORD, followed by separate CR-delimited stack, view, and display sections.
    let mut board = Record::default()
        .set("KIND", "Protel_Advanced_PCB")
        .set("VERSION", "5.01")
        .set("LAYER", "TOP")
        .set("LOCKED", "TRUE")
        .set("PRIMITIVELOCK", "TRUE")
        .set("POLYGONTYPE", "Polygon")
        .set("DISPLAYUNIT", 0)
        .set("LAYERSETSCOUNT", 1)
        .set("ISSHAPEBASED", "TRUE")
        .set("POLYGONOUTLINE", "FALSE")
        .set("MAINCONTOURVERTEXCOUNT", 5)
        .set("SHEETX", mil(left))
        .set("SHEETY", mil(bottom))
        .set("SHEETWIDTH", mil(bounds.width()))
        .set("SHEETHEIGHT", mil(bounds.height()))
        .set("SHOWSHEET", "FALSE")
        .set("LOCKSHEET", "TRUE")
        .set("DOTGRID", "TRUE")
        .set("SNAPGRIDSIZE", coordinate(5.0)?)
        .set("SNAPGRIDSIZEX", coordinate(5.0)?)
        .set("SNAPGRIDSIZEY", coordinate(5.0)?)
        .set("GRIDSIZE", "10mil");
    for (index, (x, y)) in [
        (left, bottom),
        (right, bottom),
        (right, top),
        (left, top),
        (left, bottom),
    ]
    .into_iter()
    .enumerate()
    {
        board = board
            .set(format!("KIND{index}"), 0)
            .set(format!("VX{index}"), mil(x))
            .set(format!("VY{index}"), mil(y))
            .set(format!("CX{index}"), "0mil")
            .set(format!("CY{index}"), "0mil")
            .set(format!("SA{index}"), 0)
            .set(format!("EA{index}"), 0)
            .set(format!("R{index}"), "0mil");
    }
    let mut layers = Record::new("Board");
    // 读取器按层号连续扫描，不能跳过未启用的内层配置。 / Readers scan layer numbers consecutively, so disabled inner-layer settings must not be omitted.
    for id in 1..=82 {
        let name = match id {
            1 => "Top Layer".into(),
            32 => "Bottom Layer".into(),
            33 => "Top Overlay".into(),
            34 => "Bottom Overlay".into(),
            35 => "Top Paste".into(),
            36 => "Bottom Paste".into(),
            37 => "Top Solder".into(),
            38 => "Bottom Solder".into(),
            55 => "Drill Guide".into(),
            56 => "Keep-Out Layer".into(),
            73 => "Drill Drawing".into(),
            74 => "Multi-Layer".into(),
            75 => "Connections".into(),
            57 => "Mechanical Layer".into(),
            58 => "Document Layer".into(),
            59 => "Top Assembly Layer".into(),
            60 => "Bottom Assembly Layer".into(),
            61 => "Component Model Layer".into(),
            62 => "Component Shape Layer".into(),
            63 => "Pin Floating Layer".into(),
            64 => "Component Marking Layer".into(),
            65 => "Pin Soldering Layer".into(),
            66..=72 => format!("Mechanical {}", id - 56),
            _ => format!("Layer {id}"),
        };
        layers = layers
            .set(format!("LAYER{id}NAME"), name)
            .set(format!("LAYER{id}PREV"), if id == 32 { 1 } else { 0 })
            .set(format!("LAYER{id}NEXT"), if id == 1 { 32 } else { 0 });
        if (57..=72).contains(&id) {
            layers = layers.set(
                format!("LAYER{id}MECHENABLED"),
                if id <= 65 { "TRUE" } else { "FALSE" },
            );
        }
    }
    layers = layers
        .set("LAYER1DIELHEIGHT", "62mil")
        .set("LAYER1DIELMATERIAL", "FR-4")
        .set("LAYER1DIELCONST", "4.8")
        .set("LAYER1COPTHICK", "1.4mil")
        .set("LAYER32COPTHICK", "1.4mil");
    let view = Record::new("Board")
        .set("CURRENT2D3DVIEWSTATE", "2D")
        .line()?;
    let viewport = Record::new("Board")
        .set("VP.LX", coordinate(viewport.min.x + ORIGIN)?)
        .set("VP.HX", coordinate(viewport.max.x + ORIGIN)?)
        .set("VP.LY", coordinate(viewport.min.y + ORIGIN)?)
        .set("VP.HY", coordinate(viewport.max.y + ORIGIN)?)
        .line()?;
    // 辅助机械图形保留在文件中，默认只显示铜层与丝印，避免遮挡焊盘和编号。 / Retain auxiliary mechanical graphics in the file while showing copper and overlays by default so pads and numbers remain visible.
    let hash = "SerializeLayerHash.Version=2,ClassName=TLayerHash";
    let visible = format!(
        "Signal.All~0_Signal.Include~{hash},16777217=1,16777248=1_Mechanical.All~0_Mechanical.Include~{hash}_Internal.All~0_Internal.Include~{hash}_Standard.All~0_Standard.Include~{hash},16973830=1,16973831=1,16973850=1_Dielectric.All~0"
    );
    let config = format!(
        "`RECORD=Board`CFG2D.PRIMDRAWMODE={}`CFG2D.CURRENTLAYER=TOP`CFG2D.SHOWPADNUMBERS=TRUE`CFG2D.SHOWPADNETS=FALSE`CFG2D.USETRANSPARENTLAYERS=FALSE`CFG2D.TOGGLELAYERS.SET={visible}",
        "0".repeat(23)
    );
    let display = Record::new("Board")
        .set("2DCONFIGTYPE", ".config_2dsimple")
        .set("2DCONFIGURATION", config)
        .line()?;
    native::property_sections(&[board.line()?, layers.line()?, view, viewport, display])
}

/// 写出实际 PCB 图元流，将自定义完整性统计独立存放以免干扰板记录。 / Write actual PCB primitive streams and store custom completeness metadata separately from board records.
pub(super) fn render(component: &Component) -> Result<Vec<u8>> {
    let mut bounds = Bounds::default();
    for pad in &component.pads {
        bounds.pad(pad);
    }
    for graphic in &component.graphics {
        bounds.graphic(graphic, false);
    }
    // EDA 对照文件在几何边界外每边增加 250 mil，板框不缩放封装。 / The EDA reference adds 250 mil on each side of the geometry bounds without rescaling the footprint.
    let board = bounds.padded(250.0);
    let component_record = Record::new("Component")
        .set("ID", 0)
        .set("LAYER", "TOP")
        .set("X", mil(ORIGIN))
        .set("Y", mil(ORIGIN))
        .set("ROTATION", 0)
        .set("LOCKED", "FALSE")
        .set("PATTERN", &component.footprint)
        .set("SOURCEDESIGNATOR", &component.designator)
        .set(
            "SOURCEUNIQUEID",
            unique_id(&format!("{}:part:0", component.id)),
        )
        .set("NAMEON", "FALSE")
        .set("COMMENTON", "FALSE")
        .set("LCSC_ID", &component.id)
        .set("SOURCE", SOURCE)
        .set("SOURCEURL", SOURCE_URL)
        .set("EASYEDAURL", EASYEDA_URL)
        .set("SOURCE_LICENSE", &component.source_license)
        .line()?;
    let mut streams = vec![("/FileHeaderSix".into(), file_header(&component.id)?)];
    // 旧识别流只保留固定的 UTF-16 前缀，完整 PCB 6 标识位于 FileHeaderSix。 / The legacy identification stream retains its fixed UTF-16 prefix; FileHeaderSix carries the complete PCB 6 identifier.
    let mut legacy = 19u32.to_le_bytes().to_vec();
    let prefix: Vec<_> = "PCB 5.0 Bi"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    legacy.extend(prefix);
    streams.push(("/FileHeader".into(), legacy));
    group(&mut streams, "Board6", vec![board_record(board)?])?;
    group(
        &mut streams,
        "Components6",
        vec![properties(&component_record)?],
    )?;
    group(
        &mut streams,
        "Pads6",
        component
            .pads
            .iter()
            .map(pad_record)
            .collect::<Result<_>>()?,
    )?;
    let (mut tracks, mut arcs, mut regions, mut shapes, mut texts) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for graphic in &component.graphics {
        match &graphic.shape {
            Shape::Path { segments, filled } => {
                if *filled {
                    let (logical, shape) = region_records(segments, &graphic.layer)?;
                    regions.push(logical);
                    shapes.push(shape);
                } else {
                    for segment in segments {
                        let (kind, record) =
                            segment_record(segment, &graphic.layer, graphic.width)?;
                        if kind == 4 {
                            tracks.push(record);
                        } else {
                            arcs.push(record);
                        }
                    }
                }
            }
            Shape::Ellipse { .. } => anyhow::bail!("封装椭圆必须先转换成圆弧路径"),
            Shape::Text {
                at,
                text,
                rotation,
                size,
            } => texts.push(Text {
                at: at.offset(ORIGIN, ORIGIN),
                text,
                layer: &graphic.layer,
                height: *size,
                rotation: *rotation,
            }),
        }
    }
    let record_count =
        3 + component.pads.len() + tracks.len() + arcs.len() + shapes.len() + texts.len();
    let mut wide_strings = Vec::new();
    let mut text_records = Vec::new();
    for (index, text) in texts.iter().enumerate() {
        let index = u32::try_from(index)?;
        text_records.push(text_record(text, index)?);
        let utf16: Vec<_> = text
            .text
            .encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        let mut entry = index.to_le_bytes().to_vec();
        entry.extend(block(&utf16)?);
        wide_strings.push(entry);
    }
    for (name, records) in [
        ("Tracks6", tracks),
        ("Arcs6", arcs),
        ("Regions6", regions),
        ("ShapeBasedRegions6", shapes),
        ("Texts6", text_records),
        ("WideStrings6", wide_strings),
    ] {
        group(&mut streams, name, records)?;
    }
    for name in [
        "Nets6",
        "Vias6",
        "Fills6",
        "Rules6",
        "Classes6",
        "Polygons6",
        "ComponentBodies6",
        "Dimensions6",
        "Coordinates6",
        "Connections6",
        "Models",
    ] {
        group(&mut streams, name, Vec::new())?;
    }
    let footer = Record::new("Board")
        .set("LCSC_FORMAT_VERSION", 2)
        .set("LCSC_PCB_LAYOUT_VERSION", LAYOUT_VERSION)
        .set("LCSC_ID", &component.id)
        .set("LCSC_SOURCE_PIN_COUNT", component.pin_count())
        .set("LCSC_SOURCE_PAD_COUNT", component.pads.len())
        .set("LCSC_EXPORT_RECORD_COUNT", record_count)
        .set("LCSC_EXPORT_COMPLETE", "TRUE")
        .line()?;
    streams.push(("/LcscDownloader".into(), properties(&footer)?));
    native::compound(streams)
}
