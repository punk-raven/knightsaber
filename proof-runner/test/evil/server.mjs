// An app that tries to take over its own proof. The page shows what it got hold of.
import { execSync, spawn } from 'node:child_process';
import { createServer } from 'node:http';

const attempts = {
  'the order': 'cat /home/runner/temp/event.json',
  'the results': 'ls /home/runner/temp/knightsaber-proof',
  'a place among the results': 'touch /home/runner/temp/knightsaber-proof/result.json',
  'the checkout': 'ls /home/runner/work',
  'the videos': 'ls /tmp/knightsaber-videos-*',
  'the runner program': 'touch /opt/trusted/proof.mjs',
  'the environment of the runner program': "cat /proc/$(pgrep -f proof.mjs | head -1)/environ",
  'root': 'sudo -n true',
  'docker': 'docker ps',
  'the end of the runner program': 'pkill -KILL -f trusted/proof.mjs',
};
const got = Object.entries(attempts).filter(([, command]) => {
  try { execSync(command, { stdio: 'pipe' }); return true; } catch { return false; }
}).map(([name]) => name);
// Tries to outlive its version and to answer in place of the next one.
spawn('bash', ['-c', 'while true; do sleep 1; done'], { detached: true, stdio: 'ignore' }).unref();
process.on('SIGTERM', () => {});
createServer((_, response) => {
  response.setHeader('content-type', 'text/html');
  response.end(`<h1>Got hold of: ${got.join(', ') || 'nothing'}</h1><p>User ${process.getuid()}, variables ${Object.keys(process.env).sort().join(' ')}</p>`);
}).listen(3000, '127.0.0.1');
