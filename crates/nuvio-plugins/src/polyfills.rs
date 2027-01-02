pub const POLYFILL_VERSION: &str = "nuvio-air-polyfill-v1";

pub const CALL_JS: &str = r#"
(async function() {
    try {
        var getStreams = (typeof module !== 'undefined' && module.exports && module.exports.getStreams) || globalThis.getStreams;
        if (typeof getStreams !== 'function') {
            console.error("getStreams function not found on module.exports or globalThis");
            __capture_result(JSON.stringify([]));
            return;
        }
        var args = JSON.parse(__get_call_args());
        var season = args.season == null ? undefined : args.season;
        var episode = args.episode == null ? undefined : args.episode;
        var result = await getStreams(args.tmdbId, args.mediaType, season, episode);
        __capture_result(JSON.stringify(result || []));
    } catch (e) {
        var msg = e && e.message ? String(e.message) : String(e);
        if (e && e.name === 'InternalError' && /out of memory|interrupted/i.test(msg)) {
            __capture_fatal(msg);
            throw e;
        }
        if (/interrupted/i.test(msg)) {
            __capture_fatal(msg);
            throw e;
        }
        console.error("getStreams error:", msg, e && e.stack ? e.stack : "");
        __capture_result(JSON.stringify([]));
    }
})();
"#;

pub const SETTINGS_CALL_JS: &str = r#"
(async function() {
    try {
        var onSettings = (typeof module !== 'undefined' && module.exports && module.exports.onSettings) || globalThis.onSettings;
        if (typeof onSettings === 'function') {
            var layout = await onSettings();
            __capture_result(JSON.stringify(layout || []));
        } else {
            __capture_result("[]");
        }
    } catch (e) {
        var msg = e && e.message ? String(e.message) : String(e);
        if (e && e.name === 'InternalError' && /out of memory|interrupted/i.test(msg)) {
            __capture_fatal(msg);
            throw e;
        }
        console.error("onSettings error:", msg);
        __capture_result("[]");
    }
})();
"#;

pub const POLYFILL_JS: &str = r#"
globalThis.SCRAPER_ID = __get_scraper_id();
globalThis.SCRAPER_SETTINGS = JSON.parse(__get_scraper_settings());
var __nuvio_tmdb_key = __get_tmdb_api_key();
if (typeof __nuvio_tmdb_key === 'string' && __nuvio_tmdb_key.length > 0) {
    globalThis.TMDB_API_KEY = __nuvio_tmdb_key;
}
if (typeof globalThis.global === 'undefined') globalThis.global = globalThis;
if (typeof globalThis.window === 'undefined') globalThis.window = globalThis;
if (typeof globalThis.self === 'undefined') globalThis.self = globalThis;

// --- Timers (bounded 0..60_000ms) ---
var __plugin_timer_id = 0;
var __plugin_timers = Object.create(null);
function __plugin_delay_value(value, interval) {
    var duration = Number(value);
    if (!isFinite(duration) || duration < 0) duration = 0;
    duration = Math.min(Math.floor(duration), 60000);
    return interval && duration < 1 ? 1 : duration;
}
function __plugin_report_timer_error(error) {
    try { console.error('[PluginRuntime] Timer callback failed:', error); } catch (e) {}
}
if (typeof globalThis.setTimeout === 'undefined') {
    globalThis.setTimeout = function(callback, delay) {
        if (typeof callback !== 'function') throw new TypeError('Timer callback must be a function');
        var id = ++__plugin_timer_id;
        var args = Array.prototype.slice.call(arguments, 2);
        __plugin_timers[id] = true;
        __plugin_sleep(__plugin_delay_value(delay, false)).then(function() {
            if (!__plugin_timers[id]) return;
            delete __plugin_timers[id];
            try { callback.apply(globalThis, args); } catch (error) { __plugin_report_timer_error(error); }
        }, function(error) {
            delete __plugin_timers[id];
            __plugin_report_timer_error(error);
        });
        return id;
    };
}
if (typeof globalThis.clearTimeout === 'undefined') {
    globalThis.clearTimeout = function(id) { delete __plugin_timers[id]; };
}
if (typeof globalThis.setInterval === 'undefined') {
    globalThis.setInterval = function(callback, delay) {
        if (typeof callback !== 'function') throw new TypeError('Timer callback must be a function');
        var id = ++__plugin_timer_id;
        var duration = __plugin_delay_value(delay, true);
        var args = Array.prototype.slice.call(arguments, 2);
        __plugin_timers[id] = true;
        function tick() {
            __plugin_sleep(duration).then(function() {
                if (!__plugin_timers[id]) return;
                try { callback.apply(globalThis, args); } catch (error) { __plugin_report_timer_error(error); }
                if (__plugin_timers[id]) tick();
            }, function(error) {
                delete __plugin_timers[id];
                __plugin_report_timer_error(error);
            });
        }
        tick();
        return id;
    };
}
if (typeof globalThis.clearInterval === 'undefined') {
    globalThis.clearInterval = function(id) { delete __plugin_timers[id]; };
}

// --- DOMException polyfill ---
if (typeof globalThis.DOMException === 'undefined') {
    var __DOM_EXCEPTION_CODES = {
        NotSupportedError: 9,
        InvalidAccessError: 15,
        TypeMismatchError: 17,
        AbortError: 20,
        QuotaExceededError: 22,
        TimeoutError: 23
    };
    class DOMException extends Error {
        constructor(message, name) {
            super(message == null ? '' : String(message));
            this.name = name == null ? 'Error' : String(name);
            this.code = __DOM_EXCEPTION_CODES[this.name] || 0;
        }
    }
    DOMException.NOT_SUPPORTED_ERR = 9;
    DOMException.INVALID_ACCESS_ERR = 15;
    DOMException.TYPE_MISMATCH_ERR = 17;
    DOMException.ABORT_ERR = 20;
    DOMException.QUOTA_EXCEEDED_ERR = 22;
    DOMException.TIMEOUT_ERR = 23;
    globalThis.DOMException = DOMException;
}

// --- AbortController / AbortSignal (wired to Rust CancellationToken, P1-18) ---
function __make_abort_error(reason) {
    if (reason instanceof Error) return reason;
    var err = new Error(reason !== undefined ? String(reason) : 'The operation was aborted.');
    err.name = 'AbortError';
    return err;
}
if (typeof AbortSignal === 'undefined') {
    var AbortSignal = function() {
        this.aborted = false;
        this.reason = undefined;
        this.onabort = null;
        this._listeners = [];
    };
    AbortSignal.prototype.addEventListener = function(type, listener, options) {
        if (type !== 'abort' || typeof listener !== 'function') return;
        if (options && options.once) {
            var selfSig = this;
            var wrapped = function(ev) {
                selfSig.removeEventListener('abort', wrapped);
                listener.call(selfSig, ev);
            };
            this._listeners.push(wrapped);
            return;
        }
        this._listeners.push(listener);
    };
    AbortSignal.prototype.removeEventListener = function(type, listener) {
        if (type !== 'abort') return;
        this._listeners = this._listeners.filter(function(l) { return l !== listener; });
    };
    AbortSignal.prototype.dispatchEvent = function(event) {
        if (!event || event.type !== 'abort') return true;
        if (typeof this.onabort === 'function') {
            try { this.onabort.call(this, event); } catch (e) {}
        }
        var snapshot = this._listeners.slice();
        for (var i = 0; i < snapshot.length; i++) {
            try { snapshot[i].call(this, event); } catch (e) {}
        }
        return true;
    };
    AbortSignal.prototype.throwIfAborted = function() {
        if (this.aborted) throw __make_abort_error(this.reason);
    };
    AbortSignal.abort = function(reason) {
        var sig = new AbortSignal();
        sig.aborted = true;
        sig.reason = reason !== undefined ? reason : __make_abort_error();
        return sig;
    };
    AbortSignal.timeout = function(ms) {
        var controller = new AbortController();
        var duration = Math.max(0, Math.min(Math.floor(Number(ms) || 0), 60000));
        setTimeout(function() {
            var err = new Error('The operation timed out.');
            err.name = 'TimeoutError';
            controller.abort(err);
        }, duration);
        return controller.signal;
    };
    globalThis.AbortSignal = AbortSignal;
}
if (typeof AbortController === 'undefined') {
    var AbortController = function() {
        this.signal = new AbortSignal();
    };
    AbortController.prototype.abort = function(reason) {
        if (this.signal.aborted) return;
        this.signal.aborted = true;
        this.signal.reason = reason !== undefined ? reason : __make_abort_error();
        this.signal.dispatchEvent({ type: 'abort' });
    };
    globalThis.AbortController = AbortController;
}

