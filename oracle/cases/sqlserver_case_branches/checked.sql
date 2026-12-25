select case when status = 'paid' then paid_on else due_on end as at, iif(status = 'void', note, 'none') as note, case status when 'paid' then paid_on else due_on end as simple from invoices
