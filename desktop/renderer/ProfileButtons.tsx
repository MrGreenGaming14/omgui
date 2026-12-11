import {useCallback, useRef, useState, type ReactNode} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {Icon, type IconName} from '@astryxdesign/core/Icon';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {useToast} from '@astryxdesign/core/Toast';
import type {ProfileButton, ProfileOrigin} from '../shared/profiles';
import {analyzeButton, executeMappedActions, type MappedButtonAction, type RendererActionHost} from './buttonActions';

// The Rust icon names (Lucide files) that have an Astryx glyph; other buttons show their label.
const BUTTON_ICONS: Readonly<Record<string, IconName>> = {
  'arrow-up': 'arrowUp', check: 'check', 'chevron-down': 'chevronDown', 'chevron-left': 'chevronLeft',
  'chevron-right': 'chevronRight', 'circle-check': 'success', 'circle-x': 'error', clock: 'clock', timer: 'clock',
  ellipsis: 'moreHorizontal', 'external-link': 'externalLink', layout: 'viewColumns', mic: 'microphone',
  panels: 'viewColumns', search: 'search', square: 'stop', 'triangle-alert': 'warning', wrench: 'wrench',
};

export function buttonIcon(button: Pick<ProfileButton, 'icon'>): IconName | undefined {
  return button.icon && Object.hasOwn(BUTTON_ICONS, button.icon) ? BUTTON_ICONS[button.icon] : undefined;
}

type Pending = {button: ProfileButton; actions: MappedButtonAction[]};

/**
 * Runs profile buttons through renderer actions. Steps Electron cannot run block the whole
 * button with their reasons, and imported prompts wait for a one-time confirmation.
 */
export function useButtonRunner(host: () => Omit<RendererActionHost, 'notify'>, origin: ProfileOrigin | undefined) {
  const toast = useToast();
  const running = useRef<string | undefined>(undefined);
  const [pending, setPending] = useState<Pending>();

  const execute = useCallback(async ({button, actions}: Pending) => {
    // One run at a time: sequential navigation and prompts share one destination.
    if (running.current !== undefined) {
      toast({body: running.current === button.id
        ? `Button “${button.label}” is already running.`
        : 'Wait for the running button to finish.'});
      return;
    }
    running.current = button.id;
    try {
      await executeMappedActions(actions, {...host(), notify: text => toast({body: text})});
    } catch (error) {
      const reason = error instanceof Error && error.message ? error.message : String(error);
      toast({body: `Button “${button.label}”: ${reason}`, type: 'error'});
    } finally {
      running.current = undefined;
    }
  }, [host, toast]);

  const run = useCallback((button: ProfileButton) => {
    const analysis = analyzeButton(button, origin);
    if (!analysis.runnable) {
      const reasons = analysis.kind === 'steps' ? analysis.unmappable.map(step => `${step.raw}: ${step.reason}`) : [analysis.reason];
      toast({body: `Button “${button.label}” can't run here. ${reasons.join(' ')}`, type: 'error'});
      return;
    }
    if (analysis.needsConfirmation) setPending({button, actions: analysis.actions});
    else void execute({button, actions: analysis.actions});
  }, [execute, origin, toast]);

  const close = () => setPending(undefined);
  const dialog: ReactNode = pending && (
    <Dialog aria-label="Run imported button" isOpen width="min(90vw, 28rem)" onOpenChange={open => { if (!open) close(); }}>
      <VStack gap={3}>
        <DialogHeader title="Run imported button?" onOpenChange={open => { if (!open) close(); }} />
        <Text as="p">“{pending.button.label}” comes from an imported profile and sends these prompts to a session:</Text>
        {pending.actions.map((action, index) => action.kind === 'prompt' &&
          <Text key={index} type="code" className="buttons-step-code">{action.text}</Text>)}
        <HStack gap={2} hAlign="end">
          <Button label="Cancel" size="sm" variant="ghost" onClick={close} />
          <Button label="Run once" size="sm" variant="primary" onClick={() => {
            close();
            void execute(pending);
          }} />
        </HStack>
      </VStack>
    </Dialog>
  );
  return {run, dialog};
}

/** One place's profile buttons, styled like the Rust app's ghost bar buttons. */
export function ProfileButtonBar({buttons, label, run}: {buttons: readonly ProfileButton[]; label: string; run: (button: ProfileButton) => void}) {
  if (!buttons.length) return null;
  return (
    <HStack gap={1} vAlign="center" wrap="wrap" role="toolbar" aria-label={label} className="profile-button-bar">
      {buttons.map(button => {
        const icon = buttonIcon(button);
        return (
          <Button key={button.id} label={button.label} tooltip={button.tooltip || button.label} size="sm" variant="ghost"
            isIconOnly={button.iconOnly && icon !== undefined} icon={icon && <Icon icon={icon} size="sm" />}
            onClick={() => run(button)} />
        );
      })}
    </HStack>
  );
}
