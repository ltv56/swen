const { invoke } = window.__TAURI__.core;
const byId = (id) => document.getElementById(id);

function updateWindowTitle() {
  const label = new Date().toLocaleDateString('en-GB', {
    weekday: 'short',
    day: 'numeric',
    month: 'short',
  });
  const title = `swen — ${label}`;
  document.title = title;
  if (window.__TAURI__?.window?.getCurrentWindow) {
    window.__TAURI__.window.getCurrentWindow().setTitle(title).catch(() => {});
  }
}

updateWindowTitle();
// the app can stay open past midnight
setInterval(updateWindowTitle, 60_000);

const statusNote = byId('status');
const refreshButton = byId('refresh');

// feed text is untrusted, so only textContent here
function element(tag, text = '', className = '') {
  const node = document.createElement(tag);
  if (text) node.textContent = text;
  if (className) node.className = className;
  return node;
}

function pad2(n) {
  return String(n).padStart(2, '0');
}

function formatAge(unixSecs) {
  if (!unixSecs) return '';
  const diff = Math.max(0, Math.floor(Date.now() / 1000) - unixSecs);
  if (diff < 60) return 'just now';
  if (diff < 3600) return `${Math.floor(diff / 60)}m ago`;
  if (diff < 86400) return `${Math.floor(diff / 3600)}h ago`;
  return `${Math.floor(diff / 86400)}d ago`;
}

function formatDay(unixSecs) {
  return new Date(unixSecs * 1000).toLocaleDateString('en-GB', {
    weekday: 'short',
    day: 'numeric',
    month: 'short',
  });
}

const STATUS_LABELS = { conditional: 'Conditional', unverified: 'Unverified' };

// App state
let currentPage = 'today';
let digests = []; // newest first
let digestIdx = 0;
let deckIdx = 0;
let rawStories = [];
let feedList = [];
let selectedFeed = 'all';
let readLinks = new Set();
let savedItems = [];
let savedLinkSet = new Set();

// Popup state
let popupItems = [];
let popupIdx = -1;

// Refresh / schedule state
let feedNote = '';
let busy = false;
let keySaved = false;
let lastRun = 0;
let keyRejected = false;
const REOPEN_WAIT_MS = 10 * 60_000;

function activeDigest() {
  return digests[digestIdx] ?? null;
}

function latestDigest() {
  return digests[0] ?? null;
}

function writtenToday() {
  const d = latestDigest();
  return d !== null && new Date(d.created * 1000).toDateString() === new Date().toDateString();
}

function todayCards() {
  const d = activeDigest();
  if (d && d.cards.length) {
    return d.cards.map((c) => ({
      title: c.title,
      summary: c.summary,
      sources: c.sources,
      status: c.status,
      image: c.image ?? null,
      eyebrow: c.sources[0]?.name ?? 'Digest',
      primaryLink: c.sources[0]?.link ?? '',
      primarySource: c.sources[0]?.name ?? '',
    }));
  }
  return rawStories.map((s) => ({
    title: s.title,
    summary: s.summary,
    sources: [{ name: s.source, link: s.link }],
    status: null,
    image: s.image ?? null,
    eyebrow: s.published ? `${s.source} · ${formatAge(s.published)}` : s.source,
    primaryLink: s.link,
    primarySource: s.source,
  }));
}

function showStatus(message, isError = false) {
  statusNote.textContent = message;
  statusNote.classList.toggle('error', isError);
  statusNote.hidden = !message;
}

async function openLink(link) {
  if (!link) return;
  try {
    await invoke('open_link', { link });
    markLinkRead(link);
  } catch (error) {
    showStatus(`Could not open the link: ${error}`, true);
  }
}

async function markLinkRead(link) {
  if (!link || readLinks.has(link)) return;
  readLinks.add(link);
  renderAllSources();
  try {
    await invoke('mark_read', { link });
  } catch (error) {
    console.error(error);
  }
}

async function toggleSavedCard(card) {
  if (!card || !card.primaryLink) return;
  try {
    await invoke('toggle_saved', {
      link: card.primaryLink,
      title: card.title,
      summary: card.summary || '',
      source: card.primarySource || '',
      image: card.image ?? null,
    });
    await refreshSavedItems();
    renderToday();
    if (popupIdx !== -1) renderPopup();
  } catch (error) {
    showStatus(`Could not update saved items: ${error}`, true);
  }
}

