import { h, render } from "https://unpkg.com/preact@10.26.4?module";
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "https://unpkg.com/preact@10.26.4/hooks/dist/hooks.module.js";
import htm from "https://unpkg.com/htm@3.1.1?module";
import hljs from "https://cdn.jsdelivr.net/gh/highlightjs/cdn-release@11.11.1/build/es/highlight.min.js";

const html = htm.bind(h);

// Rhai is Rust-like, but has its own keywords and built-ins. Registering this
// lightweight grammar keeps the admin editor useful without adding a build step.
hljs.registerLanguage("rhai", () => ({
  name: "Rhai",
  keywords: {
    keyword:
      "let const fn private public export import if else switch match while for in loop break continue return throw try catch",
    literal: "true false null",
    built_in: "print debug type_of is_def_var is_def_fn len get set push pop insert remove",
  },
  contains: [
    hljs.C_LINE_COMMENT_MODE,
    hljs.C_BLOCK_COMMENT_MODE,
    hljs.QUOTE_STRING_MODE,
    hljs.APOS_STRING_MODE,
    hljs.C_NUMBER_MODE,
    { className: "function", beginKeywords: "fn", end: /[{;]/, excludeEnd: true },
  ],
}));

// Keep the private API key in sessionStorage so it survives page reloads in the
// same tab, stays isolated per tab, and is purged automatically by the browser
// when the tab closes. We intentionally never clear it on beforeunload/pagehide
// because those events also fire during reloads.
const API_KEY_STORAGE_KEY = "proxygen.admin.apiKey";

function loadStoredApiKey() {
  try {
    return window.sessionStorage.getItem(API_KEY_STORAGE_KEY) || "";
  } catch {
    return "";
  }
}

function saveStoredApiKey(key) {
  try {
    if (key) {
      window.sessionStorage.setItem(API_KEY_STORAGE_KEY, key);
    } else {
      window.sessionStorage.removeItem(API_KEY_STORAGE_KEY);
    }
  } catch {
    // Graceful fallback when storage is disabled in the browser context.
  }
}

class ApiError extends Error {
  constructor(message, status) {
    super(message);
    this.name = "ApiError";
    this.status = status;
  }
}

let activeApiKey = loadStoredApiKey();

async function api(path, options = {}, keyOverride = undefined) {
  const key = keyOverride !== undefined ? keyOverride : activeApiKey;
  const headers = {
    ...(options.body ? { "Content-Type": "application/json" } : {}),
    ...(key ? { "X-API-Key": key } : {}),
  };
  const response = await fetch(path, { ...options, headers });
  if (response.status === 401) {
    throw new ApiError("Unauthorized: a valid private API key is required.", 401);
  }
  if (!response.ok) {
    const text = await response.text().catch(() => "");
    throw new ApiError(text || response.statusText || `HTTP ${response.status}`, response.status);
  }
  if (response.status === 204) return null;
  const text = await response.text();
  return text ? JSON.parse(text) : null;
}

const RHAI_TEMPLATE = `fn transform(item) {
  // Return the transformed value for each array item
  item
}`;

const SAMPLE_INPUT_EXAMPLE = JSON.stringify(
  [{ text: "The quick brown fox jumps over the lazy dog" }],
  null,
  2,
);

const SCHEMA_EXAMPLE = JSON.stringify(
  {
    type: "object",
    properties: {
      summary: { type: "string", description: "One-sentence summary of the input" },
      sentiment: { type: "string", enum: ["positive", "neutral", "negative"] },
    },
    required: ["summary", "sentiment"],
    additionalProperties: false,
  },
  null,
  2,
);

const TTL_PRESETS = [
  { label: "Off", value: 0 },
  { label: "1m", value: 60 },
  { label: "5m", value: 300 },
  { label: "1h", value: 3600 },
  { label: "24h", value: 86400 },
];

const TEMPERATURE_PRESETS = [
  { label: "Default", value: "" },
  { label: "0", value: "0" },
  { label: "0.2", value: "0.2" },
  { label: "0.7", value: "0.7" },
  { label: "1.0", value: "1" },
];

const REASONING_EFFORT_OPTIONS = [
  { value: "", label: "Provider default (omitted)" },
  { value: "none", label: "none — Off / no thinking" },
  { value: "minimal", label: "minimal" },
  { value: "low", label: "low" },
  { value: "medium", label: "medium" },
  { value: "high", label: "high" },
  { value: "xhigh", label: "xhigh" },
];

const TIMEOUT_PRESETS = [10, 20, 60, 120];

const EMPTY_OBJECT = {};

const blankTask = (defaultLlmId = "") => ({
  system_prompt: "",
  llm_id: defaultLlmId,
  fallback_llm_ids: [],
  rhai_transform: null,
  sample_input: null,
  structured_output: null,
  temperature: 0,
  reasoning_effort: null,
  cache_ttl_seconds: 0,
});

const blankLlm = () => ({
  base_url: "",
  api_key: null,
  api_key_env: null,
  model: "",
  timeout_seconds: 20,
  supports_structured_output: true,
});

function formatDuration(seconds) {
  const n = Number(seconds) || 0;
  if (n <= 0) return "Caching disabled";
  const units = [
    ["d", 86400],
    ["h", 3600],
    ["m", 60],
    ["s", 1],
  ];
  const parts = [];
  let rem = Math.floor(n);
  for (const [label, size] of units) {
    if (rem >= size) {
      const count = Math.floor(rem / size);
      parts.push(`${count}${label}`);
      rem %= size;
    }
    if (parts.length === 2) break;
  }
  return parts.join(" ");
}

function formatTtlBadge(seconds) {
  const n = Number(seconds) || 0;
  return n <= 0 ? "No cache" : `TTL ${formatDuration(n)}`;
}

function parseSampleJson(text) {
  if (!text.trim()) {
    return { valid: true, empty: true, parsed: null, error: "" };
  }
  try {
    return { valid: true, empty: false, parsed: JSON.parse(text), error: "" };
  } catch (err) {
    return { valid: false, empty: false, parsed: null, error: err.message };
  }
}

const SCHEMA_NAME_PATTERN = /^[a-zA-Z0-9_-]{1,64}$/;

function defaultSchemaName(taskId) {
  const sanitized = (taskId || "").replace(/[^a-zA-Z0-9_-]/g, "_").slice(0, 64);
  return sanitized || "response";
}

function parseSchemaJson(text) {
  if (!text.trim()) {
    return { valid: true, empty: true, parsed: null, error: "" };
  }
  try {
    const parsed = JSON.parse(text);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return {
        valid: false,
        empty: false,
        parsed: null,
        error: "Schema must be a JSON object ({ ... }).",
      };
    }
    return { valid: true, empty: false, parsed, error: "" };
  } catch (err) {
    return { valid: false, empty: false, parsed: null, error: err.message };
  }
}

function formatInitialTemperature(value) {
  if (value === undefined) return "0";
  if (value === null) return "";
  return String(value);
}

function parseTemperature(text) {
  const trimmed = String(text).trim();
  if (!trimmed) {
    return { valid: true, empty: true, parsed: null, error: "" };
  }
  const parsed = Number(trimmed);
  if (!Number.isFinite(parsed) || parsed < 0 || parsed > 2) {
    return {
      valid: false,
      empty: false,
      parsed: null,
      error: "Temperature must be a number between 0 and 2.",
    };
  }
  return { valid: true, empty: false, parsed, error: "" };
}

function serializeTaskComparable(
  id,
  form,
  sampleInputText,
  schemaText,
  schemaName,
  schemaStrict,
  temperatureText,
) {
  const temp = parseTemperature(temperatureText);
  return JSON.stringify({
    id: id.trim(),
    system_prompt: form.system_prompt,
    llm_id: form.llm_id,
    fallback_llm_ids: form.fallback_llm_ids || [],
    rhai_transform: form.rhai_transform || "",
    sample_input: sampleInputText,
    schema_text: schemaText,
    schema_name: schemaText.trim() ? schemaName : "",
    schema_strict: schemaText.trim() ? Boolean(schemaStrict) : true,
    temperature: temp.valid ? temp.parsed : temperatureText,
    reasoning_effort: form.reasoning_effort || "",
    cache_ttl_seconds: Number(form.cache_ttl_seconds) || 0,
  });
}

function serializeLlmComparable(id, form) {
  return JSON.stringify({
    id: id.trim(),
    base_url: form.base_url,
    api_key: form.api_key || "",
    api_key_env: form.api_key_env || "",
    model: form.model,
    timeout_seconds: form.timeout_seconds === "" ? "" : Number(form.timeout_seconds),
    supports_structured_output: form.supports_structured_output !== false,
  });
}

function summarizeRequest(request) {
  if (Array.isArray(request)) {
    const countLabel = `${request.length} ${request.length === 1 ? "item" : "items"}`;
    if (request.length === 0) return countLabel;
    const first = request[0];
    const preview =
      typeof first === "string" ? first : JSON.stringify(first);
    const trimmed = preview.length > 72 ? `${preview.slice(0, 72)}…` : preview;
    return `${countLabel} · ${trimmed}`;
  }
  const raw = JSON.stringify(request);
  return raw.length > 80 ? `${raw.slice(0, 80)}…` : raw;
}

async function copyText(text) {
  if (navigator.clipboard?.writeText) {
    await navigator.clipboard.writeText(text);
    return;
  }
  const el = document.createElement("textarea");
  el.value = text;
  el.style.position = "fixed";
  el.style.opacity = "0";
  document.body.appendChild(el);
  el.select();
  document.execCommand("copy");
  document.body.removeChild(el);
}

function CopyButton({ text, label = "Copy", onCopied }) {
  const [copied, setCopied] = useState(false);
  const timer = useRef(null);
  useEffect(() => () => clearTimeout(timer.current), []);
  const handleCopy = async () => {
    try {
      await copyText(text);
      setCopied(true);
      onCopied?.();
      clearTimeout(timer.current);
      timer.current = setTimeout(() => setCopied(false), 1600);
    } catch {
      // Ignore clipboard failures
    }
  };
  return html`<button type="button" class="btn btn-xs" onClick=${handleCopy}>
    ${copied ? "Copied" : label}
  </button>`;
}

function Modal({ title, onClose, children, footer }) {
  useEffect(() => {
    const onKeyDown = (e) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onClose]);

  return html`<div
    class="modal-backdrop"
    onMouseDown=${(e) => {
      if (e.target === e.currentTarget) onClose();
    }}
  >
    <div class="modal" role="dialog" aria-modal="true" aria-label=${title}>
      <div class="modal-header">
        <h2>${title}</h2>
        <button type="button" class="btn btn-ghost btn-icon" onClick=${onClose} aria-label="Close">
          ✕
        </button>
      </div>
      <div class="modal-body">${children}</div>
      ${footer && html`<div class="modal-footer">${footer}</div>`}
    </div>
  </div>`;
}

