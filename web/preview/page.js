// The page's half of a player that runs in a worker: it forwards input, plays
// sound and reports the canvas's size. None of it waits for the game, so loading
// a place never holds this page or a Chat that shares its thread.

// Types into the game's focused TextBox through a hidden text field, which is
// what brings up a phone's keyboard and what input methods compose in.
function textField(canvas, send) {
  const field = document.createElement('input');
  field.className = 'typing';
  field.autocapitalize = 'off';
  field.autocomplete = 'off';
  field.spellcheck = false;
  field.tabIndex = -1;
  field.ariaLabel = 'Game text';
  canvas.after(field);
  // The part of the field's text the game already has, by character.
  let known = [];
  // On-screen keyboards name no key, only what changed in the field.
  let unnamed = false;
  function clear() {
    field.value = '';
    known = [];
  }
  field.addEventListener('input', event => {
    const composing = event.isComposing;
    const edits = /^insert(Replacement)?Text$/.test(event.inputType) || (unnamed && event.inputType === 'deleteContentBackward');
    if (!composing && !edits) return clear();
    const text = Array.from(field.value);
    let same = 0;
    while (same < known.length && known[same] === text[same]) same++;
    if (same < known.length) send('erase', known.length - same);
    const rest = text.slice(same).join('');
    if (composing) send('compose', rest);
    else if (rest) send('text', rest);
    known = composing ? text.slice(0, same) : text;
  });
  field.addEventListener('compositionend', () => {
    const text = Array.from(field.value);
    send('commit', text.slice(known.length).join(''));
    known = text;
  });
  return {
    field,
    active: () => document.activeElement === field,
    // Whether the field takes this key itself, leaving nothing to forward.
    takes(event) {
      const down = event.type === 'keydown';
      const keyboard = event.keyCode === 229 || event.keyCode === 0;
      unnamed = down && keyboard;
      if (event.isComposing || keyboard) return true;
      if (down && (event.key.length > 1 || event.ctrlKey || event.altKey || event.metaKey)) clear();
      return false;
    },
    // Follows the TextBox, or gives the keyboard back to the canvas.
    show(place, another) {
      if (another) clear();
      if (!place) {
        if (document.activeElement !== field) return;
        clear();
        canvas.focus({preventScroll: true});
        return;
      }
      const [x, y] = place;
      field.style.left = `${canvas.offsetLeft + Math.max(0, Math.min(x, canvas.clientWidth))}px`;
      field.style.top = `${canvas.offsetTop + Math.max(0, Math.min(y, canvas.clientHeight))}px`;
      if (document.activeElement === canvas) field.focus({preventScroll: true});
    },
    // Safari opens its keyboard only for a focus made during a tap.
    tapped() {
      if (document.activeElement !== field) return;
      field.blur();
      field.focus({preventScroll: true});
    },
  };
}

