const button = document.createElement('button');
button.textContent = 'Clear sketch';
button.style.color = 'var(--color-text-primary)';
let sequence = 0;
button.addEventListener('click', () => parent.postMessage({
  jsonrpc: '2.0', id: ++sequence, method: 'ui/action',
  params: {tile: 'sketch.panel', action: 'sketch.clear', payload: null},
}, '*'));
document.body.append(button);
