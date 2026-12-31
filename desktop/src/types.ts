export type ModelArch = "whisper" | "nemo_ctc" | "tinyasr";

export type EngineMode = "tinyasr" | "whisper" | "gemini" | "groq";

export interface ModelSpec {
  id: string;
  displayName: string;
  shortName: string;
  badge: string;
  description: string;
  approxSizeMb: number;
  arch: ModelArch;
  encoderFile: string;
  decoderFile: string;
  tokensFile: string;
  baseUrl: string;
  gzipped: boolean;
}

export interface LanguageOption {
  code: string;
  label: string;
  shortLabel: string;
}

export interface AppSettings {
  engineMode: EngineMode;
  selectedModelId: string;
  languageCode: string;
  hotkey: string;
  numThreads: number;
  autoPaste: boolean;
  autoCopy: boolean;
  themeMode: "system" | "dark" | "light";
  geminiApiKey: string;
  groqApiKey: string;
}

export interface DictationStatus {
  state: "idle" | "recording" | "transcribing";
  committedText: string;
  previewText: string;
  fullText: string;
  lastError: string | null;
}

export interface ModelDownloadProgress {
  modelId: string;
  progress: number;
  statusText: string;
  done: boolean;
  error: string | null;
}

export interface PermissionsStatus {
  platform: "macos" | "windows" | "other";
  microphone: "granted" | "denied" | "not_determined";
  accessibility: boolean;
}
