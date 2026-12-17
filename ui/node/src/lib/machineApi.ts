// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// The power actions of a machine as calls. One literal call per action, so the route-coverage check sees each of them.
import { api } from '@fluxvm/ui-core';
import type { PowerOp } from './machineTools';

export const powerCall = (id: string, op: PowerOp): Promise<unknown> =>
  ({
    start: () => api.post(`/v1/vms/${id}/start`),
    stop: () => api.post(`/v1/vms/${id}/stop`),
    restart: () => api.post(`/v1/vms/${id}/restart`),
    pause: () => api.post(`/v1/vms/${id}/pause`),
    resume: () => api.post(`/v1/vms/${id}/resume`),
    kill: () => api.post(`/v1/vms/${id}/kill`),
    freeze: () => api.post(`/v1/vms/${id}/freeze`),
    thaw: () => api.post(`/v1/vms/${id}/thaw`),
    hibernate: () => api.post(`/v1/vms/${id}/hibernate`),
  })[op]();
