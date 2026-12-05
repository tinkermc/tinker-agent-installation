import React, { useEffect, useMemo, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import './style.css';

type ToolCheck = { ok: boolean; detail: string };

type InspectInfo = {
  os: string;
  osLabel: string;
  arch: string;
  currentUser: string;
  defaultDataDir: string;
  inRepo: boolean;
  ssh: ToolCheck;
  go: ToolCheck;
  git: ToolCheck;
  localElevation: ToolCheck;
  canRemoteInstall: boolean;
  canLocalInstall: boolean;
};

type RemoteProbe = {
  connected: boolean;
  os: string;
  arch: string;
  distro: string;
  pkgManager: string;
  hasSystemd: boolean;
  sudoNopass: boolean;
  javaMajor: number;
  agentActive: boolean;
  userExists: boolean | null;
  error: string | null;
};

type PromptEvent = {
  id: string;
  title: string;
  message: string;
  isSecret: boolean;
};

type StepEvent = {
  step: string;
  label: string;
};

type InstallResult = {
  token: string;
  address: string;
  port: number;
  dataDir: string;
  configFile: string;
  pid: string;
  reachable: boolean;
  serviceCommand: string;
};

type FinishedEvent = {
  ok: boolean;
  cancelled: boolean;
  error: string | null;
  result: InstallResult | null;
};

type InstallMode = 'remote' | 'local';

const REMOTE_STAGES = [
  { id: 'prepare', label: 'Connect' },
  { id: 'build', label: 'Build' },
  { id: 'copy', label: 'Upload' },
  { id: 'java', label: 'Java 25' },
  { id: 'agent', label: 'Install' },
  { id: 'start', label: 'Start' },
];

const LOCAL_STAGES = [
  { id: 'prepare', label: 'Prepare' },
  { id: 'build', label: 'Build' },
  { id: 'java', label: 'Java 25' },
  { id: 'agent', label: 'Install' },
  { id: 'service', label: 'Service' },
  { id: 'start', label: 'Start' },
];

function CheckIcon() {
  return (
    <svg width="12" height="12" viewBox="0 0 16 16" fill="none">
      <path
        d="M3.5 8.5L6.5 11.5L12.5 4.5"
        stroke="currentColor"
        strokeWidth="2.2"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

function WarnIcon() {
  return (
    <svg width="12" height="12" viewBox="0 0 16 16" fill="none">
      <path
        d="M8 4.5V8.5M8 11.2V11.5"
        stroke="currentColor"
        strokeWidth="2.2"
        strokeLinecap="round"
      />
    </svg>
  );
}

function CloseSmallIcon() {
  return (
    <svg width="10" height="10" viewBox="0 0 16 16" fill="none">
      <path
        d="M4 4L12 12M12 4L4 12"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinecap="round"
      />
    </svg>
  );
}

function TerminalIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <rect x="3" y="4" width="18" height="16" rx="2" />
      <path d="M7 9l3 3-3 3M13 15h4" />
    </svg>
  );
}

function UserIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <circle cx="12" cy="8" r="4" />
      <path d="M5 20a7 7 0 0 1 14 0" />
    </svg>
  );
}

function FolderIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
    </svg>
  );
}

function GearIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <circle cx="12" cy="12" r="3" />
      <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09a1.65 1.65 0 0 0-1-1.51 1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09a1.65 1.65 0 0 0 1.51-1 1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33h.01a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51h.01a1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82v.01a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z" />
    </svg>
  );
}

function PortIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <path d="M8 9l-4 3 4 3M16 9l4 3-4 3M10 12h4" />
    </svg>
  );
}

function LockIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
      <rect x="4" y="11" width="16" height="10" rx="2" />
      <path d="M8 11V7a4 4 0 0 1 8 0v4" />
    </svg>
  );
}

function PlayIcon() {
  return (
    <svg width="13" height="13" viewBox="0 0 24 24" fill="currentColor">
      <path d="M7 5l12 7-12 7V5z" />
    </svg>
  );
}

function HeroMark() {
  return (
    <svg width="26" height="26" viewBox="0 0 24 24" fill="none">
      <rect x="3" y="3" width="18" height="18" rx="4" stroke="currentColor" strokeWidth="1.8" />
      <path d="M8 8.5h8M12 8.5v7.5" stroke="currentColor" strokeWidth="2" strokeLinecap="round" />
    </svg>
  );
}

