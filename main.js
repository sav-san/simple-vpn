'use strict';
const { app, BrowserWindow, Tray, Menu, dialog, ipcMain, clipboard } = require('electron');
const { join } = require('node:path');
const { request } = require('./channel');
const { listProcesses } = require('./processes');
const { sortedRules } = require('./config');
const control = join(process.resourcesPath, '..', 'agent', 'control');
let win,
  tray,
  loaded = false;
function importArg(args) {
  const arg = args.find((a) => /^(?:simplevpn|vpntester):\/\/import\?/i.test(a));
  if (!arg) return '';
  try {
    return new URL(arg).searchParams.get('url') || '';
  } catch {
    return '';
  }
}
function show(args = []) {
  if (!win) return;
  if (win.isMinimized()) win.restore();
  win.show();
  win.focus();
  const url = importArg(args);
  if (url && loaded) win.webContents.send('import-url', url);
}
if (!app.requestSingleInstanceLock()) app.quit();
else {
  app.setAppUserModelId('SimpleVPN.Desktop');
  app.on('second-instance', (_, args) => show(args));
  app.whenReady().then(() => {
    const icon = join(__dirname, 'app.ico');
    win = new BrowserWindow({
      width: 1013,
      height: 662,
      minWidth: 880,
      minHeight: 570,
      frame: false,
      show: false,
      title: 'SimpleVPN',
      icon,
      backgroundColor: '#101010',
      webPreferences: {
        preload: join(__dirname, 'preload.js'),
        sandbox: true,
        contextIsolation: true,
        nodeIntegration: false,
        devTools: false,
      },
    });
    Menu.setApplicationMenu(null);
    win.webContents.setWindowOpenHandler(() => ({ action: 'deny' }));
    win.webContents.on('will-navigate', (e) => e.preventDefault());
    win.webContents.session.setPermissionRequestHandler((wc, p, cb) => cb(false));
    ipcMain.handle('action', async (event, cmd, data) => {
      if (event.senderFrame !== win.webContents.mainFrame) return;
      try {
        switch (cmd) {
          case 'hide':
            win.hide();
            return {};
          case 'min':
            win.minimize();
            return {};
          case 'max':
            win.isMaximized() ? win.unmaximize() : win.maximize();
            return {};
          case 'paste':
            return { value: clipboard.readText().slice(0, 2100000) };
          case 'processes':
            return { value: await listProcesses() };
          case 'pickPath': {
            const folder = data === 'folder';
            const result = await dialog.showOpenDialog(win, {
              properties: [folder ? 'openDirectory' : 'openFile'],
              filters: folder ? [] : [{ name: 'Приложение Windows', extensions: ['exe'] }],
            });
            return { value: result.filePaths[0] };
          }
          case 'options':
            data.rules = sortedRules(data.rules);
            break;
        }
        return { value: await request(control, cmd, data) };
      } catch (error) {
        return { error: error.message };
      }
    });
    win.on('close', (e) => {
      if (!app.quitting) {
        e.preventDefault();
        win.hide();
      }
    });
    app.on('before-quit', () => {
      app.quitting = true;
    });
    tray = new Tray(icon);
    tray.setToolTip('SimpleVPN');
    tray.setContextMenu(
      Menu.buildFromTemplate([
        { label: 'Открыть SimpleVPN', click: () => show() },
        {
          label: 'Отключить VPN',
          click: () => request(control, 'stop').catch((e) => dialog.showErrorBox('SimpleVPN', e.message)),
        },
        { type: 'separator' },
        { label: 'Закрыть окно и значок • VPN продолжит работу', click: () => app.quit() },
      ]),
    );
    tray.on('click', () => show());
    win.webContents.once('did-finish-load', () => {
      loaded = true;
      show(process.argv);
    });
    win.loadFile('index.html');
  });
}
