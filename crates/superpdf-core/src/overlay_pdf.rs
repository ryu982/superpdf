use crate::convert::builtin_doc::{load_korean_font_by_family, EmbeddedKoreanFont};
use crate::convert::image_conv::mm_to_pt;
use crate::error::{Result, SuperPdfError};
use crate::model::{format_evidence_tokens, CorporateFooter, EditLayer, PageNode, PageRole};
use crate::pdf_ops::{copy_into, Source};
use crate::render::parse_hex_rgb;
use crate::stamps::stamp_png_path;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use pdf_writer::types::{BlendMode, CidFontType, FontFlags, SystemInfo, UnicodeCmap};
use pdf_writer::{Content, Filter, Finish, Name, Pdf, Rect, Ref, Str};
use std::io::Write;
use std::path::Path;

struct EmbeddedStampImage {
    xobj_name: Vec<u8>,
    img_ref: Ref,
    smask_ref: Ref,
    width: u32,
    height: u32,
    rgb_flate: Vec<u8>,
    alpha_flate: Vec<u8>,
}

struct FontSlot {
    key: (String, bool),
    pdf_name: Vec<u8>,
    ps_tag: &'static str,
    font: EmbeddedKoreanFont,
    used: bool,
}

struct FontPool {
    slots: Vec<FontSlot>,
}

impl FontPool {
    fn new() -> Self {
        Self { slots: Vec::new() }
    }

    fn get_or_load(&mut self, family: &str, bold: bool) -> Option<usize> {
        let norm = if family.trim().is_empty() {
            "malgun".to_string()
        } else {
            family.trim().to_ascii_lowercase()
        };
        if let Some(idx) = self
            .slots
            .iter()
            .position(|s| s.key.0 == norm && s.key.1 == bold)
        {
            return Some(idx);
        }
        let (font, ps_tag) = load_korean_font_by_family(&norm, bold)?;
        let idx = self.slots.len();
        let pdf_name = format!("F{}", idx + 1).into_bytes();
        self.slots.push(FontSlot {
            key: (norm, bold),
            pdf_name,
            ps_tag,
            font,
            used: false,
        });
        Some(idx)
    }

    fn draw_text(
        &mut self,
        content: &mut Content,
        family: &str,
        bold: bool,
        text: &str,
        x: f32,
        y: f32,
        size: f32,
        rgb: (f32, f32, f32),
    ) {
        if text.is_empty() {
            return;
        }
        let Some(idx) = self.get_or_load(family, bold) else {
            return;
        };
        let slot = &mut self.slots[idx];
        slot.used = true;
        draw_cid_text(content, &mut slot.font, &slot.pdf_name, text, x, y, size, rgb);
    }

    fn text_width_pt(&mut self, family: &str, bold: bool, text: &str, size: f32) -> f32 {
        let Some(idx) = self.get_or_load(family, bold) else {
            return text.chars().count() as f32 * size * 0.6;
        };
        self.slots[idx].font.text_width_pt(text, size)
    }
}

