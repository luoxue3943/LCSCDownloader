use super::{
    EASYEDA_URL, LAYOUT_VERSION, Record, SOURCE, SOURCE_URL, arc_angles, layout::Bounds, native,
    unique_id,
};
use crate::model::*;
use anyhow::{Result, ensure};
use std::collections::BTreeSet;

/// 创建关联父对象及子单元的原理图记录。 / Create a schematic record linked to its owner and part.
fn owned(kind: u32, owner: usize, part: usize) -> Record {
    Record::new(kind)
        .set("OWNERINDEX", owner)
        .set("OWNERPARTID", part)
        .set("OWNERPARTDISPLAYMODE", 0)
        .set("ISNOTACCESIBLE", "T")
}

/// 计算引脚两端及符号图形的实际范围，空子单元回退为原点。 / Compute actual extents of both pin endpoints and symbol graphics, falling back to the origin for empty parts.
fn bounds(part: &SymbolPart) -> Bounds {
    let mut bounds = Bounds::default();
    for pin in &part.pins {
        let angle = pin.inward_angle.to_radians();
        bounds.include(pin.hot);
        bounds.include(
            pin.hot
                .offset(pin.length * angle.cos(), pin.length * angle.sin()),
        );
    }
    for graphic in &part.graphics {
        bounds.graphic(graphic, true);
    }
    if !bounds.min.x.is_finite() {
        bounds.include(Point { x: 0.0, y: 0.0 });
    }
    bounds
}

/// 写入可被模型面板识别的封装模型及引脚映射，不伪造不存在的库文件。 / Write a footprint model and pin mappings recognized by the model panel without inventing a nonexistent library file.
fn footprint_model(records: &mut Vec<Vec<u8>>, component: &Component, owner: usize) -> Result<()> {
    let list = records.len();
    records.push(
        Record::new(44)
            .set("OWNERINDEX", owner)
            .set("OWNERPARTID", -1)
            .line()?,
    );
    let model = records.len();
    records.push(
        Record::new(45)
            .set("OWNERINDEX", list)
            .set("OWNERPARTID", -1)
            .set("MODELNAME", &component.footprint)
            .set("MODELTYPE", "PCBLIB")
            .set("DESCRIPTION", "PCB footprint")
            .set("DATAFILECOUNT", 0)
            .set("ISCURRENT", "T")
            .set("INTEGRATEDMODEL", "F")
            .set("DATABASEMODEL", "F")
            .set(
                "UNIQUEID",
                unique_id(&format!("{}:model:{owner}", component.id)),
            )
            .line()?,
    );
    let mappings = records.len();
    records.push(
        Record::new(46)
            .set("OWNERINDEX", model)
            .set("OWNERPARTID", -1)
            .line()?,
    );
    let pins: BTreeSet<_> = component
        .parts
        .iter()
        .flat_map(|part| &part.pins)
        .map(|pin| pin.number.as_str())
        .collect();
    for number in pins {
        records.push(
            Record::new(47)
                .set("OWNERINDEX", mappings)
                .set("OWNERPARTID", -1)
                .set("DESINTF", number)
                .set("DESIMPCOUNT", 1)
                .set("DESIMP0", number)
                .set("ISTRIVIAL", "T")
                .line()?,
        );
    }
    records.push(
        Record::new(48)
            .set("OWNERINDEX", model)
            .set("OWNERPARTID", -1)
            .line()?,
    );
    Ok(())
}

