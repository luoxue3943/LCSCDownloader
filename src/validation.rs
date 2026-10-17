//! 校验原生文档流、实际图元及跨文档编号一致性。 / Validate native document streams, actual primitives, and cross-document identifier consistency.
use anyhow::{Context, Result, ensure};
use std::collections::{BTreeMap, BTreeSet};

pub type Properties = BTreeMap<String, String>;
/// 解析文档记录，拒绝重复字段并优先采用 UTF-8 扩展值。 / Parse document records, reject duplicate fields, and prefer UTF-8 extension values.
pub fn records(bytes: &[u8]) -> Result<Vec<Properties>> {
    crate::altium::native::records(bytes)?
        .into_iter()
        .map(|bytes| property_record(&bytes))
        .collect()
}

/// 解析单条属性记录，供文档记录与板配置分段共用严格的字段检查。 / Parse one property record with strict field checks shared by document records and board configuration sections.
pub(crate) fn property_record(bytes: &[u8]) -> Result<Properties> {
    let line = std::str::from_utf8(bytes)
        .context("Doc 属性编码错误")?
        .trim_end();
    ensure!(line.starts_with('|'), "Doc 记录没有正确的起始标识");
    let mut record = Properties::new();
    for field in line.split('|').skip(1) {
        if field.is_empty() {
            continue;
        }
        let (key, value) = field.split_once('=').context("Doc 字段没有等号")?;
        ensure!(!record.contains_key(key), "Doc 存在重复字段 {key}");
        record.insert(key.to_owned(), value.to_owned());
    }
    // 用 UTF-8 扩展覆盖兼容值，恢复非 ASCII 字符的原文。 / Override compatibility values with UTF-8 extensions to restore the original non-ASCII text.
    let utf8: Vec<_> = record
        .iter()
        .filter_map(|(key, value)| {
            key.strip_prefix("%UTF8%")
                .map(|k| (k.to_owned(), value.clone()))
        })
        .collect();
    for (key, value) in utf8 {
        record.insert(key, value);
    }
    Ok(record)
}

/// 读取记录中的字符串属性，属性缺失时返回空串。 / Read a string property from a record, returning an empty string when absent.
fn value<'a>(r: &'a Properties, key: &str) -> &'a str {
    r.get(key).map(String::as_str).unwrap_or_default()
}

/// 将必需属性解析为无符号计数，失败时标明属性名。 / Parse a required property as an unsigned count, naming the property on failure.
fn count(r: &Properties, key: &str) -> Result<usize> {
    value(r, key)
        .parse()
        .with_context(|| format!("缺少有效的 {key}"))
}

/// 校验尺寸字段为有限正数，并允许 mil 单位后缀。 / Validate a dimension as finite and positive, allowing a mil suffix.
fn positive(r: &Properties, key: &str) -> Result<()> {
    let n: f64 = value(r, key)
        .trim_end_matches("mil")
        .parse()
        .with_context(|| format!("无效尺寸 {key}"))?;
    ensure!(n.is_finite() && n > 0.0, "尺寸 {key} 必须大于零");
    Ok(())
}

/// 解析并校验有限数值，允许 mil 单位后缀。 / Parse and validate a finite number, allowing a mil suffix.
fn finite(r: &Properties, key: &str) -> Result<f64> {
    let n: f64 = value(r, key)
        .trim_end_matches("mil")
        .parse()
        .with_context(|| format!("无效数值 {key}"))?;
    ensure!(n.is_finite(), "字段 {key} 不是有限数值");
    Ok(n)
}

