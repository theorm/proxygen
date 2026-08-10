import { h, render } from "https://unpkg.com/preact@10.26.4?module";
import {
  useEffect,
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
let apiKey = "";
async function api(path, options = {}) {
  const headers = {
    ...(options.body ? { "Content-Type": "application/json" } : {}),
    ...(apiKey ? { "X-API-Key": apiKey } : {}),
  };
  const r = await fetch(path, { ...options, headers });
  if (r.status === 401) throw new Error("Unauthorized: set the private API key.");
  if (!r.ok) throw new Error((await r.text()) || r.statusText);
  return r.status === 204 ? null : r.json();
}
const blankTask = () => ({
  system_prompt: "",
  llm_id: "",
  fallback_llm_ids: [],
  rhai_transform: null,
  sample_input: null,
  cache_ttl_seconds: 0,
});
const blankLlm = () => ({
  base_url: "",
  api_key: null,
  api_key_env: null,
  model: "",
  timeout_seconds: "",
});
function RhaiEditor({ value, onChange }) {
  const input = useRef(null);
  const preview = useRef(null);
  const highlighted = hljs.highlight(value, { language: "rhai" }).value;
  const syncScroll = () => {
    preview.current.scrollTop = input.current.scrollTop;
    preview.current.scrollLeft = input.current.scrollLeft;
  };
  return html`<div class="code-editor">
    <pre
      ref=${preview}
      class="hljs language-rhai"
      aria-hidden="true"
      dangerouslySetInnerHTML=${{ __html: highlighted }}
    ></pre>
    <textarea
      ref=${input}
      class="code-input"
      value=${value}
      onInput=${(e) => onChange(e.target.value)}
      onScroll=${syncScroll}
      spellcheck="false"
      rows="12"
      aria-label="Rhai transform"
    ></textarea>
  </div>`;
}

function TaskHistory({ taskId }) {
  const [limit, setLimit] = useState(10);
  const [history, setHistory] = useState(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    setHistory(null);
    setError("");
  }, [taskId]);
  const load = async () => {
    setLoading(true);
    try {
      setHistory(await api(`api/v1/tasks/${encodeURIComponent(taskId)}/history?limit=${limit}`));
      setError("");
    } catch (e) {
      setError(e.message);
    } finally {
      setLoading(false);
    }
  };
  return html`<section class="task-history">
    <h2>Cached request history</h2>
    <div class="history-controls">
      <label>Show last <input type="number" min="1" max="100" value=${limit} onInput=${(e) => setLimit(Math.max(1, Math.min(100, Number(e.target.value) || 1)))} /></label>
      <button type="button" onClick=${load} disabled=${loading}>${loading ? "Loading…" : "Load history"}</button>
    </div>
    ${error && html`<p class="history-error">${error}</p>`}
    ${history && (history.length
      ? html`<div class="history-list">${history.map((entry, index) => html`<details><summary>#${index + 1}</summary><h3>Request</h3><pre>${JSON.stringify(entry.request, null, 2)}</pre><h3>Response</h3><pre>${JSON.stringify(entry.response, null, 2)}</pre><h3>Task configuration</h3><pre>${JSON.stringify(entry.task, null, 2)}</pre></details>`)}</div>`
      : html`<p>No cached requests for this task yet.</p>`)}
  </section>`;
}

