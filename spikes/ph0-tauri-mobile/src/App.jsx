import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

// D2's CSP must stop the page itself from reaching the network: both probes below must raise a
// securitypolicyviolation. The Rust core owns the real link.
const violations = [];
document.addEventListener("securitypolicyviolation", (e) => {
  violations.push(`${e.effectiveDirective || e.violatedDirective} ${e.blockedURI}`);
});

async function probeFetch() {
  try {
    await fetch("https://example.com/ph0-csp-probe", { cache: "no-store" });
    return false;
  } catch {
    return true;
  }
}

function probeWebSocket() {
  return new Promise((resolve) => {
    let ws;
    try {
      ws = new WebSocket("wss://127.0.0.1:8443/");
    } catch {
      resolve(true); // CSP blocks the constructor synchronously in some engines
      return;
    }
    const done = (blocked) => {
      try {
        ws.close();
      } catch {}
      resolve(blocked);
    };
    ws.onopen = () => done(false);
    ws.onerror = () => done(true);
    setTimeout(() => done(true), 5000);
  });
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export default function App() {
  const [results, setResults] = useState(null);
  const [error, setError] = useState(null);
  const started = useRef(false);

  useEffect(() => {
    if (started.current) return; // StrictMode double-invokes effects in dev
    started.current = true;
    (async () => {
      try {
        const pingReply = await invoke("ping", { msg: "ph0" });
        const fetchBlocked = await probeFetch();
        const wsBlocked = await probeWebSocket();
        await sleep(500); // let violation events arrive
        const page = {
          rendered: document.getElementById("ph0-title") !== null,
          userAgent: navigator.userAgent,
          location: String(window.location),
          pingReply,
          cspViolations: [...violations],
          fetchBlocked,
          wsBlocked,
        };
        setResults(await invoke("run_selftest", { page }));
      } catch (e) {
        setError(String(e));
      }
    })();
  }, []);

  const items = results
    ? ["a_render", "b_command_csp", "c_wss_pin", "d_credential", "e_plugins", "f_crypto"]
    : [];
  return (
    <main>
      <h1 id="ph0-title">PH/0 Tauri mobile spike</h1>
      {!results && !error && <p>running self-test...</p>}
      {error && <p className="fail">error: {error}</p>}
      <ul>
        {items.map((k) => (
          <li key={k} className={results[k]?.pass ? "pass" : "fail"}>
            {k}: {results[k]?.pass ? "PASS" : "FAIL"}
          </li>
        ))}
      </ul>
      {results && <pre>{JSON.stringify(results, null, 1)}</pre>}
    </main>
  );
}