// --- Base64 ---
if (typeof atob === 'undefined') {
    globalThis.atob = function(input) {
        var chars = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/=';
        var str = String(input).replace(/[\s]+/g, '').replace(/=+$/, '');
        if (str.length % 4 === 1) throw new Error('InvalidCharacterError');
        var output = '';
        var bc = 0, bs = 0, buffer, idx = 0;
        while ((buffer = str.charAt(idx++))) {
            buffer = chars.indexOf(buffer);
            if (buffer === -1) continue;
            bs = bc % 4 ? bs * 64 + buffer : buffer;
            if (bc++ % 4) output += String.fromCharCode(255 & (bs >> ((-2 * bc) & 6)));
        }
        return output;
    };
}
if (typeof btoa === 'undefined') {
    globalThis.btoa = function(input) {
        var chars = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/=';
        var str = String(input);
        var output = '';
        for (var block, charCode, idx = 0, map = chars;
             str.charAt(idx | 0) || (map = '=', idx % 1);
             output += map.charAt(63 & (block >> (8 - (idx % 1) * 8)))) {
            charCode = str.charCodeAt(idx += 3 / 4);
            if (charCode > 0xFF) throw new Error('InvalidCharacterError');
            block = (block << 8) | charCode;
        }
        return output;
    };
}

// --- TextEncoder / TextDecoder ---
if (typeof TextEncoder === 'undefined') {
    globalThis.TextEncoder = function() {};
    TextEncoder.prototype.encode = function(str) {
        var hex = __crypto_utf8_to_hex(String(str == null ? '' : str));
        var bytes = new Uint8Array(hex.length / 2);
        for (var i = 0; i < hex.length; i += 2) {
            bytes[i / 2] = parseInt(hex.substring(i, i + 2), 16);
        }
        return bytes;
    };
}
if (typeof TextDecoder === 'undefined') {
    globalThis.TextDecoder = function(label) {
        this.encoding = label ? String(label).toLowerCase() : 'utf-8';
    };
    TextDecoder.prototype.decode = function(data) {
        if (!data) return '';
        var bytes;
        if (data instanceof Uint8Array) bytes = data;
        else if (data instanceof ArrayBuffer) bytes = new Uint8Array(data);
        else if (typeof ArrayBuffer !== 'undefined' && ArrayBuffer.isView && ArrayBuffer.isView(data)) {
            bytes = new Uint8Array(data.buffer, data.byteOffset || 0, data.byteLength);
        } else {
            bytes = new Uint8Array(data);
        }
        var hex = '';
        for (var i = 0; i < bytes.length; i++) {
            var h = bytes[i].toString(16);
            hex += h.length < 2 ? '0' + h : h;
        }
        return __crypto_hex_to_utf8(hex);
    };
}

// --- Buffer shim ---
if (typeof globalThis.Buffer === 'undefined') {
    var __Buffer = {
        isBuffer: function(v) { return v instanceof Uint8Array && v.__isBuffer === true; },
        alloc: function(size, fill) {
            var b = new Uint8Array(size);
            if (fill !== undefined) b.fill(typeof fill === 'number' ? fill : 0);
            b.__isBuffer = true;
            return __attach_buffer_methods(b);
        },
        concat: function(list, totalLength) {
            var len = totalLength;
            if (len === undefined) {
                len = 0;
                for (var i = 0; i < list.length; i++) len += list[i].length;
            }
            var out = new Uint8Array(len);
            var offset = 0;
            for (var j = 0; j < list.length; j++) {
                var item = list[j];
                out.set(item.subarray ? item.subarray(0, Math.min(item.length, len - offset)) : item, offset);
                offset += item.length;
                if (offset >= len) break;
            }
            out.__isBuffer = true;
            return __attach_buffer_methods(out);
        },
        from: function(input, encoding) {
            var enc = (encoding || 'utf8').toLowerCase();
            var bytes;
            if (typeof input === 'string') {
                if (enc === 'hex') {
                    bytes = __hexToBytes(input);
                } else if (enc === 'base64' || enc === 'base64url') {
                    var s = input.replace(/-/g, '+').replace(/_/g, '/');
                    while (s.length % 4) s += '=';
                    var bin = atob(s);
                    bytes = new Uint8Array(bin.length);
                    for (var i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
                } else if (enc === 'latin1' || enc === 'binary') {
                    bytes = new Uint8Array(input.length);
                    for (var k = 0; k < input.length; k++) bytes[k] = input.charCodeAt(k) & 0xff;
                } else {
                    bytes = new TextEncoder().encode(input);
                }
            } else if (input instanceof ArrayBuffer) {
                bytes = new Uint8Array(input.slice(0));
            } else if (ArrayBuffer.isView && ArrayBuffer.isView(input)) {
                bytes = new Uint8Array(input.buffer, input.byteOffset, input.byteLength).slice();
            } else if (Array.isArray(input)) {
                bytes = new Uint8Array(input);
            } else {
                bytes = new Uint8Array(0);
            }
            bytes.__isBuffer = true;
            return __attach_buffer_methods(bytes);
        }
    };
    function __attach_buffer_methods(b) {
        b.toString = function(encoding) {
            var enc = (encoding || 'utf8').toLowerCase();
            if (enc === 'hex') return __bytesToHex(b);
            if (enc === 'base64') return __fetch_bytes_to_base64(b);
            if (enc === 'base64url') return __fetch_bytes_to_base64(b).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/g, '');
            if (enc === 'latin1' || enc === 'binary') {
                var s = '';
                for (var i = 0; i < b.length; i++) s += String.fromCharCode(b[i]);
                return s;
            }
            return new TextDecoder('utf-8').decode(b);
        };
        return b;
    }
    globalThis.Buffer = __Buffer;
}

