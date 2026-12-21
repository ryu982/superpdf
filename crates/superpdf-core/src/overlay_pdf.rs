use crate::convert::builtin_doc::{find_korean_truetype_font, EmbeddedKoreanFont};
use crate::convert::image_conv::mm_to_pt;
use crate::error::{Result, SuperPdfError};
use crate::model::{format_evidence_tokens, CorporateFooter, EditLayer, PageNode, PageRole};
use crate::render::parse_hex_rgb;
use crate::stamps::stamp_png_path;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use lopdf::content::{Content as LopdfContent, Operation};
use lopdf::{dictionary, Document, Object, Stream};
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

/// Builds a self-contained single-page transparent vector overlay PDF containing:
/// - CDSS-style fixed right-center EvidenceStamps (right margin 0.5cm = 5mm, vertical Korean chars, upright digits)
/// - Transparent PNG ImageStamps (with true PDF `/SMask` alpha transparency!)
/// - CorporateFooter (bottom margin e.g. 25mm, firm name / address / contact)
/// - Translucent Highlight (Multiply blend mode), RectOutline, Stamp, TextInsert, StickyNote, TrueRedaction fallback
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

    let mut korean_font = find_korean_truetype_font().and_then(|p| EmbeddedKoreanFont::load(&p));
    let mut content = Content::new();
    let mut used_text = false;
    let mut used_alpha_gs = false;
    let mut embedded_stamps: Vec<EmbeddedStampImage> = Vec::new();
    let mut next_extra_ref_id = 11i32;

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
                if let Some(font) = korean_font.as_mut() {
                    used_text = true;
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
                        let tw = font.text_width_pt(tok, tok_size);
                        let tx = box_x + (box_w - tw) * 0.5;
                        // Visually center glyph baseline inside row slot
                        let row_top = top_y - (idx as f32) * line_h;
                        let ty = row_top - line_h * 0.78;
                        draw_cid_text(&mut content, font, tok, tx, ty, tok_size, (r, g, b));
                    }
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

                if let Some(font) = korean_font.as_mut() {
                    used_text = true;
                    if *vertical {
                        let tokens = split_upright_tokens(label);
                        let inner_h = (h - inset * 2.0 - 4.0).max(8.0);
                        let line_h = inner_h / tokens.len().max(1) as f32;
                        let size = (w * 0.52).min(line_h * 0.86).clamp(7.5, 22.0);
                        for (i, tok) in tokens.iter().enumerate() {
                            let tw = font.text_width_pt(tok, size);
                            let tx = x + (w - tw) * 0.5;
                            let ty = y + h - inset - 2.0 - (i as f32 + 0.78) * line_h;
                            draw_cid_text(&mut content, font, tok, tx, ty, size, (r, g, b));
                        }
                    } else {
                        let max_w = (w - inset * 2.0 - 6.0).max(8.0);
                        let mut size = (h * 0.46).clamp(8.0, 22.0);
                        let tw_init = font.text_width_pt(label, size);
                        if tw_init > max_w && tw_init > 0.1 {
                            size = (size * (max_w / tw_init)).clamp(6.5, 22.0);
                        }
                        let tw = font.text_width_pt(label, size);
                        let tx = x + (w - tw) * 0.5;
                        let ty = y + (h - size) * 0.5 + size * 0.16;
                        draw_cid_text(&mut content, font, label, tx, ty, size, (r, g, b));
                    }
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
                ..
            } => {
                if let Some(font) = korean_font.as_mut() {
                    used_text = true;
                    let (r, g, b) = rgb_f32(color_hex, (30, 41, 59));
                    let x = x_pct * page_w;
                    let y = page_h - (y_pct * page_h) - *font_size_pt;
                    draw_cid_text(&mut content, font, text, x, y, *font_size_pt, (r, g, b));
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
                if let Some(font) = korean_font.as_mut() {
                    used_text = true;
                    draw_cid_text(&mut content, font, text, x + 5.0, y + 7.5, 9.0, (0.35, 0.22, 0.02));
                }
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

            if let Some(font) = korean_font.as_mut() {
                used_text = true;
                let mut cur_y = line_y - 12.0;
                if !f.firm_name.trim().is_empty() {
                    let tw = font.text_width_pt(f.firm_name.trim(), 9.5);
                    draw_cid_text(
                        &mut content,
                        font,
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
                    let tw = font.text_width_pt(&detail, 8.0);
                    draw_cid_text(
                        &mut content,
                        font,
                        &detail,
                        (page_w - tw) * 0.5,
                        cur_y.max(8.0),
                        8.0,
                        (0.40, 0.45, 0.52),
                    );
                }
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
    let type0_id = Ref::new(6);
    let cid_id = Ref::new(7);
    let desc_id = Ref::new(8);
    let font_stream_id = Ref::new(9);
    let cmap_id = Ref::new(10);

    pdf.catalog(catalog_id).pages(pages_id);
    pdf.pages(pages_id).kids([page_id]).count(1);

    let mut page = pdf.page(page_id);
    page.parent(pages_id);
    page.media_box(Rect::new(0.0, 0.0, page_w, page_h));
    page.contents(content_id);
    {
        let mut res = page.resources();
        if used_text && korean_font.is_some() {
            res.fonts().pair(Name(b"F1"), type0_id);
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

    if used_text {
        if let Some(font) = korean_font {
            let subset_ttf = subsetter::subset(&font.font_bytes, font.face_index, &font.remapper)
                .map_err(|e| SuperPdfError::Pdf(format!("스탬프 폰트 서브세팅 실패: {e:?}")))?;
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
            enc.write_all(&subset_ttf)?;
            let compressed_ttf = enc.finish()?;

            let base_name = Name(b"SDFOV+MalgunGothic");
            let sys_info = SystemInfo {
                registry: Str(b"Adobe"),
                ordering: Str(b"Identity"),
                supplement: 0,
            };

            pdf.type0_font(type0_id)
                .base_font(base_name)
                .encoding_predefined(Name(b"Identity-H"))
                .descendant_font(cid_id)
                .to_unicode(cmap_id);

            let mut cid = pdf.cid_font(cid_id);
            cid.subtype(CidFontType::Type2)
                .base_font(base_name)
                .system_info(sys_info)
                .font_descriptor(desc_id)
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
            pdf.font_descriptor(desc_id)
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
                .stem_v(80.0)
                .font_file2(font_stream_id);

            let mut fstream = pdf.stream(font_stream_id, &compressed_ttf);
            fstream.filter(Filter::FlateDecode);
            fstream.pair(Name(b"Length1"), subset_ttf.len() as i32);
            fstream.finish();

            let mut cmap = UnicodeCmap::new(Name(b"SuperPDFOverlayUni"), sys_info);
            for (&gid, &ch) in &font.new_gid_to_char {
                cmap.pair(gid, ch);
            }
            pdf.cmap(cmap_id, &cmap.finish());
        }
    }

    Ok(Some(pdf.finish()))
}

/// Stamps a 1-page vector overlay PDF onto the single page of `target_doc` as an isolated Form XObject,
/// avoiding any font/ExtGState resource name collision with the original PDF.
pub fn stamp_overlay_pdf_onto_single_page(
    target_doc: &mut Document,
    overlay_pdf_bytes: &[u8],
    page_w: f32,
    page_h: f32,
) -> Result<()> {
    let Some((_, &target_page_id)) = target_doc.get_pages().iter().next() else {
        return Ok(());
    };

    let mut overlay_doc = Document::load_mem(overlay_pdf_bytes)
        .map_err(|e| SuperPdfError::Pdf(format!("오버레이 PDF 파싱 실패: {e}")))?;
    let start_id = target_doc.max_id + 1;
    overlay_doc.renumber_objects_with(start_id);
    target_doc.max_id = overlay_doc.max_id + 1;

    let Some((_, &ov_page_id)) = overlay_doc.get_pages().iter().next() else {
        return Ok(());
    };
    let ov_page_dict = overlay_doc
        .get_object(ov_page_id)
        .map_err(|e| SuperPdfError::Pdf(e.to_string()))?
        .as_dict()
        .map_err(|e| SuperPdfError::Pdf(e.to_string()))?
        .clone();

    let ov_content_ref = ov_page_dict
        .get(b"Contents")
        .and_then(|o| o.as_reference())
        .map_err(|e| SuperPdfError::Pdf(format!("오버레이 Contents 없음: {e}")))?;

    let ov_stream_bytes = overlay_doc
        .get_object(ov_content_ref)
        .and_then(|o| o.as_stream())
        .map_err(|e| SuperPdfError::Pdf(format!("오버레이 스트림 없음: {e}")))?
        .content
        .clone();

    let ov_resources = ov_page_dict
        .get(b"Resources")
        .cloned()
        .unwrap_or_else(|_| Object::Dictionary(dictionary! {}));

    // Copy all supporting objects (fonts, CMaps, ExtGState) except Catalog/Pages/Page/Contents
    for (oid, obj) in overlay_doc.objects {
        if oid == ov_page_id || oid == ov_content_ref {
            continue;
        }
        let tname = obj.type_name().unwrap_or(b"");
        if tname == b"Catalog" || tname == b"Pages" {
            continue;
        }
        target_doc.objects.insert(oid, obj);
    }

    // Create self-contained Form XObject with its own isolated Resources
    let form_dict = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Form",
        "FormType" => 1,
        "BBox" => vec![
            Object::Real(0.0),
            Object::Real(0.0),
            Object::Real(page_w),
            Object::Real(page_h),
        ],
        "Resources" => ov_resources,
    };
    let form_xobj_id = target_doc.add_object(Stream::new(form_dict, ov_stream_bytes));

    // Attach `/SDFOv` to target page's `/Resources /XObject` (safely resolving indirect dicts)
    let xobj_name = b"SDFOv".to_vec();
    let res_ref_or_inline = target_doc
        .get_object(target_page_id)
        .ok()
        .and_then(|o| o.as_dict().ok())
        .and_then(|d| d.get(b"Resources").ok().cloned());

    match res_ref_or_inline {
        Some(Object::Reference(res_id)) => {
            let xobj_ref = target_doc
                .get_object(res_id)
                .ok()
                .and_then(|o| o.as_dict().ok())
                .and_then(|d| d.get(b"XObject").ok().cloned());
            match xobj_ref {
                Some(Object::Reference(xid)) => {
                    if let Ok(Object::Dictionary(xd)) = target_doc.get_object_mut(xid) {
                        xd.set(xobj_name, Object::Reference(form_xobj_id));
                    }
                }
                Some(Object::Dictionary(mut xd)) => {
                    xd.set(xobj_name, Object::Reference(form_xobj_id));
                    if let Ok(Object::Dictionary(rd)) = target_doc.get_object_mut(res_id) {
                        rd.set("XObject", Object::Dictionary(xd));
                    }
                }
                _ => {
                    if let Ok(Object::Dictionary(rd)) = target_doc.get_object_mut(res_id) {
                        rd.set(
                            "XObject",
                            Object::Dictionary(dictionary! { "SDFOv" => Object::Reference(form_xobj_id) }),
                        );
                    }
                }
            }
        }
        Some(Object::Dictionary(mut rd)) => {
            let xobj_val = rd.get(b"XObject").ok().cloned();
            match xobj_val {
                Some(Object::Reference(xid)) => {
                    if let Ok(Object::Dictionary(xd)) = target_doc.get_object_mut(xid) {
                        xd.set(xobj_name, Object::Reference(form_xobj_id));
                    }
                }
                Some(Object::Dictionary(mut xd)) => {
                    xd.set(xobj_name, Object::Reference(form_xobj_id));
                    rd.set("XObject", Object::Dictionary(xd));
                }
                _ => {
                    rd.set(
                        "XObject",
                        Object::Dictionary(dictionary! { "SDFOv" => Object::Reference(form_xobj_id) }),
                    );
                }
            }
            if let Ok(Object::Dictionary(pd)) = target_doc.get_object_mut(target_page_id) {
                pd.set("Resources", Object::Dictionary(rd));
            }
        }
        _ => {
            if let Ok(Object::Dictionary(pd)) = target_doc.get_object_mut(target_page_id) {
                pd.set(
                    "Resources",
                    Object::Dictionary(dictionary! {
                        "XObject" => dictionary! { "SDFOv" => Object::Reference(form_xobj_id) }
                    }),
                );
            }
        }
    }

    // Wrap existing page content in save/restore and invoke `/SDFOv Do` on top
    let wrap_save = target_doc.add_object(Stream::new(dictionary! {}, b"q\n".to_vec()));
    let invoke_bytes = LopdfContent {
        operations: vec![
            Operation::new("Q", vec![]),
            Operation::new("q", vec![]),
            Operation::new("Do", vec![Object::Name(b"SDFOv".to_vec())]),
            Operation::new("Q", vec![]),
        ],
    }
    .encode()
    .map_err(|e| SuperPdfError::Pdf(e.to_string()))?;
    let draw_ov = target_doc.add_object(Stream::new(dictionary! {}, invoke_bytes));

    let existing_contents = target_doc
        .get_object(target_page_id)
        .ok()
        .and_then(|o| o.as_dict().ok())
        .and_then(|d| d.get(b"Contents").ok().cloned());

    let new_contents = match existing_contents {
        Some(Object::Reference(existing_id)) => Object::Array(vec![
            Object::Reference(wrap_save),
            Object::Reference(existing_id),
            Object::Reference(draw_ov),
        ]),
        Some(Object::Array(existing_arr)) => {
            let mut arr = Vec::with_capacity(existing_arr.len() + 2);
            arr.push(Object::Reference(wrap_save));
            arr.extend(existing_arr);
            arr.push(Object::Reference(draw_ov));
            Object::Array(arr)
        }
        _ => {
            let direct = LopdfContent {
                operations: vec![
                    Operation::new("q", vec![]),
                    Operation::new("Do", vec![Object::Name(b"SDFOv".to_vec())]),
                    Operation::new("Q", vec![]),
                ],
            }
            .encode()
            .map_err(|e| SuperPdfError::Pdf(e.to_string()))?;
            let direct_id = target_doc.add_object(Stream::new(dictionary! {}, direct));
            Object::Reference(direct_id)
        }
    };

    if let Ok(Object::Dictionary(pd)) = target_doc.get_object_mut(target_page_id) {
        pd.set("Contents", new_contents);
    }

    Ok(())
}

fn draw_cid_text(
    content: &mut Content,
    font: &mut EmbeddedKoreanFont,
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
    content.set_font(Name(b"F1"), size);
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
