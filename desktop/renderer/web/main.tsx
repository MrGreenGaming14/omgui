import './api';
import {createRoot} from 'react-dom/client';
import {ToastViewport} from '@astryxdesign/core/Toast';
import {startWebConnection} from './connection';
import {WebApp} from './WebApp';
import './web.css';

startWebConnection();
createRoot(document.getElementById('root')!).render(<ToastViewport position="bottomEnd"><WebApp /></ToastViewport>);
