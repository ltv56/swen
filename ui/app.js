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

// Popup & Reader state
let popupItems = [];
let popupIdx = -1;
let readerUrl = '';
let readerOpen = false;
let lastWheelAt = 0;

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
    summary: subtitleOf(s),
    sources: [{ name: s.source, link: s.link }],
    status: null,
    image: imageOf(s),
    eyebrow: s.published ? `${s.source} · ${formatAge(s.published)}` : s.source,
    primaryLink: s.link,
    primarySource: s.source,
  }));
}

let statusTimer = null;
function showStatus(message, isError = false) {
  statusNote.textContent = message;
  statusNote.classList.toggle('error', isError);
  statusNote.hidden = !message;
  clearTimeout(statusTimer);
  // an error is a toast: it goes away by itself
  if (message && isError) statusTimer = setTimeout(() => { statusNote.hidden = true; }, 7000);
}

async function openExternal(link) {
  if (!link) return;
  try {
    await invoke('open_link', { link });
    markLinkRead(link);
  } catch (error) {
    showStatus(`Could not open the link: ${error}`, true);
  }
}

// "Open here" is a browser window inside the app that remembers logins and checks
function readerButtons(url, title) {
  const row = element('div', '', 'reader-actions');
  const here = element('button', 'Open here', 'button primary');
  here.type = 'button';
  here.addEventListener('click', () =>
    invoke('open_in_app', { url, title: title || '' }).catch((error) => showStatus(`Could not open the page: ${error}`, true)),
  );
  const outside = element('button', 'Open in browser ↗', 'button');
  outside.type = 'button';
  outside.addEventListener('click', () => openExternal(url));
  row.append(here, outside);
  return row;
}

async function openReader(name, link, fallbackTitle = '', fallbackImage = null) {
  if (!link) return;
  readerUrl = link;
  readerOpen = true;
  markLinkRead(link);

  const overlay = byId('reader-overlay');
  const body = byId('reader-body');
  byId('reader-source').textContent = name || 'Article';
  overlay.hidden = false;

  const loading = element('div', '', 'reader-status');
  loading.append(element('p', 'Loading article…'));
  body.replaceChildren(loading);
  body.scrollTop = 0;

  try {
    const article = await invoke('fetch_article', { url: link });
    if (!readerOpen || readerUrl !== link) return;
    body.replaceChildren();
    const coverUrl = article.image || fallbackImage;
    if (coverUrl) {
      const img = document.createElement('img');
      img.className = 'reader-cover';
      img.src = coverUrl;
      img.alt = '';
      img.addEventListener('error', () => img.remove());
      body.append(img);
    }
    const title = article.title || fallbackTitle;
    if (title) body.append(element('h1', title, 'reader-title'));

    if (article.blocks.filter((block) => block.kind === 'text').length >= 2) {
      for (const block of article.blocks) {
        if (block.kind === 'image') {
          const img = document.createElement('img');
          img.className = 'reader-figure';
          img.src = block.src;
          img.alt = block.alt;
          img.loading = 'lazy';
          img.addEventListener('error', () => img.remove());
          body.append(img);
        } else {
          body.append(element('p', block.text));
        }
      }
    } else {
      const box = element('div', '', 'reader-status');
      box.append(element('p', 'Full article text is not available in Reader View for this publisher.'));
      box.append(
        element('p', 'The site may block automated readers or ask you to sign in. Open it here and the check or login is remembered.'),
        readerButtons(article.url || link, title),
      );
      body.append(box);
    }
  } catch (error) {
    if (!readerOpen || readerUrl !== link) return;
    const box = element('div', '', 'reader-status');
    box.append(element('p', `Could not load in-app reader: ${error}`));
    box.append(readerButtons(link, fallbackTitle));
    body.replaceChildren(box);
  }
}

function closeReader() {
  readerOpen = false;
  readerUrl = '';
  byId('reader-overlay').hidden = true;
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
  if (closable) {
    const right = element('span', '', 'eyebrow-right');
    right.append(element('span', `${pad2(pos + 1)} / ${pad2(total)}`, 'counter'));
    const x = element('button', '×', 'close-x');
    x.type = 'button';
    x.setAttribute('aria-label', 'Close');
    x.addEventListener('click', onClose);
    right.append(x);
    eyebrow.append(right);
  }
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
    const btn = element('button', `${src.name}`, 'source');
    btn.type = 'button';
    btn.title = `Read ${src.name} in app`;
    btn.addEventListener('click', () => openReader(src.name, src.link, card.title, card.image));
    sourcesWrap.append(btn);
  }
  footer.append(sourcesWrap);

  const isSaved = savedLinkSet.has(card.primaryLink);
  const saveBtn = element('button', '', 'save-btn');
  saveBtn.type = 'button';
  saveBtn.setAttribute('aria-pressed', String(isSaved));
  saveBtn.setAttribute('aria-label', isSaved ? 'Remove from saved' : 'Save');
  saveBtn.title = isSaved ? 'Saved (S)' : 'Save (S)';
  saveBtn.innerHTML =
    '<svg viewBox="0 0 24 24" width="20" height="20" aria-hidden="true"><path d="M6 3h12a1 1 0 0 1 1 1v17l-7-4.5L5 21V4a1 1 0 0 1 1-1z"/></svg>';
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

