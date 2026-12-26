select case when paid_at is not null then json_object('status', 'paid', 'paid_at', paid_at) else json_object('status', 'unpaid', 'due_on', due_on) end as payment from invoices
