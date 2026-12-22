import { useEffect } from "react";

import { reportReady } from "./ready";

export function App() {
  useEffect(() => {
    void reportReady().catch(() => {
      // The smoke jobs notice the missing log line; the page has nothing else to do about it.
    });
  }, []);

  return (
    <main>
      <h1>Imperium</h1>
      <p>Phone app shell. Pairing and approvals arrive in later releases.</p>
    </main>
  );
}
