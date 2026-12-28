import { Seat, Venue, loadVenue } from './venue';

export enum Status { Free, Held, Sold }

interface Person {
  name: string;
  seats: Seat[];
}

interface Group {
  names: string[];
  seats: Seat[];
}

type Guest = Person | Group;

let openVenue: Venue | undefined;

export function getOpenVenue(): Venue | undefined {
  return openVenue;
}

export class Booking {
  private readonly guests: Guest[] = [];

  constructor(private readonly venue: Venue) {
    window.addEventListener('focus', () => {
      this.venue.reload();
    });
  }

  countSeats() {
    let count = 0;
    for (const guest of this.guests) {
      count += guest.seats.length;
    }
    return count;
  }

  hold(seat: Seat, guest: Guest) {
    if (seat.status !== Status.Free) {
      throw new Error(`The seat ${seat.number} is taken`);
    }
    seat.status = Status.Held;
    this.guests.push(guest);
  }

  describe(seat: Seat) {
    switch (seat.status) {
      case Status.Free:
        return 'free';
      case Status.Held:
        return 'held';
      default:
        return 'sold';
    }
  }
}

export async function open(id: string) {
  openVenue = await loadVenue(id);
}

export function close() {
  try {
    openVenue?.disconnect();
  } catch {
    // It is gone already, which is what we want.
  }
}
