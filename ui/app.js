"use strict";
// Parrot App UI. Renders a `Snapshot` pushed by the Rust side; every action is one explicit command.
// Text from the system (phone names, server errors) is only ever set via textContent.

const tauri = window.__TAURI__;
const invoke = tauri.core.invoke;
const root = document.getElementById("app");
const toastEl = document.getElementById("toast");

let snap = null;
let lastSnapJson = "";
let pending = new Set(); // commands currently in flight, to disable their buttons
let loginEmail = "";
let loginPassword = "";
let activeTab = "bluetooth";
let selectedCallId = null;
let inspectorJsonKind = null;
let editingCallerDraft = "";
let prevCallPhase = "idle";
let activeCallStartMs = 0;
let activeCallWasAnswered = false;
let lastRecordingId = null;
let loadedRecordingUrls = {};
let geminiActive = false;
let geminiStatusText = "Idle (connects automatically on incoming/dialing call)";
let liveTranscript = [];
let whatsappStatus = { desktopRunning: false, processName: null, phoneBtConnected: false };
let whatsappCallActive = false;
let whatsappAgentEnabled = false;
let whatsappCallStartMs = 0;
let geminiApiKey = "";
let geminiKeyConfigured = false;
let geminiKeyPreview = null;
let aiProviders = [];
let newProvKind = "OpenAI";
let newProvName = "";
let newProvBaseUrl = "https://api.openai.com/v1";
let newProvModel = "gpt-realtime";
let newProvApiKey = "";
let activeAssistantId = "asst-1";
let assistantSearch = "";
let assistantFilter = "All";
let editingAssistant = null;
let editorTab = "prompt";
let editorError = "";
let assistants = [
  {
    id: "asst-1",
    name: "Parrot Assistant",
    provider: "Gemini",
    model: "gemini-3.1-flash-live-preview",
    voice: "Aoede",
    objective: "Help with everyday questions and practical tasks through clear, natural conversation; help callers efficiently.",
    systemPrompt: "You are Parrot, a helpful AI voice assistant answering phone calls naturally and concisely.",
    firstMessage: "Hello, welcome to Arsu AI. How can I help you today?",
    replyLanguage: "Automatic",
    inputLanguage: "Automatic",
    turnDetection: "default (server_vad)",
    hangupCall: true,
    handoffToUser: true,
    variables: [],
  },
];
let callHistory = [];

function el(tag, props, ...kids) {
  const node = document.createElement(tag);
  let deferredValue;
  for (const [k, v] of Object.entries(props || {})) {
    if (v === undefined || v === null || v === false) continue;
    if (k === "class") node.className = v;
    else if (k === "onclick") node.addEventListener("click", v);
    else if (k === "onchange") node.addEventListener("change", v);
    else if (k === "oninput") node.addEventListener("input", v);
    else if (k === "onkeydown") node.addEventListener("keydown", v);
    else if (k === "value" && tag === "select") deferredValue = v;
    else if (k in node) node[k] = v;
    else node.setAttribute(k, v);
  }
  for (const kid of kids.flat()) {
    if (kid === null || kid === undefined || kid === false) continue;
    node.append(kid instanceof Node ? kid : document.createTextNode(String(kid)));
  }
  if (deferredValue !== undefined) node.value = deferredValue;
  return node;
}

let toastTimer = null;
function toast(msg) {
  toastEl.textContent = msg;
  toastEl.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (toastEl.hidden = true), 6000);
}

async function syncFromFirestore() {
  try {
    const remoteAssts = await invoke("desktop_list_assistants");
    if (Array.isArray(remoteAssts) && remoteAssts.length) {
      assistants = remoteAssts;
      if (!assistants.some((a) => a.id === activeAssistantId)) {
        activeAssistantId = assistants[0].id;
      }
      const activeAsst = assistants.find((a) => a.id === activeAssistantId) || assistants[0];
      if (activeAsst) await invoke("desktop_set_active_assistant", { assistant: activeAsst });
    }
  } catch (_) { }
  try {
    const remoteHistory = await invoke("desktop_list_call_history");
    if (Array.isArray(remoteHistory) && remoteHistory.length) {
      callHistory = remoteHistory.sort((a, b) => String(b.id).localeCompare(String(a.id)));
      if (!selectedCallId && callHistory[0]) selectedCallId = callHistory[0].id;
    }
  } catch (_) { }
  render();
}

async function run(cmd, args) {
  pending.add(cmd);
  render();
  try {
    const result = await invoke(cmd, args);
    if (result && typeof result === "object" && "signedIn" in result) {
      snap = result;
      lastSnapJson = JSON.stringify(snap);
      if (cmd === "desktop_firebase_login" && snap.firebaseSignedIn) {
        syncFromFirestore();
      } else if (cmd === "desktop_logout") {
        geminiActive = false;
        geminiStatusText = "Idle (connects automatically on incoming/dialing call)";
        liveTranscript = [];
        activeCallStartMs = 0;
        whatsappCallActive = false;
        whatsappAgentEnabled = false;
        prevCallPhase = "idle";
      }
    } else if (typeof result === "string" && result) {
      toast(result);
    }
  } catch (e) {
    const msg = typeof e === "string" ? e : (e && e.message) || "Something went wrong";
    if (!snap || snap.error !== msg) toast(msg);
  } finally {
    pending.delete(cmd);
    render();
  }
}

const busy = (...cmds) => cmds.some((c) => pending.has(c));
function btn(label, cmd, args, opts = {}) {
  return el("button", { class: opts.class || "", disabled: opts.disabled || busy(cmd), onclick: () => run(cmd, args) }, label);
}

// ---- helpers ---------------------------------------------------------------------------------

const NAV_GROUPS = [
  {
    label: "This computer",
    items: [
      { id: "bluetooth", title: "Bluetooth setup" },
      { id: "whatsapp", title: "WhatsApp calls" },
      { id: "device", title: "Device profile" },
      { id: "monitor", title: "Live monitor" },
      { id: "mcp", title: "MCP" },
      { id: "history", title: "Call history" },
    ],
  },
  {
    label: "Configure",
    items: [
      { id: "assistants", title: "Assistants", badge: String(assistants.length) },
      { id: "providers", title: "AI providers" },
      { id: "settings", title: "Settings" },
    ],
  },
  {
    label: "Account",
    items: [
      { id: "billing", title: "Billing" },
      { id: "account", title: "Account" },
    ],
  },
];

function tabTitle(id) {
  for (const g of NAV_GROUPS) {
    const found = g.items.find((i) => i.id === id);
    if (found) return found.title;
  }
  return "Bluetooth setup";
}

function userLabel(s) {
  if (s.signedIn && s.userId) return s.userId;
  if (s.testMode) return "Test mode";
  return "Not signed in";
}

function callPill(call) {
  const label = { idle: "No call", incoming: "Incoming call", dialing: "Dialing", active: "On a call", held: "On hold", held_active: "On hold + active" }[call] || call;
  return el("span", { class: "pill " + (call === "incoming" ? "ring" : call === "idle" ? "" : "on") }, label);
}

// ---- shell sections --------------------------------------------------------------------------

function sidebar(s) {
  const hasPhone = !!s.selectedPhone;
  const authReady = s.signedIn || s.testMode;
  const userText = userLabel(s);

  return el(
    "aside",
    { class: "sidebar" },
    el(
      "div",
      { class: "brand" },
      el("img", { src: "logo.png", alt: "" }),
      el("span", { class: "brand-name" }, "Parrot"),
      el("span", { class: "ver-pill" }, "v" + s.appVersion)
    ),
    ...NAV_GROUPS.map((g) =>
      el(
        "div",
        { class: "nav-group" },
        el("div", { class: "nav-label" }, g.label),
        ...g.items.map((item) =>
          el(
            "button",
            {
              class: "nav-item" + (activeTab === item.id ? " active" : ""),
              onclick: () => {
                activeTab = item.id;
                if (item.id === "whatsapp") {
                  invoke("desktop_whatsapp_status").then((st) => {
                    whatsappStatus = st;
                    render();
                  }).catch(() => {});
                }
                render();
              },
            },
            el("span", { class: "dot" }),
            item.title,
            item.id === "assistants"
              ? el("span", { class: "nav-badge" }, String(assistants.length))
              : item.badge
                ? el("span", { class: "nav-badge" }, item.badge)
                : null
          )
        )
      )
    ),
    el("div", { class: "sidebar-spacer" }),
    el(
      "div",
      { class: "side-status" },
      el(
        "div",
        { class: "side-row" + (hasPhone ? " on" : "") },
        el("span", { class: "k" }, "Your phone"),
        el("span", { class: "v" }, hasPhone ? "Bluetooth connected" : "Bluetooth not connected")
      ),
      el(
        "div",
        { class: "side-row" + (authReady ? " on" : "") },
        el("span", { class: "k" }, "This computer"),
        el("span", { class: "v" }, s.firebaseSignedIn ? "Firebase ready" : s.testMode ? "Test mode active" : s.deviceRegistered ? "Bridge ready" : "Sign in required")
      ),
      el(
        "div",
        { class: "side-row" + (s.firebaseSignedIn ? " on" : "") },
        el("span", { class: "k" }, "Auth"),
        el("span", { class: "v" }, s.firebaseSignedIn ? "Firebase Auth" : s.testMode ? "Local test mode" : "Signed out")
      ),
      el(
        "div",
        { class: "side-user" },
        el("div", { class: "email" }, userText),
        el("div", { class: "sub" }, authReady ? "Welcome aboard" : "Sign in to continue")
      )
    )
  );
}