// Each photo is fetched and decoded once, so showing it later costs nothing.
const warmed = new Map();
function warm(url) {
  if (!url) return Promise.resolve(false);
  if (!warmed.has(url)) {
    const img = new Image();
    img.decoding = 'async';
    img.src = url;
    warmed.set(
      url,
      img.decode().then(
        () => true,
        () => {
          warmed.delete(url);
          return false;
        },
      ),
    );
  }
  return warmed.get(url);
}

// the story on screen and its neighbours first, the rest one at a time after that
function preloadImages(cards, at) {
  const near = [at, at + 1, at - 1, at + 2].map((i) => cards[i]?.image);
  near.forEach(warm);
  const rest = cards.map((c) => c.image).filter((u) => u && !near.includes(u));
  rest.reduce((chain, url) => chain.then(() => warm(url)), Promise.all(near.map(warm)));
}

// Photo behind the page: one layer for Today, one for All sources and Saved.
function photoLayer(stageId, bgId, imgId) {
  return { stageId, bgId, imgId, token: 0, url: null };
}
const todayPhoto = photoLayer('today', 'stage-bg', 'stage-bg-img');
const listPhoto = photoLayer(null, 'list-bg', 'list-bg-img');

async function setPhoto(layer, url, page) {
  const token = ++layer.token;
  const stage = layer.stageId ? byId(layer.stageId) : null;
  const bg = byId(layer.bgId);
  const img = byId(layer.imgId);
  const hide = () => {
    layer.url = null;
    bg.hidden = true;
    stage?.classList.add('no-photo');
    if (!document.querySelector('.stage-bg:not([hidden])')) document.body.classList.remove('has-photo');
  };
  if (!url || currentPage !== page) {
    hide();
    return;
  }
  // the old photo stays up until the new one is decoded: no blank flash
  const ok = await warm(url);
  if (token !== layer.token || currentPage !== page) return;
  if (!ok) {
    hide();
    return;
  }
  const changed = layer.url !== null && layer.url !== url;
  img.src = url;
  layer.url = url;
  bg.hidden = false;
  document.body.classList.add('has-photo');
  stage?.classList.remove('no-photo');
  if (changed && !window.matchMedia('(prefers-reduced-motion: reduce)').matches) {
    img.animate(
      [
        { opacity: 0.3, transform: 'scale(1.04)' },
        { opacity: 1, transform: 'scale(1)' },
      ],
      { duration: 520, easing: 'cubic-bezier(0.22, 1, 0.36, 1)' },
    );
  }
}

const setStagePhoto = (url) => setPhoto(todayPhoto, url, 'today');
// the list layer covers the whole window, so only the list pages may show it
// (saving a story on Today redraws Saved in the background)
const setListPhoto = (url) =>
  setPhoto(listPhoto, currentPage === 'all' || currentPage === 'saved' ? url : null, currentPage);

// the photo follows the row under the mouse, a little late so a quick sweep does not flicker
let hoverTimer = null;
function followHover(el, imageOf) {
  el.addEventListener('mouseenter', () => {
    clearTimeout(hoverTimer);
    const image = typeof imageOf === 'function' ? imageOf() : imageOf;
    if (image) hoverTimer = setTimeout(() => setListPhoto(image), 150);
  });
}

// Feeds put their own noise in front of the text (Hacker News links, Nature's doi line)
function cleanSummary(text) {
  const t = (text || '').trim();
  if (!t || /^article url:/i.test(t)) return '';
  return t.replace(/^Nature, Published online:[^;]*;\s*doi:\S+\s*/i, '').trim();
}

// a line under the headline, unless it only repeats the headline
function usefulLine(text, title) {
  const squash = (t) => t.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, ' ').trim();
  const a = squash(text || '');
  const b = squash(title || '');
  if (!a || b.includes(a) || a.startsWith(b.slice(0, 40))) return '';
  return text.trim();
}

const previews = new Map(); // link -> { image, description }, what the story's page says
function subtitleOf(story) {
  return (
    usefulLine(cleanSummary(story.summary), story.title) ||
    usefulLine(previews.get(story.link)?.description, story.title)
  );
}
const imageOf = (story) => previews.get(story.link)?.image ?? story.image ?? null;