async function refreshSavedItems() {
  try {
    savedItems = await invoke('saved_items');
    savedLinkSet = new Set(savedItems.map((i) => i.link));
    const badge = byId('saved-count');
    badge.textContent = String(savedItems.length);
    badge.hidden = savedItems.length === 0;
    renderSaved();
  } catch (error) {
    console.error(error);
  }
}

function deckStorageKey() {
  const d = activeDigest();
  return d ? `swen.deck.${d.created}` : null;
}

function saveDeckIndex() {
  const key = deckStorageKey();
  if (!key) return;
  try {
    localStorage.setItem(key, String(deckIdx));
  } catch {
    // ignore storage errors
  }
}

function loadDeckIndex(maxLen) {
  const key = deckStorageKey();
  if (!key) return 0;
  try {
    const n = Number.parseInt(localStorage.getItem(key) ?? '0', 10);
    if (Number.isFinite(n) && n >= 0 && n < maxLen) return n;
  } catch {
    // ignore
  }
  return 0;
}

function renderCardInto(container, card, pos, total, { closable = false, onClose = null, inlineCover = true } = {}) {
  if (inlineCover) {
    container.className = `deck-card${card.image ? '' : ' no-img'}`;
  } else {
    container.className = 'deck-card stage-card';
  }
  // restart entrance animation
  void container.offsetWidth;
  container.replaceChildren();

  if (inlineCover && card.image) {
    const wrap = element('div', '', 'card-cover-wrap');
    const img = document.createElement('img');
    img.className = 'card-cover';
    img.src = card.image;
    img.alt = '';
    img.addEventListener('error', () => {
      wrap.remove();
      container.classList.add('no-img');
    });
    wrap.append(img);
    container.append(wrap);
  }

  const body = element('div', '', 'deck-body');
  const eyebrow = element('div', '', 'eyebrow');
  eyebrow.append(element('span', card.eyebrow));
  const right = element('span', '', 'eyebrow-right');
  right.append(element('span', `${pad2(pos + 1)} / ${pad2(total)}`, 'counter'));
  if (closable) {
    const x = element('button', '×', 'close-x');
    x.type = 'button';
    x.setAttribute('aria-label', 'Close');
    x.addEventListener('click', onClose);
    right.append(x);
  }
  eyebrow.append(right);
  body.append(eyebrow);

  const heading = element('h1', card.title, 'card-title');
  if (card.status && card.status in STATUS_LABELS) {
    heading.append(' ', element('span', STATUS_LABELS[card.status], `label ${card.status}`));
  }
  body.append(heading);

  if (card.summary) {
    body.append(element('p', card.summary, 'card-summary'));
  }

  const footer = element('div', '', 'card-footer');
  const sourcesWrap = element('div', '', 'sources');
  for (const src of card.sources) {
    const btn = element('button', `${src.name} ↗`, 'source');
    btn.type = 'button';
    btn.title = src.link;
    btn.addEventListener('click', () => openLink(src.link));
    sourcesWrap.append(btn);
  }
  footer.append(sourcesWrap);

  const isSaved = savedLinkSet.has(card.primaryLink);
  const saveBtn = element('button', isSaved ? 'Saved ✓' : 'Save', 'save-btn');
  saveBtn.type = 'button';
  saveBtn.setAttribute('aria-pressed', String(isSaved));
  saveBtn.addEventListener('click', () => toggleSavedCard(card));
  footer.append(saveBtn);

  body.append(footer);
  container.append(body);
}

function renderHistoryBar() {
  const bar = byId('history-bar');
  if (digests.length <= 1) {
    bar.hidden = true;
    return;
  }
  bar.hidden = false;
  const d = activeDigest();
  const label = digestIdx === 0 && writtenToday() ? `Today · ${formatDay(d.created)}` : formatDay(d.created);
  byId('digest-date-label').textContent = label;
  byId('digest-older').disabled = digestIdx >= digests.length - 1;
  byId('digest-newer').disabled = digestIdx <= 0;
}

