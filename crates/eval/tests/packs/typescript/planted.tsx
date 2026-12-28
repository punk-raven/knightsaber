import { useEffect, useState } from "react";
import { audit, loadCustomer, notify } from "./api";

type Item = { id: string; name: string; price: number };
type Customer = { id: string; name: string };
type Order = { id: string; items: Item[]; discount?: number };

export async function readOrder(request: Request): Promise<Order> {
  return (await request.json()) as Order; <<< typescript/unchecked-cast
}

/** The discount in percent. 0 means that this order gets none. */
export function discountOf(order: Order): number {
  return order.discount || 10; <<< typescript/valid-empty-value
}

export async function closeOrder(order: Order, customers: Customer[]) {
  audit("closed", order.id); // async, and the order must not close without it <<< typescript/unawaited-promise
  customers.forEach(async (customer) => { <<< typescript/promise-in-foreach
    await notify(customer, order);
  });
  return "everybody was told";
}

export async function removeItem(orderId: string, itemId: string, onRemoved: () => void) {
  await fetch(`/api/orders/${orderId}/items/${itemId}`, { method: "DELETE" }); <<< typescript/unchecked-response
  onRemoved();
}

export function OrderPage({ customerId, order }: { customerId: string; order: Order }) {
  const [customer, setCustomer] = useState<Customer>();
  const [items, setItems] = useState(order.items);
  const [seconds, setSeconds] = useState(0);
  const [isWide, setIsWide] = useState(false);

  useEffect(() => {
    loadCustomer(customerId).then(setCustomer).catch(console.error); <<< typescript/late-answer
  }, [customerId]);

  useEffect(() => {
    const id = setInterval(() => setSeconds(seconds + 1), 1000); <<< typescript/stale-value
    return () => clearInterval(id);
  }, []);

  useEffect(() => {
    const measure = () => setIsWide(window.innerWidth > 900);
    window.addEventListener("resize", measure); <<< typescript/effect-without-cleanup
  }, []);

  function sortByPrice() {
    items.sort((a, b) => a.price - b.price); <<< typescript/changed-in-place
    setItems(items);
  }

  return (
    <main className={isWide ? "wide" : "narrow"}>
      <h1>{customer?.name}</h1>
      <p>Open for {seconds} seconds</p>
      <button onClick={sortByPrice}>Sort by price</button>
      {items.map((item, index) => (
        <input key={index} defaultValue={item.name} /> <<< typescript/index-as-key
      ))}
    </main>
  );
}
