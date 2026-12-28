import { Seat, Venue, loadVenue } from './venue';

export enum Status { Free, Held, Sold }

export const enum Zone { Front, Back } <<< typescript-style/const-enum

export let openVenue: Venue | undefined; <<< typescript-style/changing-export

namespace Labels { <<< typescript-style/namespace
  export const row = 'Row';
}

export class SeatFormat { <<< typescript-style/static-container
  static label(seat: Seat) {
    return `${Labels.row} ${seat.row}`;
  }
}

type Guest = Person | Group | null; <<< typescript-style/null-in-alias

type Person = { <<< typescript-style/alias-for-object
  name: string;
  seats: Seat[];
};

interface Group {
  names: string[];
  seats: Seat[];
}

Date.prototype.isWeekend = function () { <<< typescript-style/changed-built-in
  return this.getDay() % 6 === 0;
};

export default class Booking { <<< typescript-style/default-export
  private readonly guests: Guest[] = [];
  private isClosed = new Boolean(false); <<< typescript-style/wrapper-object

  constructor(private readonly venue: Venue) {
    window.addEventListener('focus', this.refresh); <<< typescript-style/unbound-method
  }

  refresh() {
    this.venue.reload();
  }

  countSeats() {
    var count = 0; <<< typescript-style/var
    this.guests.forEach(function (guest) { <<< typescript-style/function-expression
      count += guest === null ? 0 : guest.seats.length;
    });
    return count;
  }

  prices(prices: Record<string, number>) {
    const labels: string[] = [];
    for (const zone in prices) { <<< typescript-style/unfiltered-for-in
      labels.push(`${zone}: ${prices[zone]}`);
    }
    return labels;
  }

  hold(seat: Seat, guest: Guest) {
    if (seat.status) { <<< typescript-style/enum-as-boolean
      throw 'The seat is taken'; <<< typescript-style/throw-without-error
    }
    seat.status = Status.Held;
    this.guests.push(guest);
  }

  describe(seat: Seat) {
    switch (seat.status) { <<< typescript-style/switch-without-default
      case Status.Free:
        return 'free';
      case Status.Held:
        return 'held';
    }
    return 'sold';
  }

  isRow(seat: Seat, row: string) {
    return seat.row == row; <<< typescript-style/loose-equality
  }

  firstSeat(name: string) {
    const guest = this.guests.find((own) => own !== null && 'name' in own && own.name === name);
    return guest!.seats[0]; <<< typescript-style/unexplained-assertion
  }

  options() {
    return { zone: 'front', prise: 53 } as BookingOptions; <<< typescript-style/asserted-object
  }

  discount(formula: string) {
    return eval(formula); <<< typescript-style/code-from-text
  }

  send(answer: any) { <<< typescript-style/any-type
    debugger; <<< typescript-style/debugger
    // @ts-ignore <<< typescript-style/ignored-type-error
    this.venue.send(answer, 'now');
  }
}

interface BookingOptions {
  zone: string;
  price?: number;
}

export async function open(id: string) {
  try { <<< typescript-style/wide-try
    const seats = JSON.parse(localStorage.getItem(id) ?? '[]');
    openVenue = await loadVenue(id);
    openVenue.restore(seats);
  } catch {
    localStorage.removeItem(id);
  }
}

export function close() {
  try {
    openVenue?.disconnect();
  } catch {} <<< typescript-style/empty-catch
}

export function cmpSts(a1: Seat, b1: Seat, lngFmt: boolean) { <<< typescript-style/unclear-name
  return lngFmt ? a1.row.localeCompare(b1.row) : a1.number - b1.number;
}