// Stories without a photo or text (Google News, Reuters, ...) ask their own page once the
// row is on screen. The answer is kept on disk, so it is a one time cost.
let previewGen = 0;
let previewBusy = 0;
const previewQueue = [];
function wantPreview(story, onDone, gen) {
  if (!/^https?:/.test(story.link) || previews.has(story.link)) return;
  previewQueue.push({ story, onDone, gen });
  pumpPreviews();
}
function pumpPreviews() {
  while (previewBusy < 2 && previewQueue.length) {
    // the row seen last first: that is the one on screen
    const { story, onDone, gen } = previewQueue.pop();
    if ((gen !== null && gen !== previewGen) || previews.has(story.link)) continue;
    previewBusy++;
    invoke('story_preview', { link: story.link })
      .then((preview) => {
        previews.set(story.link, preview);
        if (gen === null || gen === previewGen) onDone(preview);
      })
      .catch(() => previews.set(story.link, { image: null, description: '' }))
      .finally(() => {
        previewBusy--;
        pumpPreviews();
      });
  }
}

let lastFlip = { link: null, idx: -1 };
function animateFlip(link) {
  const prev = lastFlip;
  lastFlip = { link, idx: deckIdx };
  if (prev.link === link || prev.idx < 0) return;
  if (window.matchMedia('(prefers-reduced-motion: reduce)').matches) return;
  const dir = deckIdx >= prev.idx ? 1 : -1;
  const ease = 'cubic-bezier(0.22, 1, 0.36, 1)';
  const parts = byId('deck-card').querySelectorAll('.eyebrow, .card-title, .card-summary, .card-footer');
  parts.forEach((part, i) => {
    part.animate(
      [
        { opacity: 0, transform: `translateX(${dir * 22}px)` },
        { opacity: 1, transform: 'translateX(0)' },
      ],
      { duration: 340, delay: i * 35, easing: ease, fill: 'backwards' },
    );
  });
  // only the digits change, the block stays where it is
  byId('deck-counter').querySelector('.counter-now')?.animate(
    [{ opacity: 0, transform: `translateY(${dir * 6}px)` }, { opacity: 1, transform: 'translateY(0)' }],
    { duration: 240, easing: ease },
  );
}