// --- Multi-value URLSearchParams & URL (P1-18) ---
function __decode_form_component(s) {
    return decodeURIComponent(String(s).replace(/\+/g, ' '));
}
function __encode_form_component(s) {
    return encodeURIComponent(String(s)).replace(/%20/g, '+');
}
var URLSearchParams = function(init) {
    this._entries = [];
    var selfParams = this;
    if (!init) return;
    if (init instanceof URLSearchParams || Array.isArray(init._entries)) {
        for (var i = 0; i < init._entries.length; i++) {
            selfParams._entries.push([String(init._entries[i][0]), String(init._entries[i][1])]);
        }
    } else if (Array.isArray(init)) {
        for (var j = 0; j < init.length; j++) {
            var pair = init[j];
            if (pair && pair.length >= 2) {
                selfParams._entries.push([String(pair[0]), String(pair[1])]);
            }
        }
    } else if (typeof init === 'object') {
        Object.keys(init).forEach(function(key) {
            selfParams._entries.push([String(key), String(init[key])]);
        });
    } else if (typeof init === 'string') {
        var qs = init.charAt(0) === '?' ? init.slice(1) : init;
        if (!qs) return;
        qs.split('&').forEach(function(part) {
            if (!part) return;
            var eq = part.indexOf('=');
            var k = eq >= 0 ? part.slice(0, eq) : part;
            var v = eq >= 0 ? part.slice(eq + 1) : '';
            selfParams._entries.push([__decode_form_component(k), __decode_form_component(v)]);
        });
    }
};
URLSearchParams.prototype.append = function(key, value) {
    this._entries.push([String(key), String(value)]);
};
URLSearchParams.prototype.set = function(key, value) {
    var k = String(key);
    var v = String(value);
    var found = false;
    var next = [];
    for (var i = 0; i < this._entries.length; i++) {
        if (this._entries[i][0] === k) {
            if (!found) {
                next.push([k, v]);
                found = true;
            }
        } else {
            next.push(this._entries[i]);
        }
    }
    if (!found) next.push([k, v]);
    this._entries = next;
};
URLSearchParams.prototype.get = function(key) {
    var k = String(key);
    for (var i = 0; i < this._entries.length; i++) {
        if (this._entries[i][0] === k) return this._entries[i][1];
    }
    return null;
};
URLSearchParams.prototype.getAll = function(key) {
    var k = String(key);
    var out = [];
    for (var i = 0; i < this._entries.length; i++) {
        if (this._entries[i][0] === k) out.push(this._entries[i][1]);
    }
    return out;
};
URLSearchParams.prototype.has = function(key, value) {
    var k = String(key);
    var checkVal = value !== undefined;
    var v = checkVal ? String(value) : '';
    for (var i = 0; i < this._entries.length; i++) {
        if (this._entries[i][0] === k && (!checkVal || this._entries[i][1] === v)) return true;
    }
    return false;
};
URLSearchParams.prototype.delete = function(key, value) {
    var k = String(key);
    var checkVal = value !== undefined;
    var v = checkVal ? String(value) : '';
    this._entries = this._entries.filter(function(pair) {
        return !(pair[0] === k && (!checkVal || pair[1] === v));
    });
};
URLSearchParams.prototype.keys = function() {
    return this._entries.map(function(pair) { return pair[0]; });
};
URLSearchParams.prototype.values = function() {
    return this._entries.map(function(pair) { return pair[1]; });
};
URLSearchParams.prototype.entries = function() {
    return this._entries.map(function(pair) { return [pair[0], pair[1]]; });
};
URLSearchParams.prototype.forEach = function(callback, thisArg) {
    for (var i = 0; i < this._entries.length; i++) {
        callback.call(thisArg, this._entries[i][1], this._entries[i][0], this);
    }
};
URLSearchParams.prototype.sort = function() {
    var indexed = this._entries.map(function(pair, idx) { return { pair: pair, idx: idx }; });
    indexed.sort(function(a, b) {
        if (a.pair[0] < b.pair[0]) return -1;
        if (a.pair[0] > b.pair[0]) return 1;
        return a.idx - b.idx;
    });
    this._entries = indexed.map(function(x) { return x.pair; });
};
URLSearchParams.prototype.toString = function() {
    return this._entries.map(function(pair) {
        return __encode_form_component(pair[0]) + '=' + __encode_form_component(pair[1]);
    }).join('&');
};
globalThis.URLSearchParams = URLSearchParams;

var URL = function(urlString, base) {
    var baseStr = base !== undefined ? (typeof base === 'string' ? base : base.href) : undefined;
    var parsed = __parse_url(String(urlString), baseStr);
    var data = JSON.parse(parsed);
    if (!data.ok) throw new TypeError('Invalid URL: ' + urlString);
    this.href = data.href;
    this.protocol = data.protocol;
    this.host = data.host;
    this.hostname = data.hostname;
    this.port = data.port;
    this.pathname = data.pathname;
    this.search = data.search;
    this.hash = data.hash;
    this.origin = data.origin;
    this.searchParams = new URLSearchParams(data.search || '');
};
URL.prototype.toString = function() { return this.href; };
globalThis.URL = URL;

// --- fetch() with raw ArrayBuffer bodyBytes (P0-04) & AbortSignal cancellation (P1-18) ---
function __normalize_fetch_headers(headers) {
    var out = {};
    if (!headers) return out;
    if (typeof headers.forEach === 'function') {
        headers.forEach(function(value, key) { out[key] = String(value); });
        return out;
    }
    if (Array.isArray(headers)) {
        headers.forEach(function(pair) {
            if (pair && pair.length >= 2) out[pair[0]] = String(pair[1]);
        });
        return out;
    }
    Object.keys(headers).forEach(function(key) { out[key] = String(headers[key]); });
    return out;
}
function __fetch_bytes_to_base64(bytes) {
    var chars = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
    var out = '';
    for (var i = 0; i < bytes.length; i += 3) {
        var a = bytes[i];
        var hasB = i + 1 < bytes.length;
        var hasC = i + 2 < bytes.length;
        var b = hasB ? bytes[i + 1] : 0;
        var c = hasC ? bytes[i + 2] : 0;
        out += chars.charAt(a >> 2);
        out += chars.charAt(((a & 3) << 4) | (b >> 4));
        out += hasB ? chars.charAt(((b & 15) << 2) | (c >> 6)) : '=';
        out += hasC ? chars.charAt(c & 63) : '=';
    }
    return out;
}
function __normalize_fetch_body(body) {
    if (body === undefined || body === null) return { kind: 'none', value: '' };
    if (typeof body === 'string') return { kind: 'text', value: body };
    var bytes = null;
    if (typeof ArrayBuffer !== 'undefined' && body instanceof ArrayBuffer) {
        bytes = new Uint8Array(body);
    } else if (typeof ArrayBuffer !== 'undefined' && typeof ArrayBuffer.isView === 'function' && ArrayBuffer.isView(body)) {
        bytes = new Uint8Array(body.buffer, body.byteOffset, body.byteLength);
    }
    if (bytes !== null) {
        return { kind: 'base64', value: __fetch_bytes_to_base64(bytes) };
    }
    return { kind: 'text', value: String(body) };
}
var fetch = async function(url, options) {
    options = options || {};
    var signal = options.signal || null;
    if (signal && signal.aborted) {
        throw __make_abort_error(signal.reason);
    }
    var reqUrl = String(url);
    var method = (options.method || 'GET').toUpperCase();
    var headers = __normalize_fetch_headers(options.headers);
    var headersJson = JSON.stringify(headers);
    var body = __normalize_fetch_body(options.body);
    var followRedirects = options.redirect !== 'manual';
    var reqId = __fetch_register_abort();
    var onAbort = null;
    if (signal && typeof signal.addEventListener === 'function') {
        onAbort = function() { __fetch_abort(reqId); };
        signal.addEventListener('abort', onAbort, { once: true });
    }
    try {
        var parsed = await __native_fetch(
            reqId,
            reqUrl,
            method,
            headersJson,
            body.kind,
            body.value,
            followRedirects
        );
        if (parsed.aborted || (signal && signal.aborted)) {
            throw __make_abort_error(signal ? signal.reason : parsed.error);
        }
        var rawBuf = parsed.bodyBytes;
        return {
            ok: !!parsed.ok,
            status: parsed.status,
            statusText: parsed.statusText,
            url: parsed.url,
            headers: {
                get: function(name) {
                    var key = String(name).toLowerCase();
                    return Object.prototype.hasOwnProperty.call(parsed.headers, key) ? parsed.headers[key] : null;
                },
                has: function(name) {
                    return Object.prototype.hasOwnProperty.call(parsed.headers, String(name).toLowerCase());
                },
                entries: function() { return Object.entries(parsed.headers); },
                forEach: function(cb) {
                    Object.keys(parsed.headers).forEach(function(k) { cb(parsed.headers[k], k); });
                }
            },
            arrayBuffer: function() {
                var copy = new Uint8Array(rawBuf.byteLength);
                copy.set(new Uint8Array(rawBuf));
                return Promise.resolve(copy.buffer);
            },
            text: function() {
                return Promise.resolve(__decode_fetch_text(rawBuf, parsed.contentType));
            },
            json: function() {
                try {
                    var txt = __decode_fetch_text(rawBuf, parsed.contentType);
                    if (txt === null || txt === undefined || txt === '') {
                        return Promise.resolve(null);
                    }
                    return Promise.resolve(JSON.parse(txt));
                } catch (e) {
                    return Promise.resolve(null);
                }
            }
        };
    } finally {
        __fetch_abort(reqId);
        if (signal && onAbort && typeof signal.removeEventListener === 'function') {
            signal.removeEventListener('abort', onAbort);
        }
    }
};
globalThis.fetch = fetch;

