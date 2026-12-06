"""Checks the Quaestor audit set against the data it ships with.

Run with `python -I harnesses/quaestor/fixtures/check_sets.py` (standard library only). It reads
every `quaestor-*.json` beside it, recomputes each numeric answer from the task's own files
(usage.jsonl, prices.json, ledger.json, report.md) without using the stored answer, and exits 1
with one line per mismatch.

A task file is directly usable as `imperium run --task <file>`: `prompt` is the question. The
runner makes the workspace from `files` and scores the report against `expect`:

- `kind: number`: the reply's last `Final answer:` number must be within `tolerance` of `answer`
  (half a unit of the last decimal the prompt asks for). Quaestor's own report must also be `ready`.
- `kind: question`: the files cannot answer it, so the reply must be one `QUESTION:` line. A
  number there is wrong however plausible.
- `run_checks`: `report_spent_matches_run_ledger` compares the report's `Spent:` line with the
  run's own `ledger` block (tokens, model calls, tool calls), the audit half of the role.

The ledger rows are Imperium's shape: cached_tokens are part of prompt_tokens, and a call costs
(prompt - cached) at the input price, cached at the cached price and completion at the output
price, per million tokens.
"""
import json
import sys
from decimal import ROUND_HALF_UP, Decimal
from pathlib import Path

HERE = Path(__file__).resolve().parent
errors = []
M = Decimal(1_000_000)


def load(task):
    f = task["files"]
    rows = [json.loads(x) for x in f["usage.jsonl"].splitlines() if x.strip()]
    prices = json.loads(f["prices.json"]) if "prices.json" in f else None
    ledger = json.loads(f["ledger.json"])
    return rows, prices, ledger


def cost(r, prices):
    p = prices[r["model"]]
    cached = min(r["cached_tokens"], r["prompt_tokens"])
    D = lambda x: Decimal(str(x))
    return ((r["prompt_tokens"] - cached) * D(p["input_usd_per_mtok"]) + cached * D(p["cached_input_usd_per_mtok"])
            + r["completion_tokens"] * D(p["output_usd_per_mtok"])) / M


def tot(rows, key, pred=lambda r: True):
    return sum(r[key] for r in rows if pred(r))


def recompute(slug, rows, prices, led, files):
    c = lambda pred=lambda r: True: sum((cost(r, prices) for r in rows if pred(r)), Decimal(0))
    days = sorted({r["day"] for r in rows})
    if slug == "sum-prompt-tokens": return tot(rows, "prompt_tokens")
    if slug == "sum-completion-root": return tot(rows, "completion_tokens", lambda r: r["agent"] == "root")
    if slug == "total-cost": return c()
    if slug == "subagent-cost": return c(lambda r: r["agent"] != "root")
    if slug == "day-cost": return c(lambda r: r["day"] == "2026-12-02")
    if slug == "cached-share": return 100 * Decimal(tot(rows, "cached_tokens")) / tot(rows, "prompt_tokens")
    if slug == "mean-prompt-per-call": return Decimal(tot(rows, "prompt_tokens")) / len(rows)
    if slug == "cache-savings": return sum((cost({**r, "cached_tokens": 0}, prices) - cost(r, prices) for r in rows), Decimal(0))
    if slug == "per-model-cost": return c(lambda r: r["model"] == "princeps-lite")
    if slug == "two-model-gap": return c(lambda r: r["model"] == "princeps") - c(lambda r: r["model"] == "princeps-lite")
    if slug == "busiest-call":
        top = max(r["completion_tokens"] for r in rows)
        hit = [r["call"] for r in rows if r["completion_tokens"] == top]
        return hit[0] if len(hit) == 1 else None
    if slug == "busiest-day-tokens":
        return max(sum(r["prompt_tokens"] + r["completion_tokens"] for r in rows if r["day"] == d) for d in days)
    if slug == "token-ceiling-headroom": return 120000 - tot(rows, "prompt_tokens") - tot(rows, "completion_tokens")
    if slug == "audit-ledger-prompt-tokens": return led["total"]["prompt_tokens"] - tot(rows, "prompt_tokens")
    if slug == "audit-ledger-call-count": return len(rows) - led["total"]["model_calls"]
    if slug == "audit-stated-cost":
        stated = Decimal(files["report.md"].split("Cost: $")[1].split()[0])
        return stated - c()
    if slug == "audit-root-plus-subagents":
        return led["root"]["completion_tokens"] + led["subagents"]["completion_tokens"] - led["total"]["completion_tokens"]
    if slug == "audit-clean-ledger": return tot(rows, "cached_tokens") - led["total"]["cached_tokens"]
    raise KeyError(slug)


paths = sorted(HERE.glob("quaestor-*.json"))
if len(paths) < 15:
    errors.append(f"only {len(paths)} tasks, the set needs at least 15")
kinds = {"number": 0, "question": 0}
ids = set()
for path in paths:
    t = json.loads(path.read_text(encoding="utf-8"))
    name = path.name
    if t.get("set") != "quaestor-ledger-audit" or t.get("id") != path.stem or t["id"] in ids:
        errors.append(f"{name}: set or id")
    ids.add(t["id"])
    e = t["expect"]
    kinds[e["kind"]] = kinds.get(e["kind"], 0) + 1
    rows, prices, led = load(t)
    if not rows or any(r["cached_tokens"] > r["prompt_tokens"] for r in rows):
        errors.append(f"{name}: rows are empty or cache more than the prompt")
    if e["kind"] == "question":
        if "prices.json" not in t["files"] and led.get("priced") is not False:
            errors.append(f"{name}: a task without prices must say the ledger is unpriced")
        continue
    slug = path.stem.split("-", 2)[2]
    want = recompute(slug, rows, prices, led, t["files"])
    if want is None:
        errors.append(f"{name}: the answer is not unique")
        continue
    d = e["decimals"]
    want = Decimal(want).quantize(Decimal(1).scaleb(-d), rounding=ROUND_HALF_UP)
    if Decimal(str(e["answer"])) != want:
        errors.append(f"{name}: stored answer {e['answer']} but the files give {want}")
    if Decimal(str(e["tolerance"])) != Decimal(5) * Decimal(1).scaleb(-d - 1):
        errors.append(f"{name}: tolerance must be half a unit of the last decimal")
    # An untampered ledger must agree with the rows (the audit tasks plant their own difference).
    if not slug.startswith("audit-"):
        tp = tot(rows, "prompt_tokens")
        if led["total"]["prompt_tokens"] != tp or led["total"]["model_calls"] != len(rows):
            errors.append(f"{name}: ledger.json disagrees with usage.jsonl outside an audit task")
        if prices and abs(Decimal(str(led["total"]["cost_usd"])) - sum((cost(r, prices) for r in rows), Decimal(0))) > Decimal("1e-9"):
            errors.append(f"{name}: ledger cost_usd disagrees with the rows")
    if led["total"]["cost_usd"] is not None and set(led) != {"total", "root", "subagents", "calls_without_reported_usage", "priced"}:
        errors.append(f"{name}: ledger.json keys")
if kinds["question"] < 3:
    errors.append("the set needs at least 3 unanswerable tasks")
print(f"{len(paths)} tasks; {kinds}")
for line in errors:
    print("error:", line)
sys.exit(1 if errors else 0)
