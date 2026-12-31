export interface TextFontOption {
  id: string;
  label: string;
  cssFamily: string;
}

export const TEXT_FONT_OPTIONS: TextFontOption[] = [
  { id: 'malgun', label: '맑은 고딕', cssFamily: "'Malgun Gothic', '맑은 고딕', sans-serif" },
  { id: 'batang', label: '바탕', cssFamily: "'Batang', '바탕', serif" },
  { id: 'gulim', label: '굴림', cssFamily: "'Gulim', '굴림', sans-serif" },
  { id: 'dotum', label: '돋움', cssFamily: "'Dotum', '돋움', sans-serif" },
  { id: 'gungsuh', label: '궁서', cssFamily: "'Gungsuh', '궁서', serif" },
  { id: 'hanbatang', label: '함초롬바탕', cssFamily: "'HCR Batang', '함초롬바탕', 'Batang', serif" },
  { id: 'handotum', label: '함초롬돋움', cssFamily: "'HCR Dotum', '함초롬돋움', 'Malgun Gothic', sans-serif" },
];

export const TEXT_COLOR_PRESETS = [
  '#111827',
  '#C81E1E',
  '#2563EB',
  '#059669',
  '#D97706',
  '#7C3AED',
  '#475569',
];

export function textFontCss(fontFamily?: string | null): string {
  const key = (fontFamily ?? 'malgun').toLowerCase().trim();
  return TEXT_FONT_OPTIONS.find((f) => f.id === key)?.cssFamily ?? TEXT_FONT_OPTIONS[0].cssFamily;
}

export function textFontLabel(fontFamily?: string | null): string {
  const key = (fontFamily ?? 'malgun').toLowerCase().trim();
  return TEXT_FONT_OPTIONS.find((f) => f.id === key)?.label ?? TEXT_FONT_OPTIONS[0].label;
}
