import './app.css';
import '@xterm/xterm/css/xterm.css';
import { mount } from 'svelte';
import App from './App.svelte';
import { hydrateNativeStorage } from './lib/storage/nativeStore';
import { api } from './lib/api/client';

const target = document.getElementById('app');
if (!target) {
  throw new Error('Target element #app not found');
}

void (async () => {
  await hydrateNativeStorage();
  api.reloadFromStorage();
  mount(App, { target });
})();
