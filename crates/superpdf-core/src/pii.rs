use crate::model::{PiiKind, PiiMatch};
use crate::render::CharBox;
use regex::Regex;
use std::collections::HashMap;
use std::sync::OnceLock;
use uuid::Uuid;

struct PiiPatterns {
    rrn: Regex,
    phone: Regex,
    email: Regex,
    biz: Regex,
    account: Regex,
    korean_name_ctx: Regex,
}

fn patterns() -> &'static PiiPatterns {
    static INSTANCE: OnceLock<PiiPatterns> = OnceLock::new();
    INSTANCE.get_or_init(|| PiiPatterns {
        rrn: Regex::new(r"\b(\d{2}(?:0[1-9]|1[0-2])(?:0[1-9]|[12]\d|3[01]))-([1-8]\d{6})\b").unwrap(),
        phone: Regex::new(r"\b(01[016789]|02|0[3-6][1-5])-(\d{3,4})-(\d{4})\b").unwrap(),
        email: Regex::new(r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b").unwrap(),
        biz: Regex::new(r"\b\d{3}-\d{2}-\d{5}\b").unwrap(),
        account: Regex::new(r"(?:계좌|은행|입금|급여계좌)[^\d\n]{0,12}(\d{3,4}-\d{2,6}-\d{3,7}(?:-\d{1,3})?)").unwrap(),
        korean_name_ctx: Regex::new(r"(?:성\s*명|신\s*청\s*인|피\s*신\s*청\s*인|근\s*로\s*자|대\s*표\s*자|이\s*름|원\s*고|피\s*고)\s*[:：]?\s*([가-힣]{2,4})").unwrap(),
    })
}

/// Scans extracted text (with optional per-character normalized bounding boxes) for Korean PII.
/// Consistently assigns anonymized symbols (e.g. 홍AA, 김BB) across multiple pages via `name_symbol_map`.
pub fn scan_text_for_pii(
    text: &str,
    char_boxes: Option<&[CharBox]>,
    page_node_id: &str,
    page_number: usize,
    name_symbol_map: &mut HashMap<String, String>,
) -> Vec<PiiMatch> {
    let pats = patterns();
    let mut matches = Vec::new();

    // Byte offset -> char index lookup for mapping regex matches to PDFium CharBox bounds
    let byte_to_char: Vec<(usize, usize)> = text
        .char_indices()
        .enumerate()
        .map(|(ci, (bi, _))| (bi, ci))
        .collect();

    let compute_bbox = |byte_start: usize, byte_end: usize| -> Option<(f32, f32, f32, f32)> {
        let boxes = char_boxes?;
        if boxes.is_empty() {
            return None;
        }
        let c_start = byte_to_char
            .binary_search_by_key(&byte_start, |(bi, _)| *bi)
            .ok()
            .map(|idx| byte_to_char[idx].1)?;
        let c_end = byte_to_char
            .binary_search_by_key(&byte_end, |(bi, _)| *bi)
            .map(|idx| byte_to_char[idx].1)
            .unwrap_or(boxes.len());

        let slice = &boxes[c_start.min(boxes.len())..c_end.min(boxes.len())];
        let mut min_x = f32::MAX;
        let mut min_y = f32::MAX;
        let mut max_x = 0.0f32;
        let mut max_y = 0.0f32;
        let mut any = false;
        for b in slice {
            if b.w_pct > 0.0 && b.h_pct > 0.0 {
                min_x = min_x.min(b.x_pct);
                min_y = min_y.min(b.y_pct);
                max_x = max_x.max(b.x_pct + b.w_pct);
                max_y = max_y.max(b.y_pct + b.h_pct);
                any = true;
            }
        }
        if !any {
            return None;
        }
        let pad_x = 0.004;
        let pad_y = 0.003;
        let x = (min_x - pad_x).clamp(0.0, 1.0);
        let y = (min_y - pad_y).clamp(0.0, 1.0);
        let w = (max_x - min_x + pad_x * 2.0).clamp(0.01, 1.0 - x);
        let h = (max_y - min_y + pad_y * 2.0).clamp(0.01, 1.0 - y);
        Some((x, y, w, h))
    };

    let mut push_match = |kind: PiiKind, value: String, preview: String, s: usize, e: usize| {
        let bbox = compute_bbox(s, e);
        matches.push(PiiMatch {
            id: Uuid::new_v4().to_string(),
            kind,
            kind_label: kind.label().to_string(),
            value,
            mask_preview: preview,
            page_node_id: page_node_id.to_string(),
            page_number,
            x_pct: bbox.map(|b| b.0),
            y_pct: bbox.map(|b| b.1),
            w_pct: bbox.map(|b| b.2),
            h_pct: bbox.map(|b| b.3),
            enabled: true,
        });
    };

    // 1. 주민등록번호
    for cap in pats.rrn.captures_iter(text) {
        let m = cap.get(0).unwrap();
        let front = &cap[1];
        let back_first = cap[2].chars().next().unwrap_or('*');
        let preview = format!("{front}-{back_first}******");
        push_match(PiiKind::Rrn, m.as_str().to_string(), preview, m.start(), m.end());
    }

    // 2. 연락처
    for cap in pats.phone.captures_iter(text) {
        let m = cap.get(0).unwrap();
        let preview = format!("{}-****-{}", &cap[1], &cap[3]);
        push_match(PiiKind::Phone, m.as_str().to_string(), preview, m.start(), m.end());
    }

    // 3. 이메일
    for m in pats.email.find_iter(text) {
        let val = m.as_str();
        let preview = mask_email(val);
        push_match(PiiKind::Email, val.to_string(), preview, m.start(), m.end());
    }

    // 4. 사업자등록번호
    for m in pats.biz.find_iter(text) {
        let val = m.as_str();
        let preview = format!("{}-**-*****", &val[..3]);
        push_match(PiiKind::BizNumber, val.to_string(), preview, m.start(), m.end());
    }

    // 5. 계좌번호 (문맥 기반)
    for cap in pats.account.captures_iter(text) {
        if let Some(m) = cap.get(1) {
            let val = m.as_str();
            let preview = format!("{}***", &val[..val.len().min(4)]);
            push_match(PiiKind::BankAccount, val.to_string(), preview, m.start(), m.end());
        }
    }

    // 6. 성명 (문맥 키워드 기반, 다중 문서 동일 인물 기호 통일: 홍AA, 김BB)
    for cap in pats.korean_name_ctx.captures_iter(text) {
        if let Some(m) = cap.get(1) {
            let name = m.as_str();
            if is_common_non_name(name) {
                continue;
            }
            let symbol = if let Some(existing) = name_symbol_map.get(name) {
                existing.clone()
            } else {
                let idx = name_symbol_map.len();
                let letter = ((b'A' + (idx % 26) as u8) as char).to_string();
                let family = name.chars().next().unwrap_or('김');
                let sym = format!("{family}{letter}{letter}");
                name_symbol_map.insert(name.to_string(), sym.clone());
                sym
            };
            push_match(PiiKind::KoreanName, name.to_string(), symbol, m.start(), m.end());
        }
    }

    matches
}

fn mask_email(email: &str) -> String {
    if let Some((local, domain)) = email.split_once('@') {
        let visible: String = local.chars().take(2).collect();
        format!("{visible}***@{domain}")
    } else {
        "***@***".into()
    }
}

fn is_common_non_name(word: &str) -> bool {
    matches!(
        word,
        "주식회사" | "법인" | "노동조합" | "위원회" | "대리인" | "피신청" | "신청서" | "근로자" | "사용자"
    )
}
