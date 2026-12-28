import asyncio
import logging
import threading
from datetime import UTC, datetime
from functools import partial

import httpx

from shop.models import (
    DuplicateOrder,
    Order,
    Session,
    delete_account,
    parse_row,
    save_rows,
    send_receipt,
)

log = logging.getLogger(__name__)
stock_lock = threading.Lock()
receipts: set[asyncio.Task] = set()


def add_item(item, cart=None, tags=()):
    cart = [] if cart is None else cart
    cart.append((item, *tags))
    return cart


async def exchange_rate(client: httpx.AsyncClient, currency: str) -> float:
    answer = await client.get(f"https://rates.example/{currency}", timeout=10)
    answer.raise_for_status()
    return answer.json()["rate"]


def store(order: Order) -> bool:
    try:
        order.save()
    except DuplicateOrder:
        log.info("order %s was saved before", order.id)
        return False
    return True


def is_expired(session: Session) -> bool:
    """expires_at comes from the database with its timezone."""
    return session.expires_at < datetime.now(UTC)


async def check_out(order: Order) -> None:
    await order.close()
    task = asyncio.create_task(send_receipt(order))
    receipts.add(task)
    task.add_done_callback(receipts.discard)


def menu(names, open_page):
    """Returns what to call when an entry is clicked."""
    return {name: partial(open_page, name) for name in names}


def drop_empty(orders: list[Order]) -> list[Order]:
    return [order for order in orders if order.items]


def cheapest_first(orders: list[Order]) -> list[Order]:
    # The lambda runs right here.
    return sorted(orders, key=lambda order: order.total)


def import_rows(lines) -> int:
    rows = [parse_row(line) for line in lines]
    save_rows(rows)
    return sum(row.amount for row in rows)


def close_account(user, account_id: int) -> None:
    if not user.is_admin:
        raise PermissionError("only for admins")
    delete_account(account_id)


def take_from_stock(item, count: int) -> None:
    with stock_lock:
        item.reserve(count)
