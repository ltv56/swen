// automatic updates: 07:00, one retry an hour later, then lunch and evening
const SLOT_HOURS = [7, 8, 12, 19];

// true if a slot of today has passed since the last run (both in ms)
function slotDue(now, lastRun) {
  const passed = SLOT_HOURS.map((hour) => new Date(now).setHours(hour, 0, 0, 0)).filter((slot) => slot <= now);
  return passed.length > 0 && lastRun < passed.at(-1);
}
