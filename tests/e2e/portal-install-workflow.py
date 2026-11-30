"""Opt-in REAL portal -> prebuilt -> native install -> loaded extension -> tool call.
Requires WORK_PORTAL_HOST and WORK_PORTAL_NATIVE_BIN absolute paths. Never uses
normal agent/project roots, real model credentials, or a catalog shell command.
Evidence lives in WORK_PORTAL_BUILD (default artifacts/portal-acceptance).
"""
import hashlib
import http.cookiejar
import http.server
import json
import os
import pathlib
import subprocess
import threading
import time
import urllib.error
import urllib.request

HOST = pathlib.Path(os.environ['WORK_PORTAL_HOST']).resolve(strict=True)
BIN = pathlib.Path(os.environ['WORK_PORTAL_NATIVE_BIN']).resolve(strict=True)
BUILD = pathlib.Path(os.environ.get('WORK_PORTAL_BUILD', 'artifacts/portal-acceptance')).resolve()
ROOT = BUILD / ('run-' + str(time.time_ns()))
ROOT.mkdir(parents=True)
requests, checks = [], []
failure = None

class Model(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        requests.append(req)
        tools = [t['function']['name'] for t in req.get('tools', [])]
        results = [m for m in req['messages'] if m['role'] == 'tool']
        if not results:
            assert 'todo' in tools, tools
            delta = {'tool_calls': [{'index': 0, 'id': 'portal-todo-add', 'type': 'function',
                'function': {'name': 'todo', 'arguments': json.dumps({'action': 'add', 'text': 'PORTAL_REAL_EXTENSION_PROOF'})}}]}
            reason = 'tool_calls'
        elif len(results) == 1:
            delta = {'tool_calls': [{'index': 0, 'id': 'portal-todo-list', 'type': 'function',
                'function': {'name': 'todo', 'arguments': json.dumps({'action': 'list', 'includeDone': True})}}]}
            reason = 'tool_calls'
        else:
            delta, reason = {'content': 'PORTAL_EXTENSION_TOOL_EXECUTED'}, 'stop'
        frame = {'id': 'portal-fixture', 'object': 'chat.completion.chunk',
                 'choices': [{'index': 0, 'delta': delta, 'finish_reason': reason}]}
        body = ('data: ' + json.dumps(frame) + '\n\ndata: [DONE]\n\n').encode()
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

provider = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Model)
threading.Thread(target=provider.serve_forever, daemon=True).start()
agent = ROOT / 'agent'
agent.mkdir()
(agent / 'models.json').write_text(json.dumps({'providers': {'fixture': {
    'api': 'openai-completions', 'apiKey': 'loopback-only',
    'baseUrl': f'http://127.0.0.1:{provider.server_port}/v1',
    'models': [{'id': 'test', 'contextWindow': 131072, 'maxTokens': 512}]}}}), encoding='utf-8')
(agent / 'settings.json').write_text(json.dumps({'defaultProvider': 'fixture', 'defaultModel': 'test',
    'retry': {'enabled': False}}), encoding='utf-8')
env = os.environ.copy()
for key in list(env):
    if key.endswith(('API_KEY', 'AUTH_TOKEN')) or key in ['ANTHROPIC_BASE_URL', 'HTTP_PROXY', 'HTTPS_PROXY', 'ALL_PROXY']:
        env.pop(key, None)
env.update(WORK_PORTAL_TEST_ROOT=str(ROOT), WORK_PORTAL_NATIVE_BIN=str(BIN),
           WORK_PORTAL_NATIVE_SHA256=hashlib.sha256(BIN.read_bytes()).hexdigest(),
           RPI_CODING_AGENT_DIR=str(agent), NO_PROXY='127.0.0.1,localhost')
# Reuse the trusted host's network configuration (including OS proxy settings),
# not a catalog-provided endpoint. Never print or persist proxy credentials.
for scheme, value in urllib.request.getproxies().items():
    if scheme in ('http', 'https', 'all'):
        env[scheme.upper() + '_PROXY'] = value
log = (ROOT / 'host.log').open('w', encoding='utf-8')
p = subprocess.Popen([str(HOST)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=log,
                     text=True, encoding='utf-8', env=env)
jar = http.cookiejar.CookieJar()
opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(jar), urllib.request.ProxyHandler({}))

def passed(label):
    checks.append(label)
    print('PASS', label, flush=True)

def api(path, body=None, expected=200, anonymous=False):
    req = urllib.request.Request(base + '/api/v1/' + path,
        data=None if body is None else json.dumps(body).encode(),
        headers={'Content-Type': 'application/json', 'x-rpi-web': '1'})
    client = urllib.request.build_opener(urllib.request.ProxyHandler({})) if anonymous else opener
    try:
        with client.open(req, timeout=180) as response:
            code, value = response.status, json.load(response)
    except urllib.error.HTTPError as error:
        code, value = error.code, json.load(error)
    assert code == expected, (path, code, value)
    return value