/// 单独验证原理图的身份、图元与封装模型，不要求磁盘上存在 PcbDoc。 / Validate schematic identity, primitives, and footprint models without requiring a PcbDoc on disk.
pub fn validate_schematic(schematic: &[u8], model: &str, id: &str) -> Result<()> {
    let sch = records(schematic)?;
    ensure!(
        sch.len() > 3
            && value(&sch[0], "HEADER")
                == "Protel for Windows - Schematic Capture Binary File Version 5.0",
        "SchDoc 格式标识错误"
    );
    ensure!(
        value(sch.last().unwrap(), "HEADER") == "Icon storage",
        "SchDoc 结尾缺失或文件被截断"
    );
    let header = &sch[0];
    let sch = &sch[1..sch.len() - 1];
    ensure!(
        count(header, "WEIGHT")? == sch.len(),
        "SchDoc 记录数量不完整"
    );
    ensure!(value(&sch[0], "RECORD") == "31", "SchDoc 没有图纸配置");
    // 布局版本参与缓存判断，使旧版显示参数随重新下载一起更新。 / Include the layout version in cache checks so downloads refresh legacy presentation settings.
    ensure!(
        sch.iter().any(|r| {
            value(r, "NAME") == "LCSC_SHEET_LAYOUT_VERSION"
                && value(r, "TEXT") == crate::altium::LAYOUT_VERSION
        }),
        "SchDoc 图纸布局需要更新，请重新下载"
    );
    let components: Vec<_> = sch
        .iter()
        .enumerate()
        .filter(|(_, r)| value(r, "RECORD") == "1")
        .collect();
    ensure!(!components.is_empty(), "SchDoc 没有元件");
    let mut parts = BTreeSet::new();
    for (_, component) in &components {
        ensure!(
            value(component, "LIBREFERENCE") == model,
            "SchDoc 型号不匹配"
        );
        parts.insert(count(component, "CURRENTPARTID")?);
        ensure!(
            count(component, "PARTCOUNT")? == components.len() + 1,
            "SchDoc 多单元数量不完整"
        );
    }
    ensure!(parts.len() == components.len(), "SchDoc 多单元编号重复");
    for index in 1..=parts.len() {
        ensure!(parts.contains(&index), "SchDoc 缺少子单元 {index}");
    }
    let pins: Vec<_> = sch.iter().filter(|r| value(r, "RECORD") == "2").collect();
    ensure!(!pins.is_empty(), "SchDoc 没有引脚");
    for pin in &pins {
        let owner = count(pin, "OWNERINDEX")?;
        let component = sch.get(owner).context("引脚父对象索引越界")?;
        ensure!(
            value(component, "RECORD") == "1"
                && value(pin, "OWNERPARTID") == value(component, "CURRENTPARTID"),
            "引脚所属单元不匹配"
        );
        ensure!(!value(pin, "DESIGNATOR").is_empty(), "引脚没有编号");
        positive(pin, "PINLENGTH")?;
        finite(pin, "LOCATION.X")?;
        finite(pin, "LOCATION.Y")?;
        ensure!(
            count(pin, "ELECTRICAL")? == 4,
            "兼容导出的引脚类型应为 Passive"
        );
        ensure!(
            count(pin, "PINCONGLOMERATE")? <= u8::MAX as usize,
            "引脚显示标志超出范围"
        );
    }
    for (index, _) in sch
        .iter()
        .enumerate()
        .filter(|(_, record)| value(record, "RECORD") == "2")
    {
        let source_type = sch
            .iter()
            .find(|record| {
                value(record, "NAME") == "SourceElectricalType"
                    && count(record, "OWNERINDEX").ok() == Some(index)
            })
            .context("引脚没有保留源电气类型")?;
        ensure!(count(source_type, "TEXT")? <= 7, "源引脚电气类型无效");
    }
    let expected_pins = sch
        .iter()
        .find(|r| value(r, "NAME") == "LCSC_SOURCE_PIN_COUNT")
        .context("缺少源引脚统计")?;
    ensure!(
        count(expected_pins, "TEXT")? == pins.len(),
        "SchDoc 引脚丢失"
    );
    ensure!(
        sch.iter()
            .any(|r| value(r, "NAME") == "LCSC_ID" && value(r, "TEXT") == id),
        "SchDoc 器件编号不匹配"
    );
    let pin_ids: BTreeSet<_> = pins.iter().map(|p| value(p, "DESIGNATOR")).collect();
    for (owner, _) in &components {
        let footprint = sch
            .iter()
            .find(|record| {
                value(record, "NAME") == "Footprint"
                    && count(record, "OWNERINDEX").ok() == Some(*owner)
            })
            .context("原理图缺少封装名称参数")?;
        ensure!(!value(footprint, "TEXT").is_empty(), "原理图封装名称为空");
        let (list_index, _) = sch
            .iter()
            .enumerate()
            .find(|(_, record)| {
                value(record, "RECORD") == "44" && count(record, "OWNERINDEX").ok() == Some(*owner)
            })
            .context("原理图缺少封装模型列表")?;
        let (model_index, implementation) = sch
            .iter()
            .enumerate()
            .find(|(_, record)| {
                value(record, "RECORD") == "45"
                    && count(record, "OWNERINDEX").ok() == Some(list_index)
                    && value(record, "MODELTYPE") == "PCBLIB"
            })
            .context("原理图没有真正的 PCB 封装模型")?;
        ensure!(
            value(implementation, "MODELNAME") == value(footprint, "TEXT")
                && value(implementation, "ISCURRENT") == "T",
            "封装模型与 PCB 不匹配"
        );
        let (mapping_index, _) = sch
            .iter()
            .enumerate()
            .find(|(_, record)| {
                value(record, "RECORD") == "46"
                    && count(record, "OWNERINDEX").ok() == Some(model_index)
            })
            .context("封装模型没有引脚映射列表")?;
        let maps: Vec<_> = sch
            .iter()
            .filter(|record| {
                value(record, "RECORD") == "47"
                    && count(record, "OWNERINDEX").ok() == Some(mapping_index)
            })
            .collect();
        let mut mapped = BTreeSet::new();
        for mapping in maps {
            ensure!(
                count(mapping, "DESIMPCOUNT")? == 1
                    && value(mapping, "DESINTF") == value(mapping, "DESIMP0"),
                "封装引脚映射不一致"
            );
            ensure!(mapped.insert(value(mapping, "DESINTF")), "封装引脚映射重复");
        }
        ensure!(mapped == pin_ids, "封装模型的引脚映射不完整");
        ensure!(
            sch.iter().any(|record| value(record, "RECORD") == "48"
                && count(record, "OWNERINDEX").ok() == Some(model_index)),
            "封装模型缺少参数容器"
        );
    }
    Ok(())
}

