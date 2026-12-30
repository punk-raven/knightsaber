// An app that gives files to the browser: a small one, a long one, one in a new tab and one that is no
// text.
import { createServer } from 'node:http';

const page = `<!doctype html><title>Files</title><h1>Exports</h1>
  <a href="/small">Small</a> <a href="/long">Long</a> <a href="/binary">Binary</a>
  <a href="/small" target="_blank">New tab</a>`;
const files = {
  '/small': ['invoices.csv', 'id,tax,total\n1,50,450\n'],
  '/long': ['long.csv', `${'1,2,3\n'.repeat(100_000)}last,line\n`],
  '/binary': ['picture.bin', Buffer.from([0, 255, 254, 1])],
};
createServer((request, response) => {
  const file = files[request.url];
  if (file) response.setHeader('content-disposition', `attachment; filename="${file[0]}"`);
  response.setHeader('content-type', file ? 'application/octet-stream' : 'text/html');
  response.end(file ? file[1] : page);
}).listen(3000, '127.0.0.1');