const preloaded = new Set();
function preloadImages(cards) {
  for (const c of cards) {
    if (c.image && !preloaded.has(c.image)) {
      preloaded.add(c.image);
      const img = new Image();
      img.src = c.image;
    }
  }
}

function setStagePhoto(url) {
  const stage = byId('today');
  const bg = byId('stage-bg');
  const img = byId('stage-bg-img');
  if (!url || currentPage !== 'today') {
    bg.hidden = true;
    document.body.classList.remove('has-photo');
    stage.classList.add('no-photo');
    return;
  }
  img.onload = () => {
    if (currentPage === 'today') {
      bg.hidden = false;
      document.body.classList.add('has-photo');
      stage.classList.remove('no-photo');
    }
  };
  img.onerror = () => {
    bg.hidden = true;
    document.body.classList.remove('has-photo');
    stage.classList.add('no-photo');
  };
  img.src = url;
  if (img.complete && img.naturalWidth > 0) {
    bg.hidden = false;
    document.body.classList.add('has-photo');
    stage.classList.remove('no-photo');
  }
}

function renderToday() {
  renderHistoryBar();
  const cards = todayCards();
  preloadImages(cards);
  const row = byId('deck-row');
  const bottom = byId('stage-bottom');
  const dots = byId('deck-dots');
  const prevBtn = byId('deck-prev');
  const nextBtn = byId('deck-next');

  if (!cards.length) {
    row.hidden = true;
    bottom.hidden = true;
    prevBtn.hidden = true;
    nextBtn.hidden = true;
    setStagePhoto(null);
    return;
  }

  deckIdx = Math.max(0, Math.min(deckIdx, cards.length - 1));
  const current = cards[deckIdx];
  row.hidden = false;
  bottom.hidden = false;
  prevBtn.hidden = false;
  nextBtn.hidden = false;
  dots.hidden = cards.length > 20;

  setStagePhoto(current.image);
  renderCardInto(byId('deck-card'), current, deckIdx, cards.length, { inlineCover: false });
  prevBtn.disabled = deckIdx === 0;
  nextBtn.disabled = deckIdx === cards.length - 1;

  if (!dots.hidden) {
    dots.replaceChildren();
    cards.forEach((_, i) => {
      const dot = element('button', '', 'dot-btn');
      dot.type = 'button';
      dot.setAttribute('aria-label', `Story ${i + 1}`);
      if (i === deckIdx) dot.setAttribute('aria-current', 'true');
      dot.addEventListener('click', () => {
        deckIdx = i;
        saveDeckIndex();
        renderToday();
      });
      dots.append(dot);
    });
  }
}

function filteredRawStories() {
  const q = byId('all-search').value.trim().toLowerCase();
  return rawStories.filter((s) => {
    if (selectedFeed !== 'all' && s.feed !== selectedFeed) return false;
    if (q && !`${s.title} ${s.summary} ${s.source}`.toLowerCase().includes(q)) return false;
    return true;
  });
}

function renderAllSources() {
  const chips = byId('feed-chips');
  chips.replaceChildren();

  const counts = new Map();
  for (const s of rawStories) {
    counts.set(s.feed, (counts.get(s.feed) ?? 0) + 1);
  }

  const chipDefs = [{ id: 'all', name: 'All', count: rawStories.length }];
  for (const f of feedList) {
    const count = counts.get(f.id) ?? 0;
    if (f.enabled || count > 0) {
      chipDefs.push({ id: f.id, name: f.name, count });
    }
  }
  if (!chipDefs.some((c) => c.id === selectedFeed)) selectedFeed = 'all';

  for (const c of chipDefs) {
    const btn = element('button', c.name, 'chip');
    btn.type = 'button';
    btn.setAttribute('aria-pressed', String(selectedFeed === c.id));
    btn.append(element('span', String(c.count), 'n'));
    btn.addEventListener('click', () => {
      selectedFeed = c.id;
      renderAllSources();
    });
    chips.append(btn);
  }

  const items = filteredRawStories();
  byId('all-count').textContent = `${items.length} stories`;
  byId('all-as-deck').disabled = items.length === 0;

  const ul = byId('all-list');
  ul.replaceChildren();
  if (!items.length) {
    ul.append(element('li', 'No matching stories.', 'empty-row'));
    return;
  }

  items.forEach((s, index) => {
    const li = element('li', '', 'airy-item');
    const row = element('button', '', `airy-row${readLinks.has(s.link) ? ' read' : ''}`);
    row.type = 'button';

    const left = element('span', '', 'airy-left');
    left.append(element('span', s.title, 'airy-title'));
    const meta = element('span', '', 'airy-meta');
    meta.append(element('strong', s.source));
    const age = formatAge(s.published);
    if (age) meta.append(` · ${age}`);
    left.append(meta);
    row.append(left);

    if (s.image) {
      const thumb = document.createElement('img');
      thumb.className = 'airy-thumb';
      thumb.src = s.image;
      thumb.alt = '';
      thumb.loading = 'lazy';
      thumb.addEventListener('error', () => thumb.remove());
      row.append(thumb);
    }

    row.addEventListener('click', () => openStoriesPopup(items, index));
    li.append(row);
    ul.append(li);
  });
}

