// SPDX-License-Identifier: MIT
// Talks to a running Mnemo backend the way its own page does: loopback port plus the per-launch token.
import { execFileSync } from 'node:child_process';
import { win } from './native.mjs';

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function listeningPorts(pids) {
  const out = execFileSync('netstat', ['-ano', '-p', 'tcp'], { encoding: 'utf8' });
  const ports = [];
  for (const line of out.split('\n')) {
    const m = line.trim().match(/^TCP\s+127\.0\.0\.1:(\d+)\s+\S+\s+LISTENING\s+(\d+)$/);
    if (m && pids.has(Number(m[2]))) ports.push(Number(m[1]));
  }
  return ports;
}

export async function connect(rootPid, timeoutMs = 60000) {
  const end = Date.now() + timeoutMs;
  while (Date.now() < end) {
    const pids = new Set((await win('tree', { root: rootPid })).map((p) => p.pid));
    for (const port of listeningPorts(pids)) {
      try {
        const html = await (await fetch(`http://127.0.0.1:${port}/`)).text();
        const token = html.match(/__MNEMO_TOKEN__\s*=\s*"([0-9a-f]+)"/)?.[1];
        if (token) return client(`http://127.0.0.1:${port}`, token);
      } catch { /* not the web port */ }
    }
    await sleep(500);
  }
  throw new Error('no Mnemo backend answered');
}

function client(base, token) {
  const call = async (method, path, body, allowed = [200, 204]) => {
    const res = await fetch(base + path, {
      method,
      headers: { Authorization: `Bearer ${token}`, ...(body === undefined ? {} : { 'Content-Type': 'application/json' }) },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const text = await res.text();
    if (!allowed.includes(res.status)) throw new Error(`${method} ${path} -> ${res.status} ${text.slice(0, 300)}`);
    return text ? JSON.parse(text) : null;
  };
  return { base, get: (p) => call('GET', p), post: (p, b) => call('POST', p, b ?? {}), put: (p, b) => call('PUT', p, b) };
}
