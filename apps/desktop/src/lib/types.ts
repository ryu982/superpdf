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
      font_family?: string;
      bold?: boolean;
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
  savePath: string | null;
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
  converting: number;
  openFailures: string[];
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

export interface ImageGpsInfo {
  latitude: number;
  longitude: number;
  latDms: string;
  lngDms: string;
  altitudeM: number | null;
}

export interface ImageExifInfo {
  make: string | null;
  model: string | null;
  lensMake: string | null;
  lensModel: string | null;
  software: string | null;
  artist: string | null;
  copyright: string | null;
  dateTaken: string | null;
  dateDigitized: string | null;
  dateModified: string | null;
  focalLength: string | null;
  focalLength35mm: string | null;
  fNumber: string | null;
  exposureTime: string | null;
  iso: number | null;
  exposureBias: string | null;
  exposureProgram: string | null;
  meteringMode: string | null;
  whiteBalance: string | null;
  flash: string | null;
  gps: ImageGpsInfo | null;
}

export interface ImageDetailedInfo {
  fileName: string;
  filePath: string;
  folderPath: string;
  formatLabel: string;
  formatDetail: string | null;
  fileSizeBytes: number;
  createdMs: number | null;
  modifiedMs: number | null;
  widthPx: number;
  heightPx: number;
  megapixels: number;
  aspectRatioLabel: string;
  orientationLabel: string;
  exifOrientation: string | null;
  colorType: string;
  bitsPerPixel: number;
  channels: number;
  hasAlpha: boolean;
  hasTransparentPixels: boolean;
  dpiX: number | null;
  dpiY: number | null;
  printSizeMm: [number, number] | null;
  compressionRatio: string | null;
  iccProfile: string | null;
  colorSpace: string | null;
  frameCount: number;
  exif: ImageExifInfo | null;
  extraTags: Array<[string, string]>;
  histR: number[];
  histG: number[];
  histB: number[];
  histLuma: number[];
  avgBrightnessPct: number;
  dominantColors: string[];
}

export interface PrinterInfo {
  name: string;
  driverName: string;
  portName: string;
  location: string;
  isDefault: boolean;
  statusLabel: string;
  supportsDuplex: boolean;
}

export interface PrinterDevModeResult {
  devmodeB64: string;
  orientation: 'portrait' | 'landscape' | string;
  duplex: 'driver' | 'simplex' | 'long_edge' | 'short_edge' | string;
  grayscale: boolean;
  copies: number;
}

export interface PrintReport {
  printerName: string;
  printedPages: number;
  printedSheets: number;
  copies: number;
  elapsedMs: number;
}

export interface PrintProgress {
  current: number;
  total: number;
  message: string;
}

export interface NormalizedRect {
  xPct: number;
  yPct: number;
  wPct: number;
  hPct: number;
}

export interface ClipboardCopyResult {
  widthPx: number;
  heightPx: number;
  clipboardSeq: number;
}

export type ExportDocFormat = 'pdf' | 'hwp' | 'hwpx' | 'docx';

export interface SelectedExportReport {
  outputPath: string;
  format: ExportDocFormat;
  pageCount: number;
  fileSizeBytes: number;
  engine: string;
  elapsedMs: number;
}

export interface MemoryTrimReport {
  trimmedProcesses: number;
  beforeMb: number;
  afterMb: number;
}

export type NewWindowModifier = 'shift' | 'ctrl' | 'shift_ctrl';

export interface DetachTabResult {
  snapshot: WorkspaceSnapshot;
  action: 'new_window' | 'docked';
  targetWindowLabel: string;
  closedSourceWindow: boolean;
}
