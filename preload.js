const { contextBridge, ipcRenderer } = require('electron');
contextBridge.exposeInMainWorld('desktop', {
  async call(cmd, data) {
    const result = await ipcRenderer.invoke('action', cmd, data);
    if (result.error) throw new Error(result.error);
    return result.value;
  },
  onImport(fn) {
    ipcRenderer.on('import-url', (_, value) => fn(value));
  },
});