function topbar(s) {
  const userText = userLabel(s);
  const initial = (userText[0] || "P").toUpperCase();
  return el(
    "header",
    { class: "topbar" },
    el("div", { class: "crumb" }, "This computer", el("span", {}, "/"), el("strong", {}, tabTitle(activeTab))),
    el("div", { class: "topbar-spacer" }),
    el(
      "div",
      { class: "user-chip" },
      el("span", {}, userText),
      el("span", { class: "avatar" }, initial),
      s.signedIn
        ? btn("Sign out", "desktop_logout", {}, { class: "link" })
        : s.testMode
          ? btn("Exit test mode", "desktop_logout", {}, { class: "link" })
          : null
    )
  );
}

function statusbar(s) {
  const phoneState = s.selectedPhone ? "Phone connected" : s.phones.length ? "Phone paired · not connected" : "No phone paired";
  const authState = s.firebaseSignedIn ? "Signed in (Firebase)" : s.testMode ? "Test mode (no login)" : s.signedIn ? "Signed in" : "Signed out";
  return el(
    "footer",
    { class: "statusbar" },
    el("span", {}, "Phone: " + phoneState),
    el("span", {}, "Auth: " + authState),
    el("span", { class: "right" }, "App " + s.appVersion)
  );
}

function banners(s) {
  const out = [];
  if (s.error) out.push(el("div", { class: "banner error", role: "alert" }, s.error));
  if (s.notice && !s.notice.startsWith("Signed in as ")) out.push(el("div", { class: "banner info" }, s.notice));
  if (s.runtimeOwner === "other_process") {
    out.push(el("div", { class: "banner warn" }, "Another Parrot runtime is using the phone. Ask it to release the phone, then connect here."));
  }
  const u = s.update;
  if (u.phase === "available") {
    out.push(el("div", { class: "banner info" }, el("div", { class: "row" }, el("span", {}, `Update ${u.latest} is available.`), btn("Install", "desktop_install_update", {}, { class: "primary" }))));
  } else if (u.phase === "downloading" || u.phase === "installing") {
    out.push(el("div", { class: "banner info" }, u.phase === "downloading" ? "Downloading the update…" : "Installing the update…"));
  } else if (u.error) {
    out.push(el("div", { class: "banner warn" }, u.error));
  }
  return out;
}

// ---- auth view -------------------------------------------------------------------------------

function signInCard(s) {
  return el(
    "div",
    { class: "auth-wrap" },
    el(
      "section",
      { class: "card" },
      el("h2", {}, "Sign in to Parrot App"),
      el("p", { class: "muted" }, "Sign in with your Firebase email and password, or use Test mode for local Bluetooth testing."),
      el(
        "div",
        { class: "fields" },
        el("input", {
          type: "email",
          placeholder: "Email",
          autocomplete: "email",
          value: loginEmail,
          oninput: (e) => (loginEmail = e.target.value),
        }),
        el("input", {
          type: "password",
          placeholder: "Password",
          autocomplete: "current-password",
          value: loginPassword,
          oninput: (e) => (loginPassword = e.target.value),
          onkeydown: (e) => {
            if (e.key === "Enter" && !busy("desktop_firebase_login")) {
              run("desktop_firebase_login", { email: loginEmail, password: loginPassword, signUp: false });
            }
          },
        })
      ),
      el(
        "div",
        { class: "actions" },
        el("button", {
          class: "primary",
          disabled: busy("desktop_firebase_login"),
          onclick: () => run("desktop_firebase_login", { email: loginEmail, password: loginPassword, signUp: false }),
        }, "Sign in"),
        el("button", {
          disabled: busy("desktop_firebase_login"),
          onclick: () => run("desktop_firebase_login", { email: loginEmail, password: loginPassword, signUp: true }),
        }, "Create account"),
        btn("Test mode (no login)", "desktop_enter_test_mode", {}, { class: "link" })
      )
    )
  );
}

// ---- Bluetooth setup tab ---------------------------------------------------------------------

function phoneRow(s, p) {
  const selected = s.selectedPhone === p.id;
  const sub = !p.callingCapable ? "No hands-free calling" : selected ? "Connected" : "Paired";
  const act = selected
    ? btn("Disconnect", "desktop_disconnect_phone")
    : btn("Connect", "desktop_connect_phone", { id: p.id }, { class: "primary", disabled: !p.callingCapable || busy("desktop_connect_phone") });
  return el(
    "li",
    { class: selected ? "selected" : "" },
    el("span", { class: "name" }, p.name, el("span", { class: "sub" }, sub)),
    act,
    el("button", { class: "link danger", title: "Forget this phone", onclick: () => run("desktop_forget_phone", { id: p.id }) }, "Forget")
  );
}

function geminiAgentCard() {
  const activeAsst = assistants.find((a) => a.id === activeAssistantId) || assistants[0];
  return el(
    "div",
    { class: "music" },
    el("h3", {}, "Gemini Live AI Agent"),
    el("p", { class: "muted" }, "Automatically connects when a call is incoming, dialing, or active, and saves the transcript to Firebase Firestore."),
    el(
      "select",
      {
        value: activeAssistantId,
        onchange: async (e) => {
          activeAssistantId = e.target.value;
          const found = assistants.find((a) => a.id === activeAssistantId);
          if (found) {
            try { await invoke("desktop_set_active_assistant", { assistant: found }); } catch (err) { toast(String(err)); }
          }
          render();
        },
      },
      assistants.map((a) => el("option", { value: a.id }, `${a.name} (${a.model})`))
    ),
    el("div", { class: "status-row" },
      el("span", { id: "gemini-pill", class: "pill " + (geminiActive ? "on" : "") },
        geminiStatusText.toLowerCase().startsWith("reconnecting")
          ? "Gemini Live Reconnecting"
          : geminiStatusText.toLowerCase().startsWith("connecting")
            ? "Gemini Live Connecting"
            : geminiActive ? "Gemini Live Connected" : "Gemini Live Idle"
      ),
      el("span", { id: "gemini-status-text", class: "muted" }, geminiStatusText)
    ),
    el(
      "div",
      { class: "actions" },
      btn("Start Gemini Live", "desktop_start_gemini_call", {}, { class: "primary", disabled: geminiActive || !activeAsst }),
      btn("Stop Gemini Live", "desktop_stop_gemini_call", {}, { disabled: !geminiActive }),
      btn("Configure audio", "desktop_open_settings", { page: "sound" })
    ),
    el("div", {
      id: "gemini-live-transcript",
      class: "json-box",
      hidden: liveTranscript.length === 0,
    }, liveTranscript.slice(-6).map((m) => `${m.role}: ${m.text}`).join("\n"))
  );
}

function callsControls(s) {
  const st = s.phoneStatus;
  return el(
    "div",
    { class: "step-body" },
    ["active", "held_active"].includes(st.call) && !st.audioRoutedToLocal
      ? el("div", { class: "banner" }, "Call audio is on the phone. Choose This PC in the phone call audio menu to connect Gemini to the call.")
      : null,
    el(
      "div",
      { class: "status-row" },
      el("span", { class: "pill " + (st.link === "slc_connected" ? "on" : "") }, st.link === "slc_connected" ? "Phone link up" : "Disconnected"),
      callPill(st.call),
      st.audioRoutedToLocal ? el("span", { class: "pill on" }, "Call audio on this PC") : null,
      st.serviceAvailable ? el("span", { class: "pill on" }, "Cell service") : el("span", { class: "pill" }, "No service")
    ),
    el(
      "label",
      { class: "switch" },
      el("span", { class: "text" }, "Answer automatically", el("small", {}, "Your Gemini AI agent picks up incoming calls.")),
      el("input", { type: "checkbox", checked: s.autoAnswer, onchange: (e) => run("desktop_set_auto_answer", { on: e.target.checked }) })
    ),
    el(
      "label",
      { class: "switch" },
      el("span", { class: "text" }, "Route calls to Parrot", el("small", {}, "Turns off Windows' own hands-free calling for this phone.")),
      el("input", {
        type: "checkbox",
        checked: s.accessoryCallsStopped,
        disabled: busy("desktop_stop_accessory_calls", "desktop_restore_accessory_calls"),
        onchange: (e) => run(e.target.checked ? "desktop_stop_accessory_calls" : "desktop_restore_accessory_calls"),
      })
    ),
    geminiAgentCard()
  );
}