function renderSaved() {
  const ul = byId('saved-list');
  byId('saved-note').textContent = savedItems.length ? `${savedItems.length} saved` : '';
  ul.replaceChildren();
  if (!savedItems.length) {
    ul.append(element('li', 'Nothing saved yet. Press Save (or S) on any story to keep it here.', 'empty-row'));
    return;
  }

  savedItems.forEach((item, index) => {
    const li = element('li', '', 'airy-item');
    const row = element('button', '', 'airy-row');
    row.type = 'button';

    const left = element('span', '', 'airy-left');
    left.append(element('span', item.title, 'airy-title'));
    const meta = element('span', '', 'airy-meta');
    meta.append(element('strong', item.source || 'Saved'));
    const age = formatAge(item.saved_at);
    if (age) meta.append(` · saved ${age}`);
    left.append(meta);
    row.append(left);

    if (item.image) {
      const thumb = document.createElement('img');
      thumb.className = 'airy-thumb';
      thumb.src = item.image;
      thumb.alt = '';
      thumb.loading = 'lazy';
      thumb.addEventListener('error', () => thumb.remove());
      row.append(thumb);
    }

    row.addEventListener('click', () => {
      const cards = savedItems.map((it) => ({
        title: it.title,
        summary: it.summary,
        sources: [{ name: it.source || 'Article', link: it.link }],
        status: null,
        image: it.image ?? null,
        eyebrow: it.source ? `${it.source} · Saved` : 'Saved',
        primaryLink: it.link,
        primarySource: it.source || '',
      }));
      openCardsPopup(cards, index);
    });

    const del = element('button', 'Remove', 'remove-btn');
    del.type = 'button';
    del.addEventListener('click', () =>
      toggleSavedCard({
        primaryLink: item.link,
        title: item.title,
        summary: item.summary,
        primarySource: item.source,
        image: item.image,
      })
    );

    li.append(row, del);
    ul.append(li);
  });
}

function openStoriesPopup(stories, index) {
  const cards = stories.map((s) => ({
    title: s.title,
    summary: s.summary,
    sources: [{ name: s.source, link: s.link }],
    status: null,
    image: s.image ?? null,
    eyebrow: s.published ? `${s.source} · ${formatAge(s.published)}` : s.source,
    primaryLink: s.link,
    primarySource: s.source,
  }));
  openCardsPopup(cards, index);
}

function openCardsPopup(cards, index) {
  if (!cards.length) return;
  popupItems = cards;
  popupIdx = Math.max(0, Math.min(index, cards.length - 1));
  renderPopup();
  byId('focus-popup').hidden = false;
}

function renderPopup() {
  if (popupIdx < 0 || popupIdx >= popupItems.length) return;
  const card = popupItems[popupIdx];
  markLinkRead(card.primaryLink);
  renderCardInto(byId('pop-card'), card, popupIdx, popupItems.length, {
    closable: true,
    onClose: closePopup,
  });
  byId('pop-prev').disabled = popupIdx === 0;
  byId('pop-next').disabled = popupIdx === popupItems.length - 1;
}

