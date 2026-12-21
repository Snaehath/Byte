const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const appWindow = () => window.__TAURI__.window.getCurrentWindow();

const $ = (id) => document.getElementById(id);

// ---------- Orb ----------

let orb = null;
try {
  orb = new window.ByteLivingOrb($('byte-orb-canvas'));
} catch (err) {
  console.error('Failed to initialize orb:', err);
}

// ---------- Elements ----------

const presenceWidget = document.querySelector('.presence-widget');
const talkButton = $('talk-button');
const statusPill = $('status-pill');
const statusText = $('status-text');
const textToggle = $('text-toggle');
const settingsToggle = $('settings-toggle');

const chatPanel = $('chat-panel');
const textForm = $('text-form');
const textInput = $('text-input');
const textSend = $('text-send');
const textFeedback = $('text-feedback');
const textClose = $('text-close');

const settingsPanel = $('settings-panel');
const settingsForm = $('settings-form');
const settingsTitle = $('settings-title');
const settingsSubtitle = $('settings-subtitle');
const settingsClose = $('settings-close');
const settingsSave = $('settings-save');
const settingsFeedback = $('settings-feedback');
const ollamaUrlInput = $('ollama-url');
const connStatus = $('conn-status');
const connMessage = $('conn-message');
const wakeToggle = $('wake-toggle');
const resetMemoryBtn = $('reset-memory');
const providerButtons = [...document.querySelectorAll('[data-provider]')];
const localSettings = $('local-settings');
const cloudSettings = $('cloud-settings');
const cloudKeyInput = $('cloud-api-key');
const cloudModelInput = $('cloud-model');
const apiKeyNote = $('api-key-note');
const removeApiKeyBtn = $('remove-api-key');
const checkCloudBtn = $('check-cloud');
const cloudStatus = $('cloud-status');
const cloudMessage = $('cloud-message');
const cloudProviderSelect = $('cloud-provider');
const cloudModelOptions = $('cloud-model-options');
const cloudModelNote = $('cloud-model-note');
const cloudHint = $('cloud-hint');

const textModelSelect = $('text-model');
const visionModelSelect = $('vision-model');
const sameModelSwitch = $('same-model');
const visionRow = $('vision-row');

// ---------- State ----------

let isRunning = false;
let statusResetTimer = null;
let placementMode = 'center';
let manualPlacement = false;
let placementCheckPending = false;
let orbPointerStart = null;
let orbWasDragged = false;
let suppressNextOrbClick = false;
let setupComplete = true;
let resetConfirmTimer = null;

const currentMode = () => (manualPlacement ? 'manual' : placementMode);
const isChatOpen = () => document.body.classList.contains('chat-open');
const isSettingsOpen = () => document.body.classList.contains('settings-open');

// ---------- Status ----------

const STATUS = {
  idle: { text: 'Ready', label: 'Start talking to Byte', title: 'Click to talk · Ctrl+B' },
  listening: { text: 'Listening', label: 'Stop listening', title: 'Click to stop' },
  thinking: { text: 'Thinking', label: 'Cancel response', title: 'Click to cancel' },
  speaking: { text: 'Speaking', label: 'Stop speaking', title: 'Click to stop' },
  cancelled: { text: 'Cancelled', label: 'Start talking to Byte', title: 'Click to talk · Ctrl+B' },
  error: { text: 'Something went wrong', label: 'Try again', title: 'Click to try again' },
};

function setStatus(state) {
  if (state !== 'error' && statusResetTimer) {
    clearTimeout(statusResetTimer);
    statusResetTimer = null;
  }
  if (state === 'hidden') {
    presenceWidget.classList.add('hidden');
    return;
  }
  presenceWidget.classList.remove('hidden');
  const s = STATUS[state] || STATUS.idle;
  statusPill.dataset.state = STATUS[state] ? state : 'idle';
  statusText.textContent = s.text;
  talkButton.setAttribute('aria-label', s.label);
  talkButton.title = s.title;
  orb?.setState(state);
}

// ---------- Window sizing ----------

async function resizeWindow(expanded, setupPanel) {
  await invoke('set_conversation_window_size', { expanded, placementMode: currentMode(), setupPanel });
}

// ---------- Chat panel ----------