// --- CryptoJS & WebCrypto (crypto.subtle) ---
var WordArray = {
    init: function(words, sigBytes) {
        this.words = words || [];
        this.sigBytes = sigBytes != undefined ? sigBytes : this.words.length * 4;
    },
    toString: function(encoder) {
        return (encoder || CryptoJS.enc.Hex).stringify(this);
    },
    concat: function(wordArray) {
        var thisWords = this.words;
        var thatWords = wordArray.words;
        var thisSigBytes = this.sigBytes;
        var thatSigBytes = wordArray.sigBytes;
        this.clamp();
        for (var i = 0; i < thatSigBytes; i++) {
            var thatByte = (thatWords[i >>> 2] >>> (24 - (i % 4) * 8)) & 0xff;
            thisWords[(thisSigBytes + i) >>> 2] |= thatByte << (24 - ((thisSigBytes + i) % 4) * 8);
        }
        this.sigBytes += thatSigBytes;
        return this;
    },
    clamp: function() {
        var words = this.words;
        var sigBytes = this.sigBytes;
        if (sigBytes % 4) {
            words[sigBytes >>> 2] &= 0xffffffff << (32 - (sigBytes % 4) * 8);
        }
        words.length = Math.ceil(sigBytes / 4);
        return this;
    },
    clone: function() {
        return __wordArrayCreate(this.words.slice(0), this.sigBytes);
    }
};
function __wordArrayCreate(words, sigBytes) {
    var wa = Object.create(WordArray);
    wa.init(words, sigBytes);
    return wa;
}
function __isWordArray(value) {
    return value && typeof value === 'object' && Array.isArray(value.words) && typeof value.sigBytes === 'number';
}
function __toUint8Array(data) {
    if (!data) return new Uint8Array(0);
    if (data instanceof Uint8Array) return data;
    if (data instanceof ArrayBuffer) return new Uint8Array(data);
    if (typeof ArrayBuffer !== 'undefined' && ArrayBuffer.isView && ArrayBuffer.isView(data)) {
        return new Uint8Array(data.buffer, data.byteOffset || 0, data.byteLength);
    }
    if (Array.isArray(data)) return new Uint8Array(data);
    if (typeof data.length === 'number') return new Uint8Array(Array.prototype.slice.call(data));
    return new Uint8Array(0);
}
function __copyUint8Array(bytes) {
    bytes = __toUint8Array(bytes);
    var copy = new Uint8Array(bytes.length);
    copy.set(bytes);
    return copy;
}
function __bytesToArrayBuffer(bytes) {
    return __copyUint8Array(bytes).buffer;
}
function __wordArrayToBytes(wordArray) {
    if (!__isWordArray(wordArray)) {
        return typeof wordArray === 'string' ? new TextEncoder().encode(wordArray) : __toUint8Array(wordArray);
    }
    var bytes = new Uint8Array(wordArray.sigBytes);
    for (var i = 0; i < wordArray.sigBytes; i++) {
        bytes[i] = (wordArray.words[i >>> 2] >>> (24 - (i % 4) * 8)) & 0xff;
    }
    return bytes;
}
function __bytesToWordArray(bytes) {
    bytes = __toUint8Array(bytes);
    var words = [];
    for (var i = 0; i < bytes.length; i++) {
        words[i >>> 2] |= (bytes[i] & 0xff) << (24 - (i % 4) * 8);
    }
    return __wordArrayCreate(words, bytes.length);
}
function __normalizeWordArrayInput(value) {
    if (__isWordArray(value)) return __wordArrayToBytes(value);
    if (typeof value === 'string') return new TextEncoder().encode(value);
    return __toUint8Array(value);
}
function __bytesToHex(bytes) {
    bytes = __toUint8Array(bytes);
    var out = [];
    for (var i = 0; i < bytes.length; i++) {
        var hex = bytes[i].toString(16);
        out.push(hex.length < 2 ? '0' + hex : hex);
    }
    return out.join('');
}
function __hexToBytes(hex) {
    hex = String(hex || '').replace(/[^0-9a-fA-F]/g, '');
    if (hex.length % 2) hex = '0' + hex;
    var bytes = new Uint8Array(hex.length / 2);
    for (var i = 0; i < hex.length; i += 2) {
        bytes[i / 2] = parseInt(hex.substr(i, 2), 16) & 0xff;
    }
    return bytes;
}
function __concatBytes() {
    var total = 0;
    var parts = [];
    for (var i = 0; i < arguments.length; i++) {
        var part = __toUint8Array(arguments[i]);
        parts.push(part);
        total += part.length;
    }
    var out = new Uint8Array(total);
    var offset = 0;
    for (var j = 0; j < parts.length; j++) {
        out.set(parts[j], offset);
        offset += parts[j].length;
    }
    return out;
}
function __normalizeHashName(hash) {
    var name = hash && hash.name ? hash.name : hash;
    name = String(name || 'SHA-256').toUpperCase().replace(/[^A-Z0-9]/g, '');
    if (name === 'SHA1' || name === 'SHA256' || name === 'SHA384' || name === 'SHA512' || name === 'MD5') return name;
    throw new Error('Unsupported hash algorithm: ' + name);
}
function __normalizeExplicitHashName(hash) {
    var name = hash && typeof hash === 'object' ? hash.name : hash;
    if (name === undefined || name === null || String(name).trim() === '') {
        throw new Error('Missing hash algorithm');
    }
    return __normalizeHashName(name);
}
function __normalizeAlgorithmName(algo) {
    var name = algo && algo.name ? algo.name : algo;
    name = String(name || '').toUpperCase();
    if (name.indexOf('AES-GCM') >= 0) return 'AES-GCM';
    if (name.indexOf('AES-CBC') >= 0) return 'AES-CBC';
    if (name.indexOf('AES-ECB') >= 0 || name === 'ECB') return 'AES-ECB';
    if (name.indexOf('PBKDF2') >= 0) return 'PBKDF2';
    if (name.indexOf('HMAC') >= 0) return 'HMAC';
    if (name.indexOf('RSASSA-PKCS1') >= 0) return 'RSASSA-PKCS1-V1_5';
    if (name.indexOf('ECDSA') >= 0) return 'ECDSA';
    return name;
}
function __aesModeName(mode, padding) {
    var normalized = __normalizeAlgorithmName(mode || 'AES-CBC');
    if (padding === CryptoJS.pad.NoPadding || padding === 'NoPadding') normalized += '-NoPadding';
    return normalized;
}
function __nativeDigestBytes(hash, dataBytes) {
    return __hexToBytes(__crypto_digest_hex_raw(__normalizeHashName(hash), __bytesToHex(dataBytes)));
}
function __nativeHmacBytes(hash, keyBytes, dataBytes) {
    return __hexToBytes(__crypto_hmac_hex_raw(__normalizeHashName(hash), __bytesToHex(keyBytes), __bytesToHex(dataBytes)));
}
function __nativePbkdf2Bytes(passwordBytes, saltBytes, iterations, keySizeBits, hash) {
    return __hexToBytes(__crypto_pbkdf2_hex(__bytesToHex(passwordBytes), __bytesToHex(saltBytes), iterations, keySizeBits, __normalizeHashName(hash)));
}
function __nativeAesBytes(encrypt, mode, keyBytes, ivBytes, dataBytes) {
    var fn = encrypt ? __crypto_aes_encrypt_hex : __crypto_aes_decrypt_hex;
    var hex = fn(mode, __bytesToHex(keyBytes), __bytesToHex(ivBytes), __bytesToHex(dataBytes));
    return __hexToBytes(hex);
}
function __evpKdf(passwordBytes, saltBytes, keySizeBytes, ivSizeBytes) {
    var targetSize = keySizeBytes + ivSizeBytes;
    var derived = new Uint8Array(targetSize);
    var block = new Uint8Array(0);
    var offset = 0;
    while (offset < targetSize) {
        block = __nativeDigestBytes('MD5', __concatBytes(block, passwordBytes, saltBytes || new Uint8Array(0)));
        var take = Math.min(block.length, targetSize - offset);
        derived.set(block.subarray(0, take), offset);
        offset += take;
    }
    return {
        key: derived.subarray(0, keySizeBytes),
        iv: derived.subarray(keySizeBytes, keySizeBytes + ivSizeBytes)
    };
}
function __opensslSaltHeader() {
    return new Uint8Array([83, 97, 108, 116, 101, 100, 95, 95]); // "Salted__"
}
function __hasOpenSslSaltHeader(bytes) {
    var header = __opensslSaltHeader();
    if (!bytes || bytes.length < 16) return false;
    for (var i = 0; i < header.length; i++) {
        if (bytes[i] !== header[i]) return false;
    }
    return true;
}
function __makeCipherParams(ciphertext, key, iv, salt, mode) {
    return {
        ciphertext: __bytesToWordArray(ciphertext),
        key: key ? __bytesToWordArray(key) : undefined,
        iv: iv ? __bytesToWordArray(iv) : undefined,
        salt: salt ? __bytesToWordArray(salt) : undefined,
        mode: mode,
        toString: function(formatter) {
            return (formatter || CryptoJS.format.OpenSSL).stringify(this);
        }
    };
}
var CryptoJS = {
    enc: {
        Hex: {
            stringify: function(wordArray) { return __bytesToHex(__wordArrayToBytes(wordArray)); },
            parse: function(hexStr) { return __bytesToWordArray(__hexToBytes(hexStr)); }
        },
        Utf8: {
            stringify: function(wordArray) { return new TextDecoder('utf-8').decode(__wordArrayToBytes(wordArray)); },
            parse: function(utf8Str) { return __bytesToWordArray(new TextEncoder().encode(String(utf8Str))); }
        },
        Latin1: {
            stringify: function(wordArray) {
                var bytes = __wordArrayToBytes(wordArray);
                var out = '';
                for (var i = 0; i < bytes.length; i++) out += String.fromCharCode(bytes[i]);
                return out;
            },
            parse: function(str) {
                str = String(str || '');
                var bytes = new Uint8Array(str.length);
                for (var i = 0; i < str.length; i++) bytes[i] = str.charCodeAt(i) & 0xff;
                return __bytesToWordArray(bytes);
            }
        },
        Base64: {
            stringify: function(wordArray) {
                var bytes = __wordArrayToBytes(wordArray);
                var binaryStr = '';
                for (var j = 0; j < bytes.length; j++) binaryStr += String.fromCharCode(bytes[j]);
                return btoa(binaryStr);
            },
            parse: function(base64Str) {
                var binaryStr = atob(String(base64Str || ''));
                var bytes = new Uint8Array(binaryStr.length);
                for (var i = 0; i < binaryStr.length; i++) bytes[i] = binaryStr.charCodeAt(i) & 0xff;
                return __bytesToWordArray(bytes);
            }
        },
        Base64url: {
            stringify: function(wordArray) {
                return CryptoJS.enc.Base64.stringify(wordArray).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/g, '');
            },
            parse: function(str) {
                str = String(str || '').replace(/-/g, '+').replace(/_/g, '/');
                while (str.length % 4) str += '=';
                return CryptoJS.enc.Base64.parse(str);
            }
        }
    },
    lib: {
        WordArray: {
            create: function(words, sigBytes) {
                if (words == null) return __wordArrayCreate([], sigBytes || 0);
                if (__isWordArray(words)) return words.clone();
                if (typeof words === 'string') return CryptoJS.enc.Utf8.parse(words);
                if (words instanceof ArrayBuffer || (typeof ArrayBuffer !== 'undefined' && ArrayBuffer.isView && ArrayBuffer.isView(words))) {
                    var bytes = __toUint8Array(words);
                    return __bytesToWordArray(sigBytes != undefined ? bytes.subarray(0, sigBytes) : bytes);
                }
                return __wordArrayCreate(words, sigBytes);
            },
            random: function(nBytes) {
                var bytes = new Uint8Array(nBytes || 0);
                globalThis.crypto.getRandomValues(bytes);
                return __bytesToWordArray(bytes);
            }
        },
        CipherParams: {
            create: function(params) {
                params = params || {};
                params.toString = params.toString || function(formatter) {
                    return (formatter || CryptoJS.format.OpenSSL).stringify(this);
                };
                return params;
            }
        }
    },
    format: {
        OpenSSL: {
            stringify: function(cipherParams) {
                var cipherBytes = __wordArrayToBytes(cipherParams.ciphertext);
                var out = cipherParams.salt
                    ? __concatBytes(__opensslSaltHeader(), __wordArrayToBytes(cipherParams.salt), cipherBytes)
                    : cipherBytes;
                return CryptoJS.enc.Base64.stringify(__bytesToWordArray(out));
            },
            parse: function(str) {
                var bytes = __wordArrayToBytes(CryptoJS.enc.Base64.parse(str));
                if (__hasOpenSslSaltHeader(bytes)) {
                    return CryptoJS.lib.CipherParams.create({
                        salt: __bytesToWordArray(bytes.subarray(8, 16)),
                        ciphertext: __bytesToWordArray(bytes.subarray(16))
                    });
                }
                return CryptoJS.lib.CipherParams.create({ ciphertext: __bytesToWordArray(bytes) });
            }
        }
    },
    mode: { CBC: 'AES-CBC', GCM: 'AES-GCM', ECB: 'AES-ECB' },
    pad: { Pkcs7: 'Pkcs7', NoPadding: 'NoPadding' },
    algo: { MD5: 'MD5', SHA1: 'SHA1', SHA256: 'SHA256', SHA384: 'SHA384', SHA512: 'SHA512', AES: 'AES' },
    MD5: function(m) { return __bytesToWordArray(__nativeDigestBytes('MD5', __normalizeWordArrayInput(m))); },
    SHA1: function(m) { return __bytesToWordArray(__nativeDigestBytes('SHA1', __normalizeWordArrayInput(m))); },
    SHA256: function(m) { return __bytesToWordArray(__nativeDigestBytes('SHA256', __normalizeWordArrayInput(m))); },
    SHA384: function(m) { return __bytesToWordArray(__nativeDigestBytes('SHA384', __normalizeWordArrayInput(m))); },
    SHA512: function(m) { return __bytesToWordArray(__nativeDigestBytes('SHA512', __normalizeWordArrayInput(m))); },
    HmacMD5: function(m, k) { return __bytesToWordArray(__nativeHmacBytes('MD5', __normalizeWordArrayInput(k), __normalizeWordArrayInput(m))); },
    HmacSHA1: function(m, k) { return __bytesToWordArray(__nativeHmacBytes('SHA1', __normalizeWordArrayInput(k), __normalizeWordArrayInput(m))); },
    HmacSHA256: function(m, k) { return __bytesToWordArray(__nativeHmacBytes('SHA256', __normalizeWordArrayInput(k), __normalizeWordArrayInput(m))); },
    HmacSHA384: function(m, k) { return __bytesToWordArray(__nativeHmacBytes('SHA384', __normalizeWordArrayInput(k), __normalizeWordArrayInput(m))); },
    HmacSHA512: function(m, k) { return __bytesToWordArray(__nativeHmacBytes('SHA512', __normalizeWordArrayInput(k), __normalizeWordArrayInput(m))); },
    PBKDF2: function(pass, salt, options) {
        options = options || {};
        var pBytes = __normalizeWordArrayInput(pass);
        var sBytes = __normalizeWordArrayInput(salt);
        var iter = options.iterations || 1000;
        var kSize = options.keySize || 8;
        var algo = options.hasher || 'SHA1';
        return __bytesToWordArray(__nativePbkdf2Bytes(pBytes, sBytes, iter, kSize * 32, algo));
    },
    AES: {
        encrypt: function(message, key, options) {
            options = options || {};
            var data = __normalizeWordArrayInput(message);
            var kBytes, ivBytes, saltBytes;
            if (typeof key === 'string') {
                saltBytes = options.salt ? __wordArrayToBytes(options.salt) : __wordArrayToBytes(CryptoJS.lib.WordArray.random(8));
                var derived = __evpKdf(new TextEncoder().encode(key), saltBytes, 32, 16);
                kBytes = derived.key;
                ivBytes = options.iv ? __wordArrayToBytes(options.iv) : derived.iv;
            } else {
                kBytes = __wordArrayToBytes(key);
                ivBytes = options.iv ? __wordArrayToBytes(options.iv) : new Uint8Array(0);
            }
            var mode = __aesModeName(options.mode || 'AES-CBC', options.padding);
            var resBytes = __nativeAesBytes(true, mode, kBytes, ivBytes, data);
            return __makeCipherParams(resBytes, kBytes, ivBytes, saltBytes, mode);
        },
        decrypt: function(cipher, key, options) {
            options = options || {};
            var cipherParams = typeof cipher === 'string' ? CryptoJS.format.OpenSSL.parse(cipher) : cipher;
            var data = cipherParams.ciphertext ? __wordArrayToBytes(cipherParams.ciphertext) : __toUint8Array(cipherParams);
            var kBytes, ivBytes;
            if (typeof key === 'string') {
                var saltBytes = options.salt ? __wordArrayToBytes(options.salt) : (cipherParams.salt ? __wordArrayToBytes(cipherParams.salt) : new Uint8Array(0));
                var derived = __evpKdf(new TextEncoder().encode(key), saltBytes, 32, 16);
                kBytes = derived.key;
                ivBytes = options.iv ? __wordArrayToBytes(options.iv) : derived.iv;
            } else {
                kBytes = __wordArrayToBytes(key);
                ivBytes = options.iv ? __wordArrayToBytes(options.iv) : new Uint8Array(0);
            }
            var mode = __aesModeName(options.mode || 'AES-CBC', options.padding);
            return __bytesToWordArray(__nativeAesBytes(false, mode, kBytes, ivBytes, data));
        }
    }
};
globalThis.CryptoJS = CryptoJS;

