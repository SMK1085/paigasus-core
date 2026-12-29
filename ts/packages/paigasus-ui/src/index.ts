// SPDX-License-Identifier: Apache-2.0

/*
 * The single public surface of @paigasus/ui.
 *
 * This file must NEVER carry a 'use client' directive: it would force every consumer of any
 * export into the client bundle. Each component file carries its own.
 */
export { Table, TableHeader, TableBody, TableRow, TableHead, TableCell } from './components/table';
export { Dialog, DialogTrigger, DialogClose, DialogContent, DialogHeader, DialogFooter, DialogTitle, DialogDescription } from './components/dialog';
export { DropdownMenu, DropdownMenuTrigger, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuLabel } from './components/dropdown-menu';
export { Popover, PopoverTrigger, PopoverContent } from './components/popover';
export { Combobox, type ComboboxItem, type ComboboxProps } from './components/combobox';
export { ChecklistPicker, namespaceOf, type ChecklistItem, type ChecklistPickerProps } from './components/checklist-picker';
export { Label, Input, Field, type FieldProps } from './components/form';
export { Pager, type PagerProps } from './components/pager';
export { Card, CardHeader, CardTitle, CardDescription, CardContent, CardFooter, type CardProps } from './components/card';
export { Badge, type BadgeProps, type BadgeTone } from './components/badge';
export { SettingsList, SettingsListItem, type SettingsListProps, type SettingsListItemProps } from './components/settings-list';
export { EmptyState, type EmptyStateProps } from './components/empty-state';
export { ErrorState, type ErrorStateProps } from './components/error-state';
export { PageHeader, type PageHeaderProps } from './components/page-header';
export { SectionCard, type SectionCardProps } from './components/section-card';
export { StatCard, StatGrid, type StatCardProps } from './components/stat-card';
export { cn } from './lib/cn';
export { PRIMARY_BUTTON_CLASS, SECONDARY_BUTTON_CLASS } from './lib/button-class';
export { Link, LinkProvider, useLinkComponent, type LinkComponent, type LinkProps } from './nav/link';
export { APPROVAL_COPY, failureCopy, phaseOf, storedDecisionText, type ApprovalStateName, type ApprovalView, type DecideState, type FailureKind, type Phase } from './approval/state';
export { ApprovalDetails, type ApprovalDetailsProps } from './approval/approval-details';
export { DecisionForm, type DecisionFormFields, type DecisionFormProps } from './approval/decision-form';
export { useHydrated } from './lib/use-hydrated';
export { Button, type ButtonProps, type ButtonVariant } from './components/button';
export { SubmitButton, type SubmitButtonProps } from './components/submit-button';
export { ConfirmDialog, type ConfirmDialogProps } from './components/confirm-dialog';
export { formatDate, formatDateTime, type DateInput } from './lib/date-time';
export { DateTime, type DateTimeProps } from './components/date-time';
export { ToastProvider, useToast, useToastAction, type ToastProviderProps } from './components/toast';
export { SortableTableHead, type SortableTableHeadProps, type SortDirection } from './components/sortable-table-head';
export { FILTER_MIN_ROWS, TableFilter, type TableFilterProps } from './components/table-filter';
export { useTableView, type SortValue, type TableView, type TableViewOptions } from './lib/use-table-view';
export { BarChart, type BarChartProps, type BarChartPoint, type BarChartSeries, type BarChartTone } from './components/bar-chart';
