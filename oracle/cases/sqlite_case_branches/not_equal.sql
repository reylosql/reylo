select case when not status = 'paid' then due_on else paid_at end as at, case when (status = 'paid') is not true then due_on else paid_at end as at_two from invoices