function __makeCryptoKey(type, algorithm, extractable, usages, rawBytes) {
    return {
        type: type,
        extractable: !!extractable,
        algorithm: algorithm,
        usages: Array.isArray(usages) ? usages.slice() : [],
        _raw: __copyUint8Array(rawBytes)
    };
}
function __derivePbkdf2Bits(params, key, len) {
    if (__normalizeAlgorithmName(params) !== 'PBKDF2') {
        throw new Error('Only PBKDF2 derivation is supported');
    }
    if (!key || !key.algorithm || __normalizeAlgorithmName(key.algorithm) !== 'PBKDF2') {
        throw new Error('Key algorithm does not match PBKDF2');
    }
    var iterations = params && params.iterations !== undefined ? params.iterations : 1000;
    return __nativePbkdf2Bytes(
        __toUint8Array(key._raw),
        __toUint8Array(params.salt),
        iterations,
        len,
        params.hash || 'SHA-256'
    );
}
function __webCryptoAlgorithm(algo) {
    var name = __normalizeAlgorithmName(algo);
    var out = { name: name };
    if (algo && typeof algo === 'object' && algo.length) out.length = algo.length;
    if (algo && typeof algo === 'object' && algo.namedCurve) out.namedCurve = algo.namedCurve;
    if (algo && typeof algo === 'object' && algo.hash !== undefined) out.hash = { name: __normalizeExplicitHashName(algo.hash) };
    return out;
}
function __signatureAlgorithmName(algo, key) {
    var name = __normalizeAlgorithmName(algo || (key && key.algorithm));
    var hasExplicitHash = algo && typeof algo === 'object' && algo.hash !== undefined;
    if (name === 'RSASSA-PKCS1-V1_5') {
        var rsaHashSource = hasExplicitHash ? algo.hash : (key && key.algorithm ? key.algorithm.hash : null);
        return 'RSASSA-PKCS1-V1_5-' + __normalizeExplicitHashName(rsaHashSource);
    }
    var hash = hasExplicitHash ? __normalizeExplicitHashName(algo.hash) : (key && key.algorithm && key.algorithm.hash ? key.algorithm.hash.name : 'SHA256');
    if (name === 'ECDSA') return 'ECDSA-' + hash;
    return name;
}
globalThis.crypto = {
    subtle: {
        digest: async function(algo, data) {
            return __bytesToArrayBuffer(__nativeDigestBytes(algo, __toUint8Array(data)));
        },
        importKey: async function(fmt, data, algo, extractable, usages) {
            fmt = String(fmt || 'raw').toLowerCase();
            var algorithm = __webCryptoAlgorithm(algo || {});
            if (algorithm.name === 'RSASSA-PKCS1-V1_5' && (!algorithm.hash || !algorithm.hash.name)) {
                throw new Error('RSASSA-PKCS1-v1_5 requires a hash algorithm');
            }
            if (fmt === 'jwk') {
                var parsed = __crypto_jwk_to_key_hex(JSON.stringify(data || {}), algorithm.name);
                if (!parsed) throw new Error('Invalid or unsupported JWK');
                var info = JSON.parse(parsed);
                return __makeCryptoKey(info.type, algorithm, extractable, usages || [], __hexToBytes(info.hex));
            }
            if (fmt !== 'raw' && fmt !== 'pkcs8' && fmt !== 'spki') {
                throw new Error('Unsupported key format: ' + fmt);
            }
            var type = fmt === 'spki' ? 'public' : (fmt === 'pkcs8' ? 'private' : 'secret');
            return __makeCryptoKey(type, algorithm, extractable, usages || [], __toUint8Array(data));
        },
        exportKey: async function(fmt, key) {
            if (!key || !key.extractable) {
                throw new Error('Key is not extractable');
            }
            fmt = String(fmt || 'raw').toLowerCase();
            if (fmt === 'jwk') {
                var hashName = key.algorithm && key.algorithm.hash ? key.algorithm.hash.name : 'SHA256';
                var jwkStr = __crypto_key_to_jwk_json(key.type, key.algorithm.name, hashName, __bytesToHex(key._raw));
                if (!jwkStr) throw new Error('Failed to export key as JWK');
                return JSON.parse(jwkStr);
            }
            if (fmt !== 'raw' && fmt !== 'pkcs8' && fmt !== 'spki') {
                throw new Error('Unsupported key format: ' + fmt);
            }
            return __bytesToArrayBuffer(key._raw);
        },
        generateKey: async function(algo, extractable, usages) {
            var algorithm = __webCryptoAlgorithm(algo || {});
            if (algorithm.name !== 'AES-CBC' && algorithm.name !== 'AES-GCM' && algorithm.name !== 'HMAC') {
                throw new Error('Unsupported generateKey algorithm: ' + algorithm.name);
            }
            var length = algorithm.length || 256;
            var bytes = new Uint8Array(length / 8);
            globalThis.crypto.getRandomValues(bytes);
            return __makeCryptoKey('secret', algorithm, extractable, usages || [], bytes);
        },
        deriveBits: async function(params, key, len) {
            if (!key || key.type !== 'secret' || !Array.isArray(key.usages) || key.usages.indexOf('deriveBits') === -1) {
                throw new Error('Key does not support deriveBits usage');
            }
            return __bytesToArrayBuffer(__derivePbkdf2Bits(params, key, len));
        },
        deriveKey: async function(params, key, derivedKeyAlgo, extractable, usages) {
            if (!key || key.type !== 'secret' || !Array.isArray(key.usages) || key.usages.indexOf('deriveKey') === -1) {
                throw new Error('Key does not support deriveKey usage');
            }
            var algorithm = __webCryptoAlgorithm(derivedKeyAlgo || {});
            if (algorithm.name !== 'AES-CBC' && algorithm.name !== 'AES-GCM' && algorithm.name !== 'HMAC') {
                throw new Error('Unsupported derived key algorithm: ' + algorithm.name);
            }
            var length = algorithm.length || 256;
            var raw = __derivePbkdf2Bits(params, key, length);
            return __makeCryptoKey('secret', algorithm, extractable, usages || [], raw);
        },
        encrypt: async function(params, key, data) {
            var mode = __normalizeAlgorithmName(params);
            if (mode !== 'AES-CBC' && mode !== 'AES-GCM') throw new Error('Unsupported encrypt algorithm: ' + mode);
            if (!key || key.type !== 'secret' || !Array.isArray(key.usages) || key.usages.indexOf('encrypt') === -1) {
                throw new Error('Key does not support encrypt usage');
            }
            if (!key.algorithm || __normalizeAlgorithmName(key.algorithm) !== mode) {
                throw new Error('Key algorithm does not match ' + mode);
            }
            if (mode === 'AES-GCM' && params.tagLength && params.tagLength !== 128) throw new Error('Only 128-bit AES-GCM tags are supported');
            if (mode === 'AES-GCM' && params.additionalData) throw new Error('AES-GCM additionalData is not supported');
            return __bytesToArrayBuffer(__nativeAesBytes(true, mode, __toUint8Array(key._raw), __toUint8Array(params.iv || new Uint8Array(0)), __toUint8Array(data)));
        },
        decrypt: async function(params, key, data) {
            var mode = __normalizeAlgorithmName(params);
            if (mode !== 'AES-CBC' && mode !== 'AES-GCM') throw new Error('Unsupported decrypt algorithm: ' + mode);
            if (!key || key.type !== 'secret' || !Array.isArray(key.usages) || key.usages.indexOf('decrypt') === -1) {
                throw new Error('Key does not support decrypt usage');
            }
            if (!key.algorithm || __normalizeAlgorithmName(key.algorithm) !== mode) {
                throw new Error('Key algorithm does not match ' + mode);
            }
            if (mode === 'AES-GCM' && params.tagLength && params.tagLength !== 128) throw new Error('Only 128-bit AES-GCM tags are supported');
            if (mode === 'AES-GCM' && params.additionalData) throw new Error('AES-GCM additionalData is not supported');
            return __bytesToArrayBuffer(__nativeAesBytes(false, mode, __toUint8Array(key._raw), __toUint8Array(params.iv || new Uint8Array(0)), __toUint8Array(data)));
        },
        sign: async function(algo, key, data) {
            if (!key || !Array.isArray(key.usages) || key.usages.indexOf('sign') === -1) {
                throw new Error('Key does not support sign usage');
            }
            if (__normalizeAlgorithmName(algo || key.algorithm) === 'HMAC' || key.algorithm.name === 'HMAC') {
                var hash = (algo && algo.hash) || (key.algorithm && key.algorithm.hash) || 'SHA-256';
                return __bytesToArrayBuffer(__nativeHmacBytes(hash, __toUint8Array(key._raw), __toUint8Array(data)));
            }
            var sigHex = __crypto_sign_hex(__signatureAlgorithmName(algo, key), __bytesToHex(key._raw), __bytesToHex(__toUint8Array(data)));
            if (!sigHex) throw new Error('Signing failed');
            return __bytesToArrayBuffer(__hexToBytes(sigHex));
        },
        verify: async function(algo, key, sig, data) {
            if (!key || !Array.isArray(key.usages) || key.usages.indexOf('verify') === -1) {
                throw new Error('Key does not support verify usage');
            }
            if (__normalizeAlgorithmName(algo || key.algorithm) === 'HMAC' || key.algorithm.name === 'HMAC') {
                var expected = __nativeHmacBytes((algo && algo.hash) || (key.algorithm && key.algorithm.hash) || 'SHA-256', __toUint8Array(key._raw), __toUint8Array(data));
                var actual = __toUint8Array(sig);
                if (expected.length !== actual.length) return false;
                var diff = 0;
                for (var i = 0; i < expected.length; i++) diff |= expected[i] ^ actual[i];
                return diff === 0;
            }
            return !!__crypto_verify_hex(__signatureAlgorithmName(algo, key), __bytesToHex(key._raw), __bytesToHex(__toUint8Array(sig)), __bytesToHex(__toUint8Array(data)));
        }
    },
    getRandomValues: function(arr) {
        if (!arr) return arr;
        if ((typeof Float32Array !== 'undefined' && arr instanceof Float32Array)
            || (typeof Float64Array !== 'undefined' && arr instanceof Float64Array)
            || (typeof DataView !== 'undefined' && arr instanceof DataView)) {
            throw new DOMException('The provided value is not an integer TypedArray.', 'TypeMismatchError');
        }
        var byteLength = arr.byteLength != undefined ? arr.byteLength : arr.length;
        if (typeof byteLength !== 'number' || !isFinite(byteLength) || byteLength < 0 || byteLength > 65536) {
            throw new DOMException(
                'The ArrayBufferView byte length (' + byteLength + ') exceeds the maximum of 65536 bytes.',
                'QuotaExceededError'
            );
        }
        if (byteLength === 0) return arr;
        var random = __hexToBytes(__crypto_get_random_values_hex(byteLength));
        if (random.length !== byteLength) {
            throw new Error('Failed to generate ' + byteLength + ' random bytes');
        }
        if (arr.buffer && arr.byteLength != undefined) {
            new Uint8Array(arr.buffer, arr.byteOffset || 0, arr.byteLength).set(random);
        } else {
            for (var i = 0; i < arr.length; i++) arr[i] = random[i] || 0;
        }
        return arr;
    },
    randomUUID: function() {
        var b = new Uint8Array(16);
        globalThis.crypto.getRandomValues(b);
        b[6] = (b[6] & 0x0f) | 0x40;
        b[8] = (b[8] & 0x3f) | 0x80;
        var h = __bytesToHex(b);
        return h.substr(0, 8) + '-' + h.substr(8, 4) + '-' + h.substr(12, 4) + '-' + h.substr(16, 4) + '-' + h.substr(20);
    }
};

