import {loadRoute} from './routes.js';
import {Stop} from './stops.js';
import {findStop} from './stops.js'; <<< javascript-style/repeated-import

export let activeTrip = null; <<< javascript-style/changing-export

export function select(trip) {
  activeTrip = trip;
}

export class Fares { <<< javascript-style/static-container
  static net(gross) {
    return gross / 1.07;
  }
}

Array.prototype.last = function() { <<< javascript-style/changed-built-in
  return this[this.length - 1];
};

function Ticket(stop) {
  this.stop = stop;
}
Ticket.prototype.print = function() { <<< javascript-style/prototype
  return this.stop.name;
};

const modes = {bus: 1, 'tram': 2}; <<< javascript-style/mixed-keys
const rights = 0644; <<< javascript-style/leading-zero

export default class Trip { <<< javascript-style/default-export
  constructor(route) {
    this.route = route;
    this.stops = new Array(route.first); <<< javascript-style/array-constructor
    this.lastId = 0;
  }

  get nextId() { <<< javascript-style/getter-with-effect
    this.lastId += 1;
    return this.lastId;
  }

  start() {
    this.startedAt = Date.now(); <<< javascript-style/late-field
  }

  addAll(rows) {
    const self = this; <<< javascript-style/lost-this
    rows.forEach(function(row) {
      self.stops.push(new Stop(row));
    });
  }

  describe() {
    var text = ''; <<< javascript-style/var
    for (const at in this.stops) { <<< javascript-style/unfiltered-for-in
      text += this.stops[at].name;
    }
    return 'Trip on ' + this.route.name + ' with ' + text + ' as stops'; <<< javascript-style/joined-text
  }

  isMode(mode) {
    return modes[this.route.kind] == mode; <<< javascript-style/loose-equality
  }
}

export function countStops() { <<< javascript-style/arguments-object
  return Array.from(arguments).reduce((sum, trip) => sum + trip.stops.length, 0);
}

export function listTrips(limit = 23, trips) { <<< javascript-style/optional-parameter
  return trips.slice(0, limit);
}

export function byName(trips) {
  const names = [];
  for (const trip of trips) {
    names[trip.route.name] = trip; <<< javascript-style/property-on-array
  }
  return names;
}

export function price(formula) {
  return eval(formula); <<< javascript-style/code-from-text
}

export function clcTrf(z1, z2) { <<< javascript-style/unclear-name
  let low = Math.min(z1, z2), high = Math.max(z1, z2); <<< javascript-style/several-variables
  return high - low;
}

export function color(state) {
  let shade; <<< javascript-style/early-declaration
  const isLate = state.delay > 5;
  const isGone = state.delay > 60;
  if (isGone)
    return 'black'; <<< javascript-style/missing-braces
  shade = isLate ? 'red' : 'green';
  return shade;
}

export function announce(state, board) {
  switch (state) { <<< javascript-style/switch-without-default
    case 'late':
      board.blink(); <<< javascript-style/silent-fall-through
    case 'here':
      board.show('Please get in. \
          Mind the gap.'); <<< javascript-style/continued-text
      break;
  }
}

export async function open(id, button) {
  const isKnown = new Boolean(findStop(id)); <<< javascript-style/wrapper-object
  if (!isKnown) {
    throw 'no such stop'; <<< javascript-style/throw-without-error
  }
  button.addEventListener('click', function() {
    this.disabled = true; <<< javascript-style/this-outside-class
  });
  const route = await loadRoute(id);
  try {
    localStorage.setItem('route', JSON.stringify([route, rights]));
  } catch (error) {} <<< javascript-style/empty-catch
}