/// 布局全部符号子单元并写出带来源及完整性统计的 SchDoc。 / Lay out all symbol parts and write a SchDoc with provenance and completeness counts.
pub(super) fn render(component: &Component) -> Result<Vec<u8>> {
    let bounds: Vec<_> = component.parts.iter().map(bounds).collect();
    let widths: Vec<_> = bounds.iter().map(|b| b.width()).collect();
    let heights: Vec<_> = bounds.iter().map(|b| b.height()).collect();
    let gap = 40.0;
    let content_width = widths.iter().sum::<f64>() + gap * widths.len().saturating_sub(1) as f64;
    let content_height = heights.iter().copied().fold(0.0, f64::max);
    // EDA 实际文件使用 5000 × 4000 mil 画布，较大的多单元符号再扩展边界。 / Actual EDA files use a 5000 by 4000 mil canvas, expanded only when larger multipart symbols need more space.
    let mut content = Bounds::default();
    content.include(Point { x: 0.0, y: 0.0 });
    content.include(Point {
        x: content_width,
        y: content_height,
    });
    let sheet = content.frame(
        1.25,
        1.0,
        500.0f64.max(content_width + 80.0),
        400.0f64.max(content_height + 80.0),
    );
    let (sheet_x, sheet_y) = (sheet.width(), sheet.height());
    let mut records = vec![
        Record::new(31)
            .set("FONTIDCOUNT", 2)
            .set("SIZE1", 10)
            .set("FONTNAME1", "Arial")
            .set("SIZE2", 8)
            .set("FONTNAME2", "Arial")
            .set("USEMBCS", "T")
            .set("ISBOC", "T")
            .set("SHEETSTYLE", 0)
            .set("USECUSTOMSHEET", "T")
            .coord("CUSTOMX", sheet_x)
            .coord("CUSTOMY", sheet_y)
            .set("SYSTEMFONT", 1)
            .set("AREACOLOR", 16317695)
            .set("BORDERON", "F")
            .set("TITLEBLOCKON", "F")
            .set("REFERENCEZONESON", "F")
            .set("HOTSPOTGRIDON", "T")
            .set("HOTSPOTGRIDSIZE", 4)
            .set("SNAPGRIDON", "T")
            .set("SNAPGRIDSIZE", 10)
            .set("VISIBLEGRIDON", "T")
            .set("VISIBLEGRIDSIZE", 10)
            .set("DISPLAY_UNIT", 4)
            .line()?,
    ];
    let mut cursor_x = (sheet_x - content_width) / 2.0;
    for (part_index, (part, bounds)) in component.parts.iter().zip(bounds).enumerate() {
        let part_id = part_index + 1;
        let owner = records.len();
        // 平移量对齐 EDA 示例中的 100 mil 吸附网格，保留图元自身的相对坐标。 / Align translations to the 100 mil snap grid in the EDA sample while preserving relative primitive coordinates.
        let offset = Point {
            x: ((cursor_x - bounds.min.x) / 10.0).round() * 10.0,
            y: (((sheet_y - heights[part_index]) / 2.0 - bounds.min.y) / 10.0).round() * 10.0,
        };
        cursor_x += widths[part_index] + gap;
        let uid = unique_id(&format!("{}:part:{part_index}", component.id));
        records.push(
            Record::new(1)
                .set("LIBREFERENCE", &component.model)
                .set("COMPONENTDESCRIPTION", &component.description)
                .set("PARTCOUNT", component.parts.len() + 1)
                .set("DISPLAYMODECOUNT", 1)
                .set("OWNERPARTID", -1)
                .set("INDEXINSHEET", owner)
                .at(offset)
                .set("CURRENTPARTID", part_id)
                .set("ORIENTATION", 0)
                .set("UNIQUEID", uid)
                .set("DESIGNITEMID", &component.model)
                .set("ALLPINCOUNT", component.pin_count())
                .line()?,
        );
        for pin in &part.pins {
            // 按目标格式转换引脚定位端与方向，保持连接端点不变。 / Convert the pin anchor and direction for the target format while preserving its connection endpoint.
            let angle = pin.inward_angle.to_radians();
            let body = pin
                .hot
                .offset(pin.length * angle.cos(), pin.length * angle.sin())
                .offset(offset.x, offset.y);
            let orientation = ((pin.inward_angle + 180.0).rem_euclid(360.0) / 90.0).round() as u32;
            // 保留 EDA 实际记录的 0x20 基值，电气类型单独按 npnp 的被动引脚规则导出。 / Preserve the 0x20 base seen in actual EDA records and export electrical types separately using npnp's passive-pin rule.
            let flags = 32
                | orientation
                | if pin.hidden { 4 } else { 0 }
                | if pin.show_name { 8 } else { 0 }
                | if pin.show_number { 16 } else { 0 };
            let pin_owner = records.len();
            records.push(
                owned(2, owner, part_id)
                    .set("ELECTRICAL", 4)
                    .set("PINCONGLOMERATE", flags)
                    .coord("PINLENGTH", pin.length)
                    .at(body)
                    .set("NAME", &pin.name)
                    .set("DESIGNATOR", &pin.number)
                    .set("ISHIDDEN", if pin.hidden { "T" } else { "F" })
                    .set("SYMBOL_INNEREDGE", if pin.clock { 3 } else { 0 })
                    .set("SYMBOL_OUTEREDGE", u32::from(pin.inverted))
                    .set("SYMBOL_INNER", 0)
                    .set("SYMBOL_OUTER", 0)
                    .set("COLOR", 136)
                    .set("NAME_CUSTOMFONTID", 2)
                    .set("DESIGNATOR_CUSTOMFONTID", 2)
                    .set("PINNAME_POSITIONCONGLOMERATE", 16)
                    .set("PINDESIGNATOR_POSITIONCONGLOMERATE", 16)
                    .set("NAME_CUSTOMCOLOR", 0)
                    .set("DESIGNATOR_CUSTOMCOLOR", 0)
                    .line()?,
            );
            // 保留源电气类型，避免兼容导出规则覆盖原始库信息。 / Retain the source electrical type so compatibility export rules do not discard original library information.
            records.push(
                Record::new(41)
                    .set("OWNERINDEX", pin_owner)
                    .set("OWNERPARTID", part_id)
                    .at(body)
                    .set("NAME", "SourceElectricalType")
                    .set("TEXT", pin.electrical)
                    .set("ISHIDDEN", "T")
                    .line()?,
            );
        }
        for graphic in &part.graphics {
            match &graphic.shape {
                Shape::Path { segments, filled } => {
                    ensure!(!filled, "尚不支持填充的符号路径");
                    for segment in segments {
                        let record = match segment {
                            Segment::Line { start, end } => owned(13, owner, part_id)
                                .at(start.offset(offset.x, offset.y))
                                .coord("CORNER.X", end.x + offset.x)
                                .coord("CORNER.Y", end.y + offset.y),
                            Segment::Arc { .. } => {
                                let (center, r, a, b) = arc_angles(segment).unwrap();
                                owned(12, owner, part_id)
                                    .at(center.offset(offset.x, offset.y))
                                    .coord("RADIUS", r)
                                    .set("STARTANGLE", super::decimal(a))
                                    .set("ENDANGLE", super::decimal(b))
                            }
                        };
                        records.push(record.set("COLOR", 160).set("LINEWIDTH", 1).line()?);
                    }
                }
                Shape::Ellipse {
                    center,
                    rx,
                    ry,
                    filled,
                } => records.push(
                    owned(8, owner, part_id)
                        .at(center.offset(offset.x, offset.y))
                        .coord("RADIUS", *rx)
                        .coord("SECONDARYRADIUS", *ry)
                        .set("LINEWIDTH", 1)
                        .set("COLOR", 160)
                        .set("ISSOLID", if *filled { "T" } else { "F" })
                        .line()?,
                ),
                Shape::Text {
                    at, text, rotation, ..
                } => {
                    ensure!(
                        (rotation / 90.0 - (rotation / 90.0).round()).abs() < 1e-6,
                        "仅支持正交符号文字"
                    );
                    records.push(
                        owned(4, owner, part_id)
                            .at(at.offset(offset.x, offset.y))
                            .set("TEXT", text)
                            .set("FONTID", 1)
                            .set("JUSTIFICATION", 4)
                            .set(
                                "ORIENTATION",
                                (rotation.rem_euclid(360.0) / 90.0).round() as u32,
                            )
                            .set("COLOR", 128)
                            .line()?,
                    );
                }
            }
        }
        let label = offset.offset(bounds.min.x, bounds.max.y + 15.0);
        records.push(
            owned(34, owner, part_id)
                .at(label)
                .set("COLOR", 8388608)
                .set("FONTID", 1)
                .set("TEXT", &component.designator)
                .set("NAME", "Designator")
                .set("READONLYSTATE", 1)
                .set("ISHIDDEN", "T")
                .line()?,
        );
        let mut parameters = component.parameters.clone();
        for (name, value) in [
            ("Comment", component.model.as_str()),
            ("LCSC_ID", component.id.as_str()),
            ("Footprint", component.footprint.as_str()),
            ("Source", SOURCE),
            ("SourceURL", SOURCE_URL),
            ("EasyEDAURL", EASYEDA_URL),
            ("SourceLicense", component.source_license.as_str()),
        ] {
            parameters.insert(name.to_owned(), value.to_owned());
        }
        for (name, value) in parameters {
            records.push(
                Record::new(41)
                    .set("OWNERINDEX", owner)
                    .set("OWNERPARTID", -1)
                    .at(label.offset(0.0, 12.0))
                    .set("FONTID", 1)
                    .set("COLOR", 8388608)
                    .set("NAME", name)
                    .set("TEXT", value)
                    .set("ISHIDDEN", "T")
                    .line()?,
            );
        }
        footprint_model(&mut records, component, owner)?;
    }
    // 保存源数量统计，使已有输出能够重新检查完整性。 / Retain source counts so existing output can be checked again for completeness.
    for (name, value) in [
        ("LCSC_SOURCE_PIN_COUNT", component.pin_count().to_string()),
        ("LCSC_SOURCE_PAD_COUNT", component.pads.len().to_string()),
        ("LCSC_SHEET_LAYOUT_VERSION", LAYOUT_VERSION.to_owned()),
    ] {
        records.push(
            Record::new(41)
                .set("OWNERINDEX", -1)
                .set("OWNERPARTID", -1)
                .set("NAME", name)
                .set("TEXT", value)
                .set("ISHIDDEN", "T")
                .line()?,
        );
    }
    let header = Record::default()
        .set(
            "HEADER",
            "Protel for Windows - Schematic Capture Binary File Version 5.0",
        )
        .set("WEIGHT", records.len())
        .set("MINORVERSION", 2)
        .set("UNIQUEID", unique_id(&component.id))
        .line()?;
    let mut bytes = native::properties(&header)?;
    for record in records {
        bytes.extend(native::properties(&record)?);
    }
    let storage = native::properties(
        &Record::default()
            .set("HEADER", "Icon storage")
            .set("WEIGHT", 0)
            .line()?,
    )?;
    native::compound(vec![
        ("/FileHeader".into(), bytes),
        ("/Storage".into(), storage),
    ])
}
