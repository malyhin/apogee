// Stand-in for the Rust side, to look at the UI in a browser. Not shipped.
(() => {
  const listeners = {};
  const fp = 'a1b2c3d4e5f60718293a4b5c6d7e8f90112233445566778899aabbccddeeff00';
  let known = window.__MOCK_KNOWN__ ? [{ fingerprint: fp, short_fp: 'A1B2-C3D4-E5F6-0718', name: 'raspberrypi', addr: '192.168.88.20:47860', user: 'mike', mode: 'full', online: true, connected: false }] : [];
  const nearby = [{ name: 'raspberrypi', host: 'raspberrypi.local.', addrs: ['192.168.88.20'], port: 47860, fingerprint: fp, mode: 'full', version: '0.1.0' }, { name: 'nas-box', host: 'nas.local.', addrs: ['192.168.88.31'], port: 47860, fingerprint: 'ff', mode: 'server', version: '0.1.0' }];
  // window.__NO_FEATURES__ = ['file_search', …] for an agent without those
  // window.__MOCK_ARCH__ = 'x86_64' to look at an x86-64 device (the setup wizard offers SteamCMD there, and its
  // servers have a Mods tab: __CARBON__ = '2.0.270' has Carbon and some plugins on them, __OXIDE__ = true has Oxide)
  const arch = window.__MOCK_ARCH__ || 'aarch64';
  let settings = {};
  try { settings = JSON.parse(localStorage.getItem('mock-settings') || '{}'); } catch (_) {}
  const FEATURES = window.__OLD_AGENT__ ? [] : ['limits', 'history', 'identity', 'agent_update', 'backups', 'game_update', 'wipe', 'schedules', 'alerts', 'reach', 'players', 'diagnostics', 'install_branch', 'update_on_start', 'mods', 'allow_full', 'sandbox', 'clear_alerts', 'file_search'].filter((f) => !(window.__NO_FEATURES__ || []).includes(f));
  const info = { features: FEATURES, last_update: window.__LAST_UPDATE__ || null, name: 'Aquila Ferox', words: 'Aquila Ferox', hostname: 'raspberrypi', os: 'Debian GNU/Linux 13 (trixie)', arch, version: '0.1.0', mode: 'full', setup_done: true, page_size: 4096, privileged: true, fingerprint: fp, server_name: 'Rust (Ferrite)' };
  const fresh = { ...info, mode: null, setup_done: false, page_size: arch === 'aarch64' ? 16384 : 4096, server_name: null };

  // a small in-memory file system for the Files tab
  const now = () => Math.floor(Date.now() / 1000);
  const SRV = '/home/mike/rust-server/ferrite-arm64';
  const files = new Map(); // path -> { dir, text, size, mtime, mode }
  const put = (p, text, extra = {}) => files.set(p, { dir: false, text, size: text.length, mtime: Date.now() - 3600e3, mode: 0o644, ...extra });
  const mkdir = (p) => { for (let q = p; q && q !== '/'; q = q.slice(0, q.lastIndexOf('/')) || '/') if (!files.has(q)) files.set(q, { dir: true, mtime: Date.now() - 86400e3, mode: 0o755 }); };
  [SRV + '/maps/map-3500', SRV + '/oxide/plugins', SRV + '/oxide/config', SRV + '/RustDedicated_Data', '/home/mike/rust-server', '/home/mike/backups'].forEach(mkdir);
  put(SRV + '/server.env', '# Settings for start.sh\nIDENTITY=map-3500\nWORLDSIZE=3500\nSEED=1182796353\nMAXPLAYERS=10\nSERVER_NAME="Rust on a Raspberry Pi"\nFPS_LIMIT=66\nPORT=28015\nEXTRA_ARGS=""\n');
  put(SRV + '/start.sh', '#!/usr/bin/env bash\ncd "$(dirname "$0")"\nset -a; . ./server.env; set +a\nexec ./RustDedicated -batchmode +server.port "$PORT" +server.maxplayers "$MAXPLAYERS"\n', { mode: 0o755 });
  put(SRV + '/oxide/plugins/Kits.cs', 'using Oxide.Core;\n\nnamespace Oxide.Plugins\n{\n    [Info("Kits", "mike", "1.0.0")]\n    public class Kits : RustPlugin\n    {\n        void OnPlayerConnected(BasePlayer player)\n        {\n            Puts($"{player.displayName} joined");\n        }\n    }\n}\n');
  put(SRV + '/oxide/config/Kits.json', '{\n  "Kits": [\n    { "Name": "starter", "Cooldown": 3600 }\n  ]\n}\n');
  put(SRV + '/maps/map-3500/proceduralmap.3500.1182796353.264.map', '', { size: 61_234_112, bin: true });
  put(SRV + '/RustDedicated', '', { size: 48_120_320, bin: true, mode: 0o755 });
  put(SRV + '/mods.zip', '', { size: 2_412_000, bin: true });
  put(SRV + '/.hidden-notes', 'secret-ish\n');
  put('/home/mike/rust-server/RustDedicated', '', { size: 48_120_320, bin: true });
  const norm = (p) => { const abs = p.startsWith('/') ? p : `${SRV}/${p === '.' ? '' : p}`; const out = []; for (const c of abs.split('/')) { if (!c || c === '.') continue; if (c === '..') out.pop(); else out.push(c); } return '/' + out.join('/'); };
  const kids = (d) => [...files.keys()].filter((k) => k !== d && k.slice(0, k.lastIndexOf('/') || 1) === d);
  const entry = (k) => { const f = files.get(k); return { name: k.split('/').pop(), is_dir: f.dir, size: f.dir ? 4096 : f.size, modified_unix: Math.floor(f.mtime / 1000), mode: f.mode, is_link: false }; };
  const moveTree = (from, to) => { for (const k of [...files.keys()]) if (k === from || k.startsWith(from + '/')) { files.set(to + k.slice(from.length), files.get(k)); files.delete(k); } };
  const copyTree = (from, to) => { for (const k of [...files.keys()]) if (k === from || k.startsWith(from + '/')) files.set(to + k.slice(from.length), { ...files.get(k) }); };
  let jobN = 100;
  const fakeJob = (result, label) => { const id = ++jobN; setTimeout(async () => { for (let i = 1; i <= 4; i++) { await new Promise((r) => setTimeout(r, 120)); emit('device-event', { fp, ev: { kind: 'job', id, progress: i / 4, line: i === 1 ? label : null, done: false, ok: false } }); } emit('device-event', { fp, ev: { kind: 'job', id, done: true, ok: true, result: result() } }); }, 30); return { job: id }; };
  const fsOps = {
    list_dir: (o) => { const d = norm(o.path); if (!files.get(d)?.dir) throw `${o.path}: No such file or directory`; return { path: d, trash: `${SRV}/.satellite-trash`, entries: kids(d).map(entry).sort((a, b) => b.is_dir - a.is_dir || a.name.localeCompare(b.name)) }; },
    read_text: (o) => { const p = norm(o.path); const f = files.get(p); if (!f) throw `${o.path}: No such file or directory`; if (f.dir) throw "that's a folder"; if (f.bin) throw 'not a text file'; return { path: p, text: f.text, mtime_ms: f.mtime, size: f.size }; },
    write_text: (o) => { const p = norm(o.path); const f = files.get(p); if (o.expect_mtime_ms && f && f.mtime !== o.expect_mtime_ms) throw 'changed on the device since you opened it'; const mtime = Date.now(); files.set(p, { ...(f || { mode: 0o644 }), dir: false, text: o.text, size: o.text.length, mtime }); return { path: p, bytes: o.text.length, mtime_ms: mtime }; },
    create_file: (o) => { const p = norm(o.path); if (files.has(p)) throw `${o.path} already exists`; put(p, ''); files.get(p).mtime = Date.now(); return { path: p }; },
    make_dir: (o) => { mkdir(norm(o.path)); return { path: norm(o.path) }; },
    rename: (o) => { const a = norm(o.from), b = norm(o.to); if (files.has(b)) throw `${o.to} already exists`; moveTree(a, b); return { path: b }; },
    trash: (o) => { const stamp = now(); const bin = `${SRV}/.satellite-trash/${stamp}`; mkdir(bin); return { items: o.paths.map((p) => { const a = norm(p), to = `${bin}/${a.split('/').pop()}`; moveTree(a, to); return { from: a, to }; }) }; },
    delete_forever: (o) => { for (const p of o.paths) { const a = norm(p); if (!a.slice(0, a.lastIndexOf('/')).includes('.satellite-trash')) throw 'only items in the trash can be deleted for good'; for (const k of [...files.keys()]) if (k === a || k.startsWith(a + '/')) files.delete(k); } return { deleted: o.paths.length }; },
    transfer: (o) => fakeJob(() => ({ items: o.paths.map((p) => { const a = norm(p), name = a.split('/').pop(), d = norm(o.dest_dir); let to = `${d}/${name}`; if (o.copy) { let n = 1; while (files.has(to)) to = `${d}/${name.replace(/(\.[^.]*)?$/, ` copy${n++ > 1 ? ' ' + (n - 1) : ''}$1`)}`; copyTree(a, to); } else moveTree(a, to); return to; }) }), o.copy ? 'Copying' : 'Moving'),
    extract: (o) => fakeJob(() => { const d = `${norm(o.dest_dir)}/mods`; mkdir(d); put(`${d}/Kits.cs`, 'class Kits {}\n'); put(`${d}/readme.md`, '# Mods\n'); return { dir: d }; }, 'Unpacking 2 items'),
    stop_job: () => null,
    search_files: (o) => fakeJob(() => {
      window.__SEARCHED__ = o;
      const d = norm(o.path), q = o.query.trim().toLowerCase();
      const like = q.includes('*') ? new RegExp(`^${q.split('*').map((p) => p.replace(/[^a-z0-9 _-]/g, '\\$&')).join('.*')}$`) : null;
      const under = [...files.keys()].filter((k) => k.startsWith(d === '/' ? '/' : `${d}/`) && k !== '/' && !k.slice(d.length).includes('.satellite-trash/'));
      const hits = under.filter((k) => { const n = k.split('/').pop().toLowerCase(); return like ? like.test(n) : n.includes(q); }).map((k) => ({ ...entry(k), name: k.slice(d === '/' ? 1 : d.length + 1) }));
      hits.sort((a, b) => a.name.split('/').length - b.name.split('/').length || a.name.localeCompare(b.name));
      return { path: d, entries: hits.slice(0, 500), truncated: hits.length > 500 };
    }, null),
  };
  // instances: the main server (running) and a second one (stopped)
  const RP = (b) => [{ name: 'game', proto: 'udp', port: b }, { name: 'rcon', proto: 'tcp', port: b + 1 }, { name: 'query', proto: 'udp', port: b + 2 }, { name: 'app', proto: 'tcp', port: b + 67 }];
  const game = arch === 'aarch64' ? 'rust-ferrite' : 'rust';
  let instances = [
    { id: 'rust-ferrite', name: 'Rust (Ferrite)', game, dir: SRV, command: ['./start.sh'], run_as: 'mike', autostart: true, restart_on_crash: true, ready_line: 'Server startup complete', ports: RP(28015), description: null },
    { id: 'test-map', name: 'Test map', game, dir: '/home/mike/rust-server/test-map', command: ['./start.sh'], run_as: 'mike', autostart: false, restart_on_crash: true, ready_line: 'Server startup complete', ports: RP(28115), isolation: 'sandbox', network: { address: '', gateway: '', vlan: 0 }, description: 'Small map for trying plugins', limits: { memory_mb: 3072, cpu_percent: 200 } },
  ];
  mkdir('/home/mike/rust-server/test-map');
  put('/home/mike/rust-server/test-map/server.env', 'IDENTITY=test\nWORLDSIZE=1000\n');
  const statuses = {
    'rust-ferrite': { instance: 'rust-ferrite', state: 'running', pid: 2150, since_unix: Date.now() / 1000 - 13853, last_exit: null, autostart: true, restart_on_crash: true },
    'test-map': { instance: 'test-map', state: 'stopped', pid: null, since_unix: Date.now() / 1000 - 4000, last_exit: 'stopped', autostart: false, restart_on_crash: true },
  };
  const setState = (id, state) => { statuses[id] = { ...statuses[id], state, pid: state === 'running' ? 3000 + Math.floor(Math.random() * 999) : null, since_unix: Date.now() / 1000 }; emit('device-event', { fp, ev: { kind: 'server', ...statuses[id] } }); };
  const hist = { stats_days: 7, console_days: 7 };
  const dayIso = (k) => { const t = new Date(Date.now() - k * 86400000); return `${t.getFullYear()}-${String(t.getMonth() + 1).padStart(2, '0')}-${String(t.getDate()).padStart(2, '0')}`; };
  const instOps = {
    list_instances: () => ({ root: '/home/mike/rust-server', root_real: '/home/mike/rust-server', arch, agent_user: 'mike', limits: window.__NO_LIMITS__ ? { memory: false, cpu: false, why: 'This device uses the older cgroup layout (v1); limits need cgroup v2.' } : { memory: true, cpu: true, why: null }, threads: arch === 'x86_64' ? 12 : 4, mem_total: (arch === 'x86_64' ? 32009 : 7900) * 2 ** 20 * (FEATURES.includes('file_search') ? 1 : 1024), instances: instances.map((x) => ({ ...x, dir_shown: x.dir, status: statuses[x.id] })) }),
    get_history_settings: () => ({ ...hist, choices: [0, 1, 3, 7, 14, 30, 90], stats_bytes: hist.stats_days * 310000, console_bytes: hist.console_days * 4200000 }),
    set_history_settings: (o) => { if (o.stats_days != null) hist.stats_days = o.stats_days; if (o.console_days != null) hist.console_days = o.console_days; window.__HIST__ = { ...hist }; return instOps.get_history_settings(); },
    // a day and a half of history, with the device off for a while in the middle
    stats_history: (o) => {
      const n = Math.ceil((o.to - o.from) / Math.max(60, Math.ceil((o.to - o.from) / (o.points || 300))));
      const step = Math.max(60, Math.ceil((o.to - o.from) / (o.points || 300)));
      const at = (i) => o.from + i * step;
      const has = (i) => o.to - at(i) < 36 * 3600 && !(o.to - at(i) > 20 * 3600 && o.to - at(i) < 22 * 3600);
      const ser = (f) => Array.from({ length: n }, (_, i) => (has(i) ? f(i) : null));
      window.__HISTQ__ = o;
      const out = { from: o.from, to: o.to, step, cpu: ser((i) => 20 + 15 * Math.sin(i / 9)), mem: ser((i) => (2.4 + 0.4 * Math.sin(i / 20)) * 2 ** 30), temp: ser(() => 55), rx: ser(() => 40000), tx: ser(() => 90000) };
      if (o.instance) out.instance = { cpu: ser((i) => 40 + 10 * Math.sin(i / 7)), mem: ser((i) => (2 + 0.2 * Math.sin(i / 15)) * 2 ** 30), fps: ser((i) => 100 + 10 * Math.sin(i / 5)), players: ser(() => 3) };
      return out;
    },
    list_logs: (o) => ({ days: hist.console_days ? [0, 1, 2].map((k) => ({ day: dayIso(k), bytes: [3.4e6, 8.1e6, 5.2e6][k] })) : [], keep_days: hist.console_days }),
    read_log: (o) => {
      const total = 3000;
      const lines = Array.from({ length: total }, (_, i) => (i === 2400 ? 'Saved 41,622 ents, cache(0.06), write(0.02), disk(0.01).' : `${String(Math.floor(i / 120)).padStart(2, '0')}:${String(i % 60).padStart(2, '0')} [${o.instance}] line ${i + 1} of ${o.day}`));
      const text = lines.join('\n') + '\n';
      const end = o.before ?? text.length;
      let start = Math.max(0, end - (o.max || 524288) / 8);
      if (start > 0) start = text.indexOf('\n', start) + 1;
      return { text: text.slice(start, end), start, end, size: text.length };
    },
    search_logs: (o) => ({ matches: o.query.toLowerCase().includes('saved') ? [0, 1].map((k) => ({ day: dayIso(k), line: 'Saved 41,622 ents, cache(0.06), write(0.02), disk(0.01).' })) : [], truncated: false }),
    suggest_ports: () => { const used = new Set(instances.flatMap((x) => x.ports.map((p) => p.port))); let b = 28015; while (RP(b).some((p) => used.has(p.port))) b += 100; return RP(b); },
    // window.__NO_SANDBOX__ = 'why' for a device without sandboxes, __ALLOWED__ = [] for one in server-only mode
    sandbox_support: () => (window.__NO_SANDBOX__ ? { ready: false, why: window.__NO_SANDBOX__, own_address: { ready: false, why: window.__NO_SANDBOX__ } } : { ready: true, why: null, own_address: { ready: true, device: 'eth0', address: '192.168.88.20', prefix: 24, gateway: '192.168.88.1', allowed: window.__ALLOWED__ || null } }),
    create_instance: (o) => { const id = o.spec.id || o.spec.name.toLowerCase().replace(/[^a-z0-9]+/g, '-'); if (instances.some((x) => x.id === id)) throw `the identity ${id} is taken on this device`; window.__CREATED__ = o.spec; if (instances.some((x) => x.dir === o.spec.dir)) throw `${o.spec.dir} already has an instance`; instances.push({ ...o.spec, id }); mkdir(o.spec.dir); statuses[id] = { instance: id, state: 'stopped', autostart: o.spec.autostart, restart_on_crash: o.spec.restart_on_crash, since_unix: Date.now() / 1000 }; setTimeout(() => emit('device-event', { fp, ev: { kind: 'instances' } }), 20); return { ...o.spec, id }; },
    rename_instance: (o) => { const x = instances.find((y) => y.id === o.id); if (['running', 'starting'].includes(statuses[o.id]?.state)) throw 'stop it first'; if (instances.some((y) => y.id === o.identity)) throw 'taken'; window.__RENAMED__ = o; statuses[o.identity] = { ...statuses[o.id], instance: o.identity }; x.id = o.identity; if (o.rename_folder) { x.dir = x.dir.replace(/[^/]+$/, o.identity); mkdir(x.dir); } setTimeout(() => emit('device-event', { fp, ev: { kind: 'instances' } }), 20); return { ...x, dir_shown: x.dir }; },
    update_instance: (o) => { instances = instances.map((x) => (x.id === o.id ? { ...o.spec, id: o.id } : x)); window.__UPDATED__ = o.spec; setTimeout(() => emit('device-event', { fp, ev: { kind: 'instances' } }), 20); return o.spec; },
    delete_instance: (o) => { if (['running', 'starting'].includes(statuses[o.id]?.state)) throw 'stop it first'; instances = instances.filter((x) => x.id !== o.id); setTimeout(() => emit('device-event', { fp, ev: { kind: 'instances' } }), 20); return null; },
    copy_instance: (o) => fakeJob(() => { const src = instances.find((x) => x.id === o.id); const id = o.identity || o.name.toLowerCase().replace(/[^a-z0-9]+/g, '-'); window.__COPIED__ = o; const x = { ...src, id, name: o.name, dir: o.dir, ports: o.ports, autostart: false }; instances.push(x); statuses[id] = { instance: id, state: 'stopped', since_unix: Date.now() / 1000 }; mkdir(o.dir); emit('device-event', { fp, ev: { kind: 'instances' } }); return x; }, `Copying ${o.id}`),
    peer_receive: (o) => { window.__PEER__ = o; return null; },
    peer_send: (o) => { window.__PEER_SEND__ = o; return fakeJob(() => ({ id: 'x', moved: o.remove_after }), 'Connecting'); },
    server_start: (o) => { const id = o.instance || instances[0].id; const other = instances.find((x) => x.id !== id && statuses[x.id]?.state === 'running' && x.ports.some((p) => instances.find((y) => y.id === id).ports.some((q) => q.port === p.port && q.proto === p.proto))); if (other) throw `port ${other.ports[0].port}/udp (game) is used by ${other.name}, which is running: change one of them`; setState(id, 'starting'); setTimeout(() => setState(id, 'running'), 400); return null; },
    server_stop: (o) => { const id = o.instance || instances[0].id; setState(id, 'stopping'); setTimeout(() => setState(id, 'stopped'), 400); return null; },
    server_restart: (o) => { const id = o.instance || instances[0].id; setState(id, 'starting'); setTimeout(() => setState(id, 'running'), 400); return null; },
    server_kill: (o) => { setState(o.instance || instances[0].id, 'stopped'); return null; },
    set_server_options: (o) => { const id = o.instance || instances[0].id; for (const k of ['autostart', 'restart_on_crash']) if (k in o) statuses[id][k] = o[k]; return { autostart: statuses[id].autostart, restart_on_crash: statuses[id].restart_on_crash }; },
  };
  // ---- backups, the game, schedules, alerts, players (manage.js) ----
  const H = 3600;
  let backups = [
    { name: '2026-12-20_04-00-00-scheduled.tar.gz', created_unix: now() - 30 * H, scope: 'saves', kind: 'scheduled', label: '', size: 184e6, game, build: '19876543', branch: 'public' },
    { name: '2026-12-18_19-00-00-before-wipe.tar.gz', created_unix: now() - 74 * H, scope: 'saves', kind: 'before-wipe', label: '', size: 201e6, game, build: '19876543', branch: 'public' },
    { name: '2026-12-11_12-00-00-manual.tar.gz', created_unix: now() - 240 * H, scope: 'full', kind: 'manual', label: 'before the Oxide update', size: 9.4e9, game, build: '19811111', branch: 'public' },
  ];
  const bkDir = (id) => `/home/mike/rust-server/.backups/${id}`;
  let schedules = [
    { id: 's1a2b3c4', instance: 'rust-ferrite', enabled: true, action: { kind: 'restart' }, when: { time: '06:00', days: [] }, warn_minutes: [30, 10, 5, 1], warn_message: '', next_unix: now() + 9 * H, last_unix: now() - 15 * H, last_result: 'restarted' },
    { id: 's9f8e7d6', instance: 'rust-ferrite', enabled: true, action: { kind: 'wipe', blueprints: true, seed: 'keep', backup_first: true, update_first: false }, when: { time: '19:05', days: [4], nth: 1 }, warn_minutes: [60, 30, 10, 5, 1], warn_message: '', next_unix: now() + 13 * 24 * H, last_unix: null, last_result: null },
  ];
  let alertSet = { discord_url: 'https://discord.com/…', webhook_url: '', crash: true, not_back: true, task_failed: true, disk_percent: 90, temp_c: 80, update_available: true, discord_set: true, webhook_set: false };
  let alerts = [
    { id: 1, time_unix: now() - 50 * H, type: 'update_available', instance: 'rust-ferrite', message: 'An update is available for Rust (Ferrite) (build 19811111 → 19876543).' },
    { id: 2, time_unix: now() - 26 * H, type: 'crash', instance: 'rust-ferrite', message: 'Rust (Ferrite) crashed (exit code 139); restarting it.' },
    { id: 3, time_unix: now() - 2 * H, type: 'temperature', instance: null, message: 'The device is at 81 °C (alerts from 80 °C).' },
  ];
  let alertN = 3;
  const raise = (type, instance, message) => { const a = { id: ++alertN, time_unix: now(), type, instance, message }; alerts.push(a); emit('device-event', { fp, ev: { kind: 'alert', ...a } }); };
  window.__RAISE__ = raise;
  let players = [
    { steam_id: '76561198000000001', name: 'Mike', ping: 23, address: '192.168.88.10:51234', connected_secs: 4210, health: 100, violations: 0 },
    { steam_id: '76561198000000002', name: 'Lumerivvu', ping: 41, address: '91.200.1.2:6000', connected_secs: 1830, health: 64.5, violations: 0 },
    { steam_id: '76561198000000003', name: '<b>xX_raider_Xx</b>', ping: 120, address: '5.6.7.8:6000', connected_secs: 300, health: 12, violations: 0 },
  ];
  let bans = [{ steam_id: '76561198000000099', name: 'cheater', reason: 'aimbot', expires: -1 }];
  const chat = [{ instance: 'rust-ferrite', time_unix: now() - 600, channel: 0, steam_id: '76561198000000002', name: 'Lumerivvu', message: 'anyone near outpost?' }, { instance: 'rust-ferrite', time_unix: now() - 400, channel: 1, steam_id: '76561198000000001', name: 'Mike', message: 'on my way' }];
  const isUp = (id) => ['running', 'starting'].includes(statuses[id]?.state);
  const needUp = (id) => { if (!isUp(id)) throw `${id} isn't running`; };
  // Carbon and its plugins, as an x86-64 agent answers (see "Mods" in docs/AGENT-API.md)
  const carbonOf = {}; // instance -> { version, enabled, loaded, prev }
  const csText = (name, version, author, about) => `namespace Carbon.Plugins\n{\n    [Info("${name}", "${author}", "${version}")]\n    [Description("${about}")]\n    public class ${name} : CarbonPlugin { }\n}\n`;
  const CARBON_CFG = () => ({ DeveloperMode: false, IsModded: true, Prefixes: [{ Value: '/', PrintToChat: false }], Rcon: true, Language: 'en', Watchers: { ScriptWatchers: true, ZipScriptWatchers: true, ScriptWatcherOption: 0 }, Permissions: { BypassAdminCooldowns: false }, Analytics: { Enabled: true }, SelfUpdating: { Enabled: true, HookUpdates: true, RedirectUri: '' }, Debugging: { HookLagSpikeThreshold: 1000 }, Logging: { LogFileMode: 2, LogVerbosity: 0 }, Compiler: { UnloadOnFailure: false } });
  const instDir = (id) => instances.find((x) => x.id === id).dir;
  const needCarbon = (id) => { if (!carbonOf[id]) throw "Carbon isn't installed on this server"; return carbonOf[id]; };
  const putCarbon = (id, version) => { const d = `${instDir(id)}/carbon`; ['plugins/backups', 'configs', 'data', 'logs'].forEach((k) => mkdir(`${d}/${k}`)); if (!files.has(`${d}/config.json`)) put(`${d}/config.json`, JSON.stringify(CARBON_CFG(), null, 2)); put(`${d}/logs/Carbon.Preloader.log`, 'Initialized Carbon.Startup\n'); carbonOf[id] = { prev: {}, enabled: true, ...carbonOf[id], version, loaded: isUp(id) }; };
  if (window.__CARBON__ && arch === 'x86_64') {
    const d = `${SRV}/carbon`;
    putCarbon('rust-ferrite', window.__CARBON__);
    put(`${d}/plugins/Kits.cs`, csText('Kits', '4.4.8', 'k1lly0u', 'Create kits containing items that players can redeem'));
    put(`${d}/plugins/NTeleportation.cs`, csText('NTeleportation', '1.9.2', 'nivex', 'Multiple teleportation systems for admin and players'));
    put(`${d}/plugins/Backpacks.cs`, csText('Backpacks', '3.14.1', 'WhiteThunder', 'Allows players to have a Backpack which provides them extra inventory space'));
    put(`${d}/plugins/backups/ZLevelsRemastered.cs`, csText('ZLevelsRemastered', '3.2.0', 'nivex', 'Lets players level up as they harvest different resources and when crafting'));
    ['Kits', 'NTeleportation'].forEach((n) => put(`${d}/configs/${n}.json`, '{\n  "Cooldown": 60\n}\n'));
    carbonOf['rust-ferrite'].prev = { 'Kits.cs': '4.4.7' };
  }
  const pluginAt = (id, f) => [`${instDir(id)}/carbon/plugins/${f}`, `${instDir(id)}/carbon/plugins/backups/${f}`].find((k) => files.has(k));
  const infoOf = (t) => { const m = /\[Info\("([^"]*)", "([^"]*)", "([^"]*)"\)\]/.exec(t) || []; return { title: m[1], author: m[2], version: m[3], description: (/\[Description\("([^"]*)"\)\]/.exec(t) || [])[1] || '' }; };
  const modCfg = (id) => { const k = `${instDir(id)}/carbon/config.json`; const f = files.get(k); return { exists: !!f, path: k, values: f ? JSON.parse(f.text) : null, mtime_ms: f ? f.mtime : null }; };
  Object.assign(instOps, {
    mods_status: (o) => { const k = carbonOf[o.instance]; return { supported: true, framework: k ? 'carbon' : null, version: k?.version ?? null, enabled: k?.enabled ?? true, loaded: k && isUp(o.instance) ? (window.__NOT_LOADED__ ? false : k.loaded) : null, oxide: !!window.__OXIDE__, problem: window.__PROBLEM__ || null }; },
    mods_check: async (o) => { await new Promise((r) => setTimeout(r, 200)); if (window.__NO_GITHUB__) throw "can't reach GitHub: timed out"; const v = carbonOf[o.instance]?.version ?? null; return { installed: v, latest: '2.0.274', protocol: '2026.12.03.1', update_available: !!v && v !== '2.0.274' }; },
    mods_install: (o) => { window.__MODS_INSTALL__ = o; if (window.__FAILS_AT_ONCE__) { const id = ++jobN; emit('device-event', { fp, ev: { kind: 'job', id, done: true, ok: false, line: 'it failed at once' } }); return new Promise((r) => setTimeout(() => r({ job: id }), 30)); } const from = carbonOf[o.instance]?.version ?? null; return fakeJob(() => { putCarbon(o.instance, '2.0.274'); return { from, to: '2.0.274', loaded: isUp(o.instance) ? true : null }; }, 'Downloading Carbon (21 MB)'); },
    mods_remove: (o) => { window.__MODS_REMOVE__ = o; needCarbon(o.instance); return fakeJob(() => { delete carbonOf[o.instance]; if (o.everything) fsOps.trash({ paths: [`${instDir(o.instance)}/carbon`] }); return { items: [] }; }, 'Moving Carbon to the trash'); },
    mods_enable: (o) => { needCarbon(o.instance).enabled = o.on; return null; },
    mods_settings: (o) => { needCarbon(o.instance); return modCfg(o.instance); },
    set_mods_settings: (o) => { needCarbon(o.instance); const c = modCfg(o.instance); if (o.expect_mtime_ms && o.expect_mtime_ms !== c.mtime_ms) throw 'it changed on the device since you opened it'; for (const [k, v] of Object.entries(o.changes)) { const ks = k.split('.'), last = ks.pop(); ks.reduce((a, b) => a[b], c.values)[last] = v; } window.__MODS_SET__ = o.changes; const f = files.get(c.path); f.text = JSON.stringify(c.values, null, 2); f.mtime = Date.now(); return { ...modCfg(o.instance), applied: isUp(o.instance) }; },
    list_plugins: (o) => {
      const k = needCarbon(o.instance), d = `${instDir(o.instance)}/carbon`, live = isUp(o.instance) && k.loaded;
      const of = (folder, on) => kids(folder).filter((p) => /\.cs$/.test(p)).map((p) => {
        const file = p.split('/').pop(), name = file.slice(0, -3), i = infoOf(files.get(p).text), bad = on && live && (window.__BROKEN__ || 'NTeleportation') === name;
        return { file, name, on, size: files.get(p).size, modified_unix: Math.floor(files.get(p).mtime / 1000), ...i, title: i.title || name, path: p, config: files.has(`${d}/configs/${name}.json`) ? `${d}/configs/${name}.json` : null, previous: k.prev[file] ?? null,
          ...(on && live ? (bad ? { state: 'failed', old_runs: false, errors: [{ line: 214, message: "'BasePlayer' does not contain a definition for 'IsFrozen'", code: 'CS1061' }] } : { state: 'loaded', hook_ms: name === 'Backpacks' ? 9000 : 120, memory: 4e6, exceptions: name === 'Backpacks' ? 3 : 0, uptime_secs: 300 }) : {}) };
      });
      return { plugins: [...of(`${d}/plugins`, true), ...of(`${d}/plugins/backups`, false)].sort((a, b) => a.title.localeCompare(b.title)), live };
    },
    add_plugins: (o) => {
      const k = needCarbon(o.instance), added = [], refused = [];
      for (const p of kids(norm(o.from))) {
        const file = p.split('/').pop(), name = file.replace(/( \(\d+\))?\.cs$/, ''), old = pluginAt(o.instance, `${name}.cs`);
        if (/^page/.test(name)) { refused.push({ file, why: "that's a web page, not the plugin: use the site's download button" }); continue; }
        const from = old ? infoOf(files.get(old).text).version : null;
        put(old || `${instDir(o.instance)}/carbon/plugins/${name}.cs`, csText(name, '9.0.0', 'someone', 'Dropped onto the window')); if (from) k.prev[`${name}.cs`] = from;
        added.push({ file: `${name}.cs`, title: name, version: '9.0.0', from, off: !!old && old.includes('/backups/') });
      }
      for (const q of [...files.keys()]) if (q.includes('/.apogee-plugins')) files.delete(q);
      window.__ADDED__ = { added, refused }; return { added, refused };
    },
    plugin_action: (o) => {
      window.__PLUGIN__ = o; const k = needCarbon(o.instance), at = pluginAt(o.instance, o.file), d = `${instDir(o.instance)}/carbon/plugins`; if (!at) throw `there's no plugin ${o.file}`;
      if (o.action === 'on') moveTree(at, `${d}/${o.file}`); else if (o.action === 'off') moveTree(at, `${d}/backups/${o.file}`); else if (o.action === 'remove') return fsOps.trash({ paths: [at] });
      else if (o.action === 'previous') { const f = files.get(at), now_ = infoOf(f.text).version, version = k.prev[o.file]; f.text = f.text.replace(now_, version); k.prev[o.file] = now_; return { version }; }
      return null;
    },
  });
  let build = '19811111';
  Object.assign(instOps, {
    list_backups: (o) => ({ backups: backups.map((b) => ({ ...b, instance: o.instance, path_shown: `${bkDir(o.instance)}/${b.name}` })).sort((a, b) => b.created_unix - a.created_unix), folder: bkDir(o.instance), keep: instances.find((x) => x.id === o.instance)?.keep_backups ?? 10 }),
    create_backup: (o) => { window.__BACKUP__ = o; return fakeJob(() => { const b = { name: `new-${now()}-manual.tar.gz`, created_unix: now(), scope: o.scope, kind: 'manual', label: o.label, size: o.scope === 'full' ? 9.5e9 : 190e6, game, build, branch: 'public' }; backups.push(b); return b; }, isUp(o.instance) ? 'Saving the world (server.save)' : 'Packing'); },
    restore_backup: (o) => { if (isUp(o.instance)) throw 'stop it first: a backup goes back only while it\'s stopped'; window.__RESTORED__ = o; return fakeJob(() => { backups.push({ name: `r-${now()}-before-restore.tar.gz`, created_unix: now(), scope: 'saves', kind: 'before-restore', label: '', size: 190e6, game }); return { restored: o.name }; }, 'Backing up what’s there first'); },
    delete_backup: (o) => { backups = backups.filter((b) => b.name !== o.name); return null; },
    rust_branches: () => fakeJob(() => ({ branches: [{ name: 'aux01', build: '19899999', updated_unix: now() - 20 * H }, { name: 'public', build: '19876543', updated_unix: now() - 50 * H }, { name: 'staging', build: '19901234', updated_unix: now() - 5 * H, description: 'Staging branch' }, { name: 'secret', build: '1', password: true }] }), 'Asking Steam for its branches'),
    game_update_check: async (o) => { await new Promise((r) => setTimeout(r, 500)); if (window.__NO_STEAM__) throw "couldn't reach Steam: dns error"; const x = instances.find((y) => y.id === o.instance); const want = x.branch || 'public'; const br = [{ name: 'public', build: '19876543', updated_unix: now() - 50 * H }, { name: 'staging', build: '19901234', updated_unix: now() - 5 * H, description: 'Staging branch' }, { name: 'aux01', build: '19899999', updated_unix: now() - 20 * H }, { name: 'secret', build: '1', password: true }]; const latest = br.find((b) => b.name === want).build; return { installed_build: build, installed_branch: 'public', branch: want, latest_build: latest, update_available: latest !== build || want !== 'public', branches: br }; },
    game_update: (o) => { window.__GAME_UPDATE__ = o; const from = build; return fakeJob(() => { build = '19876543'; return { from, to: build }; }, o.backup_first ? 'Backing up the saves' : 'Updating with SteamCMD'); },
    wipe: (o) => { window.__WIPE__ = o; return fakeJob(() => ({ removed: ['proceduralmap.3500.1.sav', 'player.states.264.db', ...(o.blueprints ? ['player.blueprints.5.db'] : [])], seed: o.seed === 'random' ? 87412365 : o.seed === 'keep' ? null : Number(o.seed), size: o.size || null }), 'Stopping it (saving first)'); },
    list_maps: (o) => (game === 'rust' ? { current: { size: 3500, seed: 12345 }, maps: [{ size: 3500, seed: 12345, file: 'proceduralmap.3500.12345.268.map' }, { size: 4000, seed: 777, file: 'proceduralmap.4000.777.268.map' }], generates: true } : { current: { size: 2500, seed: 1337 }, maps: [{ size: 2500, seed: 1337, file: 'proceduralmap.2500.1337.268.map' }, { size: 3000, seed: 98765, file: 'proceduralmap.3000.98765.268.map' }], generates: false }),
    list_schedules: () => ({ schedules }),
    save_schedule: (o) => { const x = { ...o.schedule }; if (x.action.kind === 'command' && !x.action.command) throw 'which command?'; if (!x.id) x.id = `s${Math.random().toString(16).slice(2, 10)}`; x.next_unix = now() + (x.when.every_hours ? x.when.every_hours * H : 20 * H); x.enabled = x.enabled !== false; schedules = schedules.filter((y) => y.id !== x.id).concat(x); window.__SCHED__ = x; setTimeout(() => emit('device-event', { fp, ev: { kind: 'schedules' } }), 10); return x; },
    delete_schedule: (o) => { schedules = schedules.filter((y) => y.id !== o.id); return null; },
    run_schedule: (o) => fakeJob(() => { const x = schedules.find((y) => y.id === o.id); x.last_unix = now(); x.last_result = 'done'; return { result: `${x.action.kind}: done` }; }, 'Running'),
    get_alert_settings: () => alertSet,
    set_alert_settings: (o) => { window.__ALERTSET__ = o.settings; const short = (u, set) => (!u ? '' : u.endsWith('/…') ? u : u.split('/').slice(0, 3).join('/') + '/…'); alertSet = { ...o.settings, discord_url: short(o.settings.discord_url), webhook_url: short(o.settings.webhook_url), discord_set: !!o.settings.discord_url, webhook_set: !!o.settings.webhook_url }; return alertSet; },
    list_alerts: (o) => ({ alerts: alerts.filter((a) => a.id > (o.after || 0)) }),
    clear_alerts: (o) => { window.__CLEARED__ = o.ids; const n = alerts.length; alerts = alerts.filter((a) => !o.ids.includes(a.id)); return { cleared: n - alerts.length }; },
    test_alert: () => { raise('test', null, 'A test alert from Aquila Ferox.'); return { discord: alertSet.discord_set, webhook: alertSet.webhook_set, error: null }; },
    reachability: async (o) => { await new Promise((r) => setTimeout(r, 400)); const up = isUp(o.instance); return { public_ip: '93.184.216.34', lan: ['192.168.88.20'], game_port: 28015, query_port: 28017, running: up, up_secs: 3000, listening: up, reachable: !up ? 'no' : window.__NOT_LISTED__ ? 'unknown' : 'yes', answers_lan: up, answers_public: up && !window.__NOT_LISTED__, listed: up, steam: up && !window.__NOT_LISTED__ ? [{ addr: '93.184.216.34:28017', name: 'Rust on a Raspberry Pi', players: 3, max_players: 10, map: 'Procedural Map' }] : [], others_at_address: 0, hint: !up ? 'It isn’t running: start it, wait until it’s ready, and check again.' : window.__NOT_LISTED__ ? 'It didn’t answer at 93.184.216.34:28017. Usually that means the ports aren’t forwarded: forward UDP 28015 and 28017 on your router to 192.168.88.20 (and TCP 28082 for the Rust+ app). If they are, your router may just not loop connections from inside back in: ask someone outside to join, or try from a phone off Wi-Fi. Steam lists it, but only because the server announced itself; that works without forwarding.' : 'It answers at 93.184.216.34:28017, the address players use: the ports are forwarded. Steam lists it, so players can find it in the server browser.' }; },
    players: (o) => { needUp(o.instance); return { players: o.instance === 'rust-ferrite' ? players : [] }; },
    bans: (o) => { needUp(o.instance); return { bans, raw: '' }; },
    player_action: (o) => { window.__PLAYER_ACTION__ = o; if (o.action === 'kick') players = players.filter((p) => p.steam_id !== o.steam_id); if (o.action === 'ban') { players = players.filter((p) => p.steam_id !== o.steam_id); bans.push({ steam_id: o.steam_id, name: o.name, reason: o.reason, expires: -1 }); } if (o.action === 'unban') bans = bans.filter((b) => b.steam_id !== o.steam_id); return { reply: 'ok' }; },
    say: (o) => { const m = { instance: o.instance, time_unix: now(), channel: 0, steam_id: '0', name: 'SERVER', message: o.message }; emit('device-event', { fp, ev: { kind: 'chat', ...m } }); return null; },
    rcon: (o) => ({ reply: o.command === 'status' ? 'hostname: Rust on a Raspberry Pi\nplayers : 3 (10 max)' : `ran ${o.command}` }),
    chat_history: (o) => ({ messages: chat.filter((m) => m.instance === o.instance) }),
    diagnostics: () => ({ agent: info, instances: instances.length, alerts: alerts.slice(-5) }),
    agent_update_check: () => { if (window.__DEVICE_OFFLINE__) throw "couldn't reach GitHub: dns error"; return { repo: 'mike/satellite', current: '0.1.0', latest: '0.2.0', tag: 'v0.2.0', newer: true, has_build: true, notes: '## What’s new\n- Backups, schedules, alerts\n- Players tab', url: 'https://github.com/mike/satellite/releases/tag/v0.2.0', ready: window.__NOT_READY__ ? 'install.sh needs running once on this device' : null }; },
    agent_update_download: (o) => { window.__AGENT_DL__ = o; return fakeJob(() => { setTimeout(() => { info.version = '0.2.0'; info.last_update = { from: '0.1.0', to: '0.2.0', at: now() }; emit('device-event', { fp, ev: { kind: 'closed', reason: 'the agent restarted' } }); }, 200); return { version: '0.2.0' }; }, 'Downloading the signed agent from GitHub'); },
    agent_update_install: (o) => { window.__AGENT_PUSH__ = o; setTimeout(() => { info.version = '0.2.0'; info.last_update = { from: '0.1.0', to: '0.2.0', at: now() }; emit('device-event', { fp, ev: { kind: 'closed', reason: 'the agent restarted' } }); }, 200); return { version: '0.2.0' }; },
  });
  setInterval(() => { if (window.__CONNECTED__ && isUp('rust-ferrite') && window.__CHATTY__) { const m = { instance: 'rust-ferrite', time_unix: now(), channel: 0, steam_id: '76561198000000002', name: 'Lumerivvu', message: `gg ${now() % 100}` }; chat.push(m); emit('device-event', { fp, ev: { kind: 'chat', ...m } }); } }, 3000);
  let chans = {};
  class Channel { constructor() { this.onmessage = null; } }
  const emit = (n, p) => (listeners[n] || []).forEach((f) => f({ payload: p }));
  const b64 = (s) => btoa(unescape(encodeURIComponent(s)));
  let t = 0;
  function stats() {
    t++;
    const w = (a, b) => a + (Math.sin(t / 4) + 1) * b;
    emit('device-event', { fp, ev: { kind: 'stats', time_unix: Date.now() / 1000,
      system: { cpu_percent: w(18, 9), cpu_cores: Array.from({ length: window.__MOCK_ARCH__ === 'x86_64' ? 12 : 4 }, (_, i) => w(10 + i * 2, 6)), cpu_physical: window.__MOCK_ARCH__ === 'x86_64' ? 6 : 0, load: [1.12, 1.05, 0.98], mem_total: (arch === 'x86_64' ? 32009 : 7900) * 2 ** 20, mem_available: (arch === 'x86_64' ? 21000 : 3100) * 2 ** 20 - t * 1e5, swap_total: 2147483648, swap_used: 649 * 1048576, temp_c: w(58, 3), uptime_secs: 92000 + t * 2, net_rx_bps: w(42000, 9000), net_tx_bps: w(118000, 20000), disks: [{ mount: '/', total: 117e9, used: 31e9 }] },
      instances: instances.filter((x) => statuses[x.id]?.state === 'running').map((x, i) => ({ id: x.id,
        process: { pid: statuses[x.id].pid, rss: (2574 - i * 900 + Math.sin(t / 3) * 20) * 1048576, swap: 610 * 1048576, cpu_percent: w(55 - i * 20, 20), threads: 44, uptime_secs: 13853 + t * 2 },
        game: { fps: w(110 - i * 30, 8), players: 3 - i * 2, max_players: 10, queued: 0, entities: 69065, managed_memory_mb: 1262, hostname: 'Rust on a Raspberry Pi', map: 'Procedural Map', protocol: '2637.291.1' } })) } });
  }
  window.__TAURI__ = {
    core: {
      Channel,
      invoke: async (cmd, a) => {
        await new Promise((r) => setTimeout(r, 30));
        switch (cmd) {
          case 'set_ui_scale': window.__SCALE__ = a.scale; document.documentElement.style.zoom = String(a.scale); return null;
          case 'manager_info': return { short_fp: '7F3A-11C0-9B2E-4D85', version: '0.1.0', oldest: '0.0.5', repo: 'mike/satellite', data_dir: 'C:\\Users\\mike\\AppData\\Roaming\\dev.satellite.manager' };
          case 'get_settings': return settings;
          case 'list_themes': return JSON.parse(localStorage.getItem('mock-themes') || '[]');
          case 'save_theme': { const all = JSON.parse(localStorage.getItem('mock-themes') || '[]').filter((t) => t.id !== a.theme.id); all.push(a.theme); localStorage.setItem('mock-themes', JSON.stringify(all)); return null; }
          case 'delete_theme': localStorage.setItem('mock-themes', JSON.stringify(JSON.parse(localStorage.getItem('mock-themes') || '[]').filter((t) => t.id !== a.id))); return null;
          case 'save_text_as': window.__SAVED_TEXT__ = a.text; return `C:\\Users\\mike\\Downloads\\${a.name}`;
          case 'reveal': return null;
          case 'notify': (window.__NOTIFIED__ = window.__NOTIFIED__ || []).push(a); return null;
          case 'latest_release': return { tag: 'v0.2.0', latest: '0.2.0', notes: 'New things', url: 'https://github.com/mike/satellite/releases/tag/v0.2.0', assets: [...(window.__NO_APP_SIG__ ? ['Apogee.exe'] : ['Apogee.exe', 'Apogee.exe.sig']), 'satellite-agent-aarch64', 'satellite-agent-aarch64.sig', 'satellite-agent-x86_64', 'satellite-agent-x86_64.sig'] };
          case 'list_releases': { const all = ['Apogee.exe', 'Apogee.exe.sig']; return window.__NO_RELEASES__ ? [] : [['0.2.0', all], ['0.1.0', all], ['0.0.10', all], ['0.0.9', all, 'Fixes for the console'], ['0.0.8', ['Apogee.exe']], ['0.0.5', all], ['0.0.4', all]].map(([v, assets, notes], i) => ({ tag: `v${v}`, latest: v, notes: notes || '', url: '', assets, published: new Date(Date.now() - i * 864e6).toISOString() })); }
          case 'app_update_download': window.__APP_GET__ = a; for (let i = 1; i <= 5; i++) { await new Promise((r) => setTimeout(r, window.__SLOW__ || 60)); emit('fetch-progress', { job: a.job, done: i * 2.4e6, total: 12e6 }); } if (window.__BAD_SIG__) throw 'the signature doesn\'t match: this build wasn\'t signed with the release key'; return a.tag.slice(1);
          case 'app_update_restart': window.__RESTARTED__ = (window.__RESTARTED__ || 0) + 1; return null;
          case 'window_up': return window.__UPDATE_NEWS__ || null;
          case 'fetch_agent_build': for (let i = 1; i <= 4; i++) { await new Promise((r) => setTimeout(r, 60)); emit('fetch-progress', { job: a.job, done: i * 2e6, total: 8e6 }); } window.__FETCHED__ = a; return { path: 'C:\\Temp\\satellite-agent-builds\\satellite-agent-aarch64', signature: 'satellite-sig-v1 AAAA', size: 8e6 };
          case 'stop_transfer': window.__STOPPED__ = a.job; return null;
          case 'pick_upload': return a.folder ? ['C:\\Users\\mike\\Documents\\plugins'] : ['C:\\Users\\mike\\Downloads\\Backpacks.cs'];
          case 'upload_items': { for (let i = 1; i <= 5; i++) { await new Promise((r) => setTimeout(r, 80)); emit('transfer-progress', { fp, job: a.job, done: i * 2e5, total: 1e6, name: a.locals[0].split('\\').pop() }); } for (const l of a.locals) { const n = l.split('\\').pop(); if (n.includes('.')) put(`${norm(a.remoteDir)}/${n}`, '// uploaded\n'); else { mkdir(`${norm(a.remoteDir)}/${n}`); put(`${norm(a.remoteDir)}/${n}/One.cs`, '// one\n'); } } return a.locals.length; }
          case 'download_items': { window.__DOWNLOADED__ = a.items; for (let i = 1; i <= 5; i++) { await new Promise((r) => setTimeout(r, 80)); emit('transfer-progress', { fp, job: a.job, done: i * 4e5, total: 2e6, name: a.items[0].path.split('/').pop() }); } return `C:\\Users\\mike\\Downloads\\${a.suggested}`; }
          case 'save_settings': settings = a.settings; localStorage.setItem('mock-settings', JSON.stringify(settings)); return null;
          case 'set_description': known = known.map((k) => (k.fingerprint === a.fingerprint ? { ...k, description: a.description.trim().slice(0, 200) || null } : k)); emit('devices-changed', null); return null;
          case 'list_devices': return { known: known.map((k) => ({ ...k, connected: !!window.__CONNECTED__ })), nearby: known.length ? nearby.slice(1) : nearby };
          case 'probe': return { name: 'Aquila Ferox', words: 'Aquila Ferox', setup_done: false, fingerprint: fp, short_fp: 'A1B2-C3D4-E5F6-0718', mode: null, os: info.os, arch, has_users: false, known: false };
          case 'pick_file': return 'C:\\Users\\mike\\Documents\\arm64-rust-ferrite\\dist\\ferrite-arm64.tar.gz';
          case 'local_file_info': return { path: a.path, name: 'ferrite-arm64.tar.gz', size: 8.1e9 };
          case 'upload_file': for (let i = 1; i <= 10; i++) { await new Promise((r) => setTimeout(r, 60)); emit('upload-progress', { fp, upload: a.upload, sent: i * 8.1e8, total: 8.1e9 }); } return a.remote;
          case 'pair': known = [{ fingerprint: fp, short_fp: 'A1B2-C3D4-E5F6-0718', name: 'Aquila Ferox', addr: a.addr, user: a.user, mode: null, online: true, description: a.description || null }]; window.__CONNECTED__ = true; window.__FRESH__ = true; return fp;
          case 'connect': if (window.__FRESH__ === 'applied') { window.__FRESH__ = false; } window.__CONNECTED__ = true; setInterval(stats, 300); setTimeout(() => Object.values(statuses).forEach((st) => emit('device-event', { fp, ev: { kind: 'server', ...st } })), 50); return info;
          case 'request':
            if (fsOps[a.op.op] && !(a.op.op === 'list_dir' && window.__FRESH__ === true)) return fsOps[a.op.op](a.op);
            if (instOps[a.op.op]) return instOps[a.op.op](a.op);
            if (a.op.op === 'info') return window.__FRESH__ === true ? { ...fresh, full_allowed: !!window.__FULL_ALLOWED__ } : info;
            if (a.op.op === 'list_users') return [{ name: 'mike', uid: 1000, home: '/home/mike' }, { name: 'rust', uid: 1001, home: '/home/rust' }];
            if (a.op.op === 'fix_page_size') return { changed: true, reboot_needed: true, msg: 'kernel=kernel8.img added; restart the device to use it' };
            if (a.op.op === 'make_dir') return { path: a.op.path };
            if (a.op.op === 'install_package') { setTimeout(async () => { for (let i = 1; i <= 5; i++) { await new Promise((r) => setTimeout(r, 80)); emit('device-event', { fp, ev: { kind: 'job', id: 1, progress: i / 5, line: i === 5 ? 'Unpacked 9481 files; giving them to mike' : null, done: false, ok: false } }); } emit('device-event', { fp, ev: { kind: 'job', id: 1, done: true, ok: true, result: { dir: '/home/mike/rust-server/ferrite-arm64', has_start_sh: true, maps: [{ identity: 'map-3500', size: '3500', seed: '1182796353' }] } } }); }, 50); return { job: 1 }; }
            if (a.op.op === 'install_rust_server') { window.__INSTALL__ = a.op; setTimeout(async () => { const lines = ['Downloading SteamCMD into /home/mike/steamcmd', 'Downloading the Rust server into ' + a.op.dir + ' (about 10 GB the first time)']; for (let i = 1; i <= 8; i++) { await new Promise((r) => setTimeout(r, window.__SLOW__ || 90)); emit('device-event', { fp, ev: { kind: 'job', id: 2, progress: i / 8, line: lines[i - 1] || `\x1b[0m Update state (0x61) downloading, progress: ${(i * 12.5).toFixed(2)}`, done: false, ok: false } }); } emit('device-event', { fp, ev: { kind: 'job', id: 2, done: true, ok: true, result: { dir: a.op.dir, has_start_sh: true, maps: [] } } }); }, 50); return { job: 2 }; }
            if (a.op.op === 'list_dir') return { path: a.op.path, entries: arch === 'aarch64' ? [{ name: 'start.sh' }] : [{ name: 'RustDedicated' }] };
            if (a.op.op === 'setup_apply' && a.op.setup.mode === 'full' && !window.__FULL_ALLOWED__) throw 'full-system mode has to be allowed on the device itself first. There, run:  sudo -k satellite-agent allow-full   (it counts for 15 minutes)';
            if (a.op.op === 'setup_apply') { window.__FRESH__ = 'applied'; window.__SETUP__ = a.op.setup; setInterval(stats, 300); setTimeout(() => emit('device-event', { fp, ev: { kind: 'server', ...statuses['rust-ferrite'] } }), 2500); return { restarting: true }; }
            return null;
          case 'open_terminal': {
            const id = Object.keys(chans).length + 1; chans[id] = a.onData;
            const text = a.kind === 'server'
              ? `\x1b[2m[satellite] console of ${a.instance}\x1b[0m\r\n` + '\x1b[2m[satellite] started Rust (Ferrite) (pid 2150)\x1b[0m\r\nBootstrap Startup\r\n[Bootstrap] Loading Game Manifest done in 0.25s\r\nAsset Warmup (9277/9277)\r\n[8.6s] asset_warmup\r\nGenerating procedural map of size 3500 with seed 1182796353\r\nSpawning 821 entities from save\r\n[RustNav] Navmesh \'unnamed\' is now fully built in 17.21 seconds (8836 tiles).\r\nSteamServer Initialized\r\n\x1b[32mServer startup complete\x1b[0m\r\nplayer[76561190000000001] has spawned\r\n> status\r\nhostname: Rust on a Raspberry Pi\r\nplayers : 3 (10 max) (0 queued) (0 joining)\r\n'
              : 'Linux raspberrypi 6.18.65+rpt-rpi-v8 #1 SMP PREEMPT aarch64\r\n\r\n\x1b[1;32mmike@raspberrypi\x1b[0m:\x1b[1;34m~ $\x1b[0m free -h\r\n               total        used        free      shared  buff/cache   available\r\nMem:           3.9Gi       2.9Gi       180Mi        12Mi       910Mi       1.0Gi\r\nSwap:          2.0Gi       649Mi       1.4Gi\r\n\x1b[1;32mmike@raspberrypi\x1b[0m:\x1b[1;34m~ $\x1b[0m ';
            setTimeout(() => a.onData.onmessage(b64(text)), 60);
            return id;
          }
          default: return null;
        }
      },
    },
    event: { listen: async (n, f) => { (listeners[n] = listeners[n] || []).push(f); return () => {}; } },
  };
})();