function renderToday() {
  renderHistoryBar();
  const cards = todayCards();
  const row = byId('deck-row');
  const bottom = byId('stage-bottom');
  const dots = byId('deck-dots');
  const prevBtn = byId('deck-prev');
  const nextBtn = byId('deck-next');
  const counter = byId('deck-counter');

  if (!cards.length) {
    row.hidden = true;
    bottom.hidden = true;
    prevBtn.hidden = true;
    nextBtn.hidden = true;
    counter.hidden = true;
    setStagePhoto(null);
    return;
  }

  deckIdx = Math.max(0, Math.min(deckIdx, cards.length - 1));
  const current = cards[deckIdx];
  preloadImages(cards, deckIdx);
  row.hidden = false;
  bottom.hidden = false;
  prevBtn.hidden = false;
  nextBtn.hidden = false;
  dots.hidden = cards.length > 20;
  counter.replaceChildren(element('span', pad2(deckIdx + 1), 'counter-now'), ` / ${pad2(cards.length)}`);
  counter.hidden = currentPage !== 'today';

  setStagePhoto(current.image);
  renderCardInto(byId('deck-card'), current, deckIdx, cards.length, { inlineCover: false });
  animateFlip(current.primaryLink);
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

  const gen = ++previewGen;
  const seen = new IntersectionObserver(
    (entries) => {
      for (const entry of entries) {
        if (!entry.isIntersecting) continue;
        seen.unobserve(entry.target);
        entry.target.wake?.();
      }
    },
    { rootMargin: '200px 0px' },
  );
  setListPhoto(items.map(imageOf).find(Boolean) ?? null);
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
    const showSub = () => {
      const sub = subtitleOf(s);
      if (sub && !left.querySelector('.airy-sub')) left.insertBefore(element('span', sub, 'airy-sub'), meta);
    };
    const showThumb = () => {
      const src = imageOf(s);
      if (!src || row.querySelector('.airy-thumb')) return;
      const thumb = document.createElement('img');
      thumb.className = 'airy-thumb';
      thumb.src = src;
      thumb.alt = '';
      thumb.loading = 'lazy';
      thumb.addEventListener('error', () => thumb.remove());
      row.append(thumb);
    };
    left.append(meta);
    row.prepend(left);
    showSub();
    showThumb();
    followHover(row, () => imageOf(s));

    if (!imageOf(s) || !subtitleOf(s)) {
      li.wake = () =>
        wantPreview(
          s,
          () => {
            showSub();
            showThumb();
            if (row.matches(':hover') && imageOf(s)) setListPhoto(imageOf(s));
          },
          gen,
        );
      seen.observe(li);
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

  setListPhoto(savedItems.find((it) => it.image)?.image ?? null);
  savedItems.forEach((item, index) => {
    const li = element('li', '', 'tile');
    const open = element('button', '', 'tile-open');
    open.type = 'button';
    if (item.image) {
      const img = document.createElement('img');
      img.className = 'tile-img';
      img.src = item.image;
      img.alt = '';
      img.loading = 'lazy';
      img.addEventListener('error', () => img.remove());
      open.append(img);
    }
    const cap = element('span', '', 'tile-cap');
    cap.append(element('span', item.title, 'tile-title'));
    const meta = element('span', '', 'airy-meta');
    meta.append(element('strong', item.source || 'Saved'));
    const age = formatAge(item.saved_at);
    if (age) meta.append(` · saved ${age}`);
    cap.append(meta);
    open.append(cap);
    followHover(open, item.image);

    open.addEventListener('click', () => {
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

    const del = element('button', '', 'tile-unsave');
    del.type = 'button';
    del.title = 'Remove from saved';
    del.setAttribute('aria-label', 'Remove from saved');
    del.innerHTML =
      '<svg viewBox="0 0 24 24" width="17" height="17" aria-hidden="true"><path d="M6 3h12a1 1 0 0 1 1 1v17l-7-4.5L5 21V4a1 1 0 0 1 1-1z"/></svg>';
    del.addEventListener('click', () =>
      toggleSavedCard({
        primaryLink: item.link,
        title: item.title,
        summary: item.summary,
        primarySource: item.source,
        image: item.image,
      })
    );

    li.append(open, del);
    ul.append(li);
  });
}

function openStoriesPopup(stories, index) {
  const cards = stories.map((s) => ({
    title: s.title,
    summary: subtitleOf(s),
    sources: [{ name: s.source, link: s.link }],
    status: null,
    image: imageOf(s),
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

function fillFromPreview(card) {
  const preview = previews.get(card.primaryLink);
  if (!preview) return;
  card.image = card.image || preview.image || null;
  card.summary = card.summary || usefulLine(preview.description, card.title);
}

function renderPopup() {
  if (popupIdx < 0 || popupIdx >= popupItems.length) return;
  const card = popupItems[popupIdx];
  fillFromPreview(card);
  if ((!card.image || !card.summary) && card.primaryLink && !previews.has(card.primaryLink)) {
    // the page tells the photo and the line; show them as soon as they come
    wantPreview({ link: card.primaryLink, title: card.title }, () => {
      if (popupItems[popupIdx] === card) renderPopup();
    }, null);
  }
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
    const created = await invoke('make_digest');
    keyRejected = false;
    if (!created) {
      showStatus(feedNote || "Today's digest is already up to date.");
      return;
    }
    digests = await invoke('saved_digests');
    digestIdx = 0;
    deckIdx = 0;
    saveDeckIndex();
    renderToday();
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

byId('reader-back').addEventListener('click', closeReader);
byId('reader-external').addEventListener('click', () => openExternal(readerUrl));

byId('all-search').addEventListener('input', renderAllSources);
byId('all-as-deck').addEventListener('click', () => openStoriesPopup(filteredRawStories(), 0));
refreshButton.addEventListener('click', () => update(true));

window.addEventListener('page-changed', ({ detail }) => {
  currentPage = detail;
  closePopup();
  closeReader();
  byId('deck-counter').hidden = detail !== 'today' || !todayCards().length;
  setPhoto(todayPhoto, null, detail);
  setPhoto(listPhoto, null, detail);
  if (detail === 'all') renderAllSources();
  if (detail === 'saved') renderSaved();
  if (detail === 'today') renderToday();
});

// Mouse wheel flipping on Today Focus Deck
window.addEventListener('wheel', (e) => {
  if (currentPage !== 'today' || popupIdx !== -1 || readerOpen) return;
  if (Math.abs(e.deltaY) < 25) return;
  const now = Date.now();
  if (now - lastWheelAt < 260) return;
  const cards = todayCards();
  if (!cards.length) return;
  if (e.deltaY > 0 && deckIdx < cards.length - 1) {
    lastWheelAt = now;
    deckIdx++;
    saveDeckIndex();
    renderToday();
  } else if (e.deltaY < 0 && deckIdx > 0) {
    lastWheelAt = now;
    deckIdx--;
    saveDeckIndex();
    renderToday();
  }
}, { passive: true });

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

  if (e.key === 'Escape') {
    if (readerOpen) { closeReader(); return; }
    if (popupIdx !== -1) { closePopup(); return; }
  }
  if (readerOpen) return;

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
      const c = popupItems[popupIdx];
      openReader(c?.primarySource, c?.primaryLink, c?.title, c?.image);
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
    const c = cards[deckIdx];
    openReader(c?.primarySource, c?.primaryLink, c?.title, c?.image);
  }
});

start();
