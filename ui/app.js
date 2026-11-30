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

function storyItem(story) {
  const body = document.createElement('div');
  body.append(element('h2', story.title));
  if (story.summary) body.append(element('p', story.summary));
  const source = element('button', story.source, 'source');
  source.type = 'button';
  source.title = story.link;
  source.addEventListener('click', () => openLink(story.link));
  body.append(source);

  const item = element('li', '', 'story');
  item.append(body);
  return item;
}

const { invoke } = window.__TAURI__.core;
const refreshButton = document.getElementById('refresh');
const list = document.getElementById('stories');

function showStories(stories) {
  list.replaceChildren(...stories.map(storyItem));
}

function showStatus(message) {
  statusNote.textContent = message;
  statusNote.hidden = !message;
}

async function refresh() {
  refreshButton.disabled = true;
  showStatus(list.children.length ? 'Updating…' : 'Loading…');
  try {
    const { stories, failed } = await invoke('refresh');
    showStories(stories);
    if (failed.length) showStatus(`Could not update: ${failed.join(', ')}.`);
    else showStatus(stories.length ? '' : 'No stories yet.');
  } catch (error) {
    showStatus(`Could not update: ${error}`);
  }
  refreshButton.disabled = false;
}

async function start() {
  // no second update while the first one is on its way
  refreshButton.disabled = true;
  try {
    showStories(await invoke('saved_stories'));
  } catch (error) {
    // refresh() reports its own errors
    console.error(error);
  }
  await refresh();
}

refreshButton.addEventListener('click', refresh);
start();
