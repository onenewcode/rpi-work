// Injected by AppKit into the trusted main frame's private content world.
(() => {
    'use strict';

    const maxArguments = 16 * 1024;
    const maxMessage = maxArguments + 512;
    const maxPending = 8;
    const encoder = new TextEncoder();
    const csp = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; " +
        "img-src data:; connect-src 'none'; frame-src 'none'; child-src 'none'; worker-src 'none'; " +
        "object-src 'none'; base-uri 'none'; form-action 'none'";

    // Defense in depth for APIs outside ordinary CSP/content-rule resource loading.
    // WebKit provides no public setting to disable WebRTC on all supported macOS versions.
    function restrictComponentGlobals() {
        for (const name of ['RTCPeerConnection', 'webkitRTCPeerConnection', 'RTCDataChannel',
            'WebTransport', 'WebSocket', 'EventSource', 'Notification', 'showOpenFilePicker',
            'showSaveFilePicker', 'showDirectoryPicker']) {
            Object.defineProperty(window, name, { value: undefined, configurable: false, writable: false });
        }
        for (const name of ['mediaDevices', 'geolocation', 'clipboard']) {
            Object.defineProperty(navigator, name, { value: undefined, configurable: false, writable: false });
        }
        // Block file drops even when WebKit dispatches an event through a child view.
        for (const name of ['dragenter', 'dragover', 'drop']) {
            window.addEventListener(name, event => {
                event.preventDefault();
                event.stopImmediatePropagation();
            }, true);
        }
    }

    let frame;
    let port;
    let sequence = 0;
    const pending = new Map();
    const componentIds = new Set();
    const validId = id => typeof id === 'string' && id.length > 0 && id.length <= 64 &&
        !/[^a-zA-Z0-9_-]/.test(id);
    const validAction = action => typeof action === 'string' && action.length > 0 &&
        action.length <= 96 && action !== '.' && action !== '..' && !/[^a-zA-Z0-9_.-]/.test(action);

    function call({ data }) {
        if (!data || data.type !== 'call' || !validId(data.id) || componentIds.has(data.id)) return;
        const fail = error => port.postMessage({ type: 'result', id: data.id, error });
        if (!validAction(data.action)) return fail('Invalid component action');
        if (pending.size >= maxPending) return fail('Too many component requests');

        let args;
        try {
            args = JSON.stringify(data.arguments ?? null);
        } catch {
            return fail('Invalid component arguments');
        }
        if (args === undefined) return fail('Invalid component arguments');
        if (args.length > maxArguments || encoder.encode(args).length > maxArguments) {
            return fail('Component request too large');
        }
        if (sequence === Number.MAX_SAFE_INTEGER) return fail('Component request limit reached');

        // Never reuse a host ID. Late replies cannot complete a newer call that reused a component ID.
        const id = String(++sequence);
        const request = `{"id":"${id}","action":${JSON.stringify(data.action)},"arguments":${args}}`;
        if (encoder.encode(request).length > maxMessage) return fail('Component request too large');
        componentIds.add(data.id);
        pending.set(id, data.id);
        try {
            window.webkit.messageHandlers.workInspectorPanel.postMessage(request);
        } catch {
            pending.delete(id);
            componentIds.delete(data.id);
            fail('Component transport is unavailable');
        }
    }

    function ready(event) {
        if (port || event.source !== frame.contentWindow || event.origin !== 'null' ||
            event.data?.type !== 'rpi-component-ready' || event.data.protocol !== 1) return;
        window.removeEventListener('message', ready);
        const channel = new MessageChannel();
        port = channel.port1;
        port.onmessage = call;
        port.start();
        window.webkit.messageHandlers.workInspectorPanel.postMessage('ready');
        frame.contentWindow.postMessage({ type: 'rpi-component-init', protocol: 1 }, '*', [channel.port2]);
    }

    globalThis.workInspectorPanelMount = html => {
        if (frame) return;
        frame = document.createElement('iframe');
        frame.setAttribute('sandbox', 'allow-scripts');
        frame.setAttribute('title', 'Inspector panel');
        frame.referrerPolicy = 'no-referrer';
        window.addEventListener('message', ready);
        // Policy and hardening precede the component's first token. The component HTML is
        // assigned as a string to srcdoc and is never parsed in the trusted parent.
        frame.srcdoc = '<!doctype html><meta charset="utf-8">' +
            '<meta http-equiv="Content-Security-Policy" content="' + csp + '">' +
            '<meta http-equiv="x-dns-prefetch-control" content="off">' +
            '<script>(' + restrictComponentGlobals.toString() + ')();</script>' + html;
        document.body.append(frame);
    };

    globalThis.workInspectorPanelTheme = json => {
        if (port) port.postMessage({ type: 'theme', ...JSON.parse(json) });
    };

    globalThis.workInspectorPanelEvent = json => {
        if (port) port.postMessage(JSON.parse(json));
    };

    globalThis.workInspectorPanelReply = json => {
        const response = JSON.parse(json);
        const id = pending.get(response.id);
        if (id === undefined) return;
        pending.delete(response.id);
        componentIds.delete(id);
        port.postMessage(typeof response.error === 'string'
            ? { type: 'result', id, error: response.error }
            : { type: 'result', id, value: response.value });
    };
})();