function AuthScreen({ initialError, infoMessage, onUnlock }) {
  const [key, setKey] = useState("");
  const [showKey, setShowKey] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState(initialError || "");
  const inputRef = useRef(null);

  useEffect(() => {
    setError(initialError || "");
  }, [initialError]);

  useEffect(() => {
    inputRef.current?.focus();
  }, []);

  const submit = async (e) => {
    e.preventDefault();
    const candidate = key.trim();
    if (!candidate) {
      setError("Enter the private API key to unlock admin access.");
      return;
    }
    setSubmitting(true);
    setError("");
    try {
      await onUnlock(candidate);
    } catch (err) {
      setError(err.message);
    } finally {
      setSubmitting(false);
    }
  };

  return html`<main class="auth-screen">
    <section class="auth-card">
      <div class="brand">
        <span class="brand-mark" aria-hidden="true">P</span>
        <div class="brand-text">
          <h1>Proxygen</h1>
          <span class="pill pill-accent">Admin</span>
        </div>
      </div>
      <div>
        <h2>Unlock admin gateway</h2>
        <p>Enter the configured private API key to manage tasks, LLMs, and cached history.</p>
      </div>
      ${infoMessage && html`<div class="callout callout-info">${infoMessage}</div>`}
      ${error && html`<div class="callout callout-danger" role="alert">${error}</div>`}
      <form onSubmit=${submit}>
        <label class="field">
          <span class="field-label">Private API key</span>
          <span class="secret-input">
            <input
              ref=${inputRef}
              type=${showKey ? "text" : "password"}
              value=${key}
              onInput=${(e) => setKey(e.target.value)}
              placeholder="Paste private API key"
              autocomplete="off"
              spellcheck="false"
              disabled=${submitting}
            />
            <button
              type="button"
              class="btn"
              onClick=${() => setShowKey((s) => !s)}
              aria-pressed=${showKey}
            >
              ${showKey ? "Hide" : "Show"}
            </button>
          </span>
        </label>
        <button type="submit" class="btn btn-primary" disabled=${submitting}>
          ${submitting ? "Verifying…" : "Unlock admin"}
        </button>
      </form>
      <div class="storage-note">
        <span>🔒</span>
        <span>
          Stored only in this tab's <code>sessionStorage</code> so it survives page reloads and is
          automatically purged when you close this tab.
        </span>
      </div>
    </section>
  </main>`;
}

function ApiKeyModal({ hasKey, onSaveKey, onLock, onClose }) {
  const [candidate, setCandidate] = useState("");
  const [showKey, setShowKey] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const inputRef = useRef(null);

  useEffect(() => {
    inputRef.current?.focus();
  }, []);

  const submit = async (e) => {
    e.preventDefault();
    setSaving(true);
    setError("");
    try {
      await onSaveKey(candidate.trim());
      onClose();
    } catch (err) {
      setError(err.message);
    } finally {
      setSaving(false);
    }
  };

  return html`<${Modal}
    title="Admin API Key"
    onClose=${onClose}
    footer=${html`
      ${hasKey &&
      html`<button type="button" class="btn btn-danger" onClick=${onLock} disabled=${saving}>
        Clear key & lock
      </button>`}
      <button type="button" class="btn" onClick=${onClose} disabled=${saving}>Cancel</button>
      <button type="submit" form="api-key-modal-form" class="btn btn-primary" disabled=${saving}>
        ${saving ? "Verifying…" : hasKey ? "Update key" : "Set key"}
      </button>
    `}
  >
    <p>
      Current status:
      ${hasKey
        ? html` <span class="pill pill-success">Active in this tab</span>`
        : html` <span class="pill">No key set (open access)</span>`}
    </p>
    ${error && html`<div class="callout callout-danger" role="alert">${error}</div>`}
    <form id="api-key-modal-form" onSubmit=${submit}>
      <label class="field">
        <span class="field-label">${hasKey ? "Replace private API key" : "Private API key"}</span>
        <span class="secret-input">
          <input
            ref=${inputRef}
            type=${showKey ? "text" : "password"}
            value=${candidate}
            onInput=${(e) => setCandidate(e.target.value)}
            placeholder="Enter private API key"
            autocomplete="off"
            spellcheck="false"
            disabled=${saving}
          />
          <button
            type="button"
            class="btn"
            onClick=${() => setShowKey((s) => !s)}
            aria-pressed=${showKey}
          >
            ${showKey ? "Hide" : "Show"}
          </button>
        </span>
      </label>
    </form>
    <div class="storage-note">
      <span>🔒</span>
      <span>
        Saved in <code>sessionStorage</code> for this browser tab only. Reloading keeps you signed
        in; closing the tab purges the key automatically.
      </span>
    </div>
  </${Modal}>`;
}

function RhaiEditor({ value, onChange }) {
  const inputRef = useRef(null);
  const previewRef = useRef(null);

  const highlighted = useMemo(() => {
    if (!value) return "";
    const htmlCode = hljs.highlight(value, { language: "rhai" }).value;
    // A trailing newline is collapsed inside <pre>; adding a trailing space keeps
    // line count and scroll height synchronized with the <textarea>.
    return value.endsWith("\n") ? `${htmlCode} ` : htmlCode;
  }, [value]);

  const syncScroll = () => {
    if (!inputRef.current || !previewRef.current) return;
    previewRef.current.scrollTop = inputRef.current.scrollTop;
    previewRef.current.scrollLeft = inputRef.current.scrollLeft;
  };

  useEffect(() => {
    syncScroll();
  }, [value]);

  const onKeyDown = (e) => {
    if (e.key !== "Tab") return;
    e.preventDefault();
    const el = e.currentTarget;
    const start = el.selectionStart;
    const end = el.selectionEnd;
    if (!e.shiftKey) {
      const next = `${value.slice(0, start)}  ${value.slice(end)}`;
      onChange(next);
      requestAnimationFrame(() => {
        if (inputRef.current) {
          inputRef.current.selectionStart = start + 2;
          inputRef.current.selectionEnd = start + 2;
        }
      });
    } else {
      const lineStart = value.lastIndexOf("\n", start - 1) + 1;
      if (value.slice(lineStart, lineStart + 2) === "  ") {
        const next = `${value.slice(0, lineStart)}${value.slice(lineStart + 2)}`;
        onChange(next);
        requestAnimationFrame(() => {
          if (inputRef.current) {
            const nextPos = Math.max(lineStart, start - 2);
            inputRef.current.selectionStart = nextPos;
            inputRef.current.selectionEnd = Math.max(lineStart, end - 2);
          }
        });
      }
    }
  };

  return html`<div class="code-editor">
    <pre
      ref=${previewRef}
      class="hljs language-rhai"
      aria-hidden="true"
    ><code dangerouslySetInnerHTML=${{ __html: highlighted }}></code></pre>
    <textarea
      ref=${inputRef}
      class="code-input"
      value=${value}
      onInput=${(e) => onChange(e.target.value)}
      onScroll=${syncScroll}
      onKeyDown=${onKeyDown}
      spellcheck="false"
      placeholder="fn transform(item) {\n  item\n}"
      aria-label="Rhai transform"
    ></textarea>
  </div>`;
}

function formatElapsed(ms) {
  if (ms < 1000) return `${Math.round(ms)} ms`;
  return `${(ms / 1000).toFixed(2)} s`;
}

