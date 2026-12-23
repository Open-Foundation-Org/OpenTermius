// OpenTermius Production API Client & Transport Layer
import { nativeStore } from '../storage/nativeStore';

export interface AuthResponse {
  user: {
    id: string;
    email: string;
    name: string;
    created_at: string;
  };
  token: string;
  refresh_token?: string;
}

export interface ApiVault {
  id: string;
  owner_id: string;
  name: string;
  type: 'personal' | 'team';
  encrypted_key: string;
  created_at: string;
  updated_at: string;
}

export interface ApiVaultItem {
  id: string;
  vault_id: string;
  kind: 'host' | 'key' | 'identity' | 'snippet' | 'tunnel';
  label: string;
  ciphertext: string;
  nonce: string;
  version: number;
  created_at: string;
  updated_at: string;
}

export interface ApiVaultMember {
  id: string;
  vault_id: string;
  user_id: string;
  name?: string;
  email?: string;
  role: 'owner' | 'admin' | 'member';
  created_at: string;
}

export interface ApiSftpFile {
  name: string;
  path: string;
  isDir: boolean;
  size: number;
  modTime: string;
  permissions: string;
}

export interface SftpHostConfig {
  address: string;
  port?: number;
  username: string;
  authType?: 'password' | 'key';
  password?: string;
  privateKey?: string;
  passphrase?: string;
}

export interface RelayParticipant {
  user_id: string;
  user_name: string;
  mode: 'host' | 'control' | 'view';
}

export interface ActiveSessionInfo {
  session_id: string;
  vault_id: string;
  vault_name: string;
  host_label: string;
  started_at: string;
  approved_request_id?: string;
  approved_mode?: 'view' | 'control';
  viewers?: RelayParticipant[];
}

export interface DevicePresence {
  user_id: string;
  user_name: string;
  user_email: string;
  device_id: string;
  device_name: string;
  platform: string;
  online: boolean;
  last_seen_at: string;
  active_sessions: ActiveSessionInfo[];
}

export interface RemoteRequest {
  id: string;
  session_id: string;
  vault_id: string;
  host_label: string;
  owner_id: string;
  requester_id: string;
  requester_name: string;
  requester_email: string;
  mode: 'view' | 'control';
  status: 'pending' | 'approved' | 'rejected';
  created_at: string;
}

type SyncQueueOp =
  | {
      op: 'create';
      vaultId: string;
      tempId: string;
      item: {
        kind: 'host' | 'key' | 'identity' | 'snippet' | 'tunnel';
        label: string;
        ciphertext: string;
        nonce: string;
      };
    }
  | {
      op: 'update';
      vaultId: string;
      itemId: string;
      item: {
        label: string;
        ciphertext: string;
        nonce: string;
      };
    }
  | {
      op: 'delete';
      vaultId: string;
      itemId: string;
    }
  | {
      op: 'move';
      sourceVaultId: string;
      itemId: string;
      targetVaultId: string;
    };

const GW_USER_CACHE_KEY = 'opentermius_gw_user_cache';
const GW_VAULTS_CACHE_KEY = 'opentermius_gw_vaults_cache';
const GW_ITEMS_CACHE_PREFIX = 'opentermius_gw_items_cache_';
const GW_SYNC_QUEUE_KEY = 'opentermius_gw_sync_queue';

class ApiClient {
  private token: string | null = null;
  private refreshToken: string | null = null;
  private refreshPromise: Promise<boolean> | null = null;
  private apiBase: string = 'http://localhost:8080/api/v1';
  private standalone: boolean = false;
  private gatewayOnline: boolean = true;
  private isFlushing: boolean = false;
  private onSyncListeners: Set<(syncedCount: number) => void> = new Set();
  private inFlightVaultItems: Map<string, Promise<ApiVaultItem[]>> = new Map();

  constructor() {
    if (typeof window !== 'undefined') {
      this.reloadFromStorage();
      window.addEventListener('online', () => {
        if (!this.standalone && this.token) {
          void this.flushSyncQueue();
        }
      });
    }
  }

  reloadFromStorage() {
    if (typeof window === 'undefined') return;
    this.token = nativeStore.getItem('opentermius_jwt_token');
    this.refreshToken = nativeStore.getItem('opentermius_refresh_token');
    this.apiBase = nativeStore.getItem('opentermius_api_base') || 'http://localhost:8080/api/v1';
    this.standalone = nativeStore.getItem('opentermius_mode') === 'standalone';
  }

  onSyncComplete(cb: (syncedCount: number) => void): () => void {
    this.onSyncListeners.add(cb);
    return () => this.onSyncListeners.delete(cb);
  }

  getPendingSyncCount(): number {
    return this.readSyncQueue().length;
  }

  private isNetworkError(err: unknown): boolean {
    if (typeof navigator !== 'undefined' && !navigator.onLine) return true;
    if (err instanceof TypeError) return true;
    if (err instanceof DOMException && (err.name === 'AbortError' || err.name === 'TimeoutError')) return true;
    const status = (err as { status?: number } | null)?.status;
    if (typeof status === 'number' && status >= 500) return true;
    const msg = err instanceof Error ? err.message : String(err);
    return /failed to fetch|networkerror|load failed|network request failed|econnrefused|timed out|timeout|aborted|bad gateway|service unavailable|gateway timeout|unexpected token/i.test(msg);
  }