/// Builds a self-contained single-page transparent vector overlay PDF containing:
/// - CDSS-style fixed right-center EvidenceStamps (right margin 0.5cm = 5mm, vertical Korean chars, upright digits)
/// - Transparent PNG ImageStamps (with true PDF `/SMask` alpha transparency!)
/// - CorporateFooter (bottom margin e.g. 25mm, firm name / address / contact)
/// - Translucent Highlight (Multiply blend mode), RectOutline, Stamp, multi-font TextInsert, StickyNote, TrueRedaction fallback
pub fn build_overlay_pdf_bytes(
    page_w: f32,
    page_h: f32,
    page_node: &PageNode,
    footer: Option<&CorporateFooter>,
    stamps_dir: Option<&Path>,
    skip_already_burned: bool,
) -> Result<Option<Vec<u8>>> {
    let apply_footer = footer.is_some_and(|f| {
        f.enabled
            && (!f.firm_name.trim().is_empty()
                || !f.address.trim().is_empty()
                || !f.contact.trim().is_empty())
            && (!f.apply_to_brief_only || page_node.role == PageRole::Brief)
    });

    let has_drawable_layer = page_node.layers.iter().any(|l| match l {
        EditLayer::Highlight { .. }
        | EditLayer::RectOutline { .. }
        | EditLayer::TrueRedaction { .. } => !skip_already_burned,
        EditLayer::VisualMosaic { .. } => false,
        EditLayer::EvidenceStamp { .. }
        | EditLayer::ImageStamp { .. }
        | EditLayer::Stamp { .. }
        | EditLayer::TextInsert { .. }
        | EditLayer::StickyNote { .. } => true,
    });

    if !has_drawable_layer && !apply_footer {
        return Ok(None);
    }

    let mut fonts = FontPool::new();
    let mut content = Content::new();
    let mut used_alpha_gs = false;
    let mut embedded_stamps: Vec<EmbeddedStampImage> = Vec::new();
    let mut next_extra_ref_id = 6i32;

    for layer in &page_node.layers {
        match layer {
            EditLayer::Highlight {
                x_pct,
                y_pct,
                w_pct,
                h_pct,
                color_hex,
                ..
            } if !skip_already_burned => {
                used_alpha_gs = true;
                let (r, g, b) = rgb_f32(color_hex, (254, 240, 138));
                let x = x_pct * page_w;
                let w = w_pct * page_w;
                let h = h_pct * page_h;
                let y = page_h - (y_pct * page_h) - h;
                content.save_state();
                content.set_parameters(Name(b"GS_HL"));
                content.set_fill_rgb(r, g, b);
                content.rect(x, y, w, h);
                content.fill_nonzero();
                content.restore_state();
            }
            EditLayer::RectOutline {
                x_pct,
                y_pct,
                w_pct,
                h_pct,
                color_hex,
                stroke_pt,
                ..
            } if !skip_already_burned => {
                let (r, g, b) = rgb_f32(color_hex, (217, 67, 43));
                let x = x_pct * page_w;
                let w = w_pct * page_w;
                let h = h_pct * page_h;
                let y = page_h - (y_pct * page_h) - h;
                content.save_state();
                content.set_stroke_rgb(r, g, b);
                content.set_line_width(*stroke_pt);
                content.rect(x, y, w, h);
                content.stroke();
                content.restore_state();
            }
            EditLayer::TrueRedaction {
                x_pct,
                y_pct,
                w_pct,
                h_pct,
                fill_hex,
                ..
            } if !skip_already_burned => {
                let (r, g, b) = rgb_f32(fill_hex, (15, 23, 42));
                let x = x_pct * page_w;
                let w = w_pct * page_w;
                let h = h_pct * page_h;
                let y = page_h - (y_pct * page_h) - h;
                content.save_state();
                content.set_fill_rgb(r, g, b);
                content.rect(x, y, w, h);
                content.fill_nonzero();
                content.restore_state();
            }
            EditLayer::EvidenceStamp {
                prefix,
                number,
                sub_number,
                color_hex,
                font_size_pt,
                right_margin_mm,
                slot_index,
                ..
            } => {
                let tokens = format_evidence_tokens(prefix, *number, sub_number.as_deref());
                let size = font_size_pt.clamp(10.0, 26.0);
                let (r, g, b) = rgb_f32(color_hex, (200, 30, 30));
                let right_margin_pt = mm_to_pt((*right_margin_mm).clamp(0.0, 30.0));
                let box_w = (size * 1.95).clamp(24.0, 46.0);
                let line_h = size * 1.32;
                let pad_y = size * 0.52;
                let box_h = (tokens.len() as f32) * line_h + pad_y * 2.0;
                let gap_pt = mm_to_pt(2.0);
                let box_x = (page_w - right_margin_pt - box_w - (*slot_index as f32) * (box_w + gap_pt))
                    .max(4.0);
                let box_y = ((page_h - box_h) * 0.5).max(8.0);

                // Opaque white card with crisp colored border (matching cdss.cheong.in)
                content.save_state();
                content.set_fill_rgb(1.0, 1.0, 1.0);
                content.set_stroke_rgb(r, g, b);
                content.set_line_width(1.4);
                content.rect(box_x, box_y, box_w, box_h);
                content.fill_nonzero_and_stroke();
                content.restore_state();

                // Stack each character/number token vertically, ALWAYS UPRIGHT (digits never rotate!)
                let top_y = box_y + box_h - pad_y;
                for (idx, tok) in tokens.iter().enumerate() {
                    // Slightly tighten font size for 3+ digit numbers so they fit neatly inside box_w
                    let tok_size = if tok.chars().count() >= 3 {
                        size * 0.72
                    } else if tok.chars().count() == 2 {
                        size * 0.86
                    } else {
                        size
                    };
                    let tw = fonts.text_width_pt("malgun", false, tok, tok_size);
                    let tx = box_x + (box_w - tw) * 0.5;
                    // Visually center glyph baseline inside row slot
                    let row_top = top_y - (idx as f32) * line_h;
                    let ty = row_top - line_h * 0.78;
                    fonts.draw_text(&mut content, "malgun", false, tok, tx, ty, tok_size, (r, g, b));
                }
            }
            EditLayer::Stamp {
                x_pct,
                y_pct,
                w_pct,
                h_pct,
                label,
                color_hex,
                vertical,
                ..
            } => {
                let (r, g, b) = rgb_f32(color_hex, (200, 30, 30));
                let x = x_pct * page_w;
                let w = w_pct * page_w;
                let h = h_pct * page_h;
                let y = page_h - (y_pct * page_h) - h;

                // Authentic double-frame stamp border (outer bold + crisp inner hairline)
                content.save_state();
                content.set_fill_rgb(1.0, 1.0, 1.0);
                content.set_stroke_rgb(r, g, b);
                content.set_line_width(1.6);
                content.rect(x, y, w, h);
                content.fill_nonzero_and_stroke();
                let inset = 2.4_f32.min(w * 0.12).min(h * 0.14);
                if w > inset * 2.0 + 4.0 && h > inset * 2.0 + 4.0 {
                    content.set_line_width(0.65);
                    content.rect(x + inset, y + inset, w - inset * 2.0, h - inset * 2.0);
                    content.stroke();
                }
                content.restore_state();

                if *vertical {
                    let tokens = split_upright_tokens(label);
                    let inner_h = (h - inset * 2.0 - 4.0).max(8.0);
                    let line_h = inner_h / tokens.len().max(1) as f32;
                    let size = (w * 0.52).min(line_h * 0.86).clamp(7.5, 22.0);
                    for (i, tok) in tokens.iter().enumerate() {
                        let tw = fonts.text_width_pt("malgun", false, tok, size);
                        let tx = x + (w - tw) * 0.5;
                        let ty = y + h - inset - 2.0 - (i as f32 + 0.78) * line_h;
                        fonts.draw_text(&mut content, "malgun", false, tok, tx, ty, size, (r, g, b));
                    }
                } else {
                    let max_w = (w - inset * 2.0 - 6.0).max(8.0);
                    let mut size = (h * 0.46).clamp(8.0, 22.0);
                    let tw_init = fonts.text_width_pt("malgun", false, label, size);
                    if tw_init > max_w && tw_init > 0.1 {
                        size = (size * (max_w / tw_init)).clamp(6.5, 22.0);
                    }
                    let tw = fonts.text_width_pt("malgun", false, label, size);
                    let tx = x + (w - tw) * 0.5;
                    let ty = y + (h - size) * 0.5 + size * 0.16;
                    fonts.draw_text(&mut content, "malgun", false, label, tx, ty, size, (r, g, b));
                }
            }
            EditLayer::ImageStamp {
                stamp_id,
                x_pct,
                y_pct,
                w_pct,
                h_pct,
                opacity,
                ..
            } => {
                if let Some(dir) = stamps_dir {
                    let png_path = stamp_png_path(dir, stamp_id);
                    if let Ok(dyn_img) = image::open(&png_path) {
                        let rgba = dyn_img.to_rgba8();
                        let (iw, ih) = rgba.dimensions();
                        if iw > 0 && ih > 0 {
                            let op = opacity.clamp(0.1, 1.0);
                            let mut rgb_raw = Vec::with_capacity((iw * ih * 3) as usize);
                            let mut alpha_raw = Vec::with_capacity((iw * ih) as usize);
                            for px in rgba.pixels() {
                                rgb_raw.push(px[0]);
                                rgb_raw.push(px[1]);
                                rgb_raw.push(px[2]);
                                alpha_raw.push(((px[3] as f32) * op).round().clamp(0.0, 255.0) as u8);
                            }

                            let mut rgb_enc = ZlibEncoder::new(Vec::new(), Compression::fast());
                            let _ = rgb_enc.write_all(&rgb_raw);
                            let mut a_enc = ZlibEncoder::new(Vec::new(), Compression::fast());
                            let _ = a_enc.write_all(&alpha_raw);

                            if let (Ok(rgb_flate), Ok(alpha_flate)) = (rgb_enc.finish(), a_enc.finish()) {
                                let idx = embedded_stamps.len();
                                let xobj_name = format!("ImS{idx}").into_bytes();
                                let img_ref = Ref::new(next_extra_ref_id);
                                let smask_ref = Ref::new(next_extra_ref_id + 1);
                                next_extra_ref_id += 2;

                                let x = x_pct * page_w;
                                let w = w_pct * page_w;
                                let h = h_pct * page_h;
                                let y = page_h - (y_pct * page_h) - h;
                                content.save_state();
                                content.transform([w, 0.0, 0.0, h, x, y]);
                                content.x_object(Name(&xobj_name));
                                content.restore_state();

                                embedded_stamps.push(EmbeddedStampImage {
                                    xobj_name,
                                    img_ref,
                                    smask_ref,
                                    width: iw,
                                    height: ih,
                                    rgb_flate,
                                    alpha_flate,
                                });
                            }
                        }
                    }
                }
            }
            EditLayer::TextInsert {
                x_pct,
                y_pct,
                text,
                font_size_pt,
                color_hex,
                font_family,
                bold,
                ..
            } => {
                let (r, g, b) = rgb_f32(color_hex, (30, 41, 59));
                let size = font_size_pt.clamp(6.0, 96.0);
                let line_h = size * 1.32;
                let x = x_pct * page_w;
                let base_y = page_h - (y_pct * page_h) - size;
                for (line_idx, line) in text.split('\n').enumerate() {
                    if !line.is_empty() {
                        let ty = base_y - (line_idx as f32) * line_h;
                        fonts.draw_text(
                            &mut content,
                            font_family,
                            *bold,
                            line,
                            x,
                            ty,
                            size,
                            (r, g, b),
                        );
                    }
                }
            }
            EditLayer::StickyNote {
                x_pct, y_pct, text, ..
            } => {
                let x = x_pct * page_w;
                let w = 148.0f32.min(page_w - x - 8.0).max(60.0);
                let h = 24.0f32;
                let y = (page_h - (y_pct * page_h) - h).max(8.0);
                content.save_state();
                content.set_fill_rgb(1.0, 0.96, 0.78);
                content.set_stroke_rgb(0.92, 0.70, 0.03);
                content.set_line_width(0.8);
                content.rect(x, y, w, h);
                content.fill_nonzero_and_stroke();
                content.restore_state();
                fonts.draw_text(
                    &mut content,
                    "malgun",
                    false,
                    text,
                    x + 5.0,
                    y + 7.5,
                    9.0,
                    (0.35, 0.22, 0.02),
                );
            }
            _ => {}
        }
    }

    // Corporate Footer (법인 정보 공통 적용 · 기본 하단 25mm)
    if apply_footer {
        if let Some(f) = footer {
            let margin_pt = mm_to_pt(f.bottom_margin_mm.clamp(8.0, 45.0));
            let line_y = margin_pt;
            let side_pad = mm_to_pt(20.0);

            content.save_state();
            content.set_stroke_rgb(0.75, 0.78, 0.82);
            content.set_line_width(0.6);
            content.move_to(side_pad, line_y);
            content.line_to(page_w - side_pad, line_y);
            content.stroke();
            content.restore_state();

            let mut cur_y = line_y - 12.0;
            if !f.firm_name.trim().is_empty() {
                let tw = fonts.text_width_pt("malgun", false, f.firm_name.trim(), 9.5);
                fonts.draw_text(
                    &mut content,
                    "malgun",
                    false,
                    f.firm_name.trim(),
                    (page_w - tw) * 0.5,
                    cur_y,
                    9.5,
                    (0.15, 0.20, 0.28),
                );
                cur_y -= 11.5;
            }
            let detail = [f.address.trim(), f.contact.trim()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("  |  ");
            if !detail.is_empty() {
                let tw = fonts.text_width_pt("malgun", false, &detail, 8.0);
                fonts.draw_text(
                    &mut content,
                    "malgun",
                    false,
                    &detail,
                    (page_w - tw) * 0.5,
                    cur_y.max(8.0),
                    8.0,
                    (0.40, 0.45, 0.52),
                );
            }
        }
    }

    let raw_stream = content.finish();
    if raw_stream.is_empty() {
        return Ok(None);
    }

    let mut pdf = Pdf::new();
    let catalog_id = Ref::new(1);
    let pages_id = Ref::new(2);
    let page_id = Ref::new(3);
    let content_id = Ref::new(4);
    let gs_id = Ref::new(5);

    struct FontPdfRefs {
        type0_id: Ref,
        cid_id: Ref,
        desc_id: Ref,
        font_stream_id: Ref,
        cmap_id: Ref,
    }
    let mut font_refs: Vec<Option<FontPdfRefs>> = Vec::with_capacity(fonts.slots.len());
    for slot in &fonts.slots {
        if slot.used {
            let r = FontPdfRefs {
                type0_id: Ref::new(next_extra_ref_id),
                cid_id: Ref::new(next_extra_ref_id + 1),
                desc_id: Ref::new(next_extra_ref_id + 2),
                font_stream_id: Ref::new(next_extra_ref_id + 3),
                cmap_id: Ref::new(next_extra_ref_id + 4),
            };
            next_extra_ref_id += 5;
            font_refs.push(Some(r));
        } else {
            font_refs.push(None);
        }
    }

    pdf.catalog(catalog_id).pages(pages_id);
    pdf.pages(pages_id).kids([page_id]).count(1);

    let mut page = pdf.page(page_id);
    page.parent(pages_id);
    page.media_box(Rect::new(0.0, 0.0, page_w, page_h));
    page.contents(content_id);
    {
        let mut res = page.resources();
        if fonts.slots.iter().any(|s| s.used) {
            let mut fdict = res.fonts();
            for (slot, refs) in fonts.slots.iter().zip(font_refs.iter()) {
                if let Some(r) = refs {
                    fdict.pair(Name(&slot.pdf_name), r.type0_id);
                }
            }
        }
        if used_alpha_gs {
            res.ext_g_states().pair(Name(b"GS_HL"), gs_id);
        }
        if !embedded_stamps.is_empty() {
            let mut xobjs = res.x_objects();
            for st in &embedded_stamps {
                xobjs.pair(Name(&st.xobj_name), st.img_ref);
            }
        }
    }
    page.finish();

    pdf.stream(content_id, &raw_stream);

    // Write transparent PNG seal XObjects + Soft Masks (/SMask)
    for st in &embedded_stamps {
        let mut img_xobj = pdf.image_xobject(st.img_ref, &st.rgb_flate);
        img_xobj.filter(Filter::FlateDecode);
        img_xobj.width(st.width as i32);
        img_xobj.height(st.height as i32);
        img_xobj.color_space().device_rgb();
        img_xobj.bits_per_component(8);
        img_xobj.s_mask(st.smask_ref);
        img_xobj.finish();

        let mut smask_xobj = pdf.image_xobject(st.smask_ref, &st.alpha_flate);
        smask_xobj.filter(Filter::FlateDecode);
        smask_xobj.width(st.width as i32);
        smask_xobj.height(st.height as i32);
        smask_xobj.color_space().device_gray();
        smask_xobj.bits_per_component(8);
        smask_xobj.finish();
    }

    if used_alpha_gs {
        let mut gs = pdf.ext_graphics(gs_id);
        gs.non_stroking_alpha(0.38);
        gs.blend_mode(BlendMode::Multiply);
        gs.finish();
    }

    for (idx, (slot, refs)) in fonts.slots.into_iter().zip(font_refs.into_iter()).enumerate() {
        let Some(r) = refs else {
            continue;
        };
        let font = slot.font;
        let subset_ttf = subsetter::subset(&font.font_bytes, font.face_index, &font.remapper)
            .map_err(|e| SuperPdfError::Pdf(format!("스탬프 폰트 서브세팅 실패: {e:?}")))?;
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&subset_ttf)?;
        let compressed_ttf = enc.finish()?;

        let base_name_bytes = format!("SDFOV{idx}+{}", slot.ps_tag).into_bytes();
        let base_name = Name(&base_name_bytes);
        let sys_info = SystemInfo {
            registry: Str(b"Adobe"),
            ordering: Str(b"Identity"),
            supplement: 0,
        };

        pdf.type0_font(r.type0_id)
            .base_font(base_name)
            .encoding_predefined(Name(b"Identity-H"))
            .descendant_font(r.cid_id)
            .to_unicode(r.cmap_id);

        let mut cid = pdf.cid_font(r.cid_id);
        cid.subtype(CidFontType::Type2)
            .base_font(base_name)
            .system_info(sys_info)
            .font_descriptor(r.desc_id)
            .default_width(1000.0)
            .cid_to_gid_map_predefined(Name(b"Identity"));
        {
            let mut widths = cid.widths();
            for (&gid, &w) in &font.new_gid_widths {
                widths.same(gid, gid, w);
            }
        }
        cid.finish();

        let scale = 1000.0 / font.units_per_em;
        pdf.font_descriptor(r.desc_id)
            .name(base_name)
            .flags(FontFlags::SYMBOLIC)
            .bbox(Rect::new(
                -200.0,
                font.descender as f32 * scale,
                1200.0,
                font.ascender as f32 * scale,
            ))
            .italic_angle(0.0)
            .ascent(font.ascender as f32 * scale)
            .descent(font.descender as f32 * scale)
            .cap_height(720.0)
            .stem_v(if slot.key.1 { 140.0 } else { 80.0 })
            .font_file2(r.font_stream_id);

        let mut fstream = pdf.stream(r.font_stream_id, &compressed_ttf);
        fstream.filter(Filter::FlateDecode);
        fstream.pair(Name(b"Length1"), subset_ttf.len() as i32);
        fstream.finish();

        let cmap_name_bytes = format!("SuperPDFOverlayUni{idx}").into_bytes();
        let mut cmap = UnicodeCmap::new(Name(&cmap_name_bytes), sys_info);
        for (&gid, &ch) in &font.new_gid_to_char {
            cmap.pair(gid, ch);
        }
        pdf.cmap(r.cmap_id, &cmap.finish());
    }

    Ok(Some(pdf.finish()))
}

