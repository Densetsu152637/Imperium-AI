// Minimal JSON Schema (2020-12 subset) validator. No dependencies.
// Supported: type, const, enum, required, properties, patternProperties, additionalProperties,
// items, prefixItems, minItems, maxItems, uniqueItems, minLength, maxLength, pattern, minimum,
// maximum, exclusiveMinimum, exclusiveMaximum, multipleOf, allOf, anyOf, oneOf, not,
// if/then/else, dependentRequired, propertyNames, local $ref (#, #/$defs/x, #/definitions/x).
// Unknown keywords (format, title, description, ...) are ignored.

function typeOf(v) {
  if (v === null) return 'null';
  if (Array.isArray(v)) return 'array';
  if (typeof v === 'number') return Number.isInteger(v) ? 'integer' : 'number';
  return typeof v;
}

function matchesType(v, t) {
  const actual = typeOf(v);
  if (t === 'number') return actual === 'number' || actual === 'integer';
  return actual === t;
}

function deepEqual(a, b) {
  if (a === b) return true;
  if (typeof a !== typeof b || a === null || b === null || typeof a !== 'object') return false;
  if (Array.isArray(a) !== Array.isArray(b)) return false;
  if (Array.isArray(a)) return a.length === b.length && a.every((x, i) => deepEqual(x, b[i]));
  const ka = Object.keys(a);
  const kb = Object.keys(b);
  return ka.length === kb.length && ka.every((k) => Object.hasOwn(b, k) && deepEqual(a[k], b[k]));
}

function resolveRef(root, ref) {
  if (ref === '#') return root;
  if (!ref.startsWith('#/')) return undefined;
  let cur = root;
  for (const raw of ref.slice(2).split('/')) {
    const key = raw.replace(/~1/g, '/').replace(/~0/g, '~');
    if (cur === null || typeof cur !== 'object' || !(key in cur)) return undefined;
    cur = cur[key];
  }
  return cur;
}

function describe(v) {
  const s = JSON.stringify(v);
  if (s === undefined) return String(v);
  return s.length > 60 ? s.slice(0, 57) + '...' : s;
}

/** Check a sub-schema one level deeper, at `path` (default: this node), sharing the root and the error list. */
const checkAt = (c, schema, value, path = c.at) => check(schema, value, path, c.root, c.errors, c.depth + 1);

/** Whether `schema` accepts `value` (no errors). */
function accepts(c, schema, value) {
  const e = [];
  check(schema, value, c.at, c.root, e, c.depth + 1);
  return e.length === 0;
}

/** type: false when the value has the wrong type (the remaining keywords are skipped). */
function typeStep(schema, value, c) {
  if (schema.type === undefined) return true;
  const types = Array.isArray(schema.type) ? schema.type : [schema.type];
  if (types.some((t) => matchesType(value, t))) return true;
  c.errors.push(`${c.at}: expected ${types.join('|')}, got ${typeOf(value)}`);
  return false;
}

function constEnumStep(schema, value, c) {
  if ('const' in schema && !deepEqual(schema.const, value)) c.errors.push(`${c.at}: must equal ${describe(schema.const)}`);
  if (Array.isArray(schema.enum) && !schema.enum.some((e) => deepEqual(e, value))) {
    c.errors.push(`${c.at}: must be one of ${schema.enum.map(describe).join(', ')}`);
  }
}

function stringStep(schema, value, c) {
  if (typeof value !== 'string') return;
  const len = [...value].length;
  if (typeof schema.minLength === 'number' && len < schema.minLength) c.errors.push(`${c.at}: shorter than ${schema.minLength} characters`);
  if (typeof schema.maxLength === 'number' && len > schema.maxLength) c.errors.push(`${c.at}: longer than ${schema.maxLength} characters (${len})`);
  if (typeof schema.pattern === 'string') {
    try {
      if (!new RegExp(schema.pattern, 'u').test(value)) c.errors.push(`${c.at}: does not match pattern ${schema.pattern}`);
    } catch {
      /* unusable pattern: ignore */
    }
  }
}

function numberStep(schema, value, c) {
  if (typeof value !== 'number') return;
  const { at, errors } = c;
  if (typeof schema.minimum === 'number' && value < schema.minimum) errors.push(`${at}: below minimum ${schema.minimum}`);
  if (typeof schema.maximum === 'number' && value > schema.maximum) errors.push(`${at}: above maximum ${schema.maximum}`);
  if (typeof schema.exclusiveMinimum === 'number' && value <= schema.exclusiveMinimum) errors.push(`${at}: must be above ${schema.exclusiveMinimum}`);
  if (typeof schema.exclusiveMaximum === 'number' && value >= schema.exclusiveMaximum) errors.push(`${at}: must be below ${schema.exclusiveMaximum}`);
  if (typeof schema.multipleOf === 'number' && schema.multipleOf > 0 && !Number.isInteger(value / schema.multipleOf)) errors.push(`${at}: not a multiple of ${schema.multipleOf}`);
}

/** uniqueItems: reports the first duplicate pair found, scanning left to right. */
function checkUnique(value, c) {
  for (let i = 0; i < value.length; i++) {
    for (let j = 0; j < i; j++) {
      if (deepEqual(value[i], value[j])) {
        c.errors.push(`${c.at}: items ${j} and ${i} are duplicates`);
        return;
      }
    }
  }
}

