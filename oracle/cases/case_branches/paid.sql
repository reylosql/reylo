select case when paid_at is not null then jsonb_build_object('status', 'paid', 'paid_at', paid_at) else jsonb_build_object('status', 'unpaid', 'due_on', due_on) end as payment from invoices
