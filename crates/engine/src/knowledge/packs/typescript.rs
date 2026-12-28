use super::{Pack, PackRule};

pub(super) static PACK: Pack = Pack {
    key: "typescript",
    name: "TypeScript and React",
    files: &[
        "*.{ts,tsx,mts,cts,js,jsx,mjs,cjs}",
        "!*.{test,spec}.*",
        "!__tests__/",
        "!*.d.ts",
    ],
    not_reported: "a missing useMemo, useCallback or memo, the type any in tests, how components are \
                   written or split, and promises that a comment or void marks as not waited for.",
    rules: &[
        PackRule {
            id: "typescript/unawaited-promise",
            text: "Wait for a promise, return it, or handle its error where it is started.",
            reason: "Its error reaches nobody, and the code goes on as if the work were done, so data can be lost when the process or page ends.",
            bad: "saveOrder(order);\nreturn { ok: true };",
            good: "await saveOrder(order);\nreturn { ok: true };",
        },
        PackRule {
            id: "typescript/promise-in-foreach",
            text: "Do not pass an async function to forEach, filter, some or every. Use for...of with await, or Promise.all over map.",
            reason: "These functions do not wait. forEach ends before the work does, and for the others a promise always counts as true.",
            bad: "users.forEach(async (user) => {\n  await notify(user);\n});\nconsole.log(\"all notified\");",
            good: "await Promise.all(users.map((user) => notify(user)));\nconsole.log(\"all notified\");",
        },
        PackRule {
            id: "typescript/stale-value",
            text: "List every value from props or state that an effect, callback or timer reads as a dependency, or read the current one through a ref or an updater function.",
            reason: "It keeps the value from the render in which it was made, so it works with old data.",
            bad: "useEffect(() => {\n  const id = setInterval(() => setCount(count + 1), 1000);\n  return () => clearInterval(id);\n}, []);",
            good: "useEffect(() => {\n  const id = setInterval(() => setCount((count) => count + 1), 1000);\n  return () => clearInterval(id);\n}, []);",
        },
        PackRule {
            id: "typescript/effect-without-cleanup",
            text: "Return a function from an effect that ends what it started, such as a listener, timer, subscription or connection.",
            reason: "Each time the component mounts or the effect runs again, one more stays active, so memory grows and handlers run several times.",
            bad: "useEffect(() => {\n  window.addEventListener(\"resize\", onResize);\n}, [onResize]);",
            good: "useEffect(() => {\n  window.addEventListener(\"resize\", onResize);\n  return () => window.removeEventListener(\"resize\", onResize);\n}, [onResize]);",
        },
        PackRule {
            id: "typescript/late-answer",
            text: "Ignore or abort an earlier request in an effect when its input has changed since.",
            reason: "Answers can arrive in another order, so a slow old one replaces the new one and the page shows data for the wrong input.",
            bad: "useEffect(() => {\n  loadUser(id).then(setUser);\n}, [id]);",
            good: "useEffect(() => {\n  let isCurrent = true;\n  loadUser(id).then((user) => {\n    if (isCurrent) setUser(user);\n  });\n  return () => {\n    isCurrent = false;\n  };\n}, [id]);",
        },
        PackRule {
            id: "typescript/unchecked-cast",
            text: "Check data from outside, such as an answer, a message, storage or a form, before giving it a type. A cast with as checks nothing.",
            reason: "The compiler believes the cast, so a missing or different field fails much later or is stored as it is.",
            bad: "const order = (await request.json()) as Order;",
            good: "const order = orderSchema.parse(await request.json());",
        },
        PackRule {
            id: "typescript/changed-in-place",
            text: "Give React a new object or array for a changed state. Do not change state or props in place, also not with sort, reverse, push or splice.",
            reason: "React compares references, so it may not render the change, and whoever else holds the object sees it change too.",
            bad: "items.push(item);\nsetItems(items);",
            good: "setItems([...items, item]);",
        },
        PackRule {
            id: "typescript/valid-empty-value",
            text: "Use ?? for a default when 0, false or an empty text is a valid value, and compare a number before && in JSX.",
            reason: "|| replaces these values too, so a price of 0 becomes the default, and {count && ...} shows a 0 on the page.",
            bad: "const discount = input.discount || 10; // 0 means no discount",
            good: "const discount = input.discount ?? 10;",
        },
        PackRule {
            id: "typescript/unchecked-response",
            text: "Look at response.ok or the status before using the answer of fetch.",
            reason: "fetch fails only when there is no answer at all, so an error page or a refusal is treated like a success.",
            bad: "await fetch(url, { method: \"DELETE\" });\nremoveFromList(id);",
            good: "const response = await fetch(url, { method: \"DELETE\" });\nif (!response.ok) throw new Error(`status ${response.status}`);\nremoveFromList(id);",
        },
        PackRule {
            id: "typescript/index-as-key",
            text: "Use a stable id as the key of a list whose entries can be added, removed or sorted, and that hold inputs or state.",
            reason: "With the position as the key, React keeps the state at the position, so typed text or a tick moves to another entry.",
            bad: "{rows.map((row, index) => <EditableRow key={index} row={row} />)}",
            good: "{rows.map((row) => <EditableRow key={row.id} row={row} />)}",
        },
    ],
};