function arrayStep(schema, value, c) {
  if (!Array.isArray(value)) return;
  const { at, errors } = c;
  if (typeof schema.minItems === 'number' && value.length < schema.minItems) errors.push(`${at}: needs at least ${schema.minItems} item(s)`);
  if (typeof schema.maxItems === 'number' && value.length > schema.maxItems) errors.push(`${at}: has more than ${schema.maxItems} item(s) (${value.length})`);
  if (schema.uniqueItems === true) checkUnique(value, c);
  const prefix = Array.isArray(schema.prefixItems) ? schema.prefixItems : [];
  prefix.forEach((s, i) => {
    if (i < value.length) checkAt(c, s, value[i], `${at}[${i}]`);
  });
  if (schema.items !== undefined && !Array.isArray(schema.items)) {
    for (let i = prefix.length; i < value.length; i++) checkAt(c, schema.items, value[i], `${at}[${i}]`);
  }
}

/** The compiled patternProperties of a schema as [RegExp, schema] pairs; unusable patterns are ignored. */
function compilePatterns(schema) {
  const patterns = [];
  if (schema.patternProperties && typeof schema.patternProperties === 'object') {
    for (const [p, s] of Object.entries(schema.patternProperties)) {
      try {
        patterns.push([new RegExp(p, 'u'), s]);
      } catch {
        /* ignore */
      }
    }
  }
  return patterns;
}

/** One property against properties, patternProperties, additionalProperties and propertyNames. */
function checkProperty(schema, props, patterns, k, v, c) {
  const path = `${c.at}.${k}`;
  let matched = false;
  if (Object.hasOwn(props, k)) {
    matched = true;
    checkAt(c, props[k], v, path);
  }
  for (const [re, s] of patterns) {
    if (re.test(k)) {
      matched = true;
      checkAt(c, s, v, path);
    }
  }
  if (!matched && schema.additionalProperties !== undefined) {
    if (schema.additionalProperties === false) c.errors.push(`${c.at}: unexpected property "${k}"`);
    else checkAt(c, schema.additionalProperties, v, path);
  }
  if (schema.propertyNames) checkAt(c, schema.propertyNames, k, `${c.at}.<name ${k}>`);
}

function objectStep(schema, value, c) {
  if (typeOf(value) !== 'object') return;
  const props = schema.properties && typeof schema.properties === 'object' ? schema.properties : {};
  if (Array.isArray(schema.required)) {
    for (const k of schema.required) if (!Object.hasOwn(value, k)) c.errors.push(`${c.at}: missing required property "${k}"`);
  }
  const patterns = compilePatterns(schema);
  for (const [k, v] of Object.entries(value)) checkProperty(schema, props, patterns, k, v, c);
  if (schema.dependentRequired && typeof schema.dependentRequired === 'object') {
    for (const [k, deps] of Object.entries(schema.dependentRequired)) {
      if (Object.hasOwn(value, k) && Array.isArray(deps)) {
        for (const d of deps) if (!Object.hasOwn(value, d)) c.errors.push(`${c.at}: "${k}" requires "${d}"`);
      }
    }
  }
}

/** allOf, anyOf, oneOf, not and if/then/else. */
function combinatorStep(schema, value, c) {
  if (Array.isArray(schema.allOf)) schema.allOf.forEach((s) => checkAt(c, s, value));
  if (Array.isArray(schema.anyOf) && !schema.anyOf.some((s) => accepts(c, s, value))) {
    c.errors.push(`${c.at}: matches none of the allowed alternatives`);
  }
  if (Array.isArray(schema.oneOf)) {
    const n = schema.oneOf.filter((s) => accepts(c, s, value)).length;
    if (n !== 1) c.errors.push(`${c.at}: must match exactly one alternative (matched ${n})`);
  }
  if (schema.not !== undefined && accepts(c, schema.not, value)) c.errors.push(`${c.at}: matches a forbidden alternative`);
  if (schema.if !== undefined) {
    if (accepts(c, schema.if, value)) {
      if (schema.then !== undefined) checkAt(c, schema.then, value);
    } else if (schema.else !== undefined) {
      checkAt(c, schema.else, value);
    }
  }
}

/** Keyword groups in report order, built once: (schema, value, ctx) => false stops the node (type mismatch). */
const STEPS = [typeStep, constEnumStep, stringStep, numberStep, arrayStep, objectStep, combinatorStep];

/** Check `value` against `schema`, appending messages to `errors`; `at` is the value path, `root` the $ref root. */
function check(schema, value, at, root, errors, depth) {
  if (schema === true || schema === undefined || schema === null) return;
  if (schema === false) {
    errors.push(`${at}: not allowed`);
    return;
  }
  if (typeof schema !== 'object' || depth > 40) return;
  const c = { at, root, errors, depth };

  if (typeof schema.$ref === 'string') {
    const target = resolveRef(root, schema.$ref);
    if (target !== undefined) check(target, value, at, root, errors, depth + 1);
  }
  for (const step of STEPS) if (step(schema, value, c) === false) return;
}

/** Validate value against schema. Returns { valid, errors: string[] }. Paths start at "$". */
export function validate(schema, value) {
  const errors = [];
  check(schema, value, '$', schema, errors, 0);
  return { valid: errors.length === 0, errors };
}
