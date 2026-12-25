select case when d.at is not null then json_object('at', d.at, 'due', d.due_on) end as at from orders o left join (select id, paid_at as at, due_on from invoices) d on d.id = o.invoice_id