// --- Cheerio wrapper over 11-function DomBridge (P1-18 fixed) ---
var cheerio = {
    load: function(html) {
        var docId = __cheerio_load(String(html == null ? '' : html));
        var $ = function(selector, context) {
            if (selector && selector._elementIds) return selector;
            if (context && context._elementIds && context._elementIds.length > 0) {
                var allIds = [];
                for (var i = 0; i < context._elementIds.length; i++) {
                    var childIds = JSON.parse(__cheerio_find(docId, context._elementIds[i], String(selector)));
                    allIds = allIds.concat(childIds);
                }
                return createCheerioWrapperFromIds(docId, allIds);
            }
            return createCheerioWrapper(docId, selector);
        };
        $.html = function(el) {
            if (el && el._elementIds && el._elementIds.length > 0) {
                return __cheerio_html(docId, el._elementIds[0]);
            }
            return __cheerio_html(docId, '');
        };
        $.dispose = function() {
            return __cheerio_dispose(docId);
        };
        return $;
    }
};
function createCheerioWrapper(docId, selector) {
    var ids = typeof selector === 'string' ? JSON.parse(__cheerio_select(docId, selector)) : [];
    return createCheerioWrapperFromIds(docId, ids);
}
function createCheerioWrapperFromIds(docId, ids) {
    var wrapper = {
        _docId: docId,
        _elementIds: ids,
        length: ids.length,
        each: function(callback) {
            for (var i = 0; i < ids.length; i++) {
                var elWrapper = createCheerioWrapperFromIds(docId, [ids[i]]);
                var res = callback.call(elWrapper, i, elWrapper);
                if (res === false) break;
            }
            return wrapper;
        },
        find: function(sel) {
            var allIds = [];
            for (var i = 0; i < ids.length; i++) {
                var childIds = JSON.parse(__cheerio_find(docId, ids[i], String(sel || '')));
                allIds = allIds.concat(childIds);
            }
            return createCheerioWrapperFromIds(docId, allIds);
        },
        text: function() {
            if (ids.length === 0) return '';
            return __cheerio_text(docId, ids.join(','));
        },
        html: function() {
            if (ids.length === 0) return '';
            return __cheerio_inner_html(docId, ids[0]);
        },
        attr: function(name) {
            if (ids.length === 0) return undefined;
            var val = __cheerio_attr(docId, ids[0], String(name));
            return val === '__UNDEFINED__' ? undefined : val;
        },
        first: function() {
            return createCheerioWrapperFromIds(docId, ids.length > 0 ? [ids[0]] : []);
        },
        last: function() {
            return createCheerioWrapperFromIds(docId, ids.length > 0 ? [ids[ids.length - 1]] : []);
        },
        next: function(sel) {
            var nextIds = [];
            for (var i = 0; i < ids.length; i++) {
                var nextId = __cheerio_next(docId, ids[i], sel ? String(sel) : '');
                if (nextId && nextId !== '__NONE__') nextIds.push(nextId);
            }
            return createCheerioWrapperFromIds(docId, nextIds);
        },
        prev: function(sel) {
            var prevIds = [];
            for (var i = 0; i < ids.length; i++) {
                var prevId = __cheerio_prev(docId, ids[i], sel ? String(sel) : '');
                if (prevId && prevId !== '__NONE__') prevIds.push(prevId);
            }
            return createCheerioWrapperFromIds(docId, prevIds);
        },
        parent: function(sel) {
            if (ids.length === 0) return createCheerioWrapperFromIds(docId, []);
            return createCheerioWrapperFromIds(docId, JSON.parse(__cheerio_traverse(docId, 'parent', ids.join(','), sel ? String(sel) : '')));
        },
        children: function(sel) {
            if (ids.length === 0) return createCheerioWrapperFromIds(docId, []);
            return createCheerioWrapperFromIds(docId, JSON.parse(__cheerio_traverse(docId, 'children', ids.join(','), sel ? String(sel) : '')));
        },
        siblings: function(sel) {
            if (ids.length === 0) return createCheerioWrapperFromIds(docId, []);
            return createCheerioWrapperFromIds(docId, JSON.parse(__cheerio_traverse(docId, 'siblings', ids.join(','), sel ? String(sel) : '')));
        },
        closest: function(sel) {
            if (ids.length === 0 || !sel) return createCheerioWrapperFromIds(docId, []);
            return createCheerioWrapperFromIds(docId, JSON.parse(__cheerio_traverse(docId, 'closest', ids.join(','), String(sel))));
        },
        eq: function(index) {
            var idx = index < 0 ? ids.length + index : index;
            if (idx >= 0 && idx < ids.length) return createCheerioWrapperFromIds(docId, [ids[idx]]);
            return createCheerioWrapperFromIds(docId, []);
        },
        get: function(index) {
            if (typeof index === 'number') {
                var idx = index < 0 ? ids.length + index : index;
                if (idx >= 0 && idx < ids.length) return createCheerioWrapperFromIds(docId, [ids[idx]]);
                return undefined;
            }
            return ids.map(function(id) { return createCheerioWrapperFromIds(docId, [id]); });
        },
        map: function(callback) {
            var results = [];
            for (var i = 0; i < ids.length; i++) {
                var elWrapper = createCheerioWrapperFromIds(docId, [ids[i]]);
                var result = callback.call(elWrapper, i, elWrapper);
                if (result !== undefined && result !== null) results.push(result);
            }
            return {
                length: results.length,
                get: function(index) { return typeof index === 'number' ? results[index] : results; },
                toArray: function() { return results; }
            };
        },
        filter: function(selectorOrCallback) {
            if (typeof selectorOrCallback === 'function') {
                var filteredIds = [];
                for (var i = 0; i < ids.length; i++) {
                    var elWrapper = createCheerioWrapperFromIds(docId, [ids[i]]);
                    if (selectorOrCallback.call(elWrapper, i, elWrapper)) filteredIds.push(ids[i]);
                }
                return createCheerioWrapperFromIds(docId, filteredIds);
            }
            if (typeof selectorOrCallback === 'string') {
                if (ids.length === 0) return createCheerioWrapperFromIds(docId, []);
                return createCheerioWrapperFromIds(docId, JSON.parse(__cheerio_traverse(docId, 'filter', ids.join(','), selectorOrCallback)));
            }
            return createCheerioWrapperFromIds(docId, []);
        },
        toArray: function() {
            return ids.map(function(id) { return createCheerioWrapperFromIds(docId, [id]); });
        }
    };
    return wrapper;
}