// Sends DOM input to the worker as calls on its WorkerPreview.
function forwardInput(canvas, typing, send, signal) {
  // The same bits as `modifiers` in the web crate's src/preview/worker.rs.
  const held = event => (event.altKey ? 1 : 0) | (event.ctrlKey ? 2 : 0) | (event.shiftKey ? 4 : 0) | (event.metaKey ? 8 : 0);
  const pressed = new Set();
  const touches = new Set();
  let modifiers = 0;
  let focused = false;
  let primary = null;
  function place({clientX, clientY}) {
    const box = canvas.getBoundingClientRect();
    return [clientX - box.left, clientY - box.top];
  }
  // A drag keeps reporting outside the canvas until it ends.
  const wanted = ({clientX, clientY}) => pressed.size > 0 || touches.size > 0 ||
    document.elementFromPoint(clientX, clientY) === canvas;
  function take(event) {
    event.stopPropagation();
    if (event.cancelable) event.preventDefault();
  }
  function listen(target, type, handler) {
    target.addEventListener(type, handler, {passive: false, signal});
  }
  function updateFocus() {
    const now = !document.hidden && (document.activeElement === canvas || typing.active());
    if (now === focused) return;
    focused = now;
    modifiers = 0;
    send('focus', now);
  }
  // Moving between the canvas and the text field blurs one before it focuses the other.
  const settleFocus = () => queueMicrotask(updateFocus);
  for (const target of [canvas, typing.field]) {
    listen(target, 'focus', settleFocus);
    listen(target, 'blur', settleFocus);
    listen(target, 'keydown', event => {
      if (!focused || (typing.active() && typing.takes(event))) return;
      modifiers = held(event);
      send('key', event.key, event.code, true, !typing.active(), modifiers);
      event.stopPropagation();
      // Leave reloading, developer tools and the clipboard's own events to the browser.
      const command = event.ctrlKey || event.metaKey;
      const ours = command ? /^[,ops]$/i.test(event.key) : event.key.length === 1 && !typing.active();
      if (ours || /^(Tab|Backspace|Arrow(Up|Down|Left|Right))$/.test(event.key)) event.preventDefault();
    });
    listen(target, 'keyup', event => {
      if (typing.active() && typing.takes(event)) return;
      modifiers = held(event);
      send('key', event.key, event.code, false, false, modifiers);
      event.stopPropagation();
    });
  }
  listen(document, 'visibilitychange', updateFocus);

  listen(document, 'paste', event => {
    if (!focused) return;
    const text = event.clipboardData?.getData('text').replaceAll('\r\n', '\n');
    if (text) send('paste', text);
    take(event);
  });
  for (const type of ['copy', 'cut']) {
    listen(document, type, event => {
      if (!focused) return;
      send(type);
      take(event);
    });
  }

  listen(canvas, 'contextmenu', take);
  listen(canvas, 'pointerdown', event => {
    modifiers = held(event);
    pressed.add(event.button);
    send('pointer_button', ...place(event), event.button, true, modifiers);
    event.stopPropagation();
  });
  listen(document, 'pointerup', event => {
    modifiers = held(event);
    if (wanted(event)) {
      send('pointer_button', ...place(event), event.button, false, modifiers);
      if (!typing.active()) canvas.focus({preventScroll: true});
      take(event);
    }
    pressed.delete(event.button);
  });
  listen(document, 'pointercancel', () => pressed.clear());
  listen(document, 'mousemove', event => {
    modifiers = held(event);
    if (!wanted(event)) return;
    send('pointer_moved', ...place(event), modifiers);
    take(event);
  });
  listen(canvas, 'mouseleave', event => {
    send('pointer_gone');
    take(event);
  });
  listen(canvas, 'wheel', event => {
    // Trackpads report a pinch as a scroll with a Control key nobody holds.
    if (event.ctrlKey && !(modifiers & 2)) send('zoom', Math.exp(-event.deltaY * 0.01));
    else send('wheel', event.deltaX, event.deltaY, event.deltaMode, held(event));
    take(event);
  });
  let scale = 1;
  listen(canvas, 'gesturestart', event => {
    scale = 1;
    take(event);
  });
  listen(canvas, 'gesturechange', event => {
    send('zoom', event.scale / scale);
    scale = event.scale;
    take(event);
  });

  // The first finger also acts as the mouse for as long as it stays down.
  function mainTouch(event) {
    const all = [...event.touches, ...event.changedTouches];
    if (!all.some(touch => touch.identifier === primary)) primary = all[0]?.identifier ?? null;
    return all.find(touch => touch.identifier === primary);
  }
  function sendTouches(event, phase) {
    for (const touch of event.changedTouches) send('touch', touch.identifier, phase, ...place(touch), touch.force);
  }
  listen(canvas, 'touchstart', event => {
    for (const touch of event.changedTouches) touches.add(touch.identifier);
    const main = mainTouch(event);
    if (main) send('pointer_button', ...place(main), 0, true, modifiers);
    sendTouches(event, 0);
    take(event);
  });
  listen(document, 'touchmove', event => {
    const main = mainTouch(event);
    if (!main || !wanted(main)) return;
    send('pointer_moved', ...place(main), modifiers);
    sendTouches(event, 1);
    take(event);
  });
  listen(document, 'touchend', event => {
    const main = mainTouch(event);
    if (main && wanted(main)) {
      send('pointer_button', ...place(main), 0, false, modifiers);
      send('pointer_gone');
      sendTouches(event, 2);
      typing.tapped();
      take(event);
    }
    for (const touch of event.changedTouches) touches.delete(touch.identifier);
  });
  listen(canvas, 'touchcancel', event => {
    sendTouches(event, 3);
    for (const touch of event.changedTouches) touches.delete(touch.identifier);
    take(event);
  });
  canvas.focus({preventScroll: true});
  updateFocus();
}

