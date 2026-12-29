// The page's half of a player that runs in a worker: it forwards input, plays
// sound and reports the canvas's size. None of it waits for the game, so loading
// a place never holds this page or a Chat that shares its thread.

// The host gives the frame the keyboard. A new canvas may take it from
// the frame's body, never from the host or a text field.
function focusPlayerCanvas(canvas) {
  if (document.hasFocus() && document.activeElement === document.body) canvas.focus({preventScroll: true});
}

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
        if (document.hasFocus()) canvas.focus({preventScroll: true});
        else field.blur();
        return;
      }
      const [x, y] = place;
      field.style.left = `${canvas.offsetLeft + Math.max(0, Math.min(x, canvas.clientWidth))}px`;
      field.style.top = `${canvas.offsetTop + Math.max(0, Math.min(y, canvas.clientHeight))}px`;
      if (document.activeElement === canvas && document.hasFocus()) field.focus({preventScroll: true});
    },
  };
}

// Sends each finger on the canvas to the game by itself, from where it lands
// until it lifts or something takes it away. `touch` is the player's.
// Listens before anything on the page does: a browser reports a finger as a
// pointer too, and there a second finger's tap presses and releases the first's.
function forwardTouches(canvas, touch, signal) {
  // Where each finger is, by its identifier.
  const fingers = new Map();
  // The finger that also acts as the mouse for as long as it stays down.
  let main = null;
  function place({clientX, clientY, force}) {
    const box = canvas.getBoundingClientRect();
    return [clientX - box.left, clientY - box.top, force];
  }
  // `phase` is as WorkerPreview.touch takes it.
  const tell = (id, phase) => touch(id, phase, ...fingers.get(id), id === main);
  function letGo(id, phase) {
    tell(id, phase);
    fingers.delete(id);
    if (id === main) main = null;
  }
  // Safari can take a finger without a word when a call comes in, the phone
  // turns or the page goes away. What still touches the glass counts again
  // once it is lifted and put down.
  function letGoOfAll() {
    for (const id of [...fingers.keys()]) letGo(id, 3);
  }
  function listen(type, handler) {
    window.addEventListener(type, event => {
      if (event.target !== canvas) return;
      handler(Array.from(event.changedTouches).filter(finger => finger.target === canvas), event);
      event.stopPropagation();
      if (event.cancelable) event.preventDefault();
    }, {capture: true, passive: false, signal});
  }
  // Where a pen touches like a finger (Apple Pencil, a phone's stylus), its
  // pointerdown is followed at once by a touchstart, and the touch is what counts.
  // Elsewhere it has pointer events alone and is a mouse. So its events wait for
  // that moment. A pen's list is null once it is a touch.
  const pens = new Map();
  const replayed = new WeakSet();
  function drawWithPen(event) {
    if (replayed.has(event)) return;
    const {type, pointerId} = event;
    if (type === 'pointerdown' && !pens.has(pointerId)) {
      pens.set(pointerId, []);
      setTimeout(() => {
        const waiting = pens.get(pointerId);
        if (!waiting) return;
        pens.delete(pointerId);
        for (const each of waiting) {
          const again = new PointerEvent(each.type, each);
          replayed.add(again);
          canvas.dispatchEvent(again);
        }
      });
    }
    if (!pens.has(pointerId)) return;
    event.stopPropagation();
    const waiting = pens.get(pointerId);
    if (waiting) waiting.push(event);
    else if (type === 'pointerup' || type === 'pointercancel') pens.delete(pointerId);
  }
  listen('touchstart', (landed, event) => {
    for (const id of pens.keys()) pens.set(id, null);
    // A browser can lose the end of a touch and use its identifier again.
    const known = new Set(Array.from(event.touches, finger => finger.identifier));
    for (const {identifier} of landed) known.delete(identifier);
    for (const id of [...fingers.keys()]) if (!known.has(id)) letGo(id, 3);
    for (const finger of landed) {
      main ??= finger.identifier;
      fingers.set(finger.identifier, place(finger));
      tell(finger.identifier, 0);
    }
  });
  const held = finger => fingers.has(finger.identifier);
  listen('touchmove', moved => {
    for (const finger of moved.filter(held)) {
      fingers.set(finger.identifier, place(finger));
      tell(finger.identifier, 1);
    }
  });
  listen('touchend', lifted => {
    for (const finger of lifted.filter(held)) {
      fingers.set(finger.identifier, place(finger));
      letGo(finger.identifier, 2);
    }
    // Safari opens its keyboard only for a focus made during a tap.
    const field = document.activeElement;
    if (field?.localName === 'input') field.blur();
    (field?.localName === 'input' ? field : canvas).focus({preventScroll: true});
  });
  listen('touchcancel', taken => {
    for (const finger of taken.filter(held)) letGo(finger.identifier, 3);
  });
  for (const type of ['pointerdown', 'pointermove', 'pointerup', 'pointercancel']) {
    window.addEventListener(type, event => {
      if (event.target !== canvas) return;
      if (event.pointerType === 'touch') event.stopPropagation();
      else if (event.pointerType === 'pen') drawWithPen(event);
    }, {capture: true, signal});
  }
  for (const type of ['blur', 'pagehide', 'orientationchange']) window.addEventListener(type, letGoOfAll, {signal});
  window.screen?.orientation?.addEventListener('change', letGoOfAll, {signal});
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) letGoOfAll();
  }, {signal});
}

