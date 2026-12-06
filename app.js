(function () {
  const DEFAULT_VERSION = '0.7.3';
  const REPO = 'Open-Foundation-Org/OpenTermius';
  const MS_STORE_URL = 'https://apps.microsoft.com/store/detail/9NWD5QF1C876?cid=DevShareMCLPCS';
  const RELEASE_BASE = `https://github.com/${REPO}/releases/download/v${DEFAULT_VERSION}`;

  const fallbackAssets = {
    version: DEFAULT_VERSION,
    mac: `${RELEASE_BASE}/OpenTermius_${DEFAULT_VERSION}_aarch64.dmg`,
    winExe: `${RELEASE_BASE}/opentermius_${DEFAULT_VERSION}_x64-setup.exe`,
    android: `${RELEASE_BASE}/app-universal-release.apk`
  };

  function detectPlatform() {
    const ua = navigator.userAgent || '';
    if (/android/i.test(ua)) return 'android';
    if (/windows|win32|win64/i.test(ua)) return 'win';
    if (/macintosh|mac os x/i.test(ua) && !/iphone|ipad|ipod/i.test(ua)) return 'mac';
    return 'other';
  }

  function applyDownloadLinks(assets) {
    const heroBtn = document.getElementById('hero-download-btn');
    const heroLabel = document.getElementById('hero-download-label');
    const heroAltLink = document.getElementById('hero-alt-link');
    const winStoreLink = document.getElementById('dl-win-store');
    const winExeLink = document.getElementById('dl-win-exe');
    const macLink = document.getElementById('dl-mac');
    const androidLink = document.getElementById('dl-android');

    if (winStoreLink) winStoreLink.href = MS_STORE_URL;
    if (winExeLink) winExeLink.href = assets.winExe;
    if (macLink) macLink.href = assets.mac;
    if (androidLink) androidLink.href = assets.android;

    document.querySelectorAll('[data-version-text]').forEach((el) => {
      el.textContent = `v${assets.version}`;
    });

    const platform = detectPlatform();
    if (heroBtn && heroLabel) {
      if (platform === 'win') {
        heroBtn.href = MS_STORE_URL;
        heroBtn.target = '_blank';
        heroBtn.rel = 'noopener';
        heroLabel.textContent = 'Get OpenTermius on Microsoft Store';
        if (heroAltLink) {
          heroAltLink.href = '#download';
          heroAltLink.textContent = 'Prefer a standalone .exe or other OS?';
        }
      } else if (platform === 'mac') {
        heroBtn.href = assets.mac;
        heroBtn.removeAttribute('target');
        heroBtn.removeAttribute('rel');
        heroLabel.textContent = `Download OpenTermius v${assets.version} for macOS`;
      } else if (platform === 'android') {
        heroBtn.href = assets.android;
        heroBtn.removeAttribute('target');
        heroBtn.removeAttribute('rel');
        heroLabel.textContent = `Download OpenTermius v${assets.version} for Android`;
      } else {
        heroBtn.href = '#download';
        heroBtn.removeAttribute('target');
        heroBtn.removeAttribute('rel');
        heroLabel.textContent = `Download OpenTermius v${assets.version}`;
      }
    }
  }

  applyDownloadLinks(fallbackAssets);

  // Hydrate direct installer URLs from latest GitHub release
  fetch(`https://api.github.com/repos/${REPO}/releases/latest`)
    .then((res) => (res.ok ? res.json() : null))
    .then((data) => {
      if (!data || !Array.isArray(data.assets)) return;
      const ver = String(data.tag_name || '').replace(/^v/i, '') || DEFAULT_VERSION;
      const findUrl = (ext) =>
        data.assets.find((a) => typeof a.name === 'string' && a.name.toLowerCase().endsWith(ext))
          ?.browser_download_url;

      applyDownloadLinks({
        version: ver,
        mac: findUrl('.dmg') || fallbackAssets.mac,
        winExe: findUrl('.exe') || fallbackAssets.winExe,
        android: findUrl('.apk') || fallbackAssets.android
      });
    })
    .catch(() => {
      // Keep fallback release URLs when offline or rate-limited
    });

  // Sticky Header Separation on Scroll
  const header = document.getElementById('site-header');
  if (header) {
    const syncScroll = () => {
      header.classList.toggle('scrolled', window.scrollY > 12);
    };
    syncScroll();
    window.addEventListener('scroll', syncScroll, { passive: true });
  }

  // Interactive Workbench Tabs
  const tabBtns = Array.from(document.querySelectorAll('[data-tab]'));
  const panes = Array.from(document.querySelectorAll('[data-pane]'));
  const toggleBtn = document.getElementById('showcase-toggle');
  const statusEl = document.getElementById('showcase-status');
  const showcaseEl = document.getElementById('showcase');

  const statusLabels = [
    'Team live SSH: approve View or Control requests while keeping keys local',
    'Dual-pane SFTP: browse local and remote folders across pooled russh channels',
    'Vaults and tunnels: client-sealed AES-256-GCM storage with local and SOCKS5 forwards',
    'Android app: foreground keep-alive, Focus Mode, and 2x7 extra keys'
  ];

  let activeIdx = 0;
  let playing = !window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  let inViewport = false;
  let timer = null;

  function showTab(idx) {
    activeIdx = idx;
    tabBtns.forEach((btn, i) => {
      const isMatch = i === idx;
      btn.classList.toggle('active', isMatch);
      btn.setAttribute('aria-selected', String(isMatch));
      btn.setAttribute('tabindex', isMatch ? '0' : '-1');
    });
    panes.forEach((pane, i) => {
      pane.classList.toggle('active', i === idx);
    });
    if (statusEl && statusLabels[idx]) {
      statusEl.textContent = statusLabels[idx];
    }
  }

  function syncTimer() {
    if (timer) {
      clearInterval(timer);
      timer = null;
    }
    if (playing && inViewport && tabBtns.length > 0) {
      timer = setInterval(() => {
        showTab((activeIdx + 1) % tabBtns.length);
      }, 6000);
    }
  }

  tabBtns.forEach((btn, i) => {
    btn.addEventListener('click', () => {
      showTab(Number(btn.getAttribute('data-tab')));
      syncTimer();
    });
    btn.addEventListener('keydown', (e) => {
      if (e.key !== 'ArrowRight' && e.key !== 'ArrowLeft') return;
      e.preventDefault();
      const delta = e.key === 'ArrowRight' ? 1 : -1;
      const next = (i + delta + tabBtns.length) % tabBtns.length;
      showTab(next);
      tabBtns[next].focus();
      syncTimer();
    });
  });

  if (toggleBtn) {
    toggleBtn.textContent = playing ? 'Pause preview' : 'Auto-play';
    toggleBtn.addEventListener('click', () => {
      playing = !playing;
      toggleBtn.textContent = playing ? 'Pause preview' : 'Auto-play';
      syncTimer();
    });
  }

  if (showcaseEl && 'IntersectionObserver' in window) {
    const stageObserver = new IntersectionObserver(
      (entries) => {
        inViewport = entries[0]?.isIntersecting ?? false;
        syncTimer();
      },
      { threshold: 0.2 }
    );
    stageObserver.observe(showcaseEl);
  }

  // Self-host Segmented Command Tabs
  const cmdTabs = Array.from(document.querySelectorAll('[data-cmd-tab]'));
  const cmdPanes = Array.from(document.querySelectorAll('[data-cmd-pane]'));

  function showCmdTab(idx) {
    cmdTabs.forEach((btn, i) => {
      const isMatch = i === idx;
      btn.classList.toggle('active', isMatch);
      btn.setAttribute('aria-selected', String(isMatch));
    });
    cmdPanes.forEach((pane, i) => {
      pane.classList.toggle('active', i === idx);
    });
  }

  cmdTabs.forEach((btn) => {
    btn.addEventListener('click', () => {
      showCmdTab(Number(btn.getAttribute('data-cmd-tab')));
    });
  });

  // Copy-to-Clipboard Buttons
  document.querySelectorAll('[data-copy]').forEach((btn) => {
    btn.addEventListener('click', () => {
      const targetId = btn.getAttribute('data-copy');
      const codeEl = targetId ? document.getElementById(targetId) : null;
      if (!codeEl) return;
      const text = codeEl.textContent.trim();
      const markCopied = () => {
        const prev = btn.textContent;
        btn.textContent = 'Copied';
        setTimeout(() => {
          btn.textContent = prev;
        }, 1600);
      };

      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(text).then(markCopied).catch(() => {});
      }
    });
  });

  // Scroll Reveal
  if ('IntersectionObserver' in window) {
    const revealObserver = new IntersectionObserver(
      (entries) => {
        entries.forEach((entry) => {
          if (entry.isIntersecting) {
            entry.target.classList.add('in-view');
            revealObserver.unobserve(entry.target);
          }
        });
      },
      { threshold: 0.08 }
    );
    document.querySelectorAll('.reveal').forEach((el) => revealObserver.observe(el));
  } else {
    document.querySelectorAll('.reveal').forEach((el) => el.classList.add('in-view'));
  }
})();