  private readJson<T>(key: string, fallback: T): T {
    if (typeof window === 'undefined') return fallback;
    try {
      const raw = nativeStore.getItem(key);
      return raw ? (JSON.parse(raw) as T) : fallback;
    } catch {
      return fallback;
    }
  }

  private writeJson(key: string, value: unknown) {
    if (typeof window === 'undefined') return;
    nativeStore.setItemSync(key, JSON.stringify(value));
  }

  private readSyncQueue(): SyncQueueOp[] {
    return this.readJson<SyncQueueOp[]>(GW_SYNC_QUEUE_KEY, []);
  }

  private writeSyncQueue(queue: SyncQueueOp[]) {
    this.writeJson(GW_SYNC_QUEUE_KEY, queue);
  }

  private readGatewayItemsCache(vaultId: string): ApiVaultItem[] {
    return this.readJson<ApiVaultItem[]>(`${GW_ITEMS_CACHE_PREFIX}${vaultId}`, []);
  }

  private writeGatewayItemsCache(vaultId: string, items: ApiVaultItem[]) {
    this.writeJson(`${GW_ITEMS_CACHE_PREFIX}${vaultId}`, items);
  }

  private enqueueOfflineOp(op: SyncQueueOp) {
    const queue = this.readSyncQueue();
    if (op.op === 'update' && op.itemId.startsWith('local-pending-')) {
      const createIdx = queue.findIndex((q) => q.op === 'create' && q.tempId === op.itemId);
      if (createIdx !== -1) {
        const existing = queue[createIdx] as Extract<SyncQueueOp, { op: 'create' }>;
        existing.item = { ...existing.item, ...op.item };
        this.writeSyncQueue(queue);
        return;
      }
    }
    if (op.op === 'delete' && op.itemId.startsWith('local-pending-')) {
      const filtered = queue.filter((q) => !(q.op === 'create' && q.tempId === op.itemId) && !('itemId' in q && q.itemId === op.itemId));
      this.writeSyncQueue(filtered);
      return;
    }
    if (op.op === 'move' && op.itemId.startsWith('local-pending-')) {
      const createIdx = queue.findIndex((q) => q.op === 'create' && q.tempId === op.itemId);
      if (createIdx !== -1) {
        const existing = queue[createIdx] as Extract<SyncQueueOp, { op: 'create' }>;
        existing.vaultId = op.targetVaultId;
        this.writeSyncQueue(queue);
        return;
      }
    }
    queue.push(op);
    this.writeSyncQueue(queue);
  }

  async flushSyncQueue(): Promise<number> {
    if (this.standalone || !this.token || this.isFlushing) return 0;
    const queue = this.readSyncQueue();
    if (queue.length === 0) return 0;

    this.isFlushing = true;
    let syncedCount = 0;
    const idMap = new Map<string, string>();
    const processedOps = new Set<SyncQueueOp>();
    const retryOps: SyncQueueOp[] = [];

    try {
      for (let i = 0; i < queue.length; i++) {
        const op = queue[i];
        processedOps.add(op);
        try {
          if (op.op === 'create') {
            const created = await this.request<ApiVaultItem>(`/vaults/${op.vaultId}/items`, {
              method: 'POST',
              body: JSON.stringify(op.item)
            });
            idMap.set(op.tempId, created.id);
            const cached = this.readGatewayItemsCache(op.vaultId);
            this.writeGatewayItemsCache(
              op.vaultId,
              cached.map((c) => (c.id === op.tempId ? created : c))
            );
            syncedCount++;
          } else if (op.op === 'update') {
            const targetId = idMap.get(op.itemId) ?? op.itemId;
            await this.request<ApiVaultItem>(`/vaults/${op.vaultId}/items/${targetId}`, {
              method: 'PUT',
              body: JSON.stringify(op.item)
            });
            syncedCount++;
          } else if (op.op === 'delete') {
            const targetId = idMap.get(op.itemId) ?? op.itemId;
            await this.request<{ status: string }>(`/vaults/${op.vaultId}/items/${targetId}`, {
              method: 'DELETE'
            });
            syncedCount++;
          } else if (op.op === 'move') {
            const targetId = idMap.get(op.itemId) ?? op.itemId;
            await this.request<{ status: string }>(`/vaults/${op.sourceVaultId}/items/${targetId}/move`, {
              method: 'PUT',
              body: JSON.stringify({ target_vault_id: op.targetVaultId })
            });
            syncedCount++;
          }
        } catch (err) {
          if (this.isNetworkError(err)) {
            retryOps.push(...queue.slice(i));
            break;
          }
          // Non-network error (e.g. item already deleted): drop stale op
        }
      }
      // Preserve any ops enqueued while this flush was awaiting network calls
      const latestQueue = this.readSyncQueue();
      const newlyAdded = latestQueue.slice(queue.length);
      this.writeSyncQueue([...retryOps, ...newlyAdded]);
      if (syncedCount > 0) {
        this.onSyncListeners.forEach((cb) => cb(syncedCount));
      }
      return syncedCount;
    } finally {
      this.isFlushing = false;
    }
  }