// Sends the DOM's other input to the worker as calls on its WorkerPreview.
function forwardInput(canvas, typing, send, signal) {
  // The same bits as `modifiers` in the web crate's src/preview/worker.rs.
  const held = event => (event.altKey ? 1 : 0) | (event.ctrlKey ? 2 : 0) | (event.shiftKey ? 4 : 0) | (event.metaKey ? 8 : 0);
  const pressed = new Set();
  let modifiers = 0;
  let focused = false;
  function place({clientX, clientY}) {
    const box = canvas.getBoundingClientRect();
    return [clientX - box.left, clientY - box.top];
  }
  // A drag keeps reporting outside the canvas until it ends.
  const wanted = ({clientX, clientY}) => pressed.size > 0 ||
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
    pressed.clear();
    send('focus', now);
  }
  // Moving between the canvas and the text field blurs one before it focuses the other.
  const settleFocus = () => queueMicrotask(updateFocus);
  for (const target of [canvas, typing.field]) {
    listen(target, 'focus', settleFocus);
    listen(target, 'blur', settleFocus);
  }
  // A key that reaches the body came before this page heard that it has the
  // keyboard (preview.js then focuses the canvas). It belongs to the game too.
  listen(document, 'keydown', event => {
    if (event.target !== document.body) return;
    canvas.focus({preventScroll: true});
    updateFocus();
  });
  for (const target of [canvas, typing.field, document]) {
    const elsewhere = event => target === document && event.target !== document.body;
    listen(target, 'keydown', event => {
      if (elsewhere(event)) return;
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
      if (elsewhere(event)) return;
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
  listen(document, 'pointercancel', event => {
    if (!pressed.size) return;
    // No click: move farther than a click may, then let go.
    const [x, y] = place(event);
    send('pointer_moved', x, y - 20, modifiers);
    for (const button of pressed) send('pointer_button', x, y - 20, button, false, modifiers);
    pressed.clear();
  });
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
  focusPlayerCanvas(canvas);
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

// Polls controllers only while one is connected and sends them when they change. By
// the clock, not once per picture: a slow page would miss a button pressed in between.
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
    if (polling) setTimeout(poll, 8);
  }
  window.addEventListener('gamepadconnected', () => {
    if (!polling) poll();
  }, {signal});
}

// Turns motors: a controller's by its index, the device's own with none. The
// levels (0 to 1: large, small, left and right trigger) hold until the next
// call. Browsers end every effect by themselves, so a level that holds is
// played again. Safari on iPhone has no vibration for pages. Only between
// `start` and `stop`: a stopped game's last call may arrive late.
function playHaptics(signal) {
  const LASTS = 1000;
  const motors = new Map();
  let timer = null;
  let playing = false;
  function play(pad, [large, small, left, right]) {
    if (pad === null) {
      // The device's motor only turns on and off: a weaker level is on for
      // less of every 40 ms (our estimate).
      const on = Math.round(large * 40);
      navigator.vibrate?.(on ? Array.from({length: LASTS / 20}, (_, i) => (i % 2 ? 40 - on : on)) : 0);
      return;
    }
    const actuator = navigator.getGamepads()[pad]?.vibrationActuator;
    const kind = (left || right) && actuator?.effects?.includes('trigger-rumble') ? 'trigger-rumble' : 'dual-rumble';
    const quiet = !(large || small || left || right);
    const played = quiet ? actuator?.reset?.() : actuator?.playEffect?.(kind, {
      duration: LASTS, strongMagnitude: large, weakMagnitude: small, leftTrigger: left, rightTrigger: right,
    });
    // (a controller that is just unplugged, or without motors)
    played?.catch(() => {});
  }
  function turn(pad, levels) {
    if (!playing) return;
    const steps = Array.from(levels, level => Math.round(level * 20) / 20);
    const before = motors.get(pad);
    if (steps.every((level, i) => level === (before?.[i] ?? 0))) return;
    if (steps.some(Boolean)) motors.set(pad, steps);
    else motors.delete(pad);
    if (!document.hidden) play(pad, steps);
    if (!motors.size) {
      clearInterval(timer);
      timer = null;
    }
    timer ??= motors.size ? setInterval(() => {
      if (!document.hidden) for (const [index, held] of motors) play(index, held);
    }, LASTS * 0.8) : null;
  }
  function stop() {
    for (const pad of [...motors.keys()]) turn(pad, [0, 0, 0, 0]);
    playing = false;
  }
  document.addEventListener('visibilitychange', () => {
    for (const [pad, held] of motors) play(pad, document.hidden ? [0, 0, 0, 0] : held);
  }, {signal});
  signal.addEventListener('abort', stop);
  return {turn, stop, start() { playing = true; }};
}

// Makes the worker's sound calls and reports back while anything plays.
function playRelayed(audio, post) {
  const allowed = new Set(['play', 'configure', 'seek', 'pause', 'resume', 'stop', 'cut', 'stopAll', 'setVolume',
    'setSpeed', 'setLooped', 'setMaster', 'setStudioMain', 'setMuted', 'setRoom', 'graph', 'graphQueued', 'decode']);
  // Sounds whose length the worker has not heard, by content hash.
  const unmeasured = new Set();
  let seq = 0;
  let timer = null;
  function report() {
    const sounds = audio.snapshot();
    const durations = Array.from(unmeasured, hash => [hash, audio.durationForHash(hash)]).filter(([, seconds]) => seconds > 0);
    for (const [hash] of durations) unmeasured.delete(hash);
    const samples = sounds.decoded.flatMap(([, , channels]) => channels.map(channel => channel.buffer));
    post({type: 'audio', report: {...sounds, seq, durations, at: performance.timeOrigin + performance.now()}}, samples);
    if (sounds.busy) return;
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

// How many workers join the simulation's own for the Actors' parallel phases.
// The renderer and this page keep a core each. Each worker costs a Luau VM a side.
const CREW_HANDS = 7;
function crewHands() {
  return Math.min(CREW_HANDS, (navigator.hardwareConcurrency ?? 1) - 3);
}

// Starts the simulation of a place with Actors in the player's build that
// shares its memory between workers. Resolves to the bridge's port and `stop`,
// or to null where it cannot start: the ordinary simulation takes the place.
// The page starts every worker itself, because one that fails must be heard
// while the simulation waits for it.
async function openCrew(file, lost) {
  const workers = [];
  let source;
  function stop() {
    for (const worker of workers) {
      worker.onmessage = worker.onerror = worker.onmessageerror = null;
      worker.terminate();
    }
    URL.revokeObjectURL(source);
  }
  try {
    const crew = await file();
    if (!crew) return null;
    const start = 4 + new DataView(await crew.slice(0, 4).arrayBuffer()).getUint32(0, true);
    const glue = classicGlue(await crew.slice(4, start).text());
    if (!glue) return null;
    source = URL.createObjectURL(new Blob([crewWorkerScript(glue)], {type: 'text/javascript'}));
    const {port1, port2} = new MessageChannel();
    const {promise, resolve, reject} = Promise.withResolvers();
    let failed = reject;
    function startWorker(name, data, transfer) {
      const worker = new Worker(source, {name});
      worker.onerror = worker.onmessageerror = event => {
        event.preventDefault();
        failed(event);
      };
      try {
        worker.postMessage(data, transfer);
      } catch (error) {
        worker.terminate();
        throw error;
      }
      workers.push(worker);
      return worker;
    }
    const hands = crewHands();
    const simulation = startWorker('preview-simulation', {wasm: crew.slice(start), hands, port: port2}, [port2]);
    simulation.onmessage = ({data}) => resolve(data);
    const shared = await promise;
    failed = lost;
    // Give the bridge its port immediately. The first parallel phase asks
    // for workers later and runs its jobs itself until they arrive.
    simulation.onmessage = ({data}) => {
      if (data !== 'parallel') return;
      simulation.onmessage = null;
      try {
        for (let i = 0; i < hands; ++i) startWorker('preview-actors', shared, []);
      } catch (error) {
        console.warn('Could not start an Actor worker', error);
      }
    };
    return {port: port1, stop};
  } catch {
    stop();
    return null;
  }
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
function scheduleFrames(draw, signal, failed, overlap = false, refreshed) {
  // The simulation may work on the next requested pose during a draw.
  // Keep only one such request, regardless of the display refresh rate.
  const capacity = overlap ? 2 : 1;
  let pending = 0, requested = false;
  function pump() {
    if (pending >= capacity || !requested || signal.aborted || document.hidden) return;
    requested = false;
    pending++;
    draw(performance.now()).then(() => {
      pending--;
      pump();
    }, failed);
  }
  function frame() {
    if (signal.aborted) return;
    refreshed?.();
    requested = true;
    pump();
    requestAnimationFrame(frame);
  }
  requestAnimationFrame(frame);
}

// One attempt at backgroundPlayer. `on` hears what the game reports.
function workerPlayer(canvas, {script, inline, wasm, decoder, decoders, desktop, touch, audio, crew, on}) {
  if (!script || !drawsSafelyInWorkers(navigator) || typeof Worker !== 'function' || typeof canvas.transferControlToOffscreen !== 'function') return null;
  const {promise, resolve} = Promise.withResolvers();
  const calls = new Map();
  const ended = new AbortController();
  // Of the canvas in use.
  let shown = new AbortController();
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
    leaveCanvas();
    audio.hold?.(false);
    worker.terminate();
    stopCrew?.();
    URL.revokeObjectURL(source);
  }
  function giveUp(why) {
    on.note(reasonOf('start', why ?? 'The worker did not start.'));
    close();
    resolve(null);
  }
  function broke(event) {
    event?.preventDefault?.();
    if (!started) return giveUp(event);
    close();
    on.crash(reasonOf('player', event?.type === 'messageerror' ? 'A message could not be read.' : event));
  }
  // A browser that refuses the worker quietly still gets a player.
  const silent = setTimeout(giveUp, 10_000, 'The worker did not answer.');
  function call(type, data, transfer) {
    const {promise: answer, resolve: done, reject: failed} = Promise.withResolvers();
    calls.set(++next, {done, failed});
    post({...data, type, id: next}, transfer);
    return answer;
  }
  const send = (name, ...args) => post({type: 'input', name, args});
  // Everything that listens to one canvas or belongs over it.
  function useCanvas() {
    const {signal} = shown = new AbortController();
    installPointerLock(canvas, (x, y) => post({type: 'turn', x, y}), () => post({type: 'unlocked'}), signal);
    watchSize(canvas, send, signal);
    typing = textField(canvas, send);
    forwardTouches(canvas, (...finger) => send('touch', ...finger), signal);
    forwardInput(canvas, typing, send, signal);
  }
  function leaveCanvas() {
    shown.abort();
    typing?.field.remove();
  }
  // The waiting game goes on, on `fresh`.
  async function resume(fresh, {place, assets, webgl}) {
    leaveCanvas();
    canvas = fresh;
    const surface = canvas.transferControlToOffscreen();
    await call('reopen', {canvas: surface, webgl}, [surface]);
    if (canvas !== fresh) return;
    useCanvas();
    await call('rejoin', {place, assets});
  }
  async function start() {
    const surface = canvas.transferControlToOffscreen();
    const {renderer, shared} = await call('start', {
      canvas: surface, wasm, decoder, decoders, desktop, touch, search: location.search, crew: !!crew,
    }, [surface]);
    started = true;
    scheduleFrames(time => call('frame', {time}), ended.signal, broke, !shared,
      // Even while no frame can be asked for: it tells how long the GPU takes.
      () => post({type: 'refresh', at: performance.timeOrigin + performance.now()}));
    useCanvas();
    forwardGamepads(post, ended.signal);
    haptics = playHaptics(ended.signal);
    document.addEventListener('visibilitychange', () => post({type: 'visible', on: !document.hidden}), {signal: ended.signal});
    post({type: 'visible', on: !document.hidden});
    return {
      renderer,
      layout: shared ? 'worker-together' : 'worker-apart',
      load: (name, bytes, assetReplies) => call('load', {name, bytes, assetReplies}, [bytes]),
      useCrew: input => call('useCrew', input),
      addAssets: (count, bytes) => call('addAssets', {count, bytes}, [bytes]),
      play(restart) {
        haptics.start();
        return call('play', {restart});
      },
      stop: () => call('stop'),
      quality: level => call('quality', {level}),
      observe: () => call('observe'),
      act: action => call('act', {action}),
      halt: () => post({type: 'halt'}),
      destroy: close,
    };
  }
  async function startCrew() {
    const opened = await openCrew(crew, broke);
    if (ended.signal.aborted) return opened?.stop();
    stopCrew = opened?.stop;
    post({type: 'crew', port: opened?.port}, opened ? [opened.port] : []);
  }
  const relay = playRelayed(audio, post);
  let haptics;
  let typing;
  let stopCrew;
  worker.onerror = broke;
  worker.onmessageerror = broke;
  worker.onmessage = ({data}) => {
    switch (data.type) {
      case 'probing':
        // The browser launched the worker. Keep the canvas until the result.
        clearTimeout(silent);
        break;
      case 'alive':
        clearTimeout(silent);
        // Never trade the page's WebGPU for WebGL2. The engine picks one by what it finds.
        if (data.supported && (data.gpu || !navigator.gpu)) start().then(resolve, giveUp);
        else giveUp('The worker cannot draw as well as the page.');
        break;
      case 'done': {
        const waiting = calls.get(data.id);
        calls.delete(data.id);
        if (data.failed) waiting?.failed(data.error);
        else waiting?.done(data.result);
        break;
      }
      case 'gpuLost':
      case 'fault': {
        if (data.type === 'gpuLost') console.warn('The game lost its GPU:', data.detail);
        if (!started) return giveUp(data.detail);
        if (data.kept) {
          leaveCanvas();
          haptics.stop();
          void on[data.type](data, async (...next) => {
            await resume(...next);
            haptics.start();
          });
          break;
        }
        close();
        // Whatever the worker still owed, the player that takes over has done.
        on[data.type](data).then(() => { for (const {done} of calls.values()) done(); });
        break;
      }
      case 'hold': audio.hold(data.on); break;
      case 'audio': relay(data); break;
      case 'crew': void startCrew(); break;
      case 'haptics': haptics?.turn(data.pad, data.levels); break;
      case 'stopped':
        haptics?.stop();
        on.stopped(data);
        break;
      case 'lock': window.__rswSetPointerLock?.(data.on, data.held); break;
      case 'cursor': canvas.style.cursor = data.name; break;
      case 'typing': typing?.show(data.place, data.another); break;
      case 'copy': navigator.clipboard?.writeText(data.text).catch(() => {}); break;
      case 'crash': broke(data.reason); break;
      default: on[data.type]?.(data);
    }
  };
  return promise;
}
