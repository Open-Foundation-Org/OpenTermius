const memoryStore = new Map<string, string>();
let hydrated = false;

function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && Boolean((window as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__);
}

function safeLocalGet(key: string): string | null {
  if (typeof window === 'undefined') return null;
  try {
    return window.localStorage.getItem(key);
  } catch {
    return null;
  }
}

function safeLocalSet(key: string, value: string): void {
  if (typeof window === 'undefined') return;
  try {
    window.localStorage.setItem(key, value);
  } catch {
    // WebView2 LocalStorage may be locked or ephemeral during updates; memoryStore + Rust disk store remain intact
  }
}

function safeLocalRemove(key: string): void {
  if (typeof window === 'undefined') return;
  try {
    window.localStorage.removeItem(key);
  } catch {
    // Ignore WebView2 storage errors
  }
}

function collectLocalStorageSnapshot(): Record<string, string> {
  const snapshot: Record<string, string> = {};
  if (typeof window === 'undefined') return snapshot;
  try {
    for (let i = 0; i < window.localStorage.length; i++) {
      const k = window.localStorage.key(i);
      if (k && k.startsWith('opentermius_')) {
        const val = window.localStorage.getItem(k);
        if (val !== null) {
          snapshot[k] = val;
        }
      }
    }
  } catch {
    // Ignore storage enumeration failure
  }
  return snapshot;
}

export async function hydrateNativeStorage(): Promise<void> {
  if (hydrated || typeof window === 'undefined') return;
  hydrated = true;

  const localSnapshot = collectLocalStorageSnapshot();
  for (const [k, v] of Object.entries(localSnapshot)) {
    memoryStore.set(k, v);
  }

  if (!isTauriRuntime()) return;

  try {
    const { invoke } = await import('@tauri-apps/api/core');
    const diskMap = await invoke<Record<string, string>>('app_storage_load');

    if (diskMap && typeof diskMap === 'object') {
      for (const [k, v] of Object.entries(diskMap)) {
        if (typeof v === 'string') {
          memoryStore.set(k, v);
          safeLocalSet(k, v);
        }
      }
    }

    // Migrate any pre-existing localStorage keys that are not yet on disk
    const toMigrate: Record<string, string> = {};
    for (const [k, v] of Object.entries(localSnapshot)) {
      if (!diskMap || !(k in diskMap)) {
        toMigrate[k] = v;
      }
    }
    if (Object.keys(toMigrate).length > 0) {
      await invoke('app_storage_set', { entries: toMigrate });
    }
  } catch {
    // Fall back gracefully to memoryStore + localStorage
  }
}

export const nativeStore = {
  getItem(key: string): string | null {
    if (memoryStore.has(key)) {
      return memoryStore.get(key) ?? null;
    }
    const val = safeLocalGet(key);
    if (val !== null) {
      memoryStore.set(key, val);
    }
    return val;
  },

  async setItem(key: string, value: string): Promise<void> {
    memoryStore.set(key, value);
    safeLocalSet(key, value);
    if (isTauriRuntime()) {
      try {
        const { invoke } = await import('@tauri-apps/api/core');
        await invoke('app_storage_set', { entries: { [key]: value } });
      } catch {
        // Keep memoryStore + localStorage updated even if IPC fails
      }
    }
  },

  async removeItem(key: string): Promise<void> {
    memoryStore.delete(key);
    safeLocalRemove(key);
    if (isTauriRuntime()) {
      try {
        const { invoke } = await import('@tauri-apps/api/core');
        await invoke('app_storage_remove', { keys: [key] });
      } catch {
        // Ignore IPC error
      }
    }
  },

  setItemSync(key: string, value: string): void {
    memoryStore.set(key, value);
    safeLocalSet(key, value);
    if (isTauriRuntime()) {
      void import('@tauri-apps/api/core')
        .then(({ invoke }) => invoke('app_storage_set', { entries: { [key]: value } }))
        .catch(() => {});
    }
  },

  removeItemSync(key: string): void {
    memoryStore.delete(key);
    safeLocalRemove(key);
    if (isTauriRuntime()) {
      void import('@tauri-apps/api/core')
        .then(({ invoke }) => invoke('app_storage_remove', { keys: [key] }))
        .catch(() => {});
    }
  }
};