async function setChatOpen(open) {
  if (open === isChatOpen()) return;
  if (open) {
    if (isSettingsOpen()) await setSettingsOpen(false);
    try {
      await resizeWindow(true, false);
      document.body.classList.add('chat-open');
      chatPanel.hidden = false;
      textToggle.setAttribute('aria-expanded', 'true');
      await appWindow().show();
      await appWindow().setFocus();
      textInput.focus();
    } catch (err) {
      console.error('Failed to open chat:', err);
    }
  } else {
    chatPanel.hidden = true;
    document.body.classList.remove('chat-open');
    textToggle.setAttribute('aria-expanded', 'false');
    try {
      await resizeWindow(false, false);
    } catch (err) {
      console.error('Failed to close chat:', err);
    }
  }
}

function autosizeInput() {
  textInput.style.height = 'auto';
  textInput.style.height = `${Math.min(textInput.scrollHeight, 90)}px`;
  textSend.disabled = isRunning || !textInput.value.trim();
}

textToggle.addEventListener('click', () => setChatOpen(!isChatOpen()));
textClose.addEventListener('click', () => setChatOpen(false));
textInput.addEventListener('input', autosizeInput);
textInput.addEventListener('keydown', (event) => {
  if (event.key === 'Enter' && !event.shiftKey) {
    event.preventDefault();
    textForm.requestSubmit();
  }
});

textForm.addEventListener('submit', async (event) => {
  event.preventDefault();
  const text = textInput.value.trim();
  if (!text || isRunning) return;

  textInput.value = '';
  autosizeInput();
  isRunning = true;
  textSend.disabled = true;
  try {
    const interaction = invoke('start_text_interaction', { text });
    await setChatOpen(false);
    await interaction;
    textFeedback.textContent = 'Byte replies out loud · Enter to send';
  } catch (err) {
    console.error('Text interaction failed:', err);
    textFeedback.textContent = String(err);
    setStatus('error');
    statusResetTimer = setTimeout(() => setStatus('idle'), 3500);
  } finally {
    isRunning = false;
    autosizeInput();
  }
});

// ---------- Settings panel ----------

function setFeedback(message, tone = '') {
  settingsFeedback.textContent = message;
  settingsFeedback.dataset.tone = tone;
}

// Byte talks to Ollama on its default local address; a custom one in config.json is kept.
const DEFAULT_OLLAMA_URL = 'http://localhost:11434';

function displayEndpoint(url) {
  return String(url || '').replace(/\/v1\/chat\/completions\/?$/, '').replace(/\/+$/, '');
}

// Only problems are shown (Ollama not running, chosen model missing).
function setConnState(state, message) {
  connStatus.dataset.state = state;
  connMessage.textContent = message;
  connStatus.hidden = state !== 'bad' && state !== 'warn';
}

// Models installed in Ollama, and the models currently chosen.
let installedModels = [];
let ollamaReachable = false;
const chosen = { text: '', vision: '' };

function isInstalled(model) {
  return installedModels.some((name) => name === model || (!model.includes(':') && name === `${model}:latest`));
}

function fillModelSelect(select, current) {
  const names = [...installedModels];
  if (current && !isInstalled(current)) names.unshift(current);
  const options = names.map((name) => {
    const option = document.createElement('option');
    option.value = name;
    option.textContent = isInstalled(name) || !ollamaReachable ? name : `${name} (not installed)`;
    return option;
  });
  if (!options.length) {
    const empty = new Option('No models installed', '');
    empty.disabled = true;
    options.push(empty);
  }
  select.replaceChildren(...options);
  select.value = current && names.includes(current) ? current : names[0] || '';
}

function renderModelPickers() {
  fillModelSelect(textModelSelect, chosen.text);
  fillModelSelect(visionModelSelect, chosen.vision);
  const same = sameModelSwitch.getAttribute('aria-checked') === 'true';
  visionRow.hidden = same;
}

function renderConnection(status) {
  if (!status.reachable) {
    setConnState('bad', status.message);
    return;
  }
  const missing = [chosen.text, sameModelSwitch.getAttribute('aria-checked') === 'true' ? '' : chosen.vision]
    .filter((m) => m && !isInstalled(m));
  if (missing.length) {
    setConnState('warn', `${missing.join(' and ')} ${missing.length > 1 ? "aren't" : "isn't"} installed. Run ollama pull in a terminal or pick another model.`);
  } else {
    setConnState('ok', status.message);
  }
}

async function checkModelStatus() {
  const url = ollamaUrlInput.value.trim() || DEFAULT_OLLAMA_URL;
  setConnState('busy', '');
  try {
    const status = await invoke('list_ollama_models', { ollamaUrl: url });
    applyOllamaStatus(status);
  } catch (err) {
    setConnState('bad', String(err));
  }
}

