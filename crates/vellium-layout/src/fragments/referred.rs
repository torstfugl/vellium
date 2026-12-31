// SPDX-License-Identifier: MIT
//! What boxes draw with elements of the page that their styles name: clips, masks
//! and filters.

use style::{
    properties::ComputedValues,
    values::{
        computed::{Image, basic_shape::ClipPath, effects::Filter as CssFilter, url::ComputedUrl},
        specified::svg::MaskMode,
    },
};
use vellium_types::{
    NodeId, Size,
    fragment::{Clip, ClipShape, Edges, FillRule, GeometryBox, LengthPercentage, SvgGeometry},
};

use super::Emitter;
use crate::{
    paint::{Referred, effects},
    svg::{Cut, Reference, Sources},
};

/// Whether a style names elements of the page for a box to draw with.
pub(super) fn refers(css: &ComputedValues) -> bool {
    let svg = css.get_svg();
    let is_element = |image: &Image| matches!(image, Image::Url(ComputedUrl::Local(_)));
    matches!(svg.clip_path, ClipPath::Url(_))
        || svg.mask_image.0.iter().any(is_element)
        || (css.get_effects().filter.0.iter()).any(|filter| matches!(filter, CssFilter::Url(_)))
}

impl Emitter<'_, '_> {
    /// Finds what the style of a box names, and notes it.
    pub(super) fn refer(
        &mut self,
        owner: NodeId,
        css: &ComputedValues,
        size: Size,
        references: &mut Vec<Reference>,
    ) -> Referred {
        let mut referred = Referred::default();
        if !refers(css) {
            return referred;
        }
        let svg = css.get_svg();
        if let ClipPath::Url(url) = &svg.clip_path
            && let Some(drawing) = self.cut(owner, url, Cut::Clip, size, references)
        {
            let paths = &drawing.paths;
            let whole = (drawing.pictures.first(), paths.first());
            match whole {
                // Nothing shows through it.
                (None, None) => {
                    referred.clip = Some(Clip {
                        reference_box: GeometryBox::Border,
                        shape: ClipShape::Path {
                            commands: [].into(),
                            fill_rule: FillRule::NonZero,
                        },
                    });
                }
                (Some(picture), _) => referred.cut = Some(picture.clone()),
                // Only one shape can clip a box.
                (None, Some(path)) if path.clips.len() > 1 => {
                    referred.cut = self.cut_whole(owner, url, size);
                }
                (None, Some(path)) => {
                    referred.clip = path.clips.first().map(|clip| Clip {
                        reference_box: GeometryBox::Border,
                        shape: clip.shape.clone(),
                    });
                }
            }
        }
        for (index, image) in svg.mask_image.0.iter().enumerate() {
            let Image::Url(url @ ComputedUrl::Local(_)) = image else {
                continue;
            };
            let cut = match svg.mask_mode.0[index % svg.mask_mode.0.len()] {
                MaskMode::MatchSource => Cut::Mask(None),
                mode => Cut::Mask(Some(mode)),
            };
            let drawing = self.cut(owner, url, cut, size, references);
            let picture = drawing.and_then(|drawing| drawing.pictures.first().cloned());
            referred
                .masks
                .extend(picture.map(|picture| (index, picture)));
        }
        let filters = &css.get_effects().filter.0;
        if filters
            .iter()
            .any(|filter| matches!(filter, CssFilter::Url(_)))
        {
            let mut all = Vec::new();
            let mut region = None;
            for filter in filters.iter() {
                let CssFilter::Url(url) = filter else {
                    let one = std::slice::from_ref(filter);
                    all.extend(effects::filters(one, css.get_color()));
                    continue;
                };
                let Some(id) = url.local() else {
                    continue;
                };
                let found = Reference::find(self.document, owner, id);
                let target = found.target;
                references.push(found);
                let target = target.filter(|&id| self.document.svg_element(id) == Some("filter"));
                let read = |id| {
                    let filters = crate::svg_filter::read(self.document, self.cascade, id)?;
                    Some((id, filters))
                };
                if let Some((id, filters)) = target.and_then(read) {
                    all.extend(filters);
                    region = Some(crate::svg_filter::region(self.document, id, css, size));
                }
            }
            referred.filters = Some(all.into());
            // It is cut off outside of its area. A clip comes after the filters as well.
            if matches!(svg.clip_path, ClipPath::None) {
                referred.clip = region.map(|region| {
                    let from = |px| LengthPercentage { px, fraction: 0.0 };
                    let to = |px: f32| LengthPercentage {
                        px: -px,
                        fraction: 1.0,
                    };
                    Clip {
                        reference_box: GeometryBox::Border,
                        shape: ClipShape::Inset {
                            edges: Edges {
                                top: from(region.origin.y),
                                right: to(region.max_x()),
                                bottom: to(region.max_y()),
                                left: from(region.origin.x),
                            },
                            radii: Default::default(),
                        },
                    }
                });
            }
        }
        referred
    }

    /// The clip of a box as an image.
    fn cut_whole(
        &mut self,
        owner: NodeId,
        url: &ComputedUrl,
        size: Size,
    ) -> Option<vellium_types::fragment::SvgPicture> {
        let sources = Sources {
            document: self.document,
            cascade: self.cascade,
            fonts: self.tree.fonts,
            images: self.images,
        };
        let (xml, _) = crate::svg::cut_markup(sources, owner, url, Cut::Clip, size);
        vellium_assets::svg_picture(&xml?, self.images)
    }

    fn cut(
        &mut self,
        owner: NodeId,
        url: &ComputedUrl,
        cut: Cut,
        size: Size,
        references: &mut Vec<Reference>,
    ) -> Option<SvgGeometry> {
        let sources = Sources {
            document: self.document,
            cascade: self.cascade,
            fonts: self.tree.fonts,
            images: self.images,
        };
        let (xml, named) = crate::svg::cut_markup(sources, owner, url, cut, size);
        references.extend(named);
        vellium_assets::svg_geometry(&xml?, false, self.images)
    }
}
