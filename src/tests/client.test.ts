import { describe, expect, it, vi } from 'vitest';
import {
  deriveWebSocketUrl,
  extractAndScrubPasscodeHash,
  formatPasscodeInput,
  isBluetoothMicLabel,
  PRESET_CONFIGS,
  rewriteSdpOpusFmtp,
  WebRtcMicClient,
} from '../composables/useWebRtcClient';
import { extractCloudflareTunnelToken } from '../utils/tunnelToken';
import {
  clearSavedPasscode,
  PASSCODE_STORAGE_KEY,
  PRESET_STORAGE_KEY,
  readSavedPasscode,
  readSavedPreset,
  savePasscode,
  savePreset,
} from '../utils/mobileStorage';

describe('Mobile WebRTC Client helpers', () => {
  it('extracts passcode from #key= hash fragment cleanly', () => {
    const fakeLoc = {
      hash: '#key=ABCD-2345',
      pathname: '/',
      search: '',
    } as Location;
    expect(extractAndScrubPasscodeHash(fakeLoc)).toBe('ABCD-2345');

    const emptyLoc = { hash: '', pathname: '/', search: '' } as Location;
    expect(extractAndScrubPasscodeHash(emptyLoc)).toBeNull();
  });

  it('derives wss:// for https and ws:// for http origins', () => {
    expect(
      deriveWebSocketUrl({ protocol: 'https:', host: 'airmic.example.com' } as Location),
    ).toBe('wss://airmic.example.com/ws');
    expect(
      deriveWebSocketUrl({ protocol: 'http:', host: '127.0.0.1:8443' } as Location),
    ).toBe('ws://127.0.0.1:8443/ws');
  });

  it('flags Bluetooth headsets for SCO latency warning while leaving wired mics clear', () => {
    expect(isBluetoothMicLabel('AirPods Pro Hands-Free AG Audio')).toBe(true);
    expect(isBluetoothMicLabel('Galaxy Buds2 Bluetooth')).toBe(true);
    expect(isBluetoothMicLabel('iPhone Microphone')).toBe(false);
    expect(isBluetoothMicLabel('Shure MV7 USB')).toBe(false);
  });

  it('rewrites Opus SDP fmtp and media-level ptime accurately with CRLF preserved', () => {
    const sdp =
      'v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=rtpmap:111 opus/48000/2\r\na=fmtp:111 minptime=10;useinbandfec=1\r\na=ptime:20\r\n';
    const lan = rewriteSdpOpusFmtp(sdp, 'ultraLowLan');
    expect(lan).toContain('minptime=10;useinbandfec=1;stereo=0');
    expect(lan).not.toContain(';ptime=');
    expect(lan).toContain('a=ptime:10\r\n');
    expect(lan).toContain('a=maxptime:10\r\n');
    expect(lan).not.toContain('a=ptime:20');
    expect(lan).toContain('maxaveragebitrate=48000');
    expect(lan.split('\r\n').length).toBeGreaterThan(4);

    const music = rewriteSdpOpusFmtp(sdp, 'musicHiFi');
    expect(music).toContain('useinbandfec=0;stereo=1;sprop-stereo=1');
    expect(music).toContain('a=ptime:20\r\n');
    expect(music).toContain('maxaveragebitrate=128000');
  });

  it('formats stream passcode with KaraoCraft-style auto-hyphen on type and erase', () => {
    expect(formatPasscodeInput('', 'a')).toBe('A');
    expect(formatPasscodeInput('AB', 'ABc')).toBe('ABC');
    expect(formatPasscodeInput('ABC', 'ABCd')).toBe('ABCD-');
    expect(formatPasscodeInput('ABCD-', 'ABCD-e')).toBe('ABCD-E');
    // Erasing 5th char removes both 5th char and hyphen
    expect(formatPasscodeInput('ABCD-E', 'ABCD-')).toBe('ABCD');
    // Erasing right after auto-hyphen removes hyphen + 4th char
    expect(formatPasscodeInput('ABCD-', 'ABCD')).toBe('ABC');
    // Pasting full code with or without hyphen normalizes cleanly
    expect(formatPasscodeInput('', 'abcd1234')).toBe('ABCD-1234');
    expect(formatPasscodeInput('', 'abcd-1234')).toBe('ABCD-1234');
  });
});

