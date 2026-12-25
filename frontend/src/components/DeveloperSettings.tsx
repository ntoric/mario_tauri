import React, { useState, useEffect, useRef } from 'react';
import { Save, Github, Loader2, AlertCircle, ExternalLink, Sparkles, RefreshCw, Eye, EyeOff, CreditCard } from 'lucide-react';
import { useAuthStore } from '../stores';
import { usePageHeader } from '../contexts/PageHeaderContext';
import { api, type AIModel, type AIProviderConfig, type AIProviderSettings } from '../services/api';
import notify from '../utils/toast';

// Where to get an API key, and an example of what one looks like.
const AI_PROVIDER_HELP: Record<string, { keyUrl?: string; keyPlaceholder?: string; note?: string }> = {
  gemini: { keyUrl: 'https://aistudio.google.com/app/apikey', keyPlaceholder: 'AIza...' },
  openai: { keyUrl: 'https://platform.openai.com/api-keys', keyPlaceholder: 'sk-...' },
  anthropic: { keyUrl: 'https://platform.claude.com/settings/keys', keyPlaceholder: 'sk-ant-...' },
  openrouter: { keyUrl: 'https://openrouter.ai/settings/keys', keyPlaceholder: 'sk-or-...' },
  nvidia: { keyUrl: 'https://build.nvidia.com/settings/api-keys', keyPlaceholder: 'nvapi-...' },
  ollama: {
    note: 'The URL must be reachable from the Mario server, not from this computer. If the server runs in Docker on the same machine as Ollama, use http://host.docker.internal:11434.',
  },
  custom: {
    note: 'Any service with an OpenAI-compatible chat/completions API. Include the version path, e.g. https://api.example.com/v1. The URL must be reachable from the Mario server.',
  },
};

const MANUAL_MODEL = '__manual__';