// Reports the canvas's size in device pixels now and whenever it changes.
function watchSize(canvas, send, signal) {
  function report([entry]) {
    const exact = entry?.devicePixelContentBoxSize?.[0];
    const width = exact ? exact.inlineSize : Math.round(canvas.clientWidth * devicePixelRatio);
    const height = exact ? exact.blockSize : Math.round(canvas.clientHeight * devicePixelRatio);
    send('resize', width, height, devicePixelRatio);
  }
  const observer = new ResizeObserver(report);
  try {
    observer.observe(canvas, {box: 'device-pixel-content-box'});
  } catch {
    // Safari reports only CSS sizes, so a zoom or a new screen arrives as a window resize.
    observer.observe(canvas);
    window.addEventListener('resize', () => report([]), {signal});
  }
  signal.addEventListener('abort', () => observer.disconnect());
}

// Polls controllers only while one is connected and sends them when they change.
function forwardGamepads(post, signal) {
  let polling = false;
  let last = '';
  function poll() {
    if (signal.aborted) return;
    const list = Array.from(navigator.getGamepads(), pad => pad && {
      connected: pad.connected, index: pad.index, mapping: pad.mapping, axes: [...pad.axes],
      buttons: pad.buttons.map(({pressed, value}) => ({pressed, value})),
    });
    const now = JSON.stringify(list);
    if (now !== last) post({type: 'gamepads', list});
    last = now;
    polling = list.some(Boolean);
    if (polling) requestAnimationFrame(poll);
  }
  window.addEventListener('gamepadconnected', () => {
    if (!polling) poll();
  }, {signal});
}

// Makes the worker's sound calls and reports back while anything plays.
function playRelayed(audio, post) {
  const allowed = new Set(['play', 'configure', 'seek', 'pause', 'resume', 'stop', 'stopAll', 'setVolume',
    'setSpeed', 'setLooped', 'setMaster', 'setStudioMain', 'setMuted']);
  // Sounds whose length the worker has not heard, by content hash.
  const unmeasured = new Set();
  let seq = 0;
  let timer = null;
  function report() {
    const sounds = audio.snapshot();
    const durations = Array.from(unmeasured, hash => [hash, audio.durationForHash(hash)]).filter(([, seconds]) => seconds > 0);
    for (const [hash] of durations) unmeasured.delete(hash);
    post({type: 'audio', report: {...sounds, seq, durations, at: performance.timeOrigin + performance.now()}});
    if (sounds.voices.length) return;
    unmeasured.clear();
    clearInterval(timer);
    timer = null;
  }
  return message => {
    for (const [method, ...args] of message.calls) {
      if (!allowed.has(method)) continue;
      if (method === 'play') unmeasured.add(args[2]);
      audio[method](...args);
    }
    seq = message.seq;
    timer ??= setInterval(report, 50);
  };
}

// WebKit's page process stops itself during Play when a worker draws with WebGL,
// and takes the embedding page with it (WebKitGTK 2.52 with AllowWebGLInWorkers).
// Safari, every iOS browser, WKWebView and WebKitGTK all name Apple as the vendor.
function drawsSafelyInWorkers(nav) {
  return !/^Apple/.test(nav.vendor);
}

// Starts the player in a worker, or resolves to null when this browser cannot.
// A blob worker in an opaque frame is no secure context and so has no WebGPU. A
// data worker does, where the embedding page's policy allows one.
async function backgroundPlayer(canvas, options) {
  if (self.origin === 'null') {
    const player = await workerPlayer(canvas, {...options, inline: true});
    if (player) return player;
  }
  return workerPlayer(canvas, options);
}

// Coalesce callbacks while the previous draw is busy. A callback's
// timeline timestamp may already be a refresh behind when the worker
// becomes free. Measure elapsed time at dispatch so the following frame
// doesn't count the wait twice or get an artificially tiny delta.
function scheduleFrames(draw, signal, failed) {
  let pending = false, requested = false;
  function pump() {
    if (pending || !requested || signal.aborted || document.hidden) return;
    requested = false;
    pending = true;
    draw(performance.now()).then(() => {
      pending = false;
      pump();
    }, failed);
  }
  function frame() {
    if (signal.aborted) return;
    requested = true;
    pump();
    requestAnimationFrame(frame);
  }
  requestAnimationFrame(frame);
}