function applyOllamaStatus(status) {
  ollamaReachable = status.reachable;
  installedModels = status.models;
  renderModelPickers();
  renderConnection(status);
}

textModelSelect.addEventListener('change', () => { chosen.text = textModelSelect.value; checkModelStatus(); });
visionModelSelect.addEventListener('change', () => { chosen.vision = visionModelSelect.value; checkModelStatus(); });
sameModelSwitch.addEventListener('click', () => {
  const same = sameModelSwitch.getAttribute('aria-checked') !== 'true';
  sameModelSwitch.setAttribute('aria-checked', String(same));
  visionRow.hidden = same;
});

function renderWakeToggle(enabled) {
  wakeToggle.setAttribute('aria-checked', String(enabled));
  wakeToggle.title = enabled ? 'Wake word is on' : 'Wake word is off';
}

// Cloud providers Byte supports. Model ids are each provider's own; OpenRouter
// ids carry the maker's prefix. The first model is the default.
const CLOUD_PROVIDERS = {
  openai: {
    label: 'OpenAI',
    keyHint: 'sk-…',
    keyHelp: 'Create one at platform.openai.com/api-keys.',
    models: ['gpt-4.1-mini', 'gpt-4.1', 'gpt-4o-mini', 'gpt-4o'],
  },
  anthropic: {
    label: 'Claude',
    keyHint: 'sk-ant-…',
    keyHelp: 'Create one at platform.claude.com, under API keys.',
    models: ['claude-opus-5-5', 'claude-sonnet-5-5', 'claude-haiku-5-5'],
    note: 'Opus is the most capable; Sonnet and Haiku reply faster and cost less.',
  },
  gemini: {
    label: 'Gemini',
    keyHint: 'AIza…',
    keyHelp: 'Create one at aistudio.google.com/apikey.',
    models: ['gemini-4-hydrogen', 'gemini-4-neon', 'gemini-3.8-flash', 'gemini-3.5-flash-lite'],
  },
  openrouter: {
    label: 'OpenRouter',
    keyHint: 'sk-or-…',
    keyHelp: 'Create one at openrouter.ai/keys.',
    models: ['openai/gpt-4.1-mini', 'anthropic/claude-sonnet-5.5', 'google/gemini-4-hydrogen', 'anthropic/claude-haiku-5.5'],
    note: 'Use any model id from openrouter.ai/models. Pick one that accepts images so Byte can see your screen.',
  },
};

let provider = 'ollama';
let cloudProvider = 'openai';
let cloudModels = {};
let configuredKeys = new Set();

const cloudInfo = () => CLOUD_PROVIDERS[cloudProvider];
const apiKeyConfigured = () => configuredKeys.has(cloudProvider);

function setProvider(next) {
  provider = next === 'cloud' ? 'cloud' : 'ollama';
  for (const btn of providerButtons) {
    btn.setAttribute('aria-checked', String(btn.dataset.provider === provider));
  }
  localSettings.hidden = provider !== 'ollama';
  cloudSettings.hidden = provider !== 'cloud';
  settingsSubtitle.textContent = !setupComplete
    ? 'Choose how Byte thinks: on this device, or with a cloud API key.'
    : provider === 'cloud'
      ? `Using ${cloudInfo().label}. Voice still runs on this device.`
      : 'Byte runs fully on this device.';
}

function setCloudProvider(next) {
  // Keep an unsaved model edit for the provider being left.
  if (cloudModelInput.value.trim()) cloudModels[cloudProvider] = cloudModelInput.value.trim();
  cloudProvider = CLOUD_PROVIDERS[next] ? next : 'openai';
  const info = cloudInfo();
  cloudProviderSelect.value = cloudProvider;
  cloudModelOptions.replaceChildren(...info.models.map((id) => Object.assign(document.createElement('option'), { value: id })));
  cloudModelInput.placeholder = info.models[0];
  cloudModelInput.value = cloudModels[cloudProvider] || info.models[0];
  cloudModelNote.textContent = info.note || 'One model handles conversation, tools and screen analysis.';
  cloudHint.textContent = `Your messages, and screenshots when you ask Byte to look at your screen, are sent to ${info.label}. Speech recognition and the voice still run on this device.`;
  renderApiKeyState();
  setCloudState('unknown', apiKeyConfigured() ? 'Press Check to test the connection.' : 'Paste your API key, then press Check.');
  if (provider === 'cloud') setProvider('cloud');
}

