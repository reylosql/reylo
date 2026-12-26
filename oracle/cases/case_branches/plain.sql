select case when paid_at is not null then paid_at else due_on end as at, case when paid_at is null then due_on::timestamptz else paid_at end as later from invoices
