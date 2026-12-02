const date = document.getElementById('date');

function showDate() {
  date.textContent = new Date().toLocaleDateString('en-GB', {
    weekday: 'short',
    day: 'numeric',
    month: 'short',
  });
}

showDate();
// the app can stay open past midnight
setInterval(showDate, 60_000);

const statusNote = document.getElementById('status');

// feed text is untrusted, so only textContent here
function element(tag, text, className = '') {
  const node = document.createElement(tag);
  node.textContent = text;
  node.className = className;
  return node;
}

async function openLink(link) {
  try {
    await invoke('open_link', { link });
  } catch (error) {
    showStatus(`Could not open the link: ${error}`);
  }
}

function sourceButton(name, link) {
  const button = element('button', name, 'source');
  button.type = 'button';
  button.title = link;
  button.addEventListener('click', () => openLink(link));
  return button;
}

const STATUS_LABELS = { conditional: 'Conditional', unverified: 'Unverified' };

// a raw story and a digest card look the same
function storyItem({ title, summary, sources, status }) {
  const body = document.createElement('div');
  const heading = element('h2', title);
  // only a story that is not settled gets a label
  if (status in STATUS_LABELS) {
    heading.append(' ', element('span', STATUS_LABELS[status], `label ${status}`));
  }
  body.append(heading);
  if (summary) body.append(element('p', summary));
  const links = element('div', '', 'sources');
  links.append(...sources.map(({ name, link }) => sourceButton(name, link)));
  body.append(links);

  const item = element('li', '', 'story');
  item.append(body);
  return item;
}

const { invoke } = window.__TAURI__.core;
const refreshButton = document.getElementById('refresh');
const list = document.getElementById('stories');
// replaces the raw stories once there is one
let digest = null;
let feedNote = '';
let busy = false;
let keySaved = false;
// when the feeds were last updated, in ms
let lastRun = 0;
// no automatic update until the key works again
let keyRejected = false;
const REOPEN_WAIT_MS = 10 * 60_000;

function showStories(stories) {
  if (digest) return;
  const raw = stories.map((s) => ({ ...s, sources: [{ name: s.source, link: s.link }] }));
  list.replaceChildren(...raw.map(storyItem));
}

function showDigest(next) {
  digest = next;
  list.classList.add('digest');
  list.replaceChildren(...digest.cards.map(storyItem));
}

function showStatus(message, isError = false) {
  statusNote.textContent = message;
  statusNote.classList.toggle('error', isError);
  statusNote.hidden = !message;
}

function digestDay() {
  return new Date(digest.created * 1000).toLocaleDateString('en-GB', {
    weekday: 'short',
    day: 'numeric',
    month: 'short',
  });
}

function writtenToday() {
  return digest !== null && new Date(digest.created * 1000).toDateString() === new Date().toDateString();
}

async function loadFeeds() {
  showStatus(list.children.length ? 'Updating…' : 'Loading…');
  try {
    const { stories, failed } = await invoke('refresh');
    showStories(stories);
    feedNote = failed.length ? `Could not update: ${failed.join(', ')}.` : '';
    showStatus(feedNote || (list.children.length ? '' : 'No stories yet.'));
  } catch (error) {
    feedNote = `Could not update: ${error}`;
    showStatus(feedNote);
  }
}

async function writeDigest() {
  const rejected = document.getElementById('key-rejected');
  try {
    if (!(await invoke('has_key'))) return;
    rejected.hidden = true;
    showStatus("Writing today's digest… this can take a few minutes.");
    // from here on, true means the request below uses an old key
    keySaved = false;
    showDigest(await invoke('make_digest'));
    keyRejected = false;
    showStatus(feedNote);
  } catch (error) {
    const shown = digest ? `Showing the digest from ${digestDay()}.` : '';
    if (error.rejected_key && keySaved) {
      // it was the old key, so nothing to report
      showStatus(feedNote);
    } else if (error.rejected_key) {
      keyRejected = true;
      document.getElementById('rejected-detail').textContent = shown;
      rejected.hidden = false;
      document.getElementById('settings-dot').hidden = false;
      showStatus(feedNote);
    } else {
      const reason = error.message ?? error;
      showStatus(`Could not write today's digest: ${reason}. ${shown} Press Refresh to try again.`, true);
    }
  }
}

// `again` writes a new digest even if there is one from today
async function update(again) {
  // no second update while the first one is on its way
  if (busy) return;
  busy = true;
  lastRun = Date.now();
  refreshButton.disabled = true;
  await loadFeeds();
  if (again || !writtenToday()) await writeDigest();
  // saved while we were busy with the old state
  if (keySaved && !writtenToday()) await writeDigest();
  keySaved = false;
  busy = false;
  refreshButton.disabled = false;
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

// opening the app is enough to ask for today's digest, whatever the time
window.windowOpened = () => {
  const newDay = new Date(lastRun).toDateString() !== new Date().toDateString();
  // after a failure, not again on every click
  if (newDay || (!writtenToday() && Date.now() - lastRun >= REOPEN_WAIT_MS)) update(false);
};

async function showStoreProblem() {
  try {
    const problem = await invoke('store_problem');
    if (!problem) return;
    document.getElementById('store-detail').textContent = `(${problem})`;
    document.getElementById('store-problem').hidden = false;
  } catch (error) {
    console.error(error);
  }
}

async function start() {
  refreshButton.disabled = true;
  await showStoreProblem();
  try {
    const saved = await invoke('saved_digest');
    if (saved) showDigest(saved);
    else showStories(await invoke('saved_stories'));
  } catch (error) {
    // update() reports its own errors
    console.error(error);
  }
  let shown = true;
  try {
    shown = await invoke('window_shown');
  } catch (error) {
    console.error(error);
  }
  refreshButton.disabled = busy;
  // started hidden with Windows: wait for the schedule
  if (shown) await update(false);
  else await runSchedule();
  setInterval(runSchedule, 60_000);
}

refreshButton.addEventListener('click', () => update(true));
window.addEventListener('key-saved', () => {
  keyRejected = false;
  if (busy) keySaved = true;
  else update(false);
});
start();
