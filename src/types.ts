export interface AppPaths {
  exeDir: string;
  baseDir: string;
  dataDir: string;
  webview2Dir: string;
  configFile: string;
  passwordsFile: string;
  presetsFile: string;
  toolsDir: string;
  isDebugOverride: boolean;
}

export interface AppConfig {
  concurrency: number;
  encodingMode: "auto" | "shift_jis" | "gbk" | "big5" | "euc_kr" | "utf8";
  preferCp932: boolean;
  rarUseUnrar: boolean;
  outputMode: "same_dir_folder" | "same_dir_direct" | "custom_dir";
  customOutputDir: string | null;
  afterExtractAction: "keep" | "trash";
  trySidecarTxt: boolean;
  autoSavePassword: boolean;
  smartNested: boolean;
  maxNestedDepth: number;
  defaultFlatten: boolean;
  defaultPresetId: string;
}

export interface PasswordEntry {
  password: string;
  note: string;
  hits: number;
  lastUsed: string | null;
}

export interface FilterPreset {
  id: string;
  name: string;
  categories: string[];
  excludePatterns: string[];
}

export interface AppLogEntry {
  id: string;
  timestamp: string;
  level: "info" | "success" | "warn" | "error" | string;
  category: string;
  message: string;
}

export interface ToolStatus {
  sevenzipPath: string | null;
  sevenzipVersion: string | null;
  sevenzipSupportsMcp: boolean;
  sevenzipSource: string | null;
  unrarPath: string | null;
  unrarVersion: string | null;
  unrarSource: string | null;
}

export interface EncodingDetection {
  detectedEncoding: string;
  displayLabel: string;
  codepage: number | null;
  isUtf8Flagged: boolean;
  hasNonAsciiLegacy: boolean;
  sampleNames: string[];
  commentPreview: string | null;
}

export interface PasswordHintMatch {
  candidate: string;
  label: string;
  start: number;
  end: number;
}

export interface CommentInfo {
  text: string | null;
  source: string;
  passwordCandidates: string[];
  hints: PasswordHintMatch[];
}

export interface CategoryStat {
  category: string;
  label: string;
  fileCount: number;
  totalSize: number;
  topExtensions: string[];
}

export interface BreadcrumbInfo {
  segments: string[];
  suggestedIndices: number[];
}

export interface ArchiveInspection {
  inspected: boolean;
  headerEncrypted: boolean;
  contentEncrypted: boolean;
  isSolid: boolean;
  fileCount: number;
  totalUncompressedSize: number;
  probeFile: string | null;
  comment: CommentInfo;
  sampleEntries: string[];
  categoryStats: CategoryStat[];
  breadcrumb: BreadcrumbInfo;
  isLikelyNestedShell: boolean;
}

export interface VolumeGroupInfo {
  orderedPaths: string[];
  confidence: "high" | "low" | string;
  needsVirtualAssembly: boolean;
  reason: string;
  fallbackStrategy: "auto" | "copy_temp" | "rename_in_place" | string;
}

export type TaskStatus =
  | "pending"
  | "queued"
  | "probing_password"
  | "extracting"
  | "password_required"
  | "volume_fallback_required"
  | "done"
  | "error";

export interface EmbeddedPayload {
  start: number;
  end: number;
}

export interface QueueTask {
  id: string;
  path: string;
  fileName: string;
  parentDir: string;
  sourceRoot: string;
  fileSize: number;
  format: string;
  formatLabel: string;
  badge: string | null;
  embeddedPayload: EmbeddedPayload | null;
  companionVolumes: string[];
  volumeGroup: VolumeGroupInfo | null;
  suspectedSliceCount: number;
  status: TaskStatus;
  progress: number;
  speedBps: number;
  currentFile: string | null;
  encodingDetection: EncodingDetection;
  inspection: ArchiveInspection;
  encodingOverride: string;
  selectedCategories: string[];
  excludePatterns: string[];
  activePresetId: string;
  flattenOutput: boolean;
  customOutputName: string | null;
  customOutputNameIsManual: boolean;
  innerArchivesDetected: string[];
  password: string | null;
  passwordSource: string | null;
  engineUsed: string | null;
  outputDir: string | null;
  message: string | null;
}

export interface TaskProgressEvent {
  id: string;
  status: TaskStatus;
  progress: number;
  speedBps: number;
  currentFile: string | null;
  engineUsed: string | null;
  outputDir: string | null;
  passwordSource: string | null;
  message: string | null;
}

export interface BootstrapPayload {
  paths: AppPaths;
  config: AppConfig;
  tools: ToolStatus;
  tasks: QueueTask[];
  passwords: PasswordEntry[];
  presets: FilterPreset[];
  logs: AppLogEntry[];
  pendingCliPaths: string[];
}
