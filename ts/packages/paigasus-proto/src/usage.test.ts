// SPDX-License-Identifier: Apache-2.0
import { create } from '@bufbuild/protobuf';
import { describe, expect, it } from 'vitest';
import { GetUsageReportRequestSchema, UsageCalls, UsageDimension, UsageService, UsageTotalsSchema } from './usage';

describe('gateway usage types', () => {
  it('has the usage service of the gateway', () => {
    expect(UsageService.typeName).toBe('paigasus.gateway.v1.UsageService');
    expect(Object.keys(UsageService.method).sort()).toEqual(['getUsageExportStatus', 'getUsageRecord', 'getUsageReport', 'listUsageFacets', 'listUsageRecords', 'testUsageExport']);
  });

  it('keeps a missing price absent', () => {
    expect(create(UsageTotalsSchema, { requests: 1n }).costUsd).toBeUndefined();
  });

  it('creates a report request', () => {
    const request = create(GetUsageReportRequestSchema, { scopePrn: 'prn:x', filter: { calls: UsageCalls.USER }, breakdowns: [UsageDimension.MODEL] });
    expect(request.breakdowns).toEqual([UsageDimension.MODEL]);
  });
});
