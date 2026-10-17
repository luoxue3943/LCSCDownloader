//! 根据实际图元范围计算画布和板框，避免源坐标原点影响居中。 / Fit canvases and board outlines to actual primitives without letting the source origin affect centering.
use crate::model::{Graphic, Pad, Point, Segment, Shape};

#[derive(Clone, Copy)]
pub(super) struct Bounds {
    pub min: Point,
    pub max: Point,
}

impl Default for Bounds {
    /// 使用空范围而非坐标原点初始化，避免偏移模型产生虚假的留白。 / Initialize an empty extent instead of anchoring it at the origin, avoiding false margins for offset models.
    fn default() -> Self {
        Self {
            min: Point {
                x: f64::INFINITY,
                y: f64::INFINITY,
            },
            max: Point {
                x: f64::NEG_INFINITY,
                y: f64::NEG_INFINITY,
            },
        }
    }
}

impl Bounds {
    /// 合并一个有效模型点的范围。 / Include a valid model point in the extent.
    pub fn include(&mut self, point: Point) {
        self.min.x = self.min.x.min(point.x);
        self.min.y = self.min.y.min(point.y);
        self.max.x = self.max.x.max(point.x);
        self.max.y = self.max.y.max(point.y);
    }

    /// 返回水平跨度，空范围返回零。 / Return the horizontal span, or zero for an empty extent.
    pub fn width(self) -> f64 {
        (self.max.x - self.min.x).max(0.0)
    }

    /// 返回垂直跨度，空范围返回零。 / Return the vertical span, or zero for an empty extent.
    pub fn height(self) -> f64 {
        (self.max.y - self.min.y).max(0.0)
    }

    /// 返回几何中心，空范围回退到坐标原点。 / Return the geometric center, falling back to the origin for an empty extent.
    pub fn center(self) -> Point {
        if self.min.x.is_finite() {
            Point {
                x: (self.min.x + self.max.x) / 2.0,
                y: (self.min.y + self.max.y) / 2.0,
            }
        } else {
            Point { x: 0.0, y: 0.0 }
        }
    }

    /// 保持内容中心并按比例及最小尺寸生成固定宽高比的外框。 / Generate a frame with a fixed aspect ratio, proportional padding, and minimum dimensions around the content center.
    pub fn frame(self, aspect: f64, scale: f64, min_width: f64, min_height: f64) -> Self {
        let width = (self.width() * scale).max(min_width);
        let height = (self.height() * scale).max(min_height).max(width / aspect);
        let width = width.max(height * aspect);
        let center = self.center();
        Self {
            min: center.offset(-width / 2.0, -height / 2.0),
            max: center.offset(width / 2.0, height / 2.0),
        }
    }

    /// 在原范围四周增加等宽留白，保持内容尺寸及外框原有宽高比的自然变化。 / Add equal margins around the original extent without rescaling its contents.
    pub fn padded(self, margin: f64) -> Self {
        Self {
            min: self.min.offset(-margin, -margin),
            max: self.max.offset(margin, margin),
        }
    }

    /// 纳入直线端点及圆弧扫过的极值点，避免局部圆弧被当作整圆。 / Include line endpoints and arc extrema within the sweep instead of treating partial arcs as full circles.
    fn segment(&mut self, segment: &Segment) {
        self.include(segment.start());
        self.include(segment.end());
        if let Segment::Arc {
            start,
            center,
            sweep,
            ..
        } = *segment
        {
            let radius = (start.x - center.x).hypot(start.y - center.y);
            let angle = (start.y - center.y).atan2(start.x - center.x).to_degrees();
            for target in [0.0f64, 90.0, 180.0, 270.0] {
                let distance = if sweep >= 0.0 {
                    (target - angle).rem_euclid(360.0)
                } else {
                    (angle - target).rem_euclid(360.0)
                };
                if distance <= sweep.abs() + 1e-6 {
                    self.include(center.offset(
                        radius * target.to_radians().cos(),
                        radius * target.to_radians().sin(),
                    ));
                }
            }
        }
    }

    /// 纳入旋转后的文字包围框，按字号保守预留字符宽度。 / Include rotated text bounds with conservative character widths derived from the font size.
    fn text(&mut self, at: Point, text: &str, rotation: f64, size: f64) {
        let width = text
            .chars()
            .map(|c| if c.is_ascii() { 0.75 } else { 1.0 })
            .sum::<f64>()
            * size;
        let (sin, cos) = rotation.to_radians().sin_cos();
        for (x, y) in [
            (0.0, -size * 0.25),
            (width, -size * 0.25),
            (width, size),
            (0.0, size),
        ] {
            self.include(at.offset(x * cos - y * sin, x * sin + y * cos));
        }
    }

    /// 纳入图形范围，板框计算可排除线宽以匹配 EDA 的几何边界规则。 / Include graphic bounds with optional stroke widths so board outlines can follow EDA's geometry-based bounds.
    pub fn graphic(&mut self, graphic: &Graphic, include_stroke: bool) {
        let mut bounds = Self::default();
        match &graphic.shape {
            Shape::Path { segments, .. } => {
                for segment in segments {
                    bounds.segment(segment);
                }
            }
            Shape::Ellipse { center, rx, ry, .. } => {
                bounds.include(center.offset(-rx, -ry));
                bounds.include(center.offset(*rx, *ry));
            }
            Shape::Text {
                at,
                text,
                rotation,
                size,
            } => bounds.text(*at, text, *rotation, *size),
        }
        if bounds.min.x.is_finite() {
            let half_stroke = if include_stroke {
                graphic.width.max(0.0) / 2.0
            } else {
                0.0
            };
            self.include(bounds.min.offset(-half_stroke, -half_stroke));
            self.include(bounds.max.offset(half_stroke, half_stroke));
        }
    }

    /// 纳入焊盘铜面与钻孔范围，开窗不参与 EDA 的板框几何边界计算。 / Include pad copper and drilling extents, excluding mask openings from EDA-style board-bound calculations.
    pub fn pad(&mut self, pad: &Pad) {
        let (sin, cos) = pad.rotation.to_radians().sin_cos();
        let half_x = pad.width / 2.0;
        let half_y = pad.height / 2.0;
        let hole = pad.hole.max(pad.slot) / 2.0;
        let x = (half_x * cos.abs() + half_y * sin.abs()).max(hole);
        let y = (half_x * sin.abs() + half_y * cos.abs()).max(hole);
        self.include(pad.at.offset(-x, -y));
        self.include(pad.at.offset(x, y));
    }
}
