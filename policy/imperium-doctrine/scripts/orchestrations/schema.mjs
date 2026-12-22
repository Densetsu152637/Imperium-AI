// The orchestration schema subset: object (with properties and required), array (with items), string, boolean,
// number, integer and enum. A type may be a union with null (["object", "null"]). Keywords outside the subset are
// refused in contracts, so each contract reads the same in JSON Schema and in a Ratio package. Extra object
// properties are allowed; the subset does not forbid them.
const KEYWORDS = new Set(['type', 'properties', 'required', 'items', 'enum', 'description', 'title'])
const TYPES = new Set(['object', 'string', 'boolean', 'number', 'integer', 'array'])

/** Problems with a schema written in the subset (empty when it is valid). */
export function schemaProblems(schema, path = '$') {
  if (!schema || typeof schema !== 'object' || Array.isArray(schema)) return [`${path}: schema must be an object`]
  const out = []
  for (const key of Object.keys(schema)) {
    if (!KEYWORDS.has(key)) out.push(`${path}: keyword "${key}" is outside the orchestration subset`)
  }
  if (schema.enum !== undefined) {
    if (!Array.isArray(schema.enum) || schema.enum.length === 0) out.push(`${path}: enum must be a non-empty array`)
    return out
  }
  const types = Array.isArray(schema.type) ? schema.type : [schema.type]
  if (schema.type === undefined || types.length === 0) {
    out.push(`${path}: a type (or an enum) is required`)
    return out
  }
  for (const t of types) {
    if (t !== 'null' && !TYPES.has(t)) out.push(`${path}: unknown type "${t}"`)
  }
  if (types.every((t) => t === 'null')) out.push(`${path}: a schema needs a non-null type`)
  if (schema.properties !== undefined) {
    if (!types.includes('object')) out.push(`${path}: properties need type object`)
    if (!schema.properties || typeof schema.properties !== 'object' || Array.isArray(schema.properties)) {
      out.push(`${path}: properties must be an object`)
    } else {
      for (const [name, sub] of Object.entries(schema.properties)) out.push(...schemaProblems(sub, `${path}.${name}`))
    }
  }
  if (schema.required !== undefined) {
    if (!types.includes('object')) out.push(`${path}: required needs type object`)
    if (!Array.isArray(schema.required)) out.push(`${path}: required must be an array`)
    else {
      for (const name of schema.required) {
        if (!schema.properties || !(name in schema.properties)) out.push(`${path}: required "${name}" is not a property`)
      }
    }
  }
  if (schema.items !== undefined) {
    if (!types.includes('array')) out.push(`${path}: items need type array`)
    else out.push(...schemaProblems(schema.items, `${path}[]`))
  }
  return out
}

const kindOf = (value) => {
  if (Array.isArray(value)) return 'array'
  if (typeof value === 'number' && Number.isNaN(value)) return 'NaN'
  return typeof value
}

const matches = (type, value) => {
  switch (type) {
    case 'object': return typeof value === 'object' && value !== null && !Array.isArray(value)
    case 'array': return Array.isArray(value)
    case 'string': return typeof value === 'string'
    case 'boolean': return typeof value === 'boolean'
    case 'number': return typeof value === 'number' && Number.isFinite(value)
    case 'integer': return Number.isInteger(value)
    default: return false
  }
}

/** Problems with a value against a subset schema (empty when it conforms). */
export function valueProblems(schema, value, path = '$') {
  if (schema.enum !== undefined) {
    return schema.enum.some((e) => e === value) ? [] : [`${path}: ${JSON.stringify(value)} is not one of ${JSON.stringify(schema.enum)}`]
  }
  const types = Array.isArray(schema.type) ? schema.type : [schema.type]
  if (value === null) return types.includes('null') ? [] : [`${path}: null is not allowed`]
  const type = types.find((t) => t !== 'null' && matches(t, value))
  if (!type) return [`${path}: expected ${types.join(' or ')}, got ${kindOf(value)}`]
  const out = []
  if (type === 'object') {
    for (const name of schema.required ?? []) {
      if (value[name] === undefined) out.push(`${path}.${name}: required`)
    }
    for (const [name, sub] of Object.entries(schema.properties ?? {})) {
      if (value[name] !== undefined) out.push(...valueProblems(sub, value[name], `${path}.${name}`))
    }
  }
  if (type === 'array' && schema.items !== undefined) {
    value.forEach((item, i) => out.push(...valueProblems(schema.items, item, `${path}[${i}]`)))
  }
  return out
}