  async syncStandaloneToGateway(): Promise<number> {
    if (this.standalone || !this.token || typeof window === 'undefined') return 0;

    const localVaults = this.readJson<ApiVault[]>('opentermius_local_vaults', []);
    const vaultIds = localVaults.length > 0 ? localVaults.map((v) => v.id) : ['local-vault-primary'];

    const localItemsByVault = vaultIds
      .map((id) => ({
        vaultId: id,
        items: this.readJson<ApiVaultItem[]>(`opentermius_local_items_${id}`, [])
      }))
      .filter((entry) => entry.items.length > 0);

    if (localItemsByVault.length === 0) return 0;

    let gwVaults = await this.request<ApiVault[]>('/vaults');
    let personalVault = gwVaults.find((v) => v.type === 'personal') ?? gwVaults[0];
    if (!personalVault) {
      const randBytes = new Uint8Array(32);
      window.crypto.getRandomValues(randBytes);
      const randHex = Array.from(randBytes, (b) => b.toString(16).padStart(2, '0')).join('');
      personalVault = await this.request<ApiVault>('/vaults', {
        method: 'POST',
        body: JSON.stringify({
          name: 'Personal Cloud Vault',
          type: 'personal',
          encrypted_key: randHex
        })
      });
    }

    const { decryptVaultPayload, encryptVaultPayload } = await import('../crypto/vault');
    const existingItems = await this.request<ApiVaultItem[]>(`/vaults/${personalVault.id}/items`);
    const existingKeys = new Set(existingItems.map((i) => `${i.kind}:${i.label}`));

    let migratedCount = 0;
    for (const entry of localItemsByVault) {
      const localSecret = localVaults.find((v) => v.id === entry.vaultId)?.encrypted_key;
      const remainingLocal: ApiVaultItem[] = [];
      for (const item of entry.items) {
        const dedupeKey = `${item.kind}:${item.label}`;
        if (existingKeys.has(dedupeKey)) {
          continue;
        }
        try {
          // Decrypt using the standalone vault's key and re-encrypt with the Gateway personal vault's key
          const plain = await decryptVaultPayload<unknown>(item.ciphertext, item.nonce, localSecret);
          if (plain === null) {
            // Preserve item locally rather than uploading undecryptable ciphertext or deleting user data
            remainingLocal.push(item);
            continue;
          }
          const reEncrypted = await encryptVaultPayload(plain, personalVault.encrypted_key);
          await this.request<ApiVaultItem>(`/vaults/${personalVault.id}/items`, {
            method: 'POST',
            body: JSON.stringify({
              kind: item.kind,
              label: item.label,
              ciphertext: reEncrypted.ciphertext,
              nonce: reEncrypted.nonce
            })
          });
          existingKeys.add(dedupeKey);
          migratedCount++;
        } catch {
          remainingLocal.push(item);
        }
      }
      if (remainingLocal.length === 0) {
        await nativeStore.removeItem(`opentermius_local_items_${entry.vaultId}`);
      } else {
        await nativeStore.setItem(`opentermius_local_items_${entry.vaultId}`, JSON.stringify(remainingLocal));
      }
    }

    return migratedCount;
  }

  setGateway(apiBase: string) {
    this.apiBase = apiBase.replace(/\/+$/, '');
    if (typeof window !== 'undefined') {
      nativeStore.setItemSync('opentermius_api_base', this.apiBase);
    }
  }

  getApiBase(): string {
    return this.apiBase;
  }

  isStandalone(): boolean {
    return this.standalone;
  }

  getVaultSecret(vaultId?: string): string | undefined {
    if (!vaultId || typeof window === 'undefined') return undefined;
    const key = this.standalone ? 'opentermius_local_vaults' : GW_VAULTS_CACHE_KEY;
    const cached = this.readJson<ApiVault[]>(key, []);
    return cached.find((v) => v.id === vaultId)?.encrypted_key;
  }

  async setStandalone(enabled: boolean): Promise<void> {
    this.standalone = enabled;
    if (typeof window !== 'undefined') {
      if (enabled) {
        await nativeStore.setItem('opentermius_mode', 'standalone');
      } else {
        await nativeStore.removeItem('opentermius_mode');
      }
    }
  }

  setToken(token: string, refreshToken?: string) {
    this.token = token;
    if (typeof window !== 'undefined') {
      nativeStore.setItemSync('opentermius_jwt_token', token);
    }
    if (refreshToken !== undefined) {
      this.refreshToken = refreshToken || null;
      if (typeof window !== 'undefined') {
        if (refreshToken) {
          nativeStore.setItemSync('opentermius_refresh_token', refreshToken);
        } else {
          nativeStore.removeItemSync('opentermius_refresh_token');
        }
      }
    }
  }

  getToken(): string | null {
    return this.token;
  }

