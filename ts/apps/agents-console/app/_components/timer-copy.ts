// SPDX-License-Identifier: Apache-2.0
//
// The fixed texts of the Timers tab (SMA-963). No text comes from the agent host.
export const TIMER_COPY = {
  title: 'Timers',
  filterLive: 'Live',
  filterFailed: 'Failed',
  whatPauseDoes:
    'A pause stops this timer. The agent can cancel a paused timer and make a new one. An archive cancels all timers of the agent, and the agent cannot undo it. If you remove the timer tools from the agent definition, the agent cannot make new timers. Its existing timers fire until you pause or cancel them, or until an archive.',
  emptyLive: 'This inbox has no live timers.',
  emptyFailed: 'This inbox has no failed timers.',
  archived: 'This agent is archived. Its timers cannot change.',
  kindFollowUp: 'Follow-up',
  kindSchedule: 'Schedule',
  kindUnknown: 'Unknown kind',
  statusActive: 'Active',
  statusPaused: 'Paused',
  statusDone: 'Done',
  statusCancelled: 'Cancelled',
  statusFailed: 'Failed',
  statusUnknown: 'Unknown status',
  noteLabel: 'Note',
  failureLabel: 'Failure',
  cronLabel: 'Cron',
  zoneLabel: 'Zone',
  pausedSchedule: 'Paused. It fires at the first slot after a resume.',
  firesAtOnce: 'It fires at once when you resume it.',
  zoneFallback: 'The console does not know this zone. The times are in UTC.',
  next: (time: string): string => `Next ${time}`,
  slotRetry: (slot: string, retry: string): string => `Slot ${slot}. Retry at ${retry}.`,
  due: (time: string): string => `Due ${time}`,
  tried: (count: number): string => `Tried ${String(count)} times`,
  fired: (count: number): string => `Fired ${String(count)} times`,
} as const;
