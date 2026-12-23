<script lang="ts">
  import { X, Server, ChevronDown, ChevronRight, Radio, Network, Eye, EyeOff, Cable, RefreshCw } from '@lucide/svelte';
  import { api } from '../api/client';
  import { decryptVaultPayload } from '../crypto/vault';
  import type { ConnectionType, SerialFlowControl, SerialParity } from '../types';

  interface Props {
    isOpen: boolean;
    initialHost?: any;
    activeVaultId?: string;
    availableHosts?: any[];
    onClose: () => void;
    onSave: (host: any) => void | boolean | Promise<void | boolean>;
  }

  let { isOpen, initialHost = null, activeVaultId, availableHosts = [], onClose, onSave }: Props = $props();
  let isSaving = $state(false);

  let connectionType = $state<ConnectionType>('ssh');
  let label = $state('');
  let address = $state('');
  let port = $state(22);
  let username = $state('root');
  let serialPort = $state('');
  let baudRate = $state(9600);
  let dataBits = $state<5 | 6 | 7 | 8>(8);
  let parity = $state<SerialParity>('none');
  let stopBits = $state<1 | 2>(1);
  let flowControl = $state<SerialFlowControl>('none');
  let availablePorts = $state<Array<{ portName: string; description: string; portType: string }>>([]);
  let isScanningPorts = $state(false);
  let portScanError = $state<string | null>(null);
  let credMode = $state<'manual' | 'identity' | 'keychain'>('manual');
  let authType = $state<'password' | 'key'>('password');
  let password = $state('');
  let privateKey = $state('');
  let passphrase = $state('');
  let showPassword = $state(false);
  let showPassphrase = $state(false);
  let useSshAgent = $state(false);
  let useMosh = $state(false);
  let group = $state('Default');
  let tags = $state('');
  let showAdvanced = $state(false);

  let vaultIdentities = $state<any[]>([]);
  let vaultKeys = $state<any[]>([]);
  let vaultHosts = $state<any[]>([]);
  let selectedIdentityId = $state('');
  let selectedKeyId = $state('');

  // Proxy / Jump Host Configuration
  let proxyMode = $state<'none' | 'jump_host' | 'socks5' | 'http'>('none');
  let proxyJumpHostId = $state('');
  let proxyHost = $state('127.0.0.1');
  let proxyPort = $state(1080);

  async function loadVaultCredentials() {
    if (!activeVaultId) return;
    try {
      const [identities, keys, rawHosts] = await Promise.all([
        api.getVaultItems(activeVaultId, 'identity'),
        api.getVaultItems(activeVaultId, 'key'),
        api.getVaultItems(activeVaultId, 'host')
      ]);

      vaultHosts = rawHosts.filter((h) => !initialHost || h.id !== initialHost.id);

      const secret = api.getVaultSecret(activeVaultId);
      vaultIdentities = await Promise.all(
        identities.map(async (item) => {
          const parsed = await decryptVaultPayload<any>(item.ciphertext, item.nonce, secret);
          return {
            id: item.id,
            label: item.label,
            username: parsed?.username || 'root',
            authType: parsed?.authType || 'password',
            password: parsed?.password || '',
            privateKey: parsed?.privateKey || '',
            passphrase: parsed?.passphrase || ''
          };
        })
      );

      vaultKeys = await Promise.all(
        keys.map(async (item) => {
          const parsed = await decryptVaultPayload<any>(item.ciphertext, item.nonce, secret);
          return {
            id: item.id,
            label: item.label,
            privateKey: parsed?.privateKey || '',
            passphrase: parsed?.passphrase || ''
          };
        })
      );
    } catch {
      // ignore
    }
  }

  function handleSelectIdentity(id: string) {
    selectedIdentityId = id;
    const found = vaultIdentities.find((i) => i.id === id);
    if (found) {
      username = found.username;
      authType = found.authType;
      password = found.authType === 'password' ? found.password : '';
      privateKey = found.authType === 'key' ? found.privateKey : '';
      passphrase = found.authType === 'key' ? found.passphrase : '';
    }
  }

  function handleSelectKey(id: string) {
    selectedKeyId = id;
    const found = vaultKeys.find((k) => k.id === id);
    if (found) {
      authType = 'key';
      privateKey = found.privateKey;
      passphrase = found.passphrase;
    }
  }

  async function scanSerialPorts() {
    isScanningPorts = true;
    portScanError = null;
    try {
      const { invoke } = await import('@tauri-apps/api/core');
      const ports = await invoke<Array<{ portName: string; description: string; portType: string }>>('serial_list_ports');
      availablePorts = Array.isArray(ports) ? ports : [];
      if (!serialPort.trim() && availablePorts.length > 0) {
        serialPort = availablePorts[0].portName;
      }
    } catch (err: unknown) {
      availablePorts = [];
      portScanError = err instanceof Error ? err.message : 'Unable to scan serial ports on this platform';
    } finally {
      isScanningPorts = false;
    }
  }

  $effect(() => {
    if (isOpen) {
      loadVaultCredentials();
      if (initialHost) {
        connectionType = initialHost.connectionType === 'serial' ? 'serial' : 'ssh';
        label = initialHost.label || '';
        address = initialHost.address || '';
        port = initialHost.port || 22;
        username = initialHost.username || 'root';
        serialPort = initialHost.serialPort || (connectionType === 'serial' ? initialHost.address || '' : '');
        baudRate = Number(initialHost.baudRate) || 9600;
        const db = Number(initialHost.dataBits);
        dataBits = db === 5 || db === 6 || db === 7 || db === 8 ? db : 8;
        parity = initialHost.parity === 'odd' || initialHost.parity === 'even' ? initialHost.parity : 'none';
        stopBits = Number(initialHost.stopBits) === 2 ? 2 : 1;
        flowControl =
          initialHost.flowControl === 'software' || initialHost.flowControl === 'hardware'
            ? initialHost.flowControl
            : 'none';
        authType = initialHost.authType || 'password';
        password = initialHost.password || '';
        privateKey = initialHost.privateKey || '';
        passphrase = initialHost.passphrase || '';
        useSshAgent = Boolean(initialHost.useSshAgent);
        useMosh = !!initialHost.useMosh;
        group = initialHost.group || 'Default';
        tags = Array.isArray(initialHost.tags)
          ? initialHost.tags.join(', ')
          : initialHost.tags || '';
        selectedIdentityId = initialHost.identityId || '';
        selectedKeyId = initialHost.keyId || '';
        credMode = initialHost.identityId ? 'identity' : initialHost.keyId ? 'keychain' : 'manual';
        if (initialHost.proxy) {
          proxyMode = initialHost.proxy.mode || 'none';
          proxyJumpHostId = initialHost.proxy.jumpHostId || '';
          proxyHost = initialHost.proxy.host || '127.0.0.1';
          proxyPort = initialHost.proxy.port || 1080;
        } else {
          proxyMode = 'none';
          proxyJumpHostId = initialHost.jumpHostId || '';
          proxyHost = '127.0.0.1';
          proxyPort = 1080;
        }
        showAdvanced = Boolean(
          (initialHost.group && initialHost.group !== 'Default') ||
            (Array.isArray(initialHost.tags) && initialHost.tags.length > 0) ||
            initialHost.jumpHostId ||
            initialHost.useSshAgent
        );
        if (connectionType === 'serial') {
          void scanSerialPorts();
        }
      } else {
        connectionType = 'ssh';
        label = '';
        address = '';
        port = 22;
        username = 'root';
        serialPort = '';
        baudRate = 9600;
        dataBits = 8;
        parity = 'none';
        stopBits = 1;
        flowControl = 'none';
        portScanError = null;
        authType = 'password';
        password = '';
        privateKey = '';
        passphrase = '';
        useSshAgent = false;
        useMosh = false;
        group = 'Default';
        tags = '';
        selectedIdentityId = '';
        selectedKeyId = '';
        credMode = 'manual';
        proxyMode = 'none';
        proxyJumpHostId = '';
        proxyHost = '127.0.0.1';
        proxyPort = 1080;
        showAdvanced = false;
      }
    }
  });

  async function handleSubmit(e: SubmitEvent) {
    e.preventDefault();
    if (isSaving) return;

    let payloadToSave: any;
    if (connectionType === 'serial') {
      const cleanPort = serialPort.trim();
      if (!cleanPort) return;
      payloadToSave = {
        id: initialHost?.id || crypto.randomUUID(),
        connectionType: 'serial',
        label: label.trim() || cleanPort,
        address: cleanPort,
        port: baudRate || 9600,
        username: 'serial',
        serialPort: cleanPort,
        baudRate: Number(baudRate) || 9600,
        dataBits,
        parity,
        stopBits,
        flowControl,
        authType: 'password',
        identityId: '',
        keyId: '',
        password: '',
        privateKey: '',
        passphrase: '',
        useMosh: false,
        group: group || 'Default',
        tags: tags
          .split(',')
          .map((t) => t.trim())
          .filter(Boolean),
        pingMs: initialHost?.pingMs || 0
      };
    } else {
      // Always re-apply selected Identity or Keychain right before saving (prevents stale/empty credentials)
      if (credMode === 'identity' && selectedIdentityId) {
        handleSelectIdentity(selectedIdentityId);
      } else if (credMode === 'keychain' && selectedKeyId) {
        handleSelectKey(selectedKeyId);
      }
      const cleanAddr = address.trim() || '127.0.0.1';
      payloadToSave = {
        id: initialHost?.id || crypto.randomUUID(),
        connectionType: 'ssh',
        label: label.trim() || cleanAddr,
        address: cleanAddr,
        port: port || 22,
        username: username.trim() || 'root',
        authType,
        identityId: credMode === 'identity' ? selectedIdentityId : '',
        keyId: credMode === 'keychain' ? selectedKeyId : '',
        password: authType === 'password' ? password : '',
        privateKey: authType === 'key' ? privateKey : '',
        passphrase: authType === 'key' ? passphrase : '',
        jumpHostId: proxyJumpHostId || '',
        useSshAgent,
        useMosh: false,
        group: group || 'Default',
        tags: tags
          .split(',')
          .map((t) => t.trim())
          .filter(Boolean),
        pingMs: initialHost?.pingMs || Math.floor(Math.random() * 25) + 10
      };
    }

    isSaving = true;
    try {
      const res = await onSave(payloadToSave);
      if (res !== false) {
        onClose();
      }
    } finally {
      isSaving = false;
    }
  }