  clearToken() {
    this.token = null;
    this.refreshToken = null;
    this.standalone = false;
    this.inFlightVaultItems.clear();
    if (typeof window !== 'undefined') {
      nativeStore.removeItemSync('opentermius_jwt_token');
      nativeStore.removeItemSync('opentermius_refresh_token');
      nativeStore.removeItemSync('opentermius_mode');
      nativeStore.removeItemSync(GW_USER_CACHE_KEY);
      nativeStore.removeItemSync(GW_VAULTS_CACHE_KEY);
      nativeStore.removeItemSync(GW_SYNC_QUEUE_KEY);
      const keysToRemove: string[] = [];
      for (let i = 0; i < window.localStorage.length; i++) {
        const k = window.localStorage.key(i);
        if (k && k.startsWith(GW_ITEMS_CACHE_PREFIX)) keysToRemove.push(k);
      }
      for (const k of keysToRemove) {
        nativeStore.removeItemSync(k);
      }
    }
  }

  private async tryRefreshAccessToken(): Promise<boolean> {
    if (!this.refreshToken) return false;
    if (this.refreshPromise) return this.refreshPromise;

    this.refreshPromise = (async () => {
      try {
        const res = await this.request<AuthResponse>(
          '/auth/refresh',
          {
            method: 'POST',
            body: JSON.stringify({ refresh_token: this.refreshToken })
          },
          true
        );
        if (!res.token) return false;
        this.setToken(res.token, res.refresh_token ?? this.refreshToken ?? undefined);
        if (res.user) this.writeJson(GW_USER_CACHE_KEY, res.user);
        return true;
      } catch {
        return false;
      } finally {
        this.refreshPromise = null;
      }
    })();

    return this.refreshPromise;
  }

  private async request<T>(path: string, options: RequestInit = {}, skipAuthRefresh = false): Promise<T> {
    const headers = new Headers(options.headers || {});
    headers.set('Content-Type', 'application/json');

    if (this.token && path !== '/auth/login' && path !== '/auth/refresh') {
      headers.set('Authorization', `Bearer ${this.token}`);
    }

    const controller = !options.signal ? new AbortController() : null;
    const timeoutId = controller ? setTimeout(() => controller.abort(), 8000) : null;

    let response: Response;
    try {
      response = await fetch(`${this.apiBase}${path}`, {
        ...options,
        headers,
        signal: options.signal ?? controller?.signal
      });
    } finally {
      if (timeoutId) clearTimeout(timeoutId);
    }

    if (
      response.status === 401 &&
      !skipAuthRefresh &&
      path !== '/auth/login' &&
      path !== '/auth/refresh' &&
      this.refreshToken
    ) {
      const refreshed = await this.tryRefreshAccessToken();
      if (refreshed) {
        return this.request<T>(path, options, true);
      }
    }

    if (!response.ok) {
      let errorMsg = `API Error: ${response.status} ${response.statusText}`;
      try {
        const errJson = await response.json();
        if (errJson.error) errorMsg = errJson.error;
      } catch {
        // ignore
      }
      const apiErr = new Error(errorMsg) as Error & { status?: number };
      apiErr.status = response.status;
      throw apiErr;
    }

    this.gatewayOnline = true;
    return response.json() as Promise<T>;
  }

  // Auth Endpoints (Registration is handled exclusively by Gateway Web Console)
  async login(email: string, password: string): Promise<AuthResponse> {
    const res = await this.request<AuthResponse>('/auth/login', {
      method: 'POST',
      body: JSON.stringify({ email, password })
    });
    this.setToken(res.token, res.refresh_token);
    await this.setStandalone(false);
    this.writeJson(GW_USER_CACHE_KEY, res.user);
    return res;
  }

  async getMe() {
    if (this.standalone) {
      return { id: 'standalone-local-user', email: 'local@device', name: 'Standalone Operator' };
    }
    try {
      const me = await this.request<{ id: string; email: string; name: string }>('/auth/me');
      this.writeJson(GW_USER_CACHE_KEY, me);
      return me;
    } catch (err) {
      if (this.isNetworkError(err)) {
        this.gatewayOnline = false;
        const cached = this.readJson<{ id: string; email: string; name: string } | null>(GW_USER_CACHE_KEY, null);
        if (cached && this.token) return cached;
        const cachedVaults = this.readJson<ApiVault[]>(GW_VAULTS_CACHE_KEY, []);
        if (this.token && cachedVaults.length > 0) {
          return { id: 'cached-offline-user', email: '', name: 'Offline Operator' };
        }
      }
      throw err;
    }
  }

  // Vault Endpoints
  async getVaults(): Promise<ApiVault[]> {
    if (this.standalone) {
      const raw = nativeStore.getItem('opentermius_local_vaults');
      if (raw) {
        try {
          const parsed = JSON.parse(raw);
          if (Array.isArray(parsed) && parsed.length > 0) {
            return parsed;
          }
        } catch {}
      }
      const localKeyBytes = new Uint8Array(32);
      window.crypto.getRandomValues(localKeyBytes);
      const localKeyHex = Array.from(localKeyBytes, (b) => b.toString(16).padStart(2, '0')).join('');
      const initialVault: ApiVault = {
        id: 'local-vault-primary',
        owner_id: 'standalone-local-user',
        name: 'Local Standalone Vault',
        type: 'personal',
        encrypted_key: localKeyHex,
        created_at: new Date().toISOString(),
        updated_at: new Date().toISOString()
      };
      await nativeStore.setItem('opentermius_local_vaults', JSON.stringify([initialVault]));
      return [initialVault];
    }
    try {
      await this.flushSyncQueue();
      const vaults = await this.request<ApiVault[]>('/vaults');
      this.writeJson(GW_VAULTS_CACHE_KEY, vaults);
      return vaults;
    } catch (err) {
      if (this.isNetworkError(err)) {
        this.gatewayOnline = false;
        const cached = this.readJson<ApiVault[]>(GW_VAULTS_CACHE_KEY, []);
        if (cached.length > 0) return cached;
      }
      throw err;
    }
  }

