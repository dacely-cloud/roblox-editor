// What a player that never answered `ready` was doing: printed by check.mjs before it gives up.
import {loadavg, availableParallelism} from 'node:os';
import {setTimeout as pause} from 'node:timers/promises';

export async function traceStart(send, events, page, evaluate) {
  // A thread that never answers must not keep the others from being told.
  const ask = (method, params, session) =>
    Promise.race([send(method, params, session).catch(error => ({failed: error.message})), pause(5000, {failed: 'no answer in 5 s'})]);
  console.log('The player never said ready. Load', loadavg().map(value => value.toFixed(0)).join(' '), 'on', availableParallelism(), 'processors');
  console.log('Page:', await Promise.race([pause(5000, 'no answer in 5 s'), evaluate(
    'JSON.stringify({at: Math.round(performance.now()), state: document.readyState, frames: frames.length, messages, output: output.slice(-20)})',
  ).catch(error => error.message)]));

  const {targetInfos = []} = await ask('Target.getTargets');
  for (const {type, title, url} of targetInfos) console.log('Target:', type, title, url.slice(0, 100));

  const started = new Map();
  for (const {method, params} of events) {
    const {requestId, timestamp} = params;
    if (method === 'Network.requestWillBeSent') started.set(requestId, {url: params.request.url.slice(0, 100), at: timestamp, end: 'never ended', bytes: 0});
    const request = started.get(requestId);
    if (!request) continue;
    if (method === 'Network.dataReceived') request.bytes += params.dataLength;
    if (method === 'Network.loadingFinished') request.end = `ended after ${(timestamp - request.at).toFixed(1)} s`;
    if (method === 'Network.loadingFailed') request.end = `failed: ${params.errorText}`;
  }
  for (const {url, end, bytes} of started.values()) console.log('Request:', url, end, bytes, 'bytes');
  for (const {method, params} of events) {
    if (method === 'Runtime.exceptionThrown') console.log('Thrown:', params.exceptionDetails.exception?.description ?? params.exceptionDetails.text);
    if (method === 'Runtime.consoleAPICalled') console.log('Console:', params.args.map(({value, description}) => value ?? description).join(' ').slice(0, 500));
  }

  const threads = events.filter(({method, params}) => method === 'Target.attachedToTarget' && params.sessionId !== page).map(({params}) => [params.targetInfo.title || params.targetInfo.type, params.sessionId]);
  for (const [name, session] of [['page', page], ...threads]) {
    await ask('Debugger.enable', {}, session);
    const seen = events.length;
    await ask('Debugger.pause', {}, session);
    // A thread that is idle stops at the next thing it runs, and answers only after it goes on.
    void ask('Runtime.evaluate', {expression: 'performance.now()'}, session);
    await pause(1500);
    const stopped = events.slice(seen).find(({method, sessionId}) => method === 'Debugger.paused' && sessionId === session);
    console.log('Thread:', name, stopped ? '' : 'did not stop: idle, or it waits outside JavaScript');
    for (const {functionName, location} of stopped?.params.callFrames ?? []) console.log('  ', functionName || '(no name)', location.lineNumber + 1 + ':' + location.columnNumber);
    await ask('Debugger.resume', {}, session);
  }
}