/// Stamps a 1-page vector overlay PDF of this size onto a page as an isolated Form XObject, avoiding any font/ExtGState
/// resource name collision with the original PDF. `place` is where it goes on the sheet.
pub(crate) fn stamp_overlay_pdf_onto_page(
    target: &mut Document,
    page_id: ObjectId,
    overlay_pdf_bytes: &[u8],
    (w, h): (f32, f32),
    place: [f32; 6],
) -> Result<()> {
    let failed = |e: lopdf::Error| SuperPdfError::Pdf(format!("오버레이 PDF 파싱 실패: {e}"));
    let overlay = Source::new(Document::load_mem(overlay_pdf_bytes).map_err(failed)?);
    let drawn = overlay
        .doc
        .get_dictionary(overlay.pages[0])
        .map_err(failed)?;
    let drawing = drawn
        .get_deref(b"Contents", &overlay.doc)
        .and_then(Object::as_stream);
    let drawing = drawing.map_err(failed)?.content.clone();
    let resources = drawn.get(b"Resources").cloned().unwrap_or(Object::Null);
    let resources = copy_into(target, &overlay, &mut Default::default(), resources);
    let form = target.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "FormType" => 1,
            "BBox" => vec![0.into(), 0.into(), w.into(), h.into()],
            "Matrix" => place.map(Object::from).to_vec(),
            "Resources" => resources,
        },
        drawing,
    ));

    // Pages share their resources, so this one gets lists of its own
    let own = |dict: &Dictionary, key| {
        dict.get_deref(key, target)
            .and_then(Object::as_dict)
            .cloned()
            .unwrap_or_default()
    };
    let mut page = target.get_dictionary(page_id).map_err(failed)?.clone();
    let mut resources = own(&page, b"Resources");
    let mut drawings = own(&resources, b"XObject");
    // A page that was marked before has one already
    let name = (0..)
        .map(|n| format!("SDFOv{n}"))
        .find(|n| !drawings.has(n.as_bytes()))
        .unwrap();
    drawings.set(name.clone(), form);
    resources.set("XObject", drawings);
    page.set("Resources", resources);

    let mut contents = match page.get(b"Contents") {
        Ok(contents) => match target.dereference(contents) {
            Ok((_, Object::Array(parts))) => parts.clone(),
            _ => vec![contents.clone()],
        },
        Err(_) => Vec::new(),
    };
    let before = Stream::new(dictionary! {}, b"q\n".to_vec());
    let after = Stream::new(dictionary! {}, format!("\nQ q /{name} Do Q\n").into_bytes());
    contents.insert(0, target.add_object(before).into());
    contents.push(target.add_object(after).into());
    page.set("Contents", contents);
    target.objects.insert(page_id, page.into());
    Ok(())
}

