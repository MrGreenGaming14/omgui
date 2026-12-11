import type {BrowserWindow} from 'electron';
import {
  parseWorkloadSnapshot,
  parseWorkloadStopTicket,
  processManagerRequests,
} from '../shared/processManager';
import type {DesktopHandle} from './feature-host';

export interface ProcessManagerNative {
  processManagerSnapshot(dataDir: string): Promise<string>;
  processManagerInterrupt(dataDir: string, groupId: string): Promise<void>;
  processManagerPause(dataDir: string, groupId: string): Promise<void>;
  processManagerResume(dataDir: string, groupId: string): Promise<void>;
  processManagerRequestStop(dataDir: string, groupId: string): Promise<string>;
  processManagerConfirmStop(dataDir: string, groupId: string, ticket: string): Promise<void>;
}

interface HostStopTicket {
  window: BrowserWindow;
  groupId: string;
}

const MAX_HOST_TICKETS = 32;

export function registerProcessManager(
  handle: DesktopHandle,
  native: ProcessManagerNative,
  dataDir: string,
): void {
  const stopTickets = new Map<string, HostStopTicket>();

  function clearTicketsFor(window: BrowserWindow, groupId: string): void {
    for (const [token, entry] of stopTickets) {
      if (entry.window === window && entry.groupId === groupId) {
        stopTickets.delete(token);
      }
    }
  }

  handle(processManagerRequests.processManagerSnapshot, async () =>
    parseWorkloadSnapshot(await native.processManagerSnapshot(dataDir)),
  );

  handle(processManagerRequests.processManagerInterrupt, (_window, groupId) =>
    native.processManagerInterrupt(dataDir, groupId),
  );

  handle(processManagerRequests.processManagerPause, (_window, groupId) =>
    native.processManagerPause(dataDir, groupId),
  );

  handle(processManagerRequests.processManagerResume, (_window, groupId) =>
    native.processManagerResume(dataDir, groupId),
  );

  handle(processManagerRequests.processManagerRequestStop, async (window, groupId) => {
    const ticket = parseWorkloadStopTicket(await native.processManagerRequestStop(dataDir, groupId));
    clearTicketsFor(window, ticket.groupId);
    while (stopTickets.size >= MAX_HOST_TICKETS) {
      const oldest = stopTickets.keys().next().value;
      if (oldest === undefined) break;
      stopTickets.delete(oldest);
    }
    stopTickets.set(ticket.ticket, {window, groupId: ticket.groupId});
    return ticket;
  });

  handle(processManagerRequests.processManagerConfirmStop, async (window, groupId, ticket) => {
    const entry = stopTickets.get(ticket);
    clearTicketsFor(window, groupId);
    if (!entry || entry.window !== window || entry.groupId !== groupId) {
      throw new Error('The force stop confirmation expired. Choose Force Stop again.');
    }
    await native.processManagerConfirmStop(dataDir, groupId, ticket);
  });
}
