/// <reference lib="deno.ns" />
// A headless Chromium driven over the DevTools protocol, with Deno's own WebSocket: no driver
// library. Only what the Up next measurement uses: open a page, evaluate in it, press a key.

/** A running headless Chromium and the one page it opened. Close it to stop the browser and remove its profile. */
export interface Browser {
  page: Page;
  close(): Promise<void>;
}

/** The DevTools session of one page. */
export interface Page {
  /** Send a protocol command; its result, or a throw with the protocol's error. */
  send(method: string, params?: Record<string, unknown>): Promise<Record<string, unknown>>;
  /** Evaluate `expression` in the page, awaiting a promise; the value, or a throw with the page's exception. */
  evaluate<T>(expression: string): Promise<T>;
}

/**
 * Start `binary` headless with a fresh profile in a temporary directory (removed on close), at a
 * desktop window size. It runs in its own process group, so a Ctrl-C at the terminal reaches only
 * the harness, which then cuts off the page call under way, closes the browser and puts the queue back.
 */
export async function launch(binary: string, started: (close: () => Promise<void>) => void = () => {}): Promise<Browser> {
  const profileDir = await Deno.makeTempDir({ prefix: "mdma-measure-chromium-" });
  const command = new Deno.Command(binary, {
    args: [
      "--headless=new",
      "--remote-debugging-port=0",
      "--user-data-dir=" + profileDir,
      "--no-first-run",
      "--no-default-browser-check",
      "--disable-extensions",
      "--mute-audio", // the page never plays, and if it did nothing would be heard here
      "--window-size=1440,900",
      // A frame as soon as one is needed, not at the next vsync: a sample ends at a paint, and must not include the wait for it.
      "--disable-frame-rate-limit",
      "--disable-gpu-vsync",
      "about:blank",
    ],
    // A clean environment: the devenv shell's LD_LIBRARY_PATH is not the browser's (and Deno
    // refuses to pass it to a restricted --allow-run). The profile is its home.
    clearEnv: true,
    env: { HOME: profileDir, PATH: Deno.env.get("PATH") ?? "/usr/bin:/bin" },
    detached: true,
    stdin: "null",
    stdout: "null",
    stderr: "piped",
  });
  let child: Deno.ChildProcess;
  try {
    child = command.spawn();
  } catch (e) {
    await removeProfile(profileDir);
    throw new Error("could not start " + binary + ": " + e);
  }
  let ws: WebSocket | null = null;
  // Idempotent, and bounded: a browser that ignores SIGTERM for 5 s gets SIGKILL. Every caller's
  // exit path runs it, so neither the browser nor its profile outlives the harness (short of a kill -9 of it).
  let closing: Promise<void> | null = null;
  const signal = (sig: Deno.Signal) => {
    try {
      child.kill(sig);
    } catch {
      /* already gone */
    }
  };
  const close = () =>
    (closing ??= (async () => {
      try {
        ws?.close();
      } catch {
        /* already closed */
      }
      signal("SIGTERM");
      let timer = 0;
      const exited = await Promise.race([child.status.then(() => true), new Promise<false>((r) => (timer = setTimeout(() => r(false), 5000)))]);
      clearTimeout(timer);
      if (!exited) {
        signal("SIGKILL");
        await child.status;
      }
      await removeProfile(profileDir);
    })());
  started(close); // before anything that may hang: the caller can close it even if launch never returns
  try {
    const endpoint = await devtoolsEndpoint(child.stderr);
    const target = await (await fetch("http://" + endpoint + "/json/new?about:blank", { method: "PUT" })).json();
    ws = new WebSocket(target.webSocketDebuggerUrl);
    const page = await session(ws);
    return { page, close };
  } catch (e) {
    await close();
    throw e;
  }
}

/** Remove the profile; Chromium's helpers may still write to it for a moment after the browser exits, so try a few times, then say so. */
async function removeProfile(dir: string): Promise<void> {
  let last: unknown = null;
  for (let i = 0; i < 20; i++) {
    try {
      await Deno.remove(dir, { recursive: true });
      return;
    } catch (e) {
      if (e instanceof Deno.errors.NotFound) return;
      last = e;
      await new Promise((r) => setTimeout(r, 250));
    }
  }
  console.error("could not remove the browser profile " + dir + ": " + last);
}

/** Read Chromium's stderr up to "DevTools listening on ws://host:port/…" and give host:port; the rest is drained so the pipe never fills. */
async function devtoolsEndpoint(stderr: ReadableStream<Uint8Array>): Promise<string> {
  const reader = stderr.getReader();
  const text = new TextDecoder();
  let seen = "";
  const deadline = setTimeout(() => reader.cancel("timeout"), 20_000);
  try {
    while (true) {
      const { value, done } = await reader.read();
      if (done) throw new Error("chromium exited before it listened for DevTools:\n" + seen.slice(-2000));
      seen += text.decode(value, { stream: true });
      const m = seen.match(/DevTools listening on ws:\/\/([^/\s]+)\//);
      if (m) {
        (async () => {
          while (!(await reader.read()).done) {
            /* drain */
          }
        })().catch(() => {});
        return m[1];
      }
    }
  } finally {
    clearTimeout(deadline);
  }
}

function session(ws: WebSocket): Promise<Page> {
  let next = 1;
  const pending = new Map<number, { ok: (v: Record<string, unknown>) => void; fail: (e: Error) => void }>();
  ws.onmessage = (ev) => {
    const msg = JSON.parse(String(ev.data));
    const p = msg.id != null ? pending.get(msg.id) : undefined;
    if (!p) return; // an event: none is listened to
    pending.delete(msg.id);
    if (msg.error) p.fail(new Error(msg.error.message + " (" + msg.error.code + ")"));
    else p.ok(msg.result);
  };
  ws.onclose = () => {
    for (const p of pending.values()) p.fail(new Error("the DevTools connection closed"));
    pending.clear();
  };
  const send = (method: string, params: Record<string, unknown> = {}) =>
    new Promise<Record<string, unknown>>((ok, fail) => {
      const id = next++;
      pending.set(id, { ok, fail });
      ws.send(JSON.stringify({ id, method, params }));
    });
  const evaluate = async <T>(expression: string): Promise<T> => {
    const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    const ex = r.exceptionDetails as { exception?: { description?: string }; text?: string } | undefined;
    if (ex) throw new Error("in the page: " + (ex.exception?.description || ex.text));
    return (r.result as { value: T }).value;
  };
  return new Promise((ok, fail) => {
    ws.onopen = () => ok({ send, evaluate });
    ws.onerror = () => fail(new Error("could not open the DevTools connection"));
  });
}

/** Press `key` (an arrow key) with Alt held, as a person does: keydown and keyup at the focused element. */
export async function altKey(page: Page, key: "ArrowUp" | "ArrowDown"): Promise<void> {
  const code = key === "ArrowUp" ? 38 : 40;
  const base = { modifiers: 1, key, code: key, windowsVirtualKeyCode: code, nativeVirtualKeyCode: code };
  await page.send("Input.dispatchKeyEvent", { type: "rawKeyDown", ...base });
  await page.send("Input.dispatchKeyEvent", { type: "keyUp", ...base });
}
