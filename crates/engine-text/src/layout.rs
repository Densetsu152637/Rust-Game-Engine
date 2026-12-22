//! Paragraph layout: bidi levels, line breaking, ellipsis, visual reordering and positioning.

mod lines;
mod place;
mod truncate;

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use crate::shape::{self, ClusterKind, ShapeInput};
use crate::{Color, FaceId, FontLibrary, FontStyle, Rect, RichText, Synthesis, TextError, weight};
use lines::{Paragraphs, break_lines, break_opportunities};
use place::{Source, position};
use truncate::{Truncation, truncate_lines};

/// Base style applied to text outside spans and inherited by span overrides.
#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    /// Family name, matched case-insensitively.
    pub family: String,
    /// Font size in pixels.
    pub size: f32,
    /// Text and underline colour.
    pub color: Color,
    /// Weight class; see [`weight`].
    pub weight: u16,
    /// Requested slant.
    pub style: FontStyle,
}

impl TextStyle {
    /// White, regular, upright text of `family` at `size` pixels.
    #[must_use]
    pub fn new(family: impl Into<String>, size: f32) -> Self {
        Self {
            family: family.into(),
            size,
            color: Color::WHITE,
            weight: weight::REGULAR,
            style: FontStyle::Normal,
        }
    }
}

/// Horizontal alignment; `Start`/`End` follow each paragraph's resolved direction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextAlign {
    /// The paragraph's leading edge.
    #[default]
    Start,
    /// The paragraph's trailing edge.
    End,
    /// Left edge.
    Left,
    /// Right edge.
    Right,
    /// Centred.
    Center,
}

/// Line box height.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum LineHeight {
    /// Font ascent + descent + line gap (largest on the line).
    #[default]
    Normal,
    /// Multiple of the largest font size on the line (CSS unitless line-height).
    Relative(f32),
    /// Fixed pixels.
    Absolute(f32),
}

/// What happens to lines beyond `max_lines`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Overflow {
    /// Drop them.
    #[default]
    Clip,
    /// Drop them and end the last kept line with `…` (or `...` when the face lacks U+2026).
    Ellipsis,
}

/// Paragraph base direction (UAX #9 rules P2/P3 for `Auto`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BaseDirection {
    /// Taken from the first strong character of each paragraph.
    #[default]
    Auto,
    /// Left to right.
    Ltr,
    /// Right to left.
    Rtl,
}

/// Wrapping, alignment, line height, truncation and direction of one layout.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayoutOptions {
    /// Wrap width in pixels; `None` disables wrapping (explicit newlines still break).
    pub max_width: Option<f32>,
    /// Horizontal alignment.
    pub align: TextAlign,
    /// Height of each line box.
    pub line_height: LineHeight,
    /// Most lines to keep; `None` keeps all.
    pub max_lines: Option<usize>,
    /// What happens to lines beyond `max_lines`.
    pub overflow: Overflow,
    /// Paragraph base direction.
    pub direction: BaseDirection,
    /// BCP 47 language: selects shaping language features and per-language fallback fonts.
    pub language: Option<String>,
}

/// One glyph positioned on its baseline, y-down layout pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct PositionedGlyph {
    /// Face that supplies the glyph.
    pub face: FaceId,
    /// Glyph index in that face.
    pub glyph_id: u32,
    /// Pen position (glyph origin on the baseline), offsets already applied.
    pub x: f32,
    /// Baseline position, offsets already applied.
    pub y: f32,
    /// Font size in pixels.
    pub size: f32,
    /// Colour from the span or the base style.
    pub color: Color,
    /// Index into `RichText::spans`; `None` for base-style text and for the ellipsis' own span
    /// when it inherits the base style.
    pub span: Option<usize>,
    /// Source byte range of the cluster this glyph belongs to (empty for the ellipsis).
    pub cluster: Range<usize>,
    /// Styling to synthesise when rasterising.
    pub synthesis: Synthesis,
    /// Index into [`TextLayout::lines`].
    pub line: usize,
}