  async createVault(name: string, type: 'personal' | 'team', encryptedKey: string): Promise<ApiVault> {
    if (this.standalone) {
      const vaults = await this.getVaults();
      const newVault: ApiVault = {
        id: crypto.randomUUID(),
        owner_id: 'standalone-local-user',
        name,
        type,
        encrypted_key: encryptedKey,
        created_at: new Date().toISOString(),
        updated_at: new Date().toISOString()
      };
      vaults.push(newVault);
      await nativeStore.setItem('opentermius_local_vaults', JSON.stringify(vaults));
      return newVault;
    }
    return this.request<ApiVault>('/vaults', {
      method: 'POST',
      body: JSON.stringify({ name, type, encrypted_key: encryptedKey })
    });
  }

  async getVaultItems(vaultId: string, kind?: string): Promise<ApiVaultItem[]> {
    if (this.standalone) {
      const raw = nativeStore.getItem(`opentermius_local_items_${vaultId}`);
      let items: ApiVaultItem[] = [];
      if (raw) {
        try {
          const parsed = JSON.parse(raw);
          if (Array.isArray(parsed)) items = parsed;
        } catch {}
      }
      if (kind) {
        return items.filter((i) => i.kind === kind);
      }
      return items;
    }
    try {
      let pending = this.inFlightVaultItems.get(vaultId);
      if (!pending) {
        pending = (async () => {
          await this.flushSyncQueue();
          const allItems = await this.request<ApiVaultItem[]>(`/vaults/${vaultId}/items`);
          this.writeGatewayItemsCache(vaultId, allItems);
          return allItems;
        })();
        this.inFlightVaultItems.set(vaultId, pending);
        pending.finally(() => {
          if (this.inFlightVaultItems.get(vaultId) === pending) {
            this.inFlightVaultItems.delete(vaultId);
          }
        });
      }
      const allItems = await pending;
      return kind ? allItems.filter((i) => i.kind === kind) : allItems;
    } catch (err) {
      if (this.isNetworkError(err)) {
        this.gatewayOnline = false;
        const cached = this.readGatewayItemsCache(vaultId);
        return kind ? cached.filter((i) => i.kind === kind) : cached;
      }
      throw err;
    }
  }

  async createVaultItem(
    vaultId: string,
    item: {
      kind: 'host' | 'key' | 'identity' | 'snippet' | 'tunnel';
      label: string;
      ciphertext: string;
      nonce: string;
    }
  ): Promise<ApiVaultItem> {
    if (this.standalone) {
      const items = await this.getVaultItems(vaultId);
      const created: ApiVaultItem = {
        id: crypto.randomUUID(),
        vault_id: vaultId,
        kind: item.kind,
        label: item.label,
        ciphertext: item.ciphertext,
        nonce: item.nonce,
        version: 1,
        created_at: new Date().toISOString(),
        updated_at: new Date().toISOString()
      };
      items.unshift(created);
      await nativeStore.setItem(`opentermius_local_items_${vaultId}`, JSON.stringify(items));
      return created;
    }
    try {
      const created = await this.request<ApiVaultItem>(`/vaults/${vaultId}/items`, {
        method: 'POST',
        body: JSON.stringify(item)
      });
      const cached = this.readGatewayItemsCache(vaultId);
      this.writeGatewayItemsCache(vaultId, [created, ...cached]);
      return created;
    } catch (err) {
      if (!this.isNetworkError(err)) throw err;
      const tempId = `local-pending-${crypto.randomUUID()}`;
      const optimistic: ApiVaultItem = {
        id: tempId,
        vault_id: vaultId,
        kind: item.kind,
        label: item.label,
        ciphertext: item.ciphertext,
        nonce: item.nonce,
        version: 1,
        created_at: new Date().toISOString(),
        updated_at: new Date().toISOString()
      };
      const cached = this.readGatewayItemsCache(vaultId);
      this.writeGatewayItemsCache(vaultId, [optimistic, ...cached]);
      this.enqueueOfflineOp({ op: 'create', vaultId, tempId, item });
      return optimistic;
    }
  }