function TaskForm({ value, resetToken, llmIds, onSave, onTestTransform, taskId }) {
  const [form, setForm] = useState(value);
  const [sampleInput, setSampleInput] = useState(value.sample_input == null ? "" : JSON.stringify(value.sample_input, null, 2));
  const [testResult, setTestResult] = useState(null);
  const [testing, setTesting] = useState(false);
  useEffect(() => {
    setForm(value);
    setSampleInput(value.sample_input == null ? "" : JSON.stringify(value.sample_input, null, 2));
    setTestResult(null);
  }, [value, resetToken]);
  const change = (field, next) => setForm({ ...form, [field]: next });
  const taskWithSample = () => ({
    ...form,
    sample_input: sampleInput.trim() ? JSON.parse(sampleInput) : null,
  });
  const testTransform = async () => {
    setTesting(true);
    try {
      setTestResult({ result: await onTestTransform(taskWithSample()) });
    } catch (e) {
      setTestResult({ error: e.message });
    } finally {
      setTesting(false);
    }
  };
  return html`<form onSubmit=${(e) => { e.preventDefault(); try { onSave(taskWithSample()); } catch (error) { setTestResult({ error: `Sample input must be valid JSON: ${error.message}` }); } }}>
    <label>System prompt<textarea value=${form.system_prompt} onInput=${(e) => change("system_prompt", e.target.value)} rows="7" required></textarea></label>
    <div class="form-grid">
      <label>Primary LLM<select value=${form.llm_id} onChange=${(e) => change("llm_id", e.target.value)} required><option value="" disabled>Select an LLM</option>${llmIds.map((llmId) => html`<option value=${llmId}>${llmId}</option>`)}</select></label>
      <label>Cache TTL (seconds)<input type="number" min="0" step="1" value=${form.cache_ttl_seconds} onInput=${(e) => change("cache_ttl_seconds", Number(e.target.value) || 0)} required /></label>
    </div>
    <label>Fallback LLMs<select multiple size="4" value=${form.fallback_llm_ids} onChange=${(e) => change("fallback_llm_ids", Array.from(e.target.selectedOptions, (option) => option.value))}>${llmIds.filter((llmId) => llmId !== form.llm_id).map((llmId) => html`<option value=${llmId}>${llmId}</option>`)}</select><small>Hold Command/Ctrl to select more than one.</small></label>
    <label>Rhai transform <span class="optional">(optional)</span><${RhaiEditor} value=${form.rhai_transform || ""} onChange=${(next) => change("rhai_transform", next || null)} /><small>Called as <code>transform(item)</code> once for each input-array item.</small></label>
    <label>Sample input (JSON) <span class="optional">(optional)</span><textarea value=${sampleInput} onInput=${(e) => setSampleInput(e.target.value)} rows="7" placeholder='[{"example": "value"}]'></textarea><small>Used by Test transform and saved with this task.</small></label>
    <button type="button" onClick=${testTransform} disabled=${testing}>${testing ? "Testing…" : "Test transform"}</button>
    ${testResult && html`<pre class=${testResult.error ? "transform-result error" : "transform-result"}>${testResult.error || JSON.stringify(testResult.result, null, 2)}</pre>`}
    <button type="submit">Save</button>
    <p>Set cache TTL to 0 to disable caching.</p>
    ${taskId && html`<${TaskHistory} taskId=${taskId} />`}
  </form>`;
}

function LlmForm({ value, resetToken, onSave }) {
  const [form, setForm] = useState(value);
  const [showApiKey, setShowApiKey] = useState(false);
  useEffect(() => {
    setForm(value);
    setShowApiKey(false);
  }, [value, resetToken]);
  const change = (field, next) => setForm({ ...form, [field]: next });
  const save = () => onSave({
    ...form,
    api_key: form.api_key || null,
    api_key_env: form.api_key_env || null,
  });
  return html`<form onSubmit=${(e) => { e.preventDefault(); save(); }}>
    <label>Base URL<input type="url" value=${form.base_url} onInput=${(e) => change("base_url", e.target.value)} required /></label>
    <div class="form-grid">
      <label>API key <span class="secret-input"><input type=${showApiKey ? "text" : "password"} value=${form.api_key || ""} onInput=${(e) => change("api_key", e.target.value)} autocomplete="off" /><button type="button" onClick=${() => setShowApiKey(!showApiKey)} aria-pressed=${showApiKey}>${showApiKey ? "Hide" : "Show"}</button></span></label>
      <label>API key environment variable <span class="optional">(optional)</span><input value=${form.api_key_env || ""} onInput=${(e) => change("api_key_env", e.target.value)} /></label>
      <label>Timeout (seconds)<input type="number" min="0" step="1" value=${form.timeout_seconds} onInput=${(e) => change("timeout_seconds", e.target.value === "" ? "" : Number(e.target.value))} required /></label>
    </div>
    <label>Model<input value=${form.model} onInput=${(e) => change("model", e.target.value)} required /></label>
    <button type="submit">Save</button>
    <p>Set an API key here, or provide an environment-variable name. When both are set, the API key is used.</p>
  </form>`;
}