function bluetoothPage(s) {
  const paired = s.phones.length > 0;
  const connected = !!s.selectedPhone;
  const selectedObj = s.phones.find((p) => p.id === s.selectedPhone);

  return el(
    "div",
    { class: "page" },
    el("div", { class: "page-head" }, el("h1", {}, "Set up your phone"), el("p", {}, "Connect your phone in four steps.")),
    ...banners(s),
    el(
      "section",
      { class: "hero-card" },
      el("div", { class: "hero-icon " + (connected ? "ready" : "warn") }, connected ? "✓" : "⚠"),
      el(
        "div",
        { class: "hero-body" },
        el("h2", { class: "hero-title " + (connected ? "ready" : "warn") }, connected ? "Ready to call" : "Not ready to call"),
        el("p", { class: "muted" }, connected ? `Connected to ${selectedObj ? selectedObj.name : "your phone"}.` : "Connect your phone to Parrot before calling."),
        el("p", {}, connected ? "Bluetooth hands-free link is active." : paired ? "Next: step 3 · Connect for calls" : "Next: step 1 · Pair your phone in Windows Bluetooth settings"),
        el(
          "div",
          { class: "hero-meta" },
          el("span", { class: "meta-dot " + (connected ? "on" : "") }, "Phone " + (connected ? "Connected" : "Not connected")),
          el("span", { class: "meta-dot " + (connected ? "on" : "") }, "Calling " + (connected ? "Enabled" : "Not enabled")),
          el("span", { class: "meta-dot on" }, "Microphone Allowed"),
          el("span", { class: "meta-dot " + (s.firebaseSignedIn ? "on" : "") }, s.firebaseSignedIn ? "Firebase Signed in" : "Test mode")
        )
      )
    ),
    el(
      "section",
      { class: "step-card" },
      el(
        "div",
        { class: "step-head" },
        el("span", { class: "step-badge " + (paired ? "done" : "") }, paired ? "✓" : "1"),
        el("span", { class: "step-title" }, "Make this PC visible"),
        paired ? el("span", { class: "pill-tag ok" }, "Paired") : null
      ),
      el(
        "div",
        { class: "step-body" },
        el("p", { class: "muted" }, "Pair your phone with this Windows PC over Bluetooth and allow call access."),
        el("div", { class: "actions" }, btn("Windows Bluetooth settings ↗", "desktop_start_pairing"))
      )
    ),
    el(
      "section",
      { class: "step-card" },
      el(
        "div",
        { class: "step-head" },
        el("span", { class: "step-badge " + (paired ? "done" : "") }, paired ? "✓" : "2"),
        el("span", { class: "step-title" }, "Pair your phone"),
        paired ? el("span", { class: "pill-tag ok" }, `${s.phones.length} found`) : null
      ),
      el(
        "div",
        { class: "step-body" },
        el("div", { class: "actions" }, btn("Refresh devices", "desktop_refresh_devices"))
      )
    ),
    el(
      "section",
      { class: "step-card" },
      el(
        "div",
        { class: "step-head" },
        el("span", { class: "step-badge " + (connected ? "done" : "") }, connected ? "✓" : "3"),
        el("span", { class: "step-title" }, "Connect for calls"),
        connected ? el("span", { class: "pill-tag ok" }, "Connected") : null
      ),
      el(
        "div",
        { class: "step-body" },
        paired
          ? el("ul", { class: "phones" }, s.phones.map((p) => phoneRow(s, p)))
          : el("p", { class: "muted" }, "No paired phones found yet. Pair your phone in Bluetooth settings, then click Refresh devices.")
      )
    ),
    el(
      "section",
      { class: "step-card" },
      el(
        "div",
        { class: "step-head" },
        el("span", { class: "step-badge " + (connected ? "done" : "") }, connected ? "✓" : "4"),
        el("span", { class: "step-title" }, "Calls & Gemini Live AI")
      ),
      connected
        ? callsControls(s)
        : el("div", { class: "step-body" }, el("p", { class: "muted" }, "Connect a phone in step 3 to handle calls with your Gemini Live AI agent."), geminiAgentCard())
    )
  );
}

function whatsappPage(s) {
  const activeAsst = assistants.find((a) => a.id === activeAssistantId) || assistants[0];
  const ready = whatsappStatus.desktopRunning || whatsappStatus.phoneBtConnected;

  const startWaCall = async () => {
    try {
      if (activeAsst) {
        await invoke("desktop_set_active_assistant", { assistant: activeAsst });
      }
      liveTranscript = [];
      whatsappCallStartMs = Date.now();
      whatsappCallActive = true;
      whatsappAgentEnabled = true;
      await invoke("desktop_start_gemini_call");
      toast("Gemini Live started for WhatsApp call.");
      render();
    } catch (err) {
      whatsappCallActive = false;
      whatsappAgentEnabled = false;
      toast(String(err));
      render();
    }
  };

  const stopWaCall = async () => {
    try {
      await invoke("desktop_stop_gemini_call");
    } catch (_) {}
    if (whatsappCallStartMs > 0) {
      const secs = Math.max(1, Math.round((Date.now() - whatsappCallStartMs) / 1000));
      const dur = `${Math.floor(secs / 60)}:${String(secs % 60).padStart(2, "0")}`;
      const id = "wa-" + whatsappCallStartMs;
      const entry = {
        id,
        callType: "WhatsApp",
        outcome: "Answered",
        device: whatsappStatus.desktopRunning ? "WhatsApp Desktop" : "WhatsApp (Phone BT)",
        assistant: activeAsst ? activeAsst.name : "Parrot Assistant",
        model: activeAsst ? `${activeAsst.provider} · ${activeAsst.model} · WhatsApp` : "Gemini Live · WhatsApp",
        caller: "WhatsApp Call",
        started: new Date(whatsappCallStartMs).toLocaleString([], { day: "2-digit", month: "short", hour: "2-digit", minute: "2-digit" }),
        duration: dur,
        credits: "0.00",
        events: liveTranscript.length,
        endedBy: "Stopped",
        endReason: "WhatsApp call ended",
        recordingId: lastRecordingId,
        tools: ["hangup_call"],
        messages: liveTranscript.slice(),
      };
      lastRecordingId = null;
      callHistory.unshift(entry);
      selectedCallId = id;
      invoke("desktop_save_call_history", { call: entry }).catch(() => {});
    }
    whatsappCallActive = false;
    whatsappAgentEnabled = false;
    whatsappCallStartMs = 0;
    render();
  };

  return el(
    "div",
    { class: "page" },
    el("div", { class: "page-head" }, el("h1", {}, "WhatsApp calls"), el("p", {}, "Use your Gemini Live AI assistant on WhatsApp calls via Desktop or Phone Bluetooth.")),
    ...banners(s),
    el(
      "section",
      { class: "hero-card" },
      el("div", { class: "hero-icon " + (ready ? "ready" : "warn") }, ready ? "✓" : "⚠"),
      el(
        "div",
        { class: "hero-body" },
        el("h2", { class: "hero-title " + (ready ? "ready" : "warn") },
          whatsappCallActive || geminiActive
            ? "AI active on WhatsApp call"
            : ready
              ? "Ready for WhatsApp calls"
              : "Connect WhatsApp or Phone"
        ),
        el("p", { class: "muted" }, "Answer the WhatsApp call on your PC or phone, then start Gemini Live below. Transcript and local WAV recording save to Call history automatically."),
        el(
          "div",
          { class: "hero-meta" },
          el("span", { class: "meta-dot " + (whatsappStatus.desktopRunning ? "on" : "") },
            whatsappStatus.desktopRunning ? `WhatsApp Desktop (${whatsappStatus.processName})` : "WhatsApp Desktop Not running"
          ),
          el("span", { class: "meta-dot " + (whatsappStatus.phoneBtConnected ? "on" : "") },
            whatsappStatus.phoneBtConnected ? "Phone BT Connected" : "Phone BT Not connected"
          ),
          el("span", { class: "meta-dot " + (geminiActive ? "on" : "") },
            geminiActive ? "Gemini Live Active" : "Gemini Live Idle"
          )
        )
      )
    ),
    el(
      "section",
      { class: "card" },
      el("h2", {}, "1. Launch & detect WhatsApp Desktop"),
      el("p", { class: "muted" }, "For WhatsApp Desktop calls: set WhatsApp's Microphone to CABLE Output (VB-Cable) and keep Speaker on your default output so loopback captures the caller."),
      el(
        "div",
        { class: "actions" },
        btn("Open WhatsApp ↗", "desktop_open_whatsapp"),
        el("button", {
          onclick: async () => {
            try {
              whatsappStatus = await invoke("desktop_whatsapp_status");
              render();
            } catch (err) {
              toast(String(err));
            }
          },
        }, "Refresh status"),
        btn("Audio settings ↗", "desktop_open_settings", { page: "sound" })
      )
    ),
    el(
      "section",
      { class: "card" },
      el("h2", {}, "2. Run Gemini AI on WhatsApp call"),
      el(
        "label",
        { class: "switch" },
        el("span", { class: "text" },
          "WhatsApp AI Agent",
          el("small", {}, whatsappAgentEnabled || whatsappCallActive ? "ON — Gemini AI is active for WhatsApp calls." : "OFF — Gemini AI is inactive.")
        ),
        el("input", {
          type: "checkbox",
          checked: whatsappAgentEnabled || whatsappCallActive,
          onchange: (e) => {
            if (e.target.checked) {
              startWaCall();
            } else {
              stopWaCall();
            }
          },
        })
      ),
      el("p", { class: "muted" }, "For WhatsApp on your phone: answer the call on your phone, route call audio to This PC (Bluetooth), and toggle ON."),
      el(
        "select",
        {
          value: activeAssistantId,
          onchange: async (e) => {
            activeAssistantId = e.target.value;
            const found = assistants.find((a) => a.id === activeAssistantId);
            if (found) {
              try { await invoke("desktop_set_active_assistant", { assistant: found }); } catch (err) { toast(String(err)); }
            }
            render();
          },
        },
        assistants.map((a) => el("option", { value: a.id }, `${a.name} (${a.model})`))
      ),
      el("div", { class: "status-row" },
        el("span", { id: "gemini-pill", class: "pill " + (geminiActive ? "on" : "") },
          geminiActive ? "Gemini Live Connected" : "Gemini Live Idle"
        ),
        el("span", { id: "gemini-status-text", class: "muted" }, geminiStatusText)
      ),
      el(
        "div",
        { class: "actions" },
        el("button", { class: "primary", disabled: geminiActive || !activeAsst, onclick: startWaCall }, "Start Gemini AI on WhatsApp call"),
        el("button", { disabled: !geminiActive, onclick: stopWaCall }, "Stop & save to history")
      ),
      el("div", {
        id: "gemini-live-transcript",
        class: "json-box",
        hidden: liveTranscript.length === 0,
      }, liveTranscript.slice(-8).map((m) => `${m.role}: ${m.text}`).join("\n"))
    )
  );
}

