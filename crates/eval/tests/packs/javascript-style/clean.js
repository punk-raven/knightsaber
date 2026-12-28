import {loadRoute} from './routes.js';
import {Stop, findStop} from './stops.js';

let activeTrip = null;

export function getActiveTrip() {
  return activeTrip;
}

export function select(trip) {
  activeTrip = trip;
}

const modes = {bus: 1, tram: 2};

export class Trip {
  constructor(route) {
    this.route = route;
    this.stops = [route.first];
    this.startedAt = undefined;
  }

  start() {
    this.startedAt = Date.now();
  }

  addAll(rows) {
    rows.forEach((row) => {
      this.stops.push(new Stop(row));
    });
  }

  describe() {
    const names = this.stops.map((stop) => stop.name);
    return `Trip on ${this.route.name} with ${names.join(', ')}`;
  }

  isMode(mode) {
    return modes[this.route.kind] === mode;
  }
}

export function countStops(...trips) {
  return trips.reduce((sum, trip) => sum + trip.stops.length, 0);
}

export function listTrips(trips, limit = 23) {
  return trips.slice(0, limit);
}

export function byName(trips) {
  const names = new Map();
  for (const trip of trips) {
    names.set(trip.route.name, trip);
  }
  return names;
}

export function announce(state, board) {
  switch (state) {
    case 'late':
      board.blink();
      // fall through
    case 'here':
      board.show('Please get in.');
      break;
    default:
      board.clear();
  }
}

export async function open(id, button) {
  const stop = findStop(id);
  if (stop == null) {
    throw new Error(`There is no stop ${id}`);
  }
  button.addEventListener('click', () => {
    button.disabled = true;
  });
  const route = await loadRoute(id);
  try {
    localStorage.setItem('route', JSON.stringify(route));
  } catch (error) {
    // The storage can be full. The route is then loaded again next time.
  }
}
