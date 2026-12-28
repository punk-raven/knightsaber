"""Plans the tours of a delivery service."""

import logging

from depots import routes
from depots import vehicles

BOXES_PER_PALLET = 24


class Planner:
    """Plans the tours of one depot."""

    def __init__(self, client: vehicles.Client, depot: str) -> None:
        self.depot = depot
        self._client = client

    def download_drivers(self) -> list[str]:
        """Asks the server for the names of all drivers."""
        return self._client.download_drivers(self.depot)


def read_weight(text: str, scale: vehicles.Scale) -> float:
    """Reads a weight, or returns 0 for a text that is no number."""
    try:
        weight = float(text)
    except ValueError:
        return 0.0
    scale.record(weight)
    return weight


def next_tour(tours: list[vehicles.Tour], depot: str | None = None) -> vehicles.Tour | None:
    """Returns the tour that starts next, of one depot if there is a name."""
    own = [tour for tour in tours if depot is None or tour.depot == depot]
    if not own:
        return None
    return min(own, key=lambda tour: tour.starts_at)


def board(tours: list[vehicles.Tour]) -> str:
    """Returns the text of the whole board."""
    return "\n".join(f"{tour.number}: {tour.driver}" for tour in tours)


def cancel(client: vehicles.Client, number: int) -> None:
    """Cancels a tour. A failure is only logged."""
    # TODO(example.com/issues/71): Tell the customers.
    logging.info("Cancelling tour %s", number)
    try:
        client.cancel(number)
    except OSError as error:
        logging.warning("Could not cancel tour %s: %r", number, error)


def main() -> None:
    """Prints the board."""
    print(board(routes.load_tours()))


if __name__ == "__main__":
    main()
