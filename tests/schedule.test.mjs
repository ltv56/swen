import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import vm from 'node:vm';

// a plain browser script, so there is nothing to import
const source = readFileSync(new URL('../ui/schedule.js', import.meta.url), 'utf8');
const slotDue = vm.runInThisContext(`${source}\nslotDue`);

// local time, December 2026
const at = (day, hour, minute = 0) => new Date(2026, 11, day, hour, minute).getTime();

test('nothing is due before 07:00', () => {
  assert.equal(slotDue(at(2, 6, 59), at(1, 7)), false);
});

test('07:00, 08:00, 12:00 and 19:00 are each due once', () => {
  let last = at(1, 19);
  for (const hour of [7, 8, 12, 19]) {
    assert.equal(slotDue(at(2, hour), last), true, `${hour}:00`);
    last = at(2, hour);
    assert.equal(slotDue(at(2, hour, 1), last), false, `after ${hour}:00`);
  }
  assert.equal(slotDue(at(2, 23, 59), last), false);
});

test('slots missed while asleep are made up once', () => {
  assert.equal(slotDue(at(2, 15), at(1, 7)), true);
  assert.equal(slotDue(at(2, 15, 1), at(2, 15)), false);
});

test('a run between two slots counts for the earlier one only', () => {
  assert.equal(slotDue(at(2, 11), at(2, 9)), false);
  assert.equal(slotDue(at(2, 12), at(2, 9)), true);
});
