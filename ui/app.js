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
