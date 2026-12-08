import type { AudioPreset } from '@/types/airmic';

export const PASSCODE_STORAGE_KEY = 'airmic:passcode';
export const PRESET_STORAGE_KEY = 'airmic:preset';

const VALID_PRESETS: ReadonlySet<AudioPreset> = new Set([
  'studioVoice',
  'ultraLowLan',
  'travelResilient',
  'musicHiFi',
]);

function defaultStorage(): Storage | null {
  try {
    return typeof window !== 'undefined' ? window.localStorage : null;
  } catch {
    return null;
  }
}

export function readSavedPasscode(storage: Storage | null = defaultStorage()): string | null {
  if (!storage) return null;
  try {
    const val = storage.getItem(PASSCODE_STORAGE_KEY)?.trim() ?? '';
    return val.length > 0 ? val : null;
  } catch {
    return null;
  }
}

export function savePasscode(
  passcode: string,
  storage: Storage | null = defaultStorage(),
): void {
  if (!storage) return;
  try {
    const trimmed = passcode.trim();
    if (trimmed.length > 0) {
      storage.setItem(PASSCODE_STORAGE_KEY, trimmed);
    } else {
      storage.removeItem(PASSCODE_STORAGE_KEY);
    }
  } catch {
    // Ignore storage quota or private-mode access errors
  }
}

export function clearSavedPasscode(storage: Storage | null = defaultStorage()): void {
  if (!storage) return;
  try {
    storage.removeItem(PASSCODE_STORAGE_KEY);
  } catch {
    // Ignore storage access errors
  }
}

export function readSavedPreset(storage: Storage | null = defaultStorage()): AudioPreset | null {
  if (!storage) return null;
  try {
    const raw = storage.getItem(PRESET_STORAGE_KEY);
    return raw && VALID_PRESETS.has(raw as AudioPreset) ? (raw as AudioPreset) : null;
  } catch {
    return null;
  }
}

export function savePreset(
  preset: AudioPreset,
  storage: Storage | null = defaultStorage(),
): void {
  if (!storage) return;
  try {
    storage.setItem(PRESET_STORAGE_KEY, preset);
  } catch {
    // Ignore storage quota or private-mode access errors
  }
}