function closePopup() {
  popupIdx = -1;
  popupItems = [];
  byId('focus-popup').hidden = true;
}

async function loadFeedMetadata() {
  try {
    feedList = await invoke('feeds');
    renderAllSources();
  } catch (error) {
    console.error(error);
  }
}

async function loadFeeds() {
  showStatus(todayCards().length ? 'Updating…' : 'Loading…');
  try {
    const { stories, failed } = await invoke('refresh');
    rawStories = stories;
    renderToday();
    renderAllSources();
    feedNote = failed.length ? `Could not update: ${failed.join(', ')}.` : '';
    showStatus(feedNote || (todayCards().length ? '' : 'No stories yet.'));
  } catch (error) {
    feedNote = `Could not update: ${error}`;
    showStatus(feedNote, true);
  }
}

async function writeDigest() {
  const rejected = byId('key-rejected');
  try {
    if (!(await invoke('has_key'))) return;
    rejected.hidden = true;
    showStatus("Writing today's digest… this can take a few minutes.");
    // from here on, true means the request below uses an old key
    keySaved = false;
    await invoke('make_digest');
    digests = await invoke('saved_digests');
    digestIdx = 0;
    deckIdx = 0;
    saveDeckIndex();
    renderToday();
    keyRejected = false;
    showStatus(feedNote);
  } catch (error) {
    const latest = latestDigest();
    const shown = latest ? `Showing the digest from ${formatDay(latest.created)}.` : '';
    if (error.rejected_key && keySaved) {
      showStatus(feedNote);
    } else if (error.rejected_key) {
      keyRejected = true;
      byId('rejected-detail').textContent = shown;
      rejected.hidden = false;
      byId('settings-dot').hidden = false;
      showStatus(feedNote);
    } else {
      const reason = error.message ?? error;
      showStatus(`Could not write today's digest: ${reason}. ${shown} Press Refresh to try again.`, true);
    }
  }
}

// `again` writes a new digest even if there is one from today
async function update(again) {
  if (busy) return;
  busy = true;
  lastRun = Date.now();
  refreshButton.disabled = true;
  refreshButton.classList.add('spinning');
  await loadFeeds();
  if (again || !writtenToday()) await writeDigest();
  if (keySaved && !writtenToday()) await writeDigest();
  keySaved = false;
  busy = false;
  refreshButton.disabled = false;
  refreshButton.classList.remove('spinning');
}

// the app can run for days, mostly hidden in the tray
async function runSchedule() {
  if (busy || keyRejected || writtenToday() || !slotDue(Date.now(), lastRun)) return;
  try {
    if (await invoke('auto_digest')) await update(false);
  } catch (error) {
    console.error(error);
  }
}

window.windowOpened = () => {
  const newDay = new Date(lastRun).toDateString() !== new Date().toDateString();
  if (newDay || (!writtenToday() && Date.now() - lastRun >= REOPEN_WAIT_MS)) update(false);
};

async function showStoreProblem() {
  try {
    const problem = await invoke('store_problem');
    if (!problem) return;
    byId('store-detail').textContent = `(${problem})`;
    byId('store-problem').hidden = false;
  } catch (error) {
    console.error(error);
  }
}

async function start() {
  refreshButton.disabled = true;
  await showStoreProblem();
  try {
    const [savedDigests, stories, reads] = await Promise.all([
      invoke('saved_digests'),
      invoke('saved_stories'),
      invoke('read_links'),
    ]);
    digests = savedDigests;
    rawStories = stories;
    readLinks = new Set(reads);
    await Promise.all([loadFeedMetadata(), refreshSavedItems()]);
    deckIdx = loadDeckIndex(todayCards().length);
    renderToday();
    renderAllSources();
    if (todayCards().length) showStatus('');
    // Backfill or upgrade HD cover images on existing saved digest in the background
    if (digests.length) {
      invoke('fill_digest_images')
        .then((updated) => {
          if (!updated) return;
          if (digests[0]?.created === updated.created) {
            digests[0] = updated;
            renderToday();
          }
        })
        .catch(() => {});
    }
  } catch (error) {
    console.error(error);
  }

  let shown = true;
  try {
    shown = await invoke('window_shown');
  } catch (error) {
    console.error(error);
  }
  refreshButton.disabled = busy;
  if (shown) await update(false);
  else await runSchedule();
  setInterval(runSchedule, 60_000);
}

