const get = id => document.getElementById(id);
const node = get('node');
const query = get('query');
const status = get('status');
const labels = JSON.parse(globalThis.workPluginAssets.labels);
const rows = get('rows');
const result = get('result');
const coverage = get('coverage');
const pending = new Map();
const integers = Intl.NumberFormat();
let port;
let sequence = 0;

function dateField(date) {
  return [date.getFullYear(), date.getMonth() + 1, date.getDate()]
    .map(value => String(value).padStart(2, '0')).join('-');
}

const today = new Date();
const week = new Date(today);
week.setDate(week.getDate() - 6);
get('from').value = dateField(week);
get('through').value = dateField(today);

function call(action, args) {
  const id = String(++sequence);
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    port.postMessage({ type: 'call', id, action, arguments: args });
  });
}

function theme(data) {
  if (data.mode !== 'light' && data.mode !== 'dark') return;
  document.documentElement.style.colorScheme = data.mode;
  for (const name of ['--bg', '--card', '--fg', '--muted', '--line', '--accent']) {
    const value = data.values?.[name];
    if (typeof value === 'string' && /^#[0-9a-f]{8}$/i.test(value)) {
      document.documentElement.style.setProperty(name, value);
    }
  }
}

async function connect(event) {
  if (event.source !== parent || event.data?.type !== 'rpi-component-init' ||
      event.data.protocol !== 1 || event.ports.length !== 1) return;
  window.removeEventListener('message', connect);
  port = event.ports[0];
  port.onmessage = ({ data }) => {
    if (data?.type === 'theme') return theme(data);
    if (data?.type !== 'result') return;
    const request = pending.get(data.id);
    if (!request) return;
    pending.delete(data.id);
    if (typeof data.error === 'string') request.reject(new Error(data.error));
    else request.resolve(data.value);
  };
  try {
    const nodes = await call('list-nodes', {});
    for (const item of nodes) {
      const option = document.createElement('option');
      option.value = item.id;
      option.textContent = item.name;
      node.append(option);
    }
    node.disabled = nodes.length < 2;
    query.disabled = nodes.length === 0;
    if (!nodes.length) status.textContent = 'Connect to a WorkrPi node to query usage.';
    else await runQuery();
  } catch (error) {
    status.textContent = error.message;
  }
}

function field(value, format = value => integers.format(value)) {
  return Number.isFinite(value) ? format(value) : '—';
}

function show(report) {
  const body = document.createDocumentFragment();
  for (const row of report.sessions) {
    const line = document.createElement('tr');
    const model = [row.provider, row.model].filter(Boolean).join(' / ') || '—';
    const values = [row.sessionId, model, field(row.requests), field(row.input),
      field(row.output), field(row.cacheRead), field(row.cacheWrite), field(row.totalTokens),
      field(row.cost, String)];
    values.forEach((value, index) => {
      const cell = document.createElement('td');
      cell.textContent = value;
      if (index === 0) cell.className = 'session';
      if (index >= 2) cell.className = 'number';
      line.append(cell);
    });
    body.append(line);
  }
  rows.replaceChildren(body);
  result.hidden = report.sessions.length === 0;
  coverage.hidden = result.hidden;
  const count = new Set(report.sessions.map(row => row.sessionId)).size;
  const notice = [count ? `${integers.format(count)} ${count === 1 ? 'session' : 'sessions'} with usage in this range.` :
    labels.empty];
  if (report.incompleteSessions) notice.push(`${integers.format(report.incompleteSessions)} catalogued sessions have incomplete history.`);
  if (report.skippedRecords) notice.push(`${integers.format(report.skippedRecords)} records were skipped.`);
  if (report.truncated) notice.push('The query reached its limit. Results cover part of the requested history.');
  status.textContent = notice.join(' ');
}

async function runQuery() {
  if (!port || !node.value) return;
  const start = new Date(`${get('from').value}T00:00:00`);
  const end = new Date(`${get('through').value}T00:00:00`);
  end.setDate(end.getDate() + 1);
  if (!(start.valueOf() >= 0 && start < end)) {
    status.textContent = 'Choose an end date on or after the start date.';
    return;
  }
  query.disabled = true;
  result.hidden = coverage.hidden = true;
  status.textContent = 'Reading recorded usage…';
  try {
    show(await call('query-usage', { nodeId: node.value, startMs: +start, endMs: +end }));
  } catch (error) {
    status.textContent = error.message;
  } finally {
    query.disabled = false;
  }
}

get('filters').addEventListener('submit', event => {
  event.preventDefault();
  if (!query.disabled) void runQuery();
});
window.addEventListener('message', connect);
parent.postMessage({ type: 'rpi-component-ready', protocol: 1 }, '*');