function monitorPage(s) {
  return el(
    "div",
    { class: "page" },
    el("div", { class: "page-head" }, el("h1", {}, "Live monitor"), el("p", {}, "Inspect live Bluetooth call state and test audio.")),
    ...banners(s),
    el(
      "section",
      { class: "card" },
      el("h2", {}, s.selectedPhone ? "Active phone controls" : "No phone connected"),
      s.selectedPhone ? callsControls(s) : el("p", { class: "muted" }, "Go to Bluetooth setup to connect a paired phone first.")
    )
  );
}

function settingsPage(s) {
  return el(
    "div",
    { class: "page" },
    el("div", { class: "page-head" }, el("h1", {}, "Settings"), el("p", {}, "Windows permissions, audio devices, and updates.")),
    ...banners(s),
    el(
      "section",
      { class: "card" },
      el("h2", {}, "Windows settings"),
      el(
        "div",
        { class: "actions" },
        btn("Bluetooth settings ↗", "desktop_open_settings", { page: "bluetooth" }),
        btn("Microphone privacy ↗", "desktop_open_settings", { page: "privacy-microphone" }),
        btn("Sound & recording ↗", "desktop_open_settings", { page: "sound" })
      )
    ),
    el(
      "section",
      { class: "card" },
      el("h2", {}, "Updates"),
      el(
        "div",
        { class: "actions" },
        btn("Check for updates", "desktop_check_update"),
        s.update.phase === "current" ? el("span", { class: "muted" }, "You're up to date.") : null
      )
    )
  );
}

function accountPage(s) {
  return el(
    "div",
    { class: "page" },
    el("div", { class: "page-head" }, el("h1", {}, "Account"), el("p", {}, "Manage your active session.")),
    ...banners(s),
    el(
      "section",
      { class: "card" },
      el("h2", {}, s.firebaseSignedIn ? "Firebase account" : "Local session"),
      el("p", {}, "Signed in as: ", el("strong", {}, userLabel(s))),
      el("div", { class: "actions" }, btn(s.testMode ? "Exit test mode" : "Sign out", "desktop_logout", {}, { class: "danger" }))
    )
  );
}

function isWhatsAppCall(c) {
  if (!c) return false;
  if (c.callType === "WhatsApp") return true;
  if (c.callType === "Normal call") return false;
  const hay = `${c.id || ""} ${c.device || ""} ${c.model || ""} ${c.caller || ""}`.toLowerCase();
  return hay.startsWith("wa-") || hay.includes("whatsapp");
}