/// 单独验证 PCB 的身份、布局与焊盘，不要求磁盘上存在 SchDoc。 / Validate PCB identity, layout, and pads without requiring a SchDoc on disk.
pub fn validate_pcb(pcb: &[u8], id: &str) -> Result<()> {
    let pcb = records(pcb)?;
    ensure!(
        pcb.len() > 3
            && value(&pcb[0], "RECORD") == "Board"
            && value(&pcb[0], "KIND") == "Protel_Advanced_PCB",
        "PcbDoc 格式标识错误"
    );
    let footer = pcb.last().unwrap();
    ensure!(
        value(footer, "LCSC_EXPORT_COMPLETE") == "TRUE"
            && value(footer, "LCSC_ID") == id
            && value(footer, "LCSC_FORMAT_VERSION") == "2"
            && value(footer, "LCSC_PCB_LAYOUT_VERSION") == crate::altium::LAYOUT_VERSION,
        "PcbDoc 结尾缺失或编号错误"
    );
    ensure!(
        count(footer, "LCSC_EXPORT_RECORD_COUNT")? == pcb.len(),
        "PcbDoc 图元记录丢失"
    );
    let component = pcb
        .iter()
        .find(|r| value(r, "RECORD") == "Component")
        .context("PcbDoc 没有封装");
    let component = component?;
    ensure!(
        !value(component, "PATTERN").is_empty() && value(component, "LCSC_ID") == id,
        "PcbDoc 缺少实际封装名称或编号不匹配"
    );
    let pads: Vec<_> = pcb.iter().filter(|r| value(r, "RECORD") == "Pad").collect();
    ensure!(
        !pads.is_empty() && pads.len() == count(footer, "LCSC_SOURCE_PAD_COUNT")?,
        "PcbDoc 焊盘丢失"
    );
    for pad in &pads {
        ensure!(
            value(pad, "COMPONENT") == value(component, "ID"),
            "焊盘没有关联到封装"
        );
        positive(pad, "XSIZE")?;
        positive(pad, "YSIZE")?;
        finite(pad, "X")?;
        finite(pad, "Y")?;
        finite(pad, "ROTATION")?;
        ensure!(finite(pad, "HOLESIZE")? >= 0.0, "钻孔尺寸无效");
    }
    Ok(())
}