function renderApiKeyState() {
  const info = cloudInfo();
  cloudKeyInput.value = '';
  cloudKeyInput.placeholder = apiKeyConfigured() ? 'Saved key · paste a new one to replace' : info.keyHint;
  apiKeyNote.textContent = apiKeyConfigured()
    ? `A ${info.label} key is saved in Windows Credential Manager.`
    : `${info.keyHelp} Stored securely in Windows Credential Manager.`;
  removeApiKeyBtn.hidden = !apiKeyConfigured();
}

function setCloudState(state, message) {
  cloudStatus.dataset.state = state;
  cloudMessage.textContent = message;
}

function applyModelSettings(settings) {
  cloudModels = { ...settings.cloudModels };
  configuredKeys = new Set(settings.configuredKeys);
  cloudModelInput.value = '';
  setCloudProvider(settings.cloudProvider);
}

async function checkCloud() {
  checkCloudBtn.disabled = true;
  setCloudState('busy', 'Checking…');
  try {
    const status = await invoke('check_cloud_connection', {
      cloudProvider,
      cloudModel: cloudModelInput.value.trim() || cloudInfo().models[0],
      apiKey: cloudKeyInput.value.trim(),
    });
    setCloudState(status.ok ? 'ok' : 'bad', status.message);
  } catch (err) {
    setCloudState('bad', String(err));
  } finally {
    checkCloudBtn.disabled = false;
  }
}

for (const btn of providerButtons) {
  btn.addEventListener('click', () => {
    setProvider(btn.dataset.provider);
    if (provider === 'cloud' && !apiKeyConfigured()) cloudKeyInput.focus();
  });
}
cloudProviderSelect.addEventListener('change', () => {
  setCloudProvider(cloudProviderSelect.value);
  if (!apiKeyConfigured()) cloudKeyInput.focus();
});
checkCloudBtn.addEventListener('click', checkCloud);
removeApiKeyBtn.addEventListener('click', async () => {
  removeApiKeyBtn.disabled = true;
  const label = cloudInfo().label;
  try {
    const settings = await invoke('remove_cloud_api_key', { cloudProvider });
    configuredKeys = new Set(settings.configuredKeys);
    renderApiKeyState();
    setCloudState('unknown', 'Not checked yet');
    setProvider(settings.provider);
    setFeedback(settings.provider === 'ollama' ? `${label} key removed. Switched to local models.` : `${label} key removed.`, 'ok');
  } catch (err) {
    setFeedback(String(err), 'error');
  } finally {
    removeApiKeyBtn.disabled = false;
  }
});
for (const input of [cloudKeyInput, cloudModelInput]) {
  input.addEventListener('keydown', (event) => {
    if (event.key === 'Enter') {
      event.preventDefault();
      settingsForm.requestSubmit();
    }
  });
}

async function loadSettings() {
  const settings = await invoke('get_model_settings');
  setupComplete = settings.setupComplete;
  chosen.text = settings.textModel;
  chosen.vision = settings.visionModel;
  sameModelSwitch.setAttribute('aria-checked', String(settings.useSameModel));
  renderModelPickers();
  ollamaUrlInput.value = displayEndpoint(settings.ollamaUrl);
  applyModelSettings(settings);

  settingsTitle.textContent = setupComplete ? 'Settings' : 'Welcome to Byte';
  setProvider(settings.provider);
  settingsSave.textContent = setupComplete ? 'Save' : 'Get started';
  setFeedback('');

  const spotlightStatus = $('spotlight-status');
  const spotlightDesc = $('spotlight-desc');
  const showSpotlight = (state, label, desc) => {
    spotlightStatus.dataset.state = state;
    spotlightStatus.textContent = label;
    spotlightDesc.textContent = desc;
  };
  showSpotlight('busy', 'Checking', 'Optional app that lets Byte find and open your files');
  invoke('get_spotlight_version')
    .then((version) => {
      if (version) showSpotlight('ready', 'Connected', 'Byte can find and open your files');
      else showSpotlight('idle', 'Not running', 'Open Spotlight-Win to let Byte find your files');
    })
    .catch(() => showSpotlight('missing', 'Unavailable', "Couldn't reach Spotlight-Win"));
  invoke('get_wake_word_enabled')
    .then((enabled) => {
      renderWakeToggle(enabled);
      wakeToggle.disabled = false;
    })
    .catch(() => {
      wakeToggle.disabled = true;
      wakeToggle.title = 'Wake word setting unavailable';
    });

  checkModelStatus();
}