  async updateVaultItem(
    vaultId: string,
    itemId: string,
    item: {
      label: string;
      ciphertext: string;
      nonce: string;
    }
  ): Promise<ApiVaultItem> {
    if (this.standalone) {
      const items = await this.getVaultItems(vaultId);
      const idx = items.findIndex((i) => i.id === itemId);
      if (idx !== -1) {
        items[idx] = {
          ...items[idx],
          label: item.label,
          ciphertext: item.ciphertext,
          nonce: item.nonce,
          version: items[idx].version + 1,
          updated_at: new Date().toISOString()
        };
        await nativeStore.setItem(`opentermius_local_items_${vaultId}`, JSON.stringify(items));
        return items[idx];
      }
      throw new Error('Item not found in local vault');
    }
    try {
      const updated = await this.request<ApiVaultItem>(`/vaults/${vaultId}/items/${itemId}`, {
        method: 'PUT',
        body: JSON.stringify(item)
      });
      const cached = this.readGatewayItemsCache(vaultId);
      this.writeGatewayItemsCache(
        vaultId,
        cached.map((c) => (c.id === itemId ? updated : c))
      );
      return updated;
    } catch (err) {
      if (!this.isNetworkError(err)) throw err;
      const cached = this.readGatewayItemsCache(vaultId);
      const idx = cached.findIndex((c) => c.id === itemId);
      const optimistic: ApiVaultItem = idx !== -1
        ? {
            ...cached[idx],
            label: item.label,
            ciphertext: item.ciphertext,
            nonce: item.nonce,
            version: cached[idx].version + 1,
            updated_at: new Date().toISOString()
          }
        : {
            id: itemId,
            vault_id: vaultId,
            kind: 'host',
            label: item.label,
            ciphertext: item.ciphertext,
            nonce: item.nonce,
            version: 1,
            created_at: new Date().toISOString(),
            updated_at: new Date().toISOString()
          };
      if (idx !== -1) {
        cached[idx] = optimistic;
      } else {
        cached.unshift(optimistic);
      }
      this.writeGatewayItemsCache(vaultId, cached);
      this.enqueueOfflineOp({ op: 'update', vaultId, itemId, item });
      return optimistic;
    }
  }

  async deleteVaultItem(vaultId: string, itemId: string): Promise<{ status: string }> {
    if (this.standalone) {
      const items = await this.getVaultItems(vaultId);
      const filtered = items.filter((i) => i.id !== itemId);
      await nativeStore.setItem(`opentermius_local_items_${vaultId}`, JSON.stringify(filtered));
      return { status: 'deleted' };
    }
    try {
      const res = await this.request<{ status: string }>(`/vaults/${vaultId}/items/${itemId}`, {
        method: 'DELETE'
      });
      const cached = this.readGatewayItemsCache(vaultId);
      this.writeGatewayItemsCache(vaultId, cached.filter((c) => c.id !== itemId));
      return res;
    } catch (err) {
      if (!this.isNetworkError(err)) throw err;
      const cached = this.readGatewayItemsCache(vaultId);
      this.writeGatewayItemsCache(vaultId, cached.filter((c) => c.id !== itemId));
      this.enqueueOfflineOp({ op: 'delete', vaultId, itemId });
      return { status: 'queued' };
    }
  }

  async moveVaultItem(sourceVaultId: string, itemId: string, targetVaultId: string): Promise<{ status: string }> {
    if (this.standalone) {
      const sourceItems = await this.getVaultItems(sourceVaultId);
      const targetItems = await this.getVaultItems(targetVaultId);
      const itemToMove = sourceItems.find((i) => i.id === itemId);
      if (itemToMove) {
        const updatedSource = sourceItems.filter((i) => i.id !== itemId);
        await nativeStore.setItem(`opentermius_local_items_${sourceVaultId}`, JSON.stringify(updatedSource));
        itemToMove.vault_id = targetVaultId;
        targetItems.unshift(itemToMove);
        await nativeStore.setItem(`opentermius_local_items_${targetVaultId}`, JSON.stringify(targetItems));
      }
      return { status: 'moved' };
    }
    if (itemId.startsWith('local-pending-')) {
      const sourceCached = this.readGatewayItemsCache(sourceVaultId);
      const itemToMove = sourceCached.find((i) => i.id === itemId);
      this.writeGatewayItemsCache(sourceVaultId, sourceCached.filter((i) => i.id !== itemId));
      if (itemToMove) {
        const targetCached = this.readGatewayItemsCache(targetVaultId);
        this.writeGatewayItemsCache(targetVaultId, [{ ...itemToMove, vault_id: targetVaultId }, ...targetCached]);
      }
      this.enqueueOfflineOp({ op: 'move', sourceVaultId, itemId, targetVaultId });
      void this.flushSyncQueue();
      return { status: 'moved' };
    }
    try {
      await this.flushSyncQueue();
      const res = await this.request<{ status: string }>(`/vaults/${sourceVaultId}/items/${itemId}/move`, {
        method: 'PUT',
        body: JSON.stringify({ target_vault_id: targetVaultId })
      });
      const sourceCached = this.readGatewayItemsCache(sourceVaultId);
      const itemToMove = sourceCached.find((i) => i.id === itemId);
      this.writeGatewayItemsCache(sourceVaultId, sourceCached.filter((i) => i.id !== itemId));
      if (itemToMove) {
        const targetCached = this.readGatewayItemsCache(targetVaultId);
        this.writeGatewayItemsCache(targetVaultId, [{ ...itemToMove, vault_id: targetVaultId }, ...targetCached]);
      }
      return res;
    } catch (err) {
      if (!this.isNetworkError(err)) throw err;
      const sourceCached = this.readGatewayItemsCache(sourceVaultId);
      const itemToMove = sourceCached.find((i) => i.id === itemId);
      this.writeGatewayItemsCache(sourceVaultId, sourceCached.filter((i) => i.id !== itemId));
      if (itemToMove) {
        const targetCached = this.readGatewayItemsCache(targetVaultId);
        this.writeGatewayItemsCache(targetVaultId, [{ ...itemToMove, vault_id: targetVaultId }, ...targetCached]);
      }
      this.enqueueOfflineOp({ op: 'move', sourceVaultId, itemId, targetVaultId });
      return { status: 'queued' };
    }
  }