function Editor({ kind, id, formVersion, value, llmIds, onSave, onDelete, onTestTransform }) {
  const formKey = id || `new-${formVersion}`;
  return html`<section class="editor">
    <p>
      Identifier:
      <strong>${id || "new item (you will be prompted when saving)"}</strong>
    </p>
    ${kind === "task" ? html`<${TaskForm} key=${formKey} value=${value} resetToken=${formVersion} llmIds=${llmIds} onSave=${onSave} onTestTransform=${onTestTransform} taskId=${id} />` : html`<${LlmForm} key=${formKey} value=${value} resetToken=${formVersion} onSave=${onSave} />`}
    ${id && html`<button class="danger" onClick=${onDelete}>Delete</button>`}
  </section>`;
}
function App() {
  const [tab, setTab] = useState("tasks"),
    [data, setData] = useState({ tasks: {}, llms: {} }),
    [selected, setSelected] = useState(""),
    [formVersion, setFormVersion] = useState(0),
    [err, setErr] = useState(""),
    [notice, setNotice] = useState("");
  const load = async () => {
    try {
      setData({
        tasks: await api("api/v1/tasks"),
        llms: await api("api/v1/llms"),
      });
      setErr("");
    } catch (e) {
      setErr(e.message);
    }
  };
  useEffect(() => {
    if (!apiKey) {
      apiKey =
        window.prompt("Private API key (leave blank if no keys are configured):") || "";
    }
    void api("/health")
      .then(({ git_hash }) => console.info(`Proxygen git hash: ${git_hash}`))
      .catch((error) => console.warn("Could not load Proxygen git hash:", error));
    load();
  }, []);
  const items = data[tab];
  const value = selected
    ? items[selected]
    : tab === "tasks"
      ? blankTask()
      : blankLlm();
  const startNew = () => {
    setSelected("");
    setFormVersion((version) => version + 1);
    setErr("");
  };
  const save = async (v) => {
    const id = selected || window.prompt(`New ${tab.slice(0, -1)} identifier:`)?.trim();
    if (!id) return;
    try {
      await api(`api/v1/${tab}/${encodeURIComponent(id)}`, {
        method: selected ? "PUT" : "POST",
        body: JSON.stringify(v),
      });
      setSelected(id);
      setNotice(`${id} saved.`);
      await load();
    } catch (e) {
      setErr(e.message);
    }
  };
  const testTransform = (v) =>
    api("api/v1/tasks/test-transform", {
      method: "POST",
      body: JSON.stringify({
        rhai_transform: v.rhai_transform,
        sample_input: v.sample_input,
      }),
    });
  const del = async () => {
    if (confirm(`Delete ${selected}?`)) {
      await api(`api/v1/${tab}/${encodeURIComponent(selected)}`, {
        method: "DELETE",
      });
      setSelected("");
      setFormVersion((version) => version + 1);
      load();
    }
  };
  return html`<header>
      <h1>Proxygen</h1>
      <span>Admin gateway</span>
    </header>
    ${err && html`<aside>${err} <button onClick=${load}>Retry</button></aside>`}
    ${notice && html`<p class="notice" role="status">${notice}</p>`}
    <nav>
      ${["tasks", "llms"].map(
        (t) =>
          html`<button
            class=${tab === t ? "active" : ""}
            onClick=${() => {
              setTab(t);
              setSelected("");
              setFormVersion((version) => version + 1);
            }}
          >
            ${t}
          </button>`,
      )}
    </nav>
    <div class="grid">
      <section class="list">
        <button onClick=${startNew}>
          + New ${tab.slice(0, -1)}</button
        >${Object.keys(items).map(
          (k) =>
            html`<button
              class=${selected === k ? "selected" : ""}
              onClick=${() => setSelected(k)}
            >
              ${k}
            </button>`,
        )}
      </section>
      <${Editor}
        kind=${tab.slice(0, -1)}
        id=${selected}
        formVersion=${formVersion}
        value=${value}
        llmIds=${Object.keys(data.llms)}
        onSave=${save}
        onDelete=${del}
        onTestTransform=${testTransform}
      />
    </div>`;
}
render(html`<${App} />`, document.getElementById("app"));
