select case when paid_at is not null then paid_at else due_on end as at, case when paid_at is null then due_on else paid_at end as later, iif(paid_at is null, due_on, paid_at) as iffed from invoices