function historyPage(s) {
  const call = callHistory.find((c) => c.id === selectedCallId);
  if (!call) {
    return el(
      "div",
      { class: "page" },
      el("div", { class: "page-head" }, el("h1", {}, "Call history"), el("p", {}, "Recent calls handled on this PC.")),
      ...banners(s),
      el(
        "section",
        { class: "card" },
        callHistory.length
          ? el(
            "div",
            { class: "fields" },
            callHistory.map((c) => {
              const isWa = isWhatsAppCall(c);
              return el(
                "div",
                {
                  class: "history-row",
                  onclick: () => {
                    selectedCallId = c.id;
                    editingCallerDraft = c.caller || "";
                    inspectorJsonKind = null;
                    render();
                  },
                },
                el("span", { class: "pill " + (c.outcome === "Answered" ? "on" : "") }, c.outcome),
                el("span", { class: "pill-tag" + (isWa ? " ok" : "") }, isWa ? "WhatsApp" : "Normal call"),
                el("div", { class: "main" }, el("div", { class: "title" }, c.caller), el("div", { class: "sub" }, `${c.started} · ${c.assistant}`)),
                el("span", { class: "muted" }, c.duration),
                el("span", { class: "muted" }, "›")
              );
            })
          )
          : el("p", { class: "muted" }, "No calls recorded yet. Incoming or answered calls will appear here.")
      )
    );
  }
  const isWa = isWhatsAppCall(call);
  const callTypeLabel = isWa ? "WhatsApp" : "Normal call";
  if (!editingCallerDraft && call.caller) editingCallerDraft = call.caller;

  const transcriptList = el(
    "div",
    { class: "transcript-scroll" },
    call.messages.map((m) =>
      el(
        "div",
        { class: "msg-group " + m.role },
        el("span", { class: "msg-sender" }, m.role === "assistant" ? "Assistant" : "Caller"),
        el("div", { class: "msg-bubble" }, m.text),
        el("span", { class: "msg-time" }, m.time)
      )
    )
  );

  const jsonData =
    inspectorJsonKind === "record"
      ? JSON.stringify({ id: call.id, outcome: call.outcome, device: call.device, caller: call.caller, started: call.started, duration: call.duration, events: call.events, endReason: call.endReason }, null, 2)
      : inspectorJsonKind === "quality"
        ? JSON.stringify({ transport: "Bluetooth HFP", sampleRateHz: 16000, packetLossPct: 0.0, avgLatencyMs: 42 }, null, 2)
        : null;

  return el(
    "div",
    { class: "replay-wrap" },
    el(
      "div",
      { class: "replay-meta" },
      el("button", { class: "link", onclick: () => { selectedCallId = null; inspectorJsonKind = null; render(); } }, "← History"),
      el("div", { class: "replay-title" }, "Call replay", el("span", { class: "pill on" }, call.outcome.toUpperCase()), el("span", { class: "pill-tag" + (isWa ? " ok" : "") }, callTypeLabel)),
      el("div", { class: "meta-col" }, el("span", { class: "ml" }, "Device"), el("span", { class: "mv" }, call.device)),
      el("div", { class: "meta-col" }, el("span", { class: "ml" }, "Assistant"), el("span", { class: "mv" }, call.assistant), el("span", { class: "ms" }, call.model)),
      el("div", { class: "meta-col" }, el("span", { class: "ml" }, "Caller"), el("span", { class: "mv" }, call.caller)),
      el("div", { class: "meta-col" }, el("span", { class: "ml" }, "Started"), el("span", { class: "mv" }, call.started)),
      el("div", { class: "meta-col" }, el("span", { class: "ml" }, "Duration"), el("span", { class: "mv" }, call.duration)),
      el("div", { class: "meta-col" }, el("span", { class: "ml" }, "Credits"), el("span", { class: "mv" }, call.credits))
    ),
    el(
      "div",
      { class: "replay-body" },
      el(
        "div",
        { class: "transcript-pane" },
        transcriptList,
        el("button", { class: "latest-btn", onclick: () => { transcriptList.scrollTop = transcriptList.scrollHeight; } }, "↓ Latest messages")
      ),
      el(
        "aside",
        { class: "inspector" },
        el(
          "div",
          { class: "insp-sec" },
          el("span", { class: "insp-label" }, "Recording"),
          call.recordingId
            ? loadedRecordingUrls[call.recordingId]
              ? el("audio", { controls: true, style: "width:100%", src: loadedRecordingUrls[call.recordingId] })
              : el("button", {
                  onclick: async () => {
                    try {
                      loadedRecordingUrls[call.recordingId] = await invoke("desktop_get_recording_data", { id: call.recordingId });
                      render();
                    } catch (err) {
                      toast(String(err));
                    }
                  },
                }, "Load local recording")
            : el("p", { class: "muted" }, "No local recording saved for this call.")
        ),
        el(
          "div",
          { class: "insp-sec" },
          el("div", { class: "insp-head" }, el("span", { class: "insp-label" }, "This call"), el("button", { onclick: () => { inspectorJsonKind = inspectorJsonKind === "record" ? null : "record"; render(); } }, "Full report")),
          el("div", { class: "kv-row" }, el("span", { class: "k" }, "Type"), el("span", { class: "v" }, el("span", { class: "pill-tag" + (isWa ? " ok" : "") }, callTypeLabel))),
          el("div", { class: "kv-row" }, el("span", { class: "k" }, "Outcome"), el("span", { class: "v" }, el("span", { class: "pill on" }, call.outcome))),
          el("div", { class: "field-group", style: "margin-top:4px" },
            el("span", { class: "k", style: "font-size:12px;color:var(--muted)" }, "Caller name / number"),
            el("div", { class: "actions" },
              el("input", {
                type: "text",
                style: "flex:1",
                placeholder: "Enter name or number",
                value: editingCallerDraft,
                oninput: (e) => (editingCallerDraft = e.target.value),
              }),
              el("button", {
                onclick: async () => {
                  const next = editingCallerDraft.trim();
                  if (!next) return;
                  call.caller = next;
                  call.callType = callTypeLabel;
                  render();
                  try {
                    await invoke("desktop_save_call_history", { call });
                    toast(`Saved caller "${next}".`);
                  } catch (err) {
                    toast(`Updated locally (Firestore: ${err})`);
                  }
                },
              }, "Save")
            )
          ),
          el("div", { class: "kv-row" }, el("span", { class: "k" }, "Events"), el("span", { class: "v" }, String(call.events))),
          el("div", { class: "kv-row" }, el("span", { class: "k" }, "Ended by"), el("span", { class: "v" }, call.endedBy)),
          el("div", { class: "kv-row" }, el("span", { class: "k" }, "End reason"), el("span", { class: "v" }, call.endReason))
        ),
        el(
          "div",
          { class: "insp-sec" },
          el("span", { class: "insp-label" }, "Tools"),
          el("div", { class: "tools-wrap" }, call.tools.map((t) => el("span", { class: "tool-tag" }, t)))
        ),
        el(
          "div",
          { class: "insp-sec" },
          el("div", { class: "kv-row" }, el("span", { class: "insp-label" }, "Call record"), el("button", { onclick: () => { inspectorJsonKind = inspectorJsonKind === "record" ? null : "record"; render(); } }, "JSON")),
          el("div", { class: "kv-row" }, el("span", { class: "insp-label" }, "Call quality"), el("button", { onclick: () => { inspectorJsonKind = inspectorJsonKind === "quality" ? null : "quality"; render(); } }, "JSON")),
          jsonData ? el("pre", { class: "json-box" }, jsonData) : null
        ),
        el(
          "div",
          { class: "insp-sec" },
          el("button", {
            class: "danger",
            onclick: async () => {
              callHistory = callHistory.filter((c) => c.id !== call.id);
              selectedCallId = null;
              inspectorJsonKind = null;
              render();
              try { await invoke("desktop_delete_call_history", { id: call.id, recordingId: call.recordingId || null }); } catch (_) { }
              if (call.recordingId) delete loadedRecordingUrls[call.recordingId];
            },
          }, "🗑 Delete call history")
        )
      )
    )
  );
}

