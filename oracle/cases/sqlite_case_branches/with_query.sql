with d as (select id, status, paid_at from invoices) select case when status = 'paid' then json_object('status', status, 'at', paid_at) end as at from d
