select case when i.paid_at is not null then jsonb_build_object('at', paid_at) end as qualified, case when paid_at is not null then i.paid_at else now() end as bare from invoices i
