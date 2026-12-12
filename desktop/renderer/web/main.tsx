import './api';
import {createRoot} from 'react-dom/client';
import {ToastViewport} from '@astryxdesign/core/Toast';
import {connection, revalidate} from './connection';
import {WebApp} from './WebApp';
import './web.css';

addEventListener('online', () => { if (connection.get().phase === 'offline') void revalidate(); });
void revalidate();
createRoot(document.getElementById('root')!).render(<ToastViewport position="bottomEnd"><WebApp /></ToastViewport>);
