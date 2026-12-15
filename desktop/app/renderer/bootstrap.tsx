import {createRoot} from 'react-dom/client';
import {ToastViewport} from '@astryxdesign/core/Toast';
import {Workspace} from './index';
import {attachTheme} from '../../features/theme/renderer/liveTheme';

attachTheme(document.documentElement);
createRoot(document.getElementById('root')!).render(<ToastViewport position="bottomEnd"><Workspace /></ToastViewport>);
