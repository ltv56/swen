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

function storyItem(story) {
  const body = document.createElement('div');
  body.append(element('h2', story.title));
  if (story.summary) body.append(element('p', story.summary));
  body.append(element('span', story.source, 'source'));

  const item = element('li', '', 'story');
  item.append(body);
  return item;
}

function statusText({ stories, failed }) {
  const problem = failed.length ? `Could not load: ${failed.join(', ')}.` : '';
  if (stories.length) return problem;
  return problem || 'No stories yet.';
}

async function loadNews() {
  try {
    const news = await window.__TAURI__.core.invoke('get_news');
    document.getElementById('stories').replaceChildren(...news.stories.map(storyItem));
    statusNote.textContent = statusText(news);
  } catch (error) {
    statusNote.textContent = `Could not load the news: ${error}`;
  }
  statusNote.hidden = !statusNote.textContent;
}

loadNews();
