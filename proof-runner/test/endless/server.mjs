// An app with one good page, one whose script never ends, and one whose script never ends after a click.
import { createServer } from 'node:http';

const pages = {
  '/': '<h1>Ready</h1>',
  '/endless': '<h1>Ready</h1><script>while (true) {}</script>',
  '/click': '<button onclick="setTimeout(() => { while (true) {} }, 100)">Start</button>',
};
createServer((request, response) => {
  response.setHeader('content-type', 'text/html');
  response.end(pages[request.url] ?? '');
}).listen(3000, '127.0.0.1');
