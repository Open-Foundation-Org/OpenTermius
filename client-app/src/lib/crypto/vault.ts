// OpenTermius Client-Side WebCrypto E2EE Adapter (AES-256-GCM + PBKDF2)
import { nativeStore } from '../storage/nativeStore';

const KEY_PROMISE_CACHE = new Map<string, Promise<CryptoKey>>();
const FALLBACK_SECRET_KEY = 'opentermius-e2ee-default-vault-secret';
const APP_SALT = new TextEncoder().encode('OpenTermius-E2EE-Salt-v1');
const MASTER_PASSPHRASE_STORAGE_KEY = 'opentermius_master_passphrase';

export function generateRandomVaultKey(): string {
  const bytes = new Uint8Array(32);
  window.crypto.getRandomValues(bytes);
  return Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
}

export function getMasterPassphrase(): string {
  if (typeof window === 'undefined') return '';
  return nativeStore.getItem(MASTER_PASSPHRASE_STORAGE_KEY)?.trim() || '';
}

export function clearCryptoKeyCache(): void {
  KEY_PROMISE_CACHE.clear();
}

export function setMasterPassphrase(passphrase: string): void {
  if (typeof window === 'undefined') return;
  const trimmed = passphrase.trim();
  if (trimmed) {
    nativeStore.setItemSync(MASTER_PASSPHRASE_STORAGE_KEY, trimmed);
  } else {
    nativeStore.removeItemSync(MASTER_PASSPHRASE_STORAGE_KEY);
  }
  KEY_PROMISE_CACHE.clear();
}

function buildEffectiveSecret(vaultSecret?: string, includeMasterPassphrase = true): string {
  const base = vaultSecret?.trim() || FALLBACK_SECRET_KEY;
  if (!includeMasterPassphrase) return base;
  const master = getMasterPassphrase();
  return master ? `${base}::${master}` : base;
}

export async function deriveKeyFromPassword(password: string, salt: Uint8Array): Promise<CryptoKey> {
  const enc = new TextEncoder();
  const keyMaterial = await window.crypto.subtle.importKey(
    'raw',
    enc.encode(password),
    'PBKDF2',
    false,
    ['deriveBits', 'deriveKey']
  );

  return window.crypto.subtle.deriveKey(
    {
      name: 'PBKDF2',
      salt: salt as BufferSource,
      iterations: 100000,
      hash: 'SHA-256'
    },
    keyMaterial,
    { name: 'AES-GCM', length: 256 },
    false,
    ['encrypt', 'decrypt']
  );
}

async function getCachedVaultKey(vaultSecret?: string, includeMasterPassphrase = true): Promise<CryptoKey | null> {
  if (typeof window === 'undefined' || !window.crypto?.subtle) return null;
  const secret = buildEffectiveSecret(vaultSecret, includeMasterPassphrase);
  let promise = KEY_PROMISE_CACHE.get(secret);
  if (!promise) {
    promise = deriveKeyFromPassword(secret, APP_SALT).catch((err) => {
      KEY_PROMISE_CACHE.delete(secret);
      throw err;
    });
    KEY_PROMISE_CACHE.set(secret, promise);
  }
  return promise;
}

export async function encryptVaultItem(
  payload: unknown,
  vaultKey: CryptoKey
): Promise<{ ciphertext: string; nonce: string }> {
  const enc = new TextEncoder();
  const jsonBytes = enc.encode(JSON.stringify(payload));

  // Generate 96-bit (12-byte) initialization vector
  const iv = window.crypto.getRandomValues(new Uint8Array(12));

  const encryptedBuffer = await window.crypto.subtle.encrypt(
    {
      name: 'AES-GCM',
      iv
    },
    vaultKey,
    jsonBytes
  );

  return {
    ciphertext: bufferToBase64(new Uint8Array(encryptedBuffer)),
    nonce: bufferToBase64(iv)
  };
}

export async function decryptVaultItem<T>(
  ciphertextBase64: string,
  nonceBase64: string,
  vaultKey: CryptoKey
): Promise<T> {
  const iv = base64ToBuffer(nonceBase64);
  const encryptedBytes = base64ToBuffer(ciphertextBase64);

  const decryptedBuffer = await window.crypto.subtle.decrypt(
    {
      name: 'AES-GCM',
      iv: iv as BufferSource
    },
    vaultKey,
    encryptedBytes as BufferSource
  );

  const dec = new TextDecoder();
  return JSON.parse(dec.decode(decryptedBuffer)) as T;
}

export async function encryptVaultPayload(
  payload: unknown,
  vaultSecret?: string
): Promise<{ ciphertext: string; nonce: string }> {
  const key = await getCachedVaultKey(vaultSecret);
  if (!key) {
    throw new Error('WebCrypto (AES-256-GCM) is unavailable in this environment. Use HTTPS or the native app.');
  }
  return encryptVaultItem(payload, key);
}

