select case when paid_on is not null then paid_on else due_on end as at, case when paid_on is null then due_on else paid_on end as later, iif(paid_on is null, due_on, paid_on) as iffed from invoices