async function setSettingsOpen(open) {
  if (open === isSettingsOpen()) return;
  if (open) {
    if (isChatOpen()) await setChatOpen(false);
    try {
      await resizeWindow(true, true);
      document.body.classList.add('settings-open');
      settingsPanel.hidden = false;
      settingsToggle.setAttribute('aria-expanded', 'true');
      await appWindow().show();
      await appWindow().setFocus();
      await loadSettings();
      (providerButtons.find((b) => b.dataset.provider === provider) || settingsClose).focus();
    } catch (err) {
      console.error('Failed to open settings:', err);
      setFeedback(String(err), 'error');
    }
  } else {
    settingsPanel.hidden = true;
    document.body.classList.remove('settings-open');
    settingsToggle.setAttribute('aria-expanded', 'false');
    cancelResetConfirm();
    try {
      await resizeWindow(false, true);
    } catch (err) {
      console.error('Failed to close settings:', err);
    }
  }
}

settingsToggle.addEventListener('click', () => setSettingsOpen(!isSettingsOpen()));
settingsClose.addEventListener('click', () => setSettingsOpen(false));

settingsForm.addEventListener('submit', async (event) => {
  event.preventDefault();
  const ollamaUrl = ollamaUrlInput.value.trim() || DEFAULT_OLLAMA_URL;
  const textModel = textModelSelect.value;
  const useSameModel = sameModelSwitch.getAttribute('aria-checked') === 'true';
  const visionModel = useSameModel ? chosen.vision || textModel : visionModelSelect.value;
  const cloudModel = cloudModelInput.value.trim() || cloudInfo().models[0];
  const apiKey = cloudKeyInput.value.trim();

  if (provider === 'ollama') {
    if (!textModel || (!useSameModel && !visionModel)) {
      setFeedback('No models found. Install one with ollama pull, then reopen Settings.', 'error');
      textModelSelect.focus();
      return;
    }
  }
  if (provider === 'cloud') {
    if (!apiKey && !apiKeyConfigured()) {
      setFeedback(`Paste your ${cloudInfo().label} API key to use cloud models.`, 'error');
      cloudKeyInput.focus();
      return;
    }
  }

  settingsSave.disabled = true;
  setFeedback('Saving…');
  try {
    const wasFirstRun = !setupComplete;
    const saved = await invoke('save_model_settings', {
      settings: { provider, ollamaUrl, textModel, visionModel, useSameModel, cloudProvider, cloudModel },
      apiKey,
    });
    setupComplete = saved.setupComplete;
    ollamaUrlInput.value = displayEndpoint(saved.ollamaUrl);
    chosen.text = saved.textModel;
    chosen.vision = saved.visionModel;
    applyModelSettings(saved);
    if (wasFirstRun) {
      await setSettingsOpen(false);
      return;
    }
    settingsTitle.textContent = 'Settings';
    settingsSave.textContent = 'Save';
    setProvider(saved.provider);
    const activeModel = saved.provider === 'cloud' ? saved.cloudModels[saved.cloudProvider] : saved.textModel;
    setFeedback(`Saved. Byte now uses ${activeModel}.`, 'ok');
    if (saved.provider === 'cloud') checkCloud();
    else checkModelStatus();
  } catch (err) {
    setFeedback(String(err), 'error');
  } finally {
    settingsSave.disabled = false;
  }
});

wakeToggle.addEventListener('click', async () => {
  const enabled = wakeToggle.getAttribute('aria-checked') !== 'true';
  wakeToggle.disabled = true;
  renderWakeToggle(enabled);
  try {
    renderWakeToggle(await invoke('set_wake_word_enabled', { enabled }));
  } catch (err) {
    renderWakeToggle(!enabled);
    setFeedback(`Couldn't change wake word: ${err}`, 'error');
  } finally {
    wakeToggle.disabled = false;
  }
});

$('open-logs').addEventListener('click', () => {
  invoke('open_log_folder').catch((err) => setFeedback(String(err), 'error'));
});

function cancelResetConfirm() {
  clearTimeout(resetConfirmTimer);
  resetConfirmTimer = null;
  resetMemoryBtn.classList.remove('confirming');
  resetMemoryBtn.textContent = 'Reset';
}

resetMemoryBtn.addEventListener('click', async () => {
  if (!resetConfirmTimer) {
    resetMemoryBtn.classList.add('confirming');
    resetMemoryBtn.textContent = 'Confirm';
    resetConfirmTimer = setTimeout(cancelResetConfirm, 4000);
    return;
  }
  cancelResetConfirm();
  resetMemoryBtn.disabled = true;
  try {
    await invoke('reset_saved_memory');
    setFeedback('Saved memory cleared.', 'ok');
  } catch (err) {
    setFeedback(String(err), 'error');
  } finally {
    resetMemoryBtn.disabled = false;
  }
});