/// Metrics of one laid-out line.
#[derive(Clone, Debug, PartialEq)]
pub struct LineMetrics {
    /// Source bytes on this line (includes a trailing newline; ends at the cut when ellipsised).
    pub range: Range<usize>,
    /// Top of the line box.
    pub top: f32,
    /// Height of the line box.
    pub height: f32,
    /// Baseline y.
    pub baseline: f32,
    /// Largest ascent on the line.
    pub ascent: f32,
    /// Largest descent on the line.
    pub descent: f32,
    /// Left x of the visible content (trailing whitespace hangs outside it).
    pub left: f32,
    /// Visible width (excludes hanging trailing whitespace).
    pub width: f32,
    /// Paragraph direction is right-to-left.
    pub rtl: bool,
    /// Ends with an explicit newline.
    pub hard_break: bool,
    /// Ends with an ellipsis.
    pub ellipsized: bool,
}

/// Clickable area of a `[link=id]` span on one line.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkRegion {
    /// Link id of the span.
    pub id: String,
    /// Source bytes covered.
    pub range: Range<usize>,
    /// Clickable rectangle.
    pub rect: Rect,
    /// Index into [`TextLayout::lines`].
    pub line: usize,
}

/// Space reserved for an inline image (`rect` sits on the baseline).
#[derive(Clone, Debug, PartialEq)]
pub struct InlineImageRect {
    /// Image key of the span.
    pub key: String,
    /// Index into `RichText::spans`.
    pub span: usize,
    /// Source bytes of the placeholder.
    pub range: Range<usize>,
    /// Reserved rectangle.
    pub rect: Rect,
    /// Index into [`TextLayout::lines`].
    pub line: usize,
}

/// Underline rectangle.
#[derive(Clone, Debug, PartialEq)]
pub struct Decoration {
    /// The rectangle to fill.
    pub rect: Rect,
    /// Fill colour.
    pub color: Color,
    /// Index into [`TextLayout::lines`].
    pub line: usize,
}

/// Caret-relevant cluster geometry (logical order).
#[derive(Clone, Debug)]
pub(crate) struct CaretCluster {
    pub range: Range<usize>,
    pub x0: f32,
    pub x1: f32,
    pub rtl: bool,
    pub kind: ClusterKind,
}

#[derive(Clone, Debug)]
pub(crate) struct CaretLine {
    /// Logical cluster indices into `TextLayout::carets`.
    pub clusters: Range<usize>,
    /// Same clusters in visual left-to-right order.
    pub visual: Vec<usize>,
}

/// Result of [`FontLibrary::layout`].
#[derive(Clone, Debug)]
pub struct TextLayout {
    /// Glyphs, line by line in visual order.
    pub glyphs: Vec<PositionedGlyph>,
    /// Lines from top to bottom.
    pub lines: Vec<LineMetrics>,
    /// Union of the visible line boxes.
    pub bounds: Rect,
    /// Link rectangles.
    pub links: Vec<LinkRegion>,
    /// Inline image rectangles.
    pub images: Vec<InlineImageRect>,
    /// Underlines.
    pub decorations: Vec<Decoration>,
    /// Lines were dropped by `max_lines`.
    pub truncated: bool,
    pub(crate) text: String,
    /// End of laid-out text (`text.len()` unless truncated).
    pub(crate) end: usize,
    pub(crate) carets: Vec<CaretCluster>,
    pub(crate) caret_lines: Vec<CaretLine>,
    pub(crate) graphemes: Vec<usize>,
}

impl TextLayout {
    /// The laid-out source text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Byte index where laid-out text ends (`text().len()` unless truncated).
    pub fn laid_out_end(&self) -> usize {
        self.end
    }

