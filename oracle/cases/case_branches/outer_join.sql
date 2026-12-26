select o.id, case when i.id is not null then jsonb_build_object('id', i.id, 'due_on', i.due_on, 'paid_at', i.paid_at) end as invoice from orders o left join invoices i on i.id = o.invoice_id