// Frameless window drag & controls
byId('drag-strip').addEventListener('mousedown', (e) => {
  if (e.button === 0) invoke('start_dragging').catch(() => {});
});
byId('win-min').addEventListener('click', () => invoke('minimize_window').catch(() => {}));
byId('win-close').addEventListener('click', () => invoke('request_close').catch(() => {}));

// Navigation & controls
byId('deck-prev').addEventListener('click', () => {
  if (deckIdx > 0) {
    deckIdx--;
    saveDeckIndex();
    renderToday();
  }
});

byId('deck-next').addEventListener('click', () => {
  if (deckIdx < todayCards().length - 1) {
    deckIdx++;
    saveDeckIndex();
    renderToday();
  }
});

byId('digest-older').addEventListener('click', () => {
  if (digestIdx < digests.length - 1) {
    digestIdx++;
    deckIdx = loadDeckIndex(todayCards().length);
    renderToday();
  }
});

byId('digest-newer').addEventListener('click', () => {
  if (digestIdx > 0) {
    digestIdx--;
    deckIdx = loadDeckIndex(todayCards().length);
    renderToday();
  }
});

byId('pop-prev').addEventListener('click', () => {
  if (popupIdx > 0) {
    popupIdx--;
    renderPopup();
  }
});

byId('pop-next').addEventListener('click', () => {
  if (popupIdx < popupItems.length - 1) {
    popupIdx++;
    renderPopup();
  }
});

byId('focus-popup').addEventListener('click', (e) => {
  if (e.target.id === 'focus-popup' || e.target.id === 'popup-row') closePopup();
});

byId('all-search').addEventListener('input', renderAllSources);
byId('all-as-deck').addEventListener('click', () => openStoriesPopup(filteredRawStories(), 0));
refreshButton.addEventListener('click', () => update(true));

window.addEventListener('page-changed', ({ detail }) => {
  currentPage = detail;
  closePopup();
  if (detail !== 'today') setStagePhoto(null);
  if (detail === 'all') renderAllSources();
  if (detail === 'saved') renderSaved();
  if (detail === 'today') renderToday();
});

window.addEventListener('feeds-changed', loadFeedMetadata);

window.addEventListener('key-saved', () => {
  keyRejected = false;
  if (busy) keySaved = true;
  else update(false);
});

// Keyboard shortcuts for low-fatigue flipping
window.addEventListener('keydown', (e) => {
  const tag = document.activeElement?.tagName;
  if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return;
  if (byId('close-dialog').open) return;

  if (e.key === 'Escape' && popupIdx !== -1) {
    closePopup();
    return;
  }

  if (popupIdx !== -1) {
    if (e.key === 'ArrowRight' || e.key === ' ') {
      e.preventDefault();
      if (popupIdx < popupItems.length - 1) { popupIdx++; renderPopup(); }
    } else if (e.key === 'ArrowLeft') {
      e.preventDefault();
      if (popupIdx > 0) { popupIdx--; renderPopup(); }
    } else if (e.key === 's' || e.key === 'S') {
      toggleSavedCard(popupItems[popupIdx]);
    } else if (e.key === 'o' || e.key === 'O') {
      openLink(popupItems[popupIdx]?.primaryLink);
    }
    return;
  }

  if (currentPage !== 'today') return;
  const cards = todayCards();
  if (!cards.length) return;

  if (e.key === 'ArrowRight' || e.key === ' ') {
    e.preventDefault();
    if (deckIdx < cards.length - 1) { deckIdx++; saveDeckIndex(); renderToday(); }
  } else if (e.key === 'ArrowLeft') {
    e.preventDefault();
    if (deckIdx > 0) { deckIdx--; saveDeckIndex(); renderToday(); }
  } else if (e.key === 's' || e.key === 'S') {
    toggleSavedCard(cards[deckIdx]);
  } else if (e.key === 'o' || e.key === 'O') {
    openLink(cards[deckIdx]?.primaryLink);
  }
});

start();