</script>

<svelte:window onkeydown={(e) => { if (e.key === 'Escape' && isOpen) onClose(); }} />

{#if isOpen}
  <div
    class="fixed inset-0 z-50 flex items-stretch sm:items-center justify-center bg-[#0e0e14] sm:bg-black/75 sm:backdrop-blur-sm p-0 sm:p-4 overflow-y-auto"
    onclick={(e) => { if (e.target === e.currentTarget) onClose(); }}
    role="presentation"
  >
    <div class="w-full h-full sm:h-auto sm:max-w-lg sm:max-h-[85dvh] flex flex-col overflow-y-auto rounded-none sm:rounded-2xl sm:border sm:border-[#262635] bg-[#14141d] p-5 pb-[calc(1.25rem+var(--sab))] sm:p-6 shadow-2xl space-y-5 animate-in fade-in duration-150 sm:my-auto">
      <div class="flex items-center justify-between">
        <div class="flex items-center gap-3">
          <div class="flex h-10 w-10 items-center justify-center rounded-xl border {connectionType === 'serial' ? 'bg-cyan-500/10 text-cyan-400 border-cyan-500/20' : 'bg-emerald-500/10 text-emerald-400 border-emerald-500/20'}">
            {#if connectionType === 'serial'}
              <Cable class="h-5 w-5" />
            {:else}
              <Server class="h-5 w-5" />
            {/if}
          </div>
          <h3 class="text-lg sm:text-base font-bold text-white">
            {initialHost?.id ? 'Edit Host' : 'New Host'}
          </h3>
        </div>
        <button type="button" onclick={onClose} class="text-neutral-400 hover:text-white p-2 rounded-xl hover:bg-[#20202c]">
          <X class="h-5 w-5 sm:h-4 sm:w-4" />
        </button>
      </div>

      <!-- Connection Type Switcher -->
      <div class="grid grid-cols-2 gap-1 rounded-xl border border-[#252535] bg-[#0e0e14] p-1">
        <button
          type="button"
          onclick={() => (connectionType = 'ssh')}
          class="flex items-center justify-center gap-2 rounded-lg py-2 text-xs font-semibold transition cursor-pointer {connectionType === 'ssh' ? 'bg-emerald-600 text-white shadow' : 'text-neutral-400 hover:text-white'}"
        >
          <Server class="h-3.5 w-3.5" />
          <span>SSH</span>
        </button>
        <button
          type="button"
          onclick={() => {
            connectionType = 'serial';
            void scanSerialPorts();
          }}
          class="flex items-center justify-center gap-2 rounded-lg py-2 text-xs font-semibold transition cursor-pointer {connectionType === 'serial' ? 'bg-cyan-600 text-white shadow' : 'text-neutral-400 hover:text-white'}"
        >
          <Cable class="h-3.5 w-3.5" />
          <span>Serial</span>
        </button>
      </div>

      <form onsubmit={handleSubmit} class="flex-1 flex flex-col justify-between space-y-4 text-sm sm:text-xs">
        <div class="space-y-4">
        <div>
          <label for="host-label" class="block text-neutral-300 font-medium mb-1.5">Label <span class="text-neutral-500 font-normal">(optional)</span></label>
          <input
            id="host-label"
            type="text"
            bind:value={label}
            placeholder={connectionType === 'serial' ? 'e.g. Cisco Core Switch (Console)' : 'e.g. Prod Server (defaults to IP)'}
            class="w-full rounded-xl border border-[#252535] bg-[#0e0e14] px-3.5 py-3 sm:py-2.5 text-base sm:text-xs text-white placeholder-neutral-500 outline-none focus:border-emerald-500"
          />
        </div>

        {#if connectionType === 'serial'}
          <div class="space-y-3">
            <div>
              <div class="flex items-center justify-between mb-1.5">
                <label for="serial-port-input" class="block text-neutral-300 font-medium">Serial Port</label>
                <button
                  type="button"
                  onclick={() => void scanSerialPorts()}
                  disabled={isScanningPorts}
                  class="flex items-center gap-1.5 rounded-lg border border-[#28283c] bg-[#141420] px-2.5 py-1 text-[11px] font-medium text-cyan-300 hover:bg-[#1b1b2b] disabled:opacity-50 transition cursor-pointer"
                >
                  <RefreshCw class="h-3 w-3 {isScanningPorts ? 'animate-spin' : ''}" />
                  <span>{isScanningPorts ? 'Scanning...' : 'Scan Ports'}</span>
                </button>
              </div>

              {#if availablePorts.length > 0}
                <select
                  aria-label="Detected Serial Ports"
                  value={availablePorts.some((p) => p.portName === serialPort) ? serialPort : ''}
                  onchange={(e) => {
                    if (e.currentTarget.value) serialPort = e.currentTarget.value;
                  }}
                  class="mb-2 w-full rounded-xl border border-[#252535] bg-[#0e0e14] px-3 py-2.5 text-sm sm:text-xs text-white outline-none focus:border-cyan-500"
                >
                  <option value="" disabled>-- Choose detected adapter --</option>
                  {#each availablePorts as p (p.portName)}
                    <option value={p.portName}>{p.portName} — {p.description}</option>
                  {/each}
                </select>
              {/if}

              <input
                id="serial-port-input"
                type="text"
                bind:value={serialPort}
                placeholder="/dev/cu.usbserial-0001 or COM3"
                autocapitalize="none"
                autocorrect="off"
                spellcheck={false}
                class="w-full rounded-xl border border-[#252535] bg-[#0e0e14] px-3.5 py-3 sm:py-2.5 font-mono text-base sm:text-xs text-white placeholder-neutral-500 outline-none focus:border-cyan-500"
                required
              />

              {#if portScanError}
                <p class="mt-1.5 text-[11px] text-amber-400">{portScanError}</p>
              {:else if !isScanningPorts && availablePorts.length === 0}
                <p class="mt-1.5 text-[11px] text-neutral-500">
                  No USB-Serial adapter detected yet. Plug in your console cable and click Scan Ports, or type the port path manually.
                </p>
              {/if}
            </div>

            <div>
              <label for="serial-baud" class="block text-neutral-300 font-medium mb-1.5">Baud Rate</label>
              <select
                id="serial-baud"
                bind:value={baudRate}
                class="w-full rounded-xl border border-[#252535] bg-[#0e0e14] px-3.5 py-2.5 font-mono text-sm sm:text-xs text-white outline-none focus:border-cyan-500"
              >
                <option value={1200}>1200</option>
                <option value={2400}>2400</option>
                <option value={4800}>4800</option>
                <option value={9600}>9600 (Default Cisco / Switch)</option>
                <option value={19200}>19200</option>
                <option value={38400}>38400</option>
                <option value={57600}>57600</option>
                <option value={115200}>115200 (MikroTik / Modern Console)</option>
                <option value={230400}>230400</option>
                <option value={460800}>460800</option>
                <option value={921600}>921600</option>
              </select>
            </div>

            <div class="grid grid-cols-2 sm:grid-cols-4 gap-2">
              <div>
                <label for="serial-databits" class="block text-neutral-400 text-[11px] mb-1">Data Bits</label>
                <select
                  id="serial-databits"
                  bind:value={dataBits}
                  class="w-full rounded-xl border border-[#252535] bg-[#0e0e14] px-2.5 py-2 font-mono text-xs text-white outline-none focus:border-cyan-500"
                >
                  <option value={8}>8</option>
                  <option value={7}>7</option>
                  <option value={6}>6</option>
                  <option value={5}>5</option>
                </select>
              </div>
              <div>
                <label for="serial-parity" class="block text-neutral-400 text-[11px] mb-1">Parity</label>
                <select
                  id="serial-parity"
                  bind:value={parity}
                  class="w-full rounded-xl border border-[#252535] bg-[#0e0e14] px-2.5 py-2 text-xs text-white outline-none focus:border-cyan-500"
                >
                  <option value="none">None</option>
                  <option value="odd">Odd</option>
                  <option value="even">Even</option>
                </select>
              </div>
              <div>
                <label for="serial-stopbits" class="block text-neutral-400 text-[11px] mb-1">Stop Bits</label>
                <select
                  id="serial-stopbits"
                  bind:value={stopBits}
                  class="w-full rounded-xl border border-[#252535] bg-[#0e0e14] px-2.5 py-2 font-mono text-xs text-white outline-none focus:border-cyan-500"
                >
                  <option value={1}>1</option>
                  <option value={2}>2</option>
                </select>
              </div>
              <div>
                <label for="serial-flow" class="block text-neutral-400 text-[11px] mb-1">Flow Control</label>
                <select
                  id="serial-flow"
                  bind:value={flowControl}
                  class="w-full rounded-xl border border-[#252535] bg-[#0e0e14] px-2.5 py-2 text-xs text-white outline-none focus:border-cyan-500"
                >
                  <option value="none">None</option>
                  <option value="software">XON/XOFF</option>
                  <option value="hardware">RTS/CTS</option>
                </select>
              </div>
            </div>
          </div>
        {:else}
        <div class="grid grid-cols-4 gap-2.5">
          <div class="col-span-3">
            <label for="host-addr" class="block text-neutral-300 font-medium mb-1.5">Host / IP</label>
            <input
              id="host-addr"
              type="text"
              bind:value={address}
              placeholder="192.168.1.10 or server.com"
              autocapitalize="none"
              autocorrect="off"
              spellcheck={false}
              class="w-full rounded-xl border border-[#252535] bg-[#0e0e14] px-3.5 py-3 sm:py-2.5 font-mono text-base sm:text-xs text-white placeholder-neutral-500 outline-none focus:border-emerald-500"
              required
            />
          </div>
          <div>
            <label for="host-port" class="block text-neutral-300 font-medium mb-1.5">Port</label>
            <input
              id="host-port"
              type="number"
              inputmode="numeric"
              bind:value={port}
              class="w-full rounded-xl border border-[#252535] bg-[#0e0e14] px-3 py-3 sm:py-2.5 font-mono text-base sm:text-xs text-white outline-none focus:border-emerald-500"
              required
            />
          </div>
        </div>

        <div>
          <label for="host-user" class="block text-neutral-300 font-medium mb-1.5">Username</label>
          <input
            id="host-user"
            type="text"
            bind:value={username}
            placeholder="root / ubuntu"
            autocapitalize="none"
            autocorrect="off"
            spellcheck={false}
            class="w-full rounded-xl border border-[#252535] bg-[#0e0e14] px-3.5 py-3 sm:py-2.5 font-mono text-base sm:text-xs text-white placeholder-neutral-500 outline-none focus:border-emerald-500"
            required
          />
        </div>

        <!-- Compact Auth Section -->
        <div class="rounded-xl border border-[#252535] bg-[#0f0f18] p-3 space-y-2.5">
          <div class="flex items-center justify-between gap-2">
            <div class="flex items-center gap-1 bg-[#1a1a24] p-0.5 rounded-lg border border-[#2a2a3a]">
              <button
                type="button"
                onclick={() => { credMode = 'manual'; authType = 'password'; }}
                class="px-2.5 py-1 rounded-md text-[11px] font-medium transition {credMode === 'manual' && authType === 'password' ? 'bg-emerald-600 text-white' : 'text-neutral-400 hover:text-white'}"
              >
                Password
              </button>
              <button
                type="button"
                onclick={() => { credMode = 'manual'; authType = 'key'; }}
                class="px-2.5 py-1 rounded-md text-[11px] font-medium transition {credMode === 'manual' && authType === 'key' ? 'bg-emerald-600 text-white' : 'text-neutral-400 hover:text-white'}"
              >
                SSH Key
              </button>
              {#if vaultIdentities.length > 0}
                <button
                  type="button"
                  onclick={() => {
                    credMode = 'identity';
                    if (!selectedIdentityId && vaultIdentities.length > 0) {
                      handleSelectIdentity(vaultIdentities[0].id);
                    } else if (selectedIdentityId) {
                      handleSelectIdentity(selectedIdentityId);
                    }
                  }}
                  class="px-2.5 py-1 rounded-md text-[11px] font-medium transition {credMode === 'identity' ? 'bg-indigo-600 text-white' : 'text-neutral-400 hover:text-white'}"
                >
                  Identity
                </button>
              {/if}
              {#if vaultKeys.length > 0}
                <button
                  type="button"
                  onclick={() => {
                    credMode = 'keychain';
                    if (!selectedKeyId && vaultKeys.length > 0) {
                      handleSelectKey(vaultKeys[0].id);
                    } else if (selectedKeyId) {
                      handleSelectKey(selectedKeyId);
                    }
                  }}
                  class="px-2.5 py-1 rounded-md text-[11px] font-medium transition {credMode === 'keychain' ? 'bg-emerald-600 text-white' : 'text-neutral-400 hover:text-white'}"
                >
                  Keychain
                </button>
              {/if}
            </div>
          </div>

          {#if credMode === 'identity'}
            <select
              id="id-select"
              bind:value={selectedIdentityId}
              onchange={(e) => handleSelectIdentity(e.currentTarget.value)}
              class="w-full rounded-xl border border-[#28283c] bg-[#0a0a10] px-3 py-2.5 text-sm sm:text-xs text-white outline-none focus:border-indigo-500"
            >
              <option value="" disabled>-- Choose Identity --</option>
              {#each vaultIdentities as id}
                <option value={id.id}>{id.label} ({id.username})</option>
              {/each}
            </select>
          {:else if credMode === 'keychain'}
            <select
              id="keychain-select"
              bind:value={selectedKeyId}
              onchange={(e) => handleSelectKey(e.currentTarget.value)}
              class="w-full rounded-xl border border-[#28283c] bg-[#0a0a10] px-3 py-2.5 text-sm sm:text-xs text-white outline-none focus:border-emerald-500"
            >
              <option value="" disabled>-- Choose Key --</option>
              {#each vaultKeys as k}
                <option value={k.id}>{k.label}</option>
              {/each}
            </select>
          {:else if authType === 'password'}
            <div class="relative">
              <input
                id="host-pass"
                type={showPassword ? 'text' : 'password'}
                bind:value={password}
                placeholder="SSH password (optional)"
                class="w-full rounded-xl border border-[#28283c] bg-[#0a0a10] pl-3 pr-10 py-2.5 text-sm sm:text-xs text-white placeholder-neutral-500 outline-none focus:border-emerald-500"
              />
              <button
                type="button"
                onclick={() => (showPassword = !showPassword)}
                class="absolute right-2.5 top-1/2 -translate-y-1/2 rounded-md p-1 text-neutral-400 hover:text-white transition cursor-pointer"
                aria-label={showPassword ? 'Hide password' : 'Show password'}
                title={showPassword ? 'Hide password' : 'Show password'}
              >
                {#if showPassword}
                  <EyeOff class="h-4 w-4 sm:h-3.5 sm:w-3.5" />
                {:else}
                  <Eye class="h-4 w-4 sm:h-3.5 sm:w-3.5" />
                {/if}
              </button>
            </div>
          {:else}
            <div class="space-y-2">
              <textarea
                id="host-privkey"
                rows={3}
                bind:value={privateKey}
                placeholder="-----BEGIN OPENSSH PRIVATE KEY-----"
                class="w-full rounded-xl border border-[#28283c] bg-[#0a0a10] px-3 py-2 font-mono text-[11px] text-white placeholder-neutral-600 outline-none focus:border-emerald-500"
              ></textarea>
              <div class="relative">
                <input
                  id="host-passphrase"
                  type={showPassphrase ? 'text' : 'password'}
                  bind:value={passphrase}
                  placeholder="Passphrase (optional)"
                  class="w-full rounded-xl border border-[#28283c] bg-[#0a0a10] pl-3 pr-10 py-2 text-sm sm:text-xs text-white placeholder-neutral-500 outline-none focus:border-emerald-500"
                />
                <button
                  type="button"
                  onclick={() => (showPassphrase = !showPassphrase)}
                  class="absolute right-2.5 top-1/2 -translate-y-1/2 rounded-md p-1 text-neutral-400 hover:text-white transition cursor-pointer"
                  aria-label={showPassphrase ? 'Hide passphrase' : 'Show passphrase'}
                  title={showPassphrase ? 'Hide passphrase' : 'Show passphrase'}
                >
                  {#if showPassphrase}
                    <EyeOff class="h-4 w-4 sm:h-3.5 sm:w-3.5" />
                  {:else}
                    <Eye class="h-4 w-4 sm:h-3.5 sm:w-3.5" />
                  {/if}
                </button>
              </div>
            </div>
          {/if}
        </div>
        {/if}

        <!-- Collapsible Advanced Options -->
        <button
          type="button"
          onclick={() => (showAdvanced = !showAdvanced)}
          class="flex w-full items-center justify-between rounded-xl border border-[#22222e] bg-[#0e0e16] px-3 py-2.5 text-xs font-medium text-neutral-300 hover:text-white transition"
        >
          <span>More Options (Bastion, SSH Agent, Folder, Tags)</span>
          {#if showAdvanced}
            <ChevronDown class="h-4 w-4 text-emerald-400" />
          {:else}
            <ChevronRight class="h-4 w-4 text-neutral-500" />
          {/if}
        </button>

        {#if showAdvanced}
          <div class="space-y-3 pt-1 animate-in fade-in duration-100">
            <div class="grid grid-cols-2 gap-2.5">
              <div>
                <label for="host-group" class="block text-neutral-400 text-[11px] mb-1">Folder</label>
                <input
                  id="host-group"
                  type="text"
                  bind:value={group}
                  placeholder="Default"
                  class="w-full rounded-xl border border-[#252535] bg-[#0e0e14] px-3 py-2 text-white placeholder-neutral-500 outline-none focus:border-emerald-500"
                />
              </div>
              <div>
                <label for="host-tags" class="block text-neutral-400 text-[11px] mb-1">Tags</label>
                <input
                  id="host-tags"
                  type="text"
                  bind:value={tags}
                  placeholder="prod, web"
                  class="w-full rounded-xl border border-[#252535] bg-[#0e0e14] px-3 py-2 text-white placeholder-neutral-500 outline-none focus:border-emerald-500"
                />
              </div>
            </div>
            {#if connectionType === 'ssh'}
              <div class="grid grid-cols-1 sm:grid-cols-2 gap-2.5 pt-1">
                <div>
                  <label for="host-jump" class="block text-neutral-400 text-[11px] mb-1">Jump Host (Bastion)</label>
                  <select
                    id="host-jump"
                    bind:value={proxyJumpHostId}
                    class="w-full rounded-xl border border-[#252535] bg-[#0e0e14] px-3 py-2 text-white outline-none focus:border-emerald-500"
                  >
                    <option value="">Direct connection (None)</option>
                    {#each availableHosts.filter((h) => h.connectionType !== 'serial' && h.id !== initialHost?.id) as jh (jh.id)}
                      <option value={jh.id}>{jh.label} ({jh.username}@{jh.address})</option>
                    {/each}
                  </select>
                </div>
                <label class="flex items-center gap-2 rounded-xl border border-[#252535] bg-[#0e0e14] px-3 py-2 text-neutral-300 cursor-pointer self-end">
                  <input type="checkbox" bind:checked={useSshAgent} class="rounded border-[#303044] accent-emerald-500" />
                  <span class="text-[11px]">Use local SSH Agent (SSH_AUTH_SOCK)</span>
                </label>
              </div>
            {/if}
          </div>
        {/if}

        </div>

        <div class="grid grid-cols-2 sm:flex sm:justify-end gap-2.5 pt-3 border-t border-[#20202c]">
          <button
            type="button"
            onclick={onClose}
            class="rounded-xl sm:rounded-lg bg-[#20202c] px-4 py-3 sm:py-2 text-sm sm:text-xs font-semibold text-neutral-300 hover:bg-[#282838] transition"
          >
            Cancel
          </button>
          <button
            type="submit"
            disabled={isSaving}
            class="rounded-xl sm:rounded-lg bg-emerald-600 px-5 py-3 sm:py-2 text-sm sm:text-xs font-semibold text-white shadow hover:bg-emerald-500 disabled:opacity-50 transition active:scale-95"
          >
            {isSaving ? 'Saving...' : initialHost?.id ? 'Update Host' : 'Save Host'}
          </button>
        </div>
      </form>
    </div>
  </div>
{/if}
