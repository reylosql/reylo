with d as (select id, status, paid_at from invoices) select case when status = 'paid' then jsonb_build_object('status', status, 'at', paid_at) end as at from d