const DeveloperSettings: React.FC = () => {
  const { user } = useAuthStore();
  const { setHeaderContent } = usePageHeader();

  // Update repo config
  const [githubRepo, setGithubRepo] = useState('');
  const [isSaving, setIsSaving] = useState(false);
  const [isLoading, setIsLoading] = useState(true);
  const [error, setError] = useState('');

  // AI provider config. Edits are kept per provider, so switching the
  // dropdown back and forth does not lose anything.
  const [aiProviders, setAiProviders] = useState<AIProviderConfig[]>([]);
  const [activeAiProvider, setActiveAiProvider] = useState('');
  const [aiProviderId, setAiProviderId] = useState('');
  const [aiModels, setAiModels] = useState<Record<string, AIModel[]>>({});
  const [manualModel, setManualModel] = useState(false);
  const [showApiKey, setShowApiKey] = useState(false);
  const [isSavingAi, setIsSavingAi] = useState(false);
  const [isLoadingModels, setIsLoadingModels] = useState(false);
  const [modelsError, setModelsError] = useState('');
  // Identifies the newest model request, so a slow older one is ignored.
  const modelsRequest = useRef(0);
  // The credentials last used per provider, to skip redundant automatic loads.
  const modelsLoadedWith = useRef<Record<string, string>>({});
  const [aiError, setAiError] = useState('');

  // Cashfree config
  const [cashfreeEnabled, setCashfreeEnabled] = useState(false);
  const [cashfreeAppId, setCashfreeAppId] = useState('');
  const [cashfreeSecretKey, setCashfreeSecretKey] = useState('');
  const [cashfreeEnv, setCashfreeEnv] = useState('sandbox');
  const [cashfreeReturnUrl, setCashfreeReturnUrl] = useState('');
  const [cashfreeNotifyUrl, setCashfreeNotifyUrl] = useState('');
  const [cashfreeSource, setCashfreeSource] = useState('');
  const [showSecretKey, setShowSecretKey] = useState(false);
  const [isSavingCashfree, setIsSavingCashfree] = useState(false);
  const [cashfreeError, setCashfreeError] = useState('');

  const [activeTab, setActiveTab] = useState<'updates' | 'ai' | 'payments'>('updates');

  useEffect(() => {
    setHeaderContent({
      title: 'Developer Settings',
      subtitle: 'Configure update repository, AI menu parsing and payment gateway - Superadmin only',
      actions: null,
    });
  }, [setHeaderContent]);

  useEffect(() => {
    if (user?.role !== 'superadmin') {
      setError('Access denied. Superadmin role required.');
      setIsLoading(false);
      return;
    }
    fetchConfig();
    fetchAiConfig();
    fetchCashfreeConfig();
  }, [user]);

  const fetchConfig = async () => {
    try {
      const data = await api.getUpdateRepoConfig();
      setGithubRepo(data.githubRepo || '');
    } catch (err: any) {
      setError(err.message || 'Failed to load update repository configuration');
    } finally {
      setIsLoading(false);
    }
  };

  const fetchAiConfig = async () => {
    try {
      const data = await api.getAIConfig();
      setAiProviders(data.providers);
      setActiveAiProvider(data.provider);
      setAiProviderId(data.provider);
    } catch (err: any) {
      setAiError(err.message || 'Failed to load AI configuration');
    }
  };

  const fetchCashfreeConfig = async () => {
    try {
      const data = await api.getCashfreeConfig();
      setCashfreeEnabled(!!data.enabled);
      setCashfreeAppId(data.appId || '');
      setCashfreeSecretKey(data.secretKey || '');
      setCashfreeEnv(data.env || 'sandbox');
      setCashfreeReturnUrl(data.returnUrl || '');
      setCashfreeNotifyUrl(data.notifyUrl || '');
      setCashfreeSource(data.source || '');
    } catch (err: any) {
      setCashfreeError(err.message || 'Failed to load Cashfree configuration');
    }
  };

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    const repo = githubRepo.trim();
    if (!repo) {
      notify.warning('GitHub repository is required');
      return;
    }
    if (repo.split('/').length !== 2 || repo.startsWith('/') || repo.endsWith('/')) {
      notify.warning("Repository must be in 'owner/repo' format (e.g. ntoric/mario_tauri)");
      return;
    }

    setIsSaving(true);
    setError('');

    try {
      const res = await api.updateUpdateRepoConfig(repo);
      setGithubRepo(res.config?.githubRepo || repo);
      notify.success(res.message || 'Configuration saved');
    } catch (err: any) {
      notify.error(err.message || 'Failed to save configuration');
    } finally {
      setIsSaving(false);
    }
  };

  const aiProvider = aiProviders.find(p => p.id === aiProviderId);
  const aiHelp = AI_PROVIDER_HELP[aiProviderId] || {};
  const loadedModels = aiModels[aiProviderId] || [];

  const editAiProvider = (id: string, changes: Partial<AIProviderConfig>) => {
    setAiProviders(prev => prev.map(p => (p.id === id ? { ...p, ...changes } : p)));
  };

  // Returns the request payload, or what is still missing to contact the provider.
  const aiSettings = (): { settings?: AIProviderSettings; missing?: string } => {
    if (!aiProvider) return {};
    if (!aiProvider.apiKeyOptional && !aiProvider.apiKey.trim()) {
      return { missing: `${aiProvider.name} API key is required` };
    }
    if (aiProvider.customBaseUrl && !aiProvider.baseUrl.trim()) {
      return { missing: 'Base URL is required' };
    }
    return {
      settings: {
        provider: aiProvider.id,
        apiKey: aiProvider.apiKey.trim(),
        model: aiProvider.model.trim(),
        baseUrl: aiProvider.baseUrl.trim(),
      },
    };
  };

  // Fetches the provider's model list. Automatic loads stay quiet when details
  // are missing or unchanged; the Refresh button always reloads.
  const loadModels = async (automatic: boolean) => {
    const { settings, missing } = aiSettings();
    if (!settings) {
      if (!automatic && missing) notify.warning(missing);
      return;
    }
    const credentials = `${settings.baseUrl}\n${settings.apiKey}`;
    if (automatic && modelsLoadedWith.current[settings.provider] === credentials) return;

    const request = ++modelsRequest.current;
    setModelsError('');
    setIsLoadingModels(true);
    try {
      const { models } = await api.listAIModels(settings);
      if (request !== modelsRequest.current) return;
      modelsLoadedWith.current[settings.provider] = credentials;
      setAiModels(prev => ({ ...prev, [settings.provider]: models }));
      setManualModel(false);
      if (models.length === 0) setModelsError('The provider returned no models. Enter the model ID manually.');
    } catch (err: any) {
      if (request !== modelsRequest.current) return;
      // Drop any list fetched with earlier credentials.
      delete modelsLoadedWith.current[settings.provider];
      setAiModels(prev => ({ ...prev, [settings.provider]: [] }));
      setModelsError(err.message || 'Failed to load models');
    } finally {
      if (request === modelsRequest.current) setIsLoadingModels(false);
    }
  };

  // Load the list when the tab opens and whenever another provider is chosen.
  const aiReady = !!aiProvider;
  useEffect(() => {
    if (activeTab !== 'ai' || !aiReady) return;
    modelsRequest.current++; // abandon any load for the previous provider
    setIsLoadingModels(false);
    setModelsError('');
    loadModels(true);
  }, [activeTab, aiProviderId, aiReady]);

  const handleSaveAi = async (e: React.FormEvent) => {
    e.preventDefault();
    const { settings, missing } = aiSettings();
    if (!settings) {
      if (missing) notify.warning(missing);
      return;
    }
    if (!settings.model) {
      notify.warning('Please choose a model');
      return;
    }
    setAiError('');
    setIsSavingAi(true);
    try {
      const res = await api.updateAIConfig(settings);
      editAiProvider(settings.provider, {
        apiKey: settings.apiKey,
        model: settings.model,
        // The server tidies pasted URLs, so show what was actually stored.
        ...(res.config?.baseUrl ? { baseUrl: res.config.baseUrl } : {}),
      });
      setActiveAiProvider(settings.provider);
      notify.success(res.message || 'AI configuration saved');
    } catch (err: any) {
      notify.error(err.message || 'Failed to save AI configuration');
    } finally {
      setIsSavingAi(false);
    }
  };

  const handleSaveCashfree = async (e: React.FormEvent) => {
    e.preventDefault();
    setCashfreeError('');
    if (cashfreeEnabled && !cashfreeAppId.trim()) {
      notify.warning('Cashfree App ID is required to enable online payments');
      return;
    }
    if (cashfreeEnabled && !cashfreeSecretKey.trim()) {
      notify.warning('Cashfree Secret Key is required to enable online payments');
      return;
    }
    setIsSavingCashfree(true);
    try {
      const res = await api.updateCashfreeConfig({
        enabled: cashfreeEnabled,
        appId: cashfreeAppId.trim(),
        secretKey: cashfreeSecretKey.trim(),
        env: cashfreeEnv,
        returnUrl: cashfreeReturnUrl.trim(),
        notifyUrl: cashfreeNotifyUrl.trim(),
      });
      setCashfreeSource('settings');
      notify.success(res.message || 'Cashfree configuration saved');
    } catch (err: any) {
      notify.error(err.message || 'Failed to save Cashfree configuration');
    } finally {
      setIsSavingCashfree(false);
    }
  };

  if (isLoading) {
    return (
      <div style={{ display: 'flex', justifyContent: 'center', alignItems: 'center', padding: '4rem' }}>
        <Loader2 size={32} className="animate-spin" />
      </div>
    );
  }

  if (user?.role !== 'superadmin') {
    return (
      <div style={{ textAlign: 'center', padding: '4rem' }}>
        <AlertCircle size={64} style={{ color: 'var(--danger)', marginBottom: '1.5rem' }} />
        <p style={{ fontSize: '1.125rem', color: 'var(--danger)' }}>Access Denied</p>
        <p style={{ color: 'var(--gray-500)', marginTop: '0.5rem' }}>Only superadmin can access developer settings.</p>
      </div>
    );
  }

  const renderErrorBanner = (err: string) => (
    <>
      {err && (
        <div style={{
          padding: '1rem',
          background: 'rgba(229,57,53, 0.1)',
          color: 'var(--danger)',
          borderRadius: 'var(--radius)',
          marginBottom: '1.5rem',
          display: 'flex',
          alignItems: 'center',
          gap: '0.5rem',
        }}>
          <AlertCircle size={18} />
          {err}
        </div>
      )}
    </>
  );

  return (
    <div className="dev-settings-page">
      <div className="gr-tabs">
        <button
          className={`tab ${activeTab === 'updates' ? 'active' : ''}`}
          onClick={() => setActiveTab('updates')}
        >
          <Github size={18} />
          Updates
        </button>
        <button
          className={`tab ${activeTab === 'ai' ? 'active' : ''}`}
          onClick={() => setActiveTab('ai')}
        >
          <Sparkles size={18} />
          AI Provider
        </button>
        <button
          className={`tab ${activeTab === 'payments' ? 'active' : ''}`}
          onClick={() => setActiveTab('payments')}
        >
          <CreditCard size={18} />
          Payments
        </button>
      </div>

      {activeTab === 'updates' && (
        <>
          {renderErrorBanner(error)}

          <div className="gr-card">
            <div className="gr-card__head">
              <span className="gr-h3" style={{ display: 'flex', alignItems: 'center', gap: '0.5rem' }}>
                <Github size={18} />
                Update Repository Configuration
              </span>
            </div>
            <form onSubmit={handleSave}>
              <div className="gr-card__body">
                <div style={{
                  padding: '1rem',
                  background: 'var(--gray-50)',
                  borderRadius: 'var(--radius)',
                  marginBottom: '1.5rem',
                  border: '1px solid var(--gray-200)',
                }}>
                  <p style={{ fontSize: '0.875rem', color: 'var(--gray-600)', margin: 0 }}>
                    <strong>Note:</strong> This is the GitHub repository the desktop app will check for updates.
                    The app fetches the <code>latest.json</code> manifest from this repository's latest release.
                    Ensure releases are published with a signed <code>latest.json</code> and installer artifacts.
                  </p>
                </div>

                <div className="gr-field">
                  <label>
                    <Github size={16} style={{ marginRight: '0.5rem', verticalAlign: 'middle' }} />
                    GitHub Repository
                  </label>
                  <input
                    type="text"
                    value={githubRepo}
                    onChange={(e) => setGithubRepo(e.target.value)}
                    placeholder="owner/repo (e.g. ntoric/mario_tauri)"
                    spellCheck={false}
                  />
                  <small style={{ color: 'var(--gray-500)', display: 'block', marginTop: '0.25rem' }}>
                    Repository in <code>owner/repo</code> format. The latest release must include a <code>latest.json</code> manifest.
                  </small>
                </div>

                {githubRepo && (
                  <div style={{ marginTop: '0.5rem' }}>
                    <a
                      href={`https://github.com/${githubRepo.trim()}/releases/latest`}
                      target="_blank"
                      rel="noopener noreferrer"
                      style={{ fontSize: '0.85rem', color: 'var(--primary)', display: 'inline-flex', alignItems: 'center', gap: '0.25rem' }}
                    >
                      View latest release <ExternalLink size={12} />
                    </a>
                  </div>
                )}
              </div>
              <div className="gr-card__foot" style={{ display: 'flex', justifyContent: 'flex-end', padding: '1rem 1.5rem', borderTop: '1px solid var(--gray-200)' }}>
                <button type="submit" className="gr-btn gr-btn--primary" disabled={isSaving}>
                  {isSaving ? (
                    <>
                      <Loader2 size={18} className="animate-spin" style={{ marginRight: '0.5rem' }} />
                      Saving...
                    </>
                  ) : (
                    <>
                      <Save size={18} style={{ marginRight: '0.5rem' }} />
                      Save Configuration
                    </>
                  )}
                </button>
              </div>
            </form>
          </div>
        </>
      )}

      {activeTab === 'ai' && (
        <>
          {renderErrorBanner(aiError)}

          {aiProvider && <div className="gr-card">
            <div className="gr-card__head">
              <span className="gr-h3" style={{ display: 'flex', alignItems: 'center', gap: '0.5rem' }}>
                <Sparkles size={18} />
                AI Menu Parsing Provider
              </span>
            </div>
            <form onSubmit={handleSaveAi}>
              <div className="gr-card__body">
                <div style={{
                  padding: '1rem',
                  background: 'var(--gray-50)',
                  borderRadius: 'var(--radius)',
                  marginBottom: '1.5rem',
                  border: '1px solid var(--gray-200)',
                }}>
                  <p style={{ fontSize: '0.875rem', color: 'var(--gray-600)', margin: 0 }}>
                    <strong>Note:</strong> AI Menu Upload uses this provider to turn menu images/PDFs into
                    categories and items. Choose a model that can read images. Each provider's settings are
                    kept when you switch to another one.
                  </p>
                </div>

                <div className="gr-field">
                  <label htmlFor="ai-provider">Provider</label>
                  <select
                    id="ai-provider"
                    value={aiProviderId}
                    onChange={(e) => {
                      setAiProviderId(e.target.value);
                      setManualModel(false);
                      setShowApiKey(false);
                    }}
                    disabled={isSavingAi}
                  >
                    {aiProviders.map((p) => (
                      <option key={p.id} value={p.id}>
                        {p.name}{p.id === activeAiProvider ? ' (in use)' : ''}
                      </option>
                    ))}
                  </select>
                  {!aiProvider.supportsPdf && (
                    <small style={{ color: 'var(--gray-500)', display: 'block', marginTop: '0.25rem' }}>
                      {aiProvider.name} accepts images only. PDF menus need a different provider.
                    </small>
                  )}
                </div>

                {aiProvider.customBaseUrl && (
                  <div className="gr-field">
                    <label htmlFor="ai-base-url">Base URL</label>
                    <input
                      id="ai-base-url"
                      type="url"
                      value={aiProvider.baseUrl}
                      onChange={(e) => editAiProvider(aiProvider.id, { baseUrl: e.target.value })}
                      onBlur={() => loadModels(true)}
                      placeholder={aiProvider.id === 'ollama' ? 'http://localhost:11434' : 'https://api.example.com/v1'}
                      spellCheck={false}
                      autoComplete="off"
                    />
                    {aiHelp.note && (
                      <small style={{ color: 'var(--gray-500)', display: 'block', marginTop: '0.25rem' }}>
                        {aiHelp.note}
                      </small>
                    )}
                  </div>
                )}

                <div className="gr-field">
                  <label htmlFor="ai-api-key">
                    API Key
                    {aiProvider.apiKeyOptional && (
                      <span style={{ color: 'var(--gray-400)', fontWeight: 400 }}> (if required)</span>
                    )}
                  </label>
                  <div style={{ display: 'flex', gap: '0.5rem' }}>
                    <input
                      id="ai-api-key"
                      type={showApiKey ? 'text' : 'password'}
                      value={aiProvider.apiKey}
                      onChange={(e) => editAiProvider(aiProvider.id, { apiKey: e.target.value })}
                      onBlur={() => loadModels(true)}
                      placeholder={aiHelp.keyPlaceholder}
                      spellCheck={false}
                      autoComplete="off"
                      style={{ flex: 1 }}
                    />
                    <button
                      type="button"
                      className="gr-btn gr-btn--secondary"
                      onClick={() => setShowApiKey(!showApiKey)}
                      title={showApiKey ? 'Hide' : 'Show'}
                      style={{ flexShrink: 0 }}
                    >
                      {showApiKey ? <EyeOff size={18} /> : <Eye size={18} />}
                    </button>
                  </div>
                  <small style={{ color: 'var(--gray-500)', display: 'block', marginTop: '0.25rem' }}>
                    Stored encrypted (AES-256-GCM).
                    {aiHelp.keyUrl && (
                      <>
                        {' '}
                        <a href={aiHelp.keyUrl} target="_blank" rel="noopener noreferrer" style={{ color: 'var(--primary)' }}>
                          Get a {aiProvider.name} key <ExternalLink size={11} style={{ verticalAlign: 'middle' }} />
                        </a>
                      </>
                    )}
                  </small>
                </div>

                <div className="gr-field">
                  <label htmlFor="ai-model">Model</label>
                  <div style={{ display: 'flex', gap: '0.5rem' }}>
                    {loadedModels.length > 0 && !manualModel ? (
                      <select
                        id="ai-model"
                        value={aiProvider.model}
                        onChange={(e) => {
                          if (e.target.value === MANUAL_MODEL) setManualModel(true);
                          else editAiProvider(aiProvider.id, { model: e.target.value });
                        }}
                        style={{ flex: 1, minWidth: 0 }}
                      >
                        {!aiProvider.model && <option value="">Choose a model</option>}
                        {aiProvider.model && !loadedModels.some(m => m.id === aiProvider.model) && (
                          <option value={aiProvider.model}>{aiProvider.model} (not in list)</option>
                        )}
                        {loadedModels.map((m) => (
                          <option key={m.id} value={m.id}>
                            {m.name === m.id ? m.id : `${m.name} (${m.id})`}
                          </option>
                        ))}
                        <option value={MANUAL_MODEL}>Enter a model ID…</option>
                      </select>
                    ) : (
                      <input
                        id="ai-model"
                        type="text"
                        value={aiProvider.model}
                        onChange={(e) => editAiProvider(aiProvider.id, { model: e.target.value })}
                        placeholder="Model ID"
                        spellCheck={false}
                        autoComplete="off"
                        style={{ flex: 1, minWidth: 0 }}
                      />
                    )}
                    <button
                      type="button"
                      className="gr-btn gr-btn--secondary"
                      onClick={() => loadModels(false)}
                      disabled={isLoadingModels}
                      style={{ flexShrink: 0, display: 'flex', alignItems: 'center', gap: '0.5rem' }}
                    >
                      {isLoadingModels ? (
                        <Loader2 size={18} className="animate-spin" />
                      ) : (
                        <RefreshCw size={18} />
                      )}
                      Refresh
                    </button>
                  </div>
                  {modelsError && (
                    <small role="alert" style={{ color: 'var(--danger)', display: 'block', marginTop: '0.25rem' }}>
                      {modelsError}
                    </small>
                  )}
                  <small style={{ color: 'var(--gray-500)', display: 'block', marginTop: '0.25rem' }}>
                    {isLoadingModels
                      ? `Loading models from ${aiProvider.name}…`
                      : loadedModels.length > 0
                        ? `${loadedModels.length} model(s) loaded from ${aiProvider.name}.`
                        : 'Models load automatically once the details above are filled in. You can also type a model ID.'}
                    {aiProvider.id === 'openrouter'
                      ? ' Only models that accept images are listed.'
                      : ' The list may include models that cannot read images.'}
                  </small>
                </div>
              </div>
              <div className="gr-card__foot" style={{ display: 'flex', justifyContent: 'flex-end', padding: '1rem 1.5rem', borderTop: '1px solid var(--gray-200)' }}>
                <button type="submit" className="gr-btn gr-btn--primary" disabled={isSavingAi}>
                  {isSavingAi ? (
                    <>
                      <Loader2 size={18} className="animate-spin" style={{ marginRight: '0.5rem' }} />
                      Saving...
                    </>
                  ) : (
                    <>
                      <Save size={18} style={{ marginRight: '0.5rem' }} />
                      {aiProviderId === activeAiProvider ? 'Save' : `Save and use ${aiProvider.name}`}
                    </>
                  )}
                </button>
              </div>
            </form>
          </div>}
        </>
      )}

      {activeTab === 'payments' && (
        <>
          {renderErrorBanner(cashfreeError)}

          <div className="gr-card">
            <div className="gr-card__head">
              <span className="gr-h3" style={{ display: 'flex', alignItems: 'center', gap: '0.5rem' }}>
                <CreditCard size={18} />
                Cashfree Payment Configuration
              </span>
            </div>
            <form onSubmit={handleSaveCashfree}>
              <div className="gr-card__body">
                <div style={{
                  padding: '1rem',
                  background: 'var(--gray-50)',
                  borderRadius: 'var(--radius)',
                  marginBottom: '1.5rem',
                  border: '1px solid var(--gray-200)',
                }}>
                  <p style={{ fontSize: '0.875rem', color: 'var(--gray-600)', margin: 0 }}>
                    <strong>Note:</strong> These credentials power the online "Pay &amp; Renew" option on the
                    store's My Plan page. When disabled, the payment option is hidden from users.
                    Credentials are encrypted before being stored in the database; leaving a field blank
                    falls back to the server environment variable.
                    {cashfreeSource === 'env' && ' Currently using environment variables — save to override.'}
                  </p>
                </div>

                <label className={`pc-toggle-row ${cashfreeEnabled ? 'enabled' : ''}`} style={{ marginBottom: '1.25rem' }}>
                  <div className="pc-icon-tile">
                    <CreditCard size={20} />
                  </div>
                  <div className="pc-toggle-content">
                    <div className="pc-toggle-title">Online Payments</div>
                    <div className="pc-toggle-desc">
                      {cashfreeEnabled
                        ? 'Enabled — stores can pay for their plan via Cashfree checkout'
                        : 'Disabled — the payment option is hidden on the My Plan page'}
                    </div>
                  </div>
                  <div className="pc-toggle-action gr-switch">
                    <input
                      type="checkbox"
                      checked={cashfreeEnabled}
                      onChange={(e) => setCashfreeEnabled(e.target.checked)}
                    />
                  </div>
                </label>

                <div className="gr-field">
                  <label>App ID</label>
                  <input
                    type="text"
                    value={cashfreeAppId}
                    onChange={(e) => setCashfreeAppId(e.target.value)}
                    placeholder="Cashfree App ID (x-client-id)"
                    spellCheck={false}
                    autoComplete="off"
                  />
                </div>

                <div className="gr-field">
                  <label>Secret Key</label>
                  <div style={{ display: 'flex', gap: '0.5rem' }}>
                    <input
                      type={showSecretKey ? 'text' : 'password'}
                      value={cashfreeSecretKey}
                      onChange={(e) => setCashfreeSecretKey(e.target.value)}
                      placeholder="Cashfree Secret Key (x-client-secret)"
                      spellCheck={false}
                      autoComplete="off"
                      style={{ flex: 1 }}
                    />
                    <button
                      type="button"
                      className="gr-btn gr-btn--secondary"
                      onClick={() => setShowSecretKey(!showSecretKey)}
                      title={showSecretKey ? 'Hide' : 'Show'}
                      style={{ flexShrink: 0 }}
                    >
                      {showSecretKey ? <EyeOff size={18} /> : <Eye size={18} />}
                    </button>
                  </div>
                  <small style={{ color: 'var(--gray-500)', display: 'block', marginTop: '0.25rem' }}>
                    Stored encrypted (AES-256-GCM). Required to enable online payments.
                  </small>
                </div>

                <div className="gr-field">
                  <label>Environment</label>
                  <select value={cashfreeEnv} onChange={(e) => setCashfreeEnv(e.target.value)}>
                    <option value="sandbox">Sandbox (testing)</option>
                    <option value="production">Production (live)</option>
                  </select>
                </div>

                <div className="gr-field">
                  <label>Return URL <span style={{ color: 'var(--gray-400)', fontWeight: 400 }}>(optional)</span></label>
                  <input
                    type="url"
                    value={cashfreeReturnUrl}
                    onChange={(e) => setCashfreeReturnUrl(e.target.value)}
                    placeholder="https://… redirect URL after payment"
                    spellCheck={false}
                  />
                </div>

                <div className="gr-field">
                  <label>Webhook / Notify URL <span style={{ color: 'var(--gray-400)', fontWeight: 400 }}>(optional)</span></label>
                  <input
                    type="url"
                    value={cashfreeNotifyUrl}
                    onChange={(e) => setCashfreeNotifyUrl(e.target.value)}
                    placeholder="https://…/api/webhooks/cashfree"
                    spellCheck={false}
                  />
                  <small style={{ color: 'var(--gray-500)', display: 'block', marginTop: '0.25rem' }}>
                    The public URL Cashfree calls for payment notifications — also configure it in the Cashfree dashboard.
                  </small>
                </div>
              </div>
              <div className="gr-card__foot" style={{ display: 'flex', justifyContent: 'flex-end', padding: '1rem 1.5rem', borderTop: '1px solid var(--gray-200)' }}>
                <button type="submit" className="gr-btn gr-btn--primary" disabled={isSavingCashfree}>
                  {isSavingCashfree ? (
                    <>
                      <Loader2 size={18} className="animate-spin" style={{ marginRight: '0.5rem' }} />
                      Saving...
                    </>
                  ) : (
                    <>
                      <Save size={18} style={{ marginRight: '0.5rem' }} />
                      Save Cashfree Configuration
                    </>
                  )}
                </button>
              </div>
            </form>
          </div>
        </>
      )}
    </div>
  );
};

export default DeveloperSettings;