function assistantsPage(s) {
  if (!editingAssistant) {
    const q = assistantSearch.trim().toLowerCase();
    const list = assistants.filter((a) => {
      if (assistantFilter !== "All" && a.provider !== assistantFilter) return false;
      if (q && !a.name.toLowerCase().includes(q) && !a.objective.toLowerCase().includes(q)) return false;
      return true;
    });
    return el(
      "div",
      { class: "page" },
      el(
        "div",
        { class: "asst-head" },
        el(
          "div",
          { class: "page-head" },
          el("h1", {}, "Assistants"),
          el("p", {}, "Reusable call templates the AI picks by name — objective, voice, provider, and guardrails.")
        ),
        el("button", {
          class: "primary",
          onclick: () => {
            editingAssistant = {
              id: null,
              name: "personal assistant",
              provider: "openai (platform)",
              model: "gpt-realtime",
              voice: "marin",
              objective: "",
              systemPrompt: "you are my personal assistant",
              firstMessage: "",
              replyLanguage: "Automatic",
              inputLanguage: "Automatic",
              turnDetection: "default (server_vad)",
              hangupCall: false,
              handoffToUser: false,
              variables: [],
              unsaved: true,
            };
            editorTab = "prompt";
            editorError = "";
            render();
          },
        }, "+ New assistant")
      ),
      ...banners(s),
      el(
        "div",
        { class: "asst-toolbar" },
        el("input", {
          class: "search-input",
          type: "text",
          placeholder: "Search assistants...",
          value: assistantSearch,
          oninput: (e) => {
            assistantSearch = e.target.value;
            render();
          },
        }),
        el(
          "div",
          { class: "filter-pills" },
          ["All", "Gemini", "openai (platform)"].map((f) =>
            el("button", {
              class: "filter-pill" + (assistantFilter === f ? " active" : ""),
              onclick: () => {
                assistantFilter = f;
                render();
              },
            }, f === "openai (platform)" ? "OpenAI" : f)
          )
        )
      ),
      el(
        "div",
        { class: "asst-grid" },
        list.map((a) => {
          const isActive = a.id === activeAssistantId;
          const tools = ["send_dtmf", "report_to_admin", "request_info"]
            .concat(a.hangupCall ? ["hangup_call"] : [])
            .concat(a.handoffToUser ? ["handoff_to_user"] : []);
          return el(
            "div",
            {
              class: "asst-card" + (isActive ? " selected" : ""),
              onclick: () => {
                editingAssistant = JSON.parse(JSON.stringify(a));
                editingAssistant.unsaved = false;
                editorTab = "prompt";
                editorError = "";
                render();
              },
            },
            el(
              "div",
              { class: "insp-head" },
              el("div", { class: "asst-card-title" }, "✦ ", a.name),
              isActive
                ? el("span", { class: "pill-tag ok" }, "Active")
                : el("button", {
                    class: "primary",
                    onclick: async (e) => {
                      e.stopPropagation();
                      activeAssistantId = a.id;
                      try {
                        await invoke("desktop_set_active_assistant", { assistant: a });
                        toast(`Selected assistant "${a.name}".`);
                      } catch (err) {
                        toast(String(err));
                      }
                      render();
                    },
                  }, "Select")
            ),
            el("div", { class: "asst-card-sub" }, `${a.provider} · ${a.model} · voice`),
            el("div", { class: "tools-wrap" }, tools.map((t) => el("span", { class: "tool-tag" }, t))),
            el("div", { class: "asst-card-desc" }, a.objective || a.systemPrompt)
          );
        })
      )
    );
  }

  const a = editingAssistant;
  const saveAssistant = async () => {
    if (!a.name.trim()) {
      editorError = "Couldn't save. A name is required before saving.";
      render();
      return;
    }
    editorError = "";
    if (!a.id) {
      a.id = "asst-" + Date.now();
      assistants.unshift(JSON.parse(JSON.stringify(a)));
    } else {
      const idx = assistants.findIndex((x) => x.id === a.id);
      if (idx >= 0) assistants[idx] = JSON.parse(JSON.stringify(a));
    }
    activeAssistantId = a.id;
    a.unsaved = false;
    try {
      await invoke("desktop_set_active_assistant", { assistant: a });
      await invoke("desktop_save_assistant", { assistant: a });
      toast(`Saved assistant "${a.name}" to Firebase Firestore.`);
    } catch (err) {
      toast(`Saved locally (Firestore: ${err})`);
    }
    render();
  };

  const tabContent = () => {
    if (editorTab === "prompt") {
      return el(
        "div",
        { class: "field-group" },
        el(
          "div",
          { class: "insp-head" },
          el("span", { class: "field-label" }, "System prompt"),
          el(
            "div",
            { class: "actions" },
            el("button", {
              class: "link",
              onclick: () => {
                a.systemPrompt += (a.systemPrompt ? " " : "") + "{{CALLER_NAME}}";
                a.unsaved = true;
                render();
              },
            }, "Insert variable"),
            el("button", {
              class: "link",
              onclick: () => toast(a.systemPrompt || "Prompt is empty."),
            }, "Preview")
          )
        ),
        el("textarea", {
          class: "prompt-area",
          value: a.systemPrompt,
          oninput: (e) => {
            a.systemPrompt = e.target.value;
            a.unsaved = true;
          },
        })
      );
    }
    if (editorTab === "model") {
      return el(
        "div",
        { class: "two-col" },
        el(
          "div",
          { class: "fields" },
          el("h2", {}, "Identity"),
          el("div", { class: "field-group" }, el("span", { class: "field-label" }, "Name"), el("input", {
            type: "text",
            value: a.name,
            oninput: (e) => {
              a.name = e.target.value;
              a.unsaved = true;
            },
          })),
          el("div", { class: "field-group" }, el("span", { class: "field-label" }, "Objective"), el("textarea", {
            class: "small-area",
            value: a.objective,
            oninput: (e) => {
              a.objective = e.target.value;
              a.unsaved = true;
            },
          })),
          el("h2", {}, "Behavior"),
          el("div", { class: "field-group" }, el("span", { class: "field-label" }, "First message"), el("textarea", {
            class: "small-area",
            placeholder: "Opening line the assistant speaks",
            value: a.firstMessage,
            oninput: (e) => {
              a.firstMessage = e.target.value;
              a.unsaved = true;
            },
          }))
        ),
        el(
          "div",
          { class: "fields" },
          el("h2", {}, "Tuning"),
          el("div", { class: "field-group" },
            el("span", { class: "field-label" }, "Reply language"),
            el("select", {
              value: a.replyLanguage,
              onchange: (e) => { a.replyLanguage = e.target.value; a.unsaved = true; },
            }, ["Automatic", "English", "Hindi"].map((l) => el("option", { value: l }, l))),
            el("span", { class: "field-hint" }, "The assistant is instructed to reply in this language. Automatic adds no language instruction.")
          ),
          el("div", { class: "field-group" },
            el("span", { class: "field-label" }, "Input recognition language"),
            el("select", {
              value: a.inputLanguage,
              onchange: (e) => { a.inputLanguage = e.target.value; a.unsaved = true; },
            }, ["Automatic", "English", "Hindi"].map((l) => el("option", { value: l }, l)))
          ),
          el("h2", {}, "Turn-taking"),
          el("div", { class: "field-group" },
            el("span", { class: "field-label" }, "Turn detection"),
            el("select", {
              value: a.turnDetection,
              onchange: (e) => { a.turnDetection = e.target.value; a.unsaved = true; },
            }, ["default (server_vad)", "semantic_vad", "disabled"].map((t) => el("option", { value: t }, t))),
            el("span", { class: "field-hint" }, "server_vad ends the caller's turn on silence; semantic_vad waits until the caller sounds finished.")
          )
        )
      );
    }
    if (editorTab === "tools") {
      return el(
        "div",
        { class: "fields" },
        el("h2", {}, "Tools"),
        el("p", { class: "muted" }, "Actions the AI can take during a call."),
        ["send_dtmf", "report_to_admin", "request_info"].map((t) =>
          el("div", { class: "tool-row" }, el("span", { class: "tool-tag" }, t), el("span", { class: "always-on" }, "always on"))
        ),
        el("div", { class: "tool-row" },
          el("span", { class: "tool-tag" }, "hangup_call"),
          el("input", { type: "checkbox", checked: a.hangupCall, onchange: (e) => { a.hangupCall = e.target.checked; a.unsaved = true; } })
        ),
        el("div", { class: "tool-row" },
          el("span", { class: "tool-tag" }, "handoff_to_user"),
          el("input", { type: "checkbox", checked: a.handoffToUser, onchange: (e) => { a.handoffToUser = e.target.checked; a.unsaved = true; } })
        ),
        el("h2", {}, "Input variables · {{...}} in the prompt"),
        el("p", { class: "muted" }, "Every variable carries a default value set here."),
        a.variables.map((v, i) =>
          el("div", { class: "actions" },
            el("input", { type: "text", placeholder: "NAME", value: v.key, oninput: (e) => { v.key = e.target.value; a.unsaved = true; } }),
            el("input", { type: "text", placeholder: "Default value", value: v.val, oninput: (e) => { v.val = e.target.value; a.unsaved = true; } }),
            el("button", { class: "link danger", onclick: () => { a.variables.splice(i, 1); a.unsaved = true; render(); } }, "Remove")
          )
        ),
        el("div", { class: "actions" }, el("button", {
          onclick: () => {
            a.variables.push({ key: "CALLER_NAME", val: "Guest" });
            a.unsaved = true;
            render();
          },
        }, "+ Add variable")),
        el("h2", {}, "Output variables"),
        el("p", { class: "muted" }, "Fields the postcall pass extracts from the transcript (best-effort).")
      );
    }
    return el("pre", { class: "json-box", style: "max-height:none" }, JSON.stringify(a, null, 2));
  };

  return el(
    "div",
    { class: "editor-wrap" },
    el(
      "div",
      { class: "editor-top" },
      el("button", { class: "link", onclick: () => { editingAssistant = null; render(); } }, "← Assistants"),
      el("strong", {}, a.name || "Untitled assistant"),
      el("div", { class: "topbar-spacer" }),
      a.unsaved ? el("span", { class: "unsaved-dot" }, "● Unsaved") : null,
      a.id && assistants.length > 1
        ? el("button", {
            class: "danger",
            onclick: async () => {
              const delId = a.id;
              assistants = assistants.filter((x) => x.id !== delId);
              if (activeAssistantId === delId && assistants[0]) {
                activeAssistantId = assistants[0].id;
                invoke("desktop_set_active_assistant", { assistant: assistants[0] }).catch(() => {});
              }
              editingAssistant = null;
              render();
              try { await invoke("desktop_delete_assistant", { id: delId }); } catch (_) {}
            },
          }, "Delete")
        : null,
      el("button", {
        onclick: async () => {
          await invoke("desktop_set_active_assistant", { assistant: a });
          run(geminiActive ? "desktop_stop_gemini_call" : "desktop_start_gemini_call");
        },
      }, geminiActive ? "Stop test" : "Test Live"),
      el("button", { class: "primary", onclick: saveAssistant }, a.id ? "Save" : "Create")
    ),
    el(
      "div",
      { class: "editor-tabs" },
      [
        { id: "prompt", label: "Prompt" },
        { id: "model", label: "Model" },
        { id: "tools", label: "Tools" },
        { id: "json", label: "JSON" },
      ].map((t) =>
        el("button", {
          class: "editor-tab" + (editorTab === t.id ? " active" : ""),
          onclick: () => {
            editorTab = t.id;
            render();
          },
        }, t.label)
      )
    ),
    el(
      "div",
      { class: "editor-body" },
      el(
        "div",
        { class: "editor-main" },
        editorError ? el("div", { class: "banner error" }, editorError) : null,
        tabContent()
      ),
      el(
        "aside",
        { class: "editor-side" },
        el("h2", {}, "Model"),
        el("div", { class: "field-group" },
          el("span", { class: "field-label" }, "Provider"),
          el("select", {
            value: a.provider,
            onchange: (e) => {
              a.provider = e.target.value;
              const nextModels = modelsForProvider(a.provider);
              if (nextModels.length && !nextModels.includes(a.model)) {
                a.model = nextModels[0];
              }
              a.unsaved = true;
              render();
            },
          }, Array.from(new Set(["Gemini", "openai (platform)", ...aiProviders.map((p) => p.name)])).map((p) => el("option", { value: p }, p)))
        ),
        el("div", { class: "tools-wrap" },
          ["tool calling", "reply language", "first-speaker control", "barge-in on our leg"].map((tag) =>
            el("span", { class: "tool-tag" }, tag)
          )
        ),
        el("button", {
          class: "link",
          onclick: () => { activeTab = "providers"; editingAssistant = null; render(); },
        }, "Manage providers →"),
        el("div", { class: "field-group" },
          el("span", { class: "field-label" }, "Model"),
          (() => {
            const models = modelsForProvider(a.provider);
            if (models.length && !models.includes(a.model)) {
              a.model = models[0];
            }
            return el("select", {
              value: a.model,
              onchange: (e) => {
                a.model = e.target.value;
                a.unsaved = true;
                render();
              },
            }, models.map((m) => el("option", { value: m }, m)));
          })()
        ),
        el("div", { class: "field-group" },
          el("span", { class: "field-label" }, "Voice"),
          el("div", { class: "actions" },
            el("select", {
              style: "flex:1",
              value: a.voice,
              onchange: (e) => { a.voice = e.target.value; a.unsaved = true; render(); },
            }, voicesForProvider(a.provider).map((v) => el("option", { value: v }, v))),
            el("button", {
              title: "Test Gemini Live",
              onclick: async () => {
                await invoke("desktop_set_active_assistant", { assistant: a });
                run(geminiActive ? "desktop_stop_gemini_call" : "desktop_start_gemini_call");
              },
            }, geminiActive ? "■" : "▶")
          )
        )
      )
    )
  );
}