/// 两份文档同时存在时追加源数量、编号与实际封装名称的交叉检查。 / Cross-check source counts, identifiers, and actual footprint names when both documents are present.
pub fn validate_documents(schematic: &[u8], pcb: &[u8], model: &str, id: &str) -> Result<()> {
    validate_schematic(schematic, model, id)?;
    validate_pcb(pcb, id)?;
    let sch = records(schematic)?;
    let sch = &sch[1..sch.len() - 1];
    let pcb = records(pcb)?;
    let footer = pcb.last().context("PCB 缺少结束记录")?;
    let component = pcb
        .iter()
        .find(|r| value(r, "RECORD") == "Component")
        .context("PCB 缺少封装")?;
    let pins: Vec<_> = sch.iter().filter(|r| value(r, "RECORD") == "2").collect();
    let pads: Vec<_> = pcb.iter().filter(|r| value(r, "RECORD") == "Pad").collect();
    ensure!(
        pins.len() == count(footer, "LCSC_SOURCE_PIN_COUNT")?,
        "两个文档的源引脚统计不一致"
    );
    let expected_pads = sch
        .iter()
        .find(|r| value(r, "NAME") == "LCSC_SOURCE_PAD_COUNT")
        .context("缺少源焊盘统计")?;
    ensure!(
        pads.len() == count(expected_pads, "TEXT")?,
        "两个文档的源焊盘统计不一致"
    );
    let pin_ids: BTreeSet<_> = pins.iter().map(|p| value(p, "DESIGNATOR")).collect();
    let pad_ids: BTreeSet<_> = pads
        .iter()
        .map(|p| value(p, "NAME"))
        .filter(|v| !v.is_empty())
        .collect();
    ensure!(pin_ids == pad_ids, "两个文档的引脚与焊盘编号不对应");
    for (owner, _) in sch
        .iter()
        .enumerate()
        .filter(|(_, r)| value(r, "RECORD") == "1")
    {
        let footprint = sch
            .iter()
            .find(|r| value(r, "NAME") == "Footprint" && count(r, "OWNERINDEX").ok() == Some(owner))
            .context("原理图缺少封装名称")?;
        ensure!(
            value(footprint, "TEXT") == value(component, "PATTERN"),
            "原理图封装名称与 PCB 实际封装不一致"
        );
    }
    Ok(())
}

/// 根据实际选中的文档执行独立或配对校验，STEP 单选不触发 Doc 校验。 / Validate selected documents individually or as a pair without checking Docs for STEP-only requests.
pub fn validate_selected(
    schematic: Option<&[u8]>,
    pcb: Option<&[u8]>,
    model: &str,
    id: &str,
) -> Result<()> {
    match (schematic, pcb) {
        (Some(sch), Some(pcb)) => validate_documents(sch, pcb, model, id),
        (Some(sch), None) => validate_schematic(sch, model, id),
        (None, Some(pcb)) => validate_pcb(pcb, id),
        (None, None) => Ok(()),
    }
}

/// 校验 STEP 的交换文件边界及必要段，拒绝错误页面和明显截断的数据。 / Validate STEP exchange-file boundaries and required sections, rejecting error pages and visibly truncated data.
pub fn validate_step(bytes: &[u8]) -> Result<()> {
    let bytes = bytes
        .strip_prefix(&[0xef, 0xbb, 0xbf])
        .unwrap_or(bytes)
        .trim_ascii();
    ensure!(
        bytes.starts_with(b"ISO-10303-21;") && bytes.ends_with(b"END-ISO-10303-21;"),
        "STEP 文件标识错误或数据不完整"
    );
    for token in [b"HEADER;".as_slice(), b"FILE_SCHEMA", b"DATA;", b"ENDSEC;"] {
        ensure!(
            bytes.windows(token.len()).any(|part| part == token),
            "STEP 文件缺少必要的数据段"
        );
    }
    ensure!(
        bytes
            .windows(2)
            .any(|part| part[0] == b'#' && part[1].is_ascii_digit()),
        "STEP 文件没有模型实体"
    );
    Ok(())
}
