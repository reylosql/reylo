select case when paid_on is not null then paid_on end as at, case when status = 'paid' then due_on else paid_on end as other from invoices