function modelsForProvider(providerName) {
  const saved = aiProviders.find((p) => p.name === providerName);
  const kind = (saved ? saved.kind : providerName || "").toLowerCase();
  if (kind.includes("openai") || kind.includes("chatgpt") || kind.includes("gpt")) {
    const base = ["gpt-realtime", "gpt-4o-realtime-preview", "gpt-4o-mini-realtime-preview"];
    return saved && saved.model ? Array.from(new Set([saved.model, ...base])) : base;
  }
  if (kind.includes("gemini") || kind.includes("google")) {
    const base = ["gemini-3.1-flash-live-preview", "gemini-2.5-flash-native-audio-preview-12-2025", "gemini-2.5-flash"];
    return saved && saved.model ? Array.from(new Set([saved.model, ...base])) : base;
  }
  if (saved && saved.model) return [saved.model];
  return ["custom-model"];
}

function voicesForProvider(providerName) {
  const saved = aiProviders.find((p) => p.name === providerName);
  const kind = (saved ? saved.kind : providerName || "").toLowerCase();
  if (kind.includes("openai") || kind.includes("chatgpt") || kind.includes("gpt")) {
    return ["marin", "alloy", "ash", "ballad", "coral", "echo", "sage", "shimmer", "verse"];
  }
  return ["Aoede", "Puck", "Charon", "Kore", "Fenrir"];
}

function providersPage(s) {
  const defaultsForKind = (kind) => {
    if (kind === "Gemini") return { url: "https://generativelanguage.googleapis.com", model: "gemini-3.1-flash-live-preview" };
    if (kind === "OpenAI") return { url: "https://api.openai.com/v1", model: "gpt-realtime" };
    return { url: "", model: "" };
  };
  return el(
    "div",
    { class: "page" },
    el("div", { class: "page-head" }, el("h1", {}, "AI providers"), el("p", {}, "Add Gemini, OpenAI, or any custom AI API provider.")),
    ...banners(s),
    el(
      "section",
      { class: "card" },
      el("h2", {}, "Google Gemini Live (Built-in)"),
      el("div", { class: "status-row" },
        el("span", { class: "pill " + (geminiKeyConfigured ? "on" : "") }, geminiKeyConfigured ? "API key configured" : "API key not configured"),
        geminiKeyPreview ? el("span", { class: "tool-tag" }, geminiKeyPreview) : null
      ),
      el("p", { class: "muted" }, "Used for real-time voice conversations. Saving stores the key in Windows Credential Manager (never shown back in plain text)."),
      el("input", {
        type: "password",
        placeholder: geminiKeyConfigured ? "Enter new Gemini API Key to replace saved key" : "Enter Gemini API Key",
        value: geminiApiKey,
        oninput: (e) => (geminiApiKey = e.target.value),
      }),
      el(
        "div",
        { class: "actions" },
        el("button", {
          class: "primary",
          onclick: async () => {
            try {
              await invoke("desktop_set_gemini_api_key", { apiKey: geminiApiKey });
              geminiKeyConfigured = true;
              try { geminiKeyPreview = await invoke("desktop_get_gemini_api_key_preview"); } catch (_) {}
              geminiApiKey = "";
              toast("Gemini API key saved.");
              render();
            } catch (err) {
              toast(String(err));
            }
          },
        }, "Save API key")
      )
    ),
    aiProviders.length
      ? el(
          "section",
          { class: "card" },
          el("h2", {}, "Saved providers"),
          el(
            "div",
            { class: "fields" },
            aiProviders.map((p) =>
              el(
                "div",
                { class: "history-row", style: "cursor:default" },
                el("span", { class: "pill on" }, p.kind),
                el("div", { class: "main" },
                  el("div", { class: "title" }, p.name),
                  el("div", { class: "sub" }, `${p.model || "default model"}${p.baseUrl ? " · " + p.baseUrl : ""}`)
                ),
                el("span", { class: "pill-tag ok" }, p.hasKey ? "Key saved" : "No key"),
                el("button", {
                  class: "link danger",
                  onclick: async () => {
                    try {
                      aiProviders = await invoke("desktop_delete_provider", { id: p.id });
                      toast(`Removed provider "${p.name}".`);
                      render();
                    } catch (err) {
                      toast(String(err));
                    }
                  },
                }, "Delete")
              )
            )
          )
        )
      : null,
    el(
      "section",
      { class: "card" },
      el("h2", {}, "Add provider"),
      el(
        "div",
        { class: "two-col" },
        el("div", { class: "field-group" },
          el("span", { class: "field-label" }, "Provider type"),
          el("select", {
            value: newProvKind,
            onchange: (e) => {
              newProvKind = e.target.value;
              const d = defaultsForKind(newProvKind);
              newProvBaseUrl = d.url;
              newProvModel = d.model;
              render();
            },
          }, ["Gemini", "OpenAI", "Other"].map((k) => el("option", { value: k }, k)))
        ),
        el("div", { class: "field-group" },
          el("span", { class: "field-label" }, "Name"),
          el("input", {
            type: "text",
            placeholder: "e.g. OpenAI Realtime",
            value: newProvName,
            oninput: (e) => (newProvName = e.target.value),
          })
        ),
        el("div", { class: "field-group" },
          el("span", { class: "field-label" }, "API Base URL"),
          el("input", {
            type: "text",
            placeholder: "https://api.example.com/v1",
            value: newProvBaseUrl,
            oninput: (e) => (newProvBaseUrl = e.target.value),
          })
        ),
        el("div", { class: "field-group" },
          el("span", { class: "field-label" }, "Default model"),
          el("input", {
            type: "text",
            placeholder: "e.g. gpt-realtime",
            value: newProvModel,
            oninput: (e) => (newProvModel = e.target.value),
          })
        )
      ),
      el("div", { class: "field-group" },
        el("span", { class: "field-label" }, "API Key"),
        el("input", {
          type: "password",
          placeholder: "Paste API key",
          value: newProvApiKey,
          oninput: (e) => (newProvApiKey = e.target.value),
        })
      ),
      el(
        "div",
        { class: "actions" },
        el("button", {
          class: "primary",
          onclick: async () => {
            try {
              const name = newProvName.trim() || newProvKind;
              aiProviders = await invoke("desktop_save_provider", {
                provider: {
                  id: null,
                  kind: newProvKind,
                  name,
                  baseUrl: newProvBaseUrl,
                  model: newProvModel,
                  apiKey: newProvApiKey,
                },
              });
              if (newProvKind === "Gemini") {
                geminiKeyConfigured = true;
                try { geminiKeyPreview = await invoke("desktop_get_gemini_api_key_preview"); } catch (_) {}
              }
              newProvName = "";
              newProvApiKey = "";
              toast(`Added provider "${name}".`);
              render();
            } catch (err) {
              toast(String(err));
            }
          },
        }, "+ Add provider")
      )
    )
  );
}