function buildCurlCommand(url, payload, hasApiKey) {
  const fullUrl = url.startsWith("http") ? url : `${window.location.origin}${url}`;
  const body = JSON.stringify(payload).replace(/'/g, `'\\''`);
  const authFlag = hasApiKey ? ` \\\n  -H 'X-API-Key: <YOUR_API_KEY>'` : "";
  return `curl -X POST '${fullUrl}' \\\n  -H 'Content-Type: application/json'${authFlag} \\\n  -d '${body}'`;
}

function TaskTester({
  taskId,
  task,
  hasApiKey,
  isDirty,
  onEditConfig,
  onOpenHistory,
  onAuthError,
}) {
  const hasRecordedSample = task?.sample_input != null;
  const recordedArray = useMemo(() => {
    if (!hasRecordedSample) return null;
    return Array.isArray(task.sample_input) ? task.sample_input : [task.sample_input];
  }, [hasRecordedSample, task?.sample_input]);

  const [mode, setMode] = useState(hasRecordedSample ? "sample" : "text");
  const [customText, setCustomText] = useState("");
  const [splitLines, setSplitLines] = useState(false);
  const [customJson, setCustomJson] = useState(() =>
    recordedArray ? JSON.stringify(recordedArray, null, 2) : '[\n  ""\n]',
  );
  const [running, setRunning] = useState(false);
  const [outcome, setOutcome] = useState(null);

  const abortRef = useRef(null);

  useEffect(() => {
    abortRef.current?.abort();
    setMode(task?.sample_input != null ? "sample" : "text");
    setCustomText("");
    setSplitLines(false);
    setCustomJson(
      task?.sample_input != null
        ? JSON.stringify(
            Array.isArray(task.sample_input) ? task.sample_input : [task.sample_input],
            null,
            2,
          )
        : '[\n  ""\n]',
    );
    setOutcome(null);
    setRunning(false);
  }, [taskId]);

  useEffect(() => () => abortRef.current?.abort(), []);

  const jsonValidation = useMemo(() => {
    const parsed = parseSampleJson(customJson);
    if (parsed.empty) {
      return { valid: false, isArray: false, parsed: null, error: "Enter a JSON array of input items." };
    }
    if (!parsed.valid) {
      return { valid: false, isArray: false, parsed: null, error: parsed.error };
    }
    if (!Array.isArray(parsed.parsed)) {
      return {
        valid: false,
        isArray: false,
        parsed: parsed.parsed,
        error: "Payload must be a JSON array (e.g. [\"item\"]).",
      };
    }
    return { valid: true, isArray: true, parsed: parsed.parsed, error: "" };
  }, [customJson]);

  const textItems = useMemo(() => {
    if (!customText.trim()) return [];
    if (splitLines) {
      return customText
        .split(/\r?\n/)
        .map((line) => line.trim())
        .filter(Boolean);
    }
    return [customText];
  }, [customText, splitLines]);

  const resolvedPayload = useMemo(() => {
    if (mode === "sample") {
      return recordedArray;
    }
    if (mode === "text") {
      return textItems.length > 0 ? textItems : null;
    }
    return jsonValidation.valid ? jsonValidation.parsed : null;
  }, [mode, recordedArray, textItems, jsonValidation]);

  const endpointUrl = `/textgen/${encodeURIComponent(taskId)}`;

  const canRun = !running && Array.isArray(resolvedPayload) && resolvedPayload.length > 0;

  const runTest = async () => {
    if (!canRun) return;
    abortRef.current?.abort();
    const controller = new AbortController();
    abortRef.current = controller;
    setRunning(true);
    setOutcome(null);

    const started = performance.now();
    const sentPayload = resolvedPayload;
    try {
      const headers = {
        "Content-Type": "application/json",
        ...(activeApiKey ? { "X-API-Key": activeApiKey } : {}),
      };
      const response = await fetch(endpointUrl, {
        method: "POST",
        headers,
        body: JSON.stringify(sentPayload),
        signal: controller.signal,
      });
      const elapsedMs = performance.now() - started;

      if (response.status === 401) {
        onAuthError();
        return;
      }

      const rawText = await response.text();
      const cacheHeader = response.headers.get("x-cache");
      const llmDurationHeader = response.headers.get("x-llm-duration-ms");
      const parsedLlmDuration =
        llmDurationHeader !== null && llmDurationHeader !== ""
          ? Number(llmDurationHeader)
          : null;
      const llmDurationMs =
        parsedLlmDuration !== null && Number.isFinite(parsedLlmDuration)
          ? parsedLlmDuration
          : null;

      let parsedJson = null;
      let hasJson = false;
      if (rawText) {
        try {
          parsedJson = JSON.parse(rawText);
          hasJson = true;
        } catch {
          hasJson = false;
        }
      }

      setOutcome({
        ok: response.ok,
        status: response.status,
        statusText: response.statusText,
        elapsedMs,
        llmDurationMs,
        cache: cacheHeader,
        sentPayload,
        hasJson,
        json: parsedJson,
        text: rawText || response.statusText || `HTTP ${response.status}`,
      });
    } catch (err) {
      if (err.name === "AbortError") {
        setOutcome({
          ok: false,
          status: 0,
          statusText: "Cancelled",
          elapsedMs: performance.now() - started,
          cache: null,
          sentPayload,
          text: "Request cancelled.",
        });
      } else {
        setOutcome({
          ok: false,
          status: 0,
          statusText: "Network error",
          elapsedMs: performance.now() - started,
          cache: null,
          sentPayload,
          text: err.message || "Failed to reach the public endpoint.",
        });
      }
    } finally {
      if (abortRef.current === controller) {
        abortRef.current = null;
      }
      setRunning(false);
    }
  };

  const handleShortcut = (e) => {
    if ((e.metaKey || e.ctrlKey) && e.key === "Enter" && canRun) {
      e.preventDefault();
      runTest();
    }
  };

  const copySampleToJson = () => {
    if (!recordedArray) return;
    setCustomJson(JSON.stringify(recordedArray, null, 2));
    setMode("json");
  };

  const wrapJsonInArray = () => {
    if (jsonValidation.parsed !== null && !jsonValidation.isArray) {
      setCustomJson(JSON.stringify([jsonValidation.parsed], null, 2));
    }
  };

  const formatCustomJson = () => {
    if (jsonValidation.valid) {
      setCustomJson(JSON.stringify(jsonValidation.parsed, null, 2));
    }
  };

  const formattedOutput = outcome
    ? outcome.hasJson
      ? JSON.stringify(outcome.json, null, 2)
      : outcome.text
    : "";

  return html`<section class="tester-panel">
    ${isDirty &&
    html`<div class="callout callout-warning">
      <span>
        You have unsaved configuration edits. Testing calls the live endpoint using the last saved
        task configuration.
      </span>
      <button type="button" class="btn btn-sm" onClick=${onEditConfig}>Back to configuration</button>
    </div>`}

    <div class="section-head">
      <div>
        <h3>Run live task request</h3>
        <p class="section-desc">
          Calls <code>POST ${endpointUrl}</code>
          ${hasApiKey
            ? " using your active admin API key."
            : " without an API key (open access)."}
        </p>
      </div>
      <div class="action-bar-group">
        ${resolvedPayload &&
        html`<${CopyButton}
          text=${buildCurlCommand(endpointUrl, resolvedPayload, hasApiKey)}
          label="Copy curl"
        />`}
      </div>
    </div>

    <div class="field">
      <span class="field-label">Input source</span>
      <div class="mode-tabs" role="tablist" aria-label="Task test input source">
        <button
          type="button"
          role="tab"
          aria-selected=${mode === "sample"}
          class=${mode === "sample" ? "active" : ""}
          onClick=${() => setMode("sample")}
        >
          Recorded sample
          ${hasRecordedSample
            ? html`<span class="pill pill-accent">${recordedArray.length}</span>`
            : html`<span class="pill">None</span>`}
        </button>
        <button
          type="button"
          role="tab"
          aria-selected=${mode === "text"}
          class=${mode === "text" ? "active" : ""}
          onClick=${() => setMode("text")}
        >
          Custom text
        </button>
        <button
          type="button"
          role="tab"
          aria-selected=${mode === "json"}
          class=${mode === "json" ? "active" : ""}
          onClick=${() => setMode("json")}
        >
          Custom JSON
        </button>
      </div>
    </div>

    ${mode === "sample" &&
    (hasRecordedSample
      ? html`<div class="field">
          <div class="field-label-row">
            <span class="field-label">Recorded sample input</span>
            <button type="button" class="btn btn-xs" onClick=${copySampleToJson}>
              Edit copy in Custom JSON
            </button>
          </div>
          ${!Array.isArray(task.sample_input) &&
          html`<div class="callout callout-info">
            The recorded sample is not a JSON array; it will be wrapped as a single-item array
            <code>[...]</code> for <code>/textgen/${taskId}</code>.
          </div>`}
          <pre class="code-preview">${JSON.stringify(recordedArray, null, 2)}</pre>
        </div>`
      : html`<div class="callout callout-info">
          <span>This task does not have a recorded sample input yet.</span>
          <div class="action-bar-group">
            <button type="button" class="btn btn-sm" onClick=${() => setMode("text")}>
              Enter custom text
            </button>
            <button type="button" class="btn btn-sm" onClick=${onEditConfig}>
              Add sample in Configuration
            </button>
          </div>
        </div>`)}

    ${mode === "text" &&
    html`<div class="field">
      <div class="field-label-row">
        <label class="field-label" for="task-test-text">User input</label>
        <span class="field-hint">
          ${textItems.length > 0
            ? `Sends JSON array with ${textItems.length} ${textItems.length === 1 ? "item" : "items"}`
            : "Type input text to test"}
        </span>
      </div>
      <textarea
        id="task-test-text"
        rows="5"
        value=${customText}
        onInput=${(e) => setCustomText(e.target.value)}
        onKeyDown=${handleShortcut}
        placeholder="Type text to send to this task…"
      ></textarea>
      <label class="checkbox-row">
        <input
          type="checkbox"
          checked=${splitLines}
          onChange=${(e) => setSplitLines(e.target.checked)}
        />
        <span>Split each non-empty line into a separate array item</span>
      </label>
    </div>`}

    ${mode === "json" &&
    html`<div class="field">
      <div class="field-label-row">
        <label class="field-label" for="task-test-json">Input JSON array</label>
        <div class="action-bar-group">
          ${hasRecordedSample &&
          html`<button type="button" class="btn btn-xs" onClick=${copySampleToJson}>
            Load recorded sample
          </button>`}
          ${jsonValidation.parsed !== null &&
          !jsonValidation.isArray &&
          html`<button type="button" class="btn btn-xs" onClick=${wrapJsonInArray}>
            Wrap in [...]
          </button>`}
          <button
            type="button"
            class="btn btn-xs"
            onClick=${formatCustomJson}
            disabled=${!jsonValidation.valid}
          >
            Format JSON
          </button>
        </div>
      </div>
      <textarea
        id="task-test-json"
        class="mono"
        rows="7"
        spellcheck="false"
        value=${customJson}
        onInput=${(e) => setCustomJson(e.target.value)}
        onKeyDown=${handleShortcut}
        aria-invalid=${jsonValidation.valid ? "false" : "true"}
        placeholder='["Input item 1", {"text": "Input item 2"}]'
      ></textarea>
      ${!jsonValidation.valid
        ? html`<span class="field-error">${jsonValidation.error}</span>`
        : html`<span class="field-hint">
            ${`Valid JSON array (${jsonValidation.parsed.length} ${jsonValidation.parsed.length === 1 ? "item" : "items"}).`}
          </span>`}
    </div>`}

    <div class="tester-actions">
      <div class="action-bar-group">
        <button type="button" class="btn btn-primary" onClick=${runTest} disabled=${!canRun}>
          ${running ? "Running task…" : "Run task"}
          <span class="kbd">⌘↵</span>
        </button>
        ${running &&
        html`<button type="button" class="btn" onClick=${() => abortRef.current?.abort()}>
          Cancel
        </button>`}
      </div>
      ${outcome &&
      html`<button type="button" class="btn btn-ghost btn-xs" onClick=${() => setOutcome(null)}>
        Clear response
      </button>`}
    </div>

    ${outcome &&
    html`<div class=${outcome.ok ? "result-panel" : "result-panel error"}>
      <div class="result-panel-head">
        <div class="tester-meta">
          <span class=${outcome.ok ? "pill pill-success" : "pill pill-danger"}>
            ${outcome.status ? `${outcome.status} ${outcome.statusText || ""}`.trim() : outcome.statusText}
          </span>
          ${outcome.cache &&
          html`<span class=${outcome.cache === "HIT" ? "pill pill-accent" : "pill"}>
            Cache: ${outcome.cache}
          </span>`}
          ${outcome.llmDurationMs !== null &&
          outcome.llmDurationMs !== undefined &&
          html`<span class="pill pill-mono" title="Server-side LLM round-trip time (x-llm-duration-ms)">
            LLM: ${formatElapsed(outcome.llmDurationMs)}
          </span>`}
          <span class="pill pill-mono" title="Total client round-trip time">
            ${formatElapsed(outcome.elapsedMs)}
          </span>
        </div>
        <div class="action-bar-group">
          ${outcome.ok &&
          task.cache_ttl_seconds > 0 &&
          html`<button type="button" class="btn btn-xs" onClick=${onOpenHistory}>
            View cached history
          </button>`}
          <${CopyButton} text=${formattedOutput} />
        </div>
      </div>
      <pre>${formattedOutput}</pre>
    </div>`}

    ${outcome?.sentPayload &&
    html`<details>
      <summary class="field-hint">
        ${`Request payload sent (${outcome.sentPayload.length} ${outcome.sentPayload.length === 1 ? "item" : "items"})`}
      </summary>
      <pre class="code-preview" style="margin-top: 0.5rem">
${JSON.stringify(outcome.sentPayload, null, 2)}</pre
      >
    </details>`}
  </section>`;
}

function TaskHistory({ taskId, cacheTtlSeconds, onUseAsSample, onAuthError }) {
  const [limit, setLimit] = useState(10);
  const [history, setHistory] = useState(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");

  const load = useCallback(
    async (requestedLimit) => {
      setLoading(true);
      setError("");
      try {
        const rows = await api(
          `api/v1/tasks/${encodeURIComponent(taskId)}/history?limit=${requestedLimit}`,
        );
        setHistory(rows);
      } catch (err) {
        if (err.status === 401) {
          onAuthError();
          return;
        }
        setError(err.message);
      } finally {
        setLoading(false);
      }
    },
    [taskId, onAuthError],
  );

  useEffect(() => {
    setHistory(null);
    load(limit);
  }, [taskId, limit, load]);

  return html`<section class="history-panel">
    ${cacheTtlSeconds <= 0 &&
    html`<div class="callout callout-warning">
      Caching is currently disabled for this task (TTL = 0). Previously cached items, if any remain
      unexpired, are still shown below.
    </div>`}
    <div class="history-toolbar">
      <div class="history-toolbar-controls">
        <label class="history-limit">
          <span>Show last</span>
          <input
            type="number"
            min="1"
            max="100"
            value=${limit}
            onChange=${(e) => setLimit(Math.max(1, Math.min(100, Number(e.target.value) || 10)))}
          />
        </label>
        <div class="preset-row">
          ${[10, 25, 50, 100].map(
            (n) => html`<button
              type="button"
              class=${limit === n ? "preset-btn active" : "preset-btn"}
              onClick=${() => setLimit(n)}
            >
              ${n}
            </button>`,
          )}
        </div>
      </div>
      <button type="button" class="btn btn-sm" onClick=${() => load(limit)} disabled=${loading}>
        ${loading ? "Refreshing…" : "Refresh"}
      </button>
    </div>

    ${error && html`<div class="callout callout-danger" role="alert">${error}</div>`}

    ${loading && !history && html`<div class="loading-state">Loading cached history…</div>`}

    ${history &&
    (history.length
      ? html`<div class="history-list">
          ${history.map((entry, index) => {
            const reqJson = JSON.stringify(entry.request, null, 2);
            const resJson = JSON.stringify(entry.response, null, 2);
            const taskJson = JSON.stringify(entry.task, null, 2);
            const llmId = entry.task?.llm_id;
            return html`<details class="history-card" open=${index === 0}>
              <summary>
                <div class="history-summary-left">
                  <span class="pill pill-mono">#${index + 1}</span>
                  <span class="history-preview">${summarizeRequest(entry.request)}</span>
                </div>
                ${llmId && html`<span class="pill pill-accent">${llmId}</span>`}
              </summary>
              <div class="history-card-body">
                <div>
                  <div class="history-block-head">
                    <h4>Request</h4>
                    <div class="history-block-actions">
                      <button
                        type="button"
                        class="btn btn-xs"
                        onClick=${() => onUseAsSample(reqJson)}
                      >
                        Use as sample input
                      </button>
                      <${CopyButton} text=${reqJson} />
                    </div>
                  </div>
                  <pre>${reqJson}</pre>
                </div>
                <div>
                  <div class="history-block-head">
                    <h4>Response</h4>
                    <div class="history-block-actions">
                      <${CopyButton} text=${resJson} />
                    </div>
                  </div>
                  <pre>${resJson}</pre>
                </div>
                <details>
                  <summary class="field-hint">Task snapshot used for this cached entry</summary>
                  <div style="margin-top: 0.5rem">
                    <div class="history-block-head">
                      <h4>Snapshot</h4>
                      <div class="history-block-actions">
                        <${CopyButton} text=${taskJson} />
                      </div>
                    </div>
                    <pre>${taskJson}</pre>
                  </div>
                </details>
              </div>
            </details>`;
          })}
        </div>`
      : html`<div class="empty-list">
          No cached requests recorded for <strong>${taskId}</strong> yet.
        </div>`)}
  </section>`;
}

function TaskForm({
  taskId,
  existingIds,
  value,
  resetToken,
  llmIds,
  llms,
  saving,
  externalSample,
  onSave,
  onDelete,
  onTestTransform,
  onDirtyChange,
  onNavigateToLlms,
  formRef,
}) {
  const isNew = !taskId;
  const [newId, setNewId] = useState("");
  const [form, setForm] = useState(value);
  const [sampleInput, setSampleInput] = useState(
    value.sample_input == null ? "" : JSON.stringify(value.sample_input, null, 2),
  );
  const [schemaText, setSchemaText] = useState(
    value.structured_output?.schema == null
      ? ""
      : JSON.stringify(value.structured_output.schema, null, 2),
  );
  const [schemaName, setSchemaName] = useState(value.structured_output?.name || "");
  const [schemaStrict, setSchemaStrict] = useState(
    value.structured_output ? value.structured_output.strict !== false : true,
  );
  const [temperatureText, setTemperatureText] = useState(() =>
    formatInitialTemperature(value.temperature),
  );
  const [testResult, setTestResult] = useState(null);
  const [testing, setTesting] = useState(false);

  const initialSnapshot = useRef("");

  useEffect(() => {
    const initialSample =
      value.sample_input == null ? "" : JSON.stringify(value.sample_input, null, 2);
    const initialSchema =
      value.structured_output?.schema == null
        ? ""
        : JSON.stringify(value.structured_output.schema, null, 2);
    const initialSchemaName = value.structured_output?.name || "";
    const initialSchemaStrict = value.structured_output
      ? value.structured_output.strict !== false
      : true;
    const initialTemperature = formatInitialTemperature(value.temperature);
    setNewId("");
    setForm(value);
    setSampleInput(initialSample);
    setSchemaText(initialSchema);
    setSchemaName(initialSchemaName);
    setSchemaStrict(initialSchemaStrict);
    setTemperatureText(initialTemperature);
    setTestResult(null);
    initialSnapshot.current = serializeTaskComparable(
      taskId || "",
      value,
      initialSample,
      initialSchema,
      initialSchemaName,
      initialSchemaStrict,
      initialTemperature,
    );
    onDirtyChange(false);
  }, [taskId, value, resetToken, onDirtyChange]);

  useEffect(() => {
    if (externalSample?.text !== undefined) {
      setSampleInput(externalSample.text);
      setTestResult(null);
    }
  }, [externalSample]);

  const currentComparable = serializeTaskComparable(
    isNew ? newId : taskId,
    form,
    sampleInput,
    schemaText,
    schemaName,
    schemaStrict,
    temperatureText,
  );
  const isDirty = currentComparable !== initialSnapshot.current;

  useEffect(() => {
    onDirtyChange(isDirty);
  }, [isDirty, onDirtyChange]);

  const sampleValidation = useMemo(() => parseSampleJson(sampleInput), [sampleInput]);
  const schemaValidation = useMemo(() => parseSchemaJson(schemaText), [schemaText]);
  const temperatureValidation = useMemo(
    () => parseTemperature(temperatureText),
    [temperatureText],
  );
  const trimmedSchemaName = schemaName.trim();
  const schemaNameValid =
    schemaValidation.empty || !trimmedSchemaName || SCHEMA_NAME_PATTERN.test(trimmedSchemaName);
  const hasStructuredOutput = !schemaValidation.empty;
  const trimmedNewId = newId.trim();
  const duplicateId = isNew && trimmedNewId && existingIds.includes(trimmedNewId);

  const change = (field, next) => setForm((prev) => ({ ...prev, [field]: next }));

  const handlePrimaryLlmChange = (nextLlmId) => {
    setForm((prev) => ({
      ...prev,
      llm_id: nextLlmId,
      fallback_llm_ids: (prev.fallback_llm_ids || []).filter((id) => id !== nextLlmId),
    }));
  };

  const addFallback = (llmId) => {
    setForm((prev) => ({
      ...prev,
      fallback_llm_ids: [...(prev.fallback_llm_ids || []), llmId],
    }));
  };

  const removeFallback = (llmId) => {
    setForm((prev) => ({
      ...prev,
      fallback_llm_ids: (prev.fallback_llm_ids || []).filter((id) => id !== llmId),
    }));
  };

  const moveFallback = (index, delta) => {
    setForm((prev) => {
      const list = [...(prev.fallback_llm_ids || [])];
      const target = index + delta;
      if (target < 0 || target >= list.length) return prev;
      [list[index], list[target]] = [list[target], list[index]];
      return { ...prev, fallback_llm_ids: list };
    });
  };

  const availableFallbacks = llmIds.filter(
    (id) => id !== form.llm_id && !(form.fallback_llm_ids || []).includes(id),
  );

  const missingPrimaryLlm = Boolean(form.llm_id && !llmIds.includes(form.llm_id));
  const incompatibleLlms = useMemo(() => {
    if (!hasStructuredOutput) return [];
    const ids = [form.llm_id, ...(form.fallback_llm_ids || [])].filter(Boolean);
    return ids.filter((id) => llms[id] && llms[id].supports_structured_output === false);
  }, [hasStructuredOutput, form.llm_id, form.fallback_llm_ids, llms]);

  const formatSample = () => {
    if (sampleValidation.valid && !sampleValidation.empty) {
      setSampleInput(JSON.stringify(sampleValidation.parsed, null, 2));
    }
  };

  const formatSchema = () => {
    if (schemaValidation.valid && !schemaValidation.empty) {
      setSchemaText(JSON.stringify(schemaValidation.parsed, null, 2));
    }
  };

  const clearSchema = () => {
    setSchemaText("");
    setSchemaName("");
    setSchemaStrict(true);
  };

  const buildPayload = () => ({
    ...form,
    cache_ttl_seconds: Math.max(0, Math.floor(Number(form.cache_ttl_seconds) || 0)),
    rhai_transform: form.rhai_transform?.trim() ? form.rhai_transform : null,
    sample_input: sampleValidation.empty ? null : sampleValidation.parsed,
    temperature: temperatureValidation.empty ? null : temperatureValidation.parsed,
    reasoning_effort: form.reasoning_effort || null,
    structured_output: schemaValidation.empty
      ? null
      : {
          ...(trimmedSchemaName ? { name: trimmedSchemaName } : {}),
          strict: Boolean(schemaStrict),
          schema: schemaValidation.parsed,
        },
  });

  const testTransform = async () => {
    if (!sampleValidation.valid) {
      setTestResult({ error: `Sample input must be valid JSON: ${sampleValidation.error}` });
      return;
    }
    setTesting(true);
    try {
      const result = await onTestTransform(buildPayload());
      setTestResult({ result });
    } catch (err) {
      setTestResult({ error: err.message });
    } finally {
      setTesting(false);
    }
  };

  const resetForm = () => {
    const initialSample =
      value.sample_input == null ? "" : JSON.stringify(value.sample_input, null, 2);
    const initialSchema =
      value.structured_output?.schema == null
        ? ""
        : JSON.stringify(value.structured_output.schema, null, 2);
    setNewId("");
    setForm(value);
    setSampleInput(initialSample);
    setSchemaText(initialSchema);
    setSchemaName(value.structured_output?.name || "");
    setSchemaStrict(value.structured_output ? value.structured_output.strict !== false : true);
    setTemperatureText(formatInitialTemperature(value.temperature));
    setTestResult(null);
  };

  const handleSubmit = (e) => {
    e.preventDefault();
    if (isNew && !trimmedNewId) return;
    if (duplicateId) return;
    if (!sampleValidation.valid) {
      setTestResult({ error: `Sample input must be valid JSON: ${sampleValidation.error}` });
      return;
    }
    if (!schemaValidation.valid || !schemaNameValid || !temperatureValidation.valid) return;
    onSave(isNew ? trimmedNewId : taskId, buildPayload());
  };

  const canSave =
    !saving &&
    sampleValidation.valid &&
    schemaValidation.valid &&
    schemaNameValid &&
    temperatureValidation.valid &&
    !duplicateId &&
    (!isNew || Boolean(trimmedNewId)) &&
    Boolean(form.llm_id) &&
    Boolean(form.system_prompt.trim());

  const rhaiLineCount = form.rhai_transform ? form.rhai_transform.split("\n").length : 0;

  return html`<form ref=${formRef} onSubmit=${handleSubmit}>
    ${isNew &&
    html`<section class="form-section">
      <label class="field">
        <span class="field-label">Task identifier</span>
        <input
          class="mono"
          value=${newId}
          onInput=${(e) => setNewId(e.target.value)}
          placeholder="e.g. summarize"
          aria-invalid=${duplicateId ? "true" : "false"}
          required
          autofocus
        />
        ${duplicateId
          ? html`<span class="field-error">A task named "${trimmedNewId}" already exists.</span>`
          : html`<span class="field-hint">
              Used in the public endpoint path:
              <code>POST /textgen/${trimmedNewId || "<task-id>"}</code>
            </span>`}
      </label>
    </section>`}

    <section class="form-section">
      <div class="section-head">
        <h3>Prompt & routing</h3>
        <span class="field-hint">${form.system_prompt.length} chars</span>
      </div>

      <label class="field">
        <span class="field-label">System prompt</span>
        <textarea
          value=${form.system_prompt}
          onInput=${(e) => change("system_prompt", e.target.value)}
          rows="6"
          placeholder="Describe the instructions and output format for the LLM…"
          required
        ></textarea>
      </label>

      ${llmIds.length === 0 &&
      html`<div class="callout callout-warning">
        <span>No LLMs are configured yet. Create an LLM before saving a task.</span>
        <button type="button" class="btn btn-sm" onClick=${onNavigateToLlms}>Go to LLMs</button>
      </div>`}

      <div class="form-grid">
        <label class="field">
          <span class="field-label">Primary LLM</span>
          <select
            value=${form.llm_id}
            onChange=${(e) => handlePrimaryLlmChange(e.target.value)}
            required
          >
            <option value="" disabled>Select an LLM</option>
            ${missingPrimaryLlm &&
            html`<option value=${form.llm_id}>${form.llm_id} (missing from config)</option>`}
            ${llmIds.map(
              (id) =>
                html`<option value=${id}>
                  ${id}${llms[id]?.model ? ` — ${llms[id].model}` : ""}${llms[id]
                    ?.supports_structured_output === false
                    ? " (no structured output)"
                    : ""}
                </option>`,
            )}
          </select>
          ${missingPrimaryLlm &&
          html`<span class="field-error">
            "${form.llm_id}" is not currently defined under LLMs.
          </span>`}
        </label>

        <div class="field">
          <div class="field-label-row">
            <label class="field-label" for="task-cache-ttl">Cache TTL (seconds)</label>
            <span class="field-hint">${formatDuration(form.cache_ttl_seconds)}</span>
          </div>
          <input
            id="task-cache-ttl"
            type="number"
            min="0"
            step="1"
            value=${form.cache_ttl_seconds}
            onInput=${(e) => change("cache_ttl_seconds", Math.max(0, Number(e.target.value) || 0))}
            required
          />
          <div class="preset-row">
            ${TTL_PRESETS.map(
              (preset) => html`<button
                type="button"
                class=${Number(form.cache_ttl_seconds) === preset.value
                  ? "preset-btn active"
                  : "preset-btn"}
                onClick=${() => change("cache_ttl_seconds", preset.value)}
              >
                ${preset.label}
              </button>`,
            )}
          </div>
        </div>
      </div>

      <div class="form-grid">
        <div class="field">
          <div class="field-label-row">
            <label class="field-label" for="task-temperature">
              Temperature <span class="optional">(0–2, blank = provider default)</span>
            </label>
            <span class="field-hint">
              ${temperatureValidation.empty
                ? "Omitted"
                : temperatureValidation.valid
                  ? temperatureValidation.parsed === 0
                    ? "Deterministic (0)"
                    : String(temperatureValidation.parsed)
                  : "Invalid"}
            </span>
          </div>
          <input
            id="task-temperature"
            type="number"
            min="0"
            max="2"
            step="0.1"
            value=${temperatureText}
            onInput=${(e) => setTemperatureText(e.target.value)}
            aria-invalid=${temperatureValidation.valid ? "false" : "true"}
            placeholder="Provider default (omitted)"
          />
          <div class="preset-row">
            ${TEMPERATURE_PRESETS.map((preset) => {
              const isActive =
                preset.value === ""
                  ? temperatureValidation.empty
                  : temperatureValidation.valid &&
                    !temperatureValidation.empty &&
                    temperatureValidation.parsed === Number(preset.value);
              return html`<button
                type="button"
                class=${isActive ? "preset-btn active" : "preset-btn"}
                onClick=${() => setTemperatureText(preset.value)}
              >
                ${preset.label}
              </button>`;
            })}
          </div>
          ${!temperatureValidation.valid &&
          html`<span class="field-error">${temperatureValidation.error}</span>`}
        </div>

        <label class="field">
          <span class="field-label">
            Thinking effort <span class="optional">(optional)</span>
          </span>
          <select
            id="task-reasoning-effort"
            value=${form.reasoning_effort || ""}
            onChange=${(e) => change("reasoning_effort", e.target.value || null)}
          >
            ${REASONING_EFFORT_OPTIONS.map(
              (opt) => html`<option value=${opt.value}>${opt.label}</option>`,
            )}
          </select>
          <span class="field-hint">
            Sent as <code>reasoning_effort</code> on <code>/chat/completions</code>. Leave as
            provider default to omit for non-reasoning models.
          </span>
        </label>
      </div>

      <div class="field">
        <div class="field-label-row">
          <span class="field-label">
            Fallback LLMs <span class="optional">(optional, tried in order)</span>
          </span>
          ${(form.fallback_llm_ids || []).length > 0 &&
          html`<span class="field-hint">${form.fallback_llm_ids.length} configured</span>`}
        </div>
        <div class="fallback-box">
          ${(form.fallback_llm_ids || []).length > 0
            ? html`<div class="fallback-selected">
                ${form.fallback_llm_ids.map(
                  (id, idx) => html`<div class="fallback-row">
                    <div class="fallback-row-info">
                      <span class="fallback-order">#${idx + 1}</span>
                      <strong>${id}</strong>
                      ${llms[id]?.model
                        ? html`<span class="field-hint">${llms[id].model}</span>`
                        : html`<span class="pill pill-danger">missing</span>`}
                      ${hasStructuredOutput &&
                      llms[id]?.supports_structured_output === false &&
                      html`<span class="pill pill-warning">no structured output</span>`}
                    </div>
                    <div class="fallback-row-actions">
                      <button
                        type="button"
                        class="btn btn-xs"
                        disabled=${idx === 0}
                        onClick=${() => moveFallback(idx, -1)}
                        title="Move up"
                        aria-label=${`Move ${id} up`}
                      >
                        ↑
                      </button>
                      <button
                        type="button"
                        class="btn btn-xs"
                        disabled=${idx === form.fallback_llm_ids.length - 1}
                        onClick=${() => moveFallback(idx, 1)}
                        title="Move down"
                        aria-label=${`Move ${id} down`}
                      >
                        ↓
                      </button>
                      <button
                        type="button"
                        class="btn btn-xs btn-danger"
                        onClick=${() => removeFallback(id)}
                        title="Remove fallback"
                        aria-label=${`Remove ${id}`}
                      >
                        ✕
                      </button>
                    </div>
                  </div>`,
                )}
              </div>`
            : html`<span class="field-hint">
                No fallback LLMs selected. Add backups below to automatically fail over if the
                primary provider fails.
              </span>`}

          ${availableFallbacks.length > 0 &&
          html`<div class="chip-pool">
            <span class="field-hint">Add:</span>
            ${availableFallbacks.map(
              (id) => html`<button
                type="button"
                class="chip-add"
                onClick=${() => addFallback(id)}
              >
                + ${id}
              </button>`,
            )}
          </div>`}
        </div>
      </div>
    </section>

    <section class="form-section">
      <div class="section-head">
        <div>
          <h3>Structured output</h3>
          <p class="section-desc">
            Optional JSON Schema sent via <code>response_format</code> so compatible LLMs return
            structured JSON matching the schema.
          </p>
        </div>
        <div class="action-bar-group">
          ${!schemaText.trim()
            ? html`<button
                type="button"
                class="btn btn-xs"
                onClick=${() => setSchemaText(SCHEMA_EXAMPLE)}
              >
                Insert example schema
              </button>`
            : html`
                <button
                  type="button"
                  class="btn btn-xs"
                  onClick=${formatSchema}
                  disabled=${!schemaValidation.valid}
                >
                  Format JSON
                </button>
                <button type="button" class="btn btn-xs" onClick=${clearSchema}>
                  Clear schema
                </button>
              `}
        </div>
      </div>

      ${incompatibleLlms.length > 0 &&
      html`<div class="callout callout-warning">
        <span>
          ${incompatibleLlms.length === 1
            ? `LLM "${incompatibleLlms[0]}" has structured output disabled and will be skipped at runtime.`
            : `LLMs ${incompatibleLlms.map((id) => `"${id}"`).join(", ")} have structured output disabled and will be skipped at runtime.`}
        </span>
      </div>`}

      <div class="field">
        <div class="field-label-row">
          <label class="field-label" for="output-schema-json">
            JSON Schema <span class="optional">(optional)</span>
          </label>
          <span class="field-hint">
            ${schemaValidation.empty
              ? "Leave empty for free-form output"
              : schemaValidation.valid
                ? "Valid JSON Schema object"
                : "Fix JSON errors to save"}
          </span>
        </div>
        <textarea
          id="output-schema-json"
          class="mono"
          value=${schemaText}
          onInput=${(e) => setSchemaText(e.target.value)}
          rows="8"
          spellcheck="false"
          aria-invalid=${schemaValidation.valid ? "false" : "true"}
          placeholder='{\n  "type": "object",\n  "properties": { "summary": { "type": "string" } },\n  "required": ["summary"],\n  "additionalProperties": false\n}'
        ></textarea>
        ${!schemaValidation.valid &&
        html`<span class="field-error">Invalid schema JSON: ${schemaValidation.error}</span>`}
      </div>

      ${hasStructuredOutput &&
      html`<div class="form-grid">
        <label class="field">
          <span class="field-label">
            Schema name <span class="optional">(optional)</span>
          </span>
          <input
            class="mono"
            value=${schemaName}
            onInput=${(e) => setSchemaName(e.target.value)}
            placeholder=${defaultSchemaName(isNew ? trimmedNewId : taskId)}
            aria-invalid=${schemaNameValid ? "false" : "true"}
            spellcheck="false"
          />
          ${!schemaNameValid
            ? html`<span class="field-error">
                Use 1–64 ASCII letters, numbers, underscores, or hyphens.
              </span>`
            : html`<span class="field-hint">
                Sent as <code>json_schema.name</code>. Defaults to
                <code>${defaultSchemaName(isNew ? trimmedNewId : taskId)}</code>.
              </span>`}
        </label>

        <div class="field">
          <span class="field-label">Enforcement</span>
          <label class="checkbox-row" style="margin-top: 0.45rem">
            <input
              type="checkbox"
              checked=${schemaStrict}
              onChange=${(e) => setSchemaStrict(e.target.checked)}
            />
            <span>Strict schema mode (<code>strict: true</code>)</span>
          </label>
          <span class="field-hint">
            Enforces strict decoding on providers that support it (usually requires
            <code>additionalProperties: false</code> and all properties in <code>required</code>).
          </span>
        </div>
      </div>`}
    </section>

    <section class="form-section">
      <div class="section-head">
        <div>
          <h3>Rhai transform & test playground</h3>
          <p class="section-desc">
            Optional <code>transform(item)</code> script executed on each input array item before
            calling the LLM.
          </p>
        </div>
        <div class="action-bar-group">
          ${!form.rhai_transform?.trim()
            ? html`<button
                type="button"
                class="btn btn-xs"
                onClick=${() => change("rhai_transform", RHAI_TEMPLATE)}
              >
                Insert starter template
              </button>`
            : html`<button
                type="button"
                class="btn btn-xs"
                onClick=${() => change("rhai_transform", null)}
              >
                Clear script
              </button>`}
        </div>
      </div>

      <div class="field">
        <div class="field-label-row">
          <span class="field-label">Rhai script <span class="optional">(optional)</span></span>
          <span class="field-hint">
            ${rhaiLineCount > 0 ? `${rhaiLineCount} lines · ` : ""}Tab / Shift+Tab indents
          </span>
        </div>
        <${RhaiEditor}
          value=${form.rhai_transform || ""}
          onChange=${(next) => change("rhai_transform", next || null)}
        />
      </div>

      <div class="field">
        <div class="field-label-row">
          <label class="field-label" for="sample-input-json">
            Sample input (JSON) <span class="optional">(optional, saved with task)</span>
          </label>
          <div class="action-bar-group">
            ${!sampleInput.trim() &&
            html`<button
              type="button"
              class="btn btn-xs"
              onClick=${() => setSampleInput(SAMPLE_INPUT_EXAMPLE)}
            >
              Insert example
            </button>`}
            <button
              type="button"
              class="btn btn-xs"
              onClick=${formatSample}
              disabled=${!sampleValidation.valid || sampleValidation.empty}
            >
              Format JSON
            </button>
          </div>
        </div>
        <textarea
          id="sample-input-json"
          class="mono"
          value=${sampleInput}
          onInput=${(e) => setSampleInput(e.target.value)}
          rows="6"
          spellcheck="false"
          aria-invalid=${sampleValidation.valid ? "false" : "true"}
          placeholder='[{"text": "example value"}]'
        ></textarea>
        ${!sampleValidation.valid &&
        html`<span class="field-error">Invalid JSON: ${sampleValidation.error}</span>`}
      </div>

      <div class="test-bar">
        <button
          type="button"
          class="btn"
          onClick=${testTransform}
          disabled=${testing || !sampleValidation.valid}
        >
          ${testing ? "Running transform…" : "Test transform"}
        </button>
        ${testResult &&
        html`<button type="button" class="btn btn-ghost btn-xs" onClick=${() => setTestResult(null)}>
          Clear output
        </button>`}
      </div>

      ${testResult &&
      html`<div class=${testResult.error ? "result-panel error" : "result-panel"}>
        <div class="result-panel-head">
          <span class=${testResult.error ? "pill pill-danger" : "pill pill-success"}>
            ${testResult.error ? "Transform error" : "Transform output"}
          </span>
          ${!testResult.error &&
          html`<${CopyButton} text=${JSON.stringify(testResult.result, null, 2)} />`}
        </div>
        <pre>${testResult.error || JSON.stringify(testResult.result, null, 2)}</pre>
      </div>`}
    </section>

    <div class="action-bar">
      <div class="action-bar-group">
        <button type="submit" class="btn btn-primary" disabled=${!canSave}>
          ${saving ? "Saving…" : isNew ? "Create task" : "Save changes"}
          <span class="kbd">⌘S</span>
        </button>
        ${isDirty &&
        html`<button type="button" class="btn" onClick=${resetForm} disabled=${saving}>
          Discard changes
        </button>`}
      </div>
      ${!isNew &&
      html`<button type="button" class="btn btn-danger" onClick=${onDelete} disabled=${saving}>
        Delete task
      </button>`}
    </div>
  </form>`;
}

function LlmForm({
  llmId,
  existingIds,
  value,
  resetToken,
  saving,
  referencingTasks,
  onSave,
  onDelete,
  onDirtyChange,
  onSelectTask,
  formRef,
}) {
  const isNew = !llmId;
  const [newId, setNewId] = useState("");
  const [form, setForm] = useState(value);
  const [showApiKey, setShowApiKey] = useState(false);

  const initialSnapshot = useRef("");

  useEffect(() => {
    setNewId("");
    setForm(value);
    setShowApiKey(false);
    initialSnapshot.current = serializeLlmComparable(llmId || "", value);
    onDirtyChange(false);
  }, [llmId, value, resetToken, onDirtyChange]);

  const currentComparable = serializeLlmComparable(isNew ? newId : llmId, form);
  const isDirty = currentComparable !== initialSnapshot.current;

  useEffect(() => {
    onDirtyChange(isDirty);
  }, [isDirty, onDirtyChange]);

  const trimmedNewId = newId.trim();
  const duplicateId = isNew && trimmedNewId && existingIds.includes(trimmedNewId);

  const hasApiKey = Boolean(form.api_key && form.api_key.trim());
  const hasApiKeyEnv = Boolean(form.api_key_env && form.api_key_env.trim());
  const missingAuth = !hasApiKey && !hasApiKeyEnv;

  const change = (field, next) => setForm((prev) => ({ ...prev, [field]: next }));

  const resetForm = () => {
    setNewId("");
    setForm(value);
    setShowApiKey(false);
  };

  const handleSubmit = (e) => {
    e.preventDefault();
    if (isNew && !trimmedNewId) return;
    if (duplicateId || missingAuth) return;
    onSave(isNew ? trimmedNewId : llmId, {
      ...form,
      api_key: form.api_key?.trim() ? form.api_key : null,
      api_key_env: form.api_key_env?.trim() ? form.api_key_env.trim() : null,
      timeout_seconds: Math.max(0, Math.floor(Number(form.timeout_seconds) || 0)),
      supports_structured_output: form.supports_structured_output !== false,
    });
  };

  const canSave =
    !saving &&
    !duplicateId &&
    !missingAuth &&
    (!isNew || Boolean(trimmedNewId)) &&
    Boolean(form.base_url.trim()) &&
    Boolean(form.model.trim()) &&
    form.timeout_seconds !== "";

  return html`<form ref=${formRef} onSubmit=${handleSubmit}>
    ${isNew &&
    html`<section class="form-section">
      <label class="field">
        <span class="field-label">LLM identifier</span>
        <input
          class="mono"
          value=${newId}
          onInput=${(e) => setNewId(e.target.value)}
          placeholder="e.g. groq-primary"
          aria-invalid=${duplicateId ? "true" : "false"}
          required
          autofocus
        />
        ${duplicateId
          ? html`<span class="field-error">An LLM named "${trimmedNewId}" already exists.</span>`
          : html`<span class="field-hint">Referenced by tasks as Primary or Fallback LLM.</span>`}
      </label>
    </section>`}

    <section class="form-section">
      <div class="section-head">
        <h3>Provider connection</h3>
      </div>

      <label class="field">
        <span class="field-label">Base URL</span>
        <input
          type="url"
          class="mono"
          value=${form.base_url}
          onInput=${(e) => change("base_url", e.target.value)}
          placeholder="https://api.groq.com/openai/v1"
          required
        />
      </label>

      <div class="form-grid">
        <label class="field">
          <span class="field-label">Model</span>
          <input
            class="mono"
            value=${form.model}
            onInput=${(e) => change("model", e.target.value)}
            placeholder="llama-3.3-70b-versatile"
            required
          />
        </label>

        <div class="field">
          <label class="field-label" for="llm-timeout">Timeout (seconds)</label>
          <input
            id="llm-timeout"
            type="number"
            min="0"
            step="1"
            value=${form.timeout_seconds}
            onInput=${(e) =>
              change("timeout_seconds", e.target.value === "" ? "" : Math.max(0, Number(e.target.value)))}
            required
          />
          <div class="preset-row">
            ${TIMEOUT_PRESETS.map(
              (sec) => html`<button
                type="button"
                class=${Number(form.timeout_seconds) === sec ? "preset-btn active" : "preset-btn"}
                onClick=${() => change("timeout_seconds", sec)}
              >
                ${sec}s
              </button>`,
            )}
          </div>
        </div>
      </div>

      <div class="field">
        <label class="checkbox-row">
          <input
            type="checkbox"
            checked=${form.supports_structured_output !== false}
            onChange=${(e) => change("supports_structured_output", e.target.checked)}
          />
          <span>Supports structured output (<code>response_format: json_schema</code>)</span>
        </label>
        <span class="field-hint">
          Enable when this <code>/openai/v1</code>-compatible endpoint and model support JSON Schema
          structured outputs (OpenAI, OpenRouter, Groq, etc.). Disable to prevent structured-output
          tasks from calling this LLM.
        </span>
      </div>

      ${!isNew &&
      form.supports_structured_output === false &&
      referencingTasks.some((ref) => ref.hasStructuredOutput) &&
      (() => {
        const affected = referencingTasks.filter((ref) => ref.hasStructuredOutput);
        return html`<div class="callout callout-warning">
          <span>
            Warning: ${affected.map((ref) => `"${ref.taskId}"`).join(", ")}
            ${affected.length === 1 ? " uses" : " use"} structured output and will skip this LLM
            while structured output is disabled.
          </span>
        </div>`;
      })()}
    </section>

    <section class="form-section">
      <div class="section-head">
        <h3>Provider authentication</h3>
      </div>

      <div class="form-grid">
        <label class="field">
          <span class="field-label">API key <span class="optional">(direct)</span></span>
          <span class="secret-input">
            <input
              type=${showApiKey ? "text" : "password"}
              value=${form.api_key || ""}
              onInput=${(e) => change("api_key", e.target.value)}
              placeholder="Stored directly in config"
              autocomplete="off"
              spellcheck="false"
            />
            <button
              type="button"
              class="btn"
              onClick=${() => setShowApiKey((s) => !s)}
              aria-pressed=${showApiKey}
            >
              ${showApiKey ? "Hide" : "Show"}
            </button>
          </span>
        </label>

        <label class="field">
          <span class="field-label">
            API key environment variable <span class="optional">(fallback)</span>
          </span>
          <input
            class="mono"
            value=${form.api_key_env || ""}
            onInput=${(e) => change("api_key_env", e.target.value)}
            placeholder="GROQ_API_KEY"
            spellcheck="false"
          />
        </label>
      </div>

      ${missingAuth
        ? html`<div class="callout callout-warning">
            Provide either a direct API key or an environment variable name before saving.
          </div>`
        : hasApiKey && hasApiKeyEnv
          ? html`<div class="callout callout-info">
              Both values are set. The direct API key takes precedence over
              <code>${form.api_key_env}</code>.
            </div>`
          : html`<span class="field-hint">
              ${hasApiKey
                ? "Using the direct API key stored in configuration."
                : html`Reading credentials from environment variable <code>${form.api_key_env}</code>.`}
            </span>`}
    </section>

    ${!isNew &&
    html`<section class="form-section">
      <div class="section-head">
        <h3>Used by tasks</h3>
        <span class="field-hint">${referencingTasks.length} linked</span>
      </div>
      ${referencingTasks.length > 0
        ? html`<div class="ref-list">
            ${referencingTasks.map(
              (ref) => html`<button
                type="button"
                class="ref-chip"
                onClick=${() => onSelectTask(ref.taskId)}
              >
                <strong>${ref.taskId}</strong>
                <span class=${ref.role === "Primary" ? "pill pill-accent" : "pill"}>
                  ${ref.role}
                </span>
              </button>`,
            )}
          </div>`
        : html`<span class="field-hint">No tasks currently reference this LLM.</span>`}
    </section>`}

    <div class="action-bar">
      <div class="action-bar-group">
        <button type="submit" class="btn btn-primary" disabled=${!canSave}>
          ${saving ? "Saving…" : isNew ? "Create LLM" : "Save changes"}
          <span class="kbd">⌘S</span>
        </button>
        ${isDirty &&
        html`<button type="button" class="btn" onClick=${resetForm} disabled=${saving}>
          Discard changes
        </button>`}
      </div>
      ${!isNew &&
      html`<button type="button" class="btn btn-danger" onClick=${onDelete} disabled=${saving}>
        Delete LLM
      </button>`}
    </div>
  </form>`;
}

function App() {
  const [authState, setAuthState] = useState("checking"); // checking | authenticated | locked
  const [apiKey, setApiKey] = useState(() => activeApiKey);
  const [authError, setAuthError] = useState("");
  const [authInfo, setAuthInfo] = useState("");
  const [showKeyModal, setShowKeyModal] = useState(false);

  const [gitHash, setGitHash] = useState("");
  const [tab, setTab] = useState("tasks");
  const [taskSubTab, setTaskSubTab] = useState("config"); // config | test | history
  const [data, setData] = useState({ tasks: {}, llms: {} });
  const [selected, setSelected] = useState("");
  const [formVersion, setFormVersion] = useState(0);
  const [filterText, setFilterText] = useState("");
  const [isDirty, setIsDirty] = useState(false);
  const [saving, setSaving] = useState(false);
  const [reloading, setReloading] = useState(false);
  const [loadError, setLoadError] = useState("");
  const [toasts, setToasts] = useState([]);
  const [confirmState, setConfirmState] = useState(null);
  const [externalSample, setExternalSample] = useState(null);

  const formRef = useRef(null);
  const toastCounter = useRef(0);

  const pushToast = useCallback((message, variant = "success") => {
    const id = ++toastCounter.current;
    setToasts((prev) => [...prev.slice(-3), { id, message, variant }]);
    if (variant !== "error") {
      setTimeout(() => {
        setToasts((prev) => prev.filter((t) => t.id !== id));
      }, 4000);
    }
  }, []);

  const dismissToast = useCallback((id) => {
    setToasts((prev) => prev.filter((t) => t.id !== id));
  }, []);

  const updateSessionKey = useCallback((nextKey) => {
    activeApiKey = nextKey;
    saveStoredApiKey(nextKey);
    setApiKey(nextKey);
  }, []);

  const handleUnauthorized = useCallback(
    (message = "Session unauthorized (401). Enter the current private API key to continue.") => {
      updateSessionKey("");
      setData({ tasks: {}, llms: {} });
      setSelected("");
      setIsDirty(false);
      setShowKeyModal(false);
      setConfirmState(null);
      setAuthInfo("");
      setAuthError(message);
      setAuthState("locked");
    },
    [updateSessionKey],
  );

  const fetchAll = useCallback(async (keyOverride = undefined) => {
    const [tasks, llms] = await Promise.all([
      api("api/v1/tasks", {}, keyOverride),
      api("api/v1/llms", {}, keyOverride),
    ]);
    return { tasks, llms };
  }, []);

  // Initial startup load: verify any sessionStorage key without blocking prompts.
  useEffect(() => {
    void fetch("/health")
      .then((r) => (r.ok ? r.json() : null))
      .then((info) => {
        if (info?.git_hash) {
          setGitHash(info.git_hash);
          console.info(`Proxygen git hash: ${info.git_hash}`);
        }
      })
      .catch(() => {});

    (async () => {
      try {
        const loaded = await fetchAll();
        setData(loaded);
        const firstTask = Object.keys(loaded.tasks)[0] || "";
        setSelected(firstTask);
        setAuthState("authenticated");
        setLoadError("");
      } catch (err) {
        if (err.status === 401) {
          const hadStored = Boolean(activeApiKey);
          if (hadStored) {
            updateSessionKey("");
            setAuthError("Your saved API key was rejected. Enter the current private API key.");
          } else {
            setAuthError("");
          }
          setAuthState("locked");
        } else {
          setLoadError(err.message);
          setAuthState("authenticated");
        }
      }
    })();
  }, [fetchAll, updateSessionKey]);

  // Warn only when closing/reloading with unsaved form edits.
  useEffect(() => {
    if (!isDirty) return;
    const onBeforeUnload = (e) => {
      e.preventDefault();
      e.returnValue = "";
    };
    window.addEventListener("beforeunload", onBeforeUnload);
    return () => window.removeEventListener("beforeunload", onBeforeUnload);
  }, [isDirty]);

  // Global Cmd/Ctrl+S shortcut to save the active form.
  useEffect(() => {
    const onKeyDown = (e) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "s") {
        if (authState !== "authenticated" || showKeyModal || confirmState) return;
        if (tab === "tasks" && selected && taskSubTab !== "config") return;
        e.preventDefault();
        formRef.current?.requestSubmit();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [authState, showKeyModal, confirmState, tab, selected, taskSubTab]);

  const guardUnsaved = useCallback(
    (proceed) => {
      if (!isDirty) {
        proceed();
        return;
      }
      setConfirmState({
        title: "Discard unsaved changes?",
        message: "You have unsaved edits in the current form. Continuing will discard them.",
        confirmLabel: "Discard changes",
        danger: true,
        onConfirm: () => {
          setConfirmState(null);
          setIsDirty(false);
          proceed();
        },
      });
    },
    [isDirty],
  );

  const handleUnlock = async (candidateKey) => {
    const loaded = await fetchAll(candidateKey);
    updateSessionKey(candidateKey);
    setData(loaded);
    const firstItem = Object.keys(loaded[tab])[0] || "";
    setSelected(firstItem);
    setFormVersion((v) => v + 1);
    setTaskSubTab("config");
    setAuthError("");
    setAuthInfo("");
    setLoadError("");
    setAuthState("authenticated");
    pushToast("Unlocked for this browser tab.");
  };

  const handleUpdateKey = async (candidateKey) => {
    const loaded = await fetchAll(candidateKey);
    updateSessionKey(candidateKey);
    setData(loaded);
    setLoadError("");
    pushToast(candidateKey ? "API key updated for this tab." : "API key cleared.");
  };

  const handleLock = async () => {
    setShowKeyModal(false);
    updateSessionKey("");
    try {
      const loaded = await fetchAll("");
      setData(loaded);
      pushToast("API key cleared. Server currently allows open access.");
    } catch (err) {
      if (err.status === 401) {
        setData({ tasks: {}, llms: {} });
        setSelected("");
        setIsDirty(false);
        setAuthError("");
        setAuthInfo("Session locked. The API key was purged from this tab.");
        setAuthState("locked");
      } else {
        pushToast(err.message, "error");
      }
    }
  };

  const refreshData = async (preferredTab = tab, preferredId = selected) => {
    try {
      const loaded = await fetchAll();
      setData(loaded);
      setLoadError("");
      if (preferredId && loaded[preferredTab]?.[preferredId]) {
        setSelected(preferredId);
      } else if (preferredId) {
        setSelected(Object.keys(loaded[preferredTab] || {})[0] || "");
      }
      return loaded;
    } catch (err) {
      if (err.status === 401) {
        handleUnauthorized();
      } else {
        setLoadError(err.message);
        pushToast(err.message, "error");
      }
      return null;
    }
  };

  const handleReloadConfig = () => {
    guardUnsaved(async () => {
      setReloading(true);
      try {
        await api("api/v1/config/reload", { method: "POST" });
        const loaded = await refreshData();
        if (loaded) {
          setFormVersion((v) => v + 1);
          pushToast("Configuration reloaded from store.");
        }
      } catch (err) {
        if (err.status === 401) {
          handleUnauthorized();
        } else {
          pushToast(`Reload failed: ${err.message}`, "error");
        }
      } finally {
        setReloading(false);
      }
    });
  };

  const switchTab = (nextTab, nextSelected = undefined) => {
    if (nextTab === tab && nextSelected === undefined) return;
    guardUnsaved(() => {
      setTab(nextTab);
      setTaskSubTab("config");
      setFilterText("");
      setExternalSample(null);
      const targetId =
        nextSelected !== undefined ? nextSelected : Object.keys(data[nextTab] || {})[0] || "";
      setSelected(targetId);
      setFormVersion((v) => v + 1);
    });
  };

  const selectItem = (id) => {
    if (id === selected) return;
    guardUnsaved(() => {
      setSelected(id);
      setTaskSubTab("config");
      setExternalSample(null);
      setFormVersion((v) => v + 1);
    });
  };

  const startNew = () => {
    guardUnsaved(() => {
      setSelected("");
      setTaskSubTab("config");
      setExternalSample(null);
      setFormVersion((v) => v + 1);
    });
  };

  const handleSave = async (id, payload) => {
    const isCreating = !selected;
    setSaving(true);
    try {
      await api(`api/v1/${tab}/${encodeURIComponent(id)}`, {
        method: isCreating ? "POST" : "PUT",
        body: JSON.stringify(payload),
      });
      const loaded = await fetchAll();
      setData(loaded);
      setSelected(id);
      setIsDirty(false);
      setExternalSample(null);
      setFormVersion((v) => v + 1);
      setLoadError("");
      pushToast(`${tab === "tasks" ? "Task" : "LLM"} "${id}" ${isCreating ? "created" : "saved"}.`);
    } catch (err) {
      if (err.status === 401) {
        handleUnauthorized();
      } else {
        pushToast(err.message, "error");
      }
    } finally {
      setSaving(false);
    }
  };

  const handleTestTransform = async (payload) => {
    try {
      return await api("api/v1/tasks/test-transform", {
        method: "POST",
        body: JSON.stringify({
          rhai_transform: payload.rhai_transform,
          sample_input: payload.sample_input,
        }),
      });
    } catch (err) {
      if (err.status === 401) {
        handleUnauthorized();
      }
      throw err;
    }
  };

  const llmReferences = useMemo(() => {
    const map = {};
    for (const [taskId, task] of Object.entries(data.tasks || {})) {
      const hasStructuredOutput = Boolean(task.structured_output);
      if (task.llm_id) {
        (map[task.llm_id] ||= []).push({ taskId, role: "Primary", hasStructuredOutput });
      }
      (task.fallback_llm_ids || []).forEach((fallbackId, idx) => {
        (map[fallbackId] ||= []).push({
          taskId,
          role: `Fallback #${idx + 1}`,
          hasStructuredOutput,
        });
      });
    }
    return map;
  }, [data.tasks]);

  const requestDelete = () => {
    if (!selected) return;
    const refs = tab === "llms" ? llmReferences[selected] || [] : [];
    const warning =
      refs.length > 0
        ? ` Warning: ${refs.length} ${refs.length === 1 ? "task" : "tasks"} (${refs
            .map((r) => r.taskId)
            .join(", ")}) still ${refs.length === 1 ? "references" : "reference"} this LLM.`
        : "";
    setConfirmState({
      title: `Delete ${tab === "tasks" ? "task" : "LLM"} "${selected}"?`,
      message: `This will permanently remove "${selected}" from the active configuration.${warning}`,
      confirmLabel: `Delete ${selected}`,
      danger: true,
      onConfirm: async () => {
        const targetId = selected;
        setConfirmState(null);
        setSaving(true);
        try {
          await api(`api/v1/${tab}/${encodeURIComponent(targetId)}`, {
            method: "DELETE",
          });
          const loaded = await fetchAll();
          setData(loaded);
          const remaining = Object.keys(loaded[tab] || {});
          setSelected(remaining[0] || "");
          setIsDirty(false);
          setTaskSubTab("config");
          setFormVersion((v) => v + 1);
          pushToast(`Deleted "${targetId}".`);
        } catch (err) {
          if (err.status === 401) {
            handleUnauthorized();
          } else {
            pushToast(`Delete failed: ${err.message}`, "error");
          }
        } finally {
          setSaving(false);
        }
      },
    });
  };

  const items = data[tab] || EMPTY_OBJECT;
  const taskIds = useMemo(() => Object.keys(data.tasks || EMPTY_OBJECT), [data.tasks]);
  const llmIds = useMemo(() => Object.keys(data.llms || EMPTY_OBJECT), [data.llms]);
  const taskCount = taskIds.length;
  const llmCount = llmIds.length;

  const filteredIds = useMemo(() => {
    const q = filterText.trim().toLowerCase();
    const keys = Object.keys(items);
    if (!q) return keys;
    return keys.filter((id) => {
      const item = items[id];
      if (id.toLowerCase().includes(q)) return true;
      if (tab === "tasks") {
        return (item.llm_id || "").toLowerCase().includes(q);
      }
      return (
        (item.model || "").toLowerCase().includes(q) ||
        (item.base_url || "").toLowerCase().includes(q)
      );
    });
  }, [items, filterText, tab]);

  const currentValue = useMemo(() => {
    if (selected && items[selected]) return items[selected];
    return tab === "tasks" ? blankTask(llmIds[0] || "") : blankLlm();
  }, [selected, items, tab, llmIds, formVersion]);

  const handleUseHistoryAsSample = (requestJson) => {
    setExternalSample({ text: requestJson, token: Date.now() });
    setTaskSubTab("config");
    pushToast("Loaded cached request into sample input.");
  };

  return html`<div class="shell">
    <header class="topbar">
      <div class="topbar-inner">
        <div class="brand">
          <span class="brand-mark" aria-hidden="true">P</span>
          <div class="brand-text">
            <h1>Proxygen</h1>
            <span class="pill pill-accent">Admin</span>
            ${gitHash && html`<span class="pill pill-mono" title="Running Git revision">${gitHash}</span>`}
          </div>
        </div>

        ${authState === "authenticated" &&
        html`<div class="topbar-actions">
          <button
            type="button"
            class="btn btn-sm"
            onClick=${handleReloadConfig}
            disabled=${reloading}
            title="Reload configuration from backing store"
          >
            ${reloading ? "Reloading…" : "Reload config"}
          </button>
          <button
            type="button"
            class="btn btn-sm"
            onClick=${() => setShowKeyModal(true)}
            title="Manage tab API key"
          >
            <span class=${apiKey ? "status-dot ok" : "status-dot open"} aria-hidden="true"></span>
            ${apiKey ? "API key active" : "Set API key"}
          </button>
        </div>`}
      </div>
    </header>

    ${authState === "checking" &&
    html`<main class="loading-state">Connecting to Proxygen admin API…</main>`}

    ${authState === "locked" &&
    html`<${AuthScreen}
      initialError=${authError}
      infoMessage=${authInfo}
      onUnlock=${handleUnlock}
    />`}

    ${authState === "authenticated" &&
    html`<main class="workspace-wrap">
      ${loadError &&
      html`<div class="callout callout-danger" style="margin-bottom: 1rem" role="alert">
        <span>${loadError}</span>
        <button type="button" class="btn btn-sm" onClick=${() => refreshData()}>Retry</button>
      </div>`}

      <div class="workspace">
        <aside class="sidebar" aria-label="Configuration navigation">
          <div class="segmented" role="tablist" aria-label="Resource type">
            <button
              type="button"
              role="tab"
              aria-selected=${tab === "tasks"}
              class=${tab === "tasks" ? "active" : ""}
              onClick=${() => switchTab("tasks")}
            >
              Tasks <span class="tab-count">${taskCount}</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected=${tab === "llms"}
              class=${tab === "llms" ? "active" : ""}
              onClick=${() => switchTab("llms")}
            >
              LLMs <span class="tab-count">${llmCount}</span>
            </button>
          </div>

          <button type="button" class="btn btn-primary" onClick=${startNew}>
            + New ${tab === "tasks" ? "task" : "LLM"}
          </button>

          <div class="search-box">
            <input
              type="search"
              value=${filterText}
              onInput=${(e) => setFilterText(e.target.value)}
              placeholder=${tab === "tasks" ? "Filter tasks…" : "Filter LLMs…"}
              aria-label=${tab === "tasks" ? "Filter tasks" : "Filter LLMs"}
            />
            ${filterText &&
            html`<button
              type="button"
              class="search-clear"
              onClick=${() => setFilterText("")}
              aria-label="Clear filter"
            >
              ✕
            </button>`}
          </div>

          <div class="sidebar-list">
            ${filteredIds.length > 0
              ? filteredIds.map((id) => {
                  const item = items[id];
                  return html`<button
                    type="button"
                    class=${selected === id ? "list-item selected" : "list-item"}
                    onClick=${() => selectItem(id)}
                  >
                    <span class="list-item-title" title=${id}>${id}</span>
                    ${tab === "tasks"
                      ? html`<span class="list-item-meta">
                          ${item.llm_id && html`<span class="meta-tag">${item.llm_id}</span>`}
                          <span class="meta-tag">${formatTtlBadge(item.cache_ttl_seconds)}</span>
                          ${item.structured_output &&
                          html`<span class="meta-tag meta-tag-accent">Schema</span>`}
                          ${item.reasoning_effort &&
                          html`<span class="meta-tag">Effort: ${item.reasoning_effort}</span>`}
                          ${item.rhai_transform &&
                          html`<span class="meta-tag meta-tag-accent">Rhai</span>`}
                        </span>`
                      : html`<span class="list-item-meta">
                          ${item.model &&
                          html`<span class="meta-tag meta-tag-mono">${item.model}</span>`}
                          <span class="meta-tag">
                            ${item.api_key
                              ? "Direct key"
                              : item.api_key_env
                                ? `Env: ${item.api_key_env}`
                                : "No key"}
                          </span>
                          ${item.supports_structured_output !== false
                            ? html`<span class="meta-tag meta-tag-accent">Structured</span>`
                            : html`<span class="meta-tag">No schema</span>`}
                        </span>`}
                  </button>`;
                })
              : html`<div class="empty-list">
                  ${Object.keys(items).length === 0
                    ? `No ${tab === "tasks" ? "tasks" : "LLMs"} configured yet.`
                    : `No matches for "${filterText}".`}
                </div>`}
          </div>
        </aside>

        <section class="editor-shell">
          <div class="editor-header">
            <div class="editor-title-group">
              <div class="editor-title-row">
                <h2 class="editor-title">
                  ${selected || (tab === "tasks" ? "New task" : "New LLM")}
                </h2>
                ${!selected && html`<span class="pill pill-accent">Draft</span>`}
                ${isDirty && html`<span class="pill pill-warning">Unsaved changes</span>`}
              </div>
              ${selected && tab === "tasks" &&
              html`<div class="editor-subtitle">
                <span class="endpoint-chip">POST /textgen/${selected}</span>
                <${CopyButton} text=${`/textgen/${selected}`} label="Copy path" />
              </div>`}
              ${selected && tab === "llms" && currentValue.model &&
              html`<div class="editor-subtitle">
                <span class="endpoint-chip">${currentValue.model}</span>
              </div>`}
            </div>

            ${selected && tab === "tasks" &&
            html`<div class="subtabs" role="tablist" aria-label="Task view">
              <button
                type="button"
                role="tab"
                aria-selected=${taskSubTab === "config"}
                class=${taskSubTab === "config" ? "active" : ""}
                onClick=${() => setTaskSubTab("config")}
              >
                Configuration
              </button>
              <button
                type="button"
                role="tab"
                aria-selected=${taskSubTab === "test"}
                class=${taskSubTab === "test" ? "active" : ""}
                onClick=${() => setTaskSubTab("test")}
              >
                Test task
              </button>
              <button
                type="button"
                role="tab"
                aria-selected=${taskSubTab === "history"}
                class=${taskSubTab === "history" ? "active" : ""}
                onClick=${() => setTaskSubTab("history")}
              >
                Cached history
              </button>
            </div>`}
          </div>

          <div class="editor-body">
            ${tab === "tasks"
              ? html`
                  <div hidden=${Boolean(selected && taskSubTab !== "config")}>
                    <${TaskForm}
                      key=${selected || `new-task-${formVersion}`}
                      taskId=${selected}
                      existingIds=${taskIds}
                      value=${currentValue}
                      resetToken=${formVersion}
                      llmIds=${llmIds}
                      llms=${data.llms || {}}
                      saving=${saving}
                      externalSample=${externalSample}
                      onSave=${handleSave}
                      onDelete=${requestDelete}
                      onTestTransform=${handleTestTransform}
                      onDirtyChange=${setIsDirty}
                      onNavigateToLlms=${() => switchTab("llms", "")}
                      formRef=${formRef}
                    />
                  </div>
                  ${selected && taskSubTab === "test" &&
                  html`<${TaskTester}
                    taskId=${selected}
                    task=${currentValue}
                    hasApiKey=${Boolean(apiKey)}
                    isDirty=${isDirty}
                    onEditConfig=${() => setTaskSubTab("config")}
                    onOpenHistory=${() => setTaskSubTab("history")}
                    onAuthError=${handleUnauthorized}
                  />`}
                  ${selected && taskSubTab === "history" &&
                  html`<${TaskHistory}
                    taskId=${selected}
                    cacheTtlSeconds=${currentValue.cache_ttl_seconds}
                    onUseAsSample=${handleUseHistoryAsSample}
                    onAuthError=${handleUnauthorized}
                  />`}
                `
              : html`<${LlmForm}
                  key=${selected || `new-llm-${formVersion}`}
                  llmId=${selected}
                  existingIds=${llmIds}
                  value=${currentValue}
                  resetToken=${formVersion}
                  saving=${saving}
                  referencingTasks=${selected ? llmReferences[selected] || [] : []}
                  onSave=${handleSave}
                  onDelete=${requestDelete}
                  onDirtyChange=${setIsDirty}
                  onSelectTask=${(taskId) => switchTab("tasks", taskId)}
                  formRef=${formRef}
                />`}
          </div>
        </section>
      </div>
    </main>`}

    ${showKeyModal &&
    html`<${ApiKeyModal}
      hasKey=${Boolean(apiKey)}
      onSaveKey=${handleUpdateKey}
      onLock=${handleLock}
      onClose=${() => setShowKeyModal(false)}
    />`}

    ${confirmState &&
    html`<${Modal}
      title=${confirmState.title}
      onClose=${() => setConfirmState(null)}
      footer=${html`
        <button type="button" class="btn" onClick=${() => setConfirmState(null)}>Cancel</button>
        <button
          type="button"
          class=${confirmState.danger ? "btn btn-danger-solid" : "btn btn-primary"}
          onClick=${confirmState.onConfirm}
        >
          ${confirmState.confirmLabel}
        </button>
      `}
    >
      <p>${confirmState.message}</p>
    </${Modal}>`}

    <div class="toast-stack" aria-live="polite" aria-atomic="true">
      ${toasts.map(
        (toast) => html`<div
          key=${toast.id}
          class=${`toast toast-${toast.variant}`}
          role=${toast.variant === "error" ? "alert" : "status"}
        >
          <span>${toast.message}</span>
          <button
            type="button"
            class="btn btn-ghost btn-icon"
            onClick=${() => dismissToast(toast.id)}
            aria-label="Dismiss notification"
          >
            ✕
          </button>
        </div>`,
      )}
    </div>
  </div>`;
}

render(html`<${App} />`, document.getElementById("app"));
