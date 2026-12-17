//! FastGitTree: glyphs drawn by DirectWrite, with the hinting and ClearType of other Windows
//! programs (what WPF calls `TextFormattingMode="Display"`).

use std::sync::Arc;

use dwrote::{
    FontFace, FontFile, FontMetrics, GlyphOffset, GlyphRunAnalysis, DWRITE_FONT_SIMULATIONS_NONE,
    DWRITE_GLYPH_RUN, DWRITE_TEXTURE_CLEARTYPE_3x1,
};
use ttf_parser::{gpos::PositioningSubtable, GlyphId, Tag};

use super::fonts::FontData;
use crate::mutex::Mutex;

/// Fonts whose name ends so are laid out with their design widths instead of whole pixels, and
/// drawn at fractions of a pixel (`TextFormattingMode="Ideal"`).
const IDEAL: &str = "#ideal";

// Values of DWRITE_RENDERING_MODE and DWRITE_MEASURING_MODE.
const CLEARTYPE_GDI_CLASSIC: u32 = 2;
const CLEARTYPE_NATURAL_SYMMETRIC: u32 = 5;
const MEASURE_NATURAL: u32 = 0;
const MEASURE_GDI_CLASSIC: u32 = 1;

pub struct Face {
    face: FontFace,
    units_per_em: f32,
    ideal: bool,
    data: Arc<FontData>,
    /// Kerning of the pairs seen so far, in font units.
    kerning: Mutex<ahash::HashMap<(u16, u16), i16>>,
}

// SAFETY: the objects of the shared DirectWrite factory may be used from any thread.
#[allow(unsafe_code)]
unsafe impl Send for Face {}
// SAFETY: as above; `FontFace` has no state that its `&self` methods change.
#[allow(unsafe_code)]
unsafe impl Sync for Face {}

/// The pixels of a glyph. `left` and `top` are relative to its origin on the baseline.
pub struct Bitmap {
    pub left: i32,
    pub top: i32,
    pub width: usize,
    pub height: usize,
    /// Red, green and blue coverage, row by row.
    pub rgb: Vec<[u8; 3]>,
}

struct Bytes(Arc<FontData>);

impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        &self.0.font
    }
}

impl Face {
    pub fn new(name: &str, data: &Arc<FontData>) -> Option<Self> {
        let file = FontFile::new_from_buffer(Arc::new(Bytes(data.clone())))?;
        let face = file
            .create_face(data.index, DWRITE_FONT_SIMULATIONS_NONE)
            .ok()?;
        let units_per_em = match face.metrics() {
            FontMetrics::Metrics0(m) => m.designUnitsPerEm,
            FontMetrics::Metrics1(m) => m.designUnitsPerEm,
        };
        (units_per_em > 0).then_some(Self {
            face,
            units_per_em: units_per_em as f32,
            ideal: name.ends_with(IDEAL),
            data: data.clone(),
            kerning: Default::default(),
        })
    }

    /// Width of a glyph in pixels, for an em of `em` pixels.
    pub fn advance(&self, glyph: u16, em: f32) -> Option<f32> {
        let to_px = em / self.units_per_em;
        if self.ideal {
            let m = self.face.design_glyph_metrics(&[glyph], false).ok()?;
            return Some(m.first()?.advanceWidth as f32 * to_px);
        }
        let no_transform = std::ptr::null();
        let m = self
            .face
            .gdi_compatible_glyph_metrics(em, 1.0, no_transform, false, &[glyph], false)
            .ok()?;
        Some((m.first()?.advanceWidth as f32 * to_px).round())
    }

    /// Whether the glyphs go to fractions of a pixel.
    pub fn is_ideal(&self) -> bool {
        self.ideal
    }

    pub fn kerning(&self, left: u16, right: u16, em: f32) -> f32 {
        let units = *self
            .kerning
            .lock()
            .entry((left, right))
            .or_insert_with(|| pair_kerning(&self.data, left, right).unwrap_or(0));
        let px = f32::from(units) * em / self.units_per_em;
        if self.ideal {
            px
        } else {
            px.round()
        }
    }