function placeholderPage(title) {
  return el(
    "div",
    { class: "page" },
    el("div", { class: "page-head" }, el("h1", {}, title), el("p", {}, "Local desktop build.")),
    el("section", { class: "card" }, el("h2", {}, title), el("p", { class: "muted" }, "This section is reserved for cloud-connected features. Use Bluetooth setup or Live monitor to test calling."))
  );
}

function activePage(s) {
  if (!s.signedIn && !s.testMode) {
    return el("div", { class: "page" }, ...banners(s), signInCard(s));
  }
  switch (activeTab) {
    case "bluetooth": return bluetoothPage(s);
    case "whatsapp": return whatsappPage(s);
    case "monitor": return monitorPage(s);
    case "history": return historyPage(s);
    case "assistants": return assistantsPage(s);
    case "providers": return providersPage(s);
    case "settings": return settingsPage(s);
    case "account": return accountPage(s);
    default: return placeholderPage(tabTitle(activeTab));
  }
}

// ---- render ----------------------------------------------------------------------------------

function updateGeminiDomInPlace() {
  const pill = document.getElementById("gemini-pill");
  const statusEl = document.getElementById("gemini-status-text");
  const trEl = document.getElementById("gemini-live-transcript");
  if (pill) {
    pill.className = "pill " + (geminiActive ? "on" : "");
    pill.textContent = geminiStatusText.toLowerCase().startsWith("reconnecting")
      ? "Gemini Live Reconnecting"
      : geminiStatusText.toLowerCase().startsWith("connecting")
        ? "Gemini Live Connecting"
        : geminiActive ? "Gemini Live Connected" : "Gemini Live Idle";
  }
  if (statusEl) {
    statusEl.textContent = geminiStatusText;
  }
  if (trEl) {
    trEl.hidden = liveTranscript.length === 0;
    trEl.textContent = liveTranscript.slice(-6).map((m) => `${m.role}: ${m.text}`).join("\n");
  }
}

function render() {
  if (!snap) return;
  const active = document.activeElement;
  const keepFocus = active && active.closest("#app") ? Array.from(root.querySelectorAll("button,input,select")).indexOf(active) : -1;
  const scrollSelectors = [".content", ".transcript-scroll", ".editor-main", ".sidebar", ".inspector"];
  const savedScroll = scrollSelectors.map((sel) => {
    const node = root.querySelector(sel);
    return node ? node.scrollTop : 0;
  });

  const isFlush = (snap.signedIn || snap.testMode)
    && ((activeTab === "history" && !!callHistory.find((c) => c.id === selectedCallId))
      || (activeTab === "assistants" && !!editingAssistant));
  const shell = el(
    "div",
    { class: "shell" },
    sidebar(snap),
    el(
      "div",
      { class: "main-col" },
      topbar(snap),
      el("div", { class: "content" + (isFlush ? " flush" : "") }, activePage(snap)),
      statusbar(snap)
    )
  );
  root.replaceChildren(shell);

  scrollSelectors.forEach((sel, idx) => {
    const node = root.querySelector(sel);
    if (node && savedScroll[idx]) node.scrollTop = savedScroll[idx];
  });
  if (keepFocus >= 0) {
    const nodes = root.querySelectorAll("button,input,select");
    if (nodes[keepFocus]) nodes[keepFocus].focus();
  }
}

async function start() {
  await tauri.event.listen("gemini-recording", (e) => {
    const p = e.payload || {};
    if (!p.recordingId) return;
    lastRecordingId = p.recordingId;
    if (callHistory[0] && !callHistory[0].recordingId && prevCallPhase === "idle") {
      callHistory[0].recordingId = p.recordingId;
      invoke("desktop_save_call_history", { call: callHistory[0] }).catch(() => { });
      render();
    }
  });
  await tauri.event.listen("gemini-status", (e) => {
    const p = e.payload || {};
    const prevActive = geminiActive;
    geminiActive = !!p.active;
    geminiStatusText = p.detail || "";
    if (prevActive !== geminiActive) {
      render();
    } else {
      updateGeminiDomInPlace();
    }
  });
  await tauri.event.listen("gemini-error", (e) => toast(String(e.payload)));
  await tauri.event.listen("call-audio-error", (e) => toast(String(e.payload)));
  await tauri.event.listen("gemini-transcript", (e) => {
    const m = e.payload;
    if (!m || !m.text) return;
    const role = m.role || "assistant";
    const now = new Date();
    const last = liveTranscript[liveTranscript.length - 1];
    if (last && last.role === role && now.getTime() - (last.ts || 0) < 3500) {
      last.text += (last.text.endsWith(" ") || m.text.startsWith(" ") ? "" : " ") + m.text;
      last.ts = now.getTime();
    } else {
      liveTranscript.push({
        role,
        text: m.text,
        ts: now.getTime(),
        time: now.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" }),
      });
    }
    updateGeminiDomInPlace();
  });
  await tauri.event.listen("snapshot", (e) => {
    const nextJson = JSON.stringify(e.payload);
    if (nextJson === lastSnapJson) return;
    lastSnapJson = nextJson;
    const wasAuthed = !!(snap && (snap.signedIn || snap.testMode));
    snap = e.payload;
    const isAuthed = !!(snap && (snap.signedIn || snap.testMode));
    if (!wasAuthed && isAuthed) {
      run("desktop_refresh_devices");
      syncFromFirestore();
    }
    const phase = snap && snap.phoneStatus ? snap.phoneStatus.call : "idle";
    if (prevCallPhase === "idle" && phase !== "idle") {
      activeCallStartMs = Date.now();
      activeCallWasAnswered = phase === "active";
      liveTranscript = [];
    } else if (phase === "active") {
      activeCallWasAnswered = true;
    } else if (prevCallPhase !== "idle" && phase === "idle" && activeCallStartMs > 0) {
      const secs = Math.max(1, Math.round((Date.now() - activeCallStartMs) / 1000));
      const dur = `${Math.floor(secs / 60)}:${String(secs % 60).padStart(2, "0")}`;
      const phone = snap.phones.find((p) => p.id === snap.selectedPhone);
      const activeAsst = assistants.find((a) => a.id === activeAssistantId) || assistants[0];
      const id = "call-" + activeCallStartMs;
      const entry = {
        id,
        callType: "Normal call",
        outcome: activeCallWasAnswered ? "Answered" : "Missed",
        device: "Parrot App Windows",
        assistant: activeAsst ? activeAsst.name : "Parrot Assistant",
        model: activeAsst ? `${activeAsst.provider} · ${activeAsst.model}` : "Gemini Live",
        caller: phone ? phone.name : "Bluetooth Phone",
        started: new Date(activeCallStartMs).toLocaleString([], { day: "2-digit", month: "short", hour: "2-digit", minute: "2-digit" }),
        duration: dur,
        credits: "0.00",
        events: liveTranscript.length,
        endedBy: "Call ended",
        endReason: activeCallWasAnswered ? "Call ended normally" : "Unanswered",
        recordingId: lastRecordingId,
        tools: ["hangup_call"],
        messages: liveTranscript.slice(),
      };
      lastRecordingId = null;
      callHistory.unshift(entry);
      selectedCallId = id;
      activeCallStartMs = 0;
      invoke("desktop_save_call_history", { call: entry }).catch(() => { });
    }
    prevCallPhase = phase;
    render();
  });
  snap = await invoke("desktop_snapshot");
  lastSnapJson = JSON.stringify(snap);
  try { geminiKeyConfigured = await invoke("desktop_has_gemini_api_key"); } catch (_) {}
  try { geminiKeyPreview = await invoke("desktop_get_gemini_api_key_preview"); } catch (_) {}
  try { aiProviders = await invoke("desktop_list_providers"); } catch (_) {}
  try { whatsappStatus = await invoke("desktop_whatsapp_status"); } catch (_) {}
  render();
  if (snap.signedIn || snap.testMode) {
    run("desktop_refresh_devices");
    syncFromFirestore();
  }
  run("desktop_check_update");
}

start().catch((e) => {
  root.replaceChildren(el("p", { class: "loading" }, "Could not start: " + e));
});
