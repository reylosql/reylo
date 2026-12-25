select case when status = 'paid' then jsonb_build_object('at', paid_at) when status = 'paid' then jsonb_build_object('never', note) end as at from invoices
