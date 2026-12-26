# How to try this app

A small app for invoices, for the tests of Knightsaber. The list of invoices is the most important page. It can be searched by customer, and a new invoice can be added.

The test data has a few customers, among them Northwind. Nothing is saved after the app stops, and it sends nothing anywhere.

`base` is the old version. `good` adds a total as asked, `broken` adds up the wrong number, and `regression` breaks the search.

```json
{
  "start": "node server.mjs",
  "address": "http://127.0.0.1:3000",
  "ready": "/sign-in",
  "sign_in": [
    {"do": "open", "path": "/sign-in"},
    {"do": "fill", "label": "Email", "text": "test@example.com"},
    {"do": "fill", "label": "Password", "text": "only-a-test"},
    {"do": "click", "role": "button", "name": "Sign in"}
  ]
}
```
