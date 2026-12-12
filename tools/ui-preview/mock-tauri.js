// Dev-only stand-in for window.__TAURI__ so ui/app.js can be exercised in any browser.
(() => {
  const listeners = {};
  const base = { appVersion: "0.1.0", signedIn: false, userId: null, loginInProgress: false, deviceRegistered: false,
    bridge: "stopped", message: "Bridge is built in. Sign in to connect.", error: null, notice: null,
    phones: [], selectedPhone: null, phoneStatus: { link: "disconnected", call: "idle", serviceAvailable: false, inBandRingtone: false, voiceRecognition: false },
    autoAnswer: false, runtimeOwner: "available", accessoryCallsStopped: false,
    update: { phase: "available", current: "0.1.0", latest: "0.1.1", checkedAtMs: 1, error: null } };
  let s = JSON.parse(JSON.stringify(base));
  const phones = [{ id: "p1", name: "Pixel 8", callingCapable: true, connected: false }, { id: "p2", name: "<img src=x onerror=alert(1)> Headset", callingCapable: false, connected: false }];
  const msg = () => {
    s.message = s.error || (s.loginInProgress ? "Finish signing in in your browser." : !s.signedIn ? "Bridge is built in. Sign in to connect." :
      !s.deviceRegistered ? "Register this computer to continue." : s.selectedPhone ? "Connected to " + phones.find(p => p.id === s.selectedPhone).name + "." : "Choose a phone to connect.");
  };
  const emit = () => { msg(); (listeners.snapshot || []).forEach(f => f({ payload: JSON.parse(JSON.stringify(s)) })); };
  const ret = () => { msg(); return JSON.parse(JSON.stringify(s)); };
  const handlers = {
    desktop_snapshot: () => ret(),
    desktop_login: async () => { s.loginInProgress = true; emit(); await new Promise(r => setTimeout(r, 400)); s.loginInProgress = false; s.signedIn = true; s.userId = "u1"; return ret(); },
    desktop_cancel_login: () => ret(),
    desktop_logout: () => { s = JSON.parse(JSON.stringify(base)); return ret(); },
    desktop_prepare_device: () => { s.deviceRegistered = true; s.bridge = "ready"; s.phones = phones.map(p => ({ ...p })); return ret(); },
    desktop_retry_bridge: () => { s.bridge = "ready"; return ret(); },
    desktop_refresh_devices: () => { if (s.deviceRegistered) s.phones = phones.map(p => ({ ...p, connected: p.id === s.selectedPhone })); return ret(); },
    desktop_connect_phone: ({ id }) => { const p = phones.find(p => p.id === id); if (!p.callingCapable) { s.error = "This device does not support hands-free calling."; throw s.error; } s.error = null; s.selectedPhone = id; s.phoneStatus = { ...s.phoneStatus, link: "slc_connected", serviceAvailable: true }; return ret(); },
    desktop_disconnect_phone: () => { s.selectedPhone = null; s.phoneStatus = base.phoneStatus; s.accessoryCallsStopped = false; return ret(); },
    desktop_forget_phone: ({ id }) => { const i = phones.findIndex(p => p.id === id); if (i >= 0) phones.splice(i, 1); s.phones = phones.map(p => ({ ...p })); return ret(); },
    desktop_set_auto_answer: ({ on }) => { s.autoAnswer = on; return ret(); },
    desktop_stop_accessory_calls: () => { s.accessoryCallsStopped = true; return ret(); },
    desktop_restore_accessory_calls: () => { s.accessoryCallsStopped = false; return ret(); },
    desktop_start_pairing: () => null,
    desktop_check_update: () => ret(),
    desktop_install_update: () => { s.update.phase = "installing"; return ret(); },
  };
  window.__calls = [];
  window.__TAURI__ = {
    core: { invoke: async (cmd, args) => { window.__calls.push([cmd, args]); const h = handlers[cmd]; if (!h) throw "unknown command " + cmd; return h(args); } },
    event: { listen: async (name, f) => { (listeners[name] ||= []).push(f); return () => {}; } },
  };
  window.__mock = { simulateCall: (c) => { s.phoneStatus.call = c; emit(); } };
})();
