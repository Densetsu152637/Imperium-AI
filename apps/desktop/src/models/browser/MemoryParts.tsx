// The memory strip and its controls, and a quantisation's compatibility line.

import { Select } from "../../components/Select";
import { KV_TYPES, compatibility, contextText, memoryStrip, type KvType, type VariantEstimate } from "./browserModel";

/** The memory strip's words, for the chosen (or, in the menu, the highlighted) quantisation. */
export function MemoryStrip({ weights, estimate, context, kvType, name }: { weights: number; estimate: VariantEstimate; context: number; kvType: KvType; name: string }) {
  return (
    <p className="model-browser-memory" aria-label={`Memory of ${name}`}>
      {memoryStrip(weights, estimate, context, kvType)}
    </p>
  );
}

/** The context slider (2K up to the trained context) and the KV cache type. */
export function MemoryControls({
  steps,
  stepIndex,
  kvType,
  onContext,
  onKvType,
}: {
  steps: number[];
  stepIndex: number;
  kvType: KvType;
  onContext: (index: number) => void;
  onKvType: (type: KvType) => void;
}) {
  return (
    <span className="model-browser-controls">
      <label className="model-browser-context">
        <span>
          Context <strong>{contextText(steps[stepIndex])}</strong>
        </span>
        <input
          type="range"
          min={0}
          max={steps.length - 1}
          step={1}
          value={stepIndex}
          aria-label="Context length"
          aria-valuetext={`${contextText(steps[stepIndex])} tokens`}
          onChange={(event) => onContext(Number(event.target.value))}
        />
      </label>
      <Select aria-label="KV cache type" size="small" value={kvType} onChange={(value) => onKvType(value as KvType)} options={KV_TYPES} />
    </span>
  );
}

/** A quantisation's compatibility line: an icon and words in the fit's colour. */
export function Compatibility({ estimate }: { estimate: VariantEstimate }) {
  const { tone, text } = compatibility(estimate.fit, estimate.moeLayers);
  return (
    <span className={`model-compat tone-${tone}`}>
      <span className="model-compat-dot" aria-hidden="true" />
      {text}
    </span>
  );
}
