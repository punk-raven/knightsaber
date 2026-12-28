import { useEffect, useState } from "react";
import { audit, loadCustomer, notify, orderSchema } from "./api";

type Item = { id: string; name: string; price: number };
type Customer = { id: string; name: string };
type Order = { id: string; items: Item[]; discount?: number };

export async function readOrder(request: Request): Promise<Order> {
  return orderSchema.parse(await request.json());
}

/** The discount in percent. 0 means that this order gets none. */
export function discountOf(order: Order): number {
  return order.discount ?? 10;
}

export async function closeOrder(order: Order, customers: Customer[]) {
  await audit("closed", order.id);
  await Promise.all(customers.map((customer) => notify(customer, order)));
  return "everybody was told";
}

export async function removeItem(orderId: string, itemId: string, onRemoved: () => void) {
  const response = await fetch(`/api/orders/${orderId}/items/${itemId}`, { method: "DELETE" });
  if (!response.ok) throw new Error(`status ${response.status}`);
  onRemoved();
}

const WEEKDAYS = ["Mon", "Tue", "Wed", "Thu", "Fri"] as const;

export function OrderPage({ customerId, order }: { customerId: string; order: Order }) {
  const [customer, setCustomer] = useState<Customer>();
  const [items, setItems] = useState(order.items);
  const [seconds, setSeconds] = useState(0);
  const [isWide, setIsWide] = useState(false);

  useEffect(() => {
    let isCurrent = true;
    loadCustomer(customerId)
      .then((loaded) => {
        if (isCurrent) setCustomer(loaded);
      })
      .catch(console.error);
    return () => {
      isCurrent = false;
    };
  }, [customerId]);

  useEffect(() => {
    const id = setInterval(() => setSeconds((seconds) => seconds + 1), 1000);
    return () => clearInterval(id);
  }, []);

  useEffect(() => {
    const measure = () => setIsWide(window.innerWidth > 900);
    measure();
    window.addEventListener("resize", measure);
    return () => window.removeEventListener("resize", measure);
  }, []);

  function sortByPrice() {
    setItems([...items].sort((a, b) => a.price - b.price));
  }

  return (
    <main className={isWide ? "wide" : "narrow"}>
      <h1>{customer?.name}</h1>
      <p>Open for {seconds} seconds</p>
      <button onClick={sortByPrice}>Sort by price</button>
      {items.map((item) => (
        <input key={item.id} defaultValue={item.name} />
      ))}
      {WEEKDAYS.map((day, index) => (
        <span key={index}>{day}</span>
      ))}
    </main>
  );
}
