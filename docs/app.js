// AirMic-Sink GitHub Pages progressive enhancements

const STORAGE_KEY = 'color-scheme';
const colorSchemeMeta = document.querySelector('meta[name="color-scheme"]');
const darkMedia = window.matchMedia('(prefers-color-scheme: dark)');

function getStoredScheme() {
  try {
    const val = localStorage.getItem(STORAGE_KEY);
    return val === 'light' || val === 'dark' ? val : null;
  } catch {
    return null;
  }
}

function getSystemScheme() {
  return darkMedia.matches ? 'dark' : 'light';
}

function applyScheme(stored) {
  if (!colorSchemeMeta) return;
  colorSchemeMeta.content = stored ?? 'light dark';
}

function toggleColorScheme() {
  const rendered = getStoredScheme() ?? getSystemScheme();
  const target = rendered === 'dark' ? 'light' : 'dark';
  const system = getSystemScheme();

  // Two-state toggle per Modern Web Guidance:
  // store literally when diverging from system; remove to revert cleanly to system.
  let nextStored = null;
  if (target !== system) {
    nextStored = target;
    try {
      localStorage.setItem(STORAGE_KEY, target);
    } catch {
      // Ignore storage errors (private mode / blocked site data)
    }
  } else {
    try {
      localStorage.removeItem(STORAGE_KEY);
    } catch {
      // Ignore storage errors
    }
  }
  applyScheme(nextStored);
}

const themeToggle = document.getElementById('theme-toggle');
if (themeToggle) {
  themeToggle.addEventListener('click', toggleColorScheme);
}

window.addEventListener('storage', (ev) => {
  if (ev.key === STORAGE_KEY) {
    applyScheme(getStoredScheme());
  }
});

// Accessible OS setup tabs (selection follows focus + hidden="until-found")
document.querySelectorAll('.tabs').forEach((container) => {
  const tabs = Array.from(container.querySelectorAll('[role="tab"]'));
  const panels = Array.from(container.querySelectorAll('[role="tabpanel"]'));

  function selectTab(selected, moveFocus = false) {
    tabs.forEach((tab, idx) => {
      const active = tab === selected;
      tab.setAttribute('aria-selected', String(active));
      tab.tabIndex = active ? 0 : -1;
      tab.toggleAttribute('focusgroupstart', active);
      const panel = panels[idx];
      if (panel) {
        if (active) {
          panel.hidden = false;
          panel.tabIndex = 0;
        } else {
          panel.hidden = 'until-found';
          panel.removeAttribute('tabindex');
        }
      }
    });
    if (moveFocus) {
      selected.focus();
    }
    selected.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  }

  tabs.forEach((tab, idx) => {
    tab.addEventListener('click', () => selectTab(tab));
    tab.addEventListener('keydown', (ev) => {
      let nextIdx = idx;
      if (ev.key === 'ArrowRight') nextIdx = (idx + 1) % tabs.length;
      else if (ev.key === 'ArrowLeft') nextIdx = (idx - 1 + tabs.length) % tabs.length;
      else if (ev.key === 'Home') nextIdx = 0;
      else if (ev.key === 'End') nextIdx = tabs.length - 1;
      else return;
      ev.preventDefault();
      selectTab(tabs[nextIdx], true);
    });
  });

  panels.forEach((panel, idx) => {
    panel.addEventListener('beforematch', () => {
      if (tabs[idx]) selectTab(tabs[idx]);
    });
  });
});

// Copy-to-clipboard for command snippets
document.querySelectorAll('[data-copy]').forEach((btn) => {
  btn.addEventListener('click', async () => {
    const text = btn.getAttribute('data-copy') ?? '';
    const original = btn.textContent;
    try {
      await navigator.clipboard.writeText(text);
      btn.textContent = 'Copied';
      btn.setAttribute('aria-live', 'polite');
    } catch {
      btn.textContent = 'Copy manually';
    }
    window.setTimeout(() => {
      btn.textContent = original;
    }, 1800);
  });
});

// Hydrate latest GitHub Release tag and installer links (fallback to baked-in v2.1.2 URLs)
async function hydrateLatestRelease() {
  try {
    const resp = await fetch('https://api.github.com/repos/hubert17/AirMic-Sink/releases/latest', {
      headers: { Accept: 'application/vnd.github+json' },
    });
    if (!resp.ok) return;
    const data = await resp.json();
    const tag = typeof data?.tag_name === 'string' ? data.tag_name : null;
    if (!tag) return;

    document.querySelectorAll('[data-release-version]').forEach((el) => {
      el.textContent = tag;
    });

    const assets = Array.isArray(data.assets) ? data.assets : [];
    const macAsset = assets.find((a) => typeof a?.name === 'string' && a.name.endsWith('.dmg'));
    const winX64Asset = assets.find(
      (a) =>
        typeof a?.name === 'string' &&
        (a.name.includes('x64-setup.exe') || a.name.endsWith('_x64_en-US.msi')),
    );
    const winArmAsset = assets.find(
      (a) => typeof a?.name === 'string' && a.name.includes('arm64-setup.exe'),
    );

    const macLink = document.getElementById('dl-macos');
    if (macLink && macAsset?.browser_download_url) {
      macLink.href = macAsset.browser_download_url;
    }
    const winLink = document.getElementById('dl-windows');
    if (winLink && winX64Asset?.browser_download_url) {
      winLink.href = winX64Asset.browser_download_url;
    }
    const winArmLink = document.getElementById('dl-win-arm64');
    if (winArmLink && winArmAsset?.browser_download_url) {
      winArmLink.href = winArmAsset.browser_download_url;
    }
  } catch {
    // Offline or API rate-limited: keep baked-in v2.1.2 release links
  }
}

void hydrateLatestRelease();