    /// A layout of `text`, laid out up to `end`, before any line is positioned.
    fn empty(text: &str, end: usize, truncated: bool) -> Self {
        Self {
            glyphs: Vec::new(),
            lines: Vec::new(),
            bounds: Rect::default(),
            links: Vec::new(),
            images: Vec::new(),
            decorations: Vec::new(),
            truncated,
            text: text.to_string(),
            end,
            carets: Vec::new(),
            caret_lines: Vec::new(),
            graphemes: text[..end]
                .grapheme_indices(true)
                .map(|(i, _)| i)
                .chain([end])
                .collect(),
        }
    }
}

impl FontLibrary {
    /// Lays out rich text. All bounds in [`crate::TextLimits`] are checked first.
    ///
    /// # Errors
    ///
    /// [`TextError::NoFonts`] with an empty library, [`TextError::InvalidOption`],
    /// [`TextError::SizeOutOfRange`], [`TextError::TextTooLong`], [`TextError::TooManySpans`],
    /// [`TextError::InvalidSpan`], [`TextError::TooManyGlyphs`], or [`TextError::FontInvalid`].
    pub fn layout(
        &self,
        rich: &RichText,
        style: &TextStyle,
        options: &LayoutOptions,
    ) -> Result<TextLayout, TextError> {
        let limits = self.limits();
        rich.validate(limits)?;
        limits.check_size(style.size)?;
        validate_options(options)?;
        if self.face_count() == 0 {
            return Err(TextError::NoFonts);
        }
        let text = rich.text.as_str();
        let styles = shape::resolve_styles(rich, style);
        let paragraphs = Paragraphs::resolve(text, options.direction);
        let shaped = shape::shape(
            self,
            &ShapeInput {
                text,
                rich,
                styles: &styles,
                levels: &paragraphs.levels,
                language: options.language.as_deref(),
                max_glyphs: limits.max_glyphs,
            },
        )?;
        let clusters = shaped.clusters;
        let mut glyphs = shaped.glyphs;

        let allowed = break_opportunities(text);
        let mut lines = break_lines(&clusters, &allowed, options.max_width);
        let mut truncated = false;
        let mut end = text.len();
        if let Some(max_lines) = options.max_lines
            && lines.len() > max_lines
        {
            truncated = true;
            let truncation = Truncation {
                library: self,
                paragraphs: &paragraphs,
                styles: &styles,
                base: style,
                overflow: options.overflow,
                max_width: options.max_width,
            };
            end = truncate_lines(&truncation, &mut lines, max_lines, &clusters, &mut glyphs)?;
        }

        let primary = shape::primary_face(self, &styles[styles.len() - 1])?;
        let primary_metrics = self
            .face_metrics(primary.face)
            .map(|m| m.scaled(style.size))
            .ok_or(TextError::NoFonts)?;

        let mut out = TextLayout::empty(text, end, truncated);
        let source = Source {
            paragraphs: &paragraphs,
            styles: &styles,
            rich,
            options,
            glyphs: &glyphs,
            empty_line: (
                primary_metrics.ascent,
                primary_metrics.descent,
                primary_metrics.line_gap,
                style.size,
            ),
        };
        position(&mut out, &source, lines, clusters);
        Ok(out)
    }
}

fn validate_options(options: &LayoutOptions) -> Result<(), TextError> {
    let invalid = |name, reason| Err(TextError::InvalidOption { name, reason });
    if let Some(width) = options.max_width
        && !(width.is_finite() && width >= 0.0)
    {
        return invalid("max_width", "must be finite and >= 0");
    }
    match options.line_height {
        LineHeight::Relative(v) | LineHeight::Absolute(v)
            if !(v.is_finite() && v > 0.0 && v <= 10_000.0) =>
        {
            return invalid("line_height", "must be finite and in (0, 10000]");
        }
        _ => {}
    }
    if options.max_lines == Some(0) {
        return invalid("max_lines", "must be at least 1");
    }
    if let Some(language) = &options.language
        && (language.is_empty() || language.len() > 64)
    {
        return invalid("language", "must be 1..=64 bytes");
    }
    Ok(())
}
