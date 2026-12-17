// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Data several pages read, each polled once for everyone (see `sharedPoller`), so opening Home, Machines and the drawer
// together makes one request per source per interval.

import { api, useShared, type Vm } from '@fluxvm/ui-core';
import type { ClusterHealth } from './health';
import type { FeedReply } from './events';

export const useVms = () => useShared('vms', () => api.get<{ items: Vm[] }>('/v1/vms'), 5000);
export const useClusterHealth = () => useShared('cluster-health', () => api.get<ClusterHealth>('/v1/cluster/health'), 10000);
export const useRecentEvents = () => useShared('events-recent', () => api.get<FeedReply>('/v1/events?source=all&limit=12'), 10000);
