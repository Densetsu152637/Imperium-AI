import { useId, useState, type FormEvent } from "react";

/**
 * What the user entered to pair a computer, exactly as typed. The native side parses and checks
 * it (`PairUri` in `imperium-phone-link`): the page decides nothing about what the phone trusts.
 */
export type PairingEntry =
  | { readonly kind: "link"; readonly uri: string }
  | {
      readonly kind: "manual";
      readonly address: string;
      /** The SHA-256 of the computer's key. Manual entry always pins one. */
      readonly key: string;
      readonly code: string;
    };

interface PairingFormProps {
  /** Pairs with the computer. A rejection's message is shown to the user, so it holds no code. */
  readonly onPair: (entry: PairingEntry) => Promise<void>;
}

const ONE_TIME_FIELD = {
  autoCapitalize: "none",
  autoComplete: "off",
  autoCorrect: "off",
  spellCheck: false,
} as const;

/** Pairs a computer from the link or the details `imperium phone pair --qr` shows. */
export function PairingForm({ onPair }: PairingFormProps) {
  const id = useId();
  const [manual, setManual] = useState(false);
  const [uri, setUri] = useState("");
  const [address, setAddress] = useState("");
  const [key, setKey] = useState("");
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (busy) return;
    setBusy(true);
    setError(null);
    const entry: PairingEntry = manual
      ? { kind: "manual", address: address.trim(), key: key.trim(), code: code.trim() }
      : { kind: "link", uri: uri.trim() };
    try {
      await onPair(entry);
      // The code works once: nothing that holds it stays on the page.
      setUri("");
      setCode("");
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setBusy(false);
    }
  };

  const field = (
    name: string,
    label: string,
    value: string,
    change: (value: string) => void,
    inputMode?: "url",
  ) => (
    <p>
      <label htmlFor={`${id}-${name}`}>{label}</label>
      <input
        {...ONE_TIME_FIELD}
        id={`${id}-${name}`}
        value={value}
        onChange={(event) => change(event.target.value)}
        inputMode={inputMode}
        aria-describedby={error === null ? undefined : `${id}-error`}
        required
      />
    </p>
  );

  return (
    <form onSubmit={(event) => void submit(event)} aria-busy={busy}>
      <p>
        On the computer, run <code>imperium phone pair --qr</code>.
      </p>
      {manual ? (
        <>
          {field("address", "Address", address, setAddress, "url")}
          {field("key", "Key", key, setKey)}
          {field("code", "Code", code, setCode)}
        </>
      ) : (
        field("link", "Pairing link", uri, setUri)
      )}
      {error !== null && (
        <p id={`${id}-error`} role="alert">
          {error}
        </p>
      )}
      <button type="submit" disabled={busy}>
        {busy ? "Pairing" : "Pair"}
      </button>
      <button type="button" disabled={busy} onClick={() => setManual(!manual)}>
        {manual ? "Paste a link instead" : "Enter the details instead"}
      </button>
    </form>
  );
}