  // Vault Members & Team Collaboration
  async getVaultMembers(vaultId: string): Promise<ApiVaultMember[]> {
    if (this.standalone) {
      return [{ id: 'mem-1', vault_id: vaultId, user_id: 'standalone-local-user', role: 'owner', created_at: new Date().toISOString() }];
    }
    return this.request<ApiVaultMember[]>(`/vaults/${vaultId}/members`);
  }

  async inviteVaultMember(vaultId: string, email: string, role: string = 'member'): Promise<ApiVaultMember> {
    if (this.standalone) {
      throw new Error('Team invites are only available when connected to a Gateway sync server.');
    }
    return this.request<ApiVaultMember>(`/vaults/${vaultId}/members`, {
      method: 'POST',
      body: JSON.stringify({ email, role })
    });
  }

  async removeVaultMember(vaultId: string, userId: string): Promise<void> {
    if (this.standalone) return;
    await this.request<{ status: string }>(`/vaults/${vaultId}/members/${encodeURIComponent(userId)}`, {
      method: 'DELETE'
    });
  }

  // Presence & Remote Collaboration Relay (Zero-SSH Blind Relay)
  getDeviceId(): string {
    if (typeof window === 'undefined') return 'server';
    let id = nativeStore.getItem('opentermius_device_id');
    if (!id) {
      id = crypto.randomUUID();
      nativeStore.setItemSync('opentermius_device_id', id);
    }
    return id;
  }

  isGatewayOnline(): boolean {
    return !this.standalone && this.gatewayOnline;
  }

  async sendHeartbeat(
    deviceName: string,
    platformName: string,
    activeSessions: ActiveSessionInfo[]
  ): Promise<{ online: boolean; pending_requests: RemoteRequest[] }> {
    if (this.standalone || !this.token) {
      this.gatewayOnline = false;
      return { online: false, pending_requests: [] };
    }
    try {
      const res = await this.request<{ status: string; pending_requests: RemoteRequest[] }>('/presence/heartbeat', {
        method: 'POST',
        body: JSON.stringify({
          device_id: this.getDeviceId(),
          device_name: deviceName,
          platform: platformName,
          active_sessions: activeSessions
        })
      });
      this.gatewayOnline = true;
      return { online: true, pending_requests: res.pending_requests || [] };
    } catch (err) {
      if (this.isNetworkError(err)) {
        this.gatewayOnline = false;
      }
      return { online: false, pending_requests: [] };
    }
  }

  async getPresence(vaultId?: string): Promise<DevicePresence[]> {
    if (this.standalone || !this.token) return [];
    const qs = vaultId ? `?vault_id=${encodeURIComponent(vaultId)}` : '';
    const res = await this.request<DevicePresence[]>(`/presence${qs}`);
    this.gatewayOnline = true;
    return res;
  }

  async requestRemoteSession(sessionId: string, mode: 'view' | 'control' = 'view'): Promise<RemoteRequest> {
    return this.request<RemoteRequest>(`/sessions/${encodeURIComponent(sessionId)}/request`, {
      method: 'POST',
      body: JSON.stringify({ mode })
    });
  }

  async getRemoteRequest(requestId: string): Promise<RemoteRequest> {
    return this.request<RemoteRequest>(`/sessions/requests/${encodeURIComponent(requestId)}`);
  }

  async respondRemoteRequest(
    requestId: string,
    action: 'approve' | 'reject',
    mode: 'view' | 'control' = 'view'
  ): Promise<RemoteRequest> {
    return this.request<RemoteRequest>(`/sessions/requests/${encodeURIComponent(requestId)}/respond`, {
      method: 'POST',
      body: JSON.stringify({ action, mode })
    });
  }

  async createRelayTicket(
    sessionId: string,
    role: 'host' | 'viewer',
    requestId?: string
  ): Promise<{ ticket: string; session_id: string; mode: string; expires_at: string }> {
    return this.request<{ ticket: string; session_id: string; mode: string; expires_at: string }>(
      `/relay/${encodeURIComponent(sessionId)}/ticket`,
      {
        method: 'POST',
        body: JSON.stringify({ role, request_id: requestId || '' })
      }
    );
  }

