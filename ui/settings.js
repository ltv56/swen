// app.js loads after this, so keep names out of the global scope
(() => {
  const { invoke } = window.__TAURI__.core;
  const byId = (id) => document.getElementById(id);
  const input = byId('key');
  const errorNote = byId('key-error');

  function show(page) {
    const settings = page === 'settings';
    byId('today').hidden = settings;
    byId('settings').hidden = !settings;
    byId('refresh').hidden = settings;
    byId('today-tab').toggleAttribute('aria-current', !settings);
    byId('settings-tab').toggleAttribute('aria-current', settings);
    // do not keep a typed key around
    input.value = '';
    errorNote.hidden = true;
    // the question on close may have changed it
    if (settings) {
      showCloseChoice();
      showStartup();
      showAutoDigest();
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
      // go back to what is really saved, then say why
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
  byId('settings-tab').addEventListener('click', () => show('settings'));
  byId('open-settings').addEventListener('click', () => show('settings'));
  byId('fix-key').addEventListener('click', () => show('settings'));
  byId('key-form').addEventListener('submit', save);
  byId('close-choice').addEventListener('change', saveCloseChoice);
  byId('startup').addEventListener('change', saveStartup);
  byId('daily-digest').addEventListener('change', saveAutoDigest);
  window.addEventListener('close-choice-saved', showCloseChoice);
  check();
})();
