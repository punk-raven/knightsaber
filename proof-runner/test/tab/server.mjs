// An app that keeps its sign-in in the browser tab only, in sessionStorage.
import { createServer } from 'node:http';

const page = `<!doctype html><title>Tab</title><main></main><script>
  const main = document.querySelector('main');
  const show = () => {
    main.innerHTML = sessionStorage.getItem('token')
      ? '<h1>Invoices</h1><a href="/other">Other</a> <button>Sign out</button>'
      : '<h1>Welcome</h1><label>Password <input type="password"></label> <button>Sign in</button>';
    main.querySelector('button').onclick = () => {
      if (sessionStorage.getItem('token')) sessionStorage.clear();
      else sessionStorage.setItem('token', main.querySelector('input').value);
      show();
    };
  };
  show();
</script>`;
createServer((request, response) => {
  response.setHeader('content-type', 'text/html');
  response.end(page);
}).listen(3000, '127.0.0.1');