describe('Cloudflare Tunnel token extractor', () => {
  const tok = 'eyJhIjoiYWJjZGVmMTIzNDU2Nzg5MCIsInQiOiIxMjM0NTY3OCIsInMiOiJ4eXphYmMxMjMifQ==';

  it('extracts token from macOS brew + service install and manual commands', () => {
    expect(
      extractCloudflareTunnelToken(
        `brew install cloudflared && sudo cloudflared service install ${tok}`,
      ),
    ).toEqual({ token: tok, extractedFromCommand: true });

    expect(extractCloudflareTunnelToken(`sudo cloudflared service install ${tok}`)).toEqual({
      token: tok,
      extractedFromCommand: true,
    });

    expect(extractCloudflareTunnelToken(`cloudflared tunnel run --token ${tok}`)).toEqual({
      token: tok,
      extractedFromCommand: true,
    });
  });

  it('extracts token from Windows, multi-line Debian, Docker, and env syntax', () => {
    expect(extractCloudflareTunnelToken(`cloudflared.exe service install "${tok}"`)).toEqual({
      token: tok,
      extractedFromCommand: true,
    });

    expect(
      extractCloudflareTunnelToken(
        `curl -L --output cloudflared.deb https://example.com/cf.deb &&\n sudo dpkg -i cloudflared.deb &&\n sudo cloudflared service install ${tok}`,
      ),
    ).toEqual({ token: tok, extractedFromCommand: true });

    expect(
      extractCloudflareTunnelToken(
        `docker run cloudflare/cloudflared:latest tunnel --no-autoupdate run --token ${tok}`,
      ),
    ).toEqual({ token: tok, extractedFromCommand: true });

    expect(extractCloudflareTunnelToken(`TUNNEL_TOKEN="${tok}"`)).toEqual({
      token: tok,
      extractedFromCommand: true,
    });
  });

  it('accepts raw token without flagging command extraction and rejects invalid text', () => {
    expect(extractCloudflareTunnelToken(`  ${tok}  `)).toEqual({
      token: tok,
      extractedFromCommand: false,
    });
    expect(extractCloudflareTunnelToken('brew install cloudflared')).toBeNull();
    expect(extractCloudflareTunnelToken('short')).toBeNull();
  });
});

function createMemoryStorage(): Storage {
  const map = new Map<string, string>();
  return {
    get length() {
      return map.size;
    },
    clear() {
      map.clear();
    },
    getItem(key: string) {
      return map.get(key) ?? null;
    },
    key(index: number) {
      return Array.from(map.keys())[index] ?? null;
    },
    removeItem(key: string) {
      map.delete(key);
    },
    setItem(key: string, value: string) {
      map.set(key, value);
    },
  };
}

describe('Mobile localStorage persistence helpers', () => {
  it('saves, trims, reads, and clears passcode cleanly', () => {
    const storage = createMemoryStorage();
    expect(readSavedPasscode(storage)).toBeNull();

    savePasscode('  ABCD-2345  ', storage);
    expect(storage.getItem(PASSCODE_STORAGE_KEY)).toBe('ABCD-2345');
    expect(readSavedPasscode(storage)).toBe('ABCD-2345');

    clearSavedPasscode(storage);
    expect(readSavedPasscode(storage)).toBeNull();

    savePasscode('   ', storage);
    expect(readSavedPasscode(storage)).toBeNull();
  });

  it('saves and validates AudioPreset values', () => {
    const storage = createMemoryStorage();
    expect(readSavedPreset(storage)).toBeNull();

    savePreset('travelResilient', storage);
    expect(storage.getItem(PRESET_STORAGE_KEY)).toBe('travelResilient');
    expect(readSavedPreset(storage)).toBe('travelResilient');

    storage.setItem(PRESET_STORAGE_KEY, 'unknownPreset');
    expect(readSavedPreset(storage)).toBeNull();
  });

  it('handles unavailable or throwing Storage gracefully', () => {
    const throwingStorage: Storage = {
      length: 0,
      clear() {
        throw new Error('blocked');
      },
      getItem() {
        throw new Error('blocked');
      },
      key() {
        return null;
      },
      removeItem() {
        throw new Error('blocked');
      },
      setItem() {
        throw new Error('blocked');
      },
    };

    expect(() => savePasscode('ABCD-2345', throwingStorage)).not.toThrow();
    expect(readSavedPasscode(throwingStorage)).toBeNull();
    expect(() => clearSavedPasscode(throwingStorage)).not.toThrow();
    expect(() => savePreset('studioVoice', throwingStorage)).not.toThrow();
    expect(readSavedPreset(throwingStorage)).toBeNull();
    expect(readSavedPasscode(null)).toBeNull();
  });
});

