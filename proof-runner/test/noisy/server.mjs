// A page that never rests, so that its recordings become large. It never shows what a test looks for.
import { createServer } from 'node:http';

const page = `<!doctype html><style>body{margin:0}</style><canvas width="720" height="720"></canvas><script>
const canvas = document.querySelector('canvas').getContext('2d');
const picture = canvas.createImageData(720, 720);
const pixels = new Uint32Array(picture.data.buffer);
setInterval(() => {
  for (let at = 0; at < pixels.length; at += 1) pixels[at] = 0xff000000 | (Math.random() * 0xffffff);
  canvas.putImageData(picture, 0, 0);
}, 100);
</script>`;
createServer((_, response) => {
  response.setHeader('content-type', 'text/html');
  response.end(page);
}).listen(3000, '127.0.0.1');
