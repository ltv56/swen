// other scripts share the global scope, so keep names out of it
(() => {
  const { invoke } = window.__TAURI__.core;
  const byId = (id) => document.getElementById(id);
  const dialog = byId('close-dialog');

  // called from Rust when the window is closed and no choice is saved
  window.askOnClose = () => {
    if (dialog.open) return;
    byId('remember-close').checked = true;
    dialog.showModal();
  };

  async function choose(action) {
    const remember = byId('remember-close').checked;
    dialog.close();
    try {
      await invoke('close_app', { action, rememberIt: remember });
      // Settings may be showing the old choice
      window.dispatchEvent(new Event('close-choice-saved'));
    } catch (error) {
      console.error(error);
    }
  }

  byId('quit').addEventListener('click', () => choose('quit'));
  byId('keep-running').addEventListener('click', () => choose('tray'));
})();
