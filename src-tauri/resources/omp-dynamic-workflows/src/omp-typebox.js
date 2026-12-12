import { hostTypeBox } from "./omp-host.js";
import { isJsonSchemaValueValid } from "./omp-lazy.js";
/**
 * Typed facade over OMP's injected Zod-backed TypeBox compatibility runtime.
 *
 * `hostTypeBox()` is read per call rather than captured at module scope: the
 * shim arrives with the ExtensionAPI, which is only available once the
 * extension factory has run.
 */
export const Type = {
    String: (options) => hostTypeBox().Type.String(options),
    Number: (options) => hostTypeBox().Type.Number(options),
    Boolean: (options) => hostTypeBox().Type.Boolean(options),
    Any: (options) => hostTypeBox().Type.Any(options),
    Literal: (value, options) => hostTypeBox().Type.Literal(value, options),
    Optional: (schema) => hostTypeBox().Type.Optional(schema),
    Array: (schema, options) => hostTypeBox().Type.Array(schema, options),
    Union: (schemas, options) => hostTypeBox().Type.Union(schemas, options),
    Object: (properties, options) => hostTypeBox().Type.Object(properties, options),
    Unsafe: (schema) => hostTypeBox().Type.Unsafe(schema),
};
/**
 * Validate `value` against `schema`. Schemas minted by `Type` carry `safeParse`;
 * anything else falls back to the host JSON-Schema validator, which callers must
 * have warmed via `warmSchemaValidator()`.
 */
export function Check(schema, value) {
    return schema.safeParse?.(value).success ?? isJsonSchemaValueValid(schema, value);
}
/**
 * JSON-Schema-guided coercion, mirroring TypeBox's `Value.Convert` over the
 * subset of JSON Schema this shim emits. OMP's TypeBox-compat validators are
 * strict — they never coerce — so without this a prose-extracted `{"n":"7"}`
 * can never satisfy `Type.Number()` and `extractValidated` degenerates into a
 * plain `Check`. Purely best-effort and additive: anything not convertible is
 * returned untouched, and the caller still gates on `Check`.
 */
export function Convert(schema, value) {
    return convertNode(schema, value);
}
const NUMERIC_TEXT = /^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?$/;
function convertNode(node, value) {
    if (node === null || typeof node !== "object")
        return value;
    const schema = node;
    if ("const" in schema)
        return convertLiteral(schema.const, value);
    if (Array.isArray(schema.enum)) {
        for (const candidate of schema.enum) {
            const converted = convertLiteral(candidate, value);
            if (converted !== value)
                return converted;
        }
        return value;
    }
    const branches = schema.anyOf ?? schema.oneOf;
    if (Array.isArray(branches))
        return convertBranches(branches, value);
    const type = schema.type;
    if (Array.isArray(type))
        return convertBranches(type.map((t) => ({ ...schema, type: t })), value);
    switch (type) {
        case "number":
            return convertNumber(value, false);
        case "integer":
            return convertNumber(value, true);
        case "string":
            return convertString(value);
        case "boolean":
            return convertBoolean(value);
        case "null":
            return value === "null" || value === "" ? null : value;
        case "array":
            return convertArray(schema, value);
        case "object":
            return convertObject(schema, value);
        default:
            return value;
    }
}
/** First branch that both converts and then validates wins; else the input is left alone. */
function convertBranches(branches, value) {
    for (const branch of branches) {
        const converted = convertNode(branch, value);
        if (isJsonSchemaValueValid(branch, converted))
            return converted;
    }
    return value;
}
function convertLiteral(literal, value) {
    if (value === literal)
        return value;
    const primitive = typeof literal;
    if (primitive !== "string" && primitive !== "number" && primitive !== "boolean")
        return value;
    return String(value) === String(literal) ? literal : value;
}
function convertNumber(value, integer) {
    let parsed;
    if (typeof value === "number")
        parsed = value;
    else if (typeof value === "boolean")
        parsed = value ? 1 : 0;
    else if (typeof value === "string" && NUMERIC_TEXT.test(value.trim()))
        parsed = Number(value.trim());
    else
        return value;
    if (Number.isNaN(parsed))
        return value;
    return integer ? Math.trunc(parsed) : parsed;
}
function convertString(value) {
    const primitive = typeof value;
    if (primitive === "number" || primitive === "boolean" || primitive === "bigint")
        return String(value);
    return value;
}
function convertBoolean(value) {
    if (typeof value === "number")
        return value === 1 ? true : value === 0 ? false : value;
    if (typeof value !== "string")
        return value;
    const text = value.trim().toLowerCase();
    if (text === "true")
        return true;
    if (text === "false")
        return false;
    return value;
}
function convertArray(schema, value) {
    if (!Array.isArray(value))
        return value;
    const prefix = schema.prefixItems;
    if (Array.isArray(prefix)) {
        return value.map((entry, i) => (i < prefix.length ? convertNode(prefix[i], entry) : entry));
    }
    const items = schema.items;
    if (items === undefined)
        return value;
    return value.map((entry) => convertNode(items, entry));
}
function convertObject(schema, value) {
    if (value === null || typeof value !== "object" || Array.isArray(value))
        return value;
    const properties = (schema.properties ?? {});
    const additional = schema.additionalProperties;
    const result = {};
    for (const [key, entry] of Object.entries(value)) {
        const propertySchema = Object.hasOwn(properties, key) ? properties[key] : additional;
        result[key] = propertySchema === undefined ? entry : convertNode(propertySchema, entry);
    }
    return result;
}