export async function decryptVaultPayload<T>(
  ciphertextBase64: string,
  nonceBase64: string,
  vaultSecret?: string
): Promise<T | null> {
  if (!ciphertextBase64) return null;

  const key = await getCachedVaultKey(vaultSecret, true);
  if (key && nonceBase64) {
    try {
      return await decryptVaultItem<T>(ciphertextBase64, nonceBase64, key);
    } catch {
      // Fallback to raw vaultSecret (without master passphrase) or default secret below
    }
    if (getMasterPassphrase()) {
      try {
        const rawVaultKey = await getCachedVaultKey(vaultSecret, false);
        if (rawVaultKey) return await decryptVaultItem<T>(ciphertextBase64, nonceBase64, rawVaultKey);
      } catch {
        // Continue fallback chain
      }
    }
    if (vaultSecret && vaultSecret !== FALLBACK_SECRET_KEY) {
      try {
        const defaultKey = await getCachedVaultKey(FALLBACK_SECRET_KEY, false);
        if (defaultKey) return await decryptVaultItem<T>(ciphertextBase64, nonceBase64, defaultKey);
      } catch {
        // Fallback to legacy Base64 JSON below
      }
    }
  }

  // Backward compatibility for legacy unencrypted Base64 items
  try {
    return JSON.parse(atob(ciphertextBase64)) as T;
  } catch {
    return null;
  }
}

// Binary frame header magic (2 bytes: 0x4F 0x54 = "OT") + 12-byte AES-GCM IV + ciphertext+tag
const E2EE_FRAME_MAGIC_0 = 0x4f;
const E2EE_FRAME_MAGIC_1 = 0x54;

export async function encryptRelayFrame(
  plainBytes: Uint8Array,
  vaultSecret?: string
): Promise<Uint8Array> {
  // Always use the shared team vault secret (without device-local master passphrase) so teammates can decrypt
  const key = await getCachedVaultKey(vaultSecret, false);
  if (!key) {
    throw new Error('WebCrypto (AES-256-GCM) is unavailable; refusing to send unencrypted relay frame.');
  }

  const iv = window.crypto.getRandomValues(new Uint8Array(12));
  const encryptedBuffer = await window.crypto.subtle.encrypt(
    { name: 'AES-GCM', iv },
    key,
    plainBytes as BufferSource
  );
  const cipherBytes = new Uint8Array(encryptedBuffer);
  const frame = new Uint8Array(2 + 12 + cipherBytes.byteLength);
  frame[0] = E2EE_FRAME_MAGIC_0;
  frame[1] = E2EE_FRAME_MAGIC_1;
  frame.set(iv, 2);
  frame.set(cipherBytes, 14);
  return frame;
}

export async function decryptRelayFrame(
  frameBytes: Uint8Array,
  vaultSecret?: string
): Promise<Uint8Array> {
  if (
    frameBytes.byteLength <= 14 + 16 ||
    frameBytes[0] !== E2EE_FRAME_MAGIC_0 ||
    frameBytes[1] !== E2EE_FRAME_MAGIC_1
  ) {
    // Drop untrusted plaintext/untagged frames instead of rendering unencrypted data
    return new Uint8Array(0);
  }

  const key = await getCachedVaultKey(vaultSecret, false);
  if (!key) return new Uint8Array(0);

  const iv = frameBytes.subarray(2, 14);
  const cipherBytes = frameBytes.subarray(14);
  try {
    const decryptedBuffer = await window.crypto.subtle.decrypt(
      { name: 'AES-GCM', iv: iv as BufferSource },
      key,
      cipherBytes as BufferSource
    );
    return new Uint8Array(decryptedBuffer);
  } catch {
    if (vaultSecret && vaultSecret !== FALLBACK_SECRET_KEY) {
      try {
        const fallbackKey = await getCachedVaultKey(FALLBACK_SECRET_KEY, false);
        if (fallbackKey) {
          const buf = await window.crypto.subtle.decrypt(
            { name: 'AES-GCM', iv: iv as BufferSource },
            fallbackKey,
            cipherBytes as BufferSource
          );
          return new Uint8Array(buf);
        }
      } catch {
        // drop undecryptable frame
      }
    }
    return new Uint8Array(0);
  }
}

function bufferToBase64(buffer: Uint8Array): string {
  const CHUNK = 0x8000;
  const parts: string[] = [];
  for (let i = 0; i < buffer.byteLength; i += CHUNK) {
    parts.push(String.fromCharCode.apply(null, Array.from(buffer.subarray(i, i + CHUNK))));
  }
  return btoa(parts.join(''));
}

function base64ToBuffer(base64: string): Uint8Array {
  const binary = atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}
