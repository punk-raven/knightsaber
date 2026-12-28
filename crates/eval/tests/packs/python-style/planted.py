"""Plans the tours of a delivery service."""

import logging
import math

from depots.routes import shortest_route <<< python-style/imported-name
from . import vehicles <<< python-style/relative-import

open_tours = [] <<< python-style/mutable-global


def add_tour(tour: vehicles.Tour) -> None:
    """Keeps a tour until it is planned."""
    open_tours.append(tour)


class Planner(metaclass=vehicles.Tracked): <<< python-style/power-feature
    """Plans the tours of one depot."""

    def __init__(self, client: vehicles.Client, depot: str) -> None:
        self._client = client
        self._depot = depot

    def get_depot(self) -> str: <<< python-style/needless-getter
        """Returns the depot."""
        return self._depot

    def set_depot(self, depot: str) -> None:
        """Changes the depot."""
        self._depot = depot

    @property <<< python-style/surprising-property
    def drivers(self) -> list[str]:
        """The names of all drivers."""
        return self._client.download_drivers(self._depot)

    @staticmethod <<< python-style/needless-staticmethod
    def pallets(boxes: int) -> int:
        """Returns how many pallets the boxes need."""
        return math.ceil(boxes / 24)


def read_weight(text: str, scale: vehicles.Scale) -> float:
    """Reads a weight, or returns 0 for a text that is no number."""
    try: <<< python-style/wide-try
        weight = float(text)
        scale.calibrate()
        scale.record(weight)
    except ValueError:
        weight = 0.0
    return weight


def crossings(rows: list[list[str]], names: set[str]) -> list[str]:
    """Returns the crossings with one of the names."""
    return [name for row in rows if row for name in row if name in names] <<< python-style/nested-comprehension


def show_loads(loads: dict[str, int]) -> None:
    """Prints the load of every vehicle."""
    for vehicle in loads.keys(): <<< python-style/needless-keys-call
        print(vehicle, loads[vehicle])


def ranked(tours: list[vehicles.Tour]) -> list[vehicles.Tour]:
    """Puts the most urgent tour first."""
    return sorted(tours, key=lambda tour: (tour.is_late, -tour.customers, tour.depot.name.casefold(), tour.number)) <<< python-style/long-lambda


def size_name(volume: float) -> str:
    """Returns the size of vehicle for a volume."""
    return "bike" if volume < 0.2 else "van" if volume < 9 else "truck" if volume < 60 else "train" <<< python-style/long-conditional


def next_tour(tours: list[vehicles.Tour], is_open: bool) -> vehicles.Tour | None:
    """Returns the tour that starts next, if the depot is open."""
    if len(tours) == 0: <<< python-style/length-as-condition
        return None
    if is_open == False: <<< python-style/compared-with-true
        return None
    return tours[0]


def reserve(vehicle, day): <<< python-style/missing-type
    """Reserves a vehicle for a day and returns the reservation."""
    return vehicles.Reservation(vehicle, day)


def note(tour: vehicles.Tour, driver: str = None) -> str: <<< python-style/hidden-none
    """Returns the line for the board."""
    return f"{tour.number}: {driver or 'nobody'}"


def reassign(tour: vehicles.Tour, drivers: list[str]) -> bool: <<< python-style/missing-docstring
    free = [driver for driver in drivers if driver not in tour.refused]
    if not free:
        tour.driver = None
        return False
    tour.refused.add(tour.driver)
    tour.driver = free[0]
    return True


def board(tours: list[vehicles.Tour]) -> str:
    """Returns the text of the whole board."""
    text = ""
    for tour in tours:
        text += note(tour) + "\n" <<< python-style/string-built-in-loop
    return text


def cancel(client: vehicles.Client, number: int) -> None:
    """Cancels a tour. A failure is only logged."""
    # TODO(robin): tell the customers <<< python-style/todo-without-link
    logging.info(f"Cancelling tour {number}") <<< python-style/formatted-log
    try:
        client.cancel(number)
    except OSError:
        logging.warning("Tour %s was cancelled before", number) <<< python-style/untrue-error-message


def cost(km: float, h: float, x: float, tr_lst: list[float]) -> float: <<< python-style/unclear-name
    """Returns the cost of a tour."""
    return shortest_route(km) * x + h * 31 + sum(tr_lst)


print(board(vehicles.load_tours())) <<< python-style/work-on-import
