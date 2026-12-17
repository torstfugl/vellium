// SPDX-License-Identifier: MIT
export function percentile(values, p) {
  const v = values.filter(Number.isFinite).sort((a, b) => a - b);
  if (!v.length) return null;
  return v[Math.max(0, Math.ceil((p / 100) * v.length) - 1)];
}

export function describe(values) {
  const v = values.filter(Number.isFinite);
  return { n: v.length, median: percentile(v, 50), p95: percentile(v, 95), min: v.length ? Math.min(...v) : null, max: v.length ? Math.max(...v) : null };
}

/** Hosts interleaved in blocks of ABBA then BAAB so drift in machine load lands on both evenly. */
export function order(hosts, runsPerHost) {
  if (hosts.length === 1) return Array(runsPerHost).fill(hosts[0]);
  const [a, b] = hosts;
  const seq = [];
  for (let block = 0; seq.length < runsPerHost * 2; block++) seq.push(...(block % 2 === 0 ? [a, b, b, a] : [b, a, a, b]));
  return seq.slice(0, runsPerHost * 2);
}
