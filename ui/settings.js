// app.js loads after this, so keep names out of the global scope
(() => {
  const { invoke } = window.__TAURI__.core;
  const byId = (id) => document.getElementById(id);
  const input = byId('key');
  const errorNote = byId('key-error');

  const PAGES = {
    today: { main: 'today', tab: 'today-tab' },
    all: { main: 'all-sources', tab: 'all-tab' },
    saved: { main: 'saved', tab: 'saved-tab' },
    settings: { main: 'settings', tab: 'settings-tab' },
  };

  function show(page) {
    const isSettings = page === 'settings';
    for (const [name, ids] of Object.entries(PAGES)) {
      const active = name === page;
      byId(ids.main).hidden = !active;
      const tab = byId(ids.tab);
      if (active) tab.setAttribute('aria-current', 'page');
      else tab.removeAttribute('aria-current');
    }
    byId('banners').hidden = isSettings;
    byId('refresh').hidden = isSettings;
    // do not keep a typed key around
    input.value = '';
    errorNote.hidden = true;
    if (isSettings) {
      showTheme();
      showCloseChoice();
      showStartup();
      showAutoDigest();
      showFeeds();
    }
    window.dispatchEvent(new CustomEvent('page-changed', { detail: page }));
  }

  function applyTheme(theme) {
    const value = theme === 'light' ? 'light' : 'dark';
    document.documentElement.dataset.theme = value;
    const radio = document.querySelector(`input[name="theme"][value="${value}"]`);
    if (radio) radio.checked = true;
  }

  async function showTheme() {
    const note = byId('theme-error');
    note.hidden = true;
    try {
      applyTheme(await invoke('theme'));
    } catch (error) {
      note.textContent = `Could not read theme setting: ${error}`;
      note.hidden = false;
    }
  }

  async function saveTheme({ target }) {
    const note = byId('theme-error');
    note.hidden = true;
    try {
      await invoke('set_theme', { theme: target.value });
      applyTheme(target.value);
    } catch (error) {
      await showTheme();
      note.textContent = `Could not save theme: ${error}`;
      note.hidden = false;
    }
  }

  async function showStartup() {
    const note = byId('startup-error');
    const start = byId('start-with-windows');
    const hidden = byId('start-hidden');
    note.hidden = true;
    try {
      const saved = await invoke('startup');
      start.checked = saved.enabled;
      start.disabled = false;
      hidden.checked = saved.hidden;
      // means nothing while swen does not start with Windows
      hidden.disabled = !saved.enabled;
    } catch (error) {
      note.textContent = `Could not read the startup settings: ${error}`;
      note.hidden = false;
    }
  }

  async function saveStartup({ target }) {
    let failure = '';
    try {
      if (target.id === 'start-with-windows') {
        await invoke('set_start_with_windows', { enabled: target.checked });
      } else {
        await invoke('set_start_hidden', { hidden: target.checked });
      }
    } catch (error) {
      failure = `Could not save this setting: ${error}`;
    }
    // shows what is really saved
    await showStartup();
    if (failure) {
      byId('startup-error').textContent = failure;
      byId('startup-error').hidden = false;
    }
  }

  async function showCloseChoice() {
    const note = byId('close-error');
    note.hidden = true;
    try {
      const choice = (await invoke('close_choice')) ?? 'ask';
      document.querySelector(`input[name="close"][value="${choice}"]`).checked = true;
    } catch (error) {
      note.textContent = `Could not read this setting: ${error}`;
      note.hidden = false;
    }
  }

  async function saveCloseChoice({ target }) {
    const choice = target.value === 'ask' ? null : target.value;
    try {
      await invoke('set_close_choice', { choice });
      byId('close-error').hidden = true;
    } catch (error) {
      await showCloseChoice();
      byId('close-error').textContent = `Could not save this setting: ${error}`;
      byId('close-error').hidden = false;
    }
  }

  async function showAutoDigest() {
    const box = byId('auto-digest');
    byId('digest-error').hidden = true;
    try {
      box.checked = await invoke('auto_digest');
      box.disabled = false;
    } catch (error) {
      byId('digest-error').textContent = `Could not read this setting: ${error}`;
      byId('digest-error').hidden = false;
    }
  }

  async function saveAutoDigest({ target }) {
    try {
      await invoke('set_auto_digest', { enabled: target.checked });
      byId('digest-error').hidden = true;
    } catch (error) {
      await showAutoDigest();
      byId('digest-error').textContent = `Could not save this setting: ${error}`;
      byId('digest-error').hidden = false;
    }
  }

  async function showFeeds() {
    const note = byId('feeds-error');
    const ul = byId('feed-manage');
    note.hidden = true;
    try {
      const list = await invoke('feeds');
      ul.replaceChildren();
      for (const feed of list) {
        const li = document.createElement('li');
        const label = document.createElement('label');
        const cb = document.createElement('input');
        cb.type = 'checkbox';
        cb.checked = feed.enabled;
        cb.addEventListener('change', async () => {
          note.hidden = true;
          try {
            await invoke('set_feed_enabled', { id: feed.id, enabled: cb.checked });
            window.dispatchEvent(new Event('feeds-changed'));
          } catch (error) {
            cb.checked = !cb.checked;
            note.textContent = `Could not update feed: ${error}`;
            note.hidden = false;
          }
        });
        const name = document.createElement('span');
        name.textContent = feed.name;
        label.append(cb, name);
        if (feed.custom) {
          const url = document.createElement('span');
          url.className = 'feed-url';
          url.textContent = feed.url;
          label.append(url);
        }
        li.append(label);
        if (feed.custom) {
          const del = document.createElement('button');
          del.type = 'button';
          del.className = 'remove-btn';
          del.textContent = 'Remove';
          del.addEventListener('click', async () => {
            note.hidden = true;
            try {
              await invoke('remove_custom_feed', { id: feed.id });
              await showFeeds();
              window.dispatchEvent(new Event('feeds-changed'));
            } catch (error) {
              note.textContent = `Could not remove feed: ${error}`;
              note.hidden = false;
            }
          });
          li.append(del);
        }
        ul.append(li);
      }
    } catch (error) {
      note.textContent = `Could not read feeds: ${error}`;
      note.hidden = false;
    }
  }

  async function addFeed(event) {
    event.preventDefault();
    const note = byId('feeds-error');
    const nameInput = byId('feed-name');
    const urlInput = byId('feed-url');
    note.hidden = true;
    try {
      await invoke('add_custom_feed', { name: nameInput.value, url: urlInput.value });
      nameInput.value = '';
      urlInput.value = '';
      await showFeeds();
      window.dispatchEvent(new Event('feeds-changed'));
    } catch (error) {
      note.textContent = `Could not add feed: ${error}`;
      note.hidden = false;
    }
  }

  function showError(message) {
    errorNote.textContent = message;
    errorNote.hidden = false;
  }

  function showKeyState(saved) {
    const state = byId('key-state');
    state.textContent = saved ? 'Saved' : 'Not set';
    state.classList.toggle('missing', !saved);
    state.hidden = false;
    input.placeholder = saved ? 'Paste a new key to replace the saved one' : 'sk-…';
    byId('key-warning').hidden = saved;
    byId('settings-dot').hidden = saved;
  }

  async function save(event) {
    event.preventDefault();
    errorNote.hidden = true;
    try {
      await invoke('set_key', { key: input.value });
      input.value = '';
      showKeyState(true);
      byId('key-rejected').hidden = true;
      // app.js writes the digest if one is due
      window.dispatchEvent(new Event('key-saved'));
    } catch (error) {
      showError(`Could not save the key: ${error}`);
    }
  }

  async function check() {
    try {
      const saved = await invoke('has_key');
      // a save may have finished while we were asking
      if (byId('key-state').textContent !== 'Saved') showKeyState(saved);
    } catch (error) {
      showError(`Could not read the saved key: ${error}`);
    }
  }

  byId('today-tab').addEventListener('click', () => show('today'));
  byId('all-tab').addEventListener('click', () => show('all'));
  byId('saved-tab').addEventListener('click', () => show('saved'));
  byId('settings-tab').addEventListener('click', () => show('settings'));
  byId('open-settings').addEventListener('click', () => show('settings'));
  byId('fix-key').addEventListener('click', () => show('settings'));
  byId('key-form').addEventListener('submit', save);
  byId('appearance').addEventListener('change', saveTheme);
  byId('close-choice').addEventListener('change', saveCloseChoice);
  byId('startup').addEventListener('change', saveStartup);
  byId('daily-digest').addEventListener('change', saveAutoDigest);
  byId('add-feed-form').addEventListener('submit', addFeed);
  window.addEventListener('close-choice-saved', showCloseChoice);

  showTheme();
  check();
})();