fn draw_cid_text(
    content: &mut Content,
    font: &mut EmbeddedKoreanFont,
    pdf_font_name: &[u8],
    text: &str,
    x: f32,
    y: f32,
    size: f32,
    rgb: (f32, f32, f32),
) {
    if text.is_empty() {
        return;
    }
    let cid_bytes = font.encode_cid_bytes(text);
    content.save_state();
    content.set_fill_rgb(rgb.0, rgb.1, rgb.2);
    content.begin_text();
    content.set_font(Name(pdf_font_name), size);
    content.next_line(x, y);
    content.show(Str(&cid_bytes));
    content.end_text();
    content.restore_state();
}

fn rgb_f32(hex: &str, fallback: (u8, u8, u8)) -> (f32, f32, f32) {
    let (r, g, b) = parse_hex_rgb(hex).unwrap_or(fallback);
    (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0)
}

/// Splits any label into vertical tokens where consecutive ASCII digits stay grouped upright together.
fn split_upright_tokens(label: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut num_buf = String::new();
    for ch in label.chars() {
        if ch.is_ascii_digit() {
            num_buf.push(ch);
        } else {
            if !num_buf.is_empty() {
                out.push(std::mem::take(&mut num_buf));
            }
            if !ch.is_whitespace() {
                out.push(ch.to_string());
            }
        }
    }
    if !num_buf.is_empty() {
        out.push(num_buf);
    }
    out
}