  async resolveRelayWsUrl(sessionId: string, role: 'host' | 'viewer', requestId?: string): Promise<string> {
    const wsBase = this.apiBase.replace(/^http:\/\//i, 'ws://').replace(/^https:\/\//i, 'wss://');
    const issued = await this.createRelayTicket(sessionId, role, requestId);
    if (!issued?.ticket) {
      throw new Error('Gateway failed to issue a one-time relay ticket.');
    }
    const params = new URLSearchParams({ ticket: issued.ticket });
    return `${wsBase}/relay/${encodeURIComponent(sessionId)}?${params.toString()}`;
  }

  getRelayWsUrl(sessionId: string, role: 'host' | 'viewer', requestId?: string): string {
    const wsBase = this.apiBase.replace(/^http:\/\//i, 'ws://').replace(/^https:\/\//i, 'wss://');
    const params = new URLSearchParams({
      token: this.token || '',
      role
    });
    if (requestId) params.set('request_id', requestId);
    return `${wsBase}/relay/${encodeURIComponent(sessionId)}?${params.toString()}`;
  }

  // Native SFTP File Manager Operations (via Tauri Rust russh-sftp)
  private toNativeSftpConfig(config: SftpHostConfig) {
    const isKeyAuth = config.authType === 'key';
    return {
      address: config.address,
      port: config.port || 22,
      username: config.username,
      password: isKeyAuth ? '' : (config.password || ''),
      privateKey: isKeyAuth ? (config.privateKey || '') : '',
      passphrase: isKeyAuth ? (config.passphrase || '') : ''
    };
  }

  async sftpList(config: SftpHostConfig, path: string = ''): Promise<{ path: string; items: ApiSftpFile[] }> {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke<{ path: string; items: ApiSftpFile[] }>('sftp_list', {
      config: this.toNativeSftpConfig(config),
      path
    });
  }

  async sftpMkdir(config: SftpHostConfig, path: string): Promise<void> {
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke('sftp_mkdir', {
      config: this.toNativeSftpConfig(config),
      path
    });
  }

  async sftpDelete(config: SftpHostConfig, path: string): Promise<void> {
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke('sftp_delete', {
      config: this.toNativeSftpConfig(config),
      path
    });
  }

  async sftpDownloadBlob(config: SftpHostConfig, path: string): Promise<Blob> {
    const { invoke } = await import('@tauri-apps/api/core');
    const raw = await invoke<ArrayBuffer | Uint8Array | number[]>('sftp_read_bytes', {
      config: this.toNativeSftpConfig(config),
      path
    });
    if (raw instanceof ArrayBuffer) return new Blob([raw]);
    if (raw instanceof Uint8Array) return new Blob([new Uint8Array(raw)]);
    return new Blob([new Uint8Array(raw)]);
  }

  async sftpDownload(config: SftpHostConfig, path: string, filename: string): Promise<void> {
    const blob = await this.sftpDownloadBlob(config, path);
    const url = window.URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = filename || 'downloaded-file';
    document.body.appendChild(a);
    a.click();
    window.URL.revokeObjectURL(url);
    document.body.removeChild(a);
  }

  async sftpUpload(config: SftpHostConfig, remotePath: string, file: File): Promise<void> {
    const { invoke } = await import('@tauri-apps/api/core');
    const base = remotePath.endsWith('/') ? remotePath.slice(0, -1) : remotePath;
    const targetPath = `${base}/${file.name}`;
    const bytes = Array.from(new Uint8Array(await file.arrayBuffer()));
    await invoke('sftp_write_bytes', {
      config: this.toNativeSftpConfig(config),
      path: targetPath,
      data: bytes
    });
  }

  async sftpRename(config: SftpHostConfig, oldPath: string, newPath: string): Promise<void> {
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke('sftp_rename', {
      config: this.toNativeSftpConfig(config),
      oldPath,
      newPath
    });
  }

  async sshGenerateKeypair(keyType: string, passphrase?: string): Promise<{ publicKey: string; privateKey: string }> {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke<{ publicKey: string; privateKey: string }>('ssh_generate_keypair', {
      keyType,
      passphrase: passphrase || null
    });
  }

  async tunnelStart(config: {
    tunnelId: string;
    tunnelType: 'local' | 'dynamic' | 'remote';
    localPort: number;
    remoteHost?: string;
    remotePort?: number;
    host: SftpHostConfig;
  }): Promise<void> {
    const { invoke } = await import('@tauri-apps/api/core');
    const nativeHost = this.toNativeSftpConfig(config.host);
    await invoke('tunnel_start', {
      config: {
        tunnelId: config.tunnelId,
        tunnelType: config.tunnelType,
        localPort: config.localPort,
        remoteHost: config.remoteHost || null,
        remotePort: config.remotePort || null,
        ...nativeHost
      }
    });
  }

  async tunnelStop(tunnelId: string): Promise<void> {
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke('tunnel_stop', { tunnelId });
  }

  async tunnelListActive(): Promise<string[]> {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke<string[]>('tunnel_list_active');
  }

  async sshKbdInteractiveRespond(promptId: string, answers: string[] | null): Promise<void> {
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke('ssh_kbd_interactive_respond', { promptId, answers });
  }
}

export const api = new ApiClient();