function App() {
  const [step, setStep] = useState(0); // 0 Welcome, 1 Prepare, 2 Install, 3 Verify
  const [mode, setMode] = useState<InstallMode>('remote');
  const [check, setCheck] = useState<InspectInfo | null>(null);

  const [target, setTarget] = useState('');
  const [sshPortText, setSshPortText] = useState('22');
  const [runUser, setRunUser] = useState('');
  const [runUserEdited, setRunUserEdited] = useState(false);
  const [dataDir, setDataDir] = useState('~/tinker/servers');
  const [dataDirEdited, setDataDirEdited] = useState(false);
  const [portText, setPortText] = useState('7122');

  const [probing, setProbing] = useState(false);
  const [probe, setProbe] = useState<RemoteProbe | null>(null);
  const [probeErr, setProbeErr] = useState('');

  const [busy, setBusy] = useState(false);
  const [activeStage, setActiveStage] = useState<string>('');
  const [completedStages, setCompletedStages] = useState<string[]>([]);
  const [logs, setLogs] = useState<string[]>([]);
  const [showLogs, setShowLogs] = useState(false);
  const [error, setError] = useState('');

  const [prompt, setPrompt] = useState<PromptEvent | null>(null);
  const [promptValue, setPromptValue] = useState('');

  const [result, setResult] = useState<InstallResult | null>(null);
  const [tokenVisible, setTokenVisible] = useState(false);
  const [copiedKey, setCopiedKey] = useState<string>('');
  const [checkingConn, setCheckingConn] = useState(false);

  const logBoxRef = useRef<HTMLDivElement | null>(null);
  const appWindow = useMemo(() => {
    try {
      return getCurrentWindow();
    } catch {
      return null;
    }
  }, []);

  const refreshInspect = () => {
    invoke<InspectInfo>('inspect')
      .then((info) => {
        setCheck(info);
        setDataDir((prev) => (dataDirEdited ? prev : info.defaultDataDir));
      })
      .catch((e) => setError(String(e)));
  };

  useEffect(() => {
    refreshInspect();

    const unlistenLog = listen<string>('install-log', (e) => {
      setLogs((prev) => [...prev, e.payload]);
    });

    const unlistenStep = listen<StepEvent>('install-step', (e) => {
      const next = e.payload.step;
      setActiveStage((prev) => {
        if (prev && prev !== next) {
          setCompletedStages((done) => (done.includes(prev) ? done : [...done, prev]));
        }
        return next;
      });
    });

    const unlistenPrompt = listen<PromptEvent>('install-prompt', (e) => {
      setPrompt(e.payload);
      setPromptValue('');
    });

    const unlistenFinished = listen<FinishedEvent>('install-finished', (e) => {
      setBusy(false);
      setPrompt(null);
      if (e.payload.ok && e.payload.result) {
        setResult(e.payload.result);
        setError('');
        setStep(3);
      } else {
        setShowLogs(true);
        setError(
          e.payload.error ||
            (e.payload.cancelled ? 'Installation was cancelled.' : 'Installation failed.')
        );
      }
    });

    return () => {
      unlistenLog.then((f) => f());
      unlistenStep.then((f) => f());
      unlistenPrompt.then((f) => f());
      unlistenFinished.then((f) => f());
    };
  }, []);

  useEffect(() => {
    if (logBoxRef.current) {
      logBoxRef.current.scrollTop = logBoxRef.current.scrollHeight;
    }
  }, [logs, showLogs]);

  // Smart defaults when switching modes or typing SSH target
  const handleModeChange = (nextMode: InstallMode) => {
    setMode(nextMode);
    setProbe(null);
    setProbeErr('');
    setError('');
    if (!runUserEdited) {
      if (nextMode === 'local' && check?.currentUser) {
        setRunUser(check.currentUser);
      } else if (nextMode === 'remote') {
        const atIdx = target.indexOf('@');
        setRunUser(atIdx > 0 ? target.slice(0, atIdx) : '');
      }
    }
    if (!dataDirEdited && check) {
      setDataDir(nextMode === 'local' ? check.defaultDataDir : '~/tinker/servers');
    }
  };

  const handleTargetChange = (val: string) => {
    setTarget(val);
    setProbe(null);
    setProbeErr('');
    if (mode === 'remote' && !runUserEdited) {
      const atIdx = val.indexOf('@');
      if (atIdx > 0) {
        setRunUser(val.slice(0, atIdx).trim());
      }
    }
  };

  const parsedSshPort = Number.parseInt(sshPortText, 10);
  const sshPortValid =
    /^\d+$/.test(sshPortText.trim()) && parsedSshPort >= 1 && parsedSshPort <= 65535;

  const parsedPort = Number.parseInt(portText, 10);
  const portValid =
    /^\d+$/.test(portText.trim()) && parsedPort >= 1024 && parsedPort <= 65535;

  const targetTrimmed = target.trim();
  const targetValid = (() => {
    if (!targetTrimmed || /\s/.test(targetTrimmed) || targetTrimmed.startsWith('-')) return false;
    const parts = targetTrimmed.split('@');
    return parts.length === 2 && parts[0].length > 0 && parts[1].length > 0 && !parts[1].startsWith('-');
  })();

  const isWindowsLocal = mode === 'local' && check?.os === 'windows';
  const userValid =
    isWindowsLocal ||
    (runUser.trim().length > 0 &&
      runUser.trim() !== 'root' &&
      /^[a-zA-Z_][a-zA-Z0-9_.-]*\$?$/.test(runUser.trim()));

  const dataDirValid = dataDir.trim().length > 0;

  const canProceedStep1 =
    !!check &&
    (mode === 'remote'
      ? check.canRemoteInstall && targetValid && sshPortValid && userValid && dataDirValid
      : check.canLocalInstall && userValid && dataDirValid);

  const runSshTest = async () => {
    if (!targetValid || !sshPortValid) return;
    setProbing(true);
    setProbe(null);
    setProbeErr('');
    try {
      const res = await invoke<RemoteProbe>('test_ssh', {
        target: targetTrimmed,
        sshPort: parsedSshPort,
        runUser: runUser.trim() || null,
      });
      setProbe(res);
      if (!res.connected && res.error) {
        setProbeErr(res.error);
      }
    } catch (e) {
      setProbeErr(String(e));
    } finally {
      setProbing(false);
    }
  };

  const startInstall = async () => {
    if (!portValid) {
      setError('Agent port must be between 1024 and 65535.');
      return;
    }
    setError('');
    setResult(null);
    setLogs([]);
    setCompletedStages([]);
    setActiveStage('prepare');
    setShowLogs(true);
    setBusy(true);

    try {
      await invoke('deploy', {
        req: {
          mode,
          target: targetTrimmed,
          sshPort: sshPortValid ? parsedSshPort : 22,
          runUser: runUser.trim(),
          dataDir: dataDir.trim(),
          port: parsedPort,
        },
      });
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  };

  const cancelInstall = async () => {
    await invoke('cancel_deploy').catch(() => {});
  };

  const submitPromptAnswer = async (cancelled: boolean) => {
    if (!prompt) return;
    const id = prompt.id;
    const val = cancelled ? null : promptValue;
    setPrompt(null);
    setPromptValue('');
    await invoke('submit_prompt', { id, value: val }).catch(() => {});
  };

  const recheckConnection = async () => {
    if (!result) return;
    setCheckingConn(true);
    try {
      const ok = await invoke<boolean>('verify_connection', {
        address: result.address,
        port: result.port,
      });
      setResult((prev) => (prev ? { ...prev, reachable: ok } : prev));
    } finally {
      setCheckingConn(false);
    }
  };

  const copyText = async (key: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedKey(key);
      setTimeout(() => setCopiedKey((prev) => (prev === key ? '' : prev)), 1800);
    } catch {
      // Ignore clipboard failure
    }
  };

  const resetForAnother = () => {
    setResult(null);
    setLogs([]);
    setError('');
    setCompletedStages([]);
    setActiveStage('');
    setTokenVisible(false);
    setStep(1);
  };

  const stages = mode === 'remote' ? REMOTE_STAGES : LOCAL_STAGES;

  const commandPreview = (() => {
    if (mode === 'remote') {
      const portFlag = parsedSshPort !== 22 && sshPortValid ? ` -p ${parsedSshPort}` : '';
      return `ssh${portFlag} ${targetTrimmed || 'user@server'} "sudo bash install.sh"`;
    }
    if (check?.os === 'macos') return 'sudo bash scripts/install-macos.sh tinker-agent';
    if (check?.os === 'windows') return 'powershell -File scripts/install-windows.ps1';
    return 'sudo bash scripts/install.sh tinker-agent';
  })();

  const serviceSubtitle = (() => {
    if (mode === 'remote' || check?.os === 'linux') {
      return 'Run in background as a systemd service:';
    }
    if (check?.os === 'macos') {
      return 'Run in background as a launchd service:';
    }
    return 'Run in background as a Windows service:';
  })();

  type RequirementRow = {
    title: string;
    sub: string;
    state: 'ok' | 'warn' | 'err' | 'pending';
  };

  const requirementRows: RequirementRow[] = (() => {
    if (!check) {
      return [
        { title: 'Checking system tools', sub: 'Detecting OS, architecture, and toolchain…', state: 'pending' },
      ];
    }
    if (mode === 'remote') {
      const sourceOk = check.inRepo || check.git.ok;
      const sourceDetail = check.inRepo
        ? 'Local repository source ready'
        : check.git.ok
        ? `${check.git.detail} (fetches from GitHub)`
        : 'Install Git to download Agent source';

      return [
        {
          title: 'SSH & SCP client available',
          sub: check.ssh.detail,
          state: check.ssh.ok ? 'ok' : 'err',
        },
        {
          title: 'Go compiler installed',
          sub: check.go.detail,
          state: check.go.ok ? 'ok' : 'err',
        },
        probe && probe.connected
          ? {
              title: `${probe.distro || 'Linux server'} (${probe.arch})`,
              sub: `${probe.hasSystemd ? 'systemd ready' : 'missing systemd'} · ${probe.pkgManager} · ${
                probe.javaMajor >= 25
                  ? `Java ${probe.javaMajor} installed`
                  : 'Java 25 will be installed automatically'
              }`,
              state:
                probe.os.toLowerCase() === 'linux' &&
                probe.hasSystemd &&
                probe.pkgManager !== 'unsupported'
                  ? probe.userExists === false
                    ? 'warn'
                    : 'ok'
                  : 'err',
            }
          : {
              title: 'Tinker Agent source',
              sub: sourceDetail,
              state: sourceOk ? 'ok' : 'err',
            },
      ];
    }

    const sourceOk = check.inRepo || check.git.ok;
    return [
      {
        title: `${check.osLabel} host (${check.arch})`,
        sub: `Local installation supported on ${check.osLabel}`,
        state: 'ok',
      },
      {
        title: 'Go compiler & source',
        sub: check.go.ok
          ? `${check.go.detail} · ${check.inRepo ? 'Local repo' : check.git.detail}`
          : check.go.detail,
        state: check.go.ok && sourceOk ? 'ok' : 'err',
      },
      {
        title: 'Administrator privileges',
        sub: check.localElevation.detail,
        state: check.localElevation.ok ? 'ok' : 'err',
      },
    ];
  })();

  const renderPromptCard = () => {
    if (!prompt) return null;
    return (
      <div className="prompt-card">
        <div className="prompt-title">{prompt.title}</div>
        <div className="prompt-msg">{prompt.message}</div>
        <div className="field-row">
          <input
            className="input"
            type={prompt.isSecret ? 'password' : 'text'}
            value={promptValue}
            autoFocus
            placeholder={prompt.isSecret ? 'Enter password…' : 'Type yes or no…'}
            onChange={(e) => setPromptValue(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault();
                submitPromptAnswer(false);
              } else if (e.key === 'Escape') {
                e.preventDefault();
                submitPromptAnswer(true);
              }
            }}
          />
          <button
            type="button"
            className="btn btn-secondary"
            onClick={() => submitPromptAnswer(true)}
          >
            Cancel
          </button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => submitPromptAnswer(false)}
          >
            Submit
          </button>
        </div>
      </div>
    );
  };

  return (
    <div className="app-shell">
      <div className="content-scroll">
        <div className="wizard-container">
          {step === 0 && (
            <div className="welcome-wrap">
              <img src="../assets/stable_icon_1k_nobg.png" width={100} height={100}></img>
              <h1 className="welcome-title">Tinker Agent Setup</h1>
              <p className="welcome-subtitle">
                Follow three short steps to install the Tinker Agent on the server.
              </p>
              <button
                type="button"
                className="btn btn-primary btn-begin"
                onClick={() => setStep(1)}
              >
                Begin
              </button>
            </div>
          )}

          {step > 0 && (
            <>
              <div className="progress-segments">
                {[1, 2, 3].map((n) => (
                  <div
                    key={n}
                    className={`progress-segment ${step >= n ? 'filled' : ''}`}
                  />
                ))}
              </div>
            </>
          )}

          {step === 1 && (
            <>
              <div className="step-eyebrow">STEP 1 OF 3</div>
              <h1 className="step-title">Prepare the Server</h1>
              <p className="step-subtitle">
                Check requirements and identify the install user. Create the Tinker data folder and base configuration.
              </p>

              <div className="mode-switch">
                <button
                  type="button"
                  className={`mode-tab ${mode === 'remote' ? 'active' : ''}`}
                  onClick={() => handleModeChange('remote')}
                >
                  Remote Linux Server (SSH)
                </button>
                <button
                  type="button"
                  className={`mode-tab ${mode === 'local' ? 'active' : ''}`}
                  onClick={() => handleModeChange('local')}
                >
                  This Computer ({check?.osLabel || 'Local'})
                </button>
              </div>

              <div className="section-block">
                <div className="section-header">
                  <span className="section-label">Server Requirements</span>
                  <button type="button" className="btn-link" onClick={refreshInspect}>
                    Re-check
                  </button>
                </div>
                <div className="card-stack">
                  {requirementRows.map((row) => (
                    <div className="card card-row" key={row.title}>
                      <div className={`status-dot ${row.state}`}>
                        {row.state === 'ok' && <CheckIcon />}
                        {row.state === 'warn' && <WarnIcon />}
                        {row.state === 'err' && <CloseSmallIcon />}
                        {row.state === 'pending' && <span className="spinner" />}
                      </div>
                      <div className="card-text">
                        <div className="card-title">{row.title}</div>
                        <div className="card-sub">{row.sub}</div>
                      </div>
                    </div>
                  ))}
                </div>
              </div>

              {mode === 'remote' && (
                <div className="section-block">
                  <div className="section-header">
                    <span className="section-label">SSH Connection</span>
                  </div>
                  <div className="card">
                    <div className="field-head">
                      <TerminalIcon />
                      <span>Which Linux server are you installing on?</span>
                    </div>
                    <div className="field-row">
                      <input
                        className="input mono"
                        value={target}
                        onChange={(e) => handleTargetChange(e.target.value)}
                        placeholder="user@192.168.1.50"
                        autoFocus
                      />
                      <input
                        className="input mono port-input"
                        value={sshPortText}
                        onChange={(e) => setSshPortText(e.target.value)}
                        placeholder="22"
                        title="SSH port"
                      />
                      <button
                        type="button"
                        className="btn btn-sm"
                        disabled={!targetValid || !sshPortValid || probing || !check?.ssh.ok}
                        onClick={runSshTest}
                      >
                        {probing ? <span className="spinner" /> : 'Test'}
                      </button>
                    </div>
                    {renderPromptCard()}
                    {probe && probe.connected && (
                      <div className="banner info">
                        Connected to {probe.distro || 'Linux'} ({probe.arch}) ·{' '}
                        {probe.sudoNopass ? 'passwordless sudo' : 'sudo will prompt'}
                        {probe.userExists === false
                          ? ` · Warning: user "${runUser}" does not exist`
                          : ''}
                      </div>
                    )}
                    {probeErr && <div className="banner error">{probeErr}</div>}
                  </div>
                </div>
              )}

              {!isWindowsLocal && (
                <div className="section-block">
                  <div className="section-header">
                    <span className="section-label">Install User</span>
                  </div>
                  <div className="card">
                    <div className="field-head">
                      <UserIcon />
                      <span>Which user runs your Minecraft server?</span>
                    </div>
                    <input
                      className="input mono"
                      value={runUser}
                      onChange={(e) => {
                        setRunUserEdited(true);
                        setRunUser(e.target.value);
                      }}
                      placeholder="e.g. minecraft"
                    />
                  </div>
                </div>
              )}

              <div className="section-block">
                <div className="section-header">
                  <span className="section-label">Data Folder</span>
                </div>
                <div className="card">
                  <div className="field-head">
                    <FolderIcon />
                    <span>Tinker data directory</span>
                  </div>
                  <input
                    className="input mono"
                    value={dataDir}
                    onChange={(e) => {
                      setDataDirEdited(true);
                      setDataDir(e.target.value);
                    }}
                    placeholder={mode === 'remote' ? '~/tinker/servers' : check?.defaultDataDir}
                  />
                </div>
              </div>

              <div className="step-footer">
                <button
                  type="button"
                  className="btn btn-secondary"
                  onClick={() => setStep(0)}
                >
                  Back
                </button>
                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={!canProceedStep1}
                  onClick={() => {
                    setError('');
                    setStep(2);
                  }}
                >
                  Continue
                </button>
              </div>
            </>
          )}

          {step === 2 && (
            <>
              <div className="step-eyebrow">STEP 2 OF 3</div>
              <h1 className="step-title">Install Tinker Agent</h1>
              <p className="step-subtitle">
                Build and copy the Agent, configure its settings, and create or preserve the secure access token.
              </p>

              <div className="section-block">
                <div className="section-header">
                  <span className="section-label">Copy Agent Files</span>
                  {logs.length > 0 && (
                    <button
                      type="button"
                      className="btn-link"
                      onClick={() => setShowLogs((v) => !v)}
                    >
                      {showLogs ? 'Hide log' : 'Show log'}
                    </button>
                  )}
                </div>
                <div className="card">
                  <div className="field-head">
                    <TerminalIcon />
                    <span>
                      {mode === 'remote'
                        ? `Deploy over SSH to ${targetTrimmed}:`
                        : 'Run local installation:'}
                    </span>
                  </div>
                  <div className="code-box">{commandPreview}</div>

                  {(busy || completedStages.length > 0) && (
                    <div className="deploy-progress">
                      {stages.map((st) => {
                        const isDone = completedStages.includes(st.id);
                        const isActive = busy && activeStage === st.id;
                        return (
                          <div
                            key={st.id}
                            className={`stage-pill ${isDone ? 'done' : isActive ? 'active' : ''}`}
                          >
                            {isDone ? (
                              <CheckIcon />
                            ) : isActive ? (
                              <span className="spinner" />
                            ) : (
                              <span>•</span>
                            )}
                            <span>{st.label}</span>
                          </div>
                        );
                      })}
                    </div>
                  )}

                  {showLogs && (
                    <div className="log-box" ref={logBoxRef}>
                      {logs.length ? logs.join('\n') : 'Starting installer…'}
                    </div>
                  )}
                </div>
              </div>

              {renderPromptCard()}

              <div className="section-block">
                <div className="section-header">
                  <span className="section-label">Agent Settings</span>
                </div>
                <div className="card">
                  <div className="field-group">
                    <div>
                      <div className="field-head">
                        <GearIcon />
                        <span>Server data directory</span>
                      </div>
                      <input
                        className="input mono"
                        value={dataDir}
                        disabled={busy}
                        onChange={(e) => {
                          setDataDirEdited(true);
                          setDataDir(e.target.value);
                        }}
                      />
                    </div>
                    <div>
                      <div className="field-head">
                        <PortIcon />
                        <span>Agent port</span>
                      </div>
                      <input
                        className="input mono"
                        value={portText}
                        disabled={busy}
                        onChange={(e) => setPortText(e.target.value)}
                        placeholder="7122"
                      />
                      {!portValid && (
                        <div className="field-hint" style={{ color: '#fca5a5' }}>
                          Enter a valid port number between 1024 and 65535.
                        </div>
                      )}
                    </div>
                  </div>
                </div>
              </div>

              <div className="section-block">
                <div className="section-header">
                  <span className="section-label">Secure Access Token</span>
                </div>
                <div className="card">
                  <div className="field-head green-icon">
                    <LockIcon />
                    <span>{result ? 'Token ready' : 'Token generation'}</span>
                  </div>
                  <div className="code-box" style={{ color: result ? '#f3f4f6' : '#8b949e' }}>
                    {result
                      ? `tk_${'•'.repeat(24)}`
                      : 'Generated on install (existing token is preserved on upgrades)'}
                  </div>
                  <div className="field-hint">
                    Save this token — you will need it to connect Tinker Dash to this server.
                  </div>
                </div>
              </div>

              {error && <div className="banner error">{error}</div>}

              <div className="step-footer">
                {busy ? (
                  <button
                    type="button"
                    className="btn btn-secondary"
                    onClick={cancelInstall}
                  >
                    Cancel
                  </button>
                ) : (
                  <button
                    type="button"
                    className="btn btn-secondary"
                    onClick={() => setStep(1)}
                  >
                    Back
                  </button>
                )}

                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={busy || !portValid || !dataDirValid}
                  onClick={startInstall}
                >
                  {busy && <span className="spinner" />}
                  {busy ? 'Installing…' : error ? 'Retry Install' : 'Install Agent'}
                </button>
              </div>
            </>
          )}

          {step === 3 && result && (
            <>
              <div className="step-eyebrow">STEP 3 OF 3</div>
              <h1 className="step-title">Start and Verify</h1>
              <p className="step-subtitle">
                Tinker Agent is installed and running in the background. Use these details to connect Tinker Dash.
              </p>

              <div className="section-block">
                <div className="section-header">
                  <span className="section-label">Start the Agent</span>
                </div>
                <div className="card">
                  <div className="field-head">
                    <PlayIcon />
                    <span>{serviceSubtitle}</span>
                  </div>
                  <div className="code-box">{result.serviceCommand}</div>
                </div>
              </div>

              <div className="section-block">
                <div className="section-header">
                  <span className="section-label">Verification</span>
                  <button
                    type="button"
                    className="btn-link"
                    onClick={() => setShowLogs((v) => !v)}
                  >
                    {showLogs ? 'Hide install log' : 'View install log'}
                  </button>
                </div>
                <div className="card-stack">
                  <div className="card card-row">
                    <div className="status-dot ok">
                      <CheckIcon />
                    </div>
                    <div className="card-text">
                      <div className="card-title">Agent service running</div>
                      <div className="card-sub green">
                        Active (running){result.pid ? ` — PID ${result.pid}` : ''}
                      </div>
                    </div>
                  </div>

                  <div className="card card-row">
                    <div className={`status-dot ${result.reachable ? 'ok' : 'warn'}`}>
                      {result.reachable ? <CheckIcon /> : <WarnIcon />}
                    </div>
                    <div className="card-text">
                      <div className="card-title">Listening on port {result.port}</div>
                      <div className={`card-sub ${result.reachable ? 'green' : 'amber'}`}>
                        {result.reachable
                          ? `Ready for connections — ${result.address}:${result.port}`
                          : `Service started on ${result.address}:${result.port} — port blocked or not reachable from this PC`}
                      </div>
                    </div>
                    <button
                      type="button"
                      className="btn btn-sm"
                      disabled={checkingConn}
                      onClick={recheckConnection}
                    >
                      {checkingConn ? <span className="spinner" /> : 'Re-check'}
                    </button>
                  </div>

                  <div className="card">
                    <div className="card-row" style={{ marginBottom: 10 }}>
                      <div className="status-dot ok">
                        <CheckIcon />
                      </div>
                      <div className="card-text">
                        <div className="card-title">Secure access token</div>
                        <div className="card-sub">
                          Config saved to {result.configFile}
                        </div>
                      </div>
                    </div>
                    <div className="field-row">
                      <div className="code-box" style={{ flex: 1, color: '#f3f4f6' }}>
                        {tokenVisible ? result.token : '•'.repeat(28)}
                      </div>
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={() => setTokenVisible((v) => !v)}
                      >
                        {tokenVisible ? 'Hide' : 'Show'}
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={() => copyText('token', result.token)}
                      >
                        {copiedKey === 'token' ? 'Copied' : 'Copy'}
                      </button>
                    </div>
                    <div className="field-row" style={{ marginTop: 8, justifyContent: 'space-between' }}>
                      <span className="field-hint" style={{ marginTop: 0 }}>
                        Data folder: {result.dataDir}
                      </span>
                      <button
                        type="button"
                        className="btn-link"
                        onClick={() =>
                          copyText(
                            'all',
                            `Address: ${result.address}\nPort: ${result.port}\nToken: ${result.token}`
                          )
                        }
                      >
                        {copiedKey === 'all' ? 'Copied connection info' : 'Copy Dash connection'}
                      </button>
                    </div>
                  </div>
                </div>

                {showLogs && (
                  <div className="log-box" ref={logBoxRef}>
                    {logs.length ? logs.join('\n') : 'No log output recorded.'}
                  </div>
                )}
              </div>

              <div className="step-footer">
                <button
                  type="button"
                  className="btn btn-secondary"
                  onClick={resetForAnother}
                >
                  Install Another
                </button>
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => appWindow?.close().catch(() => {})}
                >
                  Done
                </button>
              </div>
            </>
          )}
        </div>
      </div>
    </div>
  );
}

createRoot(document.getElementById('root')!).render(<App />);
