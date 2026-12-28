import asyncio
import threading
from datetime import datetime

import requests

from shop.models import Order, Session, delete_account, parse_row, save_rows, send_receipt

stock_lock = threading.Lock()


def add_item(item, cart=[]): <<< python/mutable-default
    cart.append(item)
    return cart


async def exchange_rate(currency: str) -> float:
    answer = requests.get(f"https://rates.example/{currency}", timeout=10) <<< python/blocking-in-async
    answer.raise_for_status()
    return answer.json()["rate"]


def store(order: Order) -> bool:
    try:
        order.save()
    except Exception: <<< python/swallowed-exception
        pass
    return True


def is_expired(session: Session) -> bool:
    """expires_at comes from the database with its timezone."""
    return session.expires_at < datetime.utcnow() <<< python/mixed-timezones


async def check_out(order: Order) -> None:
    await order.close()
    asyncio.create_task(send_receipt(order)) <<< python/lost-task


def menu(names, open_page):
    """Returns what to call when an entry is clicked."""
    actions = {}
    for name in names:
        actions[name] = lambda: open_page(name) <<< python/late-loop-variable
    return actions


def drop_empty(orders: list[Order]) -> None:
    for order in orders:
        if not order.items:
            orders.remove(order) <<< python/changed-while-iterating


def import_rows(lines) -> int:
    rows = (parse_row(line) for line in lines)
    total = sum(row.amount for row in rows)
    save_rows(rows) <<< python/used-up-iterator
    return total


def close_account(user, account_id: int) -> None:
    assert user.is_admin, "only for admins" <<< python/assert-as-check
    delete_account(account_id)


def take_from_stock(item, count: int) -> None:
    stock_lock.acquire() <<< python/unclosed-resource
    item.reserve(count)
    stock_lock.release()
