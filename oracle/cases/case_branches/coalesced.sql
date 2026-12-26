select case when paid_at is not null then coalesce(jsonb_build_object('at', paid_at), '{}') end as at, case when paid_at is not null then jsonb_build_array(paid_at, note) end as pair from invoices
