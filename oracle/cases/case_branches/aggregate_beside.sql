select case when paid_at is not null then jsonb_build_object('at', paid_at, 'n', count(*), 'notes', jsonb_agg(note)) else jsonb_build_object('n', count(*)) end as at from invoices group by paid_at