describe('WebRtcMicClient return audio autoplay recovery', () => {
  it('reports blocked autoplay and clears blocked state when resumeReturnAudio succeeds', async () => {
    const blockedEvents: boolean[] = [];
    let shouldReject = true;

    const fakeAudioEl = {
      autoplay: false,
      muted: false,
      playsInline: false,
      srcObject: null as unknown,
      setAttribute: vi.fn(),
      play: vi.fn(() =>
        shouldReject
          ? Promise.reject(new DOMException('Autoplay blocked', 'NotAllowedError'))
          : Promise.resolve(),
      ),
      pause: vi.fn(),
      remove: vi.fn(),
    };

    const origDocument = (globalThis as { document?: unknown }).document;
    const origWindow = (globalThis as { window?: unknown }).window;
    const origCancelRaf = (globalThis as { cancelAnimationFrame?: unknown }).cancelAnimationFrame;
    (globalThis as { document?: unknown }).document = {
      createElement: vi.fn(() => fakeAudioEl),
      body: { appendChild: vi.fn() },
    };
    (globalThis as { window?: unknown }).window = {
      clearInterval: vi.fn(),
      clearTimeout: vi.fn(),
    };
    (globalThis as { cancelAnimationFrame?: unknown }).cancelAnimationFrame = vi.fn();

    try {
      const client = new WebRtcMicClient({
        onSignalingState: () => {},
        onWebRtcState: () => {},
        onError: () => {},
        onLocalVu: () => {},
        onRemoteTelemetry: () => {},
        onReturnAudioActive: () => {},
        onReturnAudioBlocked: (blocked) => blockedEvents.push(blocked),
        onLatencyProbeResult: () => {},
      });

      // Prime the gesture-bound return audio element
      (client as unknown as { ensureReturnAudioElement: () => typeof fakeAudioEl }).ensureReturnAudioElement();
      const firstAttempt = await client.resumeReturnAudio();
      expect(firstAttempt).toBe(false);
      expect(blockedEvents).toEqual([true]);

      shouldReject = false;
      const retryAttempt = await client.resumeReturnAudio();
      expect(retryAttempt).toBe(true);
      expect(blockedEvents).toEqual([true, false]);

      client.stop();
      expect(blockedEvents).toEqual([true, false, false]);
    } finally {
      (globalThis as { document?: unknown }).document = origDocument;
      (globalThis as { window?: unknown }).window = origWindow;
      (globalThis as { cancelAnimationFrame?: unknown }).cancelAnimationFrame = origCancelRaf;
    }
  });

  it('sets a slightly higher return playout delay only for musicHiFi', () => {
    expect(PRESET_CONFIGS.musicHiFi.returnPlayoutDelayMs).toBe(60);
    expect(PRESET_CONFIGS.studioVoice.returnPlayoutDelayMs).toBe(20);
    expect(PRESET_CONFIGS.ultraLowLan.returnPlayoutDelayMs).toBe(20);
    expect(PRESET_CONFIGS.travelResilient.returnPlayoutDelayMs).toBe(20);
  });
});
