export type ProxyMode = 'system' | 'none' | 'custom';
export type AudioQuality = 'high' | 'data_saver';
export type PlaybackStatus = 'stopped' | 'buffering' | 'playing' | 'paused' | 'error';

export interface Channel {
  id: string;
  videoId: string | null;
  directUrl: string | null;
  title: string;
  subtitle: string;
  shortTag: string;
  thumbnailUrl: string | null;
  watchingText: string | null;
  watchingCount: number;
  tint: string;
  tintSoft: string;
  tintRing: string;
  artKind: string;
  isCustom: boolean;
  isLive: boolean;
}

export interface CustomChannelConfig {
  id: string;
  title: string;
  source: string;
  tint: string | null;
}

export interface WindowPosition {
  x: number;
  y: number;
}

export interface AppConfig {
  volume: number;
  muted: boolean;
  lastChannelId: string | null;
  autoPlayOnStart: boolean;
  alwaysOnTop: boolean;
  opacity: number;
  edgeSnap: boolean;
  miniMode: boolean;
  windowPosition: WindowPosition | null;
  destroyWebviewOnHide: boolean;
  audioDevice: string | null;
  crossfadeMs: number;
  prewarmAdjacent: boolean;
  audioQuality: AudioQuality;
  proxyMode: ProxyMode;
  proxyUrl: string;
  ytdlpPath: string;
  customChannels: CustomChannelConfig[];
  autoCheckUpdates: boolean;
  autoDownloadUpdates: boolean;
}

export type UpdateStateKind =
  | 'idle'
  | 'checking'
  | 'up_to_date'
  | 'available'
  | 'downloading'
  | 'ready'
  | 'installing'
  | 'error';

export interface UpdateInfo {
  currentVersion: string;
  status: UpdateStateKind;
  latestVersion: string | null;
  releaseNotes: string | null;
  publishedAt: string | null;
  downloadedBytes: number;
  totalBytes: number | null;
  error: string | null;
  checkedAt: number | null;
}

export interface StreamDiagnostics {
  bitrateKbps: number | null;
  codec: string | null;
  error: string | null;
}

export interface PlayerSnapshot {
  version: number;
  channels: Channel[];
  currentChannelId: string | null;
  status: PlaybackStatus;
  diagnostics: StreamDiagnostics;
  config: AppConfig;
  refreshingChannels: boolean;
  lastRefreshedAt: number | null;
  liveDiscoveryError: string | null;
}

export interface AudioDeviceInfo {
  name: string;
  isDefault: boolean;
}

export interface ProxyTestResult {
  ok: boolean;
  latencyMs: number;
  message: string;
}