// One attempt at backgroundPlayer. `on` hears what the game reports.
function workerPlayer(canvas, {script, inline, wasm, decoder, decoders, desktop, touch, audio, on}) {
  if (!script || !drawsSafelyInWorkers(navigator) || typeof Worker !== 'function' || typeof canvas.transferControlToOffscreen !== 'function') return null;
  const {promise, resolve} = Promise.withResolvers();
  const calls = new Map();
  const ended = new AbortController();
  let next = 0;
  let started = false;
  const source = inline
    ? 'data:text/javascript;charset=utf-8,' + encodeURIComponent(script)
    : URL.createObjectURL(new Blob([script], {type: 'text/javascript'}));
  let worker;
  try {
    worker = new Worker(source, {name: 'preview-player'});
  } catch {
    URL.revokeObjectURL(source);
    return null;
  }
  const post = (data, transfer = []) => worker.postMessage(data, transfer);
  function close() {
    clearTimeout(silent);
    ended.abort();
    typing?.field.remove();
    worker.terminate();
    URL.revokeObjectURL(source);
  }
  function giveUp() {
    close();
    resolve(null);
  }
  function broke(event) {
    event.preventDefault?.();
    if (!started) return giveUp();
    close();
    on.crash();
  }
  // A browser that refuses the worker quietly still gets a player.
  const silent = setTimeout(giveUp, 10_000);
  function call(type, data, transfer) {
    const {promise: answer, resolve: done, reject: failed} = Promise.withResolvers();
    calls.set(++next, {done, failed});
    post({...data, type, id: next}, transfer);
    return answer;
  }
  async function start() {
    const surface = canvas.transferControlToOffscreen();
    const renderer = await call('start', {
      canvas: surface, wasm, decoder, decoders, desktop, touch, search: location.search,
    }, [surface]);
    started = true;
    scheduleFrames(time => call('frame', {time}), ended.signal, broke);
    const send = (name, ...args) => post({type: 'input', name, args});
    installPointerLock(canvas, (x, y) => post({type: 'turn', x, y}), () => post({type: 'unlocked'}), ended.signal);
    watchSize(canvas, send, ended.signal);
    typing = textField(canvas, send);
    forwardInput(canvas, typing, send, ended.signal);
    forwardGamepads(post, ended.signal);
    document.addEventListener('visibilitychange', () => post({type: 'visible', on: !document.hidden}), {signal: ended.signal});
    post({type: 'visible', on: !document.hidden});
    return {
      renderer,
      load: (name, bytes, assetReplies) => call('load', {name, bytes, assetReplies}, [bytes]),
      addAssets: (count, bytes) => call('addAssets', {count, bytes}, [bytes]),
      play: restart => call('play', {restart}),
      stop: () => call('stop'),
      quality: level => call('quality', {level}),
      observe: () => call('observe'),
      act: action => call('act', {action}),
      halt: () => post({type: 'halt'}),
      destroy: close,
    };
  }
  const relay = playRelayed(audio, post);
  let typing;
  worker.onerror = broke;
  worker.onmessageerror = broke;
  worker.onmessage = ({data}) => {
    switch (data.type) {
      case 'alive':
        clearTimeout(silent);
        // Never trade the page's WebGPU for WebGL2. The engine picks one by what it finds.
        if (data.supported && (data.gpu || !navigator.gpu)) start().then(resolve, giveUp);
        else giveUp();
        break;
      case 'done': {
        const waiting = calls.get(data.id);
        calls.delete(data.id);
        if (data.failed) waiting?.failed(data.error);
        else waiting?.done(data.result);
        break;
      }
      case 'gpuLost':
        console.warn('The game lost its GPU:', data.detail);
        if (!started) return giveUp();
        close();
        // Whatever the worker still owed, the player that takes over has done.
        on.gpuLost().then(() => { for (const {done} of calls.values()) done(); });
        break;
      case 'audio': relay(data); break;
      case 'lock': window.__rswSetPointerLock?.(data.on); break;
      case 'cursor': canvas.style.cursor = data.name; break;
      case 'typing': typing?.show(data.place, data.another); break;
      case 'copy': navigator.clipboard?.writeText(data.text).catch(() => {}); break;
      case 'crash': broke(data); break;
      default: on[data.type]?.(data);
    }
  };
  return promise;
}
