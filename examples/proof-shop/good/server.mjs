// A small web app without any dependency, to try proofs on. All names and numbers are made up.
import { createServer } from 'node:http';

const invoices = [
  { id: 1, customer: 'Northwind', amount: 120, isPaid: false },
  { id: 2, customer: 'Contoso', amount: 330, isPaid: false },
  { id: 3, customer: 'Fabrikam', amount: 200, isPaid: true },
];
const escape = (text) => String(text).replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
const money = (amount) => `$${amount.toFixed(2)}`;

const page = (title, body) => `<!doctype html><html lang="en"><meta charset="utf-8"><title>${title}</title>
<style>body{font:16px system-ui;margin:0;color:#1c2430;background:#f5f7fa}header{background:#fff;border-bottom:1px solid #dde3ea;padding:16px 40px;font-weight:600}
main{padding:32px 40px;max-width:900px}h1{margin:0 0 20px}table{border-collapse:collapse;width:100%;background:#fff;border:1px solid #dde3ea}td,th{text-align:left;padding:12px 16px;border-bottom:1px solid #e8ecf1}
form{display:flex;gap:12px;align-items:end;margin:0 0 20px}label{display:grid;gap:4px;font-size:14px}input{font:inherit;padding:8px 10px;border:1px solid #b6c0cc;border-radius:6px}
button,.button{font:inherit;padding:9px 16px;border:0;border-radius:6px;background:#2456c9;color:#fff;text-decoration:none}.total{font-size:20px;font-weight:600;margin:0 0 16px}</style>
<header>Shop office</header><main><h1>${title}</h1>${body}</main></html>`;

function list(search) {
  const shown = invoices.filter((one) => one.customer.toLowerCase().includes(search.toLowerCase()));
  const unpaid = shown.filter((one) => !one.isPaid).reduce((sum, one) => sum + one.amount, 0);
  const rows = shown.map((one) => `<tr><td><a href="/invoices/${one.id}">Invoice ${one.id}</a></td><td>${escape(one.customer)}</td><td>${money(one.amount)}</td><td>${one.isPaid ? 'Paid' : 'Open'}</td></tr>`);
  return page('Invoices', `<form><label>Customer<input name="search" value="${escape(search)}"></label><button>Search</button><a class="button" href="/invoices/new">New invoice</a></form>
<p class="total">Unpaid total: ${money(unpaid)}</p>
<table><tr><th>Number</th><th>Customer</th><th>Amount</th><th>State</th></tr>${rows.join('')}</table>`);
}

const signIn = page('Sign in', '<form method="post"><label>Email<input name="email" type="email"></label><label>Password<input name="password" type="password"></label><button>Sign in</button></form>');
const create = page('New invoice', '<form method="post"><label>Customer<input name="customer" required></label><label>Amount<input name="amount" type="number" required></label><button>Save</button></form>');

async function fields(request) {
  let body = '';
  for await (const part of request) body += part;
  return new URLSearchParams(body);
}

createServer(async (request, response) => {
  const url = new URL(request.url, 'http://localhost');
  const go = (to, headers = {}) => response.writeHead(303, { location: to, ...headers }).end();
  const show = (html, status = 200) => response.writeHead(status, { 'content-type': 'text/html' }).end(html);
  if (url.pathname === '/sign-in') {
    if (request.method !== 'POST') return show(signIn);
    const sent = await fields(request);
    const isRight = sent.get('email') === 'test@example.com' && sent.get('password') === 'only-a-test';
    return isRight ? go('/invoices', { 'set-cookie': 'user=test; HttpOnly; Path=/' }) : show(signIn, 401);
  }
  if (!request.headers.cookie?.includes('user=test')) return go('/sign-in');
  if (url.pathname === '/invoices') return show(list(url.searchParams.get('search') ?? ''));
  if (url.pathname === '/invoices/new') {
    if (request.method !== 'POST') return show(create);
    const sent = await fields(request);
    invoices.push({ id: invoices.length + 1, customer: sent.get('customer'), amount: Number(sent.get('amount')), isPaid: false });
    return go(`/invoices/${invoices.length}`);
  }
  const found = invoices.find((one) => url.pathname === `/invoices/${one.id}`);
  if (found) return show(page(`Invoice ${found.id}`, `<p>Customer: ${escape(found.customer)}</p><p>Amount: ${money(found.amount)}</p>`));
  return show(page('Not found', '<p>There is no such page.</p>'), 404);
}).listen(Number(process.env.PORT ?? 3000), '127.0.0.1');