    /// The glyph with its origin `x` (0 to 1) pixels into a pixel. `None` if it has no pixels.
    pub fn draw(&self, glyph: u16, em: f32, x: f32) -> Option<Bitmap> {
        let advance = 0.0;
        let offset = GlyphOffset {
            advanceOffset: 0.0,
            ascenderOffset: 0.0,
        };
        // SAFETY: only keeps the pointer for the call below, while `self` is borrowed.
        #[allow(unsafe_code)]
        let face = unsafe { self.face.as_ptr() };
        let run = DWRITE_GLYPH_RUN {
            fontFace: face,
            fontEmSize: em,
            glyphCount: 1,
            glyphIndices: &glyph,
            glyphAdvances: &advance,
            glyphOffsets: &offset,
            isSideways: 0,
            bidiLevel: 0,
        };
        let (rendering, measuring) = if self.ideal {
            (CLEARTYPE_NATURAL_SYMMETRIC, MEASURE_NATURAL)
        } else {
            (CLEARTYPE_GDI_CLASSIC, MEASURE_GDI_CLASSIC)
        };
        let drawn =
            GlyphRunAnalysis::create(&run, 1.0, None, rendering, measuring, x, 0.0).ok()?;
        let r = drawn
            .get_alpha_texture_bounds(DWRITE_TEXTURE_CLEARTYPE_3x1)
            .ok()?;
        let width = usize::try_from(r.right - r.left).ok()?;
        let height = usize::try_from(r.bottom - r.top).ok()?;
        if width == 0 || height == 0 {
            return None;
        }
        let bytes = drawn
            .create_alpha_texture(DWRITE_TEXTURE_CLEARTYPE_3x1, r)
            .ok()?;
        Some(Bitmap {
            left: r.left,
            top: r.top,
            width,
            height,
            rgb: bytes.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect(),
        })
    }
}

/// Kerning in the GPOS table, as DirectWrite applies it to Latin text; the older `kern` table only
/// counts in fonts without one (the two differ in Segoe UI).
fn pair_kerning(data: &FontData, left: u16, right: u16) -> Option<i16> {
    let font = ttf_parser::Face::parse(&data.font, data.index).ok()?;
    let (left, right) = (GlyphId(left), GlyphId(right));
    let Some(gpos) = font.tables().gpos else {
        let table = font.tables().kern?;
        let mut horizontal = table.subtables.into_iter().filter(|t| t.horizontal);
        return horizontal.find_map(|t| t.glyphs_kerning(left, right));
    };
    let script = [b"latn", b"DFLT"]
        .into_iter()
        .find_map(|tag| gpos.scripts.find(Tag::from_bytes(tag)))?;
    let features = script.default_language?.feature_indices;
    features
        .into_iter()
        .filter_map(|i| gpos.features.get(i))
        .filter(|f| f.tag == Tag::from_bytes(b"kern"))
        .flat_map(|f| f.lookup_indices)
        .filter_map(|i| gpos.lookups.get(i))
        .filter_map(|lookup| {
            // The first subtable that knows the pair decides.
            let mut tables = lookup.subtables.into_iter::<PositioningSubtable<'_>>();
            tables.find_map(|t| match t {
                PositioningSubtable::Pair(pairs) => in_pairs(&pairs, left, right),
                _ => None,
            })
        })
        .next()
}

fn in_pairs(
    pairs: &ttf_parser::gpos::PairAdjustment<'_>,
    left: GlyphId,
    right: GlyphId,
) -> Option<i16> {
    use ttf_parser::gpos::PairAdjustment::{Format1, Format2};
    let covered = pairs.coverage().get(left)?;
    let (first, _) = match pairs {
        Format1 { sets, .. } => sets.get(covered)?.get(right)?,
        Format2 {
            classes, matrix, ..
        } => matrix.get((classes.0.get(left), classes.1.get(right)))?,
    };
    Some(first.x_advance)
}