try:
    info = json.loads(p.stdout.readline())
    base, project = info['url'], info['projectId']
    prefix = f'projects/{project}'
    api('portal/packages', expected=401, anonymous=True)
    api(prefix + '/portal/install', {}, expected=401, anonymous=True)
    api('auth', {'password': 'portal-loopback-only'})
    api('portal/packages?perPage=101', expected=400)
    api('portal/packages?type=extension&category=workflow&q=mcp&sort=name&lang=zh&perPage=24')
    catalog = api('portal/packages?type=extension&q=rpi-todo&perPage=24')
    package = next(item for item in catalog['items'] if item['name'] == 'rpi-todo')
    passed('authenticated real portal listing, filters, pagination and admission')
    install = {'name': package['name'], 'version': package['version'], 'repository': package['repository'],
               'scope': 'project', 'trusted': False}
    api(prefix + '/portal/install', install, expected=400)
    api(prefix + '/portal/install', {**install, 'trusted': True, 'repository': 'https://evil.invalid/x/y'}, expected=400)
    api(prefix + '/portal/install', {**install, 'trusted': True, 'version': '9999.0.0'}, expected=400)
    passed('rejects missing trust, arbitrary repository and changed version before native install')
    idle_session = api('sessions', {'projectId': project})['sessionId']
    api(f'sessions/{idle_session}/configuration')
    receipt = api(prefix + '/portal/install', {**install, 'trusted': True})
    (ROOT / 'install-receipt.json').write_text(json.dumps(receipt, indent=2), encoding='utf-8')
    assert receipt['native']['success'] is True, receipt
    assert idle_session in receipt['native']['observation']['releasedSessions'], receipt
    passed('online install retries after releasing the idle host')
    resources = api(prefix + '/native-resources')['resources']
    extension = next(r for r in resources if r['kind'] == 'extension' and r['name'] == 'rpi-todo'
                     and r['scope'] == 'project' and r['facts']['installed'] is True)
    assert extension['facts']['version'] == package['version'], extension
    assert not (agent / 'extensions').exists(), 'staging leaked into global agent extensions'
    passed('real exact-version prebuilt download, verified native project installation and catalog readback')
    session = api(prefix + '/resource-sessions', {'developer': False, 'selection': None})['sessionId']
    state = api(f'sessions/{session}/resources')
    desired = state['configuration']['desired']
    selection = {'mainPackage': desired['mainPackage']['reference'],
        'packageInstructions': desired['packageInstructions'], 'skills': [r['reference'] for r in desired['skills']],
        'extensions': [extension['reference']], 'tools': {'mode': 'only', 'names': ['todo']},
        'supplementaryInstructions': ''}
    applied = api(f'sessions/{session}/resources', {'expectedRevision': state['configuration']['revision'],
        'operationId': 'portal-e2e-apply', 'target': selection})
    (ROOT / 'apply.json').write_text(json.dumps(applied, indent=2), encoding='utf-8')
    state = api(f'sessions/{session}/resources')
    (ROOT / 'loaded-state.json').write_text(json.dumps(state, indent=2), encoding='utf-8')
    assert state['readiness'] == 'verified' and state['executable'] is True, state
    assert 'rpi-todo' in json.dumps(state['actual']), state['actual']
    assert state['actual'].get('loadedExtensions'), state['actual']
    passed('native exact apply confirms executable session and actual loaded extension')
    api(f'sessions/{session}/commands', {'type': 'prompt', 'message': 'PORTAL_END_TO_END_TOOL_TEST'})
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline:
        snapshot = api(f'sessions/{session}/snapshot')
        if (len(requests) >= 3 and snapshot.get('status') == 'ready'
                and snapshot.get('latestSettlement', {}).get('outcome') == 'completed'
                and 'PORTAL_EXTENSION_TOOL_EXECUTED' in json.dumps(snapshot)):
            break
        time.sleep(0.2)
    else:
        raise AssertionError(('tool run did not finish', len(requests), snapshot))
    (ROOT / 'snapshot.json').write_text(json.dumps(snapshot, indent=2), encoding='utf-8')
    (ROOT / 'model-requests.json').write_text(json.dumps(requests, indent=2), encoding='utf-8')
    tool_results = [m for m in requests[-1]['messages'] if m['role'] == 'tool']
    assert len(tool_results) == 2, tool_results
    assert all('PORTAL_REAL_EXTENSION_PROOF' in json.dumps(result) for result in tool_results), tool_results
    assert not any('error' in str(result.get('content', '')).lower() for result in tool_results), tool_results
    passed('model receives todo schema; REAL extension executes add/list and returns persisted task')
    final = api(f'sessions/{session}/resources')
    assert final['readiness'] == 'verified' and final['executable'] is True, final
    passed('session remains executable after extension tool roundtrip; native settlement is Completed')
    assert api(f'sessions/{idle_session}/open', {})['sessionId'] == idle_session
    passed('the released session reopens with the same ID')
    browser_script = os.environ.get('WORK_PORTAL_BROWSER_SCRIPT')
    if browser_script:
        context = ROOT / 'browser-context.json'
        context.write_text(json.dumps({'url': base, 'projectId': project, 'sessionId': session, 'output': str(ROOT / 'browser')}), encoding='utf-8')
        subprocess.run(['node', str(pathlib.Path(browser_script).resolve(strict=True))],
                       env={**os.environ, 'WORK_PORTAL_BROWSER_CONTEXT': str(context)}, check=True, timeout=180)
        passed('formal WASM browser: real catalog filtering, explicit trust dialog and responsive layout')
except Exception as error:
    failure = repr(error)
    print('FAIL', failure, flush=True)
    raise
finally:
    provider.shutdown()
    if p.poll() is None:
        p.stdin.write('\n')
        p.stdin.flush()
        try:
            p.wait(timeout=20)
        except subprocess.TimeoutExpired:
            p.terminate()
            p.wait(timeout=10)
    log.close()
    (ROOT / 'report.json').write_text(json.dumps({'passed': checks, 'failure': failure,
        'nativeSha256': hashlib.sha256(BIN.read_bytes()).hexdigest(), 'modelRequests': len(requests)}, indent=2), encoding='utf-8')
    print('Evidence:', ROOT, flush=True)
