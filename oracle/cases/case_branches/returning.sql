update invoices set note = note returning case when paid_at is not null then jsonb_build_object('at', paid_at) end as at, case when status = 'paid' then paid_at else now() end as plain
