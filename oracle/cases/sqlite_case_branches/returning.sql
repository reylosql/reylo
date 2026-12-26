update invoices set note = note returning case when paid_at is not null then json_object('at', paid_at) end as at, case when paid_at is null then 'none' else paid_at end as plain