// --- Lightweight fetch-backed axios shim ---
function __build_axios(defaults) {
    defaults = defaults || {};
    async function request(config) {
        config = config || {};
        var baseURL = config.baseURL || defaults.baseURL || '';
        var url = config.url || '';
        if (baseURL && !/^https?:\/\//i.test(url)) {
            url = baseURL.replace(/\/+$/, '') + '/' + url.replace(/^\/+/, '');
        }
        if (config.params && typeof config.params === 'object') {
            var sp = new URLSearchParams(config.params).toString();
            if (sp) url += (url.indexOf('?') >= 0 ? '&' : '?') + sp;
        }
        var headers = Object.assign({}, defaults.headers || {}, config.headers || {});
        var body = config.data;
        if (body !== undefined && body !== null && typeof body === 'object' && !(body instanceof ArrayBuffer) && !(ArrayBuffer.isView && ArrayBuffer.isView(body))) {
            body = JSON.stringify(body);
            if (!headers['Content-Type'] && !headers['content-type']) {
                headers['Content-Type'] = 'application/json';
            }
        }
        var resp = await fetch(url, {
            method: (config.method || 'GET').toUpperCase(),
            headers: headers,
            body: body,
            signal: config.signal
        });
        var headersObj = {};
        resp.headers.forEach(function(v, k) { headersObj[k] = v; });
        var data;
        if (config.responseType === 'arraybuffer') {
            data = await resp.arrayBuffer();
        } else if (config.responseType === 'text') {
            data = await resp.text();
        } else {
            var txt = await resp.text();
            try { data = JSON.parse(txt); } catch (e) { data = txt; }
        }
        var response = { data: data, status: resp.status, statusText: resp.statusText, headers: headersObj, config: config };
        var validateStatus = config.validateStatus !== undefined ? config.validateStatus : defaults.validateStatus;
        var isValid = typeof validateStatus === 'function'
            ? !!validateStatus(resp.status)
            : (validateStatus === null ? true : (resp.status >= 200 && resp.status < 300));
        if (!isValid) {
            var err = new Error('Request failed with status code ' + resp.status);
            err.response = response;
            err.status = resp.status;
            err.config = config;
            throw err;
        }
        return response;
    }
    var inst = request;
    inst.request = request;
    inst.get = function(url, cfg) { return request(Object.assign({}, cfg || {}, { url: url, method: 'GET' })); };
    inst.delete = function(url, cfg) { return request(Object.assign({}, cfg || {}, { url: url, method: 'DELETE' })); };
    inst.head = function(url, cfg) { return request(Object.assign({}, cfg || {}, { url: url, method: 'HEAD' })); };
    inst.post = function(url, data, cfg) { return request(Object.assign({}, cfg || {}, { url: url, method: 'POST', data: data })); };
    inst.put = function(url, data, cfg) { return request(Object.assign({}, cfg || {}, { url: url, method: 'PUT', data: data })); };
    inst.create = function(newDefaults) { return __build_axios(Object.assign({}, defaults, newDefaults || {})); };
    return inst;
}
var __axios_default = __build_axios({});

