export type FileFormat = 'PDF' | 'IMAGE' | 'HWP' | 'HWPX' | 'DOCX';

export type ConversionTier =
  | 'native_pdf'
  | 'image_lossless'
  | 'windows_hancom_com'
  | 'windows_word_com'
  | 'builtin_rust'
  | 'libre_office';

export type PageRole = 'general' | 'brief' | 'evidence';

export interface CorporateFooter {
  enabled: boolean;
  firmName: string;
  address: string;
  contact: string;
  bottomMarginMm: number;
  applyToBriefOnly: boolean;
}

export interface RegisteredStamp {
  id: string;
  name: string;
  widthPx: number;
  heightPx: number;
  defaultSizeMm: number;
}

export type EditLayer =
  | {
      kind: 'text_insert';
      id: string;
      x_pct: number;
      y_pct: number;
      w_pct: number;
      text: string;
      font_size_pt: number;
      color_hex: string;
    }
  | {
      kind: 'highlight';
      id: string;
      x_pct: number;
      y_pct: number;
      w_pct: number;
      h_pct: number;
      color_hex: string;
      opacity: number;
    }
  | {
      kind: 'rect_outline';
      id: string;
      x_pct: number;
      y_pct: number;
      w_pct: number;
      h_pct: number;
      color_hex: string;
      stroke_pt: number;
    }
  | {
      kind: 'stamp';
      id: string;
      x_pct: number;
      y_pct: number;
      w_pct: number;
      h_pct: number;
      label: string;
      color_hex: string;
      vertical: boolean;
    }
  | {
      kind: 'image_stamp';
      id: string;
      stamp_id: string;
      stamp_name: string;
      x_pct: number;
      y_pct: number;
      w_pct: number;
      h_pct: number;
      opacity: number;
    }
  | {
      kind: 'evidence_stamp';
      id: string;
      prefix: string;
      number: number;
      sub_number: string | null;
      color_hex: string;
      font_size_pt: number;
      right_margin_mm: number;
      slot_index: number;
      locked: boolean;
    }
  | {
      kind: 'sticky_note';
      id: string;
      x_pct: number;
      y_pct: number;
      text: string;
    }
  | {
      kind: 'visual_mosaic';
      id: string;
      x_pct: number;
      y_pct: number;
      w_pct: number;
      h_pct: number;
      block_px: number;
    }
  | {
      kind: 'true_redaction';
      id: string;
      x_pct: number;
      y_pct: number;
      w_pct: number;
      h_pct: number;
      fill_hex: string;
      replacement_label: string | null;
    };

export interface PageNode {
  nodeId: string;
  sourceId: string;
  sourceName: string;
  sourceFormat: FileFormat;
  conversionTier: ConversionTier;
  conversionLabel: string;
  sourcePageIndex: number;
  rotation: number;
  widthPt: number;
  heightPt: number;
  role: PageRole;
  layers: EditLayer[];
}

export interface SiblingImageNav {
  currentIndex: number;
  totalCount: number;
  folderName: string;
}

export interface DocumentTab {
  id: string;
  title: string;
  pages: PageNode[];
  dirty: boolean;
  siblingImageNav: SiblingImageNav | null;
}

export interface EngineCapabilities {
  pdfiumAvailable: boolean;
  hancomComAvailable: boolean;
  wordComAvailable: boolean;
  libreofficeAvailable: boolean;
  koreanFontAvailable: boolean;
  platform: string;
}

export interface WorkspaceSnapshot {
  tabs: DocumentTab[];
  activeTabId: string | null;
  canUndo: boolean;
  canRedo: boolean;
  capabilities: EngineCapabilities;
  lastStatus: string | null;
}

export interface PiiMatch {
  id: string;
  kind: 'rrn' | 'phone' | 'email' | 'bank_account' | 'biz_number' | 'korean_name';
  kindLabel: string;
  value: string;
  maskPreview: string;
  pageNodeId: string;
  pageNumber: number;
  xPct: number | null;
  yPct: number | null;
  wPct: number | null;
  hPct: number | null;
  enabled: boolean;
}

export type CompressionPreset = 'original' | 'balanced' | 'compact';

export interface ExportOptions {
  outputPath: string;
  stripMetadata: boolean;
  normalizeA4: boolean;
  compression: CompressionPreset;
  redactDpi: number;
  includeBrief: boolean;
  corporateFooter: CorporateFooter | null;
}

export interface ExportReport {
  outputPath: string;
  pageCount: number;
  fileSizeBytes: number;
  sanitizedPages: number;
  metadataStripped: boolean;
  elapsedMs: number;
}

export interface DragDropEventPayload {
  kind: 'enter' | 'over' | 'drop' | 'leave';
  paths: string[];
  x: number;
  y: number;
}

export interface SearchHit {
  pageNodeId: string;
  pageNumber: number;
  matchCount: number;
  snippet: string;
}

export interface BookmarkItem {
  title: string;
  level: number;
  pageNumber: number;
  pageNodeId: string;
  sourceName: string;
  isDocumentHeader: boolean;
}

export interface UpdateInfo {
  currentVersion: string;
  latestVersion: string;
  tagName: string;
  releaseName: string;
  releaseNotes: string;
  releaseUrl: string;
  publishedAt: string;
  updateAvailable: boolean;
  installKind: 'installer' | 'portable' | string;
  silentCapable: boolean;
  assetName: string | null;
  assetUrl: string | null;
  assetSizeBytes: number;
}

export interface StagedUpdate {
  version: string;
  assetName: string;
  assetPath: string;
  installKind: 'installer' | 'portable' | string;
  silentCapable: boolean;
}

export interface UpdateProgress {
  stage: 'downloading' | 'verifying' | 'ready' | 'applying' | string;
  downloadedBytes: number;
  totalBytes: number;
  percent: number;
  message: string;
}