// ---------- Voice interaction ----------

async function runInteraction() {
  if (isRunning) return;
  if (statusResetTimer) {
    clearTimeout(statusResetTimer);
    statusResetTimer = null;
  }
  isRunning = true;

  try {
    await appWindow().show();
    await appWindow().setFocus();
  } catch (err) {
    console.warn('Window focus notice:', err);
  }

  let result = null;
  let failed = false;
  try {
    result = await invoke('start_interaction');
    if (result?.auto_listen) {
      setTimeout(() => {
        isRunning = false;
        runInteraction();
      }, 400);
      return;
    }
  } catch (err) {
    console.error('Interaction error:', err);
    failed = true;
  } finally {
    if (!result?.auto_listen) {
      isRunning = false;
      orb?.setAudioLevel(0);
      if (failed) {
        setStatus('error');
        statusResetTimer = setTimeout(() => setStatus('idle'), 3500);
      } else {
        setStatus('idle');
      }
    }
  }
}

async function toggleInteraction() {
  if (!isRunning) {
    runInteraction();
    return;
  }
  try {
    await invoke('stop_action');
  } catch (err) {
    console.error('Failed to stop interaction:', err);
  }
}

// Orb: click to talk, drag to move the window
talkButton.addEventListener('pointerdown', (event) => {
  if (event.button !== 0) return;
  orbPointerStart = { x: event.screenX, y: event.screenY };
  orbWasDragged = false;
});

window.addEventListener('pointermove', async (event) => {
  if (!orbPointerStart || orbWasDragged) return;
  if (Math.hypot(event.screenX - orbPointerStart.x, event.screenY - orbPointerStart.y) < 7) return;
  orbWasDragged = true;
  manualPlacement = true;
  try {
    await appWindow().startDragging();
  } catch (err) {
    console.error('Could not drag window:', err);
    manualPlacement = false;
    orbWasDragged = false;
    orbPointerStart = null;
  }
});

window.addEventListener('pointerup', () => {
  if (orbWasDragged) {
    suppressNextOrbClick = true;
    setTimeout(() => { suppressNextOrbClick = false; }, 600);
  }
  orbPointerStart = null;
  orbWasDragged = false;
});

window.addEventListener('pointercancel', () => {
  orbPointerStart = null;
  orbWasDragged = false;
});

talkButton.addEventListener('click', () => {
  if (suppressNextOrbClick) {
    suppressNextOrbClick = false;
    return;
  }
  toggleInteraction();
});

// ---------- Backend events ----------

listen('presence_state_changed', (event) => setStatus(event.payload));
listen('audio_level', (event) => orb?.setAudioLevel(typeof event.payload === 'number' ? event.payload : 0));
listen('voice_envelope', (event) => orb?.setVoiceEnvelope(event.payload));
listen('wakeup', () => runInteraction());
listen('open_settings', () => setSettingsOpen(true));
listen('wake_word_changed', (event) => renderWakeToggle(Boolean(event.payload)));

// ---------- Keyboard ----------

window.addEventListener('keydown', async (event) => {
  if (event.key === 'Escape') {
    event.preventDefault();
    if (isSettingsOpen()) return setSettingsOpen(false);
    if (isChatOpen() && !isRunning) return setChatOpen(false);
    try {
      await invoke('stop_action');
    } catch (err) {
      console.error('Escape stop error:', err);
    }
  } else if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'b') {
    event.preventDefault();
    toggleInteraction();
  }
});

// ---------- Placement ----------

async function updatePresencePlacement() {
  if (manualPlacement || isRunning || isChatOpen() || isSettingsOpen() || placementCheckPending) return;
  placementCheckPending = true;
  try {
    placementMode = await invoke('reposition_presence', { currentMode: placementMode });
  } catch (err) {
    console.error('Could not position Byte:', err);
  } finally {
    placementCheckPending = false;
  }
}

setInterval(updatePresencePlacement, 2500);

// ---------- Startup ----------

setStatus('idle');
autosizeInput();

window.addEventListener('DOMContentLoaded', async () => {
  updatePresencePlacement();
  try {
    const settings = await invoke('get_model_settings');
    if (!settings.setupComplete) await setSettingsOpen(true);
  } catch (err) {
    console.error('Could not load setup state:', err);
  }
});