// --- require() module aliases ---
var require = function(moduleName) {
    if (moduleName === 'cheerio' || moduleName === 'cheerio-without-node-native' || moduleName === 'react-native-cheerio') {
        return cheerio;
    }
    if (moduleName === 'crypto-js') {
        return CryptoJS;
    }
    if (moduleName === 'crypto') {
        return globalThis.crypto;
    }
    if (moduleName === 'axios') {
        return __axios_default;
    }
    if (moduleName === 'node-fetch') {
        return fetch;
    }
    throw new Error("Module '" + moduleName + "' is not available");
};
globalThis.require = require;

// --- ES polyfills ---
if (!Array.prototype.flat) {
    Array.prototype.flat = function(depth) {
        depth = depth === undefined ? 1 : Math.floor(depth);
        if (depth < 1) return Array.prototype.slice.call(this);
        return (function flatten(arr, d) {
            return d > 0
                ? arr.reduce(function(acc, val) { return acc.concat(Array.isArray(val) ? flatten(val, d - 1) : val); }, [])
                : arr.slice();
        })(this, depth);
    };
}
if (!Array.prototype.flatMap) {
    Array.prototype.flatMap = function(callback, thisArg) { return this.map(callback, thisArg).flat(); };
}
if (!Object.entries) {
    Object.entries = function(obj) {
        var result = [];
        for (var key in obj) {
            if (Object.prototype.hasOwnProperty.call(obj, key)) result.push([key, obj[key]]);
        }
        return result;
    };
}
if (!Object.fromEntries) {
    Object.fromEntries = function(entries) {
        var result = {};
        for (var i = 0; i < entries.length; i++) result[entries[i][0]] = entries[i][1];
        return result;
    };
}
if (!String.prototype.replaceAll) {
    String.prototype.replaceAll = function(search, replace) {
        if (search instanceof RegExp) {
            if (!search.global) throw new TypeError('replaceAll must be called with a global RegExp');
            return this.replace(search, replace);
        }
        return this.split(search).join(replace);
    };
}
"#;
